//! MP-08/09/10/11: bounded delivery leases, without a worker or managed activity fence.
use crate::{
    durable_state::DurableKernelStateStore,
    local::{
        AppRequestErrorCode as Error, ClientAppViewDescriptor as Descriptor,
        ClientAppViewRequest as Request, ClientAppViewResponse as Response, ClientAppViewTrust,
    },
    runtime::client_app_view_handoff::{
        ClientAppViewHandoffCoordinator, HandoffStore, OpenGate, OpenWaiter,
    },
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use chariox_app_package::{VerifiedApp, VerifiedAppPackage};
use chariox_app_runtime::release_store::{ReleaseStore, VerifiedReleaseLease};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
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
type ChangeNotifier = Arc<dyn Fn(&str) + Send + Sync>;

struct HandoffSlot {
    db_path: Option<PathBuf>,
    on_change: Option<ChangeNotifier>,
    state: Result<ClientAppViewHandoffCoordinator, String>,
}

/// Shared handle to the migration-exempt handoff coordinator. If durable SQLite
/// open failed at startup (e.g. transient filesystem error), callers can retry
/// opening the durable store on demand without silently falling back to memory.
#[derive(Clone)]
pub(crate) struct HandoffSlotHandle(Arc<Mutex<HandoffSlot>>);

impl HandoffSlotHandle {
    pub(crate) fn from_result(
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

    pub(crate) fn get_or_reopen(&self) -> Result<ClientAppViewHandoffCoordinator, String> {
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

    pub(crate) fn get_existing(&self) -> Option<ClientAppViewHandoffCoordinator> {
        self.0
            .lock()
            .ok()
            .and_then(|slot| slot.state.as_ref().ok().cloned())
    }
}

#[derive(Clone)]
pub(crate) struct ClientAppViews {
    views: Arc<Mutex<BTreeMap<String, Arc<Delivery>>>>,
    handoff: HandoffSlotHandle,
}

impl Default for ClientAppViews {
    fn default() -> Self {
        let handoff = HandoffStore::open_in_memory()
            .map(ClientAppViewHandoffCoordinator::new)
            .map_err(|err| err.to_string());
        Self {
            views: Arc::new(Mutex::new(BTreeMap::new())),
            handoff: HandoffSlotHandle::from_result(None, None, handoff),
        }
    }
}

impl ClientAppViews {
    /// Opens the durable migration-exempt handoff store beside the kernel DB.
    /// Never silently falls back to volatile in-memory storage on failure.
    pub(crate) fn open_durable(db_path: &Path) -> Self {
        Self::open_durable_with_notifier(db_path, None)
    }

    pub(crate) fn open_durable_with_notifier(
        db_path: &Path,
        on_change: Option<ChangeNotifier>,
    ) -> Self {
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
            views: Arc::new(Mutex::new(BTreeMap::new())),
            handoff: HandoffSlotHandle::from_result(
                Some(db_path.to_path_buf()),
                on_change,
                handoff,
            ),
        }
    }

    pub(crate) fn handoff_handle(&self) -> HandoffSlotHandle {
        self.handoff.clone()
    }

    #[cfg(test)]
    pub(crate) fn handoff(&self) -> ClientAppViewHandoffCoordinator {
        self.handoff
            .get_or_reopen()
            .expect("test handoff coordinator available")
    }

    pub(crate) fn open_or_held(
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
            .map_err(Error::from)?;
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

    pub(crate) fn handle(
        &self,
        store: &DurableKernelStateStore,
        owner: &str,
        request: Request,
    ) -> Result<Response, Error> {
        if let Request::Open { installation_id } = request {
            return self.open(store, owner, &installation_id);
        }
        let id = match &request {
            Request::Read { view_id, .. }
            | Request::Check { view_id }
            | Request::Close { view_id } => view_id,
            Request::Open { .. } => unreachable!(),
        };
        let view = self
            .views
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

    fn check(
        &self,
        store: &DurableKernelStateStore,
        owner: &str,
        id: &str,
        view: &Delivery,
    ) -> Result<(), Error> {
        let current = store.check_owned_app_binding(owner, &view.descriptor.installation_id);
        let present = self
            .views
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

    fn remove(&self, id: &str) {
        let removed = self
            .views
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

    fn open(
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

    fn open_verified(
        &self,
        store: &DurableKernelStateStore,
        handoff: &ClientAppViewHandoffCoordinator,
        owner: &str,
        installation: &str,
        release: crate::durable_state::app_active_release::ActiveRelease,
    ) -> Result<Result<Response, OpenWaiter>, Error> {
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
        let expired_owner = owner.to_owned();
        let expired_installation = installation.to_owned();
        let weak = Arc::downgrade(&self.views);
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
            expires: Instant::now() + LEASE_DURATION,
            expiration: expiration.abort_handle(),
        });
        let swept: Vec<(String, String, String)> = {
            let now = Instant::now();
            let mut views = self.views.lock().map_err(|_| Error::StorageUnavailable)?;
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

#[cfg(test)]
mod tests;
