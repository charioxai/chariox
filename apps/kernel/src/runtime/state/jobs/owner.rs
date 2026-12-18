//! The owner's jobs (`chariox jobs run|list|show`). They run on this driver like an agent's
//! `chariox.jobs.run`, locally, in the kernel scope and filed under `OWNER` in place of an agent.
//! No agent waits for one, so its end is only saved: the handle that keys its supervisor has the
//! shape of a wake but is never stored or delivered.
use super::*;
use crate::room_exec::KERNEL_SCOPE;

/// The name an owner job's record is filed under in place of an agent.
const OWNER: &str = "owner";
const HANDLE_PREFIX: &str = "owner-";
const DEFAULT_TIMEOUT_S: u64 = 3600;

impl KernelRuntimeState {
    /// Starts the owner's `command` in `directory` and answers at once; the job outlives the call.
    pub(in crate::runtime::state) fn run_owner_job(
        &self,
        command: Vec<String>,
        directory: PathBuf,
        timeout_s: Option<u64>,
    ) -> Result<crate::local::JobView, DaemonError> {
        let driver = self.job_driver()?;
        let request = RunJobRequest {
            command: crate::local::JobCommand::Argv(command),
            cwd: None,
            env: vec![],
            needs: Default::default(),
            timeout_s: timeout_s.unwrap_or(DEFAULT_TIMEOUT_S),
            wait_s: 0,
            outputs: vec![],
            machine: None,
            machine_only: false,
        };
        let command = validate(&request)?;
        let job_id = format!("job-{:032x}", rand::random::<u128>());
        let handle = handle(&job_id, command, crate::session::unix_epoch_ms());
        let record = Record::new(&handle, request, directory.clone(), directory);
        driver.save(&record)?;
        let view = summary::view(&record);
        driver.launch(
            handle,
            Pending {
                state: self.clone(),
                record,
            },
        )?;
        Ok(view)
    }

    /// The owner's jobs on this kernel, oldest first.
    pub(in crate::runtime::state) fn owner_jobs(&self) -> Vec<crate::local::JobView> {
        Self::jobs_of(self.own_headers(KERNEL_SCOPE, OWNER)).0
    }

    /// One owner job: what a list shows of it, the end of its output while it runs, and its
    /// full result once it ended.
    pub(in crate::runtime::state) fn owner_job(
        &self,
        id: &str,
    ) -> Result<
        (
            crate::local::JobView,
            Option<String>,
            Option<crate::local::JobResult>,
        ),
        DaemonError,
    > {
        let driver = self.job_driver()?;
        let unknown = || {
            ledger::error(format!(
                "this kernel has no job {id} of yours; chariox jobs list shows your jobs on it"
            ))
        };
        // The owner's jobs only: an agent's job reads as none.
        if !driver.path(id).map_err(|_| unknown())?.exists() {
            return Err(unknown());
        }
        let record = driver.read(id)?;
        if !record.is_owners() {
            return Err(unknown());
        }
        let live_output = record
            .result
            .is_none()
            .then(|| super::execute::Output::read_tail(self, &record).ok())
            .flatten();
        Ok((summary::view(&record), live_output, record.result))
    }

    /// After a start, each unfinished owner job gets its supervisor back: one a reload handed
    /// over follows its command on; any other ends as lost, as an agent's local job does.
    pub(super) fn recover_owner_jobs(&self, driver: &JobDriver) {
        for header in self.own_headers(KERNEL_SCOPE, OWNER) {
            if header.view.state == "finished" || header.view.result.is_some() {
                continue;
            }
            let job_id = header.view.job_id;
            let handle = handle(&job_id, vec![], header.view.started_at_ms);
            if let Recovery::Lost(reason) = driver.recover(&handle) {
                tracing::warn!(%reason, %job_id, "could not recover the owner job");
            }
        }
    }
}

/// Whether a handed-over job's wake ID names an owner job's handle.
pub(super) fn is_handle(wake_id: &str) -> bool {
    wake_id.starts_with(HANDLE_PREFIX)
}

/// The supervisor key of owner job `job_id`, in the wake shape the driver keys jobs by.
pub(super) fn handle(job_id: &str, command: Vec<String>, created_at_ms: u64) -> AgentWake {
    let id = format!("{HANDLE_PREFIX}{job_id}");
    AgentWake {
        registration_id: id.clone(),
        id,
        task_id: String::new(),
        room_id: KERNEL_SCOPE.into(),
        agent_id: OWNER.into(),
        kind: KIND.into(),
        label: String::new(),
        state: "running".into(),
        created_at_ms,
        verified_at_ms: None,
        next_due_ms: None,
        interval_ms: None,
        command,
        match_text: None,
        matched_at_ms: None,
        pid: None,
        exit_code: None,
        summary: String::new(),
        detail: serde_json::json!({ "job_id": job_id }),
        fire_count: 0,
        missed_fires: 0,
        last_fired_at_ms: None,
        last_sequence: None,
        last_delivery: None,
        last_delivered_at_ms: None,
        last_acknowledged_at_ms: None,
        alerted_sequence: None,
    }
}
