use super::DaemonApp;
use crate::error::DaemonError;
use crate::session::{PromptQueueItem, PromptStatus, PromptSubmissionOutcome, RuntimeSession};

/// Inputs for committing a projected leased-turn ending atomically with its settlement record.
pub struct ProjectedRemoteCompletion<'a> {
    pub session_id: &'a str,
    pub agent_id: &'a str,
    pub expected_prompt_id: &'a str,
    pub leased_agent_id: &'a str,
    pub worker_provider_run_id: &'a str,
    pub settled_at_ms: u64,
    pub provider_termination: Option<crate::provider::ProviderRunTermination>,
    pub failure: Option<crate::provider::TurnOutcome>,
    pub projection_sequence: Option<u64>,
}

impl DaemonApp {
    fn prompt_source_attribution(
        &self,
        prompt: &PromptQueueItem,
    ) -> (Option<String>, Option<String>) {
        let source_attachment = self
            .attachments
            .get_attachment(prompt.source_attachment_id())
            .ok();
        let source_client_id = prompt.source_client_id().map(str::to_string).or_else(|| {
            source_attachment
                .as_ref()
                .map(|attachment| attachment.client_id().to_string())
        });
        let source_user_id = prompt.source_user_id().map(str::to_string).or_else(|| {
            source_attachment
                .as_ref()
                .map(|attachment| attachment.owner_user_id().to_string())
        });
        (source_client_id, source_user_id)
    }

    pub fn active_prompt_source_attribution(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(Option<String>, Option<String>), DaemonError> {
        let prompt = self
            .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        Ok(self.prompt_source_attribution(&prompt))
    }

    pub fn promoted_prompt_source_attachment_id(
        &self,
        session_id: &str,
        source_attachment_id: &str,
    ) -> Result<String, DaemonError> {
        let _ = self.sessions.get_session(session_id)?;
        Ok(source_attachment_id.to_string())
    }

    pub fn prompt_owner_active_prompt_for_agent(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        Ok(self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn prompt_owner_active_prompt_for_agent_snapshot(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        Ok(self
            .prompt_state_owner
            .active_prompt_for_agent_snapshot(&session, agent_id))
    }

    pub fn prompt_owner_active_prompt_agent_id(
        &mut self,
        session_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        Ok(self.prompt_state_owner.active_prompt_agent_id(&session))
    }

    pub fn prompt_owner_has_any_active_prompt(
        &mut self,
        session_id: &str,
    ) -> Result<bool, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        Ok(self.prompt_state_owner.has_any_active_prompt(&session))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn prompt_owner_queued_prompt_count_for_agent(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<usize, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        Ok(self
            .prompt_state_owner
            .queued_prompt_count_for_agent(&session, agent_id))
    }

    pub fn prompt_owner_submit_prepared_prompt(
        &mut self,
        session_id: &str,
        prompt: PromptQueueItem,
        force_queue: bool,
    ) -> Result<PromptSubmissionOutcome, DaemonError> {
        self.submit_prepared_prompt_with_identity(session_id, prompt, force_queue, false)
    }

    pub fn prompt_owner_submit_projected_native_prompt(
        &mut self,
        session_id: &str,
        prompt: PromptQueueItem,
    ) -> Result<PromptSubmissionOutcome, DaemonError> {
        self.submit_prepared_prompt_with_identity(session_id, prompt, false, true)
    }

    fn submit_prepared_prompt_with_identity(
        &mut self,
        session_id: &str,
        prompt: PromptQueueItem,
        force_queue: bool,
        preserve_native_identity: bool,
    ) -> Result<PromptSubmissionOutcome, DaemonError> {
        let source_attachment_id = prompt.source_attachment_id().to_string();
        let session = self.sessions.get_session(session_id)?;
        if let Some(outcome) = self
            .prompt_state_owner
            .replay_durable_submission(&session, &prompt)?
        {
            return Ok(outcome);
        }
        if !session.has_attachment(&source_attachment_id)
            && !crate::scheduler::runtime::is_workflow_prompt_attachment(&source_attachment_id)
        {
            return Err(DaemonError::AttachmentNotInSession {
                session_id: session_id.to_string(),
                attachment_id: source_attachment_id,
            });
        }
        let agent_id = prompt.target_agent_id().to_string();
        let will_queue = force_queue
            || self
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_some();
        // Kernel-owned wake and correction turns keep the id their receipts name.
        let prompt = if will_queue
            || preserve_native_identity
            || self.config().room_agent_tools
            || crate::session::is_internal_prompt_echo_id(prompt.id())
            || prompt.is_visitor_request()
        {
            prompt
        } else {
            prompt.with_id(self.sessions.reserve_prompt_id())
        };
        let outcome =
            self.prompt_state_owner
                .submit_prepared_prompt(&session, prompt, force_queue)?;
        let agent_id = match &outcome {
            PromptSubmissionOutcome::Started { prompt }
            | PromptSubmissionOutcome::Queued { prompt } => prompt.target_agent_id().to_string(),
        };
        if let PromptSubmissionOutcome::Started { prompt } = &outcome {
            let prompt_sent_at_ms = crate::session::unix_epoch_ms();
            self.agents
                .note_prompt_sent_at(&agent_id, prompt_sent_at_ms)?;
            self.sessions
                .note_prompt_sent(session_id, &agent_id, prompt_sent_at_ms)?;
            let guest_turn = prompt.a_guest_wrote()
                || self
                    .agents
                    .get_agent(&agent_id)
                    .is_ok_and(|agent| agent.works_for_a_guest())
                || self
                    .attachments
                    .get_attachment(prompt.source_attachment_id())
                    .ok()
                    .is_some_and(|attachment| {
                        !crate::runtime::projection::is_the_kernel_owners_login(
                            &self.config,
                            attachment.owner_user_id(),
                        )
                    });
            self.providers
                .set_agent_took_guest_words_since_owner_turn(session_id, &agent_id, guest_turn);
            crate::hot_reload::set_unclaimed_run_took_guest_words(
                session_id, &agent_id, guest_turn,
            );
        }
        self.mirror_prompt_owner_agent_state(session_id, &agent_id)?;
        Ok(outcome)
    }

    pub fn prompt_owner_complete_active_prompt_only(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<PromptQueueItem, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        let completed = self
            .prompt_state_owner
            .complete_active_prompt_only(&session, agent_id)
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        let guest_turn = completed.a_guest_wrote()
            || self
                .agents
                .get_agent(agent_id)
                .is_ok_and(|agent| agent.works_for_a_guest())
            || self
                .attachments
                .get_attachment(completed.source_attachment_id())
                .ok()
                .is_some_and(|attachment| {
                    !crate::runtime::projection::is_the_kernel_owners_login(
                        &self.config,
                        attachment.owner_user_id(),
                    )
                });
        self.providers
            .set_agent_took_guest_words_since_owner_turn(session_id, agent_id, guest_turn);
        crate::hot_reload::set_unclaimed_run_took_guest_words(session_id, agent_id, guest_turn);
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        Ok(completed)
    }

    /// Commits a projected leased-turn ending atomically with its `RemotePromptSettlement`
    /// record and unbound worker run (store first, memory second). Returns `Ok(None)` if Stop
    /// or another settlement already removed `expected_prompt_id`. If Stop marked the turn
    /// `Cancelling` before commit, cancellation wins: status becomes `Cancelled`, failure and
    /// termination are dropped, and the agent is not put in `Error`.
    pub fn prompt_owner_commit_projected_remote_completion(
        &mut self,
        commit: ProjectedRemoteCompletion<'_>,
        record_settlement: impl FnOnce(&Self, &PromptQueueItem),
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let ProjectedRemoteCompletion {
            session_id,
            agent_id,
            expected_prompt_id,
            leased_agent_id,
            worker_provider_run_id,
            settled_at_ms,
            provider_termination,
            failure,
            projection_sequence,
        } = commit;
        let _writes = self.prompt_state_owner.lock_prompt_state_writes();
        let mut sessions = self.sessions.write();
        let session = sessions.get_session(session_id)?;
        let is_ephemeral = sessions.is_ephemeral_session(session_id);
        let completed = self.prompt_state_owner.complete_active_prompt_with_commit(
            &session,
            agent_id,
            Some(expected_prompt_id),
            |previous, queued| {
                // Lock order: session -> prompt owner -> agent.
                let mut agents = self.agents.write();
                let agent = agents.get_agent(agent_id)?;
                if agent.session_id() != session_id {
                    return Err(DaemonError::AgentNotInSession {
                        session_id: session_id.to_string(),
                        agent_id: agent_id.to_string(),
                    });
                }
                let cancelling = previous.status() == PromptStatus::Cancelling;
                let mut ended = previous.clone();
                ended.set_status(if cancelling {
                    PromptStatus::Cancelled
                } else {
                    PromptStatus::Completed
                });
                let effective_termination = if cancelling {
                    None
                } else {
                    provider_termination.clone()
                };
                let effective_failure = if cancelling { None } else { failure.clone() };
                let record =
                    crate::durable_state::remote_prompt_settlements::RemotePromptSettlement::new(
                        session_id,
                        agent_id,
                        ended,
                        Some(leased_agent_id.to_string()),
                        worker_provider_run_id,
                        settled_at_ms,
                        effective_termination,
                        effective_failure,
                        None,
                    )
                    .with_ending_shown()
                    .with_projection_sequence(projection_sequence);
                let mirrored = sessions.mirror_agent_prompt_state(
                    session_id,
                    agent_id,
                    None,
                    queued.clone(),
                )?;
                let committed = crate::durable_prompt_state::CommittedAgentFields {
                    state: record.failed().then_some(crate::agent::AgentState::Error),
                    worker_run: Some(crate::durable_prompt_state::CommittedWorkerRun::Unbound),
                };
                if !is_ephemeral {
                    if let Err(error) = crate::durable_prompt_state::append_durable_prompt_state_event_with_remote_settlement(
                        &self.durable_state,
                        &mirrored,
                        record,
                        committed.clone(),
                    ) {
                        sessions.mirror_agent_prompt_state(
                            session_id,
                            agent_id,
                            Some(previous.clone()),
                            queued.clone(),
                        )?;
                        return Err(error);
                    }
                }
                agents.apply_committed_agent_fields(agent_id, &committed)?;
                Ok(())
            },
        )?;
        drop(sessions);
        drop(_writes);
        if let Some(completed_prompt) = completed.as_ref() {
            // Write history and completed-turn settlement directly after `sessions` and
            // `prompt_state_owner` unlock (never under those locks, so slow history I/O cannot
            // stall other Rooms) and before refreshing the lock-free session projection.
            record_settlement(self, completed_prompt);
            self.provider_process_projection.invalidate();
            self.refresh_prompt_owner_session_projection(session_id)?;
        }
        Ok(completed)
    }

    pub fn prompt_owner_complete_remote_receipt(
        &mut self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        binding: &crate::agent::RemoteAgentBinding,
    ) -> Result<PromptQueueItem, DaemonError> {
        let sessions = self.sessions.read();
        let session = sessions.get_session(session_id)?;
        let mut agents = self.agents.write();
        let agent = agents.get_agent(agent_id)?;
        if agent.session_id() != session_id || agent.remote_execution() != Some(binding) {
            return Err(DaemonError::LocalTransport {
                operation: "settle remote prompt receipt",
                message: "completion binding changed".into(),
            });
        }
        let completed = self
            .prompt_state_owner
            .complete_active_prompt_if_matches(&session, agent_id, Some(prompt_id))
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.into(),
            })?;
        agents.set_remote_execution_active_worker_provider_run_id(agent_id, None)?;
        drop(agents);
        drop(sessions);
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        Ok(completed)
    }

    pub fn prompt_owner_cancel_active_prompt_only(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<PromptQueueItem, DaemonError> {
        self.prompt_owner_end_turn(
            session_id,
            agent_id,
            crate::runtime::prompt_state::TurnTake::Any,
            None,
        )
    }

    /// The person's Stop through the app: the same turn-ending transition as the kernel's
    /// (`PromptStateOwner::begin_turn_removal`). The removal's append carries the turn's ended
    /// record, so the turn's end is announced only once that append commits, and a restart
    /// before the announcement finishes it from the record. A rejected append puts the turn back
    /// and announces nothing. The caller ends the turn's workflow step.
    fn prompt_owner_end_turn(
        &mut self,
        session_id: &str,
        agent_id: &str,
        take: crate::runtime::prompt_state::TurnTake,
        turn_run_id: Option<&str>,
    ) -> Result<PromptQueueItem, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        // A stopped turn's run may have ended before the turn does, and the agent then has no
        // current run: the turn keeps the name of the run it ran on. A home finds its turn's end
        // by that name.
        let provider_run_id = turn_run_id.map(str::to_string).or_else(|| {
            self.providers
                .get_run_for_agent(session_id, agent_id)
                .map(|run| run.id().to_string())
        });
        let settled_run_id = provider_run_id.clone();
        let removal = self
            .prompt_state_owner
            .begin_turn_removal(&session, agent_id, None, take, |taken| {
                let mut prompt = taken.clone();
                prompt.set_status(PromptStatus::Cancelled);
                crate::durable_prompt_state::EndedTurnSettlement {
                    prompt,
                    provider_run_id,
                    failure: None,
                    failed_thread: None,
                    provider_termination: None,
                    workflow_step: None,
                }
            })
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        if !self.sessions.is_ephemeral_session(session_id) {
            crate::durable_prompt_state::append_prompt_state_payload(
                &self.durable_state,
                removal.payload(&session),
            )?;
        }
        let (active_prompt, queued_prompts) = removal.parts();
        let mirrored = self.sessions.mirror_agent_prompt_state(
            session_id,
            agent_id,
            active_prompt,
            queued_prompts,
        );
        let ended_turn = removal.commit();
        // The removal is durable, so the turn's end is announced and let go whatever the Room's
        // copies say: their next mirror catches them up.
        if let Err(error) = mirrored.and_then(|_| {
            self.provider_process_projection.invalidate();
            self.refresh_prompt_owner_session_projection(session_id)
        }) {
            crate::logging::warn_with_fields(
                "prompt_state",
                "the Room does not show a stopped turn's end yet",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "error": error.to_string(),
                }),
            );
        }
        self.record_cancelled_prompt_settlement(
            session_id,
            agent_id,
            &ended_turn.prompt,
            settled_run_id.as_deref(),
        );
        self.prompt_state_owner
            .release_ended_turn(session_id, agent_id, ended_turn.prompt.id());
        Ok(ended_turn.prompt)
    }

    pub fn mark_active_prompt_delivery(
        &mut self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        phase: crate::session::DurablePromptDeliveryPhase,
        provider_run_id: Option<String>,
        provider_session_id: Option<String>,
    ) -> Result<PromptQueueItem, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        let previous = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        // A run this kernel does not hold (one an earlier kernel ran) leaves
        // the turn's recorded substitutes as they are.
        let delivering_run = provider_run_id
            .as_deref()
            .and_then(|run_id| self.providers.get_run(run_id).ok())
            .filter(|run| run.agent_instance_id() == Some(agent_id));
        let prompt = self.prompt_state_owner.mark_active_prompt_delivery(
            &session,
            agent_id,
            prompt_id,
            phase,
            provider_run_id,
            provider_session_id,
        )?;
        let recorded = delivering_run.and_then(|run| {
            self.prompt_state_owner
                .set_active_prompt_delivery_substitutes(
                    &session,
                    agent_id,
                    prompt_id,
                    run.id(),
                    run.substitutes_serving(&previous),
                )
        });
        let prompt = recorded.unwrap_or(prompt);
        if let Err(error) = self.mirror_prompt_owner_agent_state(session_id, agent_id) {
            let _ = self
                .prompt_state_owner
                .replace_active_prompt_if_matches(&session, agent_id, &prompt, previous);
            let (active_prompt, queued_prompts) =
                self.prompt_state_owner.state_parts(&session, agent_id);
            self.sessions.mirror_agent_prompt_state(
                session_id,
                agent_id,
                active_prompt,
                queued_prompts,
            )?;
            return Err(error);
        }
        if let Some(provider_run_id) = prompt.durable_delivery_provider_run_id() {
            let owns_prompt_run = self.providers.get_run(provider_run_id).is_ok_and(|run| {
                run.session_id() == session_id && run.agent_instance_id() == Some(agent_id)
            });
            if owns_prompt_run {
                self.pending_structured_output_records
                    .reset_poll_failures_if_prompt_changed(
                        provider_run_id,
                        prompt.id(),
                        crate::session::unix_epoch_ms(),
                    );
            }
        }
        Ok(prompt)
    }

    pub fn prompt_owner_begin_cancelling_active_prompt(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<PromptQueueItem, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        let prompt = self
            .prompt_state_owner
            .begin_cancelling_active_prompt(&session, agent_id)
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        Ok(prompt)
    }

    pub fn prompt_owner_mark_active_prompt_running(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<PromptQueueItem, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        let prompt = self
            .prompt_state_owner
            .mark_active_prompt_running(&session, agent_id)
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        Ok(prompt)
    }

    pub fn prompt_owner_finalize_active_prompt_cancellation(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<PromptQueueItem, DaemonError> {
        self.prompt_owner_finalize_cancellation_of_run(session_id, agent_id, None)
    }

    /// `turn_run_id` is the run the stopped turn ran on, where the caller knows it.
    pub fn prompt_owner_finalize_cancellation_of_run(
        &mut self,
        session_id: &str,
        agent_id: &str,
        turn_run_id: Option<&str>,
    ) -> Result<PromptQueueItem, DaemonError> {
        self.prompt_owner_end_turn(
            session_id,
            agent_id,
            crate::runtime::prompt_state::TurnTake::Cancelling,
            turn_run_id,
        )
    }

    fn record_cancelled_prompt_settlement(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &PromptQueueItem,
        provider_run_id: Option<&str>,
    ) {
        if let Some(run) = provider_run_id.and_then(|id| self.providers.get_run(id).ok()) {
            super::clear_claude_context_delivery_for_settled_prompt(&run, prompt.id());
        }
        let settled_at_ms = crate::session::unix_epoch_ms();
        self.operational_history_store().record_prompt_settlement(
            self.history_archive_enabled(),
            session_id,
            agent_id,
            prompt.id(),
            provider_run_id,
            settled_at_ms,
            "cancelled",
            None,
        );
        self.completed_git_turn_snapshot_store()
            .record_prompt_settlement(
                session_id,
                agent_id,
                provider_run_id.unwrap_or("provider-run-cancelled"),
                prompt,
                settled_at_ms,
                Some(prompt.created_at_ms()),
                crate::git_observer::CompletedTurnSettlementStatus::Cancelled,
            );
    }

    pub fn prompt_owner_peek_next_queued_prompt(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        Ok(self
            .prompt_state_owner
            .peek_next_queued_prompt(&session, agent_id))
    }

    pub fn prompt_owner_activate_next_queued_prompt_for_dispatch(
        &mut self,
        session_id: &str,
        agent_id: &str,
        expected_prompt_id: Option<&str>,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        let next = self
            .prompt_state_owner
            .activate_next_queued_prompt_for_dispatch(&session, agent_id, expected_prompt_id)?;
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        Ok(next)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn prompt_owner_activate_prompt(
        &mut self,
        session_id: &str,
        prompt: PromptQueueItem,
    ) -> Result<PromptQueueItem, DaemonError> {
        let agent_id = prompt.target_agent_id().to_string();
        let session = self.sessions.get_session(session_id)?;
        let active = self.prompt_state_owner.activate_prompt(&session, prompt)?;
        self.mirror_prompt_owner_agent_state(session_id, &agent_id)?;
        Ok(active)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn prompt_owner_sync_external_active_prompt(
        &mut self,
        session_id: &str,
        agent_id: &str,
        active_prompt: Option<PromptQueueItem>,
    ) -> Result<bool, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        let changed =
            self.prompt_state_owner
                .sync_external_active_prompt(&session, agent_id, active_prompt);
        if changed {
            self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        }
        Ok(changed)
    }

    pub fn prompt_owner_submit_workflow_prompt(
        &mut self,
        session_id: &str,
        source_attachment_id: &str,
        target_agent_id: &str,
        workflow_run_id: &str,
        workflow_node_run_id: &str,
        prompt: impl Into<String>,
    ) -> Result<PromptSubmissionOutcome, DaemonError> {
        let (visible_user_prompt, hidden_system_context) =
            crate::prompt_transcript::split_workflow_prompt_for_hidden_context(prompt.into());
        let visible_user_prompt =
            crate::prompt_transcript::workflow_visible_prompt_text(&visible_user_prompt);
        let prompt = PromptQueueItem::new(
            self.sessions.reserve_prompt_id(),
            source_attachment_id,
            target_agent_id,
            visible_user_prompt,
            PromptStatus::Queued,
        )
        .with_hidden_system_context(hidden_system_context)
        .with_workflow_context(workflow_run_id, workflow_node_run_id);
        let outcome = self.prompt_owner_submit_prepared_prompt(session_id, prompt, false)?;
        if let PromptSubmissionOutcome::Started { prompt } = &outcome {
            let history_text = crate::prompt_transcript::workflow_prompt_history_text(prompt);
            self.spawn_user_prompt_history_append_with_prompt_id(
                session_id,
                prompt.source_attachment_id(),
                prompt.target_agent_id(),
                &history_text,
                prompt.attachments(),
                prompt.prompt_origin(),
                prompt.id(),
                prompt.created_at_ms(),
                prompt.workflow_run_id(),
                prompt.workflow_node_run_id(),
            )?;
        }
        Ok(outcome)
    }

    pub fn prompt_owner_remove_session(&mut self, session_id: &str) {
        self.prompt_state_owner.remove_session(session_id);
    }

    pub fn mirror_prompt_owner_agent_state(
        &mut self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<RuntimeSession, DaemonError> {
        let session = self.sessions.get_session(session_id)?;
        // A turn's removal reads and stores the queue under the same writes, so this append and
        // the removal's are each built from the owner's state when stored, in that order.
        let writes = self.prompt_state_owner.lock_prompt_state_writes();
        let (active_prompt, queued_prompts) =
            self.prompt_state_owner.state_parts(&session, agent_id);
        let session = self.sessions.mirror_agent_prompt_state(
            session_id,
            agent_id,
            active_prompt,
            queued_prompts,
        )?;
        if !self.sessions.is_ephemeral_session(session_id) {
            crate::durable_prompt_state::append_durable_prompt_state_event(
                &self.durable_state,
                &self.prompt_state_owner,
                &session,
                agent_id,
            )?;
        }
        drop(writes);
        self.provider_process_projection.invalidate();
        self.refresh_prompt_owner_session_projection(session_id)?;
        Ok(session)
    }

    fn refresh_prompt_owner_session_projection(&self, session_id: &str) -> Result<(), DaemonError> {
        let mut session = self.sessions.get_session(session_id)?;
        let agents = self.agents.get_session_agents(session_id);
        session.set_agents(agents);
        self.project_session_runtime_view(&mut session);
        self.update_session_projection(session);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::KernelSessionService;
    use crate::session::{CreateSessionRequest, PromptOrigin};

    #[test]
    fn external_active_prompt_sync_refreshes_projected_session_state() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .expect("session should create");
        let external_prompt = PromptQueueItem::external_observed_running(
            "codex",
            "thread-1",
            "user-1",
            agent.id(),
            "external prompt",
        );

        let changed = app
            .prompt_owner_sync_external_active_prompt(
                session.id(),
                agent.id(),
                Some(external_prompt),
            )
            .expect("external prompt should sync");

        assert!(changed);
        let projected = app
            .session_state_projection_store()
            .get(session.id())
            .expect("session projection should refresh");
        assert_eq!(projected.agents().len(), 1);
        let active_prompt = projected
            .active_prompt_for_agent(agent.id())
            .expect("external active prompt should be projected");
        assert_eq!(active_prompt.prompt_origin(), PromptOrigin::External);
        assert_eq!(active_prompt.prompt(), "external prompt");
        let activity = app
            .agent_runtime_projection_store()
            .get(agent.id())
            .expect("agent runtime projection should refresh");
        assert!(activity.active_prompt.is_some());
    }

    #[test]
    fn update_session_projection_projects_prompt_owner_when_session_mirror_is_stale() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .expect("session should create");
        let external_prompt = PromptQueueItem::external_observed_running(
            "codex",
            "thread-stale-projection",
            "user-stale-projection",
            agent.id(),
            "external prompt from prompt owner",
        );
        app.prompt_owner_sync_external_active_prompt(
            session.id(),
            agent.id(),
            Some(external_prompt),
        )
        .expect("external prompt should sync");
        app.sessions_mut()
            .mirror_agent_prompt_state(
                session.id(),
                agent.id(),
                None,
                std::collections::VecDeque::new(),
            )
            .expect("test drift should clear the session prompt mirror");
        let mut stale_session = app
            .sessions()
            .get_session(session.id())
            .expect("session should load");
        stale_session.set_agents(app.agents().get_session_agents(session.id()));
        assert!(
            stale_session.active_prompt_for_agent(agent.id()).is_none(),
            "stale input session should not expose the active prompt"
        );

        app.update_session_projection(stale_session);

        let projected = app
            .session_state_projection_store()
            .get(session.id())
            .expect("session projection should exist");
        let projected_prompt = projected
            .active_prompt_for_agent(agent.id())
            .expect("session projection should use prompt owner state");
        assert_eq!(projected_prompt.prompt_origin(), PromptOrigin::External);
        assert_eq!(
            projected_prompt.prompt(),
            "external prompt from prompt owner"
        );
        let activity = app
            .agent_runtime_projection_store()
            .get(agent.id())
            .expect("agent runtime projection should refresh");
        assert_eq!(
            activity
                .active_prompt
                .as_ref()
                .map(|prompt| prompt.prompt()),
            Some("external prompt from prompt owner")
        );
    }

    #[test]
    fn a02_room_admission_keeps_task_prompt_identity() {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .unwrap();
        let attachment = KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "task-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let id = app.sessions.reserve_prompt_id();
        let prompt = PromptQueueItem::new(
            &id,
            attachment.id(),
            agent.id(),
            "ordinary task",
            PromptStatus::Queued,
        );
        let outcome = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .unwrap();
        let PromptSubmissionOutcome::Started { prompt } = outcome else {
            panic!()
        };
        assert_eq!(prompt.id(), id);
        let mut previous = id;
        let mut queued_ids = Vec::new();
        for _ in 0..2 {
            let mut prepared = crate::app::KernelPreparedPromptSubmission {
                session_id: session.id().into(),
                prompt: PromptQueueItem::new(
                    "pending-draft:repeated",
                    attachment.id(),
                    agent.id(),
                    "next task",
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: false,
            };
            prepared
                .prepare_task_prompt_identity(|| app.sessions.reserve_prompt_id())
                .unwrap();
            let allocated = prepared.prompt.id().to_string();
            prepared
                .prepare_task_prompt_identity(|| panic!("allocated IDs must stay stable"))
                .unwrap();
            assert_ne!(allocated, previous);
            assert!(!allocated.starts_with("pending-draft:"));
            let outcome = app
                .prompt_owner_submit_prepared_prompt(session.id(), prepared.prompt, false)
                .unwrap();
            let PromptSubmissionOutcome::Queued { prompt } = outcome else {
                panic!()
            };
            assert_eq!(prompt.id(), allocated);
            queued_ids.push(allocated.clone());
            previous = allocated;
        }
        for queued_id in queued_ids {
            app.prompt_owner_complete_active_prompt_only(session.id(), agent.id())
                .unwrap();
            let promoted = app
                .prompt_owner_activate_next_queued_prompt_for_dispatch(
                    session.id(),
                    agent.id(),
                    Some(&queued_id),
                )
                .unwrap()
                .unwrap();
            assert_eq!(promoted.id(), queued_id);
        }
    }

    #[test]
    fn prompt_submission_refreshes_projected_prompt_timestamp() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .expect("session should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-1",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let prompt = PromptQueueItem::new(
            app.sessions.reserve_prompt_id(),
            attachment.id(),
            agent.id(),
            "projected prompt timestamp",
            PromptStatus::Queued,
        );

        app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("prompt should submit");

        let projected = app
            .session_state_projection_store()
            .get(session.id())
            .expect("session projection should refresh");
        assert!(projected.last_prompt_sent_at_ms().is_some());
        assert!(projected.active_prompt_for_agent(agent.id()).is_some());
        let projected_agent = projected
            .agents()
            .iter()
            .find(|projected_agent| projected_agent.id() == agent.id())
            .expect("projected session should include agent");
        assert!(projected_agent.last_prompt_sent_at_ms().is_some());
    }

    #[test]
    fn started_workflow_prompt_is_persisted_as_its_own_history_turn() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .expect("session should create");
        let rendered_prompt = "<workflow-handoff-payloads>\n[{\"message\":\"20\"}]\n</workflow-handoff-payloads>\n\n<node-level-prompt>\nsubtract 9\n</node-level-prompt>";

        app.prompt_owner_submit_workflow_prompt(
            session.id(),
            "workflow-run:run-1",
            agent.id(),
            "run-1",
            "node-run-2",
            rendered_prompt,
        )
        .expect("workflow prompt should submit");

        let entries = app
            .load_session_history_entries(&session, Some(agent.id()))
            .expect("workflow prompt history should load");
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].source_attachment_id.as_deref(),
            Some("workflow-run:run-1")
        );
        assert_eq!(entries[0].text.trim(), "[{\"message\":\"20\"}]");
        assert!(!entries[0].text.contains("node-level-prompt"));
        assert!(!entries[0].text.contains("subtract 9"));
    }
}

#[cfg(test)]
mod workflow_prompt_split_tests {
    use crate::prompt_transcript::split_workflow_prompt_for_hidden_context;

    #[test]
    fn tagged_workflow_components_split_visible_endpoint_from_hidden_context() {
        let prompt = "<endpoint-prompt>\nvisible\n</endpoint-prompt>\n\n<node-level-prompt>\nhidden\n</node-level-prompt>";

        let (visible, hidden) = split_workflow_prompt_for_hidden_context(prompt.to_string());

        assert_eq!(
            visible.trim(),
            "<endpoint-prompt>\nvisible\n</endpoint-prompt>"
        );
        assert_eq!(hidden, "<node-level-prompt>\nhidden\n</node-level-prompt>");
    }

    #[test]
    fn node_component_is_hidden_when_endpoint_prompt_is_empty() {
        let prompt = "<node-level-prompt>\nhidden\n</node-level-prompt>";

        let (visible, hidden) = split_workflow_prompt_for_hidden_context(prompt.to_string());

        assert!(visible.is_empty());
        assert_eq!(hidden, prompt);
    }

    #[test]
    fn legacy_workflow_heading_remains_compatible() {
        let prompt = "visible\n\nWorkflow-level prompt:\nhidden";

        let (visible, hidden) = split_workflow_prompt_for_hidden_context(prompt.to_string());

        assert_eq!(visible.trim(), "visible");
        assert_eq!(hidden, "Workflow-level prompt:\nhidden");
    }
}
