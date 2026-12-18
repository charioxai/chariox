//! Read-only job discovery for the authenticated agent, without command or sudo authority.
use super::*;
use crate::runtime::process_resources::WaitReason;
use std::collections::BTreeMap;

pub(super) const WAIT_ACTION: &str = "Wait for memory or disk pressure to clear; queued work starts automatically. To release your own running work, use chariox.jobs.list, then chariox.jobs.cancel with that job_id.";

impl KernelRuntimeState {
    pub(super) fn own_job_list(&self, task: &AgentTaskExecution) -> serde_json::Value {
        use crate::runtime::process_resources::SessionProcessState;
        let headers = self.own_headers(&task.room_id, &task.agent_id);
        let held: Vec<_> = self
            .held_job_processes(&task.room_id, &headers)
            .into_iter()
            .filter_map(|process| match process.state {
                SessionProcessState::Held(pressure) => Some((process.process.process_id, pressure)),
                _ => None,
            })
            .collect();
        let (jobs, own) = Self::jobs_of(headers);
        let waiting: Vec<_> = held
            .into_iter()
            .map(|(job_id, pressure)| {
                let exec = own
                    .iter()
                    .find(|(_, job)| **job == job_id)
                    .map(|(exec, _)| exec.as_str());
                let next_action = self.wait_action(exec, pressure.reason, &own);
                serde_json::json!({
                    "job_id": job_id, "pressure": pressure, "next_action": next_action
                })
            })
            .collect();
        serde_json::json!({
            "jobs": jobs,
            "waiting": waiting,
            "running_job_ids": jobs.iter().filter(|job| job.state == "running").map(|job| &job.job_id).collect::<Vec<_>>(),
            "next_action": "Use chariox.jobs.status with job_id to open a result; chariox.jobs.cancel with job_id stops your job. Queued jobs start automatically when memory or disk pressure clears."
        })
    }

    pub(super) fn job_response(&self, record: Record) -> Result<serde_json::Value, DaemonError> {
        let wait = record.exec_id.as_ref().and_then(|id| {
            self.owned
                .room_execs
                .list(&record.room_id)
                .into_iter()
                .find(|exec| &exec.exec_id == id)
                .and_then(|exec| match exec.state {
                    crate::room_exec::ExecState::Queued { wait } => Some(wait),
                    _ => None,
                })
        });
        let (running, own) = match wait {
            Some(_) => {
                let (jobs, own) = self.own_jobs(&record.room_id, &record.agent_id);
                let running: Vec<_> = jobs
                    .into_iter()
                    .filter(|job| job.state == "running")
                    .map(|job| job.job_id)
                    .collect();
                (running, own)
            }
            None => Default::default(),
        };
        let live_output = if record.result.is_none() {
            // Status stays available while the log cannot be read (not yet written, or
            // being recovered after a restart); the tail is simply absent until it can.
            super::execute::Output::read_tail(self, &record).ok()
        } else {
            None
        };
        let action = wait
            .as_ref()
            .map(|wait| self.wait_action(record.exec_id.as_deref(), wait.reason, &own));
        let limit = self.limit_cancellation(&record);
        let mut value = public_record(record)?;
        if let Some(tail) = live_output {
            value["output_tail"] = tail.into();
        }
        if let Some(limit) = limit {
            value["cancelled_by"] = limit;
        }
        if let Some(wait) = wait {
            value["waiting"] = serde_json::to_value(wait).expect("launch wait");
            value["running_job_ids"] = serde_json::json!(running);
            value["next_action"] = action.into();
        }
        Ok(value)
    }

    /// What a queued job's agent reads: while memory holds its `exec`, the sample that holds it
    /// with what reserves the room (`own`: its agent's live jobs by exec), then what to do.
    fn wait_action(
        &self,
        exec: Option<&str>,
        reason: WaitReason,
        own: &BTreeMap<String, String>,
    ) -> String {
        let hold = exec
            .filter(|_| reason == WaitReason::Memory)
            .and_then(|exec| self.owned.room_execs.memory_hold(exec));
        match hold {
            Some(hold) => format!("{} {WAIT_ACTION}", hold.describe(own)),
            None => WAIT_ACTION.into(),
        }
    }

    /// The agent's jobs in `room`, oldest first, with its queued and running ones by the exec that
    /// runs them. Read from the small saved headers only: no job body is opened, so a job that
    /// finishes meanwhile never has its saved result loaded here.
    fn own_jobs(
        &self,
        room: &str,
        agent: &str,
    ) -> (Vec<crate::local::JobView>, BTreeMap<String, String>) {
        Self::jobs_of(self.own_headers(room, agent))
    }

    /// The saved job headers of `agent` in `room`.
    pub(super) fn own_headers(&self, room: &str, agent: &str) -> Vec<summary::Summary> {
        summary::read(self, room)
            .into_iter()
            .filter(|header| header.view.agent_id == agent)
            .collect()
    }

    /// The jobs of `headers`, oldest first, and the job of each live exec.
    pub(super) fn jobs_of(
        headers: Vec<summary::Summary>,
    ) -> (Vec<crate::local::JobView>, BTreeMap<String, String>) {
        let execs = headers
            .iter()
            .filter_map(|header| Some((header.live_exec()?.to_owned(), header.view.job_id.clone())))
            .collect();
        let mut jobs: Vec<_> = headers.into_iter().map(|header| header.view).collect();
        jobs.sort_by_key(|job| job.started_at_ms);
        (jobs, execs)
    }

    /// TL6: a job cancelled because its agent's time limit ended says so, and when, for the parent
    /// or successor who finds it later. The cause was saved when the job ended, so a restart or a
    /// new limit for the agent does not change it.
    fn limit_cancellation(&self, record: &Record) -> Option<serde_json::Value> {
        record
            .result
            .as_ref()
            .filter(|result| result.outcome == crate::local::JobOutcome::Cancelled)?;
        let CancelCause::Limit { deadline_ms } = record.cancel_cause? else {
            return None;
        };
        let agent = self.owned.agent_store.get_agent(&record.agent_id).ok();
        let name = agent
            .as_ref()
            .and_then(|agent| agent.alias())
            .unwrap_or(&record.agent_id);
        Some(serde_json::json!({
            "agent_id": record.agent_id,
            "reason": "the agent's time limit ended",
            "at_ms": deadline_ms,
            "next_step": format!("The job did not finish. The owner, or {name}'s parent, can give {name} a new limit with `agent deadline {name} <duration|none>`; then start the command again."),
        }))
    }

    /// A job of a descendant, read by an ancestor of its agent: the same answer its agent gets,
    /// with the agent named. `None` when the caller is not above the job's agent.
    pub(super) fn ancestor_job_status(
        &self,
        driver: &JobDriver,
        id: &str,
        task: &AgentTaskExecution,
    ) -> Result<Option<serde_json::Value>, DaemonError> {
        let Ok(record) = driver.read(id) else {
            return Ok(None);
        };
        let Ok(owner) = self.owned.agent_store.get_agent(&record.agent_id) else {
            return Ok(None);
        };
        let agents = self.owned.agent_store.list_agents();
        if !crate::agent::authority_limit::ancestors(&owner, &agents)
            .iter()
            .any(|ancestor| ancestor.id() == task.agent_id)
        {
            return Ok(None);
        }
        let agent = serde_json::json!({"id": owner.id(), "alias": owner.alias()});
        let mut value = self.job_response(record)?;
        value["agent"] = agent;
        Ok(Some(value))
    }
}
