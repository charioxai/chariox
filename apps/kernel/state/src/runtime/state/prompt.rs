// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Local prompt completion and queued-prompt advancement.
//!
//! This module owns local prompt completion once provider output settlement arrives, plus the
//! queued prompt activation that may follow completion.

use super::owned::{NextPromptDispatch, OwnedPromptCompletion};
use super::*;

impl KernelRuntimeOwnedState {
    pub fn reserve_local_workflow_prompt_completion_if_matches(
        &self,
        session_id: &str,
        agent_id: &str,
        expected_prompt_id: &str,
    ) -> Result<
        Option<(
            crate::session::PromptQueueItem,
            std::collections::VecDeque<crate::session::PromptQueueItem>,
        )>,
        DaemonError,
    > {
        let agent = self.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        if agent.remote_execution().is_some() {
            return Ok(None);
        }
        let session = self.session_store.get_session(session_id)?;
        let (_, queued_prompts) = self.prompt_state_owner.state_parts(&session, agent_id);
        let Some(completed) = self.prompt_state_owner.complete_active_prompt_if_matches(
            &session,
            agent_id,
            Some(expected_prompt_id),
        ) else {
            return Ok(None);
        };
        let (active_prompt, current_queued_prompts) =
            self.prompt_state_owner.state_parts(&session, agent_id);
        // The caller owns the activity gate. This reservation is neither durable
        // nor publishable until its workflow transition commits with prompt state.
        self.session_store.mirror_agent_prompt_state(
            session_id,
            agent_id,
            active_prompt,
            current_queued_prompts,
        )?;
        Ok(Some((completed, queued_prompts)))
    }

    pub fn restore_reserved_local_workflow_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        completed: crate::session::PromptQueueItem,
        queued_prompts: std::collections::VecDeque<crate::session::PromptQueueItem>,
    ) -> Result<(), DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let prompt_id = completed.id().to_string();
        if !self
            .prompt_state_owner
            .restore_reserved_prompt_if_unclaimed(&session, agent_id, completed, &queued_prompts)
        {
            return Err(DaemonError::LocalTransport {
                operation: "restore workflow prompt settlement",
                message: format!(
                    "prompt state changed while workflow prompt `{prompt_id}` was reserved"
                ),
            });
        }
        let (active_prompt, queued_prompts) =
            self.prompt_state_owner.state_parts(&session, agent_id);
        self.session_store.mirror_agent_prompt_state(
            session_id,
            agent_id,
            active_prompt,
            queued_prompts,
        )?;
        Ok(())
    }

    pub fn finalize_reserved_local_workflow_prompt_completion(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
        completed: crate::session::PromptQueueItem,
        settled_at_ms: u64,
    ) -> Result<OwnedPromptCompletion, DaemonError> {
        // Only apply the next profile after the workflow and prompt transitions commit.
        let session = self.session_store.get_session(session_id)?;
        self.apply_agent_profile_after_turn(&session, agent_id)?;
        self.unhide_agent_without_prompt_work(session_id, agent_id)?;
        self.record_completed_prompt_settlement(
            session_id,
            agent_id,
            &completed,
            Some(provider_run_id),
            settled_at_ms,
            crate::git_observer::CompletedTurnSettlementStatus::Completed,
            None,
            None,
        );
        if !self.prompt_completion_recorded(provider_run_id) {
            self.record_assistant_message_completion(
                session_id,
                provider_run_id,
                self.attachment_store
                    .list_session_attachment_ids(session_id),
                &format!("prompt-complete:{}", completed.id()),
                settled_at_ms,
            );
            self.mark_prompt_completion_recorded(provider_run_id);
        }
        // Preserve this turn's original completion time. Activity cleanup
        // clamps the aggregate idle time against other turns' later finishes.
        let retry_observed_at_ms = self
            .active_turns
            .get(provider_run_id)
            .filter(|turn| turn.prompt_id == completed.id())
            .and_then(|turn| turn.completion_retry_observed_at_ms);
        let released_claim = self.clear_prompt_activity_at(provider_run_id, retry_observed_at_ms);
        let _ = self.session_snapshot(session_id)?;
        Ok(OwnedPromptCompletion {
            completion: crate::session::PromptCompletion {
                completed,
                started_next: None,
            },
            released_claim,
            dispatch: None,
        })
    }
}

pub struct FailedDeliveryOutcome {
    pub failure: crate::provider::TurnOutcome,
    pub provider_termination: Option<crate::provider::ProviderRunTermination>,
}

impl KernelRuntimeOwnedState {
    pub fn settle_failed_local_prompt_without_advance(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: &str,
        message: &str,
        outcome: Option<FailedDeliveryOutcome>,
    ) -> Result<Option<bool>, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let Some(active_prompt) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        else {
            return Ok(None);
        };
        if active_prompt.id() != prompt_id {
            return Ok(None);
        }
        // The step and the turn settle even when the task's block cannot be written: the task
        // is not part of either, and holding them would leave the turn with nothing to end it.
        if let Err(error) = self.block_failed_prompt_task(
            session_id,
            agent_id,
            &active_prompt,
            Some(provider_run_id),
            message,
        ) {
            tracing::warn!(%error, "the task of a failed delivery was not blocked");
        }
        // MP-08 / MP-10 / MP-11: cancellation owns completion fan-out even
        // before dispatch creates prompt activity. Preserve this dispatch's
        // run identity if the failed provider was already retired.
        // The turn's removal carries its step's end: stopped when the owner's cancellation
        // reached this delivery before its failure was marked, else failed with `message`. A
        // delivery that failed while clearing its stale provider thread is already Cancelling
        // under this settlement and ends here: failed with the provider's reason, or cancelled
        // when the owner's cancellation reached it first and the caller passes no failure.
        let owner_cancelled_first = owner_cancelled_before_delivery_failure(&active_prompt);
        let stopped_by_person = active_prompt.status() == crate::session::PromptStatus::Cancelling
            && !active_prompt.cancelling_for_delivery_failure();
        let (failure, provider_termination) = outcome
            .filter(|_| !stopped_by_person)
            .map(|outcome| (Some(outcome.failure), outcome.provider_termination))
            .unwrap_or((None, None));
        self.end_turn(
            session_id,
            agent_id,
            Some(prompt_id),
            crate::runtime::prompt_state::TurnTake::Any,
            super::prompt_cancellation_owned_state::TurnEnding {
                provider_run_id: Some(provider_run_id.to_string()),
                // A person's Stop that reached the turn first owns its end.
                failure,
                step_failure: Some(message.to_string()),
                provider_termination,
                ..Default::default()
            },
        )?;
        let workflow_prompt_settled =
            active_prompt.workflow_run_id().is_some() && !owner_cancelled_first;
        self.agent_store
            .set_agent_state(agent_id, crate::agent::AgentState::Error)?;
        let released_claim = self.clear_prompt_activity(provider_run_id);
        let _ = self.session_snapshot(session_id)?;
        // Workflow failure settlement releases the claim by run/node identity before
        // prompt activity is cleared by provider-run identity. Preserve that signal so
        // the caller still retries nodes which were already blocked on the released
        // worktree claim.
        Ok(Some(released_claim || workflow_prompt_settled))
    }

    pub fn complete_local_prompt_without_advance(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
    ) -> Result<Option<OwnedPromptCompletion>, DaemonError> {
        self.settle_local_prompt_without_advance_if_matches(
            session_id,
            agent_id,
            provider_run_id,
            None,
            crate::git_observer::CompletedTurnSettlementStatus::Completed,
            None,
            None,
        )
    }

    pub fn fail_local_prompt_without_advance_with_termination_if_matches(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
        expected_prompt_id: Option<&str>,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
        failure: crate::provider::TurnOutcome,
    ) -> Result<Option<OwnedPromptCompletion>, DaemonError> {
        self.settle_local_prompt_without_advance_if_matches(
            session_id,
            agent_id,
            provider_run_id,
            expected_prompt_id,
            failure.settlement_status(),
            provider_termination,
            Some(failure),
        )
    }

    pub fn complete_local_prompt_without_advance_if_matches(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
        expected_prompt_id: Option<&str>,
    ) -> Result<Option<OwnedPromptCompletion>, DaemonError> {
        self.settle_local_prompt_without_advance_if_matches(
            session_id,
            agent_id,
            provider_run_id,
            expected_prompt_id,
            crate::git_observer::CompletedTurnSettlementStatus::Completed,
            None,
            None,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep explicit prompt identity and separate failure and termination evidence on the existing settlement path"
    )]
    pub fn settle_local_prompt_without_advance_if_matches(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
        expected_prompt_id: Option<&str>,
        settlement_status: crate::git_observer::CompletedTurnSettlementStatus,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
        failure: Option<crate::provider::TurnOutcome>,
    ) -> Result<Option<OwnedPromptCompletion>, DaemonError> {
        let agent = self.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        if agent.remote_execution().is_some() {
            return Ok(None);
        }
        let session = self.session_store.get_session(session_id)?;
        let _active = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;

        let completed = if matches!(
            settlement_status,
            crate::git_observer::CompletedTurnSettlementStatus::Failed
                | crate::git_observer::CompletedTurnSettlementStatus::Cancelled
        ) {
            self.prompt_state_owner.fail_active_prompt_if_matches(
                &session,
                agent_id,
                expected_prompt_id,
            )
        } else {
            self.prompt_state_owner.complete_active_prompt_if_matches(
                &session,
                agent_id,
                expected_prompt_id,
            )
        };
        let Some(completed) = completed else {
            return Ok(None);
        };
        // The turn's outcome is recorded before the prompt leaves the agent, so the
        // idle or error state that follows always names the turn it ends.
        let completion_provider_run_id = provider_run_id.map(str::to_string).or_else(|| {
            self.provider_store
                .get_run_for_agent(session_id, agent_id)
                .map(|run| run.id().to_string())
        });
        let settled_at_ms = crate::session::unix_epoch_ms();
        self.record_completed_prompt_settlement(
            session_id,
            agent_id,
            &completed,
            completion_provider_run_id.as_deref(),
            settled_at_ms,
            settlement_status,
            provider_termination,
            failure,
        );
        if settlement_status == crate::git_observer::CompletedTurnSettlementStatus::Failed {
            self.agent_store
                .set_agent_state(agent_id, crate::agent::AgentState::Error)?;
        }
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        let completion_record_key = provider_run_id.unwrap_or(agent_id);
        if !self.prompt_completion_recorded(completion_record_key) {
            let provider_run_id = completion_provider_run_id
                .as_deref()
                .unwrap_or("provider-run-completed");
            let recipient_attachment_ids = self
                .attachment_store
                .list_session_attachment_ids(session_id);
            self.record_assistant_message_completion(
                session_id,
                provider_run_id,
                recipient_attachment_ids,
                &format!("prompt-complete:{}", completed.id()),
                settled_at_ms,
            );
            self.mark_prompt_completion_recorded(provider_run_id);
        }
        let released_claim = completion_provider_run_id
            .as_deref()
            .map(|provider_run_id| self.clear_prompt_activity(provider_run_id))
            .unwrap_or(false);
        let _ = self.session_snapshot(session_id)?;

        Ok(Some(OwnedPromptCompletion {
            completion: crate::session::PromptCompletion {
                completed,
                started_next: None,
            },
            released_claim,
            dispatch: None,
        }))
    }

    pub fn complete_local_prompt_with_queued_advance(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
        next_queued_prompt: &crate::session::PromptQueueItem,
    ) -> Result<Option<OwnedPromptCompletion>, DaemonError> {
        self.complete_local_prompt_with_queued_advance_if_matches(
            session_id,
            agent_id,
            provider_run_id,
            next_queued_prompt,
            None,
        )
    }

    pub fn complete_local_prompt_with_queued_advance_if_matches(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
        next_queued_prompt: &crate::session::PromptQueueItem,
        expected_prompt_id: Option<&str>,
    ) -> Result<Option<OwnedPromptCompletion>, DaemonError> {
        let target_agent = self.agent_store.get_agent(agent_id)?;
        if target_agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        if target_agent.remote_execution().is_some() {
            return Ok(None);
        }
        let session = self.session_store.get_session(session_id)?;
        let provider_run_id = provider_run_id
            .map(str::to_string)
            .or_else(|| {
                self.provider_store
                    .get_run_for_agent(session_id, agent_id)
                    .map(|run| run.id().to_string())
            })
            .ok_or_else(|| DaemonError::NoActiveProviderRun {
                session_id: session_id.to_string(),
            })?;
        let provider_run = self.ensure_provider_run_in_session(session_id, &provider_run_id)?;
        if provider_run.state() != crate::provider::ProviderRunState::Running {
            return Ok(None);
        }
        let completed = self.prompt_state_owner.complete_active_prompt_if_matches(
            &session,
            agent_id,
            expected_prompt_id,
        );
        let Some(completed) = completed else {
            return Ok(None);
        };
        self.record_completed_prompt_settlement(
            session_id,
            agent_id,
            &completed,
            Some(&provider_run_id),
            crate::session::unix_epoch_ms(),
            crate::git_observer::CompletedTurnSettlementStatus::Completed,
            None,
            None,
        );
        let released_workflow_claim = match (
            completed.workflow_run_id(),
            completed.workflow_node_run_id(),
        ) {
            (Some(workflow_run_id), Some(workflow_node_run_id)) => self
                .release_workflow_node_workspace_claim(
                    session_id,
                    workflow_run_id,
                    workflow_node_run_id,
                ),
            _ => false,
        };
        if self.hold_queued_provider_turn(&session, agent_id, next_queued_prompt)? {
            return self.finalize_local_completion_without_queued_advance(
                session_id,
                agent_id,
                completed,
                &provider_run_id,
                released_workflow_claim,
                QueueHeadHeld {
                    next_prompt_id: next_queued_prompt.id(),
                    cause: "the machine needs more memory before the next turn",
                },
            );
        }
        // MP-08/MP-10/MP-11: Project inputs or pending/stale settings require normal activation
        // after the old turn settles. Never dispatch this queue head to a stale process.
        let provider_run_stale = self
            .provider_store
            .get_run(&provider_run_id)
            .is_ok_and(|run| {
                super::agent_settings_change::run_profile_is_stale_for_agent(&run, &target_agent)
            });
        if self.agent_store.has_pending_profile(agent_id)
            || provider_run_stale
            || self.project_prompt_provider_requires_resolution(&session, &provider_run)
        {
            return self.finalize_local_completion_without_queued_advance(
                session_id,
                agent_id,
                completed,
                &provider_run_id,
                released_workflow_claim,
                QueueHeadHeld {
                    next_prompt_id: next_queued_prompt.id(),
                    cause: if provider_run_stale || self.agent_store.has_pending_profile(agent_id) {
                        "the agent's provider settings must be resolved first"
                    } else {
                        "the project's provider settings must be resolved first"
                    },
                },
            );
        }
        if !self.provider_account_allows_queued_prompt_advance(
            session_id,
            &target_agent,
            "advance queued prompt after completion",
        ) {
            return self.finalize_local_completion_without_queued_advance(
                session_id,
                agent_id,
                completed,
                &provider_run_id,
                released_workflow_claim,
                QueueHeadHeld {
                    next_prompt_id: next_queued_prompt.id(),
                    cause: "the provider account is unavailable",
                },
            );
        }
        // Held from the promotion through the submit (row 741): a planned reload that closed
        // admission would refuse the submit and the queued prompt would be cancelled. The prompt
        // waits for the reload's outcome instead: the next kernel starts it, or this one does when
        // the reload opens admission again. A reservation, so no gate lock is held across the
        // provider calls below.
        #[cfg(unix)]
        let _reload_admission = match self.provider_store.reserve_provider_work(&provider_run_id) {
            Ok(admission) => admission,
            Err(_) => {
                let completion = self.finalize_local_completion_without_queued_advance(
                    session_id,
                    agent_id,
                    completed,
                    &provider_run_id,
                    released_workflow_claim,
                    QueueHeadHeld {
                        next_prompt_id: next_queued_prompt.id(),
                        cause: "a planned reload is handing the kernel over",
                    },
                );
                // After the settlement: a reload that opened admission meanwhile starts it now.
                crate::hot_reload::hold_for_reload(crate::hot_reload::HeldForReload {
                    session_id: session_id.to_string(),
                    agent_id: agent_id.to_string(),
                    work: crate::hot_reload::HeldForReloadWork::QueuedPrompt,
                });
                return completion;
            }
        };
        let _admission = match self.begin_managed_activity_admission() {
            Ok(admission) => admission,
            Err(_) => {
                return self.finalize_local_completion_without_queued_advance(
                    session_id,
                    agent_id,
                    completed,
                    &provider_run_id,
                    released_workflow_claim,
                    QueueHeadHeld {
                        next_prompt_id: next_queued_prompt.id(),
                        cause: "kernel activity admission is closed",
                    },
                );
            }
        };
        let activity_mutation = self.begin_managed_activity_mutation();
        let acquired_next_workflow_claim =
            match self.ensure_workflow_prompt_workspace_claim(&session, next_queued_prompt) {
                Ok(acquired) => acquired,
                Err(DaemonError::WorkspaceClaimConflict { .. }) => {
                    drop(activity_mutation);
                    return self.finalize_local_completion_without_queued_advance(
                        session_id,
                        agent_id,
                        completed,
                        &provider_run_id,
                        released_workflow_claim,
                        QueueHeadHeld {
                            next_prompt_id: next_queued_prompt.id(),
                            cause: "another turn holds the workspace",
                        },
                    );
                }
                Err(error) => return Err(error),
            };
        let Some(started_next) = self
            .prompt_state_owner
            .activate_next_queued_prompt_for_dispatch(
                &session,
                agent_id,
                Some(next_queued_prompt.id()),
            )?
        else {
            drop(activity_mutation);
            if acquired_next_workflow_claim == Some(true) {
                self.release_workflow_node_workspace_claim(
                    session_id,
                    next_queued_prompt.workflow_run_id().unwrap_or_default(),
                    next_queued_prompt
                        .workflow_node_run_id()
                        .unwrap_or_default(),
                );
            }
            self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
            let released_claim =
                self.clear_prompt_activity(&provider_run_id) || released_workflow_claim;
            let _ = self.session_snapshot(session_id)?;
            return Ok(Some(OwnedPromptCompletion {
                completion: crate::session::PromptCompletion {
                    completed,
                    started_next: None,
                },
                released_claim,
                dispatch: None,
            }));
        };
        let started_next =
            self.add_pending_wakes_to_notification(&session, agent_id, started_next)?;
        self.note_provider_run_turn_started(session_id, agent_id, &started_next);
        let waiting = self.waits_before_promotion(session_id, agent_id, &started_next);
        self.mirror_prompt_owner_agent_state_with_activity_mutation(
            session_id,
            agent_id,
            activity_mutation,
        )?;
        self.close_waits_after_promotion(session_id, agent_id, &started_next, &waiting)?;
        let source_attachment_id = self.promoted_prompt_source_attachment_id(
            session_id,
            started_next.source_attachment_id(),
        )?;
        let prompt_sent_at_ms =
            self.record_started_user_prompt(session_id, &source_attachment_id, &started_next)?;
        self.echo_promoted_queued_prompt_to_attachments(
            session_id,
            &provider_run_id,
            started_next.id(),
            &source_attachment_id,
            started_next.prompt(),
            started_next.attachments(),
        );
        self.capture_git_turn_snapshot_for_started_prompt(
            &session,
            agent_id,
            &provider_run,
            &started_next,
            Some(prompt_sent_at_ms),
        );
        let dispatch = crate::app::KernelPromptDispatch {
            session_id: session_id.to_string(),
            provider_run_id: provider_run_id.clone(),
            agent_id: agent_id.to_string(),
            prompt_id: started_next.id().to_string(),
            target_active_prompt_id: None,
            source_attachment_id,
            prompt: started_next.prompt().to_string(),
            hidden_system_context: started_next.hidden_system_context().to_string(),
            attachments: started_next.attachments().to_vec(),
            prompt_origin: started_next.prompt_origin(),
            external_provider: started_next.external_provider().map(str::to_string),
            external_provider_session_id: started_next
                .external_provider_session_id()
                .map(str::to_string),
            external_provider_turn_id: started_next.external_provider_turn_id().map(str::to_string),
            steering: false,
        };
        // A substitute run serves only its own turn. A mixed notification also
        // uses the dispatcher, which binds its wake receipts before provider I/O.
        if self
            .provider_store
            .run_uses_structured_prompt_io(&provider_run)
            && provider_run.turn_substitute().is_none()
            && !self.run_refused_for_substitute(&target_agent, &provider_run)
            && started_next.inbox_wakes().is_empty()
        {
            let prompt_with_handoff = self.prompt_with_pending_context_handoff(
                session_id,
                agent_id,
                &provider_run,
                started_next.id(),
                started_next.prompt(),
                false,
            )?;
            let mut hidden_system_context = self.context_with_agent_release_note(
                agent_id,
                started_next.id(),
                started_next.prompt_origin(),
                false,
                self.delivered_hidden_context(agent_id, started_next.hidden_system_context())?,
            );
            hidden_system_context = self.with_assistant_owner_profile_context(
                agent_id,
                started_next.prompt_origin(),
                hidden_system_context,
                None,
            );
            if self.config_projection.snapshot().room_agent_tools
                && !self
                    .provider_run_projection
                    .is_leased_provider_run(&provider_run_id)
            {
                self.bind_agent_task_run(
                    session_id,
                    agent_id,
                    started_next.id(),
                    &provider_run_id,
                )?;
                if let Some(hint) =
                    self.agent_task_context_hint(session_id, agent_id, started_next.id())?
                {
                    hidden_system_context = join_hidden_context(&hidden_system_context, &hint);
                }
            }
            let (source_client_id, _source_user_id) = self.prompt_source_attribution(&started_next);
            let mode = crate::prompt_assembly::provider_turn_mode_for_prompt(
                agent_id,
                self.agent_store.get_agent(agent_id)?.is_metaagent(),
                source_client_id.as_deref(),
                &hidden_system_context,
            );
            self.mark_active_prompt_delivery(
                session_id,
                agent_id,
                started_next.id(),
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                Some(provider_run_id.clone()),
                provider_run.provider_session_id().map(str::to_string),
            )?;
            if let Err(error) = self.provider_store.enqueue_structured_prompt_submit(
                session_id.to_string(),
                provider_run_id.clone(),
                agent_id.to_string(),
                started_next.id().to_string(),
                started_next.id(),
                &provider_run,
                &prompt_with_handoff,
                &hidden_system_context,
                started_next.attachments(),
                mode.with_prompt_origin(started_next.prompt_origin()),
                self.private_evidence_for_dispatch(
                    session_id,
                    agent_id,
                    started_next.id(),
                    &provider_run_id,
                    started_next.prompt_origin(),
                    false,
                ),
                false,
                None,
            ) {
                // The previous turn completed; this one settles failed with the reason.
                let _ = self.session_snapshot(session_id)?;
                return Ok(Some(OwnedPromptCompletion {
                    completion: crate::session::PromptCompletion {
                        completed,
                        started_next: Some(started_next),
                    },
                    released_claim: false,
                    dispatch: Some(NextPromptDispatch::Failed(dispatch, error)),
                }));
            }
            self.note_prompt_started(&provider_run_id);
            let _ = self.session_snapshot(session_id)?;
            return Ok(Some(OwnedPromptCompletion {
                completion: crate::session::PromptCompletion {
                    completed,
                    started_next: Some(started_next),
                },
                released_claim: false,
                dispatch: None,
            }));
        }
        let _ = self.session_snapshot(session_id)?;
        Ok(Some(OwnedPromptCompletion {
            completion: crate::session::PromptCompletion {
                completed,
                started_next: Some(started_next.clone()),
            },
            released_claim: false,
            dispatch: Some(NextPromptDispatch::Submit(dispatch)),
        }))
    }

    pub fn finalize_local_completion_without_queued_advance(
        &self,
        session_id: &str,
        agent_id: &str,
        completed: crate::session::PromptQueueItem,
        provider_run_id: &str,
        released_workflow_claim: bool,
        held: QueueHeadHeld<'_>,
    ) -> Result<Option<OwnedPromptCompletion>, DaemonError> {
        // The agent is free and work waits: say why it does not start now.
        crate::logging::info_with_fields(
            "daemon.prompt_queue",
            "queued prompt not started after the turn ended",
            serde_json::json!({
                "session_id": session_id,
                "agent_id": agent_id,
                "completed_prompt_id": completed.id(),
                "next_prompt_id": held.next_prompt_id,
                "provider_run_id": provider_run_id,
                "cause": held.cause,
            }),
        );
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        let released_claim = self.clear_prompt_activity(provider_run_id) || released_workflow_claim;
        let _ = self.session_snapshot(session_id)?;
        Ok(Some(OwnedPromptCompletion {
            completion: crate::session::PromptCompletion {
                completed,
                started_next: None,
            },
            released_claim,
            dispatch: None,
        }))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing record_completed_prompt_settlement operation signature and explicit context arguments"
    )]
    pub fn record_completed_prompt_settlement(
        &self,
        session_id: &str,
        agent_id: &str,
        completed_prompt: &crate::session::PromptQueueItem,
        provider_run_id: Option<&str>,
        settled_at_ms: u64,
        settlement_status: crate::git_observer::CompletedTurnSettlementStatus,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
        failure: Option<crate::provider::TurnOutcome>,
    ) {
        let guest_turn = self.agent_store.get_agent(agent_id).is_ok_and(|agent| {
            agent.works_for_a_guest()
                || !self
                    .config_projection
                    .is_the_kernel_owners_login(agent.owner_user_id())
        }) || crate::boundary_helpers::a_guest_wrote(
            completed_prompt,
            &self.attachment_store,
            &self.config_projection,
        );
        self.provider_store
            .write()
            .set_agent_took_guest_words_since_owner_turn(session_id, agent_id, guest_turn);
        crate::hot_reload::set_unclaimed_run_took_guest_words(session_id, agent_id, guest_turn);
        if let Some(run) = provider_run_id.and_then(|id| self.provider_store.get_run(id).ok()) {
            crate::app::clear_claude_context_delivery_for_settled_prompt(
                &run,
                completed_prompt.id(),
            );
        }
        let started_at_ms = provider_run_id
            .and_then(|provider_run_id| {
                self.active_turns
                    .get(provider_run_id)
                    .map(|turn| turn.started_at_ms)
            })
            .or(Some(completed_prompt.created_at_ms()));
        let archive_enabled = self
            .config_projection
            .snapshot()
            .user_config
            .history
            .archive
            .mode
            == crate::config::HistoryArchiveMode::External;
        self.operational_history_store.record_prompt_settlement(
            archive_enabled,
            session_id,
            agent_id,
            completed_prompt.id(),
            provider_run_id,
            settled_at_ms,
            settlement_status.as_str(),
            failure.as_ref(),
        );
        self.completed_git_turn_snapshots
            .record_prompt_settlement_with_termination(
                session_id,
                agent_id,
                provider_run_id.unwrap_or("provider-run-completed"),
                completed_prompt,
                settled_at_ms,
                started_at_ms,
                settlement_status,
                provider_termination,
                failure,
            );
        if settlement_status == crate::git_observer::CompletedTurnSettlementStatus::Completed {
            self.voice.replies().publish_turn_complete_for_prompt(
                session_id,
                agent_id,
                Some(completed_prompt.id()),
            );
        } else {
            self.voice.replies().publish_turn_cancelled_for_prompt(
                session_id,
                agent_id,
                Some(completed_prompt.id()),
            );
        }
    }
}

pub fn join_hidden_context(first: &str, second: &str) -> String {
    match (first.trim(), second.trim()) {
        ("", "") => String::new(),
        (first, "") => first.to_string(),
        ("", second) => second.to_string(),
        (first, second) => format!("{first}\n\n{second}"),
    }
}

/// The queue head a turn's end did not start, and why.
pub struct QueueHeadHeld<'a> {
    pub next_prompt_id: &'a str,
    pub cause: &'static str,
}

pub fn owner_cancelled_before_delivery_failure(prompt: &crate::session::PromptQueueItem) -> bool {
    prompt.status() == crate::session::PromptStatus::Cancelling
        && prompt.durable_delivery_failure_pending()
        && prompt.durable_delivery_failure_owner_cancelled()
}
