//! MP-08 / MP-09 / MP-10 / MP-11: durable commands, independent of a provider tool timeout.
use super::wake_driver::{Cancel, Liveness, Recovery, WakeDriver, WakeOccurrence};
use super::*;
use crate::durable_state::agent_lifecycle::{
    self as ledger, AgentTaskExecution, AgentWake, WakeEnd,
};
use crate::local::{
    JobMachineTarget, JobOutcome, JobPlacement, JobRanOn, JobResult, RunJobRequest,
};
use tokio::sync::watch;

pub mod control;
pub mod driver;
pub mod enrolled;
pub mod execute;
pub mod handover;
pub mod held;
pub mod local;
pub mod never_fit;
pub mod owner;
pub mod pending_return;
pub mod placed;
pub mod placed_worker;
pub mod projection;
pub mod query;
pub mod record;
pub mod refusal;
pub mod remote;
pub mod requests;
pub mod stage;
pub mod summary;
pub mod transcript_row;

#[cfg(any(test, feature = "test-support"))]
use driver::completion_payload;
use projection::effective_needs;
use record::{public_record, save_record, CancelCause, Record};
use requests::validate;
use stage::{RemoteStage, StageEvent};
pub use transcript_row::is_job_launch_snapshot;

pub const KIND: &str = "job";
pub const TAIL_BYTES: usize = 64 * 1024;

pub use handover::JobHandover;

pub struct Pending {
    pub state: KernelRuntimeState,
    pub record: Record,
}

pub struct JobDriver {
    /// The state this driver was built from; it does not yet hold the driver itself.
    pub state: KernelRuntimeState,
    /// This driver, so recovery can run a job with a state that holds it.
    pub this: std::sync::OnceLock<std::sync::Weak<JobDriver>>,
    /// The kernel's command router, bound at startup, so recovery can reach the job gateway.
    pub router: std::sync::OnceLock<std::sync::Weak<dyn super::JobRouterPort>>,
    pub pending: std::sync::Mutex<BTreeMap<String, Pending>>,
    pub live: Arc<std::sync::Mutex<BTreeMap<String, watch::Sender<bool>>>>,
    pub supervisors: Arc<handover::JobSupervisors>,
    pub remote_moves: std::sync::Mutex<BTreeMap<String, RemoteMove>>,
    pub owner_stops: std::sync::Mutex<BTreeSet<String>>,
    /// What asked for each running job to be cancelled, until the job ends and saves it.
    pub cancel_causes: std::sync::Mutex<BTreeMap<String, CancelCause>>,
    pub remote_samples:
        std::sync::Mutex<BTreeMap<String, Vec<crate::runtime::process_resources::SessionProcess>>>,
    /// Grants to workers that still hold files not yet returned; rebuilt from the saved plan after a restart.
    pub return_grants: std::sync::Mutex<
        BTreeMap<String, Arc<dyn crate::room_exec::gateway_placement::GrantedSend>>,
    >,
    /// The job bodies opened, so a test can prove a read path keeps to headers.
    #[cfg(any(test, feature = "test-support"))]
    pub body_reads: std::sync::Mutex<Vec<String>>,
}

pub enum RemoteMove {
    Allocate(crate::runtime::kernel_gateway::Origin),
    Enrolled { kernel: String },
}
