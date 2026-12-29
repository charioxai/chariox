//! Exact owner controls for retained tasks, waits and the events of a wait.
use super::*;
use crate::durable_state::agent_lifecycle::{Operation, Outcome};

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
        Box::pin(self.cancel_agent_task_resources(&cancelled)).await?;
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
                self.record_owner_cancelled_wait_if_closed(&wakes[0]);
                self.stop_cancelled_wait_source(&wakes[0], notice).await;
            }
            return self.agent_cancellation_response(&request.session_id, &wakes[0].task_id);
        }
        let before_reg = store.agent_registration(&request.wake_id)?;
        let Outcome::OwnerFollowEnded {
            task: holder,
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
            self.owned
                .session_store
                .clear_agent_unread_output(&holder.room_id, &holder.agent_id)?;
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
        self.owned.record_wait_cancelled(&task);
        for wake in &stopped {
            self.stop_cancelled_wait_source(wake, notice).await;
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
        self.tell_agent_wait_cancelled(wake, command_stopped, notice)
            .await;
    }

    /// Row 868: the agent learns at its next turn that the person ended its wait, and what of it
    /// still runs is its to stop. A declared wait's commands that the kernel adopted at the end of
    /// the same turn are stopped with it.
    pub async fn tell_agent_wait_cancelled(
        &self,
        wake: &crate::durable_state::agent_lifecycle::AgentWake,
        command_stopped: bool,
        notice_needed: bool,
    ) {
        let declared = super::turn_start_waits::is_declared(wake);
        if declared {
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
        let what = match wake.kind.as_str() {
            "process" | "terminal" | super::adopted_process_wake::KIND if command_stopped => {
                "and the kernel stopped the command; do not start it again unless asked"
            }
            "process" | "terminal" | super::adopted_process_wake::KIND => {
                "; the kernel did not stop its command: if it still runs and is yours, stop it"
            }
            _ if declared => "; if work you started for it still runs, stop it",
            _ => "",
        };
        let notice = format!("The person cancelled your wait on `{}` {what}", wake.label)
            .trim_end()
            .replace(" ;", ";");
        // A yield on the wait gets the cancel receipt as its wake. Otherwise the receipt starts no
        // turn, so the notice waits in the inbox as an owner's cancellation does: the agent's next
        // turn carries it until the agent handles it. The cancel's transaction decided which, so a
        // turn that starts meanwhile does not make the agent hear it twice or not at all.
        if notice_needed {
            if let Err(error) = self
                .owned
                .durable_state_store
                .agent_lifecycle(Operation::Occur(
                    crate::durable_state::agent_lifecycle::occurrence(
                        &wake.room_id,
                        &wake.agent_id,
                        &wake.id,
                        "owner-cancelled",
                        "work_cancelled",
                        serde_json::json!({
                            "wait_work_id": wake.task_id,
                            "wait": wake.label,
                            "message": notice,
                        }),
                    ),
                ))
            {
                tracing::warn!(%error, wake = %wake.id, "the wait's cancel notice was not kept for the agent's next turn");
            }
        }
        self.owned.record_internal_notice_for_agent(
            &wake.room_id,
            None,
            Some(&wake.agent_id),
            self.owned
                .attachment_store
                .list_session_attachment_ids(&wake.room_id),
            notice,
        );
    }
}
