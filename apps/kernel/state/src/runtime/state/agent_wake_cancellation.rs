//! MP-09 A03: close wake ownership before removing an agent or Room.
use super::wake_driver::Cancel;
use super::*;
use crate::durable_state::agent_lifecycle::{AgentWake, ExecutionState, Operation, Outcome};

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Runs once on the deadline cancellation thread just before retiring wakes/cancelling tasks.
    pub static BEFORE_DEADLINE_TASK_CANCEL: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}

impl KernelRuntimeOwnedState {
    /// Best-effort: a wake-ledger failure is reported but never blocks Room
    /// or agent teardown, and watched processes are stopped regardless.
    pub fn cancel_owned_agent_wakes(&self, room: &str, agent: Option<&str>) {
        let _ = self.retire_owned_agent_wakes(room, agent, false);
    }

    /// Kernel deadline stop: atomically cancels all unfinished tasks for `(room, agent)` with
    /// the deadline reason and retires owned wakes/deliveries, still terminating watched
    /// processes even if the ledger write fails.
    pub fn cancel_deadline_agent_wakes(&self, room: &str, agent: &str) -> Result<(), DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        BEFORE_DEADLINE_TASK_CANCEL.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook();
            }
        });
        self.retire_owned_agent_wakes(room, Some(agent), true)
    }

    fn retire_owned_agent_wakes(
        &self,
        room: &str,
        agent: Option<&str>,
        deadline: bool,
    ) -> Result<(), DaemonError> {
        let store = &self.durable_state_store;
        let mut retire_error = None;
        let retire = Operation::RetireWakes {
            room: room.into(),
            agent: agent.map(str::to_owned),
            now: crate::session::unix_epoch_ms(),
            deadline,
        };
        // Deadline retirement cancels tasks in the same transaction. Serialize just
        // that write with queued activation, before stopping any external drivers.
        let result = match (deadline, agent) {
            (true, Some(agent)) => self.commit_task_cancellation(room, agent, retire),
            _ => store.agent_lifecycle(retire),
        };
        match result {
            // Timers are settled; a driver-held source is stopped physically
            // and settled once its driver has stopped it. Watched processes
            // settle on their supervised exit below.
            Ok(Outcome::Wakes(retired)) => {
                for wake in retired
                    .iter()
                    .filter(|w| w.state == "cancelling" && w.kind != "process")
                {
                    let stopped = self
                        .agent_wakes
                        .drivers
                        .get(&wake.kind)
                        .and_then(|driver| driver.cancel(wake));
                    if matches!(stopped, Ok(Cancel::Done)) {
                        if let Err(error) = store.agent_lifecycle(Operation::CancelWake {
                            id: wake.id.clone(),
                            task: wake.task_id.clone(),
                            prompt: None,
                            pending: false,
                        }) {
                            tracing::warn!(%error, "MP-09 A03: stopped wake not settled during teardown");
                        }
                    } else if let Err(error) = stopped {
                        tracing::warn!(%error, "MP-09 A03: wake source not stopped during teardown");
                    }
                }
            }
            Ok(_) => unreachable!(),
            Err(error) => {
                tracing::warn!(%error, "MP-09 A03: wake retirement failed during teardown");
                self.record_internal_notice_for_agent(
                    room,
                    None,
                    agent,
                    self.attachment_store.list_session_attachment_ids(room),
                    "Wake alert: armed wakes could not be retired from the durable ledger during teardown; watched processes are still stopped",
                );
                retire_error = Some(error);
            }
        }
        // Worker receipt sources share the same guarded supervisor and teardown.
        if let Ok(receipts) = store.leased_process_receipts() {
            for receipt in receipts
                .into_iter()
                .filter(|r| r.backing_room == room && agent.is_none_or(|a| a == r.backing_agent))
            {
                self.agent_wakes.processes.terminate(&receipt.wake.id);
            }
        }
        match store.agent_wakes(Some(room), agent) {
            Ok(wakes) => {
                for wake in wakes.iter().filter(|w| w.kind == "process") {
                    self.agent_wakes.processes.terminate(&wake.id);
                }
            }
            Err(error) => {
                tracing::warn!(%error, "MP-09 A03: watched processes unavailable during teardown")
            }
        }
        // The retired waits leave the published Room only with a snapshot.
        let _ = self.session_snapshot(room);
        retire_error.map_or(Ok(()), Err)
    }
}

impl KernelRuntimeState {
    /// Cancels one wake for `task`; `prompt` names the calling turn, `None`
    /// is the task's own cancellation. A watched process is signalled by its
    /// supervisor and settles on its exit; any other source is stopped by its
    /// driver. Returns whether a process was signalled.
    pub async fn cancel_agent_wake(
        &self,
        wake: &AgentWake,
        task: &str,
        prompt: Option<&str>,
    ) -> Result<bool, DaemonError> {
        if wake.kind != "process" {
            self.cancel_wake_source(wake, task, prompt)?;
            if wake.kind == "timer" && wake.task_id != task {
                if let Ok(Some(owner_task)) =
                    self.owned.durable_state_store.agent_task(&wake.task_id)
                {
                    if owner_task.state == ExecutionState::Done
                        && owner_task.wait.is_none()
                        && !self.owned.has_live_detached_timers(&owner_task)
                    {
                        self.owned.record_wait_cancelled(&owner_task);
                    }
                }
            }
            // Row 868: the task's own cancellation (Stop) ends a command it adopted too; an agent
            // that cancels the wake from a turn only stops the kernel's watch.
            let stopped = prompt.is_none()
                && wake.kind == super::adopted_process_wake::KIND
                && self
                    .adopted_process_wake_driver
                    .as_ref()
                    .is_some_and(|driver| driver.stop_command(wake));
            return Ok(stopped);
        }
        self.owned
            .durable_state_store
            .agent_lifecycle(Operation::CancelWake {
                id: wake.id.clone(),
                task: task.into(),
                prompt: prompt.map(str::to_owned),
                pending: true,
            })?;
        self.cancel_agent_watched_process(&wake.id).await
    }
}
