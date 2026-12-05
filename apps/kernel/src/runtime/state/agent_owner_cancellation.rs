//! Exact owner controls for retained tasks, waits and the events of a wait.
use super::*;
use crate::durable_state::agent_lifecycle::{Operation, Outcome};

#[cfg(test)]
thread_local! {
    /// Runs once on the owner's task cancellation after it read the task, before it cancels it.
    pub(super) static AFTER_OWNER_TASK_CANCEL_READ: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}

impl KernelRuntimeState {
    fn ensure_owner_agent_cancellation(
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
        let attachment = self.owned.ensure_attachment_in_session(room, attachment)?;
        if !command.is_terminal_caller()
            || session.owner_user_id() != owner
            || attachment.owner_user_id() != owner
            || !matches!(
                attachment.capability_level(),
                crate::attachment::ClientCapabilityLevel::FullTerminal
                    | crate::attachment::ClientCapabilityLevel::InteractiveStructured
            )
        {
            return Err(crate::durable_state::agent_lifecycle::error(
                "only the room owner terminal can cancel an agent's wait or timer",
            ));
        }
        Ok(owner)
    }

    pub(crate) async fn cancel_owner_agent_task(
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
        #[cfg(test)]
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
    pub(crate) async fn cancel_owner_agent_wake(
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
        if store.agent_wake(&request.wake_id)?.is_some() {
            let Outcome::Wakes(wakes) = store.agent_lifecycle(Operation::CancelOwnerWake {
                id: request.wake_id,
                room: request.session_id.clone(),
                owner,
            })?
            else {
                unreachable!()
            };
            self.stop_cancelled_wait_source(&wakes[0]).await;
            return self.agent_cancellation_response(&request.session_id, &wakes[0].task_id);
        }
        let Outcome::Task(holder) = store.agent_lifecycle(Operation::EndOwnerFollow {
            registration: request.wake_id.clone(),
            room: request.session_id.clone(),
            owner,
        })?
        else {
            unreachable!()
        };
        self.end_peer_follow_on_other_kernel(&holder.agent_id, &request.wake_id)
            .await;
        self.agent_cancellation_response(&request.session_id, &holder.task_id)
    }

    /// The owner ends the wait of a task from the agent's pane: its sources stop, the wait row
    /// says cancelled, and the agent is not woken.
    pub(crate) async fn cancel_owner_agent_wait(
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
        let Outcome::Wakes(stopped) =
            self.owned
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
            self.stop_cancelled_wait_source(wake).await;
        }
        self.owned
            .session_store
            .clear_agent_unread_output(&task.room_id, &task.agent_id)?;
        self.agent_cancellation_response(&request.session_id, &task.task_id)
    }

    /// The ledger already settled the wake; this stops what still runs for it. A source that does
    /// not stop reports its end to a task that is no longer registered, so nobody is woken.
    async fn stop_cancelled_wait_source(
        &self,
        wake: &crate::durable_state::agent_lifecycle::AgentWake,
    ) {
        let stopped = if wake.kind == "process" {
            self.cancel_agent_watched_process(&wake.id).await.map(drop)
        } else if wake.kind == "timer" {
            // The ledger owns the clock; settling the wake stopped it.
            Ok(())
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
    }
}

#[cfg(test)]
#[path = "enrolled_owner_terminal_controls_tests.rs"]
mod enrolled_owner_terminal_controls_tests;
