//! MP-08/MP-09/MP-10/MP-11 A10: lease-admitted worker process execution.
use super::*;
use crate::durable_state::agent_lifecycle::{
    self as ledger, LeasedProcessMutation, LeasedProcessReceipt, Operation, Outcome,
};
use crate::transport::relay_peer::LeasedWatchedProcessAction;
use sha2::{Digest, Sha256};

pub(super) fn process_digest(
    wake: &ledger::AgentWake,
    cwd: &Option<String>,
) -> Result<String, DaemonError> {
    Ok(format!(
        "{:x}",
        Sha256::digest(
            serde_json::to_vec(&(&wake.command, &wake.match_text, cwd))
                .map_err(|_| ledger::error("process command encoding failed"))?
        )
    ))
}

pub(super) fn launch_digest(
    wake: &ledger::AgentWake,
    cwd: &Option<String>,
    job: Option<&crate::local::RunJobRequest>,
) -> Result<String, DaemonError> {
    match job {
        Some(job) => Ok(format!(
            "{:x}",
            Sha256::digest(
                serde_json::to_vec(job)
                    .map_err(|_| ledger::error("job request encoding failed"))?,
            )
        )),
        None => process_digest(wake, cwd),
    }
}

impl KernelRuntimeState {
    /// The first pass after a start: processes the previous program handed
    /// over are supervised again before restart cleanup, which would call a
    /// live one lost and leave it running with nothing to stop it.
    pub(super) fn recover_worker_processes(
        &self,
        handed_over: Vec<crate::runtime::state::WatchedHandover>,
        now: u64,
    ) -> Result<(), DaemonError> {
        self.adopt_watched_processes(handed_over, now)?;
        self.recover_worker_leased_processes(now)
    }

    // MP-08/MP-10/MP-11: restart cleanup does not depend on a surviving lease.
    fn recover_worker_leased_processes(&self, now: u64) -> Result<(), DaemonError> {
        let receipts: Vec<_> = self
            .owned
            .durable_state_store
            .leased_process_receipts()?
            .into_iter()
            .filter(|r| {
                r.wake.kind == "process"
                    && matches!(r.wake.state.as_str(), "starting" | "running" | "cancelling")
                    && r.wake.created_at_ms < self.owned.agent_wakes.started_at_ms
                    && !self.owned.agent_wakes.processes.contains(&r.wake.id)
            })
            .collect();
        if receipts.is_empty() {
            return Ok(());
        }
        let launches = receipts
            .iter()
            .map(|r| {
                (
                    r.wake.id.clone(),
                    r.process_start_ticks
                        .and_then(super::agent_process_group::start_time_ms)
                        .unwrap_or(r.wake.created_at_ms),
                )
            })
            .collect();
        let stopped = super::agent_process_group::reap_orphans(&launches);
        for receipt in receipts {
            let cleanup = if stopped.is_ok() {
                "attributable orphan exits confirmed"
            } else {
                "physical cleanup unconfirmed; operator reconciliation required"
            };
            self.apply_agent_process_receipt(Operation::ProcessExited {
                id: receipt.wake.id,
                exit_code: None,
                tail: format!(
                    "process_lost: worker restarted; original launch is never replayed; {cleanup}"
                ),
                now,
            })?;
        }
        Ok(())
    }

    pub(crate) async fn relay_leased_watched_process(
        &self,
        leased: &str,
        action: LeasedWatchedProcessAction,
    ) -> Result<Option<LeasedProcessReceipt>, DaemonError> {
        let _operation = self.leased_agent_operations.lock(leased).await;
        let (id, binding) = match &action {
            LeasedWatchedProcessAction::Start { wake, binding, .. } => (wake.id.as_str(), binding),
            LeasedWatchedProcessAction::Query { wake_id, binding }
            | LeasedWatchedProcessAction::Cancel { wake_id, binding } => {
                (wake_id.as_str(), binding)
            }
        };
        if binding.leased_agent_id != leased {
            return Err(ledger::error("leased process request identity mismatch"));
        }
        let leased = leased.to_string();
        self.with_app_side_effect(move |app| {
            crate::app::RemoteLeaseRuntime::new(app).consume_leased_agent_authorization(&leased)
        })
        .await?;
        let store = &self.owned.durable_state_store;
        if let Some(mut stored) = store.leased_process_receipt(id)? {
            if &stored.binding != binding {
                return Err(ledger::error(
                    "leased process receipt belongs to another lease or run",
                ));
            }
            if let LeasedWatchedProcessAction::Start { wake, cwd, job, .. } = &action {
                if launch_digest(wake, cwd, job.as_deref())? != stored.command_digest {
                    return Err(ledger::error("leased process command identity changed"));
                }
            }
            let (b, w) = (binding.clone(), stored.wake.clone());
            let target = self
                .with_app_side_effect(move |app| {
                    crate::app::RemoteLeaseRuntime::new(app).leased_process_target(&b, &w, false)
                })
                .await;
            match target {
                Ok(_) => {}
                // The authenticated home owns this exact stored binding. Lease loss
                // does not revoke its ability to stop that launch, but cannot authorize Start.
                Err(
                    DaemonError::LeasedAgentNotFound { .. }
                    | DaemonError::ExecutionLeaseNotFound { .. },
                ) if matches!(
                    action,
                    LeasedWatchedProcessAction::Query { .. }
                        | LeasedWatchedProcessAction::Cancel { .. }
                ) => {}
                Err(error) => return Err(error),
            }
            if stored.wake.kind == super::jobs::KIND {
                return self
                    .placed_job_receipt(
                        stored,
                        matches!(action, LeasedWatchedProcessAction::Cancel { .. }),
                    )
                    .map(Some);
            }
            if matches!(action, LeasedWatchedProcessAction::Cancel { .. })
                && matches!(stored.wake.state.as_str(), "starting" | "running")
            {
                let revision = stored.revision;
                stored.wake.state = "cancelling".into();
                store.agent_lifecycle(Operation::LeasedProcess(LeasedProcessMutation::Update {
                    id: id.into(),
                    expected_revision: revision,
                    receipt: stored,
                }))?;
                self.owned.agent_wakes.processes.terminate(id);
            }
            // A persisted PID is never a supervised handle after worker restart.
            let stored = store.leased_process_receipt(id)?.unwrap();
            if matches!(
                stored.wake.state.as_str(),
                "starting" | "running" | "cancelling"
            ) && !self.owned.agent_wakes.processes.contains(id)
            {
                let launch = stored
                    .process_start_ticks
                    .and_then(super::agent_process_group::start_time_ms)
                    .unwrap_or(stored.wake.created_at_ms);
                // A receipt never grants arbitrary PID authority. The common reaper
                // pins only attributable orphan descendants of this owned launch.
                let _ = super::agent_process_group::reap_orphans(
                    &[(stored.wake.id.clone(), launch)].into(),
                );
                self.apply_agent_process_receipt(Operation::ProcessExited{id:id.into(),exit_code:None,tail:"process_lost: worker no longer supervises the launch; it is never relaunched".into(),now:crate::session::unix_epoch_ms()})?;
            }
            return store.leased_process_receipt(id);
        }
        let LeasedWatchedProcessAction::Start {
            mut wake,
            binding,
            cwd,
            job,
        } = action
        else {
            return Ok(None);
        };
        if let Some(job) = job {
            return Box::pin(self.start_worker_placed_job(wake, binding, *job))
                .await
                .map(Some);
        }
        if !cfg!(any(target_os = "linux", target_os = "macos")) {
            return Err(ledger::error("leased watched processes need Linux or macOS ownership verification on the execution worker"));
        }
        if wake.kind != "process"
            || wake.command.is_empty()
            || wake.command.len() > 64
            || wake.command[0].is_empty()
            || wake
                .command
                .iter()
                .any(|s| s.len() > 4096 || s.chars().any(char::is_control))
            || wake
                .match_text
                .as_ref()
                .is_some_and(|s| s.is_empty() || s.len() > 200 || s.chars().any(char::is_control))
        {
            return Err(ledger::error("invalid leased process argv or match"));
        }
        let (b, w) = (binding.clone(), wake.clone());
        let (room, agent, prompt) = self
            .with_app_side_effect(move |app| {
                crate::app::RemoteLeaseRuntime::new(app).leased_process_target(&b, &w, true)
            })
            .await?;
        let run = self.watched_process_run(&binding.worker_provider_run_id)?;
        if run.agent_instance_id() != Some(agent.as_str()) || run.session_id() != room {
            return Err(ledger::error(
                "leased process requires the leased agent's own build run",
            ));
        }
        let directory = super::agent_process_watch::leased_process_cwd(&run, cwd.as_deref())?;
        let mut approval_wake = wake.clone();
        approval_wake.room_id = room.clone();
        approval_wake.agent_id = agent.clone();
        self.approve_leased_agent_process(
            &run,
            &approval_wake,
            &directory,
            prompt
                .as_deref()
                .ok_or_else(|| ledger::error("worker prompt missing"))?,
        )
        .await?;
        let (b, w) = (binding.clone(), wake.clone());
        self.with_app_side_effect(move |app| {
            crate::app::RemoteLeaseRuntime::new(app).leased_process_target(&b, &w, true)
        })
        .await?;
        let run = self.watched_process_run(run.id())?;
        wake.state = "starting".into();
        // Worker clock pins orphan recovery even when home clocks differ.
        wake.created_at_ms = crate::session::unix_epoch_ms();
        wake.pid = None;
        wake.verified_at_ms = None;
        let receipt = LeasedProcessReceipt {
            job: None,
            command_digest: process_digest(&wake, &cwd)?,
            worker_boot_id: std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
                .map_err(|_| ledger::error("worker boot identity unavailable"))?
                .trim()
                .into(),
            process_start_ticks: None,
            matched_line: None,
            output_tail: String::new(),
            revision: 1,
            backing_room: room,
            backing_agent: agent,
            binding,
            wake: wake.clone(),
        };
        let Outcome::LeasedProcess(Some(admitted)) = store.agent_lifecycle(
            Operation::LeasedProcess(LeasedProcessMutation::Intent(receipt)),
        )?
        else {
            return Err(ledger::error("process intent receipt missing"));
        };
        // The intent is never replayed as a new launch, including a lost start response.
        if admitted.wake.state != "starting" {
            return Ok(Some(admitted));
        }
        let vault = match wake.detail.get("vault").filter(|v| !v.is_null()) {
            Some(value) => {
                let spec = super::vault_command::VaultCommandSpec::from_wake_detail(value)?;
                let context = self.vault_leased_context_for_run(&run).await?;
                self.read_vault_command_injection(&context, &spec, "events_process")
                    .await?
            }
            None => super::vault_command::VaultCommandInjection::default(),
        };
        self.start_agent_process_with_vault(
            wake.clone(),
            &run,
            super::agent_process_watch::WatchedProcessStart {
                argv: wake.command.clone(),
                cwd: directory,
                task: &wake.task_id,
                prompt: &wake.task_id,
                vault,
            },
        )
        .await?;
        store.leased_process_receipt(&wake.id)
    }
}
