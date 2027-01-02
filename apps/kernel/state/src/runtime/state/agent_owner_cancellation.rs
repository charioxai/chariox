//! Exact owner controls for retained tasks, waits and the events of a wait.
use super::*;
use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome};

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Runs once on the owner's task cancellation after it read the task, before it cancels it.
    pub static AFTER_OWNER_TASK_CANCEL_READ: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}

impl KernelRuntimeState {
    pub fn ensure_owner_agent_cancellation(
        &self,
        command: &crate::runtime::command::KernelCommand,
        room: &str,
        attachment: &str,
    ) -> Result<String, DaemonError> {
        let session = self.owned.session_store.get_session(room)?;
        // The identity the room keeps for its owner: `local` in a room made before enrollment.
        let owner = self.room_member_user_id_in(
            session.owner_user_id(),
            &crate::runtime::command::command_caller_user_id(command),
        );
        if session.owner_user_id() != owner {
            return Err(crate::durable_state::agent_lifecycle::error(
                "only the room owner terminal can cancel an agent's wait or timer; ask the room owner to cancel it",
            ));
        }
        // Row 1256: CLI and Room agent parity may omit `attachment_id` (terminal clients still pass
        // their attachment and have its capability level checked).
        if attachment.trim().is_empty() {
            if command.is_terminal_caller() {
                self.authorize_current_external_command()?;
                return Ok(owner);
            }
            if command.caller.metaagent_id.is_some() || command.agent_user().is_some() {
                return Ok(owner);
            }
            return Err(crate::durable_state::agent_lifecycle::error(
                "only the room owner or an authorized agent can cancel an agent's wait or timer",
            ));
        }
        let attachment = self.owned.ensure_attachment_in_session(room, attachment)?;
        // Work with a goal is cancelled here too, so an agent may bring its own attachment, as for
        // `/goal`.
        if !(command.is_terminal_caller() || command.agent_user().is_some())
            || !super::agent_goal_runtime::may_control_goals(&attachment, &owner)
        {
            return Err(crate::durable_state::agent_lifecycle::error(
                "only the room owner can cancel an agent's wait or timer",
            ));
        }
        Ok(owner)
    }

    pub async fn cancel_owner_agent_task(
        &self,
        command: &crate::runtime::command::KernelCommand,
        request: crate::local::CancelAgentTaskRequest,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        let owner = self.ensure_owner_agent_cancellation(
            command,
            &request.session_id,
            &request.attachment_id,
        )?;
        let task = self
            .owned
            .durable_state_store
            .agent_tasks(Some(&request.session_id), None)?
            .into_iter()
            .find(|task| task.task_id == request.task_id)
            .ok_or_else(|| {
                crate::durable_state::agent_lifecycle::error("that agent work is not in this room")
            })?;
        if task.state == crate::durable_state::agent_lifecycle::ExecutionState::Done {
            return Err(crate::durable_state::agent_lifecycle::error(
                "the agent already finished this work; reload its current state",
            ));
        }
        #[cfg(any(test, feature = "test-support"))]
        AFTER_OWNER_TASK_CANCEL_READ.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook();
            }
        });
        let Outcome::Task(cancelled) = self.owned.commit_task_cancellation(
            &task.room_id,
            &task.agent_id,
            Operation::CancelTask {
                task: task.task_id,
                owner,
                revision: request.revision,
            },
        )?
        else {
            unreachable!()
        };
        self.retract_stale_task_owner_interactions(&request.session_id)
            .await;
        self.reconcile_taken_antigravity_steers_for_agent(&cancelled.room_id, &cancelled.agent_id);
        Box::pin(self.cancel_agent_task_resources(&cancelled)).await?;
        self.notify_undelivered_urgent_messages(
            &cancelled.room_id,
            Some(&cancelled.agent_id),
            crate::durable_state::agent_lifecycle::UndeliveredMessageReason::AgentStopped,
        );
        self.agent_cancellation_response(&request.session_id, &cancelled.task_id)
    }

    /// The owner ends one event of a wait: a wake (a timer, a watched process, any driver source)
    /// or the follow of a peer agent. The event's id is the wake's or the registration's.
    pub async fn cancel_owner_agent_wake(
        &self,
        command: &crate::runtime::command::KernelCommand,
        request: crate::local::CancelAgentWakeRequest,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        let owner = self.ensure_owner_agent_cancellation(
            command,
            &request.session_id,
            &request.attachment_id,
        )?;
        let store = &self.owned.durable_state_store;
        if let Some(before) = store.agent_wake(&request.wake_id)? {
            // A repeated cancel finds the wait already ended: nothing to stop or tell again.
            let was_live = !matches!(
                before.state.as_str(),
                "fired" | "exited" | "lost" | "cancelled"
            );
            let Outcome::OwnerCancelled { wakes, notice } =
                store.agent_lifecycle(Operation::CancelOwnerWake {
                    id: request.wake_id,
                    room: request.session_id.clone(),
                    owner,
                })?
            else {
                unreachable!()
            };
            if was_live {
                self.stop_cancelled_wait_source(&wakes[0], notice).await;
                self.record_owner_cancelled_wait_if_closed(&wakes[0]);
                if wakes[0].kind == "timer"
                    && !crate::durable_state::agent_lifecycle::owner_wait_closed(&wakes[0])
                {
                    if let Ok(Some(owner_task)) =
                        self.owned.durable_state_store.agent_task(&wakes[0].task_id)
                    {
                        if owner_task.state == ExecutionState::Done
                            && owner_task.wait.is_none()
                            && !self.owned.has_live_detached_timers(&owner_task)
                        {
                            self.owned.record_wait_cancelled(&owner_task);
                        }
                    }
                }
            }
            return self.agent_cancellation_response(&request.session_id, &wakes[0].task_id);
        }
        let before_reg = store.agent_registration(&request.wake_id)?;
        let Outcome::OwnerFollowEnded {
            task: holder,
            ended,
            closed,
        } = store.agent_lifecycle(Operation::EndOwnerFollow {
            registration: request.wake_id.clone(),
            room: request.session_id.clone(),
            owner,
        })?
        else {
            unreachable!()
        };
        if closed {
            self.owned.record_wait_cancelled(&holder);
        }
        if ended {
            let label = before_reg
                .as_ref()
                .map(|reg| reg.source_id.as_str())
                .unwrap_or(request.wake_id.as_str());
            let notice = format!("The person cancelled your wait on `{label}`");
            self.owned.record_internal_notice_for_agent(
                &holder.room_id,
                None,
                Some(&holder.agent_id),
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(&holder.room_id),
                notice,
            );
        }
        if closed {
            self.owned
                .session_store
                .clear_agent_unread_output(&holder.room_id, &holder.agent_id)?;
        }
        self.end_peer_follow_on_other_kernel(&holder.agent_id, &request.wake_id)
            .await;
        self.agent_cancellation_response(&request.session_id, &holder.task_id)
    }

    /// When the exact transaction that returned `wake` closed its task's wait quietly, close the
    /// conversation wait row as cancelled and clear the unread dot. Never clears a newer turn's
    /// unread dot on a late exit for a wait that was already closed earlier.
    pub fn record_owner_cancelled_wait_if_closed(
        &self,
        wake: &crate::durable_state::agent_lifecycle::AgentWake,
    ) {
        if !crate::durable_state::agent_lifecycle::owner_wait_closed(wake) {
            return;
        }
        if let Ok(Some(task)) = self.owned.durable_state_store.agent_task(&wake.task_id) {
            self.owned.record_wait_cancelled(&task);
            let _ = self
                .owned
                .session_store
                .clear_agent_unread_output(&task.room_id, &task.agent_id);
        }
    }

    /// The owner ends the wait of a task from the agent's pane: its sources stop, the wait row
    /// says cancelled, and the agent is not woken.
    pub async fn cancel_owner_agent_wait(
        &self,
        command: &crate::runtime::command::KernelCommand,
        request: crate::local::CancelAgentWaitRequest,
    ) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
        let owner = self.ensure_owner_agent_cancellation(
            command,
            &request.session_id,
            &request.attachment_id,
        )?;
        let task = self
            .owned
            .durable_state_store
            .agent_tasks(Some(&request.session_id), None)?
            .into_iter()
            .find(|task| task.task_id == request.task_id)
            .ok_or_else(|| {
                crate::durable_state::agent_lifecycle::error("that agent work is not in this room")
            })?;
        let Outcome::OwnerCancelled {
            wakes: stopped,
            notice,
        } = self
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::CancelOwnerWait {
                task: task.task_id.clone(),
                room: request.session_id.clone(),
                owner,
                started_at_ms: request.started_at_ms,
            })?
        else {
            unreachable!()
        };
        if task.state == ExecutionState::Waiting || !self.owned.has_live_detached_timers(&task) {
            self.owned.record_wait_cancelled(&task);
        }
        let mut stopped_with_status = Vec::with_capacity(stopped.len());
        for wake in &stopped {
            let command_stopped = self.stop_cancelled_wait_source_only(wake).await;
            stopped_with_status.push((wake, command_stopped));
        }
        if !stopped_with_status.is_empty() {
            self.tell_agent_waits_cancelled(&stopped_with_status, notice)
                .await;
        }
        self.owned
            .session_store
            .clear_agent_unread_output(&task.room_id, &task.agent_id)?;
        self.agent_cancellation_response(&request.session_id, &task.task_id)
    }

    /// The ledger already settled the wake; this stops what still runs for it. A source that does
    /// not stop reports its end to a task that is no longer registered, so nobody is woken.
    /// `notice`: the ledger's decision that no yield hears the cancel, so the agent is told.
    pub async fn stop_cancelled_wait_source(
        &self,
        wake: &crate::durable_state::agent_lifecycle::AgentWake,
        notice: bool,
    ) {
        let command_stopped = self.stop_cancelled_wait_source_only(wake).await;
        self.tell_agent_waits_cancelled(&[(wake, command_stopped)], notice)
            .await;
    }

    pub(crate) async fn stop_cancelled_wait_source_only(
        &self,
        wake: &crate::durable_state::agent_lifecycle::AgentWake,
    ) -> bool {
        // Whether the command the wait was on was stopped, for what the agent is told.
        let mut command_stopped = false;
        let stopped = if wake.kind == "process" {
            // False when no running command was in the kernel's hands (a leased command is
            // stopped by its worker): the agent hears it may still run.
            let stopped = self.cancel_agent_watched_process(&wake.id).await;
            command_stopped = matches!(stopped, Ok(true));
            stopped.map(drop)
        } else if wake.kind == super::adopted_process_wake::KIND {
            if let Some(driver) = self.adopted_process_wake_driver.as_ref() {
                command_stopped = driver.stop_command(wake);
            }
            Ok(())
        } else if wake.kind == "timer" {
            // The ledger owns the clock; settling the wake stopped it.
            Ok(())
        } else if wake.kind == super::terminal_wake::KIND {
            // The person's cancel stops the command the wait watches, as its driver's Ctrl-C;
            // the terminal checks it is still that command first. A worker's terminal is the
            // worker's to stop.
            if let Ok(detail) = serde_json::from_value::<super::terminal_wake::TerminalWakeDetail>(
                wake.detail.clone(),
            ) {
                if detail.host_agent.is_none() {
                    command_stopped = self
                        .owned
                        .room_terminals
                        .interrupt_watched_command(
                            wake.room_id.as_str(),
                            &detail.terminal_id,
                            &wake.id,
                        )
                        .unwrap_or(false);
                }
            }
            self.owned
                .agent_wakes
                .drivers
                .get(&wake.kind)
                .and_then(|driver| driver.cancel(wake))
                .map(drop)
        } else {
            self.owned
                .agent_wakes
                .drivers
                .get(&wake.kind)
                .and_then(|driver| driver.cancel(wake))
                .map(drop)
        };
        if let Err(error) = stopped {
            tracing::warn!(%error, wake = %wake.id, "cancelled wait source not stopped");
        }
        self.close_cards_following(wake);
        if super::turn_start_waits::is_declared(wake) {
            let adopted = self
                .owned
                .durable_state_store
                .agent_wakes(Some(&wake.room_id), Some(&wake.agent_id))
                .unwrap_or_default()
                .into_iter()
                .filter(|other| {
                    other.task_id == wake.task_id
                        && other.kind == super::adopted_process_wake::KIND
                        && matches!(other.state.as_str(), "starting" | "running")
                });
            for other in adopted {
                if let Ok(crate::durable_state::agent_lifecycle::Outcome::Wakes(stopped)) =
                    self.owned.durable_state_store.agent_lifecycle(
                        crate::durable_state::agent_lifecycle::Operation::SettleSupersededWake {
                            id: other.id.clone(),
                        },
                    )
                {
                    if let (Some(driver), Some(stopped)) =
                        (self.adopted_process_wake_driver.as_ref(), stopped.first())
                    {
                        driver.stop_command(stopped);
                    }
                }
            }
        }
        command_stopped
    }

    /// Row 868 / Row 3046: the agent learns at its next turn that the person ended its wait(s),
    /// and what of them still runs is its to stop. When one click stops multiple waits on the
    /// same task, coalesce them into one inbox notice so the agent hears it once.
    pub async fn tell_agent_wait_cancelled(
        &self,
        wake: &crate::durable_state::agent_lifecycle::AgentWake,
        command_stopped: bool,
        notice_needed: bool,
    ) {
        self.tell_agent_waits_cancelled(&[(wake, command_stopped)], notice_needed)
            .await;
    }

    pub(crate) async fn tell_agent_waits_cancelled(
        &self,
        wakes: &[(&crate::durable_state::agent_lifecycle::AgentWake, bool)],
        notice_needed: bool,
    ) {
        let Some(&(first, first_stopped)) = wakes.first() else {
            return;
        };
        let (source_id, occurrence_id, payload, notice) = if wakes.len() == 1 {
            let declared = super::turn_start_waits::is_declared(first);
            let what = match first.kind.as_str() {
                "process" | "terminal" | super::adopted_process_wake::KIND if first_stopped => {
                    "and the kernel stopped the command; do not start it again unless asked"
                }
                "process" | "terminal" | super::adopted_process_wake::KIND => {
                    "; the kernel did not stop its command: if it still runs and is yours, stop it"
                }
                _ if declared => "; if work you started for it still runs, stop it",
                _ => "",
            };
            let notice = format!("The person cancelled your wait on `{}` {what}", first.label)
                .trim_end()
                .replace(" ;", ";");
            let payload = serde_json::json!({
                "wait_work_id": first.task_id,
                "wait": first.label,
                "message": notice,
            });
            (
                first.id.clone(),
                "owner-cancelled".to_owned(),
                payload,
                notice,
            )
        } else {
            let labels: Vec<&str> = wakes.iter().map(|(w, _)| w.label.as_str()).collect();
            let listed = labels
                .iter()
                .map(|label| format!("`{label}`"))
                .collect::<Vec<_>>()
                .join(", ");
            let any_cmd_stopped = wakes.iter().any(|(w, stopped)| {
                *stopped
                    && matches!(
                        w.kind.as_str(),
                        "process" | "terminal" | super::adopted_process_wake::KIND
                    )
            });
            let any_cmd_unstopped = wakes.iter().any(|(w, stopped)| {
                !*stopped
                    && matches!(
                        w.kind.as_str(),
                        "process" | "terminal" | super::adopted_process_wake::KIND
                    )
            });
            let any_declared = wakes
                .iter()
                .any(|(w, _)| super::turn_start_waits::is_declared(w));
            let mut suffix = String::new();
            if any_cmd_stopped {
                suffix.push_str(
                    " and the kernel stopped the commands; do not start them again unless asked",
                );
            }
            if any_cmd_unstopped {
                suffix.push_str(
                    "; the kernel did not stop every command: if one still runs and is yours, stop it",
                );
            }
            if any_declared {
                suffix.push_str("; if work you started for them still runs, stop it");
            }
            let notice = format!("The person cancelled your waits on {listed}{suffix}");
            let payload = serde_json::json!({
                "wait_work_id": first.task_id,
                "waits": labels,
                "message": notice,
            });
            (
                first.task_id.clone(),
                format!("owner-cancelled-wait-{}", first.id),
                payload,
                notice,
            )
        };
        // Row 868 + Row 3029: when the ledger settled the cancel (`notice_needed == true`), the
        // passive `work_cancelled` notice waits in the inbox for the agent's next turn without
        // starting one; physical wakes record it on supervisor exit confirmation instead.
        if notice_needed {
            if let Err(error) = self
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::Occur(
                    crate::durable_state::agent_lifecycle::occurrence(
                        &first.room_id,
                        &first.agent_id,
                        &source_id,
                        &occurrence_id,
                        "work_cancelled",
                        payload,
                    ),
                ))
            {
                tracing::warn!(%error, source = %source_id, "the wait's cancel notice was not kept for the agent's next turn");
            }
        }
        self.owned.record_internal_notice_for_agent(
            &first.room_id,
            None,
            Some(&first.agent_id),
            self.owned
                .attachment_store
                .list_session_attachment_ids(&first.room_id),
            notice,
        );
    }
}
