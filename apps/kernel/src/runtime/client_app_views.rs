//! MP-08/09/10/11: bounded asset-delivery leases (`client-app-*`) and owner-authenticated
//! Desktop App Vault fill bound to the live native user view (`user-app-*`).
use crate::{
    config::{UserCredentialSourceConfig, UserCredentialVaultConfig},
    credential::CharioxCredentialRegistry,
    durable_state::{app_bindings::AppBindingError, DurableKernelStateStore},
    local::{
        AppRequestErrorCode as Error, ClientAppViewDescriptor as Descriptor,
        ClientAppViewRequest as Request, ClientAppViewResponse as Response, ClientAppViewTrust,
        VaultPassphrase,
    },
    runtime::{
        app_views::{AppViewBinding, AppViews},
        client_app_view_vault::{
            AppViewVaultError, AppViewVaultScope, ClientAppViewVaultRegistry, OwnerVaultFillRequest,
        },
        user_app_views::UserAppViews,
    },
    secret::{is_chariox_vault_locked_error, RuntimeSecretService},
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use chariox_app_package::{VerifiedApp, VerifiedAppPackage};
use chariox_app_runtime::{
    installation::{InstallationError, VerifiedStageError},
    publisher_trust::PublisherTrustError,
    release_store::{ReleaseStore, VerifiedReleaseLease},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;
const MAX_CHUNK_BYTES: u32 = 64 * 1024;
const LEASE_DURATION: Duration = Duration::from_secs(60);

struct Delivery {
    owner: String,
    descriptor: Descriptor,
    generation: u64,
    entry: String,
    size: usize,
    lease: VerifiedReleaseLease,
    expires: Instant,
    expiration: tokio::task::AbortHandle,
}
impl Drop for Delivery {
    fn drop(&mut self) {
        self.expiration.abort();
    }
}
#[derive(Clone, Default)]
pub(crate) struct ClientAppViews {
    deliveries: Arc<Mutex<BTreeMap<String, Arc<Delivery>>>>,
    views: AppViews,
    user_views: UserAppViews,
    vault: ClientAppViewVaultRegistry,
}

impl ClientAppViews {
    pub(crate) fn new(
        views: AppViews,
        user_views: UserAppViews,
        vault: ClientAppViewVaultRegistry,
    ) -> Self {
        Self {
            deliveries: Arc::new(Mutex::new(BTreeMap::new())),
            views,
            user_views,
            vault,
        }
    }

    pub(crate) fn handle(
        &self,
        store: &DurableKernelStateStore,
        vault_config: &UserCredentialVaultConfig,
        owner: &str,
        request: Request,
    ) -> Result<Response, Error> {
        match request {
            Request::Open { installation_id } => self.open(store, owner, &installation_id),
            Request::RegisterVaultField {
                view_id,
                field_name,
                field_kind,
            } => self.register_vault_field(store, owner, view_id, field_name, field_kind),
            Request::FillVaultField {
                view_id,
                field_handle,
                vault_credential_id,
                filling_agent_id,
            } => self.fill_vault_field(
                store,
                vault_config,
                owner,
                view_id,
                field_handle,
                vault_credential_id,
                filling_agent_id,
            ),
            request => self.handle_delivery(store, owner, request),
        }
    }

    fn handle_delivery(
        &self,
        store: &DurableKernelStateStore,
        owner: &str,
        request: Request,
    ) -> Result<Response, Error> {
        let id = match &request {
            Request::Read { view_id, .. }
            | Request::Check { view_id }
            | Request::Close { view_id } => view_id,
            Request::Open { .. }
            | Request::RegisterVaultField { .. }
            | Request::FillVaultField { .. } => unreachable!(),
        };
        let view = self
            .deliveries
            .lock()
            .map_err(|_| Error::StorageUnavailable)?
            .get(id)
            .filter(|view| view.owner == owner)
            .cloned()
            .ok_or(Error::NotFound)?;
        if matches!(request, Request::Close { .. }) {
            self.remove(id);
            return Ok(Response::Closed {
                view_id: id.clone(),
            });
        }
        self.check(store, owner, id, &view)?;
        match request {
            Request::Read {
                view_id,
                offset,
                max_bytes,
            } => {
                if max_bytes == 0 || max_bytes > MAX_CHUNK_BYTES || offset as usize >= view.size {
                    return Err(Error::InvalidRequest);
                }
                let bytes = view
                    .lease
                    .read_ui_asset(&view.entry, MAX_ENTRY_BYTES)
                    .map_err(|_| Error::Conflict)?;
                let end = (offset as usize + max_bytes as usize).min(bytes.len());
                let body_base64 = BASE64.encode(&bytes[offset as usize..end]);
                self.check(store, owner, &view_id, &view)?;
                Ok(Response::Chunk {
                    view_id,
                    offset,
                    body_base64,
                    eof: end == view.size,
                })
            }
            Request::Check { view_id } => Ok(Response::Valid {
                view_id,
                generation: view.descriptor.generation.clone(),
            }),
            _ => unreachable!(),
        }
    }

    fn register_vault_field(
        &self,
        store: &DurableKernelStateStore,
        owner: &str,
        view_id: String,
        field_name: String,
        field_kind: crate::local::ClientAppViewVaultFieldKind,
    ) -> Result<Response, Error> {
        let (binding, user_view) = self
            .user_views
            .get(owner, &view_id)
            .ok_or(Error::NotFound)?;
        if user_view.browser.is_some() {
            return Err(Error::InvalidRequest);
        }
        self.check_user_view_vault_binding(store, owner, &view_id, &binding)?;
        let scope = AppViewVaultScope {
            owner_id: owner.to_owned(),
            installation_id: binding.installation.clone(),
            view_id: view_id.clone(),
            generation: binding.generation,
        };
        let registered = self
            .vault
            .register_field_handle(&scope, &field_name, field_kind)
            .map_err(map_vault_error)?;
        self.check_user_view_vault_binding(store, owner, &view_id, &binding)?;
        self.user_views
            .renew(owner, &view_id, tokio::time::Instant::now());
        Ok(Response::VaultFieldRegistered {
            view_id,
            installation_id: registered.installation_id,
            generation: registered.generation.to_string(),
            field_handle: registered.field_handle,
            field_name: registered.field_name,
            field_kind: registered.field_kind,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_vault_field(
        &self,
        store: &DurableKernelStateStore,
        vault_config: &UserCredentialVaultConfig,
        owner: &str,
        view_id: String,
        field_handle: String,
        vault_credential_id: String,
        filling_agent_id: Option<String>,
    ) -> Result<Response, Error> {
        if let Some(agent_id) = filling_agent_id.as_deref() {
            if agent_id.trim().is_empty()
                || agent_id.len() > 128
                || agent_id.chars().any(char::is_control)
            {
                return Err(Error::InvalidRequest);
            }
        }
        let (binding, user_view) = self
            .user_views
            .get(owner, &view_id)
            .ok_or(Error::NotFound)?;
        if user_view.browser.is_some() {
            return Err(Error::InvalidRequest);
        }
        self.check_user_view_vault_binding(store, owner, &view_id, &binding)?;
        let scope = AppViewVaultScope {
            owner_id: owner.to_owned(),
            installation_id: binding.installation.clone(),
            view_id: view_id.clone(),
            generation: binding.generation,
        };
        // Fail closed before reading the Vault if the handle does not match this view/generation.
        self.vault
            .validate_handle_for_scope(&scope, &field_handle)
            .map_err(map_vault_error)?;
        let activity_note = match filling_agent_id.as_deref() {
            Some(agent_id) => format!(
                "Filled into App view {} for agent {agent_id}",
                binding.installation
            ),
            None => format!("Filled into App view {}", binding.installation),
        };
        let secret =
            resolve_owner_vault_secret(vault_config, &vault_credential_id, &activity_note)?;
        let delivery = self
            .vault
            .resolve_fill_for_owner_delivery(OwnerVaultFillRequest {
                owner_id: owner,
                field_handle: &field_handle,
                vault_credential_id: &vault_credential_id,
                resolved_secret_value: secret.as_str(),
                filling_agent_id: filling_agent_id.as_deref(),
            })
            .map_err(map_vault_error)?;
        // Recheck active binding/lease so a concurrent Close/uninstall/revocation cannot leak a fill.
        self.check_user_view_vault_binding(store, owner, &view_id, &binding)?;
        self.user_views
            .renew(owner, &view_id, tokio::time::Instant::now());
        let payload = delivery.owner_chrome_payload;
        Ok(Response::VaultFieldFilled {
            view_id,
            installation_id: payload.installation_id.clone(),
            generation: payload.generation.to_string(),
            field_handle: payload.field_handle.clone(),
            field_name: payload.field_name.clone(),
            secret_value: VaultPassphrase::new(payload.secret_value()),
            claimed_agent_input: payload.attribution.claimed_agent_input,
            filling_agent_id: payload.attribution.filling_agent_id,
        })
    }

    fn close_user_view_session(&self, owner: &str, view_id: &str) {
        self.user_views.close(owner, view_id);
        self.views.forget_session(view_id);
        self.views.keep_pumping(view_id);
    }

    fn check_user_view_vault_binding(
        &self,
        store: &DurableKernelStateStore,
        owner: &str,
        view_id: &str,
        binding: &AppViewBinding,
    ) -> Result<(), Error> {
        let live_view = self.user_views.get(owner, view_id).filter(|(b, v)| {
            b.installation == binding.installation
                && b.generation == binding.generation
                && v.browser.is_none()
        });
        let lease_expired = self
            .user_views
            .lease_deadline(view_id)
            .is_some_and(|deadline| deadline <= tokio::time::Instant::now());
        if live_view.is_none() || lease_expired {
            self.close_user_view_session(owner, view_id);
            self.vault
                .close_view(owner, &binding.installation, view_id, true);
            return Err(Error::Conflict);
        }
        match store.check_owned_app_binding(owner, &binding.installation) {
            Ok(active) if active.generation == binding.generation => Ok(()),
            // Transient durable-state/SQLite failures must never tear down live views
            // or drop Vault model-masking state for the installation.
            Err(ref err) if is_binding_storage_error(err) => Err(Error::StorageUnavailable),
            Err(_) => {
                self.close_user_view_session(owner, view_id);
                self.vault.close_installation(owner, &binding.installation);
                Err(Error::Conflict)
            }
            Ok(_) => {
                self.close_user_view_session(owner, view_id);
                self.vault
                    .close_view(owner, &binding.installation, view_id, true);
                Err(Error::Conflict)
            }
        }
    }

    fn check(
        &self,
        store: &DurableKernelStateStore,
        owner: &str,
        id: &str,
        view: &Delivery,
    ) -> Result<(), Error> {
        let current = store.check_owned_app_binding(owner, &view.descriptor.installation_id);
        let present = self
            .deliveries
            .lock()
            .map_err(|_| Error::StorageUnavailable)?
            .contains_key(id);
        if view.expires <= Instant::now()
            || !current.is_ok_and(|active| {
                active.generation == view.generation
                    && active.release.package_digest == view.descriptor.package_digest
            })
            || !present
        {
            self.remove(id);
            return Err(Error::Conflict);
        }
        Ok(())
    }

    /// Ends only the 60-second asset-delivery lease (`client-app-*`); never clears Vault
    /// handles/masking for live Desktop user views (`user-app-*`).
    fn remove(&self, id: &str) {
        if let Ok(mut views) = self.deliveries.lock() {
            views.remove(id);
        }
    }

    fn open(
        &self,
        store: &DurableKernelStateStore,
        owner: &str,
        installation: &str,
    ) -> Result<Response, Error> {
        if installation.is_empty() || installation.len() > 128 {
            return Err(Error::InvalidRequest);
        }
        let release = store
            .active_app_release(owner, installation)
            .map_err(Error::from)?;
        let verified = release.verify().map_err(Error::from)?;
        let VerifiedAppPackage::Wasm(package) = &verified else {
            return Err(Error::InvalidRequest);
        };
        let entry = package
            .manifest()
            .ui
            .entry
            .strip_prefix("ui/")
            .ok_or(Error::InvalidRequest)?
            .to_owned();
        let size = package
            .file(&package.manifest().ui.entry)
            .ok_or(Error::Conflict)?
            .len();
        if size == 0 || size > MAX_ENTRY_BYTES {
            return Err(Error::LimitExceeded);
        }
        let lease = ReleaseStore::open_or_create(store.path())
            .and_then(|store| store.lease_verified(&verified, release.bytes()))
            .map_err(|_| Error::Conflict)?;
        let id = format!("client-app-{:032x}", rand::random::<u128>());
        let descriptor = Descriptor {
            view_id: id.clone(),
            installation_id: installation.into(),
            generation: release.generation().to_string(),
            package_digest: verified.package_digest().into(),
            bundle: package.view_controls().clone(),
            trust: ClientAppViewTrust {
                publisher_id: package.signer().publisher_id.clone(),
                key_id: package.signer().key_id.clone(),
                content_digest: package.digests().content.clone(),
                public_key: BASE64.encode(package.signer().public_key.as_bytes()),
            },
        };
        let expired_id = id.clone();
        let weak = Arc::downgrade(&self.deliveries);
        let expiration = tokio::spawn(async move {
            tokio::time::sleep(LEASE_DURATION).await;
            if let Some(views) = weak.upgrade() {
                if let Ok(mut map) = views.lock() {
                    map.remove(&expired_id);
                }
            }
        });
        let view = Arc::new(Delivery {
            owner: owner.into(),
            descriptor: descriptor.clone(),
            generation: release.generation(),
            entry,
            size,
            lease,
            expires: Instant::now() + LEASE_DURATION,
            expiration: expiration.abort_handle(),
        });
        {
            let mut views = self
                .deliveries
                .lock()
                .map_err(|_| Error::StorageUnavailable)?;
            let now = Instant::now();
            views.retain(|_, existing| existing.expires > now);
            if views.len() >= 128
                || views
                    .values()
                    .filter(|existing| existing.owner == owner)
                    .count()
                    >= 32
            {
                return Err(Error::LimitExceeded);
            }
            views.insert(id.clone(), view.clone());
        }
        self.check(store, owner, &id, &view)?;
        Ok(Response::Opened(Box::new(descriptor)))
    }
}

fn is_binding_storage_error(err: &AppBindingError) -> bool {
    matches!(
        err,
        AppBindingError::Storage(_)
            | AppBindingError::Verified(VerifiedStageError::Installation(
                InstallationError::Database(_),
            ))
            | AppBindingError::Verified(VerifiedStageError::Trust(PublisherTrustError::Database(
                _
            ),))
    )
}

fn map_vault_error(err: AppViewVaultError) -> Error {
    match err {
        AppViewVaultError::InvalidField(_) | AppViewVaultError::InvalidSecret => {
            Error::InvalidRequest
        }
        AppViewVaultError::HandleLimitExceeded { .. } => Error::LimitExceeded,
        AppViewVaultError::UnknownFieldHandle => Error::NotFound,
        AppViewVaultError::StaleGeneration { .. } => Error::Conflict,
        AppViewVaultError::ForeignOwner => Error::Unauthorized,
    }
}

fn resolve_owner_vault_secret(
    vault_config: &UserCredentialVaultConfig,
    vault_credential_id: &str,
    activity_note: &str,
) -> Result<zeroize::Zeroizing<String>, Error> {
    if vault_credential_id.trim().is_empty()
        || vault_credential_id.len() > 128
        || vault_credential_id.chars().any(char::is_control)
    {
        return Err(Error::InvalidRequest);
    }
    let registry = CharioxCredentialRegistry::user().map_err(|_| Error::StorageUnavailable)?;
    let entry = registry
        .get(vault_credential_id)
        .map_err(|_| Error::StorageUnavailable)?
        .ok_or(Error::NotFound)?;
    let UserCredentialSourceConfig::Vault { key } = &entry.source else {
        return Err(Error::InvalidRequest);
    };
    let service = RuntimeSecretService::with_vault_config(vec![entry.clone()], vault_config)
        .map_err(|_| Error::StorageUnavailable)?;
    let value = service
        .vault_secret_for_dictation(key)
        .map_err(|err| {
            if is_chariox_vault_locked_error(&err) {
                Error::Unauthorized
            } else {
                Error::StorageUnavailable
            }
        })?
        .ok_or(Error::NotFound)?;
    let _ = service.record_vault_activity(vault_credential_id, activity_note);
    Ok(value)
}

#[cfg(test)]
mod tests;
