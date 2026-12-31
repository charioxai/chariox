// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08/09/10/11: bounded asset-delivery leases (`client-app-*`) and owner-authenticated
//! Desktop App Vault fill bound to the live native user view (`user-app-*`).
use crate::{
    config::{UserCredentialSourceConfig, UserCredentialVaultConfig},
    credential::CharioxCredentialRegistry,
    durable_state::{app_bindings::AppBindingError, DurableKernelStateStore},
    local::{
        AppRequestErrorCode as Error, ClientAppViewDescriptor as Descriptor,
        ClientAppViewRequest as Request, ClientAppViewResponse as Response, ClientAppViewTier,
        ClientAppViewTrust, VaultPassphrase,
    },
    runtime::client_app_view_handoff::{
        ClientAppViewHandoffCoordinator, HandoffStore, OpenGate, OpenWaiter,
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
use chariox_app_package::{
    v2::VerifiedPackageV2, TrustedPublisher, VerifiedApp, VerifiedAppPackage,
};
use chariox_app_runtime::{
    installation::{InstallationError, VerifiedStageError},
    publisher_trust::PublisherTrustError,
    release_store::{ReleaseStore, VerifiedReleaseLease},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub const MAX_ENTRY_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_CHUNK_BYTES: u32 = 64 * 1024;
pub const LEASE_DURATION: Duration = Duration::from_secs(60);

pub struct Delivery {
    pub owner: String,
    pub descriptor: Descriptor,
    pub generation: u64,
    pub entry: String,
    pub size: usize,
    pub lease: VerifiedReleaseLease,
    /// Lazily populated on the first `Read` chunk so multi-chunk reads of large Apps
    /// (e.g. Sheets) read and SHA-256 verify the UI entry once per delivery lease instead
    /// of once per 64 KiB chunk. Dropped automatically when the delivery closes or expires.
    pub cached_entry: Mutex<Option<Arc<[u8]>>>,
    pub expires: Instant,
    pub expiration: tokio::task::AbortHandle,
}
impl Drop for Delivery {
    fn drop(&mut self) {
        self.expiration.abort();
    }
}
pub type ChangeNotifier = Arc<dyn Fn(&str) + Send + Sync>;

pub struct HandoffSlot {
    pub db_path: Option<PathBuf>,
    pub on_change: Option<ChangeNotifier>,
    pub state: Result<ClientAppViewHandoffCoordinator, String>,
}

/// Shared handle to the migration-exempt handoff coordinator. If durable SQLite
/// open failed at startup (e.g. transient filesystem error), callers can retry
/// opening the durable store on demand without silently falling back to memory.
#[derive(Clone)]
pub struct HandoffSlotHandle(pub Arc<Mutex<HandoffSlot>>);

impl HandoffSlotHandle {
    pub fn from_result(
        db_path: Option<PathBuf>,
        on_change: Option<ChangeNotifier>,
        state: Result<ClientAppViewHandoffCoordinator, String>,
    ) -> Self {
        Self(Arc::new(Mutex::new(HandoffSlot {
            db_path,
            on_change,
            state,
        })))
    }

    pub fn get_or_reopen(&self) -> Result<ClientAppViewHandoffCoordinator, String> {
        let mut slot = self
            .0
            .lock()
            .map_err(|_| "handoff slot lock poisoned".to_owned())?;
        if let Ok(coordinator) = &slot.state {
            return Ok(coordinator.clone());
        }
        if let Some(path) = slot.db_path.clone() {
            match HandoffStore::open(&path) {
                Ok(store) => {
                    let mut coordinator = ClientAppViewHandoffCoordinator::new(store);
                    if let Some(notifier) = slot.on_change.clone() {
                        coordinator = coordinator.with_change_notifier(notifier);
                    }
                    slot.state = Ok(coordinator.clone());
                    return Ok(coordinator);
                }
                Err(err) => {
                    let msg = err.to_string();
                    slot.state = Err(msg.clone());
                    return Err(msg);
                }
            }
        }
        slot.state.clone()
    }

    pub fn get_existing(&self) -> Option<ClientAppViewHandoffCoordinator> {
        self.0
            .lock()
            .ok()
            .and_then(|slot| slot.state.as_ref().ok().cloned())
    }
}

#[derive(Clone)]
pub struct ClientAppViews {
    pub deliveries: Arc<Mutex<BTreeMap<String, Arc<Delivery>>>>,
    pub views: AppViews,
    pub user_views: UserAppViews,
    pub vault: ClientAppViewVaultRegistry,
    pub handoff: HandoffSlotHandle,
    /// Test override only; production leaves this `None` and reads `builtin_apps::chariox_publisher_keys()`
    /// live on every `tier()` check (matching Store and install verification).
    pub chariox_publishers_override: Option<Arc<[TrustedPublisher]>>,
}

impl Default for ClientAppViews {
    fn default() -> Self {
        let handoff = HandoffStore::open_in_memory()
            .map(ClientAppViewHandoffCoordinator::new)
            .map_err(|err| err.to_string());
        Self {
            deliveries: Arc::new(Mutex::new(BTreeMap::new())),
            views: AppViews::default(),
            user_views: UserAppViews::default(),
            vault: ClientAppViewVaultRegistry::new(),
            handoff: HandoffSlotHandle::from_result(None, None, handoff),
            chariox_publishers_override: None,
        }
    }
}

impl ClientAppViews {
    pub fn with_vault_views(
        mut self,
        views: AppViews,
        user_views: UserAppViews,
        vault: ClientAppViewVaultRegistry,
    ) -> Self {
        self.views = views;
        self.user_views = user_views;
        self.vault = vault;
        self
    }

    /// Opens the durable migration-exempt handoff store beside the kernel DB.
    /// Never silently falls back to volatile in-memory storage on failure.
    #[cfg(any(test, feature = "test-support"))]
    pub fn open_durable(db_path: &Path) -> Self {
        Self::open_durable_with_notifier(db_path, None)
    }

    pub fn open_durable_with_notifier(db_path: &Path, on_change: Option<ChangeNotifier>) -> Self {
        let handoff = HandoffStore::open(db_path)
            .map(|store| {
                let coordinator = ClientAppViewHandoffCoordinator::new(store);
                match on_change.clone() {
                    Some(notifier) => coordinator.with_change_notifier(notifier),
                    None => coordinator,
                }
            })
            .map_err(|err| err.to_string());
        Self {
            deliveries: Arc::new(Mutex::new(BTreeMap::new())),
            views: AppViews::default(),
            user_views: UserAppViews::default(),
            vault: ClientAppViewVaultRegistry::new(),
            handoff: HandoffSlotHandle::from_result(
                Some(db_path.to_path_buf()),
                on_change,
                handoff,
            ),
            chariox_publishers_override: None,
        }
    }

    /// Override Chariox publisher keys (for isolated tests); production leaves this unset so
    /// `tier()` reads `builtin_apps::chariox_publisher_keys()` live at each use.
    pub fn with_chariox_publishers(mut self, keys: Vec<TrustedPublisher>) -> Self {
        self.chariox_publishers_override = Some(keys.into());
        self
    }

    pub fn handoff_handle(&self) -> HandoffSlotHandle {
        self.handoff.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn handoff(&self) -> ClientAppViewHandoffCoordinator {
        self.handoff
            .get_or_reopen()
            .expect("test handoff coordinator available")
    }

    pub fn open_or_held(
        &self,
        store: &DurableKernelStateStore,
        owner: &str,
        installation: &str,
    ) -> Result<Result<Response, OpenWaiter>, Error> {
        if installation.is_empty() || installation.len() > 128 {
            return Err(Error::InvalidRequest);
        }
        let handoff = self
            .handoff
            .get_or_reopen()
            .map_err(|_| Error::StorageUnavailable)?;
        let release = store
            .active_app_release(owner, installation)
            .map_err(|err| {
                log_open_refusal(
                    store,
                    owner,
                    installation,
                    None,
                    None,
                    &format!("active_release:{err:?}"),
                );
                Error::from(err)
            })?;
        handoff
            .register_installation(owner, installation, release.generation())
            .map_err(|_| Error::StorageUnavailable)?;
        if let OpenGate::Held { waiter, .. } = handoff
            .check_open_admission(owner, installation)
            .map_err(|_| Error::StorageUnavailable)?
        {
            return Ok(Err(waiter));
        }
        self.open_verified(store, &handoff, owner, installation, release)
    }

    pub fn handle(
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

    pub fn handle_delivery(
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
                let bytes = {
                    let existing = view
                        .cached_entry
                        .lock()
                        .map_err(|_| Error::StorageUnavailable)?
                        .clone();
                    match existing {
                        Some(cached) => cached,
                        None => {
                            let loaded: Arc<[u8]> = view
                                .lease
                                .read_ui_asset(&view.entry, MAX_ENTRY_BYTES)
                                .map_err(|_| Error::Conflict)?
                                .into();
                            let mut slot = view
                                .cached_entry
                                .lock()
                                .map_err(|_| Error::StorageUnavailable)?;
                            slot.get_or_insert_with(|| Arc::clone(&loaded)).clone()
                        }
                    }
                };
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

    pub fn register_vault_field(
        &self,
        store: &DurableKernelStateStore,
        owner: &str,
        view_id: String,
        field_name: String,
        field_kind: crate::local::ClientAppViewVaultFieldKind,
    ) -> Result<Response, Error> {
        let (binding, _) = self
            .user_views
            .get(owner, &view_id)
            .ok_or(Error::NotFound)?;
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
    pub fn fill_vault_field(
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
        let (binding, _) = self
            .user_views
            .get(owner, &view_id)
            .ok_or(Error::NotFound)?;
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

    pub fn close_user_view_session(&self, owner: &str, view_id: &str) {
        self.user_views.close(owner, view_id);
        self.views.forget_session(view_id);
        self.views.keep_pumping(view_id);
    }

    pub fn check_user_view_vault_binding(
        &self,
        store: &DurableKernelStateStore,
        owner: &str,
        view_id: &str,
        binding: &AppViewBinding,
    ) -> Result<(), Error> {
        let live_view = self.user_views.get(owner, view_id).filter(|(b, _)| {
            b.installation == binding.installation && b.generation == binding.generation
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

    pub fn check(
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
    pub fn remove(&self, id: &str) {
        let removed = self
            .deliveries
            .lock()
            .ok()
            .and_then(|mut views| views.remove(id));
        if let Some(view) = removed {
            if let Some(handoff) = self.handoff.get_existing() {
                let _ =
                    handoff.unregister_open_view(&view.owner, &view.descriptor.installation_id, id);
            }
        }
    }

    pub fn open(
        &self,
        store: &DurableKernelStateStore,
        owner: &str,
        installation: &str,
    ) -> Result<Response, Error> {
        match self.open_or_held(store, owner, installation)? {
            Ok(response) => Ok(response),
            Err(_) => Err(Error::Conflict),
        }
    }

    pub fn open_verified(
        &self,
        store: &DurableKernelStateStore,
        handoff: &ClientAppViewHandoffCoordinator,
        owner: &str,
        installation: &str,
        release: crate::durable_state::app_active_release::ActiveRelease,
    ) -> Result<Result<Response, OpenWaiter>, Error> {
        let verified = release.verify().map_err(|err| {
            log_open_refusal(
                store,
                owner,
                installation,
                None,
                None,
                &format!("verify_release:{err:?}"),
            );
            Error::from(err)
        })?;
        let VerifiedAppPackage::Wasm(package) = &verified else {
            log_open_refusal(
                store,
                owner,
                installation,
                None,
                None,
                "unsupported_package_kind",
            );
            return Err(Error::InvalidRequest);
        };
        let app_id = package.manifest().app_id.as_str();
        let version = package.manifest().version.as_str();
        let ui = package.manifest().ui.as_ref().ok_or_else(|| {
            log_open_refusal(
                store,
                owner,
                installation,
                Some(app_id),
                Some(version),
                "missing_ui_manifest",
            );
            Error::InvalidRequest
        })?;
        let entry = ui
            .entry
            .strip_prefix("ui/")
            .ok_or_else(|| {
                log_open_refusal(
                    store,
                    owner,
                    installation,
                    Some(app_id),
                    Some(version),
                    "invalid_ui_entry_path",
                );
                Error::InvalidRequest
            })?
            .to_owned();
        let size = package
            .file(&ui.entry)
            .ok_or_else(|| {
                log_open_refusal(
                    store,
                    owner,
                    installation,
                    Some(app_id),
                    Some(version),
                    "missing_ui_entry_file",
                );
                Error::Conflict
            })?
            .len();
        if size == 0 || size > MAX_ENTRY_BYTES {
            log_open_refusal(
                store,
                owner,
                installation,
                Some(app_id),
                Some(version),
                "ui_entry_size_out_of_bounds",
            );
            return Err(Error::LimitExceeded);
        }
        let lease = ReleaseStore::open_or_create(store.path())
            .and_then(|store| store.lease_verified(&verified, release.bytes()))
            .map_err(|err| {
                log_open_refusal(
                    store,
                    owner,
                    installation,
                    Some(app_id),
                    Some(version),
                    &format!("lease_verified:{err:?}"),
                );
                Error::Conflict
            })?;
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
            tier: self.tier(package),
        };
        let expired_id = id.clone();
        let expired_owner = owner.to_owned();
        let expired_installation = installation.to_owned();
        let weak = Arc::downgrade(&self.deliveries);
        let handoff_for_expiry = handoff.clone();
        let expiration = tokio::spawn(async move {
            tokio::time::sleep(LEASE_DURATION).await;
            if let Some(views) = weak.upgrade() {
                let removed = views
                    .lock()
                    .ok()
                    .and_then(|mut map| map.remove(&expired_id));
                if removed.is_some() {
                    let _ = handoff_for_expiry.unregister_open_view(
                        &expired_owner,
                        &expired_installation,
                        &expired_id,
                    );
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
            cached_entry: Mutex::new(None),
            expires: Instant::now() + LEASE_DURATION,
            expiration: expiration.abort_handle(),
        });
        let swept: Vec<(String, String, String)> = {
            let now = Instant::now();
            let mut views = self
                .deliveries
                .lock()
                .map_err(|_| Error::StorageUnavailable)?;
            let mut expired = Vec::new();
            views.retain(|view_id, existing| {
                if existing.expires > now {
                    true
                } else {
                    expired.push((
                        existing.owner.clone(),
                        existing.descriptor.installation_id.clone(),
                        view_id.clone(),
                    ));
                    false
                }
            });
            if views.len() >= 128 || views.values().filter(|view| view.owner == owner).count() >= 32
            {
                drop(views);
                for (exp_owner, exp_inst, exp_id) in expired {
                    let _ = handoff.unregister_open_view(&exp_owner, &exp_inst, &exp_id);
                }
                return Err(Error::LimitExceeded);
            }
            if let Err(err) = handoff.register_open_view(owner, installation, &id) {
                let storage_error = matches!(
                    err,
                    crate::runtime::client_app_view_handoff::HandoffError::Storage(_)
                );
                let waiter = if storage_error {
                    None
                } else {
                    match handoff.check_open_admission(owner, installation) {
                        Ok(OpenGate::Held { waiter, .. }) => Some(waiter),
                        _ => None,
                    }
                };
                drop(views);
                for (exp_owner, exp_inst, exp_id) in expired {
                    let _ = handoff.unregister_open_view(&exp_owner, &exp_inst, &exp_id);
                }
                return match waiter {
                    Some(waiter) => Ok(Err(waiter)),
                    None if storage_error => Err(Error::StorageUnavailable),
                    None => Err(Error::Conflict),
                };
            }
            views.insert(id.clone(), view.clone());
            expired
        };
        for (exp_owner, exp_inst, exp_id) in swept {
            let _ = handoff.unregister_open_view(&exp_owner, &exp_inst, &exp_id);
        }
        self.check(store, owner, &id, &view)?;
        Ok(Ok(Response::Opened(Box::new(descriptor))))
    }
}

impl ClientAppViews {
    /// Trusted only when the verified signature is a Chariox publisher key: the signer is the key
    /// the package verified against, so a manifest naming a Chariox publisher proves nothing.
    pub fn tier(&self, package: &VerifiedPackageV2<'_>) -> ClientAppViewTier {
        let live_pins;
        let publishers: &[TrustedPublisher] = match &self.chariox_publishers_override {
            Some(pins) => pins,
            None => {
                live_pins = super::builtin_apps::chariox_publisher_keys();
                &live_pins
            }
        };
        if !super::builtin_apps::signed_by(publishers, package.signer()) {
            crate::logging::warn_with_fields(
                "app.view",
                "App view marked untrusted (outside Chariox publisher pins)",
                serde_json::json!({
                    "app_id": package.manifest().app_id,
                    "version": package.manifest().version,
                    "signer_publisher_id": package.signer().publisher_id,
                    "signer_key_id": package.signer().key_id,
                    "reason": "untrusted_signer",
                }),
            );
            return ClientAppViewTier::Untrusted;
        }
        ClientAppViewTier::Trusted {
            allowed_origins: package
                .manifest()
                .capabilities
                .network
                .iter()
                // Every client serves the frame from an https page, where a plain-http origin is
                // mixed content; the window is told only the origins it can actually reach.
                .filter(|destination| destination.origin.starts_with("https://"))
                .map(|destination| destination.origin.clone())
                .collect(),
        }
    }
}

pub fn log_open_refusal(
    store: &DurableKernelStateStore,
    owner: &str,
    installation_id: &str,
    app_id: Option<&str>,
    version: Option<&str>,
    reason: &str,
) {
    let looked_up = if app_id.is_none() || version.is_none() {
        store.get_app_installation(owner, installation_id).ok()
    } else {
        None
    };
    let resolved_app = app_id.or_else(|| looked_up.as_ref().map(|inst| inst.app_id.as_str()));
    let resolved_version = version.or_else(|| {
        looked_up
            .as_ref()
            .and_then(|inst| inst.active.as_ref())
            .map(|active| active.release.version.as_str())
    });
    crate::logging::warn_with_fields(
        "app.view",
        "App view open refused",
        serde_json::json!({
            "installation_id": installation_id,
            "app_id": resolved_app,
            "version": resolved_version,
            "reason": reason,
        }),
    );
}

pub fn is_binding_storage_error(err: &AppBindingError) -> bool {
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

pub fn map_vault_error(err: AppViewVaultError) -> Error {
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

pub fn resolve_owner_vault_secret(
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
    if crate::config::vault_kind::VaultKind::is_site_login(&entry) {
        return Err(Error::InvalidRequest);
    }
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
