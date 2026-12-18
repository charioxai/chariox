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

#[cfg(test)]
mod admission_tests;
#[cfg(test)]
mod approval_tests;
#[cfg(test)]
mod boot_wait_tests;
#[cfg(test)]
mod cleanup_tests;
mod control;
mod driver;
mod enrolled;
mod execute;
mod handover;
mod held;
#[cfg(test)]
mod held_tests;
mod local;
#[cfg(test)]
mod marker_tests;
mod never_fit;
#[cfg(test)]
mod never_fit_tests;
mod owner;
#[cfg(test)]
mod owner_tests;
mod pending_return;
mod placed;
mod placed_worker;
#[cfg(test)]
mod placement_tests;
mod projection;
mod query;
mod record;
pub(super) mod refusal;
#[cfg(test)]
mod refused_submission_tests;
mod remote;
mod requests;
#[cfg(test)]
mod return_tests;
mod stage;
#[cfg(test)]
mod stage_tests;
#[cfg(test)]
mod storage_tests;
mod summary;
#[cfg(test)]
mod summary_tests;
#[cfg(test)]
mod tests;
mod transcript_row;
#[cfg(test)]
mod transcript_row_tests;

#[cfg(test)]
use driver::completion_payload;
use projection::effective_needs;
use record::{public_record, save_record, CancelCause, Record};
use requests::validate;
use stage::{RemoteStage, StageEvent};
pub(super) use transcript_row::is_job_launch_snapshot;

pub(super) const KIND: &str = "job";
const TAIL_BYTES: usize = 64 * 1024;

pub(crate) use handover::JobHandover;

struct Pending {
    state: KernelRuntimeState,
    record: Record,
}

pub(super) struct JobDriver {
    /// The state this driver was built from; it does not yet hold the driver itself.
    state: KernelRuntimeState,
    /// This driver, so recovery can run a job with a state that holds it.
    this: std::sync::OnceLock<std::sync::Weak<JobDriver>>,
    /// The kernel's command router, bound at startup, so recovery can reach the job gateway.
    router: std::sync::OnceLock<std::sync::Weak<crate::runtime::router::CommandRouter>>,
    pending: std::sync::Mutex<BTreeMap<String, Pending>>,
    live: Arc<std::sync::Mutex<BTreeMap<String, watch::Sender<bool>>>>,
    supervisors: Arc<handover::JobSupervisors>,
    remote_moves: std::sync::Mutex<BTreeMap<String, RemoteMove>>,
    owner_stops: std::sync::Mutex<BTreeSet<String>>,
    /// What asked for each running job to be cancelled, until the job ends and saves it.
    cancel_causes: std::sync::Mutex<BTreeMap<String, CancelCause>>,
    remote_samples:
        std::sync::Mutex<BTreeMap<String, Vec<crate::runtime::process_resources::SessionProcess>>>,
    /// Grants to workers that still hold files not yet returned; rebuilt from the saved plan after a restart.
    return_grants: std::sync::Mutex<
        BTreeMap<String, Arc<dyn crate::room_exec::gateway_placement::GrantedSend>>,
    >,
    /// The job bodies opened, so a test can prove a read path keeps to headers.
    #[cfg(test)]
    body_reads: std::sync::Mutex<Vec<String>>,
}

enum RemoteMove {
    Allocate(crate::runtime::kernel_gateway::Origin),
    Enrolled { kernel: String },
}
