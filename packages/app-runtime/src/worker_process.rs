//! Blocking ownership of a native App worker and its existing SDK channel.
//!
//! WASM preparation retains verified components, private storage and runtime
//! leases. The worker enters its native OS policy before guest execution.
//!
//! Spawn, wait, shutdown and Drop are blocking. The kernel must own this handle
//! on its bounded blocking service, never drop it on an async coordinator. A
//! cancellation clone is nonblocking; cancellation does not release admission.

pub mod gate;
mod monitor;
mod private_data;
pub use private_data::{
    PreparedDataReplace, PrivateData, PrivateDataError, TreeCopy, TreeFile, TreeLimits,
    DATA_QUOTA_BYTES,
};
pub mod node;
pub mod node_config;
mod record;
mod spawn;
#[cfg(feature = "test-fixtures")]
#[doc(hidden)]
pub mod test_fixture;
pub mod wasm;
pub mod wasm_config;
#[cfg(any(target_os = "macos", test))]
mod worker_platform;

use crate::wire::{Channel, Sender};
#[cfg(test)]
use record::LaunchRecord;
use std::{
    ffi::CString,
    fs::File,
    io::Write,
    os::unix::net::UnixStream,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Mutex,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

/// Opaque, kernel-owned launch preparation. It deliberately cannot be made
/// from a client executable path, boolean `verified`, or an App manifest.
pub struct PreparedWorker {
    program: CString,
    arguments: Vec<CString>,
    record: record::PreparedLaunch,
    // Open objects AND the domain's pinning lease survive through the caller's
    // lifecycle join, including broker drain after actual process/domain reap.
    _objects: Vec<File>,
    domain: Box<dyn ResourceDomain>,
}

/// Each worker's memory limit on both platforms. macOS terminates a worker its
/// monitor observes above it; Linux sets it as the worker cgroup's memory.max.
pub const WORKER_MEMORY_LIMIT_BYTES: u64 = 512 * 1024 * 1024;

/// The bootstrap's budget for all migration steps of one update; App startup
/// then gets its normal budget.
pub const MIGRATION_TIMEOUT_MS: u64 = 120_000;

/// To be implemented by the enrolled platform provisioner, not by callers of
/// WorkerProcess. Linux must own its exact cgroup + bundled bubblewrap namespace
/// domain; a process group alone cannot contain bubblewrap's nested session.
trait ResourceDomain: Send {
    /// The held writable data mount from the sealed platform preparation.
    /// Never reopen a worker-supplied path in the kernel's namespace.
    fn private_data_directory(&self) -> Result<File, WorkerError> {
        Err(WorkerError::Preparation)
    }
    /// The WASM launch retains the verified component, AOT artifact, config
    /// and private directory handles. These are supervisor inputs, not paths
    /// or descriptors selected by the App. The worker closes setup descriptors
    /// before entering its native containment and exposing the SDK channel.
    fn setup_descriptors(&self) -> &[File] {
        &[]
    }
    // Verification must be bounded and all cleanup methods nonpanicking.
    fn verify_before_continue(&mut self, launcher_pid: libc::pid_t) -> Result<(), WorkerError>;
    /// Bounded ongoing domain/aggregate check on the owning thread. The default
    /// is only for domains with independently enforced hard limits; it does
    /// not establish confinement or authorize production preparation. macOS
    /// additionally has a mandatory per-worker monitor owned by `Child`.
    fn check_running(
        &mut self,
        _launcher_pid: libc::pid_t,
        _now: Instant,
    ) -> Result<(), WorkerError> {
        Ok(())
    }
    /// Whether `check_running` performs active polling work that requires
    /// waking the monitor periodically while the worker is idle. Domains with
    /// kernel-enforced limits (Linux `NodeDomain` / `WasmDomain`) return false
    /// so the monitor blocks event-driven at 0 Hz when idle.
    fn needs_periodic_check(&self) -> bool {
        true
    }
    /// The limit this domain enforced on a running worker that then exited
    /// by itself (Linux: the cgroup's OOM kill at its memory limit), if any.
    fn exit_failure(&mut self) -> Option<WorkerError> {
        None
    }
    fn terminate(&mut self, launcher_pid: libc::pid_t);
    /// Must await an empty owned domain after the direct child is reaped,
    /// retaining all resource/pinning reservations until then. This may stop and
    /// observe processes, but must leave artifact/storage leases in this object;
    /// its Drop runs only after WorkerProcess joins and the caller drains brokers.
    fn reap_domain_blocking(&mut self);
}

#[derive(Clone, Copy, Debug)]
pub struct WorkerLimits {
    pub startup_timeout: Duration,
    pub log_tail_bytes: usize,
    /// Combined stdout/stderr bytes allowed in each one-second interval.
    pub log_bytes_per_second: usize,
}
impl Default for WorkerLimits {
    fn default() -> Self {
        Self {
            startup_timeout: Duration::from_secs(15),
            log_tail_bytes: 16 * 1024,
            log_bytes_per_second: 128 * 1024,
        }
    }
}
impl WorkerLimits {
    fn validate(self) -> Result<Self, WorkerError> {
        if self.startup_timeout.is_zero()
            || self.startup_timeout > Duration::from_secs(15)
            || self.log_tail_bytes == 0
            || self.log_tail_bytes > 64 * 1024
            || self.log_bytes_per_second == 0
            || self.log_bytes_per_second > 1024 * 1024
        {
            Err(WorkerError::Preparation)
        } else {
            Ok(self)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum WorkerError {
    #[error("app_worker_preparation")]
    Preparation,
    /// The installation's private storage could not be prepared; the code
    /// (e.g. `app_storage_capacity`) is stable and names no App path.
    #[error("app_worker_storage:{0}")]
    Storage(&'static str),
    #[error("app_worker_spawn")]
    Spawn,
    #[error("app_worker_startup_timeout")]
    StartupTimeout,
    #[error("app_worker_identity")]
    Identity,
    #[error("app_worker_resource_domain")]
    ResourceDomain,
    #[error("app_worker_memory_limit")]
    MemoryLimit,
    #[error("app_worker_thread_limit")]
    ThreadLimit,
    #[error("app_worker_cpu_limit")]
    CpuLimit,
    #[error("app_worker_resource_telemetry")]
    ResourceTelemetry,
    #[error("app_worker_io")]
    Io,
    #[error("app_worker_log_limit")]
    LogLimit,
    #[error("app_worker_exited_before_ready")]
    EarlyExit,
    /// The worker could not enter its OS containment and refused to start.
    #[error("app_worker_containment")]
    Containment,
    #[error("app_worker_cancelled")]
    Cancelled,
    #[error("app_worker_supervisor")]
    Supervisor,
    #[error("app_worker_sdk_unavailable")]
    SdkUnavailable,
    /// The worker stopped answering: a cancelled call got no response.
    #[error("app_worker_unresponsive")]
    Unresponsive,
}

#[derive(Debug)]
pub struct WorkerExit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub failure: Option<WorkerError>,
    /// Bounded untrusted bytes, not safe terminal text or public error detail.
    pub stdout_tail: Vec<u8>,
    pub stderr_tail: Vec<u8>,
}

/// The failure that ends a worker, published by its monitor before it kills
/// and reaps the process. A call that loses the SDK channel meanwhile reads it
/// to name the cause, such as the memory limit, instead of a disconnect.
#[derive(Clone)]
pub struct WorkerEnding(tokio::sync::watch::Receiver<Option<Option<WorkerError>>>);
impl WorkerEnding {
    /// Waits at most `bound` for the monitor's decision. None: the worker ended
    /// without a failure, or its monitor has not decided yet.
    pub async fn failure(&self, bound: Duration) -> Option<WorkerError> {
        let mut decision = self.0.clone();
        let decided = tokio::time::timeout(bound, decision.wait_for(Option::is_some)).await;
        match decided {
            Ok(Ok(failure)) => (*failure).flatten(),
            _ => None,
        }
    }
}

#[derive(Clone)]
pub struct WorkerCancellation {
    cancelled: Arc<AtomicBool>,
    wake: Arc<UnixStream>,
}
impl WorkerCancellation {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
        let _ = (&*self.wake).write(&[1]);
    }
}

pub struct WorkerProcess {
    generation: String,
    installation: String,
    release_digest: String,
    sdk: Option<UnixStream>,
    cancellation: WorkerCancellation,
    ending: WorkerEnding,
    monitor: Option<JoinHandle<WorkerExit>>,
    // The monitor may finish or unwind before the kernel has drained callbacks.
    // Its wait owner shares this preparation; dropping Child must not drop pins.
    _preparation: Arc<Mutex<PreparedWorker>>,
}

impl WorkerProcess {
    pub fn spawn_blocking(
        prepared: PreparedWorker,
        limits: WorkerLimits,
    ) -> Result<Self, WorkerError> {
        let limits = limits.validate()?;
        let record = prepared.record.encode()?;
        let ready = prepared.record.ready();
        let generation = prepared.record.generation().to_owned();
        let installation = prepared.record.installation().to_owned();
        let release_digest = prepared.record.release_digest().to_owned();
        let (sdk, child_sdk) = UnixStream::pair().map_err(|_| WorkerError::Io)?;
        let (control, child_control) = UnixStream::pair().map_err(|_| WorkerError::Io)?;
        let (stdout, child_stdout) = UnixStream::pair().map_err(|_| WorkerError::Io)?;
        let (stderr, child_stderr) = UnixStream::pair().map_err(|_| WorkerError::Io)?;
        let (wake_read, wake_write) = UnixStream::pair().map_err(|_| WorkerError::Io)?;
        for stream in [&sdk, &control, &stdout, &stderr, &wake_read, &wake_write] {
            stream.set_nonblocking(true).map_err(|_| WorkerError::Io)?;
        }
        let cancellation = WorkerCancellation {
            cancelled: Arc::new(AtomicBool::new(false)),
            wake: Arc::new(wake_write),
        };
        let input = File::open("/dev/null").map_err(|_| WorkerError::Io)?;
        let stdout_file = File::from(std::os::fd::OwnedFd::from(child_stdout));
        let stderr_file = File::from(std::os::fd::OwnedFd::from(child_stderr));
        let sdk_file = File::from(std::os::fd::OwnedFd::from(child_sdk));
        let control_file = File::from(std::os::fd::OwnedFd::from(child_control));
        let deadline = Instant::now() + limits.startup_timeout;
        let mut files = vec![&input, &stdout_file, &stderr_file, &sdk_file, &control_file];
        files.extend(prepared.domain.setup_descriptors());
        let pid = spawn::launch(&prepared.program, &prepared.arguments, &files)
            .map_err(|_| WorkerError::Spawn)?;
        let prepared = Arc::new(Mutex::new(prepared));
        let child = monitor::Child::new(pid, prepared.clone());
        drop((input, stdout_file, stderr_file, sdk_file, control_file));
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let (ending_tx, ending) = tokio::sync::watch::channel(None);
        let cancelled = cancellation.cancelled.clone();
        let monitor = thread::Builder::new()
            .name("chariox-app-worker".into())
            .spawn(move || {
                monitor::run(
                    child, control, stdout, stderr, wake_read, cancelled, record, ready, limits,
                    deadline, started_tx, ending_tx,
                )
            })
            .map_err(|_| WorkerError::Spawn)?;
        let worker = Self {
            generation,
            installation,
            release_digest,
            sdk: Some(sdk),
            cancellation,
            ending: WorkerEnding(ending),
            monitor: Some(monitor),
            _preparation: prepared,
        };
        match started_rx.recv_timeout(limits.startup_timeout + Duration::from_secs(1)) {
            Ok(Ok(())) => Ok(worker),
            Ok(Err(error)) => {
                drop(worker);
                Err(error)
            }
            Err(_) => {
                drop(worker);
                Err(WorkerError::Supervisor)
            }
        }
    }

    pub fn cancellation(&self) -> WorkerCancellation {
        self.cancellation.clone()
    }

    pub fn ending(&self) -> WorkerEnding {
        self.ending.clone()
    }

    /// Identity captured from the private trusted preparation, never the App's
    /// SDK report. The kernel checks both before assigning a catalog to this FD.
    pub fn installation_id(&self) -> &str {
        &self.installation
    }

    pub fn release_digest(&self) -> &str {
        &self.release_digest
    }

    /// Call inside the kernel Tokio I/O runtime. This transfers the one SDK
    /// stream; it does not create another MCP server or identity authority.
    pub fn take_sdk_channel(&mut self) -> Result<Channel<tokio::net::UnixStream>, WorkerError> {
        tokio::runtime::Handle::try_current().map_err(|_| WorkerError::SdkUnavailable)?;
        let stream = self.sdk.take().ok_or(WorkerError::SdkUnavailable)?;
        let stream =
            tokio::net::UnixStream::from_std(stream).map_err(|_| WorkerError::SdkUnavailable)?;
        Channel::new(stream, self.generation.clone(), Sender::Worker)
            .map_err(|_| WorkerError::SdkUnavailable)
    }

    pub fn wait_blocking(mut self) -> Result<WorkerExit, WorkerError> {
        self.join()
    }
    pub fn shutdown_blocking(mut self) -> Result<WorkerExit, WorkerError> {
        self.cancellation.cancel();
        self.join()
    }
    fn join(&mut self) -> Result<WorkerExit, WorkerError> {
        self.monitor
            .take()
            .ok_or(WorkerError::Supervisor)?
            .join()
            .map_err(|_| WorkerError::Supervisor)
    }
}
impl Drop for WorkerProcess {
    fn drop(&mut self) {
        if self.monitor.is_some() {
            self.cancellation.cancel();
            // Never detach the owner of the process and its admission lease.
            let _ = self.join();
        }
    }
}

#[cfg(test)]
mod tests;
