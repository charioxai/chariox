use super::*;
use crate::agent::AgentInstance;
use crate::session::{PromptQueueItem, PromptStatus, PromptSubmissionOutcome};

impl KernelRuntimeState {
    pub async fn start_spawn_prompt(
        &self,
        agent: &AgentInstance,
        author_name: &str,
        task: String,
        notify: Option<crate::durable_state::agent_lifecycle::finish_notice::Notify>,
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
        // What a spoken turn gives a new agent to do was spoken as well.
        if let Some(parent) = agent
            .parent_agent_id()
            .and_then(|id| self.active_spoken_prompt(room, id))
        {
            self.phone_hand_on(&[&parent], &[&prompt_id])?;
            if self.device_services().is_locked() {
                self.owned
                    .device
                    .spoken_turns()
                    .hand_on(&parent, &prompt_id);
            }
        }
        let attachment = self.ensure_agent_message_attachment(room, agent)?;
        let mut prompt = PromptQueueItem::new(
            prompt_id.clone(),
            attachment,
            agent.id(),
            task,
            PromptStatus::Queued,
        )
        .with_prompt_author(author_name)
        .with_task_notify(notify);
        // Without a parent an agent on another machine started it, and who asked that one is not known.
        if agent.parent_agent_id().is_none() {
            let guest = crate::session::PromptWriter::Guest;
            prompt.mark_written_by(guest, crate::session::unix_epoch_ms());
        }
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
    pub fn record_sub_agent_prompt_admission_failure(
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

    pub fn record_prompt_admission_failure(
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
        let mut outcome =
            crate::provider::TurnOutcome::from_admission_error(agent.provider(), error);
        outcome.reason = self
            .owned
            .scrub_room_provider_diagnostic(room, outcome.reason);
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn register_room_secret_for_tests(&self, room: &str, secret: &str) {
        self.owned
            .room_secret_observations
            .register(room, secret)
            .expect("test room secret observation should register");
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
        DaemonError::MachineRequest { code, .. }
            if crate::runtime::room_tool_admission::is_public_code(code)
    ) && !matches!(
        error,
        DaemonError::RelayTransport {
            operation: "revalidate forwarded peer" | "revalidate forwarded resource use",
            code,
            ..
        } if code == "unauthorized"
    ) && !matches!(
        error,
        DaemonError::LocalTransport {
            operation: "kernel access"
                | "agent.lifecycle"
                | "agent_lifecycle"
                | "agent trigger claim"
                | "publication runtime activation",
            ..
        } | DaemonError::AgentNotFound { .. }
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
            | DaemonError::KernelRuntimeRoleDenied { .. }
            | DaemonError::LeaseCallerUnauthorized { .. }
            | DaemonError::GatewayKeyRevoked
    )
}

#[cfg(test)]
mod tests {
    use super::should_record_prompt_admission_failure;
    use crate::error::{DaemonError, ProviderProfileRefusal};

    #[test]
    fn caller_auth_and_pre_admission_validation_errors_are_not_recorded_as_agent_errors() {
        for error in [
            crate::runtime::kernel_access::error("grant revoked or expired"),
            crate::durable_state::agent_lifecycle::error(
                "usage: /goal [--interval 1–60] <objective>",
            ),
            DaemonError::LocalTransport {
                operation: "agent_lifecycle",
                message: "invalid request".into(),
            },
            DaemonError::KernelRuntimeRoleDenied {
                role: "worker",
                operation: "submit prompt",
            },
            DaemonError::LeaseCallerUnauthorized {
                resource_id: "agent-1".into(),
            },
            crate::runtime::room_tool_admission::denied("agent is unavailable in this room"),
        ] {
            assert!(
                !should_record_prompt_admission_failure(&error),
                "caller-auth/validation error must not mark healthy idle sub-agent as Error: {error:?}"
            );
        }

        assert!(should_record_prompt_admission_failure(
            &DaemonError::ProviderProfileRefused {
                reason: ProviderProfileRefusal::UsageExhausted,
                provider: "codex".into(),
                account_name: "default".into(),
                requester: None,
                usage: None,
            }
        ));
    }
}
