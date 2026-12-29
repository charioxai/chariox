// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! What an ended Room does with its workflow work. Nobody takes its runs or waiting
//! queue prompts up again, so they stop there, and each says why; a reopened Room starts
//! only what somebody starts there.
use super::*;
use crate::session::WorkflowMessage;

const ROOM_ENDED: &str = "The Room was ended before this run was finished, so the run was stopped.";
const QUEUED_ROOM_ENDED: &str = "Not started: the Room was ended.";

impl WorkflowRun {
    /// A paused run stays as the person left it: only resuming it in the
    /// reopened Room moves it again. Returns whether the run was stopped here.
    pub fn stop_with_ended_room(&mut self) -> bool {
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

    /// Turns a waiting workflow queue prompt into a stopped run record so it stays
    /// readable in run history with why it never started instead of vanishing silently.
    pub fn stopped_queued_with_ended_room(
        prompt: &WorkflowQueuedPrompt,
        workflow: Option<&WorkflowDefinition>,
    ) -> Self {
        let run_id = prompt
            .workflow_run_id()
            .map(str::to_string)
            .unwrap_or_else(|| format!("workflow-run-ended-{}", prompt.id()));
        let entry_node_id = workflow
            .and_then(|definition| definition.endpoint(prompt.endpoint_id()))
            .map(|endpoint| endpoint.entry_node_id().to_string())
            .unwrap_or_default();
        let gated = !prompt.gate_routes().is_empty();
        let messages = if gated {
            prompt
                .prompt()
                .filter(|content| !content.trim().is_empty())
                .map(|content| {
                    vec![WorkflowMessage::new(
                        format!("workflow-msg-ended-{}", prompt.id()),
                        None,
                        entry_node_id.clone(),
                        "invocation",
                        "workflow invoked",
                        content.to_string(),
                    )]
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut run = Self::new(
            run_id.clone(),
            prompt.workflow_id(),
            prompt.endpoint_id(),
            entry_node_id,
            (!gated)
                .then(|| prompt.prompt().map(str::to_string))
                .flatten(),
            prompt.publication_invocation().cloned(),
            Vec::new(),
            messages,
        )
        .with_creator(prompt.created_by_agent_id().map(str::to_string));
        run.set_invocation_context(
            workflow.map(WorkflowDefinition::revision).unwrap_or(0),
            Some(prompt.queue_id().to_string()),
            Some(prompt.id().to_string()),
            prompt.created_at_ms(),
            Some(prompt.created_at_ms()),
        );
        run.set_invocation_source(prompt.source());
        run.set_registry_source(workflow.and_then(|w| w.registry_source().cloned()));
        run.add_failure_event(
            WorkflowFailureEvent::new(
                WorkflowFailureKind::RunStopped,
                run_id,
                Vec::new(),
                QUEUED_ROOM_ENDED,
            )
            .with_cause(WorkflowFailureCause::RoomEnded),
        );
        run.set_status(WorkflowRunStatus::Stopped);
        run
    }

    pub fn was_stopped_with_ended_room(&self) -> bool {
        self.status() == WorkflowRunStatus::Stopped
            && self
                .failure_events()
                .iter()
                .any(|event| event.cause() == Some(WorkflowFailureCause::RoomEnded))
    }
}

impl RuntimeSession {
    /// Finds a workflow run already recorded for this queued prompt, if any.
    pub fn workflow_run_for_queued_prompt(
        &self,
        prompt: &WorkflowQueuedPrompt,
    ) -> Option<&WorkflowRun> {
        self.workflow_runs.iter().find(|run| {
            run.queue_item_id() == Some(prompt.id())
                || prompt
                    .workflow_run_id()
                    .is_some_and(|run_id| run.id() == run_id)
        })
    }

    /// Stops a single waiting non-notification queued prompt and records it in run history.
    /// Returns the newly recorded stopped run, or `None` when nothing new was needed.
    pub fn stop_queued_prompt_with_ended_room(
        &mut self,
        prompt: &WorkflowQueuedPrompt,
    ) -> Option<WorkflowRun> {
        if prompt.is_notification()
            || !matches!(
                prompt.status(),
                WorkflowQueuedPromptStatus::Queued | WorkflowQueuedPromptStatus::Dispatching
            )
            || self.workflow_run_for_queued_prompt(prompt).is_some()
        {
            return None;
        }
        let run = WorkflowRun::stopped_queued_with_ended_room(
            prompt,
            self.workflow(prompt.workflow_id()),
        );
        Some(self.create_workflow_run(run))
    }

    /// Stops the open runs, records waiting non-notification queued prompts as stopped
    /// runs, and clears the workflow queue. Returns whether anything changed and the
    /// runs stopped here.
    pub fn settle_workflow_work_of_ended_room_runs(&mut self) -> (bool, Vec<WorkflowRun>) {
        let mut stopped_open = false;
        let mut settled_runs = Vec::new();
        for run in &mut self.workflow_runs {
            if run.stop_with_ended_room() {
                stopped_open = true;
                settled_runs.push(run.clone());
            }
        }
        if stopped_open {
            self.reconcile_workflow_runtime_instances();
        }
        let had_queued = !self.workflow_queued_prompts.is_empty();
        let queued: Vec<_> = self.workflow_queued_prompts.drain(..).collect();
        for prompt in &queued {
            if let Some(run) = self.stop_queued_prompt_with_ended_room(prompt) {
                settled_runs.push(run);
            }
        }
        (stopped_open || had_queued, settled_runs)
    }

    /// Stops the open runs and settles waiting workflow queue prompts. Returns whether
    /// anything changed.
    pub fn settle_workflow_work_of_ended_room(&mut self) -> bool {
        self.settle_workflow_work_of_ended_room_runs().0
    }
}
