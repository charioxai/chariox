//! What an ended Room does with its workflow runs. Nobody takes them up again, so
//! they stop there, and each says why.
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
        self.add_failure_event(WorkflowFailureEvent::new(
            WorkflowFailureKind::RunStopped,
            step,
            Vec::new(),
            ROOM_ENDED,
        ));
        self.set_status(WorkflowRunStatus::Stopped);
        true
    }
}

impl RuntimeSession {
    pub(crate) fn stop_workflow_runs_with_ended_room(&mut self) -> bool {
        let mut stopped = false;
        for run in &mut self.workflow_runs {
            stopped |= run.stop_with_ended_room();
        }
        if stopped {
            self.reconcile_workflow_runtime_instances();
        }
        stopped
    }
}
