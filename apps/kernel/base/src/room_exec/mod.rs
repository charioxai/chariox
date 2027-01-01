//! Binary pipes owned by the Room terminal authority, never a PTY or history.
pub mod buffer;
#[cfg(unix)]
pub mod job_handover;
#[cfg(unix)]
pub mod job_process;
pub mod launch;
pub mod lease;
pub mod output_end;
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub mod output_end_tests;
#[cfg(test)]
mod phase_tests;
#[cfg(unix)]
pub mod pipe_holders;
pub mod placement;
#[cfg(test)]
mod placement_tests;
pub mod process;
#[cfg(any(test, feature = "test-support"))]
pub mod queue_tests;
pub mod remote;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch, Notify};

use crate::boundary_stores::ManagedKernelQuiescenceGate;
use crate::error::DaemonError;
use crate::room_terminal::managed_work::ManagedWork;
use crate::runtime::kernel_access::process::ProcessIdentity;
use crate::runtime::process_resources::{LaunchAdmission, LaunchWait};
#[cfg(unix)]
pub use buffer::JobExecBuffer;
pub use buffer::OUTPUT_LOSS_NOTICE;
#[cfg(unix)]
pub use job_handover::{FrozenJobExec, JobExecGuard, JobExecHandover};

/// Who asks: a person, or an agent that may place only what it started itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Requester {
    Person,
    Agent(String),
}

impl Requester {
    pub fn ensure_owns(&self, launch_agent: Option<&str>) -> Result<(), DaemonError> {
        match self {
            Self::Person => Ok(()),
            Self::Agent(id) if launch_agent == Some(id.as_str()) => Ok(()),
            Self::Agent(_) => Err(error(
                "exec_not_yours",
                "an agent runs on another kernel only a command it started itself; ask the person or agent that started this one",
            )),
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
pub const TEST_READER_LEASE: Duration = lease::READER_LEASE;

/// Authority checks and runtime environment hooks provided by the upper kernel runtime.
pub trait RoomExecAuthority: Send + Sync {
    fn authorize_queued_exec(&self, intent: &LaunchIntent) -> Result<(), DaemonError>;
    fn job_kernel_access(&self, intent: &LaunchIntent) -> BTreeMap<String, String>;
    fn project_environment_for_shell(
        &self,
        session_id: &str,
    ) -> Result<crate::provider::ProviderCredentialEnvironment, DaemonError>;
}

pub const CHUNK_BYTES: usize = 256 * 1024;
/// Transport-backed bounds for `exec` argv: combined with a full `CHUNK_BYTES` initial stdin
/// chunk (base64 ~349 KiB), an `exec_open` request stays safely inside the 768 KiB relay
/// `SMALL_REQUEST_BYTES` frame.
pub const MAX_COMMAND_ARGS: usize = 4096;
pub const MAX_COMMAND_ARG_BYTES: usize = 4096;
pub const MAX_COMMAND_TOTAL_BYTES: usize = 256 * 1024;
pub const KERNEL_SCOPE: &str = "kernel";

pub fn validate_command_argv(argv: &[String]) -> bool {
    if argv.is_empty() || argv.len() > MAX_COMMAND_ARGS || argv[0].is_empty() {
        return false;
    }
    let mut total_bytes = 0usize;
    for arg in argv {
        if arg.len() > MAX_COMMAND_ARG_BYTES || arg.contains('\0') {
            return false;
        }
        total_bytes = total_bytes.saturating_add(arg.len());
        if total_bytes > MAX_COMMAND_TOTAL_BYTES {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecPhase {
    AdmissionWait,
    Spawning,
    Running,
    OutputDrain,
    Cleanup,
}

impl ExecPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AdmissionWait => "admission_wait",
            Self::Spawning => "spawning",
            Self::Running => "running",
            Self::OutputDrain => "output_drain",
            Self::Cleanup => "cleanup",
        }
    }
}

struct PhaseState {
    current: ExecPhase,
    entered_at: tokio::time::Instant,
}

pub struct PhaseTracker {
    exec_id: String,
    created_at: tokio::time::Instant,
    state: Mutex<PhaseState>,
}

impl PhaseTracker {
    pub fn new(exec_id: impl Into<String>, created_at: tokio::time::Instant) -> Self {
        Self::with_initial(exec_id, created_at, ExecPhase::AdmissionWait)
    }

    pub fn with_initial(
        exec_id: impl Into<String>,
        created_at: tokio::time::Instant,
        initial: ExecPhase,
    ) -> Self {
        let exec_id = exec_id.into();
        tracing::info!(
            exec_id = %exec_id,
            phase = initial.as_str(),
            elapsed_ms = 0u64,
            "room_exec phase entered"
        );
        crate::logging::info_with_fields(
            "room_exec",
            "room_exec phase entered",
            serde_json::json!({
                "exec_id": exec_id,
                "phase": initial.as_str(),
                "elapsed_ms": 0u64,
            }),
        );
        Self {
            exec_id,
            created_at,
            state: Mutex::new(PhaseState {
                current: initial,
                entered_at: created_at,
            }),
        }
    }

    pub fn current(&self) -> ExecPhase {
        self.state.lock().expect("exec phase poisoned").current
    }

    pub fn transition(&self, next: ExecPhase) {
        let (prev, elapsed_ms) = {
            let mut state = self.state.lock().expect("exec phase poisoned");
            if state.current == next {
                return;
            }
            let prev = state.current;
            let elapsed_ms = state.entered_at.elapsed().as_millis() as u64;
            state.current = next;
            state.entered_at = tokio::time::Instant::now();
            (prev, elapsed_ms)
        };
        tracing::info!(
            exec_id = %self.exec_id,
            phase = prev.as_str(),
            next_phase = next.as_str(),
            elapsed_ms,
            "room_exec phase transition"
        );
        crate::logging::info_with_fields(
            "room_exec",
            "room_exec phase transition",
            serde_json::json!({
                "exec_id": self.exec_id,
                "phase": prev.as_str(),
                "next_phase": next.as_str(),
                "elapsed_ms": elapsed_ms,
            }),
        );
    }

    pub fn log_finish(&self, outcome: &ExecOutcome) {
        let (phase, elapsed_ms) = {
            let state = self.state.lock().expect("exec phase poisoned");
            (state.current, state.entered_at.elapsed().as_millis() as u64)
        };
        let total_ms = self.created_at.elapsed().as_millis() as u64;
        match outcome {
            ExecOutcome::TimedOut {
                phase: stuck_phase, ..
            } => {
                let stuck = stuck_phase.unwrap_or(phase);
                tracing::warn!(
                    exec_id = %self.exec_id,
                    phase = phase.as_str(),
                    stuck_phase = stuck.as_str(),
                    elapsed_ms,
                    total_ms,
                    outcome = "timed_out",
                    "room_exec timed out"
                );
                crate::logging::warn_with_fields(
                    "room_exec",
                    "room_exec timed out",
                    serde_json::json!({
                        "exec_id": self.exec_id,
                        "phase": phase.as_str(),
                        "stuck_phase": stuck.as_str(),
                        "elapsed_ms": elapsed_ms,
                        "total_ms": total_ms,
                        "outcome": "timed_out",
                    }),
                );
            }
            ExecOutcome::Failed { .. } => {
                tracing::warn!(
                    exec_id = %self.exec_id,
                    phase = phase.as_str(),
                    stuck_phase = phase.as_str(),
                    elapsed_ms,
                    total_ms,
                    outcome = "failed",
                    "room_exec failed"
                );
                crate::logging::warn_with_fields(
                    "room_exec",
                    "room_exec failed",
                    serde_json::json!({
                        "exec_id": self.exec_id,
                        "phase": phase.as_str(),
                        "stuck_phase": phase.as_str(),
                        "elapsed_ms": elapsed_ms,
                        "total_ms": total_ms,
                        "outcome": "failed",
                    }),
                );
            }
            ExecOutcome::Exited { .. }
            | ExecOutcome::Signaled { .. }
            | ExecOutcome::MemoryLimit { .. } => {
                let outcome_label = match outcome {
                    ExecOutcome::Exited { .. } => "exited",
                    ExecOutcome::Signaled { .. } => "signaled",
                    ExecOutcome::MemoryLimit { .. } => "memory_limit",
                    ExecOutcome::Failed { .. } | ExecOutcome::TimedOut { .. } => unreachable!(),
                };
                tracing::info!(
                    exec_id = %self.exec_id,
                    phase = phase.as_str(),
                    elapsed_ms,
                    total_ms,
                    outcome = outcome_label,
                    "room_exec completed"
                );
                crate::logging::info_with_fields(
                    "room_exec",
                    "room_exec completed",
                    serde_json::json!({
                        "exec_id": self.exec_id,
                        "phase": phase.as_str(),
                        "elapsed_ms": elapsed_ms,
                        "total_ms": total_ms,
                        "outcome": outcome_label,
                    }),
                );
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecOutcome {
    Exited {
        code: i32,
    },
    Signaled {
        signal: i32,
    },
    MemoryLimit {
        limit_bytes: u64,
    },
    Failed {
        message: String,
    },
    TimedOut {
        timeout_ms: u64,
        exit: CommandExit,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phase: Option<ExecPhase>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CommandExit {
    NotStarted,
    Exited { code: i32 },
    Signaled { signal: i32 },
}

/// How long a list waits for the other kernels to say how they hold the launches placed there.
const PLACED_STATE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
/// How long an overlapping list waits to join an already in-flight probe on another kernel, so
/// unrelated silent peer probes cannot stall a list past a tighter caller deadline.
const PLACED_OCCUPIED_WAIT: std::time::Duration = std::time::Duration::from_millis(750);
/// How many other kernels one list asks at a time.
const PLACED_STATE_ASKS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExecState {
    Queued { wait: LaunchWait },
    Starting,
    Running,
    Finished,
}

/// An agent's job reaches the agent's local access socket under the name the agent's
/// own shell sees it by; the job's launch binds the socket in.
pub const LOCAL_ACCESS_SOCKET_ENV: &str = "CHARIOX_DAEMON_SOCKET";

/// Original intent only. Process state, credentials and inherited environment
/// belong to execution and are never part of a queued launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchIntent {
    pub exec_id: String,
    pub session_id: String,
    pub owner_user_id: String,
    pub acting_agent: Option<String>,
    /// The agent run that started a job. Only that run's credential reaches the job,
    /// so a job that starts after the run ended has none, even if the agent runs again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_run_id: Option<String>,
    /// Whether a guest's words started the job. The job keeps acting on the words that
    /// started it, also after a kernel restart. `None`: not recorded when it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_a_guest: Option<bool>,
    /// True only when this kernel's own owner client opened the job locally in an owner
    /// Room (never for remote placed jobs or non-owner Rooms). Grants the running job
    /// owner-bounded gateway reach (`reach:job:<exec_id>`) while it runs.
    #[serde(default)]
    pub owner_gateway_reach: bool,
    pub cwd: PathBuf,
    pub command: Vec<String>,
    pub timeout_ms: Option<u64>,
}

impl LaunchIntent {
    pub fn process_owner(&self) -> crate::runtime::process_resources::SessionProcessOwner {
        use crate::runtime::process_resources::SessionProcessOwner;
        self.acting_agent.as_ref().map_or_else(
            || SessionProcessOwner::Terminal(self.exec_id.clone()),
            |agent| SessionProcessOwner::Agent(agent.clone()),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecSummary {
    pub exec_id: String,
    pub state: ExecState,
    pub age_ms: u64,
    pub buffered_bytes: usize,
    pub command_line: String,
    pub command: Vec<String>,
    pub owner: crate::runtime::process_resources::SessionProcessOwner,
    /// Kernels a held launch could run on instead; the router fills it for the caller.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub placeable_on: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecStream {
    Stdout,
    Stderr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecChunk {
    pub cursor: u64,
    pub stream: ExecStream,
    pub data_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecOutput {
    pub chunks: Vec<ExecChunk>,
    pub next_cursor: u64,
    pub outcome: Option<ExecOutcome>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum CancelReason {
    Canceled,
    Expired,
}

pub struct Record {
    intent: LaunchIntent,
    scope: String,
    launch_command: Vec<String>,
    stdin_file: Option<PathBuf>,
    stdin_null: bool,
    job: bool,
    minimum_memory: u64,
    state: Mutex<ExecState>,
    phase: PhaseTracker,
    finished: AtomicBool,
    /// A job's own process, the kernel's child: the kernel tells the job's calls on its
    /// local socket by it.
    root: Mutex<Option<ProcessIdentity>>,
    force: watch::Sender<bool>,
    place: watch::Sender<Option<Arc<placement::Placed>>>,
    created_at: tokio::time::Instant,
    deadline_at: Option<tokio::time::Instant>,
    deadline_unix_ms: Option<u64>,
    reader_deadline: watch::Sender<tokio::time::Instant>,
    reader_lease: Duration,
    input: Mutex<Input>,
    output: Mutex<buffer::Output>,
    changed: Notify,
    cancel: watch::Sender<Option<CancelReason>>,
    #[cfg(unix)]
    transfer: Option<mpsc::Sender<job_process::TransferRequest>>,
}

impl Record {
    fn deadline(&self) -> Option<tokio::time::Instant> {
        self.deadline_at
    }

    fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Acquire)
    }

    fn expired_before_start(&self) -> Option<ExecOutcome> {
        let timeout_ms = self.intent.timeout_ms?;
        self.deadline()
            .filter(|deadline| *deadline <= tokio::time::Instant::now())?;
        Some(ExecOutcome::TimedOut {
            timeout_ms,
            exit: CommandExit::NotStarted,
            phase: Some(self.phase.current()),
        })
    }

    /// Remembers the OS identity of a job's own process, which the kernel just started or adopted.
    fn hold_root(&self, pid: Option<u32>) {
        let identity = pid
            .and_then(|pid| crate::runtime::kernel_access::process::inspect(pid).ok())
            .map(|(identity, _)| identity);
        *self.root.lock().expect("job root poisoned") = identity;
    }

    fn renew_reader(&self) {
        self.reader_deadline
            .send_replace(tokio::time::Instant::now() + self.reader_lease);
    }
}

struct Input {
    sender: Option<mpsc::Sender<Option<Vec<u8>>>>,
    offset: u64,
    last: Option<(u64, [u8; 32])>,
}

#[derive(Default, Clone)]
pub struct RoomExecService {
    inner: Arc<Inner>,
}

#[derive(Default)]
pub struct Inner {
    records: Mutex<BTreeMap<String, Arc<Record>>>,
    output_pool: Arc<Mutex<buffer::Pool>>,
    managed: ManagedWork,
    running: AtomicUsize,
    admission: LaunchAdmission,
}

impl RoomExecService {
    pub fn link_managed_kernel(
        &self,
        gate: Arc<ManagedKernelQuiescenceGate>,
        callback: std::sync::Weak<dyn Fn() + Send + Sync>,
    ) {
        self.inner.managed.link(gate, callback);
    }

    pub fn has_running_work(&self) -> bool {
        self.inner.running.load(Ordering::Acquire) != 0
    }

    pub fn report_work(&self) {
        self.inner.managed.report(|| self.has_running_work());
    }

    pub fn open(
        &self,
        session_id: &str,
        cwd: &Path,
        command: &[String],
    ) -> Result<String, DaemonError> {
        self.open_as(
            session_id,
            crate::session::DEFAULT_LOCAL_USER_ID,
            cwd,
            command,
            None,
            None,
        )
    }

    pub fn open_as(
        &self,
        session_id: &str,
        owner_user_id: &str,
        cwd: &Path,
        command: &[String],
        authority: Option<Arc<dyn RoomExecAuthority>>,
        acting_agent: Option<String>,
    ) -> Result<String, DaemonError> {
        self.open_launch(
            session_id,
            session_id,
            owner_user_id,
            cwd,
            command,
            command,
            authority,
            acting_agent,
            None,
            false,
            0,
            None,
            None,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_command(
        &self,
        session_id: &str,
        scope: &str,
        owner_user_id: &str,
        cwd: &Path,
        command: &[String],
        authority: Arc<dyn RoomExecAuthority>,
        acting_agent: Option<String>,
        for_a_guest: Option<bool>,
        timeout_ms: Option<u64>,
        deadline_unix_ms: Option<u64>,
        stdin_file: Option<&str>,
    ) -> Result<String, DaemonError> {
        self.open_launch_with_reach(
            session_id,
            scope,
            owner_user_id,
            cwd,
            command,
            command,
            Some(authority),
            acting_agent,
            None,
            for_a_guest,
            false,
            false,
            0,
            timeout_ms,
            deadline_unix_ms,
            stdin_file,
            None,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    #[allow(clippy::too_many_arguments)]
    pub fn open_job_as(
        &self,
        session_id: &str,
        owner_user_id: &str,
        cwd: &Path,
        command: &[String],
        needs: &crate::local::JobNeeds,
        authority: Option<Arc<dyn RoomExecAuthority>>,
        acting_agent: Option<String>,
        agent_run_id: Option<String>,
    ) -> Result<String, DaemonError> {
        self.open_job_with_owner_reach(
            session_id,
            owner_user_id,
            cwd,
            command,
            needs,
            authority,
            acting_agent,
            agent_run_id,
            None,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_job_with_owner_reach(
        &self,
        session_id: &str,
        owner_user_id: &str,
        cwd: &Path,
        command: &[String],
        needs: &crate::local::JobNeeds,
        authority: Option<Arc<dyn RoomExecAuthority>>,
        acting_agent: Option<String>,
        agent_run_id: Option<String>,
        for_a_guest: Option<bool>,
        owner_gateway_reach: bool,
    ) -> Result<String, DaemonError> {
        if let Some(display_command) = crate::jobs::unwrap_wire_command(command) {
            return self.open_enveloped_job_as(
                session_id,
                owner_user_id,
                cwd,
                display_command,
                needs,
                authority,
                acting_agent,
                agent_run_id,
                for_a_guest,
                None,
            );
        }
        self.open_launch_with_reach(
            session_id,
            session_id,
            owner_user_id,
            cwd,
            command,
            command,
            authority,
            acting_agent,
            agent_run_id,
            for_a_guest,
            true,
            owner_gateway_reach,
            u64::from(needs.memory_gib.unwrap_or(0)) * 1024 * 1024 * 1024,
            None,
            None,
            None,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn open_enveloped_job_as(
        &self,
        session_id: &str,
        owner_user_id: &str,
        cwd: &Path,
        command: &[String],
        needs: &crate::local::JobNeeds,
        authority: Option<Arc<dyn RoomExecAuthority>>,
        acting_agent: Option<String>,
        agent_run_id: Option<String>,
        for_a_guest: Option<bool>,
        envelope: Option<Vec<u8>>,
    ) -> Result<String, DaemonError> {
        let launch_command = crate::jobs::wrapper_command();
        self.open_launch_with_reach(
            session_id,
            session_id,
            owner_user_id,
            cwd,
            command,
            &launch_command,
            authority,
            acting_agent,
            agent_run_id,
            for_a_guest,
            true,
            false,
            u64::from(needs.memory_gib.unwrap_or(0)) * 1024 * 1024 * 1024,
            None,
            None,
            None,
            envelope,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_launch(
        &self,
        session_id: &str,
        scope: &str,
        owner_user_id: &str,
        cwd: &Path,
        command: &[String],
        launch_command: &[String],
        authority: Option<Arc<dyn RoomExecAuthority>>,
        acting_agent: Option<String>,
        agent_run_id: Option<String>,
        job: bool,
        minimum_memory: u64,
        timeout_ms: Option<u64>,
        deadline_unix_ms: Option<u64>,
        stdin_file: Option<&str>,
        initial_input: Option<Vec<u8>>,
    ) -> Result<String, DaemonError> {
        self.open_launch_with_reach(
            session_id,
            scope,
            owner_user_id,
            cwd,
            command,
            launch_command,
            authority,
            acting_agent,
            agent_run_id,
            None,
            job,
            false,
            minimum_memory,
            timeout_ms,
            deadline_unix_ms,
            stdin_file,
            initial_input,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn open_launch_with_reach(
        &self,
        session_id: &str,
        scope: &str,
        owner_user_id: &str,
        cwd: &Path,
        command: &[String],
        launch_command: &[String],
        authority: Option<Arc<dyn RoomExecAuthority>>,
        acting_agent: Option<String>,
        agent_run_id: Option<String>,
        for_a_guest: Option<bool>,
        job: bool,
        owner_gateway_reach: bool,
        minimum_memory: u64,
        timeout_ms: Option<u64>,
        deadline_unix_ms: Option<u64>,
        stdin_file: Option<&str>,
        initial_input: Option<Vec<u8>>,
    ) -> Result<String, DaemonError> {
        let created_at = tokio::time::Instant::now();
        let created_unix_ms = crate::session::unix_epoch_ms();
        if deadline_unix_ms.is_some() && timeout_ms.is_none() {
            return Err(error(
                "exec_invalid_timeout",
                "an absolute command deadline requires its original timeout",
            ));
        }
        let deadline_unix_ms = timeout_ms.map(|limit| {
            let local_expiry = created_unix_ms.saturating_add(limit);
            deadline_unix_ms.map_or(local_expiry, |expiry| expiry.min(local_expiry))
        });
        let deadline_at = deadline_unix_ms.map(|expiry| {
            created_at + Duration::from_millis(expiry.saturating_sub(created_unix_ms))
        });
        for argv in [command, launch_command] {
            if !validate_command_argv(argv) {
                return Err(error(
                    "exec_invalid",
                    format!(
                        "command must contain 1-{MAX_COMMAND_ARGS} arguments, each at most {MAX_COMMAND_ARG_BYTES} bytes and {MAX_COMMAND_TOTAL_BYTES} bytes total; write a longer script to the command's stdin (for example `bash -s`) instead"
                    ),
                ));
            }
        }
        if let Some(bytes) = &initial_input {
            if bytes.is_empty() || bytes.len() > CHUNK_BYTES {
                return Err(error(
                    "exec_chunk_too_large",
                    "stdin chunks must contain 1-262144 bytes; close stdin to send EOF",
                ));
            }
        }
        let cwd = cwd.canonicalize().map_err(|failure| {
            error(
                "exec_invalid",
                format!("cannot resolve command directory: {failure}"),
            )
        })?;
        if !cwd.is_dir() {
            return Err(error(
                "exec_invalid",
                "command directory is not a directory",
            ));
        }
        let stdin_file = stdin_file
            .map(|path| crate::room_terminal::resolve_stdin_file(path, &cwd))
            .transpose()?;
        let path = std::env::var_os("PATH");
        crate::runtime::process_resources::validate_executable(
            &command[0],
            Some(&cwd),
            path.as_deref(),
        )
        .map_err(|failure| error("exec_spawn_failed", failure.to_string()))?;
        if launch_command[0] != command[0] {
            crate::runtime::process_resources::validate_executable(
                &launch_command[0],
                Some(&cwd),
                path.as_deref(),
            )
            .map_err(|failure| error("exec_spawn_failed", failure.to_string()))?;
        }
        let admission = self.inner.managed.admission()?;
        let mut records = self.inner.records.lock().expect("exec records poisoned");
        let enveloped_job = job && launch_command != command;
        // Direct (non-enveloped) kernel jobs do not stream stdin; give them `/dev/null`
        // EOF by default so commands like `grep foo` never hang waiting on stdin (row 1283).
        let stdin_null = job && !enveloped_job && stdin_file.is_none() && initial_input.is_none();
        let (sender, receiver) = mpsc::channel(8);
        let input = if let Some(bytes) = initial_input {
            let offset = bytes.len() as u64;
            sender
                .try_send(Some(bytes))
                .and_then(|()| sender.try_send(None))
                .map_err(input_error)?;
            Input {
                sender: None,
                offset,
                last: None,
            }
        } else if stdin_null {
            let _ = sender.try_send(None);
            Input {
                sender: None,
                offset: 0,
                last: None,
            }
        } else {
            Input {
                sender: Some(sender),
                offset: 0,
                last: None,
            }
        };
        let (cancel, cancelled) = watch::channel(None);
        let reader_lease = if job {
            lease::JOB_READER_LEASE
        } else {
            lease::READER_LEASE
        };
        let (reader_deadline, deadline) = watch::channel(created_at + reader_lease);
        let exec_id = format!("exec-{:032x}", rand::random::<u128>());
        let (force, forced) = watch::channel(false);
        let (place, placed) = watch::channel(None);
        #[cfg(unix)]
        let (transfer, requests) = if job {
            let (tx, rx) = mpsc::channel(1);
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        let record = Arc::new(Record {
            scope: scope.to_owned(),
            stdin_file,
            stdin_null,
            job,
            minimum_memory,
            launch_command: launch_command.to_vec(),
            intent: LaunchIntent {
                exec_id: exec_id.clone(),
                session_id: session_id.to_owned(),
                owner_user_id: owner_user_id.to_owned(),
                acting_agent,
                agent_run_id,
                owner_gateway_reach: job && owner_gateway_reach,
                cwd,
                command: command.to_vec(),
                timeout_ms,
                for_a_guest,
            },
            state: Mutex::new(ExecState::Starting),
            phase: PhaseTracker::new(exec_id.clone(), created_at),
            finished: AtomicBool::new(false),
            root: Mutex::new(None),
            force,
            place,
            created_at,
            deadline_at,
            deadline_unix_ms,
            reader_deadline,
            reader_lease,
            input: Mutex::new(input),
            output: Mutex::new(buffer::Output::new(self.inner.output_pool.clone())),
            changed: Notify::new(),
            cancel,
            #[cfg(unix)]
            transfer,
        });
        records.insert(exec_id.clone(), record.clone());
        self.inner.running.fetch_add(1, Ordering::AcqRel);
        lease::start(exec_id.clone(), Arc::downgrade(&self.inner), deadline);
        launch::start(
            record,
            receiver,
            launch::Signals {
                cancel: cancelled,
                forced,
                placed,
                #[cfg(unix)]
                transfers: requests,
            },
            self.clone(),
            authority,
        );
        drop(records);
        drop(admission);
        self.report_work();
        Ok(exec_id)
    }

    /// The sample that holds a queued command for memory, while it waits.
    pub fn memory_hold(
        &self,
        exec_id: &str,
    ) -> Option<crate::runtime::process_resources::MemoryHold> {
        self.inner.admission.memory_hold(exec_id)
    }

    pub fn list(&self, session_id: &str) -> Vec<ExecSummary> {
        self.inner
            .records
            .lock()
            .expect("exec records poisoned")
            .iter()
            .filter(|(_, record)| record.scope == session_id)
            .map(|(exec_id, record)| {
                let output = record.output.lock().expect("exec output poisoned");
                ExecSummary {
                    exec_id: exec_id.clone(),
                    state: record.state.lock().expect("exec state poisoned").clone(),
                    age_ms: record.created_at.elapsed().as_millis() as u64,
                    buffered_bytes: output.retained_bytes(),
                    command: record.intent.command.clone(),
                    command_line: crate::runtime::process_resources::command_line(
                        &record.intent.command,
                    ),
                    owner: record.intent.process_owner(),
                    placeable_on: Vec::new(),
                }
            })
            .collect()
    }

    /// [`Self::list`], with each launch placed on another kernel read as that kernel lists it until
    /// it says the launch runs: held there, it reads as held with that wait; not yet confirmed (no
    /// answer yet, or still starting there), it reads as starting, never as running. One list asks
    /// the other kernels within one bound, at most a few at a time, the launches asked least
    /// recently first; a launch is asked by one list at a time, a list that finds it being asked
    /// uses that answer, and every answer stays with its launch, so each list, from any caller,
    /// names the latest one known.
    pub async fn list_with_placed(&self, session_id: &str) -> Vec<ExecSummary> {
        use futures_util::StreamExt as _;
        let listed_at = std::time::Instant::now();
        let mut execs = self.list(session_id);
        let mut unconfirmed = execs
            .iter()
            .enumerate()
            .filter(|(_, exec)| matches!(exec.state, ExecState::Starting | ExecState::Running))
            .filter_map(|(row, exec)| {
                let placed = self
                    .record(session_id, &exec.exec_id)
                    .ok()?
                    .place
                    .borrow()
                    .clone()?;
                (!placed
                    .started_there
                    .load(std::sync::atomic::Ordering::Acquire))
                .then(|| (placed.is_asking(), placed.asked_at(), row, placed))
            })
            .collect::<Vec<_>>();
        // Probe unoccupied targets before already in-flight ones, then least-recently-asked first.
        unconfirmed.sort_by_key(|(asking, asked_at, row, _)| (*asking, *asked_at, *row));
        let now = tokio::time::Instant::now();
        let deadline = now + PLACED_STATE_WAIT;
        let occupied_deadline = now + PLACED_OCCUPIED_WAIT;
        let asks = unconfirmed
            .iter()
            .map(|(_, _, _, placed)| placed.clone())
            .collect::<Vec<_>>();
        futures_util::stream::iter(asks)
            .map(|placed| async move { placed.ask(listed_at, deadline, occupied_deadline).await })
            .buffer_unordered(PLACED_STATE_ASKS)
            .collect::<Vec<()>>()
            .await;
        for (_, _, row, placed) in unconfirmed {
            match placed.last_seen_there() {
                Some(held @ ExecState::Queued { .. }) => execs[row].state = held,
                Some(ExecState::Running | ExecState::Finished) => {}
                Some(ExecState::Starting) | None => execs[row].state = ExecState::Starting,
            }
        }
        execs
    }

    pub fn is_placed(&self, session_id: &str, exec_id: &str) -> bool {
        self.record(session_id, exec_id)
            .is_ok_and(|record| record.place.borrow().is_some())
    }

    fn record(&self, session_id: &str, exec_id: &str) -> Result<Arc<Record>, DaemonError> {
        self.inner
            .records
            .lock()
            .expect("exec records poisoned")
            .get(exec_id)
            .filter(|record| record.scope == session_id)
            .cloned()
            .ok_or_else(|| {
                error(
                    "exec_not_found",
                    "this target has no such command; its reader lease may have expired",
                )
            })
    }

    pub fn write(
        &self,
        session_id: &str,
        exec_id: &str,
        offset: u64,
        encoded: &str,
    ) -> Result<u64, DaemonError> {
        if encoded.len() > CHUNK_BYTES.div_ceil(3) * 4 {
            return Err(error(
                "exec_chunk_too_large",
                "stdin chunks must be at most 256 KiB",
            ));
        }
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(encoded)
            .map_err(|_| error("exec_invalid", "stdin must be valid base64"))?;
        if bytes.is_empty() || bytes.len() > CHUNK_BYTES {
            return Err(error(
                "exec_chunk_too_large",
                "stdin chunks must contain 1-262144 bytes; close stdin to send EOF",
            ));
        }
        let record = self.record(session_id, exec_id)?;
        if record.stdin_file.is_some() {
            return Err(error(
                "exec_stdin_file",
                "this command reads its named stdin file; do not send additional stdin bytes",
            ));
        }
        let mut input = record.input.lock().expect("exec input poisoned");
        let digest: [u8; 32] = Sha256::digest(&bytes).into();
        if input.last == Some((offset, digest)) {
            return Ok(input.offset);
        }
        if offset != input.offset {
            return Err(error(
                "exec_offset_mismatch",
                format!("stdin expects offset {}; resume there", input.offset),
            ));
        }
        let next = offset
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| error("exec_offset_mismatch", "stdin offset overflow"))?;
        let sender = input.sender.as_ref().ok_or_else(|| {
            error(
                "exec_stdin_closed",
                // Another machine writes to a job without input only when its version starts jobs
                // differently, so this machine did not know it for a job of a machine.
                if record.stdin_null {
                    "this job takes no input; if another machine sent it, the two machines run different Chariox versions: update the older one, then send the job again"
                } else {
                    "stdin is closed; start a new exec to send more input"
                },
            )
        })?;
        sender.try_send(Some(bytes)).map_err(input_error)?;
        input.offset = next;
        input.last = Some((offset, digest));
        Ok(next)
    }

    pub fn close_stdin(
        &self,
        session_id: &str,
        exec_id: &str,
        offset: u64,
    ) -> Result<u64, DaemonError> {
        let record = self.record(session_id, exec_id)?;
        let mut input = record.input.lock().expect("exec input poisoned");
        if offset != input.offset {
            return Err(error(
                "exec_offset_mismatch",
                format!(
                    "stdin expects offset {}; close at that offset",
                    input.offset
                ),
            ));
        }
        if let Some(sender) = &input.sender {
            // A reaped child may close its receiver before cleanup publishes
            // the outcome. Closing is already satisfied; readers still drain it.
            match sender.try_send(None) {
                Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
                Err(failure) => return Err(input_error(failure)),
            }
            input.sender = None;
        }
        Ok(offset)
    }

    pub async fn read(
        &self,
        session_id: &str,
        exec_id: &str,
        after_cursor: u64,
        wait: Duration,
    ) -> Result<ExecOutput, DaemonError> {
        let record = self.record(session_id, exec_id)?;
        record.renew_reader();
        let deadline = tokio::time::Instant::now() + wait.min(crate::room_terminal::MAX_WAIT);
        loop {
            // Register before inspecting state, so output cannot race the wait.
            let changed = record.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let page = record
                .output
                .lock()
                .expect("exec output poisoned")
                .page(after_cursor)?;
            if !page.chunks.is_empty()
                || page.outcome.is_some()
                || tokio::time::Instant::now() >= deadline
            {
                return Ok(page);
            }
            if tokio::time::timeout_at(deadline, changed).await.is_err() {
                return record
                    .output
                    .lock()
                    .expect("exec output poisoned")
                    .page(after_cursor);
            }
        }
    }

    /// A job that has not ended. Its process may already call the kernel while the
    /// launch still reads as starting; a job not spawned here has no credential.
    pub fn running_job(&self, exec_id: &str) -> Option<LaunchIntent> {
        let record = self
            .inner
            .records
            .lock()
            .expect("exec records poisoned")
            .get(exec_id)
            .filter(|record| record.job)?
            .clone();
        let running = matches!(
            *record.state.lock().expect("exec state poisoned"),
            ExecState::Starting | ExecState::Running
        );
        running.then(|| record.intent.clone())
    }

    /// How many running jobs of agents and of the owner do not say whose words started them: they
    /// were started before the kernel recorded it.
    pub fn running_jobs_of_unknown_start(&self) -> usize {
        let records: Vec<_> = self
            .inner
            .records
            .lock()
            .expect("exec records poisoned")
            .values()
            .filter(|record| {
                record.job
                    && (record.intent.agent_run_id.is_some() || record.intent.owner_gateway_reach)
                    && record.intent.for_a_guest.is_none()
            })
            .cloned()
            .collect();
        records
            .iter()
            .filter(|record| {
                matches!(
                    *record.state.lock().expect("exec state poisoned"),
                    ExecState::Starting | ExecState::Running
                )
            })
            .count()
    }

    pub fn running_owner_reach_job_ids(&self) -> Vec<String> {
        let records: Vec<_> = self
            .inner
            .records
            .lock()
            .expect("exec records poisoned")
            .values()
            .filter(|record| record.job && record.intent.owner_gateway_reach)
            .cloned()
            .collect();
        records
            .into_iter()
            .filter(|record| {
                matches!(
                    *record.state.lock().expect("exec state poisoned"),
                    ExecState::Starting | ExecState::Running
                )
            })
            .map(|record| record.intent.exec_id.clone())
            .collect()
    }

    /// The job that `root`, a child of this kernel, is the own process of, while it runs.
    pub fn running_job_rooted_at(&self, root: &ProcessIdentity) -> Option<LaunchIntent> {
        let exec_id = self
            .inner
            .records
            .lock()
            .expect("exec records poisoned")
            .values()
            .filter(|record| record.job)
            .find(|record| {
                record
                    .root
                    .lock()
                    .expect("job root poisoned")
                    .as_ref()
                    .is_some_and(|known| {
                        known.pid == root.pid && known.uid == root.uid && known.start == root.start
                    })
            })
            .map(|record| record.intent.exec_id.clone())?;
        self.running_job(&exec_id)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn job_root(&self, exec_id: &str) -> Option<ProcessIdentity> {
        self.inner
            .records
            .lock()
            .expect("exec records poisoned")
            .get(exec_id)?
            .root
            .lock()
            .expect("job root poisoned")
            .clone()
    }

    pub fn start_now(&self, session_id: &str, exec_id: &str) -> Result<(), DaemonError> {
        let record = self.record(session_id, exec_id)?;
        let state = record.state.lock().expect("exec state poisoned");
        if !matches!(*state, ExecState::Queued { .. }) {
            return Err(error(
                "exec_not_queued",
                "only a launch held before start can be started now",
            ));
        }
        record.force.send_replace(true);
        Ok(())
    }

    /// Whether `requester` may run this launch on another kernel: it is still held, and an
    /// agent asks only for the launches it started itself.
    pub fn ensure_placeable_by(
        &self,
        session_id: &str,
        exec_id: &str,
        requester: &Requester,
    ) -> Result<(), DaemonError> {
        let record = self.record(session_id, exec_id)?;
        if !matches!(
            *record.state.lock().expect("exec state poisoned"),
            ExecState::Queued { .. }
        ) {
            return Err(not_placeable());
        }
        requester.ensure_owns(record.intent.acting_agent.as_deref())
    }

    /// Runs a launch that is still held on another kernel. A process that
    /// already started keeps running where it is.
    pub fn place(
        &self,
        session_id: &str,
        exec_id: &str,
        origin_kernel: &str,
        target: Arc<dyn placement::ExecPlacement>,
    ) -> Result<(), DaemonError> {
        let record = self.record(session_id, exec_id)?;
        let mut state = record.state.lock().expect("exec state poisoned");
        if !matches!(*state, ExecState::Queued { .. }) {
            return Err(not_placeable());
        }
        // Not queued any more: the held launch must not start here, and it
        // reads as starting until the other kernel reports it running.
        *state = ExecState::Starting;
        record.place.send_replace(Some(Arc::new(placement::Placed {
            target,
            attributed_agent: record
                .intent
                .acting_agent
                .as_ref()
                .map(|agent| format!("{origin_kernel}/{agent}")),
            remote_id: Default::default(),
            started_there: Default::default(),
            asked_at: Default::default(),
            asking: Default::default(),
            there: Default::default(),
            answered_at: Default::default(),
        })));
        record.changed.notify_waiters();
        Ok(())
    }

    pub fn cancel_queued(
        &self,
        session_id: &str,
        exec_id: &str,
        before_cancel: impl FnOnce() -> Result<(), DaemonError>,
    ) -> Result<(), DaemonError> {
        let record = self.record(session_id, exec_id)?;
        let state = record.state.lock().expect("exec state poisoned");
        if !matches!(*state, ExecState::Queued { .. }) {
            return Err(error(
                "job_already_started",
                "This command already started and cannot be moved safely",
            ));
        }
        before_cancel()?;
        record.cancel.send_replace(Some(CancelReason::Canceled));
        Ok(())
    }

    pub fn cancel(&self, session_id: &str, exec_id: &str) -> Result<(), DaemonError> {
        let record = self.record(session_id, exec_id)?;
        let _state = record.state.lock().expect("exec state poisoned");
        record.cancel.send_replace(Some(CancelReason::Canceled));
        Ok(())
    }

    pub fn close(&self, session_id: &str, exec_id: &str) -> Result<(), DaemonError> {
        let mut records = self.inner.records.lock().expect("exec records poisoned");
        if records
            .get(exec_id)
            .is_some_and(|record| record.scope != session_id)
        {
            return Err(error("exec_not_found", "this target has no such command"));
        }
        if let Some(record) = records.remove(exec_id) {
            record.cancel.send_replace(Some(CancelReason::Canceled));
        }
        drop(records);
        self.report_work();
        Ok(())
    }

    pub fn end_session(&self, session_id: &str) {
        self.remove_where(|record| record.intent.session_id == session_id);
    }

    pub fn shutdown(&self) {
        self.remove_where(|_| true);
    }

    fn finish(&self, record: &Record, outcome: ExecOutcome) {
        record.finished.store(true, Ordering::Release);
        record.phase.log_finish(&outcome);
        self.inner.admission.forget(&record.intent.exec_id);
        let mut output = record.output.lock().expect("exec output poisoned");
        output.outcome = Some(outcome);
        *record.state.lock().expect("exec state poisoned") = ExecState::Finished;
        record.input.lock().expect("exec input poisoned").sender = None;
        self.inner.running.fetch_sub(1, Ordering::AcqRel);
        // A terminal page also promises the launch no longer counts as running work.
        drop(output);
        record.changed.notify_waiters();
        self.report_work();
    }

    fn remove_where(&self, predicate: impl Fn(&Record) -> bool) {
        self.inner
            .records
            .lock()
            .expect("exec records poisoned")
            .retain(|_, record| {
                if predicate(record) {
                    record.cancel.send_replace(Some(CancelReason::Canceled));
                    false
                } else {
                    true
                }
            });
        self.report_work();
    }
}

fn input_error(failure: mpsc::error::TrySendError<Option<Vec<u8>>>) -> DaemonError {
    match failure {
        mpsc::error::TrySendError::Full(_) => error(
            "exec_input_busy",
            "stdin buffer is full; drain output and retry the same input offset",
        ),
        mpsc::error::TrySendError::Closed(_) => error(
            "exec_stdin_closed",
            "the command closed stdin; drain output and collect its outcome",
        ),
    }
}

fn not_placeable() -> DaemonError {
    error(
        "exec_not_queued",
        "only a launch held before start can run on another kernel; a started process keeps running where it is",
    )
}

pub fn error(code: &str, message: impl Into<String>) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.to_string(),
        message: message.into(),
    }
}
