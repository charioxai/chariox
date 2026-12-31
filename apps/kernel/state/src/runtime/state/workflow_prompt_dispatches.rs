/// Failed structured prompt submit for an agent that may be on an active phone call (row 1273).
pub struct CallAgentTurnFailure {
    pub session_id: String,
    pub agent_id: String,
    pub failure: crate::provider::TurnOutcome,
    pub provider_run: crate::provider::RuntimeProviderRun,
}

#[derive(Default)]
pub struct WorkflowPromptDispatches {
    // MP-08/MP-10/MP-11: synchronous publication settlement defers Project
    // activation to the same Vault-aware runtime boundary as ordinary turns.
    pub project_queue_promotions: Vec<(String, String)>,
    pub interrupted_inbox_deliveries: Vec<(String, String, String, String)>,
    pub provider_auth_failures: Vec<crate::provider::FinishedProviderPromptSubmitJob>,
    pub call_agent_turn_failures: Vec<CallAgentTurnFailure>,
    pub completed_prompt_aborts: Vec<crate::app::KernelPromptAbortDispatch>,
    pub local: Vec<crate::app::KernelPromptDispatch>,
    /// Started prompts that already failed on their run; each settles failed with its error.
    pub failed_local: Vec<(crate::app::KernelPromptDispatch, crate::error::DaemonError)>,
    pub remote: Vec<crate::app::KernelRemotePromptDispatch>,
    pub starting_provider_runs: Vec<String>,
    pub retired_provider_runs: Vec<String>,
    pub provider_run_retirements: std::collections::BTreeMap<String, Vec<String>>,
    pub starting_metaagent_tasks: Vec<crate::session::QueuedMetaagentTask>,
    /// Tasks an acknowledged Stop cancelled; their owned work is cancelled next.
    pub stopped_task_settlements: Vec<(
        (
            crate::durable_state::agent_lifecycle::AgentTaskExecution,
            bool,
        ),
        crate::session::PromptQueueItem,
    )>,
    /// A prompt may be admitted to a busy provider queue without producing a dispatch yet.
    /// Keep this admission signal separate from the concrete work vectors.
    pub admitted_workflow_prompt: bool,
    /// The admitted prompt landed in the provider queue instead of starting immediately.
    /// Queued prompts must not retain their node workspace claim: the claim would block
    /// earlier queued work on the same agent worktree from ever being promoted.
    pub queued_workflow_prompt: bool,
}

impl WorkflowPromptDispatches {
    #[cfg(any(test, feature = "test-support"))]
    pub fn is_empty(&self) -> bool {
        self.project_queue_promotions.is_empty()
            && self.interrupted_inbox_deliveries.is_empty()
            && self.provider_auth_failures.is_empty()
            && self.call_agent_turn_failures.is_empty()
            && self.completed_prompt_aborts.is_empty()
            && self.local.is_empty()
            && self.failed_local.is_empty()
            && self.remote.is_empty()
            && self.starting_provider_runs.is_empty()
            && self.retired_provider_runs.is_empty()
            && self.provider_run_retirements.is_empty()
            && self.starting_metaagent_tasks.is_empty()
            && self.stopped_task_settlements.is_empty()
    }

    pub fn extend(&mut self, other: Self) {
        self.completed_prompt_aborts
            .extend(other.completed_prompt_aborts);
        self.project_queue_promotions
            .extend(other.project_queue_promotions);
        self.interrupted_inbox_deliveries
            .extend(other.interrupted_inbox_deliveries);
        self.provider_auth_failures
            .extend(other.provider_auth_failures);
        self.call_agent_turn_failures
            .extend(other.call_agent_turn_failures);
        self.local.extend(other.local);
        self.failed_local.extend(other.failed_local);
        self.remote.extend(other.remote);
        self.starting_provider_runs
            .extend(other.starting_provider_runs);
        self.retired_provider_runs
            .extend(other.retired_provider_runs);
        for (replacement_provider_run_id, retired_provider_run_ids) in
            other.provider_run_retirements
        {
            self.provider_run_retirements
                .entry(replacement_provider_run_id)
                .or_default()
                .extend(retired_provider_run_ids);
        }
        self.starting_metaagent_tasks
            .extend(other.starting_metaagent_tasks);
        self.stopped_task_settlements
            .extend(other.stopped_task_settlements);
        self.admitted_workflow_prompt |= other.admitted_workflow_prompt;
        self.queued_workflow_prompt |= other.queued_workflow_prompt;
    }

    pub fn mark_workflow_prompt_admitted(&mut self) {
        self.admitted_workflow_prompt = true;
    }

    pub fn mark_workflow_prompt_queued(&mut self) {
        self.queued_workflow_prompt = true;
    }

    pub fn retire_provider_before_launch(
        &mut self,
        replacement_provider_run_id: impl Into<String>,
        retired_provider_run_id: impl Into<String>,
    ) {
        self.provider_run_retirements
            .entry(replacement_provider_run_id.into())
            .or_default()
            .push(retired_provider_run_id.into());
    }
}

#[cfg(test)]
mod tests {
    use super::WorkflowPromptDispatches;

    #[test]
    fn queued_admission_is_distinct_from_concrete_dispatches() {
        let mut admitted = WorkflowPromptDispatches::default();
        admitted.mark_workflow_prompt_admitted();

        assert!(admitted.is_empty());

        let mut combined = WorkflowPromptDispatches::default();
        combined.extend(admitted);

        assert!(combined.is_empty());
        assert!(combined.admitted_workflow_prompt);
    }

    #[test]
    fn provider_retirement_is_dispatch_work() {
        let mut retiring = WorkflowPromptDispatches::default();
        retiring.retire_provider_before_launch("provider-run-new", "provider-run-old");

        assert!(!retiring.is_empty());
    }

    #[test]
    fn provider_retirements_remain_paired_with_their_replacements() {
        let mut first = WorkflowPromptDispatches::default();
        first.retire_provider_before_launch("provider-run-new-a", "provider-run-old-a");
        let mut second = WorkflowPromptDispatches::default();
        second.retire_provider_before_launch("provider-run-new-b", "provider-run-old-b");

        first.extend(second);

        assert_eq!(
            first.provider_run_retirements,
            std::collections::BTreeMap::from([
                (
                    "provider-run-new-a".to_string(),
                    vec!["provider-run-old-a".to_string()],
                ),
                (
                    "provider-run-new-b".to_string(),
                    vec!["provider-run-old-b".to_string()],
                ),
            ])
        );
    }
}
