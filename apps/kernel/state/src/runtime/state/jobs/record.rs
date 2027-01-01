use super::*;

use serde::{Deserialize, Serialize};
#[derive(Clone, Serialize, Deserialize)]
pub struct Record {
    pub job_id: String,
    pub wake_id: String,
    pub registration_id: String,
    pub room_id: String,
    pub agent_id: String,
    /// The agent run that started the job. A job reaches its kernel only with that run's
    /// credential, so one that starts after the run ended gets none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_run_id: Option<String>,
    /// Whether a guest's words started the job. It keeps acting on them, whoever writes to its
    /// agent later. `None`: not recorded when it started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub for_a_guest: Option<bool>,
    pub request: RunJobRequest,
    pub workspace: PathBuf,
    pub cwd: PathBuf,
    pub placement: JobPlacement,
    pub started_at_ms: u64,
    #[serde(default)]
    pub running_at_ms: Option<u64>,
    pub state: String,
    pub allocation_ref: Option<String>,
    pub capability_revision: Option<String>,
    pub machine_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_kernel_id: Option<String>,
    pub address: Option<String>,
    pub result: Option<JobResult>,
    #[serde(default)]
    pub exec_id: Option<String>,
    #[serde(default)]
    pub class_id: Option<String>,
    #[serde(default)]
    pub rate_per_minute: Option<crate::local::JobMachineRate>,
    #[serde(default)]
    pub estimate_micros: Option<u64>,
    #[serde(default)]
    pub deleted: bool,
    #[serde(default)]
    pub remote_available: bool,
    #[serde(default)]
    pub remote_refusal: Option<String>,
    #[serde(default)]
    pub estimated_minutes: Option<u64>,
    #[serde(default)]
    pub memory_mib: Option<u64>,
    /// Where the job's worker stands from the saved return plan until its files are home.
    #[serde(default)]
    pub remote: RemoteStage,
    /// Why a cancelled job was cancelled, saved with its result: a later restart or an edit of
    /// the agent's limit must not change what status reports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancel_cause: Option<CancelCause>,
}

/// What asked for a job to be cancelled, the first request that did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CancelCause {
    /// The agent cancelled its own job with `chariox.jobs.cancel`.
    Agent,
    /// The agent's time limit, which was set for this time, ended.
    Limit { deadline_ms: u64 },
}

impl Record {
    pub fn new(wake: &AgentWake, request: RunJobRequest, workspace: PathBuf, cwd: PathBuf) -> Self {
        Self {
            job_id: wake.detail["job_id"]
                .as_str()
                .expect("job wake has an ID")
                .into(),
            wake_id: wake.id.clone(),
            registration_id: wake.registration_id.clone(),
            room_id: wake.room_id.clone(),
            agent_id: wake.agent_id.clone(),
            agent_run_id: None,
            for_a_guest: None,
            request,
            workspace,
            cwd,
            placement: JobPlacement::Local,
            started_at_ms: wake.created_at_ms,
            running_at_ms: None,
            state: "starting".into(),
            allocation_ref: None,
            capability_revision: None,
            machine_label: None,
            held_kernel_id: None,
            address: None,
            result: None,
            exec_id: None,
            class_id: None,
            rate_per_minute: None,
            estimate_micros: None,
            deleted: false,
            remote_available: false,
            remote_refusal: None,
            estimated_minutes: None,
            memory_mib: None,
            remote: RemoteStage::Idle,
            cancel_cause: None,
        }
    }

    /// The folder a remote job uploads and returns: its whole workspace, or the absolute
    /// directory inside it that the request named.
    pub fn transfer_root(&self) -> &Path {
        if self
            .request
            .cwd
            .as_deref()
            .is_some_and(|cwd| Path::new(cwd).is_absolute())
        {
            &self.cwd
        } else {
            &self.workspace
        }
    }

    pub fn transfer_workspace(&self) -> Result<crate::jobs::TransferWorkspace<'_>, DaemonError> {
        crate::jobs::TransferWorkspace::new(&self.workspace, self.transfer_root())
    }

    /// A job whose end is only saved, never reported to its wake, and which runs here: a worker's
    /// job (it executes in its backing room; the wake belongs to the home room, which reads the
    /// result through the lease) and an owner's job (no agent waits for it).
    pub fn saved_only(&self, wake: &AgentWake) -> bool {
        self.room_id != wake.room_id || self.is_owners()
    }

    /// Started by the kernel's owner (`chariox jobs run`), not by an agent.
    pub fn is_owners(&self) -> bool {
        self.room_id == crate::room_exec::KERNEL_SCOPE
    }

    /// The job asked for, holds or may still hold something on a remote machine.
    pub fn has_remote_trace(&self) -> bool {
        self.placement == JobPlacement::Remote
            || self.allocation_ref.is_some()
            || self.remote != RemoteStage::Idle
    }
}

impl JobDriver {
    pub fn path(&self, id: &str) -> Result<PathBuf, DaemonError> {
        if !id.starts_with("job-") || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            return Err(ledger::error("invalid job_id"));
        }
        Ok(self
            .state
            .owned
            .config_projection
            .snapshot()
            .private_runtime_state_root()
            .join("jobs")
            .join(format!("{id}.json")))
    }
    pub fn read(&self, id: &str) -> Result<Record, DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        self.body_reads.lock().unwrap().push(id.to_owned());
        let bytes = std::fs::read(self.path(id)?).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                ledger::error(format!(
                    "no saved result for {id}: the job never started, or its agent's time limit ended before it saved one. chariox.jobs.list shows the jobs of your own agent"
                ))
            } else {
                ledger::error("job result cannot be read")
            }
        })?;
        serde_json::from_slice(&bytes).map_err(|_| ledger::error("job record is unreadable"))
    }
    pub fn save(&self, record: &Record) -> Result<(), DaemonError> {
        save_record(&self.state, record)
    }
    pub fn remove(&self, record: &Record) -> Result<(), DaemonError> {
        summary::remove(&self.state, record)?;
        std::fs::remove_file(self.path(&record.job_id)?)
            .map_err(|error| ledger::error(error.to_string()))?;
        self.state
            .owned
            .session_projection
            .record_session_change(&record.room_id);
        Ok(())
    }

    pub fn own(&self, id: &str, task: &AgentTaskExecution) -> Result<Record, DaemonError> {
        self.path(id)?;
        let record = self.read(id).inspect_err(|error| {
            summary::mark_read_error(&self.state, task, id, &error.to_string());
        })?;
        if record.room_id != task.room_id || record.agent_id != task.agent_id {
            return Err(ledger::error("this agent has no such job"));
        }
        Ok(record)
    }
}

pub fn save_record(state: &KernelRuntimeState, record: &Record) -> Result<(), DaemonError> {
    let path = state
        .owned
        .config_projection
        .snapshot()
        .private_runtime_state_root()
        .join("jobs")
        .join(format!("{}.json", record.job_id));
    let bytes = serde_json::to_vec(record).map_err(|error| ledger::error(error.to_string()))?;
    // A list entry advertises a result only after its full body has been saved.
    atomic_write(&path, &bytes)?;
    summary::save(state, record, bytes.len() as u64)?;
    super::transcript_row::update_job_row(state, record);
    state
        .owned
        .session_projection
        .record_session_change(&record.room_id);
    Ok(())
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), DaemonError> {
    let parent = path.parent().expect("job record parent");
    std::fs::create_dir_all(parent).map_err(|error| ledger::error(error.to_string()))?;
    let temporary = parent.join(format!(".job-{:032x}", rand::random::<u128>()));
    let result = std::fs::write(&temporary, bytes).and_then(|()| std::fs::rename(&temporary, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&temporary);
    }
    result.map_err(|error| ledger::error(error.to_string()))
}

pub fn public_record(record: Record) -> Result<serde_json::Value, DaemonError> {
    Ok(
        serde_json::json!({"job_id":record.job_id,"registration_id":record.registration_id,"placement":record.placement,"state":record.state,"machine":record.machine_label,"address":record.address,"class_id":record.class_id,"rate_per_minute":record.rate_per_minute,"estimate_micros":record.estimate_micros,"deleted":record.deleted,"return_pending":record.remote.holds_worker(),"result":record.result}),
    )
}
