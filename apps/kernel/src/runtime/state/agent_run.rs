//! What `chariox.agents.run` needs of the runtime: the wait for a worker's end, its answer, and
//! the hand-over of a worker that outlives the call to the event path.
use super::agent_run_waiters::WorkerEnd;
use super::*;
use crate::durable_state::agent_lifecycle::{self as ledger, ExecutionState};

/// The answer a call returns for one worker; the whole answer is read with `chariox.history.turn`.
const WORKER_ANSWER_CHARS: usize = 16 * 1024;

/// Whose turn a `chariox.agents.run` call belongs to: a provider run of this kernel, or a leased
/// agent whose worker kernel forwarded the call with its lease-verified home context.
#[derive(Clone, Copy)]
pub(crate) enum WorkerCaller<'a> {
    Local(&'a crate::provider::RuntimeProviderRun),
    Leased(&'a crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext),
}

impl WorkerCaller<'_> {
    /// The run a worker is spawned under; a leased caller has none on this kernel.
    pub(crate) fn spawn_run(&self) -> Option<&crate::provider::RuntimeProviderRun> {
        match self {
            Self::Local(run) => Some(*run),
            Self::Leased(_) => None,
        }
    }

    fn room(&self) -> &str {
        match self {
            Self::Local(run) => run.session_id(),
            Self::Leased(context) => &context.home_session_id,
        }
    }

    fn agent(&self) -> &str {
        match self {
            Self::Local(run) => run.agent_instance_id().unwrap_or_default(),
            Self::Leased(context) => &context.home_agent_id,
        }
    }
}

impl KernelRuntimeState {
    /// This state acting as the caller's own turn, as its tools do.
    pub(crate) fn with_worker_caller_origin(&self, caller: WorkerCaller<'_>) -> Self {
        match caller {
            WorkerCaller::Local(run) => {
                self.with_room_provider_origin(run.agent_instance_id(), Some(run.id()))
            }
            WorkerCaller::Leased(context) => self.with_room_provider_origin(
                Some(&context.home_agent_id),
                Some(&crate::provider::projected_leased_provider_run_id(
                    &context.leased_agent_id,
                    &context.worker_provider_run_id,
                )),
            ),
        }
    }

    /// `caller`'s call waits for the end of its worker `name`, the agent `worker`.
    pub(crate) fn wait_for_worker(
        &self,
        caller: &str,
        worker: &str,
        name: &str,
    ) -> tokio::sync::oneshot::Receiver<WorkerEnd> {
        self.owned.agent_run_waiters.register(caller, worker, name)
    }

    /// A worker's end that no call took to its caller: the caller hears of it as of any child's
    /// end, so a call that ended before its answer was returned loses nothing.
    /// An end of a claimed publication is told from its claim, which the call left pending, under
    /// the hold the call kept; any other is this end's one delivery to the parent's inbox.
    pub(crate) fn announce_undelivered_worker(&self, mut end: WorkerEnd) {
        #[cfg(test)]
        if self.owned.agent_run_waiters.stopped_with_calls() {
            return;
        }
        let state = self.clone();
        tokio::spawn(async move {
            let told = match end.telling.take() {
                Some(hold) => state
                    .tell_returned_worker_end(&end.task, hold)
                    .await
                    .map(drop),
                None => {
                    state
                        .announce_child_finished(
                            &end.task,
                            Some(&end.outcome),
                            end.public_answer.as_ref(),
                        )
                        .await
                }
            };
            if let Err(error) = told {
                tracing::warn!(%error, agent_id=%end.task.agent_id,
                    "child_finished of a worker no call answered was not delivered");
            }
        });
    }

    /// See `AgentRunWaiters::abandon`.
    pub(crate) fn abandon_worker_wait(
        &self,
        worker: &str,
        end: &mut tokio::sync::oneshot::Receiver<WorkerEnd>,
    ) -> Option<WorkerEnd> {
        self.owned.agent_run_waiters.abandon(worker, end)
    }

    /// The call returns these worker ends to its caller in its aggregate, in place of inbox
    /// events, so the caller's delegate obligations are met: one step records every receipt
    /// and handles the ends' source events as `chariox.events.ack` would. Until it commits,
    /// each end stays pending, to be told again if the aggregate never reaches the caller.
    pub(crate) fn settle_returned_workers<'a>(
        &self,
        room: &str,
        caller: &str,
        ends: impl IntoIterator<Item = &'a WorkerEnd>,
    ) -> Result<(), DaemonError> {
        let store = &self.owned.durable_state_store;
        let ends = ends.into_iter().collect::<Vec<_>>();
        let tasks = ends.iter().map(|end| &end.task).collect::<Vec<_>>();
        if tasks.is_empty() {
            return Ok(());
        }
        let mut handled = Vec::new();
        store.scan_agent_inbox(room, caller, 0, None, |event| {
            if event.is_source_outcome()
                && tasks.iter().any(|task| event.reports_source(&task.task_id))
                && event.state != "handled"
            {
                handled.push(event.sequence);
            }
            std::ops::ControlFlow::Continue(())
        })?;
        store.record_agent_worker_results_returned(room, caller, tasks, handled)?;
        // Row 777: work a worker left running can end while the call still holds its end. Nobody
        // settled the delegation in the caller's Room then: the receipt above does.
        // The caller has its answer by now, so a failure here never takes that back.
        for end in ends {
            let settled =
                self.owned
                    .finished_task_left_work(&end.task)
                    .and_then(|left| match left {
                        true => Ok(()),
                        false => self.settle_in_parent_room(&end.task, end.public_answer.as_ref()),
                    });
            if let Err(error) = settled {
                tracing::warn!(%error, agent_id=%end.task.agent_id,
                    "the delegation of a returned worker was not settled in its caller's Room");
            }
        }
        Ok(())
    }

    /// One worker of a finished call: its status and, for a worker that finished, its answer.
    pub(crate) fn worker_result(
        &self,
        name: &str,
        end: &WorkerEnd,
    ) -> Result<serde_json::Value, DaemonError> {
        let task = &end.task;
        let mut result = serde_json::json!({
            "name": name,
            "agent": task.agent_id,
            "work_id": task.task_id,
        });
        if task.state == ExecutionState::Done {
            let answer = self
                .owned
                .public_agent_task_answer_within(task, None, Some(WORKER_ANSWER_CHARS))?
                .unwrap_or_default();
            if answer.get("missing_chars").is_some() {
                result["answer_truncated"] = true.into();
            }
            let answer = answer["excerpt"].as_str().unwrap_or_default();
            result["answer"] = answer.into();
        }
        if end.outcome.kind == crate::provider::TurnOutcomeKind::Completed {
            result["status"] = "done".into();
        } else {
            result["status"] = if end.outcome.kind == crate::provider::TurnOutcomeKind::Cancelled {
                "cancelled"
            } else {
                "failed"
            }
            .into();
            result["reason"] = end.outcome.summary().into();
            result["recovery"] = end.outcome.notice().into();
        }
        if end.deadline_reached {
            result["deadline_reached"] = true.into();
        }
        if self
            .owned
            .durable_state_store
            .agent_has_other_unfinished_task(&task.room_id, &task.agent_id, &task.task_id)?
        {
            result["other_tasks_unfinished"] = true.into();
        }
        self.owned.tell_work_going_on(task, &mut result)?;
        crate::secret_redaction::redact_json_secrets(&mut result);
        Ok(result)
    }

    /// The call stops waiting for a worker that is still running: the caller follows it as it
    /// would after `agent spawn`, and its end arrives as `child_finished`.
    pub(crate) async fn follow_running_worker(
        &self,
        caller: WorkerCaller<'_>,
        origin_prompt_id: &str,
        worker: &str,
    ) -> Result<String, DaemonError> {
        let followed = self
            .dispatch_caller_event_tool(
                caller,
                "chariox.events.subscribe",
                self.caller_task_args(caller, origin_prompt_id, "source_id", worker)?,
            )
            .await?;
        followed.payload["registration_id"]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| ledger::error("following the worker returned no registration"))
    }

    /// The worker ended while the call was handing it over: the call answers it instead.
    pub(crate) async fn unfollow_worker(
        &self,
        caller: WorkerCaller<'_>,
        origin_prompt_id: &str,
        registration_id: &str,
    ) -> Result<(), DaemonError> {
        self.dispatch_caller_event_tool(
            caller,
            "chariox.events.unsubscribe",
            self.caller_task_args(caller, origin_prompt_id, "registration_id", registration_id)?,
        )
        .await
        .map(|_| ())
    }

    /// An event tool of the caller's turn: a leased caller's belongs to the home ledger.
    async fn dispatch_caller_event_tool(
        &self,
        caller: WorkerCaller<'_>,
        name: &str,
        args: serde_json::Value,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        match caller {
            WorkerCaller::Local(run) => self.dispatch_agent_event_tool(run, name, args).await,
            WorkerCaller::Leased(context) => {
                self.dispatch_leased_agent_event_tool(context, name, args)
                    .await
            }
        }
    }

    fn caller_task_args(
        &self,
        caller: WorkerCaller<'_>,
        origin_prompt_id: &str,
        key: &str,
        value: &str,
    ) -> Result<serde_json::Value, DaemonError> {
        let task = self
            .owned
            .durable_state_store
            .agent_turn_task(caller.room(), caller.agent(), origin_prompt_id)?
            .ok_or_else(|| ledger::error("this turn's work_id is unknown"))?;
        Ok(serde_json::json!({
            "work_id": task.task_id,
            "origin_prompt_id": origin_prompt_id,
            key: value,
        }))
    }
}
