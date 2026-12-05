use super::*;
use crate::agent::AgentInstance;
use crate::session::{PromptQueueItem, PromptStatus, PromptSubmissionOutcome};

impl KernelRuntimeState {
    pub(crate) async fn start_spawn_prompt(
        &self,
        agent: &AgentInstance,
        author_name: &str,
        task: String,
    ) -> Result<(), DaemonError> {
        let room = agent.session_id();
        // One agent can have only one first prompt, even when its spawn is retried.
        let prompt_id = format!("spawn-prompt-{}", agent.id());
        if let Some(existing) =
            self.owned
                .durable_state_store
                .agent_turn_task(room, agent.id(), &prompt_id)?
        {
            // The prompt owner's normal replay covers live and queued prompts. The task
            // ledger also survives settlement, when the prompt itself leaves the queue.
            if matches!(
                existing.state,
                crate::durable_state::agent_lifecycle::ExecutionState::Done
                    | crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
            ) {
                return Ok(());
            }
        }
        if self
            .owned
            .operational_history_store
            .load_prompt_settlement_event(room, agent.id(), &prompt_id)?
            .is_some()
        {
            return Ok(());
        }
        let attachment = self.ensure_agent_message_attachment(room, agent)?;
        let prompt = PromptQueueItem::new(
            prompt_id.clone(),
            attachment,
            agent.id(),
            task,
            PromptStatus::Queued,
        )
        .with_prompt_author(author_name);
        let mut prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: room.to_string(),
            prompt,
            force_queue: false,
            refresh_projection: true,
        };
        prepared.prepare_task_prompt_identity(|| self.owned.session_store.reserve_prompt_id())?;
        let submission = match self.submit_prepared_prompt(prepared).await {
            Ok(submission) => submission,
            Err(error) => {
                self.record_prompt_admission_failure(room, agent, &prompt_id, &error);
                return Err(DaemonError::LocalTransport {
                    operation: "agent.spawn",
                    message: format!(
                        "agent {} was created, but its first prompt could not be admitted: {error}",
                        agent.agent_ref()
                    ),
                });
            }
        };
        if let Some(dispatch) = submission.dispatch {
            if let PromptSubmissionOutcome::Started { prompt } = submission.outcome {
                self.start_active_turn_with_trace_id(
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    prompt.id(),
                    &dispatch.provider_run_id,
                    "agent-spawn",
                );
            }
            self.spawn_prompt_dispatch(dispatch, self.provider_runtime_lanes.clone());
        }
        if let Some(dispatch) = submission.remote_dispatch {
            self.spawn_remote_prompt_dispatch(dispatch);
        }
        Ok(())
    }

    /// Records a prompt admission refusal on an idle sub-agent so `ListDescendants`
    /// and live tree subscribers see `state: error` with its classified `TurnOutcome`
    /// and bounded redacted reason instead of leaving the node silently `idle`.
    pub(crate) fn record_sub_agent_prompt_admission_failure(
        &self,
        room: &str,
        agent_id: &str,
        prompt_id: &str,
        error: &DaemonError,
    ) {
        let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
            return;
        };
        if !agent.is_sub_agent() || agent.session_id() != room {
            return;
        }
        self.record_prompt_admission_failure(room, &agent, prompt_id, error);
    }

    pub(crate) fn record_prompt_admission_failure(
        &self,
        room: &str,
        agent: &AgentInstance,
        prompt_id: &str,
        error: &DaemonError,
    ) {
        if !should_record_prompt_admission_failure(error) || agent.archived() {
            return;
        }
        if self
            .owned
            .session_store
            .get_session(room)
            .ok()
            .is_some_and(|session| {
                self.owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent.id())
                    .is_some()
            })
        {
            return;
        }
        let outcome = crate::provider::TurnOutcome::from_admission_error(agent.provider(), error);
        let archive_enabled = self
            .owned
            .config_projection
            .snapshot()
            .user_config
            .history
            .archive
            .mode
            == crate::config::HistoryArchiveMode::External;
        // Keep the admission-refusal settlement distinct from `prompt_id` so an
        // idempotent spawn retry does not mistake a refused admission for a completed turn.
        let refusal_prompt_id = format!("admission-refused:{prompt_id}");
        self.owned
            .operational_history_store
            .record_prompt_settlement(
                archive_enabled,
                room,
                agent.id(),
                &refusal_prompt_id,
                None,
                crate::session::unix_epoch_ms(),
                crate::git_observer::CompletedTurnSettlementStatus::Failed.as_str(),
                Some(&outcome),
            );
        if let Err(state_error) = self
            .owned
            .agent_store
            .set_agent_state(agent.id(), crate::agent::AgentState::Error)
        {
            tracing::warn!(
                %state_error,
                session_id = %room,
                agent_id = %agent.id(),
                "failed to mark agent in error state after prompt admission refusal"
            );
            return;
        }
        let _ = self.owned.session_snapshot(room);
        self.publish_changed_agent_trees();
    }
}

fn should_record_prompt_admission_failure(error: &DaemonError) -> bool {
    if crate::error::is_agent_deadline_refusal(error)
        || super::runtime_vault_unlock_state::is_vault_unlock_card_open(error)
    {
        return false;
    }
    !matches!(
        error,
        DaemonError::LocalTransport { message, .. }
            if message == crate::runtime::prompt_state::TARGET_BUSY_MESSAGE
    ) && !matches!(
        error,
        DaemonError::AgentNotFound { .. }
            | DaemonError::AgentNotInSession { .. }
            | DaemonError::SessionNotFound { .. }
            | DaemonError::SessionAccessDenied { .. }
            | DaemonError::OwnershipAccessDenied { .. }
            | DaemonError::AttachmentNotFound { .. }
            | DaemonError::AttachmentNotInSession { .. }
            | DaemonError::AttachmentCapabilityDenied { .. }
            | DaemonError::MissingSessionCallerIdentity { .. }
            | DaemonError::UserDomainRefused { .. }
            | DaemonError::ConfigChangeRejectedWhilePromptRunning { .. }
            | DaemonError::SessionOperationNotAllowed { .. }
            | DaemonError::InvalidSessionTransition { .. }
            | DaemonError::WorkspaceClaimConflict { .. }
            | DaemonError::LeasedBackingSessionRefused { .. }
    )
}
