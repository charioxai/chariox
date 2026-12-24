//! What an ended Room does with its workflow work. Nobody takes its runs up again,
//! so they stop there, and each says why. Events that still waited in its queue were
//! reported as failed; a reopened Room starts only what somebody starts there.
use super::*;

const ROOM_ENDED: &str = "The Room was ended before this run was finished, so the run was stopped.";

impl WorkflowRun {
    /// A paused run stays as the person left it: only resuming it in the
    /// reopened Room moves it again. Returns whether the run was stopped here.
    pub(crate) fn stop_with_ended_room(&mut self) -> bool {
        if self.status().is_terminal() || self.status() == WorkflowRunStatus::Paused {
            return false;
        }
        let mut open_step = None;
        for node_run in self.node_runs_mut() {
            if matches!(
                node_run.status(),
                WorkflowNodeRunStatus::Completed
                    | WorkflowNodeRunStatus::Failed
                    | WorkflowNodeRunStatus::Stopped
            ) {
                continue;
            }
            open_step.get_or_insert_with(|| node_run.id().to_string());
            node_run.set_status(WorkflowNodeRunStatus::Stopped);
            if let Some(envelope) = node_run.turn_envelope_mut() {
                envelope.mark_cancelled();
            }
        }
        let step = self
            .active_node_run_id()
            .map(str::to_string)
            .or(open_step)
            .unwrap_or_else(|| self.id().to_string());
        self.clear_active_node_run();
        self.add_failure_event(
            WorkflowFailureEvent::new(
                WorkflowFailureKind::RunStopped,
                step,
                Vec::new(),
                ROOM_ENDED,
            )
            .with_cause(WorkflowFailureCause::RoomEnded),
        );
        self.set_status(WorkflowRunStatus::Stopped);
        true
    }

    pub(crate) fn was_stopped_with_ended_room(&self) -> bool {
        self.status() == WorkflowRunStatus::Stopped
            && self
                .failure_events()
                .iter()
                .any(|event| event.cause() == Some(WorkflowFailureCause::RoomEnded))
    }
}

impl RuntimeSession {
    /// Stops the open runs and drops the queued events. Prompts a person or a
    /// schedule queued stay. Returns whether anything changed.
    pub(crate) fn settle_workflow_work_of_ended_room(&mut self) -> bool {
        let mut stopped = false;
        for run in &mut self.workflow_runs {
            stopped |= run.stop_with_ended_room();
        }
        if stopped {
            self.reconcile_workflow_runtime_instances();
        }
        let queued = self.workflow_queued_prompts.len();
        self.workflow_queued_prompts
            .retain(|prompt| !prompt.is_notification());
        stopped || self.workflow_queued_prompts.len() != queued
    }
}
