// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Retained owners for approved first installs and active-generation restarts.
//! Data migrations and terminal approval projection remain separate duties.
pub mod authority_check;
pub mod first_install;
pub mod manual_stop;
pub mod notifications;
pub mod operations;
pub mod owner;
pub mod ownership;
pub mod recovery;
pub mod restore;
pub mod start;
pub mod uninstall;
use crate::{
    durable_state::{
        app_installation_operations::{ApprovedFirstInstall, InstallOperationError, InstallPhase},
        app_worker_lifecycle::{ActiveStartAdmission, LifecycleStoreError, WorkerPhase},
        DurableKernelStateStore,
    },
    runtime::{
        app_control::AppWorkerPublisher,
        app_operation_budget::{AppOperationBudget, AppOperationStopped},
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};
use tokio::{
    runtime::Handle,
    sync::{OwnedSemaphorePermit, Semaphore},
};

pub const RECOVERY_INTERVAL: Duration = Duration::from_secs(5);
pub type Key = (String, String);
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LifecycleError {
    #[error("app_lifecycle_busy")]
    Busy,
    /// Real host or cgroup memory pressure prevented starting another worker;
    /// suspending an idle background App relieves it.
    #[error("app_lifecycle_live_limit")]
    LiveLimit,
    #[error("app_lifecycle_stopped")]
    Stopped,
    /// The operation's fixed budget ran out, for example while a large App
    /// compiled on a slow machine. The compiled cache is kept for a retry.
    #[error("app_lifecycle_deadline")]
    Deadline,
    /// Work must wait through restart backoff.
    #[error("app_lifecycle_restart_deferred")]
    RestartDeferred,
    #[error("app_lifecycle_quarantined")]
    Quarantined,
    #[error("app_lifecycle_authority")]
    Authority,
    #[error("app_lifecycle_storage")]
    Storage,
    #[error("app_lifecycle_preparation")]
    Preparation,
    #[error("app_install_package_incompatible_contract")]
    IncompatibleContract,
    #[error("{0}")]
    Wasm(&'static str),
    #[error("app_lifecycle_registration")]
    Registration,
    #[error("app_lifecycle_registration_cancelled")]
    RegistrationCancelled,
    /// The update's data migration failed: the App's own code names why.
    #[error("{0}")]
    Migration(crate::runtime::app_worker::MigrationFailure),
    /// Readiness exceeded its bounded wait. The owner is reaped; a fresh
    /// explicit start can retry the committed generation on the same kernel.
    #[error("app_lifecycle_registration_deadline")]
    RegistrationDeadline,
    #[error("app_lifecycle_health")]
    Health,
    #[error("app_install_commit_unknown")]
    CommitUnknown,
    #[error("app_lifecycle_startup")]
    Startup,
    #[error("app_lifecycle_notification")]
    Notification,
    #[error("app_lifecycle_notification_not_dispatched")]
    NotificationNotDispatched,
    #[error("app_lifecycle_supervisor")]
    Supervisor,
}
impl LifecycleError {
    /// The stored failure of a start that ended with this error. An expired
    /// budget names the step it ran out in; every other error is its own code.
    pub fn failure_code(self, step: Step) -> String {
        match self {
            Self::Deadline => format!("app_lifecycle_deadline_{}", step.code()),
            other => other.to_string(),
        }
    }
}
impl From<AppOperationStopped> for LifecycleError {
    fn from(stopped: AppOperationStopped) -> Self {
        match stopped {
            AppOperationStopped::Cancelled => Self::Stopped,
            AppOperationStopped::Deadline => Self::Deadline,
        }
    }
}
impl From<LifecycleStoreError> for LifecycleError {
    fn from(value: LifecycleStoreError) -> Self {
        match value {
            LifecycleStoreError::Storage => Self::Storage,
            LifecycleStoreError::Stopped => Self::Stopped,
            LifecycleStoreError::Deadline => Self::Deadline,
            LifecycleStoreError::Stale => Self::Authority,
        }
    }
}
impl From<InstallOperationError> for LifecycleError {
    fn from(value: InstallOperationError) -> Self {
        match value {
            InstallOperationError::CommitUnknown => Self::CommitUnknown,
            InstallOperationError::Storage => Self::Storage,
            InstallOperationError::Stopped => Self::Stopped,
            InstallOperationError::Deadline => Self::Deadline,
            InstallOperationError::Limit => Self::Busy,
            _ => Self::Authority,
        }
    }
}
#[derive(Clone)]
pub enum StartKind {
    Active {
        recovery: bool,
    },
    /// A supervised install operation. `replace` is a local update: the
    /// installation's current worker is drained (not user-stopped) first.
    First {
        request_id: String,
        replace: bool,
        base_generation: u64,
        generation: u64,
    },
}
pub type Result<T> = std::result::Result<T, LifecycleError>;
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartDisposition {
    Starting { attempt: String },
    Existing { attempt: String },
}

#[derive(Clone)]
pub struct AppLifecycleService(pub Arc<Inner>);
pub struct Inner {
    pub http_limits: Arc<crate::runtime::app_http::HttpLimits>,
    /// The kernel's config, for App actions through event generator
    /// connections (protocol 359); attached once when the kernel starts.
    pub event_config: EventConfig,
    /// The kernel handle an App's `eventRouting` calls act through (protocol
    /// 1011); attached once when the kernel starts.
    pub routing_host: crate::runtime::app_event_routing_broker::RoutingHostSlot,
    pub store: DurableKernelStateStore,
    pub folder_grants: crate::runtime::app_folder_grants::AppFolderGrantsControl,
    pub publisher: AppWorkerPublisher,
    pub admission: Arc<Semaphore>,
    pub preparation: Arc<Semaphore>,
    pub stopped: AtomicBool,
    pub entries: Mutex<BTreeMap<Key, Arc<Entry>>>,
    pub operations: Mutex<BTreeSet<Key>>,
    pub shutdown: Mutex<()>,
    pub maintenance: Mutex<Maintenance>,
    #[cfg(any(test, feature = "test-support"))]
    pub fixture: Mutex<Option<start::FixturePlatform>>,
    #[cfg(any(test, feature = "test-support"))]
    pub node_runtime: Mutex<Option<(std::path::PathBuf, std::path::PathBuf)>>,
    #[cfg(any(test, feature = "test-support"))]
    pub claim_checkpoint: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    #[cfg(any(test, feature = "test-support"))]
    pub start_checkpoint: Mutex<Option<StartObserver>>,
    #[cfg(any(test, feature = "test-support"))]
    pub prepare_update_checkpoint: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}
#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StartCheckpoint {
    BeforeClaim,
    BeforePublication,
}
#[cfg(any(test, feature = "test-support"))]
pub type StartObserver = Arc<dyn Fn(StartCheckpoint) + Send + Sync>;
pub struct Maintenance {
    pub running: bool,
    pub next: Instant,
    pub cursor: Option<Key>,
    pub first_cursor: Option<Key>,
    pub first_next: bool,
}
pub struct Entry {
    pub attempt: String,
    pub control: Arc<Control>,
    pub thread: Mutex<Option<JoinHandle<()>>>,
}
/// The kernel-side step a start is in. Only these are bounded by the start's
/// budget; compiling, spawning and readiness have their own bounds and failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Waiting for the durable start claim.
    Claim,
    /// Verifying the release and reserving its resources, before the worker.
    Prepare,
    /// Committing the healthy worker's generation and activating it.
    Commit,
}
impl Step {
    pub fn code(self) -> &'static str {
        match self {
            Self::Claim => "claim",
            Self::Prepare => "prepare",
            Self::Commit => "commit",
        }
    }
}
pub struct Control {
    pub step: Mutex<Step>,
    pub first_request: Option<String>,
    pub restore_data: Mutex<Option<chariox_app_runtime::worker_process::PrivateData>>,
    pub stop: AtomicBool,
    /// The stop is a local update replacing this owner's generation.
    pub update: AtomicBool,
    pub manual: AtomicBool,
    pub manual_committed: AtomicBool,
    /// Native ownership ended; terminal persistence/thread teardown may remain.
    pub retiring: AtomicBool,
    pub done: Mutex<bool>,
    pub wake: Condvar,
    pub notify: Arc<tokio::sync::Notify>,
    pub drain: Mutex<Option<crate::runtime::app_worker::AppWorkerDrain>>,
    pub notification: Mutex<Option<notifications::Request>>,
    pub idle: AtomicBool,
    pub idle_requested: AtomicBool,
    #[cfg(any(test, feature = "test-support"))]
    pub completion_checkpoint: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    #[cfg(any(test, feature = "test-support"))]
    pub idle_refusal_checkpoint: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}
pub struct Operation {
    pub inner: Arc<Inner>,
    pub key: Key,
}
pub type EventConfig =
    Arc<std::sync::OnceLock<crate::runtime::projection::DaemonConfigProjectionStore>>;

impl AppLifecycleService {
    /// The kernel's App HTTP pool, which also bounds the images a person loads in a view.
    pub fn http_limits(&self) -> &crate::runtime::app_http::HttpLimits {
        &self.0.http_limits
    }
    pub fn attach_event_config(
        &self,
        config: crate::runtime::projection::DaemonConfigProjectionStore,
    ) {
        let _ = self.0.event_config.set(config);
    }

    pub fn attach_routing_host(
        &self,
        host: &Arc<crate::runtime::app_event_routing_broker::RoutingHost>,
    ) {
        self.0.routing_host.attach(host);
    }

    pub fn new(
        store: DurableKernelStateStore,
        admission: Arc<Semaphore>,
        publisher: AppWorkerPublisher,
        folder_grants: crate::runtime::app_folder_grants::AppFolderGrantsControl,
    ) -> Self {
        Self(Arc::new(Inner {
            http_limits: Arc::new(crate::runtime::app_http::HttpLimits::default()),
            event_config: EventConfig::default(),
            routing_host: Default::default(),
            store,
            folder_grants,
            publisher,
            admission,
            preparation: Arc::new(Semaphore::new(1)),
            stopped: AtomicBool::new(false),
            entries: Mutex::new(BTreeMap::new()),
            operations: Mutex::new(BTreeSet::new()),
            shutdown: Mutex::new(()),
            maintenance: Mutex::new(Maintenance {
                running: false,
                next: Instant::now(),
                cursor: None,
                first_cursor: None,
                first_next: false,
            }),
            #[cfg(any(test, feature = "test-support"))]
            fixture: Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            node_runtime: Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            claim_checkpoint: Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            start_checkpoint: Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            prepare_update_checkpoint: Mutex::new(None),
        }))
    }

    /// Inject the built `chariox-app-node-worker` and `node` binaries for
    /// real contained Node v2 lifecycle tests without mutating `target/debug/deps`.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_node_runtime(&self, worker: std::path::PathBuf, node: std::path::PathBuf) {
        *self.0.node_runtime.lock().unwrap() = Some((worker, node));
    }

    /// Whether the machine currently has a usable Node.js App runtime (used to
    /// automatically recover Node Apps once Node.js 22+ is installed or restored).
    pub fn node_runtime_available(&self) -> bool {
        #[cfg(any(test, feature = "test-support"))]
        if let Some((worker, node)) = self
            .0
            .node_runtime
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return chariox_app_runtime::worker_process::node::NodeRuntime::open(&worker, &node)
                .is_ok();
        }
        chariox_app_runtime::worker_process::node::NodeRuntime::beside_kernel().is_ok()
    }

    /// MP-08/MP-11: hold a real cold start before callable publication.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_before_publication(&self, observe: Arc<dyn Fn() + Send + Sync>) {
        *self.0.start_checkpoint.lock().unwrap() = Some(Arc::new(move |at| {
            if at == StartCheckpoint::BeforePublication {
                observe();
            }
        }));
    }

    /// Reproduce a catalog retained when an idle App's startup fails.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_dormant_catalog(&self) {
        let catalog = self
            .0
            .store
            .active_app_event_catalog("alice", "installed")
            .unwrap();
        assert!(self
            .0
            .publisher
            .reserve_dormant("alice", catalog, serde_json::Value::Null)
            .unwrap()
            .commit());
    }

    /// Native inbox fixture, on the same owner/registration/health path.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_inbox_automation_workers(
        &self,
    ) -> Arc<Mutex<Vec<chariox_app_runtime::worker_process::test_fixture::Observation>>> {
        self.fixture_inbox_workers_with_mode(
            chariox_app_runtime::worker_process::test_fixture::Mode::LifecycleInboxAutomation,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_inbox_workers(
        &self,
    ) -> Arc<Mutex<Vec<chariox_app_runtime::worker_process::test_fixture::Observation>>> {
        self.fixture_inbox_workers_with_mode(
            chariox_app_runtime::worker_process::test_fixture::Mode::LifecycleInbox,
        )
    }

    /// Release the native fixture scratch before a deadlocked-writer subprocess exits.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_clear_workers(&self) {
        assert!(self.0.stopped.load(Ordering::Acquire));
        self.0.fixture.lock().unwrap().take();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture_inbox_workers_with_mode(
        &self,
        mode: chariox_app_runtime::worker_process::test_fixture::Mode,
    ) -> Arc<Mutex<Vec<chariox_app_runtime::worker_process::test_fixture::Observation>>> {
        let observations = Arc::new(Mutex::new(Vec::new()));
        *self.0.fixture.lock().unwrap() = Some(start::FixturePlatform {
            native: Arc::new(
                chariox_app_runtime::worker_process::test_fixture::Fixture::compile().unwrap(),
            ),
            fail_health: false,
            lifecycle: Some(mode),
            fail_migration: false,
            prepare_delay: Duration::ZERO,
            budget: None,
            stop_after_commit: false,
            fail_commit_unknown: false,
            observations: observations.clone(),
        });
        observations
    }
}
