// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Owner-scoped App control over the shared kernel command path. Blocking
//! SQLite work has bounded admission and never holds the runtime coordinator.

use std::sync::Arc;

use chariox_app_runtime::installation::{CapabilityDecision, InstallationError, UpdatePhase};
use tokio::sync::Semaphore;

use crate::durable_state::{apps::AppRegistryError, DurableKernelStateStore};
use crate::local::*;
use crate::runtime::command::{KernelCallerKind, KernelCommand, KernelCommandSource};
use crate::session::DEFAULT_LOCAL_USER_ID;

#[cfg(any(test, feature = "test-support"))]
pub mod fixture_storage;
pub mod projection;
pub mod request_receipts;
#[cfg(any(test, feature = "test-support"))]
pub use fixture_storage::FixtureAppStorage;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod readiness;
#[cfg(all(
    test,
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
mod start_blockers_a_tests;
pub mod uploads;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod workers;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub use workers::AppWorkerPublisher;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub mod catalog;
#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
pub use catalog::SwitchedOffAppNote;
#[cfg(all(
    any(test, feature = "test-support"),
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
pub mod first_install;
#[cfg(all(
    any(test, feature = "test-support"),
    any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
))]
pub use first_install::FirstInstallControlError;

/// Plain user-facing notice when App schedules and incoming App events are held closed because
/// their saved data could not be read (no paths, no internal names).
pub const SCHEDULED_EVENTS_CLOSED_NOTICE: &str = "App schedules and incoming App events are paused because their saved data could not be read. Restore the data, and they will resume automatically.";

/// See `AppControlService::admit_reply`.
pub const REPLY_ADMISSION_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Wait briefly, but never past the call's own deadline.
pub fn reply_wait(remaining: std::time::Duration) -> std::time::Duration {
    remaining.min(REPLY_ADMISSION_WAIT)
}

pub async fn admit_within(
    admission: &Arc<Semaphore>,
    wait: std::time::Duration,
) -> Result<tokio::sync::OwnedSemaphorePermit, AppRequestErrorCode> {
    tokio::time::timeout(wait, Arc::clone(admission).acquire_owned())
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(AppRequestErrorCode::Busy)
}

#[derive(Clone)]
#[allow(
    clippy::type_complexity,
    reason = "Keep the explicit AppControlService state or return type at the existing boundary"
)]
pub struct AppControlService {
    pub store: DurableKernelStateStore,
    pub request_receipts: request_receipts::AppRequestReceipts,
    pub uploads: super::app_package_upload_control::AppPackageUploadControl,
    pub preparation: super::app_package_preparation::AppPackagePreparation,
    pub admission: Arc<Semaphore>,
    pub event_pump: super::app_event_pump::AppEventPump,
    pub wake_pump: super::app_wake_pump::AppWakePump,
    pub wake_scheduler: Arc<Semaphore>,
    pub scheduled_events:
        Arc<std::sync::OnceLock<chariox_app_runtime::scheduled_events::ScheduledEventStore>>,
    pub pending_schedule_enrollments: Arc<std::sync::Mutex<Vec<(String, String)>>>,
    pub has_pending_schedule_enrollment: Arc<std::sync::atomic::AtomicBool>,
    pub scheduled_events_unreadable: Arc<std::sync::atomic::AtomicBool>,
    pub scheduled_dispatch_lock: Arc<tokio::sync::Mutex<()>>,
    pub schedule_capabilities_cache:
        Arc<super::app_scheduled_events_runtime::ScheduleCapabilitiesCache>,
    pub views: super::app_views::AppViews,
    pub user_views: super::user_app_views::UserAppViews,
    pub client_views: super::client_app_views::ClientAppViews,
    pub client_view_vault: super::client_app_view_vault::ClientAppViewVaultRegistry,
    /// By owner: what to say about built-in Apps this start could not add.
    pub builtin_apps_missing: Arc<std::sync::Mutex<std::collections::BTreeMap<String, String>>>,
    #[cfg(any(test, feature = "test-support"))]
    pub vault_config: crate::config::UserCredentialVaultConfig,
    pub validation_pump: super::app_wake_pump::AppWakePump,
    /// Shown prompts: operation → (owner, the session showing it once known).
    pub validation_prompts:
        Arc<std::sync::Mutex<std::collections::BTreeMap<String, (String, Option<String>)>>>,
    pub publishers: super::app_publisher_control::AppPublisherControl,
    pub folder_grants: super::app_folder_grants::AppFolderGrantsControl,
    pub approved_operations: super::app_approved_operations::ApprovedOperations,
    pub confirmation_inputs: super::app_tcp::fence::AppConfirmationInputStore,
    pub oauth_flows: super::app_oauth::AppOAuthFlowRegistry,
    /// Running Store installs, for the pages that show their progress.
    pub store_installs: super::store::progress::StoreInstalls,
    /// Agents with a delayed App catalog refresh pending (at most one each).
    pub catalog_refreshes: Arc<std::sync::Mutex<std::collections::HashSet<String>>>,
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    pub workers: workers::ActiveWorkers,
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    pub lifecycle: super::app_lifecycle::AppLifecycleService,
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    pub installs: super::app_install_control::AppInstallControl,
    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    pub dev_push: super::app_dev_push::AppDevPushControl,
    /// Tests only: the App storage uninstall deletes from, once a test gave
    /// this kernel one; until then, the platform's.
    #[cfg(any(test, feature = "test-support"))]
    pub fixture_storage: Arc<std::sync::OnceLock<FixtureAppStorage>>,
}

impl AppControlService {
    #[cfg(any(test, feature = "test-support"))]
    pub fn new(store: DurableKernelStateStore) -> Self {
        let kernel_id = format!("test-{}", store.path().display());
        Self::with_vault_config(
            store,
            crate::config::UserCredentialVaultConfig {
                backend: crate::config::CredentialVaultBackend::ProcessMemory,
                ..Default::default()
            },
            kernel_id,
        )
    }
    pub fn with_vault_config(
        store: DurableKernelStateStore,
        vault_config: crate::config::UserCredentialVaultConfig,
        kernel_id: String,
    ) -> Self {
        let uploads = super::app_package_upload_control::AppPackageUploadControl::new(
            store.path().to_path_buf(),
        );
        let admission = Arc::new(Semaphore::new(8));
        let event_pump = super::app_event_pump::AppEventPump::new();
        let publishers = super::app_publisher_control::AppPublisherControl::new(
            store.clone(),
            admission.clone(),
        );
        let views = super::app_views::AppViews::default();
        let user_views = super::user_app_views::UserAppViews::default();
        let client_view_vault = super::client_app_view_vault::ClientAppViewVaultRegistry::new();
        let handoff_notifier = {
            let user_views = user_views.clone();
            Arc::new(move |owner: &str| user_views.record_change(owner))
        };
        let client_views = super::client_app_views::ClientAppViews::open_durable_with_notifier(
            &store.path().with_extension("client-app-view-handoff.db"),
            Some(handoff_notifier),
        )
        .with_vault_views(views.clone(), user_views.clone(), client_view_vault.clone());
        let confirmation_inputs = super::app_tcp::fence::AppConfirmationInputStore::default();
        let oauth_flows = super::app_oauth::AppOAuthFlowRegistry::default();
        let folder_grants = super::app_folder_grants::AppFolderGrantsControl::new(
            store.path().with_extension("app-folder-grants.sqlite"),
        );
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        let workers = workers::ActiveWorkers::default();
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        let worker_publisher = AppWorkerPublisher::new(workers.clone(), event_pump.clone())
            .with_handoff(client_views.handoff_handle());
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        let committed_requests = worker_publisher.committed_requests_handle();
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        let lifecycle = super::app_lifecycle::AppLifecycleService::new(
            store.clone(),
            admission.clone(),
            worker_publisher,
            folder_grants.clone(),
        );
        let preparation = super::app_package_preparation::AppPackagePreparation::new(
            store.clone(),
            uploads.clone(),
            vault_config.clone(),
            kernel_id,
        );
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        let installs = super::app_install_control::AppInstallControl::new_with_committed_requests(
            store.clone(),
            preparation.clone(),
            admission.clone(),
            lifecycle.clone(),
            client_views.handoff_handle(),
            committed_requests,
        );
        let request_receipts = request_receipts::AppRequestReceipts::new(
            store.path().with_extension("app-command-results.jsonl"),
        );
        Self {
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            dev_push: super::app_dev_push::AppDevPushControl::new(
                store.clone(),
                uploads.clone(),
                installs.clone(),
                admission.clone(),
            ),
            request_receipts,
            preparation,
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            installs,
            uploads,
            store,
            admission,
            event_pump,
            wake_pump: Default::default(),
            wake_scheduler: Arc::new(Semaphore::new(1)),
            scheduled_events: Arc::new(std::sync::OnceLock::new()),
            pending_schedule_enrollments: Arc::new(std::sync::Mutex::new(Vec::new())),
            has_pending_schedule_enrollment: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            scheduled_events_unreadable: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            scheduled_dispatch_lock: Arc::new(tokio::sync::Mutex::new(())),
            schedule_capabilities_cache: Arc::new(
                super::app_scheduled_events_runtime::ScheduleCapabilitiesCache::default(),
            ),
            views,
            user_views,
            client_views,
            client_view_vault,
            builtin_apps_missing: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            vault_config,
            validation_pump: Default::default(),
            validation_prompts: Default::default(),
            publishers,
            folder_grants,
            approved_operations: Default::default(),
            confirmation_inputs,
            oauth_flows,
            store_installs: Default::default(),
            catalog_refreshes: Default::default(),
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            workers,
            #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
            lifecycle,
            #[cfg(any(test, feature = "test-support"))]
            fixture_storage: Default::default(),
        }
    }

    /// Tests only: from now on this kernel deletes App storage from the
    /// returned fixture instead of the platform's. Every call returns the same
    /// fixture.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_app_storage(&self) -> FixtureAppStorage {
        self.fixture_storage.get_or_init(Default::default).clone()
    }

    /// Tests only: the fixture storage, once `fixture_app_storage` gave one.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_storage(&self) -> Option<&FixtureAppStorage> {
        self.fixture_storage.get()
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    pub fn lifecycle(&self) -> &super::app_lifecycle::AppLifecycleService {
        &self.lifecycle
    }

    #[cfg(all(
        any(test, feature = "test-support"),
        any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))
    ))]
    pub fn fixture_node_runtime(&self, worker: std::path::PathBuf, node: std::path::PathBuf) {
        self.preparation
            .fixture_node_runtime(worker.clone(), node.clone());
        self.lifecycle.fixture_node_runtime(worker, node);
    }

    pub fn folder_grants(&self) -> &super::app_folder_grants::AppFolderGrantsControl {
        &self.folder_grants
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    pub fn installs(&self) -> &super::app_install_control::AppInstallControl {
        &self.installs
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    pub fn dev_push(&self) -> &super::app_dev_push::AppDevPushControl {
        &self.dev_push
    }

    /// Protocol 367: verifies deployment releases from the local release store.
    pub fn preparation(&self) -> &super::app_package_preparation::AppPackagePreparation {
        &self.preparation
    }

    pub fn schedule_maintenance(&self) {
        self.uploads.schedule_maintenance(&self.admission);
    }

    pub fn store_installs(&self) -> &super::store::progress::StoreInstalls {
        &self.store_installs
    }

    pub fn publishers(&self) -> &super::app_publisher_control::AppPublisherControl {
        &self.publishers
    }

    pub fn builtin_apps_missing(&self, owner: &str) -> Option<String> {
        let mut parts: Vec<String> = Vec::new();
        if let Some(missing) = self
            .builtin_apps_missing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(owner)
            .cloned()
        {
            parts.push(missing);
        }
        if let Some(notice) = self.folder_grants.blocked_notice_for(owner) {
            parts.push(notice);
        }
        if let Some(notice) = self.scheduled_events_blocked_notice_for(owner) {
            parts.push(notice);
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" "))
        }
    }

    fn scheduled_events_blocked_notice_for(&self, owner: &str) -> Option<String> {
        if self
            .scheduled_events_unreadable
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Some(SCHEDULED_EVENTS_CLOSED_NOTICE.to_owned());
        }
        if !self
            .has_pending_schedule_enrollment
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return None;
        }
        let pending = self
            .pending_schedule_enrollments
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pending
            .iter()
            .any(|(_, new)| new == owner)
            .then(|| SCHEDULED_EVENTS_CLOSED_NOTICE.to_owned())
    }

    /// Retries any deferred App sidecar enrollments or unreadable sidecar opens
    /// without blocking normal healthy paths.
    pub fn retry_pending_sidecar_enrollments(&self) {
        self.folder_grants.retry_pending_enrollments();
        if self
            .has_pending_schedule_enrollment
            .load(std::sync::atomic::Ordering::Acquire)
            || self
                .scheduled_events_unreadable
                .load(std::sync::atomic::Ordering::Acquire)
        {
            let _ = self.scheduled_events();
        }
    }

    #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
    pub fn set_builtin_apps_missing(&self, owner: &str, notice: Option<String>) {
        let mut missing = self
            .builtin_apps_missing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match notice {
            Some(notice) => missing.insert(owner.to_owned(), notice),
            None => missing.remove(owner),
        };
    }

    pub fn event_pump(&self) -> &super::app_event_pump::AppEventPump {
        &self.event_pump
    }

    pub fn confirmation_inputs(&self) -> &super::app_tcp::fence::AppConfirmationInputStore {
        &self.confirmation_inputs
    }

    pub fn oauth_flows(&self) -> &super::app_oauth::AppOAuthFlowRegistry {
        &self.oauth_flows
    }

    /// Shared across runtime clones: only one wake scheduler may run.
    pub fn reserve_wake_scheduler(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        self.wake_scheduler.clone().try_acquire_owned().ok()
    }

    pub fn wake_pump(&self) -> &super::app_wake_pump::AppWakePump {
        &self.wake_pump
    }

    pub fn client_view_vault(&self) -> &super::client_app_view_vault::ClientAppViewVaultRegistry {
        &self.client_view_vault
    }

    pub fn scheduled_dispatch_lock(&self) -> &Arc<tokio::sync::Mutex<()>> {
        &self.scheduled_dispatch_lock
    }

    pub fn schedule_capabilities_cache(
        &self,
    ) -> &Arc<super::app_scheduled_events_runtime::ScheduleCapabilitiesCache> {
        &self.schedule_capabilities_cache
    }

    pub fn scheduled_events_path(&self) -> std::path::PathBuf {
        self.store
            .path()
            .with_extension("app-scheduled-events.sqlite")
    }

    pub(crate) fn enroll_scheduled_events_or_defer(
        &self,
        old: &str,
        new: &str,
    ) -> Result<(), chariox_app_runtime::scheduled_events::ScheduledEventError> {
        if old == new {
            return Ok(());
        }
        let mut pending = self
            .pending_schedule_enrollments
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let has_state = self.scheduled_events.get().is_some()
            || !pending.is_empty()
            || super::app_folder_grants::path_exists_or_unreadable(&self.scheduled_events_path());
        if !has_state {
            return Ok(());
        }
        let pair = (old.to_owned(), new.to_owned());
        if !pending.contains(&pair) {
            pending.push(pair);
        }
        self.has_pending_schedule_enrollment
            .store(true, std::sync::atomic::Ordering::Release);
        self.drain_pending_schedule_enrollments_locked(&mut pending)
    }

    fn drain_pending_schedule_enrollments_locked(
        &self,
        pending: &mut Vec<(String, String)>,
    ) -> Result<(), chariox_app_runtime::scheduled_events::ScheduledEventError> {
        if pending.is_empty() {
            self.has_pending_schedule_enrollment
                .store(false, std::sync::atomic::Ordering::Release);
            return Ok(());
        }
        if let Some(existing) = self.scheduled_events.get() {
            while let Some((old, new)) = pending.first().cloned() {
                existing.enroll_owner(&old, &new)?;
                self.schedule_capabilities_cache.invalidate_owner(&old);
                self.schedule_capabilities_cache.invalidate_owner(&new);
                pending.remove(0);
            }
        } else {
            let path = self.scheduled_events_path();
            let existed_before = super::app_folder_grants::path_exists_or_unreadable(&path);
            if let Err(err) = super::app_folder_grants::validate_existing_sqlite_file(&path) {
                self.scheduled_events_unreadable
                    .store(true, std::sync::atomic::Ordering::Release);
                return Err(sqlite_notadb_error(err));
            }
            let opened =
                match chariox_app_runtime::scheduled_events::ScheduledEventStore::open(&path) {
                    Ok(store) => store,
                    Err(err) => {
                        super::app_folder_grants::cleanup_empty_new_sqlite_file(
                            &path,
                            existed_before,
                        );
                        self.scheduled_events_unreadable
                            .store(true, std::sync::atomic::Ordering::Release);
                        return Err(err);
                    }
                };
            while let Some((old, new)) = pending.first().cloned() {
                if let Err(err) = opened.enroll_owner(&old, &new) {
                    self.scheduled_events_unreadable
                        .store(true, std::sync::atomic::Ordering::Release);
                    return Err(err);
                }
                self.schedule_capabilities_cache.invalidate_owner(&old);
                self.schedule_capabilities_cache.invalidate_owner(&new);
                pending.remove(0);
            }
            let _ = self.scheduled_events.set(opened);
        }
        self.has_pending_schedule_enrollment
            .store(false, std::sync::atomic::Ordering::Release);
        self.scheduled_events_unreadable
            .store(false, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    pub fn scheduled_events(
        &self,
    ) -> Result<
        &chariox_app_runtime::scheduled_events::ScheduledEventStore,
        chariox_app_runtime::scheduled_events::ScheduledEventError,
    > {
        if !self
            .has_pending_schedule_enrollment
            .load(std::sync::atomic::Ordering::Acquire)
        {
            if let Some(existing) = self.scheduled_events.get() {
                self.scheduled_events_unreadable
                    .store(false, std::sync::atomic::Ordering::Release);
                return Ok(existing);
            }
        }
        let mut pending = self
            .pending_schedule_enrollments
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !pending.is_empty() {
            self.drain_pending_schedule_enrollments_locked(&mut pending)?;
        }
        if let Some(existing) = self.scheduled_events.get() {
            self.scheduled_events_unreadable
                .store(false, std::sync::atomic::Ordering::Release);
            return Ok(existing);
        }
        let path = self.scheduled_events_path();
        let existed_before = super::app_folder_grants::path_exists_or_unreadable(&path);
        if let Err(err) = super::app_folder_grants::validate_existing_sqlite_file(&path) {
            self.scheduled_events_unreadable
                .store(true, std::sync::atomic::Ordering::Release);
            return Err(sqlite_notadb_error(err));
        }
        let opened = match chariox_app_runtime::scheduled_events::ScheduledEventStore::open(&path) {
            Ok(store) => store,
            Err(err) => {
                super::app_folder_grants::cleanup_empty_new_sqlite_file(&path, existed_before);
                self.scheduled_events_unreadable
                    .store(true, std::sync::atomic::Ordering::Release);
                return Err(err);
            }
        };
        self.scheduled_events_unreadable
            .store(false, std::sync::atomic::Ordering::Release);
        Ok(self.scheduled_events.get_or_init(|| opened))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn init_scheduled_events_with_limits(
        &self,
        limits: chariox_app_runtime::scheduled_events::ScheduleLimits,
    ) -> Result<
        &chariox_app_runtime::scheduled_events::ScheduledEventStore,
        chariox_app_runtime::scheduled_events::ScheduledEventError,
    > {
        let path = self
            .store
            .path()
            .with_extension("app-scheduled-events.sqlite");
        let opened = chariox_app_runtime::scheduled_events::ScheduledEventStore::open_with_limits(
            &path, limits,
        )?;
        Ok(self.scheduled_events.get_or_init(|| opened))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn client_view_request(
        &self,
        owner: &str,
        request: crate::local::ClientAppViewRequest,
    ) -> Result<crate::local::ClientAppViewResponse, crate::local::AppRequestErrorCode> {
        self.client_view_request_with_vault_config(owner, request, &self.vault_config)
            .await
    }

    pub async fn client_view_request_with_vault_config(
        &self,
        owner: &str,
        request: crate::local::ClientAppViewRequest,
        vault_config: &crate::config::UserCredentialVaultConfig,
    ) -> Result<crate::local::ClientAppViewResponse, crate::local::AppRequestErrorCode> {
        if let crate::local::ClientAppViewRequest::Open { installation_id } = request {
            // Keep held Open alive across the actual handoff and replacement
            // lifetime (prepare callback, old-worker drain, preparation/admission
            // queuing, and commit) with no App permit held while awaiting; caller
            // request cancellation drops the waiter cleanly.
            loop {
                let permit = self.try_admit()?;
                let (views, store, owner_owned, inst_owned) = (
                    self.client_views.clone(),
                    self.store.clone(),
                    owner.to_owned(),
                    installation_id.clone(),
                );
                let step = tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    views.open_or_held(&store, &owner_owned, &inst_owned)
                })
                .await
                .map_err(|_| crate::local::AppRequestErrorCode::StorageUnavailable)??;
                match step {
                    Ok(response) => return Ok(response),
                    Err(waiter) => {
                        // Blocking permit is already released before awaiting the handoff barrier.
                        waiter
                            .wait()
                            .await
                            .map_err(|_| crate::local::AppRequestErrorCode::StorageUnavailable)?;
                    }
                }
            }
        }
        let permit = self.try_admit()?;
        let (views, store, vault_config, owner) = (
            self.client_views.clone(),
            self.store.clone(),
            vault_config.clone(),
            owner.to_owned(),
        );
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            views.handle(&store, &vault_config, &owner, request)
        })
        .await
        .map_err(|_| crate::local::AppRequestErrorCode::StorageUnavailable)?
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn client_views(&self) -> &super::client_app_views::ClientAppViews {
        &self.client_views
    }

    pub fn user_views(&self) -> &super::user_app_views::UserAppViews {
        &self.user_views
    }

    /// Kernel-authoritative visibility across every attached client (desktop,
    /// phone, browser, CLI/terminal user views, and projected Room App Tabs).
    pub fn has_visible_app_view(&self, owner: &str, installation: &str) -> bool {
        self.user_views.has_open_view(owner, installation)
            || self.views.has_open_view(owner, installation)
    }

    pub fn handoff_handle(&self) -> super::client_app_views::HandoffSlotHandle {
        self.client_views.handoff_handle()
    }

    pub fn views(&self) -> &super::app_views::AppViews {
        &self.views
    }

    pub fn validation_pump(&self) -> &super::app_wake_pump::AppWakePump {
        &self.validation_pump
    }

    /// At most one live approval per validation operation, and a few per
    /// owner, so App validations never crowd out the owner's install and
    /// publisher approvals.
    pub fn begin_validation_prompt(&self, operation_id: &str, owner: &str) -> bool {
        const PER_OWNER: usize = 4;
        const TOTAL: usize = 16;
        let mut prompts = self
            .validation_prompts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if prompts.contains_key(operation_id)
            || prompts.len() >= TOTAL
            || prompts.values().filter(|(live, _)| live == owner).count() >= PER_OWNER
        {
            return false;
        }
        prompts.insert(operation_id.to_owned(), (owner.to_owned(), None));
        true
    }

    /// Records which session shows the prompt, so an answer from any other
    /// session closes it there.
    pub fn show_validation_prompt(&self, operation_id: &str, session: &str) {
        if let Some(prompt) = self
            .validation_prompts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_mut(operation_id)
        {
            prompt.1 = Some(session.to_owned());
        }
    }

    pub fn validation_prompt_session(&self, operation_id: &str) -> Option<String> {
        self.validation_prompts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(operation_id)?
            .1
            .clone()
    }

    /// The shown prompts of operations whose ids start with `prefix`, with the session that shows each.
    pub fn shown_validation_prompts(&self, prefix: &str) -> Vec<(String, String)> {
        self.validation_prompts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|(operation_id, _)| operation_id.starts_with(prefix))
            .filter_map(|(operation_id, (_, session))| {
                Some((operation_id.clone(), session.clone()?))
            })
            .collect()
    }

    pub fn end_validation_prompt(&self, operation_id: &str) {
        self.validation_prompts
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(operation_id);
    }

    pub fn approved_operations(&self) -> &super::app_approved_operations::ApprovedOperations {
        &self.approved_operations
    }

    pub fn admission(&self) -> Arc<Semaphore> {
        Arc::clone(&self.admission)
    }

    pub fn try_admit(&self) -> Result<tokio::sync::OwnedSemaphorePermit, AppRequestErrorCode> {
        Arc::clone(&self.admission)
            .try_acquire_owned()
            .map_err(|_| AppRequestErrorCode::Busy)
    }

    /// Admission for recording a call the App already answered: it waits
    /// briefly instead of failing at once, so momentary contention does not
    /// throw away a completed call's result. It never waits past the call's
    /// own deadline (`remaining`), after which the answer would be refused
    /// as late although the App did answer.
    pub async fn admit_reply(
        &self,
        remaining: std::time::Duration,
    ) -> Result<tokio::sync::OwnedSemaphorePermit, AppRequestErrorCode> {
        admit_within(&self.admission, reply_wait(remaining)).await
    }

    /// Waits for an App admission slot.
    pub async fn admit(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        Arc::clone(&self.admission).acquire_owned().await.ok()
    }

    /// True when the caller should schedule the agent's delayed App catalog
    /// refresh: none is pending yet.
    pub fn begin_catalog_refresh(&self, agent: &str) -> bool {
        self.catalog_refreshes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(agent.to_owned())
    }

    pub fn end_catalog_refresh(&self, agent: &str) {
        self.catalog_refreshes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(agent);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn catalog_refresh_pending(&self, agent: &str) -> bool {
        self.catalog_refreshes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(agent)
    }

    pub async fn execute(
        &self,
        command: &KernelCommand,
        request: &LocalDaemonRequest,
    ) -> Option<LocalDaemonResponse> {
        if !matches!(
            request,
            LocalDaemonRequest::ListAppInstallations(_)
                | LocalDaemonRequest::GetAppInstallation(_)
                | LocalDaemonRequest::GetAppInstallationJournal(_)
                | LocalDaemonRequest::BeginAppPackageUpload(_)
                | LocalDaemonRequest::PutAppPackageUploadChunk(_)
                | LocalDaemonRequest::GetAppPackageUpload(_)
                | LocalDaemonRequest::AbortAppPackageUpload(_)
        ) {
            return None;
        }
        let owner = match owner(command) {
            Ok(owner) => owner,
            Err(code) => return Some(failed(code)),
        };
        let permit = match Arc::clone(&self.admission).try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => return Some(failed(AppRequestErrorCode::Busy)),
        };
        match uploads::command(request) {
            Ok(Some(upload)) => {
                return Some(match self.uploads.execute(owner, upload, permit).await {
                    Ok(status) => uploads::response(status),
                    Err(error) => failed(uploads::error_code(error)),
                });
            }
            Err(code) => return Some(failed(code)),
            Ok(None) => {}
        }
        let control = self.clone();
        let request = request.clone();
        Some(
            match tokio::task::spawn_blocking(move || {
                // Kept by the task even if the client disconnects or cancels await.
                let _permit = permit;
                if matches!(request, LocalDaemonRequest::ListAppInstallations(_)) {
                    control.retry_pending_sidecar_enrollments();
                }
                let builtin_apps_missing = control.builtin_apps_missing(&owner);
                read(&control.store, &owner, request, builtin_apps_missing).unwrap_or_else(failed)
            })
            .await
            {
                Ok(response) => response,
                Err(_) => failed(AppRequestErrorCode::StorageUnavailable),
            },
        )
    }
}

pub fn owner(command: &KernelCommand) -> Result<String, AppRequestErrorCode> {
    let caller = &command.caller;
    if matches!(caller.caller_kind, KernelCallerKind::HostedService) {
        return Err(AppRequestErrorCode::Unauthorized);
    }
    if let Some(owner) = caller.user_id.as_deref() {
        if valid_identity(owner) {
            return Ok(owner.to_owned());
        }
        return Err(AppRequestErrorCode::Unauthorized);
    }
    if matches!(
        command.source,
        KernelCommandSource::LocalCli | KernelCommandSource::LocalIpc
    ) && matches!(caller.caller_kind, KernelCallerKind::LocalClient)
    {
        return Ok(DEFAULT_LOCAL_USER_ID.to_owned());
    }
    // Unverified remote callers must never inherit the default local identity.
    Err(AppRequestErrorCode::Unauthorized)
}

pub fn valid_identity(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 128 && !value.chars().any(char::is_control)
}

pub fn read(
    store: &DurableKernelStateStore,
    owner: &str,
    request: LocalDaemonRequest,
    builtin_apps_missing: Option<String>,
) -> Result<LocalDaemonResponse, AppRequestErrorCode> {
    match request {
        LocalDaemonRequest::ListAppInstallations(request) => {
            let limit = request.limit.unwrap_or(50) as usize;
            if !(1..=100).contains(&limit)
                || request
                    .after
                    .as_deref()
                    .is_some_and(|id| !valid_identity(id))
            {
                return Err(AppRequestErrorCode::InvalidRequest);
            }
            // Protocol 367: deployment copies belong to their deployment.
            let page = store
                .list_app_installations_without_copies(owner, request.after.as_deref(), limit)
                .map_err(registry_error)?;
            Ok(LocalDaemonResponse::AppInstallationsListed {
                installations: page
                    .installations
                    .into_iter()
                    .map(|installation| {
                        projection::installation_with_events(store, owner, installation)
                    })
                    .collect(),
                next_cursor: page.next_cursor,
                builtin_apps_missing,
            })
        }
        LocalDaemonRequest::GetAppInstallation(request) => {
            if !valid_identity(&request.installation_id) {
                return Err(AppRequestErrorCode::InvalidRequest);
            }
            let installation = store
                .get_app_installation(owner, &request.installation_id)
                .map_err(registry_error)?;
            Ok(LocalDaemonResponse::AppInstallation {
                installation: projection::installation_with_events(store, owner, installation),
            })
        }
        LocalDaemonRequest::GetAppInstallationJournal(request) => {
            if !valid_identity(&request.installation_id) {
                return Err(AppRequestErrorCode::InvalidRequest);
            }
            let updates = store
                .app_installation_journal(owner, &request.installation_id)
                .map_err(registry_error)?;
            Ok(LocalDaemonResponse::AppInstallationJournal {
                installation_id: request.installation_id,
                updates: updates.into_iter().map(projection::update).collect(),
            })
        }
        _ => Err(AppRequestErrorCode::InvalidRequest),
    }
}

pub fn installation_summary(
    value: chariox_app_runtime::installation::Installation,
) -> AppInstallationSummary {
    projection::installation(value)
}

pub fn registry_error(error: AppRegistryError) -> AppRequestErrorCode {
    match error {
        AppRegistryError::Registry(InstallationError::NotFound) => AppRequestErrorCode::NotFound,
        // Caller fields were validated before the read. Residual invariant
        // failures describe persisted state, not a request the user can fix.
        _ => AppRequestErrorCode::StorageUnavailable,
    }
}

pub fn failed(code: AppRequestErrorCode) -> LocalDaemonResponse {
    LocalDaemonResponse::AppRequestFailed { code }
}

fn sqlite_notadb_error(
    err: std::io::Error,
) -> chariox_app_runtime::scheduled_events::ScheduledEventError {
    chariox_app_runtime::scheduled_events::ScheduledEventError::Database(
        rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_NOTADB),
            Some(err.to_string()),
        ),
    )
}

impl chariox_kernel_base::app::upper_services::AppControlPort for AppControlService {
    fn enroll_owner(&self, old: &str, new: &str) -> Result<(), crate::error::DaemonError> {
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        {
            AppControlService::enroll_owner(self, old, new)
        }
        #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
        {
            let _ = (old, new);
            Ok(())
        }
    }

    fn pause_folder_grant_revocation(&self) -> Box<dyn Send + Sync> {
        Box::new(self.folder_grants.pause_revocation_for_enrollment())
    }

    fn app_extension_tools_for_agent(
        &self,
        agent: &crate::agent::AgentInstance,
        occupied: &std::collections::BTreeSet<String>,
    ) -> Result<Vec<crate::extension::RemoteExtensionTool>, crate::error::DaemonError> {
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        {
            AppControlService::app_extension_tools_for_agent(self, agent, occupied).map_err(
                |error| crate::error::DaemonError::LocalTransport {
                    operation: "remote App tool catalog",
                    message: error.to_string(),
                },
            )
        }
        #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
        {
            let _ = (agent, occupied);
            Ok(Vec::new())
        }
    }

    fn turned_off_for(&self, agent: &crate::agent::AgentInstance) -> Vec<String> {
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        {
            AppControlService::turned_off_for(self, agent)
        }
        #[cfg(not(any(target_os = "macos", all(target_os = "linux", target_env = "gnu"))))]
        {
            let _ = agent;
            Vec::new()
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
