//! What follows the durable ending of a leased turn at its home. The commit that removes the
//! exact prompt also records its settlement; every effect below checks whether it already
//! happened, so finishing the record runs them once whether it follows the commit, a retry of
//! the turn's receipt, or a restart of the home.

use super::*;
use crate::durable_state::remote_prompt_settlements::RemotePromptSettlement;

impl KernelRuntimeOwnedState {
    /// The turn's terminal history event, its git turn and its completion message, unless the
    /// history already holds its settlement event.
    pub(super) fn record_remote_prompt_ending_history(
        &self,
        settlement: &RemotePromptSettlement,
    ) -> Result<(), DaemonError> {
        let RemotePromptSettlement {
            session_id,
            agent_id,
            prompt,
            provider_run_id,
            settled_at_ms,
            ..
        } = settlement;
        if self
            .operational_history_store
            .load_prompt_settlement_event(session_id, agent_id, prompt.id())?
            .is_some()
        {
            return Ok(());
        }
        let archive_enabled = self
            .config_projection
            .snapshot()
            .user_config
            .history
            .archive
            .mode
            == crate::config::HistoryArchiveMode::External;
        let status = if settlement.failed() {
            crate::git_observer::CompletedTurnSettlementStatus::Failed
        } else {
            crate::git_observer::CompletedTurnSettlementStatus::Completed
        };
        self.operational_history_store.record_prompt_settlement(
            archive_enabled,
            session_id,
            agent_id,
            prompt.id(),
            Some(provider_run_id),
            *settled_at_ms,
            status.as_str(),
            settlement.failure.as_ref(),
        );
        self.completed_git_turn_snapshots
            .record_prompt_settlement_with_termination(
                session_id,
                agent_id,
                provider_run_id,
                prompt,
                *settled_at_ms,
                Some(prompt.created_at_ms()),
                status,
                settlement.termination.clone(),
                settlement.failure.clone(),
            );
        if settlement.failed() {
            let _ = self
                .agent_store
                .mark_unexpected_provider_exit_error(agent_id, true);
        }
        let recipient_attachment_ids = self
            .attachment_store
            .list_session_attachment_ids(session_id);
        self.record_assistant_message_completion(
            session_id,
            provider_run_id,
            recipient_attachment_ids,
            &format!("prompt-complete:{}", prompt.id()),
            *settled_at_ms,
        );
        Ok(())
    }

    /// The turn's workflow node ends with it, unless the node already ended.
    fn settle_remote_prompt_ending_workflow(
        &self,
        settlement: &RemotePromptSettlement,
    ) -> Result<WorkflowPromptDispatches, DaemonError> {
        let prompt = &settlement.prompt;
        let (Some(run_id), Some(node_run_id)) =
            (prompt.workflow_run_id(), prompt.workflow_node_run_id())
        else {
            return Ok(WorkflowPromptDispatches::default());
        };
        let node_ended = self
            .session_store
            .get_session(&settlement.session_id)?
            .workflow_run(run_id)
            .and_then(|run| run.node_runs().iter().find(|node| node.id() == node_run_id))
            .is_some_and(|node| {
                matches!(
                    node.status(),
                    crate::session::WorkflowNodeRunStatus::Completed
                        | crate::session::WorkflowNodeRunStatus::Failed
                        | crate::session::WorkflowNodeRunStatus::Stopped
                )
            });
        if node_ended {
            return Ok(WorkflowPromptDispatches::default());
        }
        let provider_run_id = Some(settlement.provider_run_id.as_str());
        match settlement
            .termination
            .as_ref()
            .map(|termination| termination.reason.as_str())
            .or(settlement.diagnostic.as_deref())
        {
            Some(diagnostic) => self.workflow_fail_provider_prompt(
                &settlement.session_id,
                prompt,
                provider_run_id,
                diagnostic,
            ),
            None => self.workflow_complete_prompt(&settlement.session_id, prompt, provider_run_id),
        }
    }
}

impl KernelRuntimeState {
    /// Finishes the committed ending of `prompt_id`, if the home still holds its record.
    pub(super) async fn resume_remote_prompt_settlement(
        &self,
        session_id: &str,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        let Some(settlement) = self
            .owned
            .durable_state_store
            .pending_remote_prompt_settlement(session_id, prompt_id)?
        else {
            return Ok(());
        };
        self.finish_remote_prompt_settlement(&settlement).await
    }

    /// A home that stopped after committing a leased turn's ending finishes it now. Its queued
    /// successor starts like any idle agent's queue after a restart.
    pub(super) async fn resume_remote_prompt_settlements_after_restart(&self) {
        let pending = match self
            .owned
            .durable_state_store
            .pending_remote_prompt_settlements()
        {
            Ok(pending) => pending,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "durable_state.recovery",
                    "could not read the leased turn endings left to finish; they finish when their receipts are retried or at the next restart",
                    serde_json::json!({"error": error.to_string()}),
                );
                return;
            }
        };
        for settlement in pending {
            if let Err(error) = self.finish_remote_prompt_settlement(&settlement).await {
                crate::logging::warn_with_fields(
                    "durable_state.recovery",
                    "could not finish a leased turn's committed ending; it stays recorded",
                    serde_json::json!({
                        "session_id": settlement.session_id,
                        "agent_id": settlement.agent_id,
                        "prompt_id": settlement.prompt.id(),
                        "error": error.to_string(),
                    }),
                );
            }
        }
    }

    /// History, task and workflow node of the ended turn, then the record goes.
    async fn finish_remote_prompt_settlement(
        &self,
        settlement: &RemotePromptSettlement,
    ) -> Result<(), DaemonError> {
        let owned = &self.owned;
        // Without operational history nothing durable tells whether the commit's own run
        // recorded the ending; that run always does, so only a recorded history is resumed.
        if owned.operational_history_store.capture_enabled() {
            owned.record_remote_prompt_ending_history(settlement)?;
        }
        // A10: home alone commits the leased task outcome; the ledger ends a task once.
        if let Some(leased_agent_id) = settlement.leased_agent_id.as_deref() {
            let task_failure = settlement.failure.clone().or_else(|| {
                settlement.termination.as_ref().map(|termination| {
                    crate::provider::TurnOutcome::new(
                        crate::provider::TurnOutcomeKind::ProviderCrashed,
                        true,
                        &termination.reason,
                    )
                })
            });
            self.settle_leased_agent_task(
                &settlement.session_id,
                &settlement.agent_id,
                &settlement.prompt,
                leased_agent_id,
                &settlement.provider_run_id,
                task_failure.as_ref(),
            )
            .await;
        }
        let dispatches = owned.settle_remote_prompt_ending_workflow(settlement)?;
        self.spawn_workflow_prompt_dispatches(dispatches);
        owned
            .durable_state_store
            .finish_remote_prompt_settlement(settlement)
    }
}
