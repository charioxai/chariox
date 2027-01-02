//! MP-08 / MP-09 / MP-10 / MP-11: an agent run cannot outlive its executor deadline.
use super::*;
use crate::durable_state::agent_lifecycle::{Operation, Outcome};
use crate::local::{
    AgentDeadlineState, GetAgentDeadlineRequest, LocalDaemonResponse, SetAgentDeadlineRequest,
};

fn refusal(code: &str, message: &str) -> DaemonError {
    DaemonError::MachineRequest {
        code: code.into(),
        message: message.into(),
    }
}

impl KernelRuntimeOwnedState {
    pub fn ensure_agent_before_deadline(&self, room: &str, agent: &str) -> Result<(), DaemonError> {
        self.durable_state_store
            .ensure_agent_before_deadline(room, agent)
    }
}

pub const DEADLINE_CLOCK_BEAT_INTERVAL_MS: u64 = 30_000;

impl KernelRuntimeState {
    pub async fn set_agent_deadline(
        &self,
        caller_user_id: &str,
        request: SetAgentDeadlineRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.set_agent_deadline_inner(caller_user_id, request, None)
            .await
    }

    pub async fn set_agent_deadline_inner(
        &self,
        caller_user_id: &str,
        request: SetAgentDeadlineRequest,
        expected_expired_limit: Option<u64>,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let _rearm = self.owned.agent_deadline_rearm.lock().await;
        let _deadline_edit = self.owned.agent_deadline_edit.lock().await;
        self.authorize_current_external_command()?;
        // A reached deadline ends the agent's work, so only who acts for its owner arms one.
        let agent = self.owned.ensure_agent_owner(
            &request.agent_id,
            caller_user_id,
            "set agent deadline",
        )?;
        if agent.session_id() != request.session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: request.session_id,
                agent_id: request.agent_id,
            });
        }
        let previous = self
            .owned
            .durable_state_store
            .agent_deadline(&request.session_id, &request.agent_id)?;
        if expected_expired_limit.is_some_and(|expected| {
            previous
                .as_ref()
                .is_none_or(|deadline| deadline.deadline_ms != expected)
        }) {
            return Err(refusal(
                "agent_deadline_changed",
                "The agent’s time limit already changed.",
            ));
        }
        self.owned
            .durable_state_store
            .validate_agent_deadline_edit(
                &request.session_id,
                &request.agent_id,
                request.deadline_ms,
            )?;
        // The executor confirms the changed limit before the local transaction commits.
        self.arm_leased_agent_deadline(&agent, request.deadline_ms)
            .await?;
        self.authorize_current_external_command()?;
        let Outcome::Deadline(deadline) =
            self.owned
                .durable_state_store
                .agent_lifecycle(Operation::SetDeadline {
                    room: request.session_id,
                    agent: request.agent_id,
                    deadline: request.deadline_ms,
                })?
        else {
            unreachable!()
        };
        let restored_from_ended = previous.as_ref().is_some_and(|previous| {
            (previous.state == AgentDeadlineState::Reached
                || previous.deadline_ms <= crate::session::unix_epoch_ms())
                && deadline.as_ref().is_none_or(|current| {
                    current.state == AgentDeadlineState::Armed
                        && current.deadline_ms > crate::session::unix_epoch_ms()
                })
        });
        // An extension of an ended limit, by the card or independently, resolves the open card.
        if restored_from_ended {
            if let Some(previous) = previous.as_ref() {
                self.owned.close_deadline_status(previous)?;
                self.owned
                    .restore_deadline_agent_focus(&previous.session_id, &previous.agent_id);
            }
        }
        self.publish_changed_agent_trees();
        Ok(LocalDaemonResponse::AgentDeadline { deadline })
    }

    /// Asks the worker that runs a leased agent to arm the deadline on its backing agent. An
    /// agent that runs on this kernel needs nothing here.
    pub async fn arm_leased_agent_deadline(
        &self,
        agent: &crate::agent::AgentInstance,
        deadline_ms: Option<u64>,
    ) -> Result<(), DaemonError> {
        let Some(remote_execution) = agent.remote_execution().cloned() else {
            return Ok(());
        };
        self.authorize_current_external_command()?;
        let mut config = self.config_snapshot().await;
        if let (Some(relay_url), Some(relay_token)) = (
            remote_execution.relay_url.clone(),
            remote_execution.relay_token.clone(),
        ) {
            config.apply_remote_relay_override(relay_url, relay_token);
        }
        let response = tokio::time::timeout(Duration::from_secs(5), async {
            self.enqueue_leased_worker_request_authorized(
                &config,
                chariox_relay::protocol::ClientTarget {
                    daemon_id: Some(remote_execution.worker_kernel_id.clone()),
                    daemon_alias: None,
                },
                crate::transport::relay_peer::RelayPeerRequest::SetLeasedAgentDeadline {
                    leased_agent_id: remote_execution.leased_agent_id.clone(),
                    deadline_ms,
                },
                Duration::from_secs(5),
                || self.authorize_current_external_command(),
            )
            .await?
            .wait()
            .await
        })
        .await
        .map_err(|_| {
            refusal(
                "agent_deadline_worker_unreachable",
                "the worker did not confirm the agent deadline in time; retry when it is reachable",
            )
        })??;
        match response {
            crate::transport::relay_peer::RelayPeerResponse::LeasedAgentDeadlineSet { .. } => {
                Ok(())
            }
            other => Err(refusal(
                "agent_deadline_worker_refused",
                &format!("unexpected worker deadline response: {other:?}"),
            )),
        }
    }

    /// A client's read: the deadline says when the agent's work stops, so whoever may view the
    /// agent's trace reads it. Arming one stays with who acts for its owner.
    pub fn read_agent_deadline(
        &self,
        caller_user_id: &str,
        request: GetAgentDeadlineRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.owned.ensure_agent_trace_access(
            &request.agent_id,
            caller_user_id,
            "read agent deadline",
        )?;
        self.get_agent_deadline(request)
    }

    pub fn get_agent_deadline(
        &self,
        request: GetAgentDeadlineRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        Ok(LocalDaemonResponse::AgentDeadline {
            deadline: self
                .owned
                .durable_state_store
                .agent_deadline(&request.session_id, &request.agent_id)?,
        })
    }

    /// Called by A03's scheduler independently of Room-tool configuration and caller life.
    pub async fn tick_agent_deadlines(&self, now: u64) -> Result<(), DaemonError> {
        let _deadline_edit = self.owned.agent_deadline_edit.lock().await;
        if !self.owned.durable_state_store.has_agent_deadlines() {
            self.forget_deadline_work(&[]);
            return Ok(());
        }
        let mut due = Vec::new();
        let store = self.owned.durable_state_store.clone();
        let deadlines = tokio::task::spawn_blocking(move || store.agent_deadlines())
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "agent.deadlines",
                message: format!("agent deadlines read failed: {error}"),
            })??;
        if deadlines.iter().any(|deadline| {
            deadline.state == AgentDeadlineState::Armed && deadline.deadline_ms > now
        }) {
            let last_beat = self.owned.durable_state_store.last_deadline_clock_beat_ms();
            if last_beat == 0
                || now < last_beat
                || now.saturating_sub(last_beat) >= DEADLINE_CLOCK_BEAT_INTERVAL_MS
            {
                let store = self.owned.durable_state_store.clone();
                tokio::task::spawn_blocking(move || {
                    store.agent_lifecycle(Operation::BeatDeadlineClock { now })
                })
                .await
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "agent.deadlines",
                    message: format!("agent deadline beat failed: {error}"),
                })??;
            }
        }
        self.warn_of_deadlines(&deadlines, now);
        self.forget_deadline_work(&deadlines);
        let state = self.clone();
        let fenced_due = tokio::task::spawn_blocking(move || -> Result<Vec<_>, DaemonError> {
            let mut due = Vec::new();
            for deadline in deadlines {
                if deadline.deadline_ms > now {
                    continue;
                }
                if deadline.stopped_at_ms.is_some()
                    && !state.agent_work_remains(&deadline.session_id, &deadline.agent_id)?
                {
                    continue;
                }
                // What the limit stops is read before the cleanup removes it, and kept across retries.
                let work = state.deadline_work_at_reach(&deadline);
                // Messages the limit retires were never refused by a delivery; the owner is told once.
                let retires_messages = deadline.reached_at_ms.is_none()
                    && state.has_pending_agent_message(&deadline.session_id, &deadline.agent_id);
                // Fence every due agent before awaiting any physical cleanup.
                state
                    .owned
                    .durable_state_store
                    .agent_lifecycle(Operation::ReachDeadline {
                        room: deadline.session_id.clone(),
                        agent: deadline.agent_id.clone(),
                        now,
                        stopped: false,
                    })?;
                due.push((deadline, work, retires_messages));
            }
            Ok(due)
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "agent.deadlines",
            message: format!("agent deadline fencing failed: {error}"),
        })??;
        for (deadline, work, retires_messages) in fenced_due {
            if retires_messages {
                self.show_deadline_status(&deadline.session_id, &deadline.agent_id)
                    .await;
            }
            due.push((deadline, work));
        }
        let outcomes =
            futures_util::future::join_all(due.iter().map(|(deadline, work)| async move {
                let room = &deadline.session_id;
                let agent = &deadline.agent_id;
                match tokio::time::timeout(
                    Duration::from_secs(5),
                    self.stop_deadline_agent(room, agent),
                )
                .await
                {
                    Ok(Ok(())) => {
                        // Every expiry tells the parent, even with no pending message. Stop
                        // the child first; a failed parent delivery must not keep it running.
                        // Leave the receipt unfinished on failure so the next tick retries.
                        self.send_limit_ended_notice(deadline).await?;
                        let store = self.owned.durable_state_store.clone();
                        let room_owned = room.clone();
                        let agent_owned = agent.clone();
                        let stopped = tokio::task::spawn_blocking(move || {
                            store
                                .agent_lifecycle(Operation::ReachDeadline {
                                    room: room_owned,
                                    agent: agent_owned,
                                    now: crate::session::unix_epoch_ms(),
                                    stopped: true,
                                })
                                .map(|_| ())
                        })
                        .await
                        .map_err(|error| DaemonError::LocalTransport {
                            operation: "agent.deadlines",
                            message: format!("agent deadline stop record failed: {error}"),
                        })?;
                        // The Room hears of it once: when the first cleanup finishes.
                        if stopped.is_ok() {
                            self.owned.clear_deadline_agent_focus(room, agent);
                            if deadline.stopped_at_ms.is_none() {
                                self.announce_deadline_stop(deadline, work);
                                self.show_deadline_status(room, agent).await;
                            }
                        }
                        stopped
                    }
                    Ok(Err(error)) => Err(error),
                    Err(_) => Err(refusal(
                        "agent_deadline_cleanup_pending",
                        "deadline reached; physical cleanup is pending and will retry",
                    )),
                }
            }))
            .await;
        outcomes
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map(|_| ())
    }

    /// Records a final deadline uptime heartbeat during graceful shutdown when
    /// at least one deadline is armed, avoiding up to one beat interval of drift.
    pub fn beat_deadline_clock_for_shutdown(&self) {
        if !self.owned.durable_state_store.has_agent_deadlines() {
            return;
        }
        let Ok(deadlines) = self.owned.durable_state_store.agent_deadlines() else {
            return;
        };
        if deadlines
            .iter()
            .any(|deadline| deadline.state == AgentDeadlineState::Armed)
        {
            let _ = self
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::BeatDeadlineClock {
                    now: crate::session::unix_epoch_ms(),
                });
        }
    }

    pub fn agent_work_remains(&self, room: &str, agent: &str) -> Result<bool, DaemonError> {
        let session = match self.owned.session_store.get_session(room) {
            Ok(session) => session,
            Err(DaemonError::SessionNotFound { .. }) => return Ok(false),
            Err(error) => return Err(error),
        };
        let (active, queued) = self.owned.prompt_state_owner.state_parts(&session, agent);
        Ok(active.is_some()
            || !queued.is_empty()
            || self
                .owned
                .provider_store
                .get_run_for_agent(room, agent)
                .is_some_and(|run| run.state() != crate::provider::ProviderRunState::Ended)
            || !self.owned.unsettled_agent_wakes(room, agent)?.is_empty())
    }

    /// A deadline ends the agent that carries it. Its sub-agents keep their own work: a limit
    /// bounds one agent, and the Room notice names the children that go on.
    async fn stop_deadline_agent(&self, room: &str, agent: &str) -> Result<(), DaemonError> {
        self.stop_one_deadline_agent(room, agent).await
    }

    pub async fn stop_one_deadline_agent(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<(), DaemonError> {
        let owned = &self.owned;
        let session = match owned.session_store.get_session(room) {
            Ok(session) => session,
            Err(DaemonError::SessionNotFound { .. }) => return Ok(()),
            Err(error) => return Err(error),
        };
        let leased = match owned.agent_store.get_agent(agent) {
            Ok(agent) => agent.remote_execution().is_some(),
            Err(DaemonError::AgentNotFound { .. }) => return Ok(()),
            Err(error) => return Err(error),
        };
        let active = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent);
        owned
            .prompt_state_owner
            .remove_queued_prompts_for_agent(&session, agent);
        if let Some(active) = active.as_ref().filter(|_| leased) {
            // The worker runs this turn: cancel it there, as an explicit cancel does, and
            // keep the cleanup pending until the worker settles it.
            Box::pin(self.cancel_remote_agent_prompt_if_matches(
                room,
                agent,
                active.source_attachment_id(),
                Some(active.id()),
                None,
            ))
            .await?;
            owned.persist_deadline_prompt_state(&session, agent)?;
            return Err(refusal(
                "agent_deadline_cleanup_pending",
                &format!(
                    "deadline reached; the worker has not settled the turn of agent {agent} yet. Cleanup retries"
                ),
            ));
        }
        // A leased agent's provider process lives on its worker.
        let run = owned
            .provider_store
            .get_run_for_agent(room, agent)
            .filter(|_| !leased);
        if let Some(active) = &active {
            owned.prompt_state_owner.begin_cancelling_prompt_if_matches(
                &session,
                agent,
                Some(active.id()),
            );
        }
        // The wakes' retirement can end these tasks before the loop below sees them.
        let unfinished_tasks = owned
            .durable_state_store
            .agent_tasks(Some(room), Some(agent))?
            .into_iter()
            .filter(|task| {
                !matches!(
                    task.state,
                    crate::durable_state::agent_lifecycle::ExecutionState::Done
                        | crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
                )
            })
            .map(|task| task.task_id)
            .collect::<Vec<_>>();
        if let Some(deadline) = owned.durable_state_store.agent_deadline(room, agent)? {
            self.mark_jobs_cancelled_by_limit(room, agent, deadline.deadline_ms);
        }
        // Atomically cancel all unfinished tasks (including empty-owner kernel tasks) with the
        // deadline reason and retire owned wakes/deliveries in one transaction.
        owned.cancel_deadline_agent_wakes(room, agent)?;
        self.retract_stale_task_owner_interactions(room).await;
        // The deadline ended these tasks: their parent hears of it, once, whichever path
        // publishes the task first (its turn's end and its cancellation reach it too).
        for task_id in unfinished_tasks {
            let Some(ended) = owned.durable_state_store.agent_task(&task_id)? else {
                continue;
            };
            let answer = owned.answer_with_running_background_note(&ended, None)?;
            owned.background_holds.release(&ended.task_id);
            self.publish_to_parent_once(&ended, None, answer.as_ref(), None)
                .await?;
        }
        if let Some(run) = run
            .as_ref()
            .filter(|run| run.state() != crate::provider::ProviderRunState::Ended)
        {
            // Normal kernel process handles own physical shutdown; no script PID kill.
            let (_, key) = self.finish_provider_process_retirement(run.id()).await?;
            owned
                .connector_adapter_processes
                .shutdown_run(run.id())
                .await;
            owned.remove_provider_process_tracking_for_run(run.id(), key);
            let outcome = owned
                .provider_store
                .terminate_run_provider_only(room, run.id())?;
            owned.clear_active_provider_run_session_pointer(room, run.id())?;
            owned.provider_run_projection.update(outcome.into_run());
        }
        if let Some(active) = active {
            match owned.finalize_local_prompt_cancellation_with_queued_advance(
                room,
                agent,
                active.id(),
                run.as_ref().map(|run| run.id()),
            ) {
                Ok(_) | Err(DaemonError::NoActivePrompt { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        owned.persist_deadline_prompt_state(&session, agent)?;
        owned.await_owned_wakes_settled(room, agent).await
    }
}

impl KernelRuntimeOwnedState {
    /// A stopped-deadline agent must not keep `AgentState::Focused` in Room/agent lists, and
    /// live projections must refresh so `ListSessions` and subscribers see the transition.
    pub fn clear_deadline_agent_focus(&self, room: &str, agent: &str) {
        if let Ok(current) = self.agent_store.get_agent(agent) {
            if matches!(
                current.state(),
                crate::agent::AgentState::Focused | crate::agent::AgentState::Working
            ) {
                let _ = self
                    .agent_store
                    .set_agent_state(agent, crate::agent::AgentState::Idle);
            }
        }
        self.refresh_deadline_room_projection(room);
    }

    /// Clearing or extending an ended deadline restores `AgentState::Focused` if the agent is
    /// still the Room's focused agent, and refreshes cached Room projections.
    pub fn restore_deadline_agent_focus(&self, room: &str, agent: &str) {
        let is_focused = self
            .session_store
            .get_session(room)
            .ok()
            .is_some_and(|session| session.focused_agent_id() == Some(agent));
        if is_focused {
            if let Ok(current) = self.agent_store.get_agent(agent) {
                if current.state() == crate::agent::AgentState::Idle {
                    let _ = self
                        .agent_store
                        .set_agent_state(agent, crate::agent::AgentState::Focused);
                }
            }
        }
        self.refresh_deadline_room_projection(room);
    }

    fn refresh_deadline_room_projection(&self, room: &str) {
        let seq_before = self.session_projection.change_sequence();
        let _ = self.session_snapshot(room);
        if self.session_projection.change_sequence() == seq_before {
            self.session_projection.record_session_activity_change(room);
            self.runtime_projection_changes.record_change();
            self.publish_outside_run_states(Some(room));
        }
    }

    fn persist_deadline_prompt_state(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &str,
    ) -> Result<(), DaemonError> {
        let (active, queued) = self.prompt_state_owner.state_parts(session, agent);
        let mirrored =
            self.session_store
                .mirror_agent_prompt_state(session.id(), agent, active, queued)?;
        self.persist_prompt_session_state(&mirrored, agent)
    }

    /// Wakes (timers, watched processes, terminals, driver sources) that have
    /// not confirmed they stopped. `cancel_owned_agent_wakes` only requests
    /// the stop; a process that ignores SIGTERM stays until SIGKILL.
    pub fn unsettled_agent_wakes(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<Vec<String>, DaemonError> {
        Ok(self
            .durable_state_store
            .agent_wakes(Some(room), Some(agent))?
            .into_iter()
            .filter(|wake| {
                matches!(
                    wake.state.as_str(),
                    "scheduled" | "starting" | "running" | "cancelling"
                )
            })
            .map(|wake| format!("{} ({}, {})", wake.id, wake.kind, wake.state))
            .collect())
    }

    /// The deadline is stopped only once every owned wake has settled; what is
    /// left after the bound is named so the retry and the owner can act on it.
    pub async fn await_owned_wakes_settled(
        &self,
        room: &str,
        agent: &str,
    ) -> Result<(), DaemonError> {
        let bound = Instant::now() + Duration::from_secs(4);
        loop {
            let left = self.unsettled_agent_wakes(room, agent)?;
            if left.is_empty() {
                return Ok(());
            }
            if Instant::now() >= bound {
                return Err(refusal(
                    "agent_deadline_cleanup_pending",
                    &format!(
                        "owned sources have not stopped yet: {}. Retry cleanup after they exit",
                        left.join(", ")
                    ),
                ));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}
