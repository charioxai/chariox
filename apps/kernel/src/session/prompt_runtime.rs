use std::collections::{BTreeMap, VecDeque};

use serde::{Deserialize, Serialize};

#[cfg(test)]
use super::types::PromptSubmissionOutcome;
use super::types::{AgentPromptState, DurablePromptPrivateState, PromptQueueItem, SchedulerState};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::session) struct PromptRuntimeState {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    prompt_states: BTreeMap<String, AgentPromptState>,
    active_prompt: Option<PromptQueueItem>,
    queued_prompts: VecDeque<PromptQueueItem>,
    scheduler_state: SchedulerState,
}

impl Default for PromptRuntimeState {
    fn default() -> Self {
        Self {
            prompt_states: BTreeMap::new(),
            active_prompt: None,
            queued_prompts: VecDeque::new(),
            scheduler_state: SchedulerState::Idle,
        }
    }
}

impl PromptRuntimeState {
    pub(in crate::session) fn durable_private_states(
        &self,
        session_id: &str,
    ) -> Vec<DurablePromptPrivateState> {
        self.prompt_states
            .values()
            .flat_map(|state| {
                state
                    .active_prompt
                    .iter()
                    .chain(state.queued_prompts.iter())
            })
            .filter_map(|prompt| DurablePromptPrivateState::from_prompt(session_id, prompt))
            .collect()
    }

    pub(in crate::session) fn restore_durable_private_states(
        &mut self,
        states: &[DurablePromptPrivateState],
    ) {
        let states = states
            .iter()
            .map(|state| (state.prompt_id.as_str(), state))
            .collect::<BTreeMap<_, _>>();
        for prompt_state in self.prompt_states.values_mut() {
            for prompt in prompt_state
                .active_prompt
                .iter_mut()
                .chain(prompt_state.queued_prompts.iter_mut())
            {
                let Some(private) = states.get(prompt.id()) else {
                    continue;
                };
                prompt.restore_durable_private_state(private);
            }
        }
        self.refresh_prompt_projection(None);
    }

    pub(in crate::session) fn prompt_states(&self) -> &BTreeMap<String, AgentPromptState> {
        &self.prompt_states
    }

    pub(in crate::session) fn active_prompt(&self) -> Option<&PromptQueueItem> {
        self.active_prompt.as_ref()
    }

    pub(in crate::session) fn queued_prompts(&self) -> &VecDeque<PromptQueueItem> {
        &self.queued_prompts
    }

    pub(in crate::session) fn active_prompt_for_agent(
        &self,
        agent_id: &str,
    ) -> Option<&PromptQueueItem> {
        self.prompt_states
            .get(agent_id)
            .and_then(AgentPromptState::active_prompt)
    }

    pub(in crate::session) fn queued_prompts_for_agent(
        &self,
        agent_id: &str,
    ) -> Option<&VecDeque<PromptQueueItem>> {
        self.prompt_states
            .get(agent_id)
            .map(AgentPromptState::queued_prompts)
    }

    pub(in crate::session) fn mirror_agent_prompt_state(
        &mut self,
        agent_id: &str,
        active_prompt: Option<PromptQueueItem>,
        queued_prompts: VecDeque<PromptQueueItem>,
        focused_agent_id: Option<&str>,
    ) {
        if active_prompt.is_none() && queued_prompts.is_empty() {
            self.prompt_states.remove(agent_id);
        } else {
            self.prompt_states.insert(
                agent_id.to_string(),
                AgentPromptState::from_parts(active_prompt, queued_prompts),
            );
        }
        self.refresh_after_mutation(focused_agent_id);
    }

    pub(in crate::session) fn has_any_active_prompt(&self) -> bool {
        self.prompt_states
            .values()
            .any(|state| state.active_prompt().is_some())
    }

    pub(in crate::session) fn agents_with_prompt_work(&self) -> impl Iterator<Item = &str> {
        self.prompt_states
            .iter()
            .filter(|(_, state)| {
                state.active_prompt().is_some() || !state.queued_prompts().is_empty()
            })
            .map(|(agent_id, _)| agent_id.as_str())
    }

    pub(in crate::session) fn has_any_prompt_work(&self) -> bool {
        self.prompt_states
            .values()
            .any(|state| state.active_prompt().is_some() || !state.queued_prompts().is_empty())
    }

    pub(in crate::session) fn scheduler_state(&self) -> SchedulerState {
        self.scheduler_state
    }

    #[cfg(test)]
    pub(in crate::session) fn submit_prompt(
        &mut self,
        prompt: PromptQueueItem,
        focused_agent_id: Option<&str>,
    ) -> PromptSubmissionOutcome {
        let agent_id = prompt.target_agent_id().to_string();
        let prompt_state = self.prompt_states.entry(agent_id).or_default();
        let outcome = if prompt_state.active_prompt.is_none() {
            let mut running = prompt;
            running.set_status(super::types::PromptStatus::Running);
            prompt_state.active_prompt = Some(running.clone());
            PromptSubmissionOutcome::Started { prompt: running }
        } else {
            let mut queued = prompt;
            queued.set_status(super::types::PromptStatus::Queued);
            prompt_state.queued_prompts.push_back(queued.clone());
            PromptSubmissionOutcome::Queued { prompt: queued }
        };
        self.refresh_after_mutation(focused_agent_id);
        outcome
    }

    #[cfg(test)]
    pub(in crate::session) fn complete_active_prompt_only(
        &mut self,
        agent_id: &str,
        focused_agent_id: Option<&str>,
    ) -> Option<PromptQueueItem> {
        let prompt_state = self.prompt_states.get_mut(agent_id)?;
        let mut completed = prompt_state.active_prompt.take()?;
        completed.set_status(super::types::PromptStatus::Completed);
        self.drop_empty_prompt_state(agent_id);
        self.refresh_after_mutation(focused_agent_id);
        Some(completed)
    }

    #[cfg(test)]
    pub(in crate::session) fn cancel_active_prompt_only(
        &mut self,
        agent_id: &str,
        focused_agent_id: Option<&str>,
    ) -> Option<PromptQueueItem> {
        let prompt_state = self.prompt_states.get_mut(agent_id)?;
        let mut cancelled = prompt_state.active_prompt.take()?;
        cancelled.set_status(super::types::PromptStatus::Cancelled);
        self.drop_empty_prompt_state(agent_id);
        self.refresh_after_mutation(focused_agent_id);
        Some(cancelled)
    }

    pub(in crate::session) fn remove_queued_prompts_by_workflow_run(
        &mut self,
        workflow_run_id: &str,
        focused_agent_id: Option<&str>,
    ) -> usize {
        let mut removed = 0;
        let agent_ids: Vec<String> = self.prompt_states.keys().cloned().collect();
        for agent_id in agent_ids {
            if let Some(prompt_state) = self.prompt_states.get_mut(&agent_id) {
                let original_len = prompt_state.queued_prompts.len();
                prompt_state
                    .queued_prompts
                    .retain(|prompt| prompt.workflow_run_id() != Some(workflow_run_id));
                removed += original_len - prompt_state.queued_prompts.len();
            }
            self.drop_empty_prompt_state(&agent_id);
        }
        self.refresh_after_mutation(focused_agent_id);
        removed
    }

    pub(in crate::session) fn remove_non_runnable_queued_workflow_prompts(
        &mut self,
        runnable_workflow_run_ids: &std::collections::BTreeSet<String>,
        focused_agent_id: Option<&str>,
    ) -> usize {
        let mut removed = 0;
        let agent_ids: Vec<String> = self.prompt_states.keys().cloned().collect();
        for agent_id in agent_ids {
            if let Some(prompt_state) = self.prompt_states.get_mut(&agent_id) {
                let original_len = prompt_state.queued_prompts.len();
                prompt_state.queued_prompts.retain(|prompt| {
                    prompt
                        .workflow_run_id()
                        .is_none_or(|run_id| runnable_workflow_run_ids.contains(run_id))
                });
                removed += original_len - prompt_state.queued_prompts.len();
            }
            self.drop_empty_prompt_state(&agent_id);
        }
        self.refresh_after_mutation(focused_agent_id);
        removed
    }

    pub(in crate::session) fn remove_active_prompts_by_workflow_runs(
        &mut self,
        workflow_run_ids: &std::collections::BTreeSet<String>,
        focused_agent_id: Option<&str>,
    ) -> usize {
        let mut removed = 0;
        let agent_ids = self.prompt_states.keys().cloned().collect::<Vec<_>>();
        for agent_id in agent_ids {
            let remove = self
                .prompt_states
                .get(&agent_id)
                .and_then(AgentPromptState::active_prompt)
                .and_then(PromptQueueItem::workflow_run_id)
                .is_some_and(|workflow_run_id| workflow_run_ids.contains(workflow_run_id));
            if remove {
                if let Some(prompt_state) = self.prompt_states.get_mut(&agent_id) {
                    prompt_state.active_prompt.take();
                    removed += 1;
                }
            }
            self.drop_empty_prompt_state(&agent_id);
        }
        self.refresh_after_mutation(focused_agent_id);
        removed
    }

    #[cfg(test)]
    pub(in crate::session) fn peek_next_queued_prompt(
        &self,
        agent_id: &str,
    ) -> Option<PromptQueueItem> {
        self.prompt_states
            .get(agent_id)
            .and_then(|state| state.queued_prompts.front().cloned())
    }

    #[cfg(test)]
    pub(in crate::session) fn pop_next_queued_prompt(
        &mut self,
        agent_id: &str,
        focused_agent_id: Option<&str>,
    ) -> Option<PromptQueueItem> {
        let next = self
            .prompt_states
            .get_mut(agent_id)?
            .queued_prompts
            .pop_front();
        self.drop_empty_prompt_state(agent_id);
        self.refresh_after_mutation(focused_agent_id);
        next
    }

    #[cfg(test)]
    pub(in crate::session) fn activate_prompt(
        &mut self,
        mut prompt: PromptQueueItem,
        focused_agent_id: Option<&str>,
    ) -> PromptQueueItem {
        let agent_id = prompt.target_agent_id().to_string();
        prompt.set_status(super::types::PromptStatus::Running);
        let prompt_state = self.prompt_states.entry(agent_id).or_default();
        prompt_state.active_prompt = Some(prompt.clone());
        self.refresh_after_mutation(focused_agent_id);
        prompt
    }

    pub(in crate::session) fn clear(&mut self) {
        self.prompt_states.clear();
        self.active_prompt = None;
        self.queued_prompts.clear();
        self.scheduler_state = SchedulerState::Idle;
    }

    /// Client projections omit agent-only kernel instructions. A running
    /// internal turn keeps its identity and status so clients can stop it.
    pub(in crate::session) fn hide_internal_prompts(&mut self, focused_agent_id: Option<&str>) {
        let internal = |prompt: &PromptQueueItem| {
            crate::session::is_internal_prompt_turn(Some(prompt.prompt_origin()), Some(prompt.id()))
                || crate::session::is_internal_prompt_echo_id(prompt.id())
        };
        for state in self.prompt_states.values_mut() {
            if let Some(active) = state.active_prompt.as_mut().filter(|p| internal(p)) {
                active.clear_instruction();
            }
            state.queued_prompts.retain(|prompt| !internal(prompt));
        }
        self.prompt_states
            .retain(|_, state| state.active_prompt.is_some() || !state.queued_prompts.is_empty());
        // Scheduling stays as the kernel computed it; only the projection changes.
        self.refresh_prompt_projection(focused_agent_id);
    }

    pub(in crate::session) fn retain_agent_ids(
        &mut self,
        agent_ids: &std::collections::BTreeSet<String>,
        focused_agent_id: Option<&str>,
    ) {
        self.prompt_states
            .retain(|agent_id, _| agent_ids.contains(agent_id));
        self.refresh_after_mutation(focused_agent_id);
    }

    pub(in crate::session) fn interrupt_active_prompts(
        &mut self,
        focused_agent_id: Option<&str>,
    ) -> Vec<PromptQueueItem> {
        let agent_ids = self.prompt_states.keys().cloned().collect::<Vec<_>>();
        let mut interrupted = Vec::new();
        for agent_id in agent_ids {
            if let Some(prompt_state) = self.prompt_states.get_mut(&agent_id) {
                if let Some(mut active_prompt) = prompt_state.active_prompt.take() {
                    active_prompt.set_status(super::types::PromptStatus::Cancelled);
                    interrupted.push(active_prompt);
                }
            }
            self.drop_empty_prompt_state(&agent_id);
        }
        self.refresh_after_mutation(focused_agent_id);
        interrupted
    }

    pub(in crate::session) fn refresh_after_focus_change(
        &mut self,
        focused_agent_id: Option<&str>,
    ) {
        self.refresh_prompt_projection(focused_agent_id);
    }

    fn refresh_after_mutation(&mut self, focused_agent_id: Option<&str>) {
        self.refresh_prompt_projection(focused_agent_id);
        self.refresh_scheduler_state();
    }

    fn refresh_scheduler_state(&mut self) {
        self.scheduler_state = if self
            .prompt_states
            .values()
            .any(|state| state.active_prompt.is_some())
        {
            if self
                .prompt_states
                .values()
                .all(|state| state.queued_prompts.is_empty())
            {
                SchedulerState::Running
            } else {
                SchedulerState::Waiting
            }
        } else if self
            .prompt_states
            .values()
            .all(|state| state.queued_prompts.is_empty())
        {
            SchedulerState::Idle
        } else {
            SchedulerState::Runnable
        };
    }

    fn refresh_prompt_projection(&mut self, focused_agent_id: Option<&str>) {
        let projected_agent_id = if let Some(focused_agent_id) = focused_agent_id {
            self.prompt_states
                .contains_key(focused_agent_id)
                .then(|| focused_agent_id.to_string())
        } else {
            let mut prompt_state_agent_ids = self.prompt_states.keys();
            match (prompt_state_agent_ids.next(), prompt_state_agent_ids.next()) {
                (Some(agent_id), None) => Some(agent_id.clone()),
                _ => None,
            }
        };
        if let Some(agent_id) = projected_agent_id {
            if let Some(state) = self.prompt_states.get(&agent_id) {
                self.active_prompt = state.active_prompt.clone();
                self.queued_prompts = state.queued_prompts.clone();
                return;
            }
        }
        self.active_prompt = None;
        self.queued_prompts.clear();
    }

    fn drop_empty_prompt_state(&mut self, agent_id: &str) {
        let should_remove = self
            .prompt_states
            .get(agent_id)
            .map(|state| state.active_prompt.is_none() && state.queued_prompts.is_empty())
            .unwrap_or(false);
        if should_remove {
            self.prompt_states.remove(agent_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::PromptStatus;

    fn prompt(id: &str, agent_id: &str, status: PromptStatus) -> PromptQueueItem {
        PromptQueueItem::new(id, "attachment-1", agent_id, "prompt", status)
    }

    // MP-08 / MP-10 / MP-11: client projections never carry the kernel's own
    // completion assessment prompt (internal protocol text); a running check
    // stays stoppable by its id and status.
    #[test]
    fn client_projection_hides_only_the_completion_assessment_prompt() {
        let mut runtime = PromptRuntimeState::default();
        let check = prompt("goal-check-1", "agent-1", PromptStatus::Running)
            .with_prompt_origin(crate::session::PromptOrigin::CompletionCheck);
        runtime.mirror_agent_prompt_state(
            "agent-1",
            Some(check),
            VecDeque::from([prompt("prompt-queued", "agent-1", PromptStatus::Queued)]),
            Some("agent-1"),
        );
        runtime.mirror_agent_prompt_state(
            "agent-2",
            Some(
                prompt("goal-check-2", "agent-2", PromptStatus::Running)
                    .with_prompt_origin(crate::session::PromptOrigin::CompletionCheck),
            ),
            VecDeque::new(),
            Some("agent-1"),
        );
        runtime.hide_internal_prompts(Some("agent-1"));

        let active = runtime.active_prompt_for_agent("agent-1").unwrap();
        assert_eq!(active.id(), "goal-check-1");
        assert_eq!(active.prompt(), "");
        assert_eq!(runtime.active_prompt().unwrap().id(), "goal-check-1");
        assert_eq!(runtime.queued_prompts().len(), 1);
        assert_eq!(runtime.queued_prompts()[0].id(), "prompt-queued");
        assert_eq!(
            runtime.active_prompt_for_agent("agent-2").unwrap().prompt(),
            ""
        );
        // Scheduling is unchanged: the kernel still knows the agent is busy.
        assert_eq!(runtime.scheduler_state(), SchedulerState::Waiting);
    }

    #[test]
    fn client_projection_hides_the_correction_instruction() {
        for prompt_id in ["task-correction-prompt-1", "agent-event-agent-1-42"] {
            let mut runtime = PromptRuntimeState::default();
            runtime.mirror_agent_prompt_state(
                "agent-1",
                Some(prompt(prompt_id, "agent-1", PromptStatus::Running)),
                VecDeque::new(),
                Some("agent-1"),
            );
            runtime.hide_internal_prompts(Some("agent-1"));
            // A running internal turn stays stoppable; only its instruction is hidden.
            let active = runtime.active_prompt_for_agent("agent-1").unwrap();
            assert_eq!(active.id(), prompt_id);
            assert_eq!(active.prompt(), "");
        }
    }

    #[test]
    fn focused_idle_agent_keeps_background_prompt_out_of_legacy_projection() {
        let mut runtime = PromptRuntimeState::default();
        runtime.mirror_agent_prompt_state(
            "agent-background",
            Some(prompt(
                "prompt-background",
                "agent-background",
                PromptStatus::Running,
            )),
            VecDeque::new(),
            Some("agent-focused"),
        );

        assert!(runtime.active_prompt().is_none());
        assert!(runtime.queued_prompts().is_empty());
        assert!(runtime.has_any_active_prompt());
        assert_eq!(
            runtime
                .active_prompt_for_agent("agent-background")
                .map(PromptQueueItem::id),
            Some("prompt-background")
        );
    }

    #[test]
    fn focused_queued_agent_projects_only_the_focused_queue() {
        let mut runtime = PromptRuntimeState::default();
        runtime.mirror_agent_prompt_state(
            "agent-background",
            Some(prompt(
                "prompt-background",
                "agent-background",
                PromptStatus::Running,
            )),
            VecDeque::new(),
            Some("agent-focused"),
        );
        runtime.mirror_agent_prompt_state(
            "agent-focused",
            None,
            VecDeque::from([prompt(
                "prompt-focused-queued",
                "agent-focused",
                PromptStatus::Queued,
            )]),
            Some("agent-focused"),
        );

        assert!(runtime.active_prompt().is_none());
        assert_eq!(runtime.queued_prompts().len(), 1);
        assert_eq!(runtime.queued_prompts()[0].id(), "prompt-focused-queued");
        assert!(runtime.has_any_active_prompt());
    }

    #[test]
    fn unfocused_multiple_agent_prompt_work_clears_ambiguous_legacy_projection() {
        let mut runtime = PromptRuntimeState::default();
        runtime.mirror_agent_prompt_state(
            "agent-a",
            Some(prompt("prompt-a", "agent-a", PromptStatus::Running)),
            VecDeque::new(),
            None,
        );
        runtime.mirror_agent_prompt_state(
            "agent-b",
            Some(prompt("prompt-b", "agent-b", PromptStatus::Running)),
            VecDeque::new(),
            None,
        );

        assert!(runtime.active_prompt().is_none());
        assert!(runtime.queued_prompts().is_empty());
        assert!(runtime.has_any_active_prompt());
    }

    #[test]
    fn shared_agent_queue_keeps_cross_workflow_fifo_order() {
        let mut runtime = PromptRuntimeState::default();
        runtime.submit_prompt(
            prompt("prompt-alpha", "agent-shared", PromptStatus::Queued)
                .with_workflow_context("run-alpha", "node-run-alpha"),
            None,
        );
        runtime.submit_prompt(
            prompt("prompt-beta", "agent-shared", PromptStatus::Queued)
                .with_workflow_context("run-beta", "node-run-beta"),
            None,
        );
        runtime.submit_prompt(
            prompt("prompt-gamma", "agent-shared", PromptStatus::Queued)
                .with_workflow_context("run-gamma", "node-run-gamma"),
            None,
        );

        assert_eq!(
            runtime
                .active_prompt_for_agent("agent-shared")
                .and_then(PromptQueueItem::workflow_run_id),
            Some("run-alpha"),
            "the first workflow owns the shared agent"
        );
        let queue = runtime
            .queued_prompts_for_agent("agent-shared")
            .expect("later workflows should queue on the shared agent");
        assert_eq!(
            queue
                .iter()
                .map(|item| item.workflow_run_id())
                .collect::<Vec<_>>(),
            vec![Some("run-beta"), Some("run-gamma")],
            "queued workflows must keep submission order behind the busy agent"
        );

        let promoted = runtime.pop_next_queued_prompt("agent-shared", None);
        assert_eq!(
            promoted.as_ref().and_then(|item| item.workflow_run_id()),
            Some("run-beta")
        );
        let promoted = runtime.pop_next_queued_prompt("agent-shared", None);
        assert_eq!(
            promoted.as_ref().and_then(|item| item.workflow_run_id()),
            Some("run-gamma")
        );
        assert!(
            runtime
                .queued_prompts_for_agent("agent-shared")
                .is_none_or(std::collections::VecDeque::is_empty),
            "draining every queued workflow should leave no pending work"
        );
    }

    #[test]
    fn removing_a_workflow_run_keeps_other_workflows_queued_work() {
        let mut runtime = PromptRuntimeState::default();
        runtime.submit_prompt(
            prompt("prompt-plain", "agent-shared", PromptStatus::Queued),
            None,
        );
        runtime.submit_prompt(
            prompt("prompt-alpha", "agent-shared", PromptStatus::Queued)
                .with_workflow_context("run-alpha", "node-run-alpha"),
            None,
        );
        runtime.submit_prompt(
            prompt("prompt-beta", "agent-shared", PromptStatus::Queued)
                .with_workflow_context("run-beta", "node-run-beta"),
            None,
        );

        let removed = runtime.remove_queued_prompts_by_workflow_run("run-alpha", None);

        assert_eq!(removed, 1);
        assert_eq!(
            runtime
                .active_prompt_for_agent("agent-shared")
                .map(PromptQueueItem::id),
            Some("prompt-plain"),
            "removing one workflow's queued work must not touch other turns"
        );
        let queue = runtime
            .queued_prompts_for_agent("agent-shared")
            .expect("other workflow work must survive");
        assert_eq!(
            queue
                .iter()
                .map(|item| item.workflow_run_id())
                .collect::<Vec<_>>(),
            vec![Some("run-beta")]
        );
    }

    #[test]
    fn unfocused_single_agent_prompt_work_still_projects_for_legacy_clients() {
        let mut runtime = PromptRuntimeState::default();
        runtime.mirror_agent_prompt_state(
            "agent-a",
            Some(prompt("prompt-a", "agent-a", PromptStatus::Running)),
            VecDeque::new(),
            None,
        );

        assert_eq!(
            runtime.active_prompt().map(PromptQueueItem::id),
            Some("prompt-a")
        );
        assert!(runtime.has_any_active_prompt());
    }
}
