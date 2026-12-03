//! Local prompt cancellation state transitions.

use super::owned::OwnedPromptCancellation;
use super::*;

/// How the kernel itself ends an active prompt: a person cancelled it, or the
/// kernel restarted and could not resume it.
#[derive(Debug, Clone, Copy)]
pub(super) enum PromptEnding {
    Cancelled,
    InterruptedByRestart(&'static str),
    /// The turn ends as cancelled while its task, and a workflow node it runs, go on: a wait
    /// handed off at restart keeps its node live for the wake.
    HandedOff,
}

impl PromptEnding {
    pub(super) fn outcome(self) -> crate::provider::TurnOutcome {
        match self {
            Self::Cancelled | Self::HandedOff => crate::provider::TurnOutcome::cancelled(),
            Self::InterruptedByRestart(reason) => {
                crate::provider::TurnOutcome::interrupted_by_restart(reason)
            }
        }
    }
}

impl KernelRuntimeOwnedState {
    /// A workflow turn ends only once its step's outcome is durable. A person's Stop (a Cancelling
    /// turn the kernel did not mark) stops the step. A failed delivery fails it with the reason
    /// stored with the kernel's mark, so a retried settlement or restart recovery fails it the
    /// same way, or with the `delivery_failure` its caller ends the turn for. Every path that
    /// takes the turn off its agent asks here first; on an error the exact prompt stays with its
    /// claim, so whichever path runs next (a Stop, an abort, restart recovery) writes the same
    /// outcome.
    pub(super) fn settle_workflow_step_before_ending_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        expected_prompt_id: Option<&str>,
        delivery_failure: Option<&str>,
    ) -> Result<(), DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let Some(prompt) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .filter(|prompt| expected_prompt_id.is_none_or(|expected| prompt.id() == expected))
        else {
            return Ok(());
        };
        if prompt.status() == crate::session::PromptStatus::Cancelling
            && !prompt.cancelling_for_delivery_failure()
        {
            return self.workflow_cancel_prompt(session_id, &prompt);
        }
        let Some(reason) = prompt.delivery_failure_reason().or(delivery_failure) else {
            return Ok(());
        };
        self.workflow_fail_provider_prompt_without_queue_advance(
            session_id,
            &prompt,
            prompt.durable_delivery_provider_run_id(),
            reason,
        )
        .map(|_| ())
    }

    /// Ends the exact turn of a failed delivery whose settlement could not be written, as that
    /// settlement would have, by the stored mark: a person's Stop ends it as cancelled once its
    /// step's stop is written; otherwise it ends with the delivery's `failure` once its step
    /// failed with `reason`.
    pub(super) fn end_failed_delivery_turn_only(
        &self,
        session_id: &str,
        agent_id: &str,
        failure: Option<crate::provider::TurnOutcome>,
        reason: &str,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        self.settle_workflow_step_before_ending_turn(session_id, agent_id, None, Some(reason))?;
        let session = self.session_store.get_session(session_id)?;
        let stopped_by_person = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .is_some_and(|prompt| {
                prompt.status() == crate::session::PromptStatus::Cancelling
                    && !prompt.cancelling_for_delivery_failure()
            });
        self.end_active_prompt_only_for_provider_run(
            session_id,
            agent_id,
            None,
            failure.filter(|_| !stopped_by_person),
        )
    }

    pub(super) fn cancel_active_prompt_only(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        self.cancel_active_prompt_only_for_provider_run(session_id, agent_id, None)
    }

    pub(super) fn cancel_active_prompt_only_for_provider_run(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        self.end_active_prompt_only_for_provider_run(session_id, agent_id, provider_run_id, None)
    }

    /// Takes the active prompt whatever its status, once a Cancelling workflow turn's step
    /// outcome is durable. With a `failure` the turn settles as failed and keeps that reason;
    /// without one it settles as cancelled. A removal that cannot be written leaves the turn
    /// with its owner, so the caller's retry ends it. Once the removal is written it carries the
    /// turn's settlement: a later failure leaves that to `settle_ended_turn`, and a restart
    /// replays it.
    pub(super) fn end_active_prompt_only_for_provider_run(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
        failure: Option<crate::provider::TurnOutcome>,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        self.end_active_prompt_retiring_thread(
            session_id,
            agent_id,
            provider_run_id,
            failure,
            None,
            None,
        )
    }

    /// The same removal for a turn whose failure retires the provider thread it ran on: the turn
    /// is held with that thread until the thread is cleared from the agent and the turn's end is
    /// published, so a failure in between leaves both to the settlement's retry.
    pub(super) fn end_active_prompt_retiring_thread(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
        failure: Option<crate::provider::TurnOutcome>,
        failed_thread: Option<crate::durable_prompt_state::FailedProviderThread>,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        let agent = self.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        self.settle_workflow_step_before_ending_turn(session_id, agent_id, None, None)?;
        let session = self.session_store.get_session(session_id)?;
        let held = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        let mut cancelled = held.clone();
        cancelled.set_status(crate::session::PromptStatus::Cancelled);
        let ended_turn = crate::durable_prompt_state::EndedTurnSettlement {
            prompt: cancelled.clone(),
            provider_run_id: provider_run_id.map(str::to_string).or_else(|| {
                self.provider_store
                    .get_run_for_agent(session_id, agent_id)
                    .map(|run| run.id().to_string())
            }),
            failure,
            failed_thread,
            provider_termination,
        };
        let activity_mutation = self.begin_managed_activity_mutation();
        // Begun before the turn leaves its slot, so nothing starts in it until the removal commits
        // or rolls back. The removal's append (and any other written meanwhile) carries the turn;
        // it is held for its settlement only once that append commits.
        let removal = self
            .prompt_state_owner
            .begin_turn_removal(session_id, agent_id, ended_turn);
        // The queue is read under the writes a submission's mirror also takes, so a prompt
        // accepted meanwhile is in this append or in one stored after it, never dropped by it.
        let writes = self.prompt_state_owner.lock_prompt_state_writes();
        if self
            .prompt_state_owner
            .cancel_active_prompt_if_matches(&session, agent_id, held.id())
            .is_none()
        {
            return Err(DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            });
        }
        let (active_prompt, queued_prompts) =
            self.prompt_state_owner.state_parts(&session, agent_id);
        let (committed, finished) = match self.commit_prompt_owner_agent_state(
            session_id,
            agent_id,
            active_prompt,
            queued_prompts,
        ) {
            Ok(committed) => {
                removal.commit();
                drop(writes);
                committed
            }
            Err(error) => {
                drop(activity_mutation);
                // The removal is not durable: the turn goes back to its slot, ahead of any prompt
                // accepted meanwhile, so the caller's retry still finds it and settles it, and
                // nothing has announced its end yet.
                self.prompt_state_owner
                    .restore_removed_turn(&session, agent_id, held);
                let (active_prompt, queued_prompts) =
                    self.prompt_state_owner.state_parts(&session, agent_id);
                // Back on the Room before a checkpoint can read it.
                self.session_store.mirror_agent_prompt_state(
                    session_id,
                    agent_id,
                    active_prompt,
                    queued_prompts,
                )?;
                drop(writes);
                drop(removal);
                return Err(error);
            }
        };
        self.finish_prompt_owner_agent_state_commit(
            &committed,
            agent_id,
            finished,
            activity_mutation,
            true,
        )?;
        Ok(self
            .publish_ended_turn(session_id, agent_id, cancelled.id())?
            .map_or(cancelled, |ended_turn| ended_turn.prompt))
    }

    /// Finishes a turn whose removal is durable and whose settlement is not published yet (a
    /// failure after the removal's commit, or a restart): what that removal still had to do,
    /// then its outcome and completion, once. `None` when no such turn of `prompt_id` is held.
    pub(super) fn settle_ended_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<Option<crate::durable_prompt_state::EndedTurnSettlement>, DaemonError> {
        if self
            .prompt_state_owner
            .held_ended_turn(session_id, agent_id)
            .is_none_or(|ended_turn| ended_turn.prompt.id() != prompt_id)
        {
            return Ok(None);
        }
        let activity_mutation = self.begin_managed_activity_mutation();
        let session = self.session_store.get_session(session_id)?;
        let finished = session.active_prompt_for_agent(agent_id).is_none()
            && session
                .queued_prompts_for_agent(agent_id)
                .is_none_or(|queued| queued.is_empty());
        self.finish_prompt_owner_agent_state_commit(
            &session,
            agent_id,
            finished,
            activity_mutation,
            true,
        )?;
        let settled = self.publish_ended_turn(session_id, agent_id, prompt_id)?;
        if settled.is_some() {
            self.store_settled_prompt_state(session_id, agent_id, prompt_id);
        }
        Ok(settled)
    }

    /// A stored state written before the last exit carries the settlement of the turn it ended:
    /// one whose outcome history already holds is let go; any other goes to the settlement's retry
    /// (the reaper), which ends it as it would have, however long storage takes to recover. The
    /// agent's queue waits for it (`PromptStateOwner::holds_ended_turn`).
    pub(super) fn settle_ended_turns_after_restart(&self) {
        for (session_id, agent_id, ended_turn) in self.prompt_state_owner.held_ended_turns() {
            let prompt_id = ended_turn.prompt.id().to_string();
            if matches!(
                self.operational_history_store.load_prompt_settlement_event(
                    &session_id,
                    &agent_id,
                    &prompt_id,
                ),
                Ok(Some(_))
            ) {
                if self
                    .prompt_state_owner
                    .release_ended_turn(&session_id, &agent_id, &prompt_id)
                    .is_some()
                {
                    self.store_settled_prompt_state(&session_id, &agent_id, &prompt_id);
                }
                continue;
            }
            self.retry_held_turn_settlement(
                &session_id,
                &agent_id,
                &prompt_id,
                ended_turn.provider_run_id.as_deref().unwrap_or_default(),
                0,
            );
        }
    }

    /// Records the held ended turn's outcome and completion, unless history already holds it
    /// from an earlier attempt, then lets it go. The outcome is recorded only once the removal is
    /// durable; publish again so the idle state names the turn it ended.
    fn publish_ended_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<Option<crate::durable_prompt_state::EndedTurnSettlement>, DaemonError> {
        let Some(ended_turn) = self
            .prompt_state_owner
            .held_ended_turn(session_id, agent_id)
            .filter(|ended_turn| ended_turn.prompt.id() == prompt_id)
        else {
            return Ok(None);
        };
        if let Some(thread) = ended_turn.failed_thread.as_ref() {
            // Retired before the turn's end is announced, so no later turn resumes it.
            self.clear_provider_resume_state_for_identity(
                session_id,
                agent_id,
                &thread.provider,
                &thread.provider_session_id,
                ended_turn.provider_run_id.as_deref().unwrap_or_default(),
                "failed_provider_resume_state_cleared",
            )?;
        }
        if self
            .operational_history_store
            .load_prompt_settlement_event(session_id, agent_id, prompt_id)?
            .is_none()
        {
            let written = match ended_turn.failure.clone() {
                Some(failure) => self.record_failed_prompt_settlement(
                    session_id,
                    agent_id,
                    &ended_turn.prompt,
                    ended_turn.provider_run_id.as_deref(),
                    failure,
                    ended_turn.provider_termination.clone(),
                ),
                None => self.record_cancelled_prompt_settlement(
                    session_id,
                    agent_id,
                    &ended_turn.prompt,
                    ended_turn.provider_run_id.as_deref(),
                ),
            }?;
            if written == crate::history::PromptSettlementWrite::Skipped {
                // With history capture off no turn's outcome survives a restart. The durable
                // removal alone keeps the turn from running again, so it is let go all the same.
                crate::logging::debug_with_fields(
                    "daemon.history",
                    "history capture is off; an ended turn's outcome is not stored",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "prompt_id": prompt_id,
                    }),
                );
            }
        }
        // Only one caller gets it, so its queue is promoted once.
        let Some(ended_turn) = self
            .prompt_state_owner
            .release_ended_turn(session_id, agent_id, prompt_id)
        else {
            return Ok(None);
        };
        let _ = self.session_snapshot(session_id);
        Ok(Some(ended_turn))
    }

    /// The record that ends a settled turn for replay: the agent's state stored without it.
    /// Should this write fail, the next state written ends it, or the next start, which finds its
    /// outcome in history.
    fn store_settled_prompt_state(&self, session_id: &str, agent_id: &str, prompt_id: &str) {
        if let Err(error) = self
            .session_store
            .get_session(session_id)
            .and_then(|session| self.persist_prompt_session_state(&session, agent_id))
        {
            crate::logging::warn_with_fields(
                "durable_state.recovery",
                "could not store a settled turn's prompt state",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "prompt_id": prompt_id,
                    "error": error.to_string(),
                }),
            );
        }
    }

    pub(super) fn finalize_local_prompt_cancellation_with_queued_advance(
        &self,
        session_id: &str,
        agent_id: &str,
        expected_prompt_id: &str,
        provider_run_id: Option<&str>,
    ) -> Result<OwnedPromptCancellation, DaemonError> {
        self.finalize_local_prompt_ending(
            session_id,
            agent_id,
            expected_prompt_id,
            provider_run_id,
            PromptEnding::Cancelled,
        )
    }

    /// Like the cancellation above, but the queue head stays queued for a caller that starts it
    /// on the run its kind needs (`start_queue_head_after_cancellation`).
    pub(super) fn finalize_local_prompt_cancellation_deferring_queue_head(
        &self,
        session_id: &str,
        agent_id: &str,
        expected_prompt_id: &str,
        provider_run_id: Option<&str>,
    ) -> Result<OwnedPromptCancellation, DaemonError> {
        self.finalize_local_prompt_ending_with_queue(
            session_id,
            agent_id,
            expected_prompt_id,
            provider_run_id,
            PromptEnding::Cancelled,
            false,
        )
    }

    pub(super) fn finalize_local_prompt_ending(
        &self,
        session_id: &str,
        agent_id: &str,
        expected_prompt_id: &str,
        provider_run_id: Option<&str>,
        ending: PromptEnding,
    ) -> Result<OwnedPromptCancellation, DaemonError> {
        self.finalize_local_prompt_ending_with_queue(
            session_id,
            agent_id,
            expected_prompt_id,
            provider_run_id,
            ending,
            true,
        )
    }

    fn finalize_local_prompt_ending_with_queue(
        &self,
        session_id: &str,
        agent_id: &str,
        expected_prompt_id: &str,
        provider_run_id: Option<&str>,
        ending: PromptEnding,
        advance_queue: bool,
    ) -> Result<OwnedPromptCancellation, DaemonError> {
        let agent = self.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        if !matches!(ending, PromptEnding::HandedOff) {
            self.settle_workflow_step_before_ending_turn(
                session_id,
                agent_id,
                Some(expected_prompt_id),
                None,
            )?;
        }
        // MP-08/MP-10/MP-11: Resume must not observe an empty owner until the
        // interrupted invocation's claim and activity have also settled.
        let activity_mutation = self.begin_managed_activity_mutation();
        let session = self.session_store.get_session(session_id)?;
        let prompt = self
            .prompt_state_owner
            .finalize_active_prompt_cancellation_if_matches(
                &session,
                agent_id,
                Some(expected_prompt_id),
            )
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        let cancellation_provider_run_id = provider_run_id.map(str::to_string).or_else(|| {
            self.provider_store
                .get_run_for_agent(session_id, agent_id)
                .map(|run| run.id().to_string())
        });
        // Logged where it failed; this ending holds no record to retry from.
        let _ = self.record_prompt_ending_settlement(
            session_id,
            agent_id,
            &prompt,
            cancellation_provider_run_id.as_deref(),
            ending,
        );
        if matches!(ending, PromptEnding::InterruptedByRestart(_)) {
            self.agent_store
                .set_agent_state(agent_id, crate::agent::AgentState::Error)?;
        }
        if let Some(substitute_run) = cancellation_provider_run_id
            .as_deref()
            .and_then(|provider_run_id| self.provider_store.get_run(provider_run_id).ok())
            .filter(|run| {
                prompt.workflow_run_id().is_none()
                    && run
                        .turn_substitute()
                        .is_some_and(|turn| turn.prompt_id == prompt.id())
            })
        {
            // The configured profile never saw this turn; its next turn gets it.
            self.prepare_turn_substitute_return_handoff(&substitute_run);
        }
        let released_workflow_claim =
            match (prompt.workflow_run_id(), prompt.workflow_node_run_id()) {
                (Some(workflow_run_id), Some(workflow_node_run_id)) => self
                    .release_workflow_node_workspace_claim(
                        session_id,
                        workflow_run_id,
                        workflow_node_run_id,
                    ),
                _ => false,
            };
        let (active_prompt, queued_prompts) =
            self.prompt_state_owner.state_parts(&session, agent_id);
        let mirrored = self.session_store.mirror_agent_prompt_state(
            session_id,
            agent_id,
            active_prompt,
            queued_prompts,
        )?;
        self.persist_prompt_session_state(&mirrored, agent_id)?;
        let released_provider_claim =
            if let Some(provider_run_id) = cancellation_provider_run_id.as_deref() {
                self.clear_prompt_activity_at_with_activity_mutation(
                    provider_run_id,
                    None,
                    activity_mutation,
                )
            } else {
                activity_mutation.record();
                false
            };
        let released_claim = released_provider_claim || released_workflow_claim;
        self.withdraw_stale_agent_interactions();
        self.provider_process_projection.invalidate();
        let _ = self.session_snapshot(session_id)?;
        let current_session = self.session_store.get_session(session_id)?;
        let agent = if self.apply_agent_profile_after_turn(&current_session, agent_id)? {
            self.agent_store.get_agent(agent_id)?
        } else {
            agent
        };
        let hold_queued_prompts = current_session
            .metaagent_task(agent_id)
            .is_some_and(|task| task.status() == crate::session::MetaagentTaskStatus::Paused)
            && self
                .prompt_state_owner
                .peek_next_queued_prompt(&current_session, agent_id)
                .is_some_and(|prompt| {
                    prompt.prompt()
                        == crate::scheduler::prompt_injection::METAAGENT_EVENT_VISIBLE_PROMPT
                });
        let provider_account_available = if self
            .prompt_state_owner
            .peek_next_queued_prompt(&current_session, agent_id)
            .is_none()
        {
            true
        } else {
            self.provider_account_allows_queued_prompt_advance(
                session_id,
                &agent,
                "advance queued prompt after cancellation",
            )
        };
        let queue_head_promotable = provider_account_available
            && !hold_queued_prompts
            && self
                .prompt_state_owner
                .active_prompt_for_agent(&self.session_store.get_session(session_id)?, agent_id)
                .is_none();
        let _promotion = if advance_queue && queue_head_promotable {
            self.prompt_state_owner.try_claim_idle_queue_promotion(
                &self.session_store.get_session(session_id)?,
                agent_id,
            )
        } else {
            None
        };
        let started_next = if _promotion.is_some() {
            let next_prompt = self
                .prompt_state_owner
                .peek_next_queued_prompt(&self.session_store.get_session(session_id)?, agent_id);
            if let (Some(provider_run_id), Some(next_prompt)) = (
                cancellation_provider_run_id.as_deref(),
                next_prompt.as_ref(),
            ) {
                // The async caller may have inspected a different head. Defer the
                // exact workflow turn we would activate until its provider is prepared.
                if self.hold_queued_provider_turn(&session, agent_id, next_prompt)?
                    || next_prompt.workflow_run_id().is_some()
                    || crate::scheduler::runtime::is_workflow_prompt_attachment(
                        next_prompt.source_attachment_id(),
                    )
                {
                    return Ok(OwnedPromptCancellation {
                        cancellation: crate::session::PromptCancellation {
                            prompt,
                            started_next: None,
                        },
                        released_claim,
                        dispatch: None,
                        queue_head_deferred: true,
                    });
                }
                let provider_run =
                    self.ensure_provider_run_in_session(session_id, provider_run_id)?;
                // The next turn has to select a provider after a deferred settings change.
                if provider_run.state() == crate::provider::ProviderRunState::Running
                    && !(provider_run.settings_stale()
                        && provider_run.client_interface().is_chariox())
                {
                    if let Ok(_admission) = self.begin_managed_activity_admission() {
                        let acquired_workflow_claim = match self
                            .ensure_workflow_prompt_workspace_claim(session_id, next_prompt)
                        {
                            Ok(acquired) => acquired,
                            Err(DaemonError::WorkspaceClaimConflict { .. }) => None,
                            Err(error) => return Err(error),
                        };
                        if next_prompt.workflow_run_id().is_some()
                            && acquired_workflow_claim.is_none()
                        {
                            return Ok(OwnedPromptCancellation {
                                cancellation: crate::session::PromptCancellation {
                                    prompt,
                                    started_next: None,
                                },
                                released_claim,
                                dispatch: None,
                                queue_head_deferred: false,
                            });
                        }
                        let activity_mutation = self.begin_managed_activity_mutation();
                        let started_next = self
                            .prompt_state_owner
                            .activate_next_queued_prompt_for_dispatch(
                                &self.session_store.get_session(session_id)?,
                                agent_id,
                                Some(next_prompt.id()),
                            )?;
                        if let Some(started_next) = started_next.as_ref() {
                            let (active_prompt, queued_prompts) =
                                self.prompt_state_owner.state_parts(&session, agent_id);
                            self.mirror_prompt_owner_agent_state_with_activity_mutation(
                                session_id,
                                agent_id,
                                active_prompt,
                                queued_prompts,
                                activity_mutation,
                            )?;
                            let source_attachment_id = self.promoted_prompt_source_attachment_id(
                                session_id,
                                started_next.source_attachment_id(),
                            )?;
                            let prompt_sent_at_ms = self.record_started_user_prompt(
                                session_id,
                                &source_attachment_id,
                                started_next,
                            )?;
                            self.echo_promoted_queued_prompt_to_attachments(
                                session_id,
                                provider_run_id,
                                started_next.id(),
                                &source_attachment_id,
                                started_next.prompt(),
                                started_next.attachments(),
                            );
                            self.capture_git_turn_snapshot_for_started_prompt(
                                &session,
                                agent_id,
                                &provider_run,
                                started_next,
                                Some(prompt_sent_at_ms),
                            );
                        } else if acquired_workflow_claim == Some(true) {
                            self.release_workflow_node_workspace_claim(
                                session_id,
                                next_prompt.workflow_run_id().unwrap_or_default(),
                                next_prompt.workflow_node_run_id().unwrap_or_default(),
                            );
                        }
                        started_next
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        if let Some(started_next) = started_next.as_ref() {
            self.workflow_mark_prompt_started(session_id, started_next)?;
        }
        let (active_prompt, queued_prompts) = self
            .prompt_state_owner
            .state_parts(&self.session_store.get_session(session_id)?, agent_id);
        self.mirror_prompt_owner_agent_state(session_id, agent_id, active_prompt, queued_prompts)?;
        if started_next.is_none() {
            self.sync_focused_provider_run_if_idle(session_id)?;
        }
        let dispatch = if let (Some(provider_run_id), Some(started_next)) = (
            cancellation_provider_run_id.as_deref(),
            started_next.as_ref(),
        ) {
            self.ensure_provider_run_in_session(session_id, provider_run_id)?;
            let source_attachment_id = self.promoted_prompt_source_attachment_id(
                session_id,
                started_next.source_attachment_id(),
            )?;
            // Every promoted turn enters the shared dispatcher, including its
            // handoff brief, ownership and profile checks.
            Some(crate::app::KernelPromptDispatch {
                session_id: session_id.to_string(),
                provider_run_id: provider_run_id.to_string(),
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
                external_provider_turn_id: started_next
                    .external_provider_turn_id()
                    .map(str::to_string),
                steering: false,
            })
        } else {
            None
        };
        let _ = self.session_snapshot(session_id)?;
        let queue_head_deferred = started_next.is_none()
            && queue_head_promotable
            && self
                .prompt_state_owner
                .peek_next_queued_prompt(&self.session_store.get_session(session_id)?, agent_id)
                .is_some();
        Ok(OwnedPromptCancellation {
            cancellation: crate::session::PromptCancellation {
                prompt,
                started_next,
            },
            released_claim,
            dispatch,
            queue_head_deferred,
        })
    }

    pub(super) fn record_cancelled_prompt_settlement(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        provider_run_id: Option<&str>,
    ) -> Result<crate::history::PromptSettlementWrite, DaemonError> {
        self.record_prompt_ending_settlement(
            session_id,
            agent_id,
            prompt,
            provider_run_id,
            PromptEnding::Cancelled,
        )
    }

    fn record_prompt_ending_settlement(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        provider_run_id: Option<&str>,
        ending: PromptEnding,
    ) -> Result<crate::history::PromptSettlementWrite, DaemonError> {
        // The kernel's failed-delivery mark ends its turn with that failure, as it failed the
        // step, whichever path (a later Stop, restart recovery) finalizes it.
        if let Some(reason) = prompt
            .delivery_failure_reason()
            .filter(|_| !matches!(ending, PromptEnding::HandedOff))
        {
            let provider = self
                .agent_store
                .get_agent(agent_id)
                .map(|agent| agent.provider().to_string())
                .unwrap_or_default();
            let failure = crate::provider::TurnOutcome::classify(
                crate::provider::adapter_key_for_provider(&provider),
                &self.scrub_room_provider_diagnostic(session_id, reason.to_string()),
            );
            return self.record_failed_prompt_settlement(
                session_id,
                agent_id,
                prompt,
                provider_run_id,
                failure,
                None,
            );
        }
        let (status, failure) = match ending {
            PromptEnding::Cancelled | PromptEnding::HandedOff => (
                crate::git_observer::CompletedTurnSettlementStatus::Cancelled,
                None,
            ),
            PromptEnding::InterruptedByRestart(_) => (
                crate::git_observer::CompletedTurnSettlementStatus::Failed,
                Some(ending.outcome()),
            ),
        };
        self.record_prompt_settlement(
            session_id,
            agent_id,
            prompt,
            provider_run_id,
            status,
            failure,
            None,
        )
    }

    /// A prompt the kernel could not deliver ends as a failed turn that says why,
    /// not as a cancelled one with no reason.
    pub(super) fn record_failed_prompt_settlement(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        provider_run_id: Option<&str>,
        failure: crate::provider::TurnOutcome,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
    ) -> Result<crate::history::PromptSettlementWrite, DaemonError> {
        self.record_prompt_settlement(
            session_id,
            agent_id,
            prompt,
            provider_run_id,
            crate::git_observer::CompletedTurnSettlementStatus::Failed,
            Some(failure),
            provider_termination,
        )
    }

    fn record_prompt_settlement(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        provider_run_id: Option<&str>,
        status: crate::git_observer::CompletedTurnSettlementStatus,
        failure: Option<crate::provider::TurnOutcome>,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
    ) -> Result<crate::history::PromptSettlementWrite, DaemonError> {
        if let Some(run) = provider_run_id.and_then(|id| self.provider_store.get_run(id).ok()) {
            crate::app::clear_claude_context_delivery_for_settled_prompt(&run, prompt.id());
        }
        let settled_at_ms = crate::session::unix_epoch_ms();
        if let Some(provider_run_id) =
            provider_run_id.filter(|run_id| !self.prompt_completion_recorded(run_id))
        {
            // An acknowledged abort need not produce provider output. Publish
            // settlement through the same completion stream drained by home.
            self.record_assistant_message_completion(
                session_id,
                provider_run_id,
                self.attachment_store
                    .list_session_attachment_ids(session_id),
                &format!("prompt-complete:{}", prompt.id()),
                settled_at_ms,
            );
            self.mark_prompt_completion_recorded(provider_run_id);
        }
        let archive_enabled = self
            .config_projection
            .snapshot()
            .user_config
            .history
            .archive
            .mode
            == crate::config::HistoryArchiveMode::External;
        // Acknowledged: a held turn is let go only once history stored its outcome.
        let written = match self.operational_history_store.append_prompt_settlement(
            archive_enabled,
            session_id,
            agent_id,
            prompt.id(),
            provider_run_id,
            settled_at_ms,
            status.as_str(),
            failure.as_ref(),
        ) {
            Ok(written) => written,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.history",
                    "failed to persist prompt settlement history event",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "prompt_id": prompt.id(),
                        "error": error.to_string(),
                    }),
                );
                return Err(error);
            }
        };
        self.completed_git_turn_snapshots
            .record_prompt_settlement_with_termination(
                session_id,
                agent_id,
                provider_run_id.unwrap_or("provider-run-cancelled"),
                prompt,
                settled_at_ms,
                Some(prompt.created_at_ms()),
                status,
                provider_termination,
                failure,
            );
        Ok(written)
    }

    #[cfg(test)]
    pub(super) fn cancel_local_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        self.cancel_local_prompt_if_matches(session_id, target_agent_id, attachment_id, None)
    }

    pub(super) fn cancel_local_prompt_if_matches(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected: Option<&str>,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        if expected.is_none()
            && !crate::scheduler::runtime::is_workflow_prompt_attachment(attachment_id)
        {
            let _ = self.ensure_attachment_in_session(session_id, attachment_id)?;
        }
        let target_agent = self.agent_store.get_agent(target_agent_id)?;
        if target_agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: target_agent_id.to_string(),
            });
        }
        if target_agent.remote_execution().is_some() {
            return Ok(None);
        }
        let session = self.session_store.get_session(session_id)?;
        let active_prompt = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, target_agent_id)
            .filter(|prompt| {
                expected
                    .is_none_or(|id| prompt.id() == id || prompt.pending_prompt_id() == Some(id))
            })
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        if expected.is_some_and(|expected| active_prompt.id() != expected) {
            return Err(DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            });
        }
        let provider_run = self
            .provider_run_projection
            .get_for_agent(session_id, target_agent_id)
            .or_else(|| {
                self.provider_store
                    .get_run_for_agent(session_id, target_agent_id)
            })
            .ok_or_else(|| DaemonError::NoActiveProviderRun {
                session_id: session_id.to_string(),
            })?;
        let provider_run = self.ensure_provider_run_in_session(session_id, provider_run.id())?;

        if active_prompt.status() == crate::session::PromptStatus::Cancelling {
            self.note_turn_cancel(
                session_id,
                target_agent_id,
                active_prompt.id(),
                attachment_id,
                false,
            );
            let session = self.session_snapshot(session_id)?;
            return Ok(Some(crate::app::KernelPromptCancellation {
                cancellation: crate::session::PromptCancellation {
                    prompt: active_prompt,
                    started_next: None,
                },
                session,
                dispatch: None,
            }));
        }

        let pty_input = if active_prompt.delivery_pending() {
            crate::app::claude_native_pending_prompt_cancel_input(&provider_run, active_prompt.id())
        } else {
            b"\x03"
        };
        let prompt = self
            .prompt_state_owner
            .begin_cancelling_prompt_if_matches(&session, target_agent_id, expected)
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        self.note_turn_cancel(
            session_id,
            target_agent_id,
            prompt.id(),
            attachment_id,
            true,
        );
        let (active_prompt, queued_prompts) = self
            .prompt_state_owner
            .state_parts(&session, target_agent_id);
        self.mirror_prompt_owner_agent_state(
            session_id,
            target_agent_id,
            active_prompt,
            queued_prompts,
        )?;
        self.note_prompt_settlement_requested(provider_run.id());
        let recipients = self.other_attachment_ids(session_id, attachment_id);
        self.record_notice(
            session_id,
            Some(provider_run.id()),
            recipients,
            format!(
                "Attachment `{}` requested cancellation of active prompt `{}` on provider run `{}`.",
                attachment_id,
                prompt.id(),
                provider_run.id()
            ),
        );
        let session = self.session_snapshot(session_id)?;

        let prompt_id = prompt.id().to_string();
        Ok(Some(crate::app::KernelPromptCancellation {
            cancellation: crate::session::PromptCancellation {
                prompt,
                started_next: None,
            },
            session,
            dispatch: Some(crate::app::KernelPromptAbortDispatch {
                session_id: session_id.to_string(),
                provider_run_id: provider_run.id().to_string(),
                prompt_id,
                source_attachment_id: attachment_id.to_string(),
                pty_input,
            }),
        }))
    }
}

impl KernelRuntimeState {
    pub(super) async fn cancel_local_prompt_without_provider(
        &self,
        session_id: &str,
        target_agent_id: &str,
        prompt_id: &str,
        initiator: crate::durable_state::agent_lifecycle::CancelInitiator,
    ) -> Result<crate::app::KernelPromptCancellation, DaemonError> {
        let owned = &self.owned;
        // A pending launch or an ended run has no provider to abort.
        // Fence the exact turn before settling it; an old dispatch
        // must not write it or a delayed Stop reach its successor.
        let session = owned.session_store.get_session(session_id)?;
        let prompt = owned
            .prompt_state_owner
            .begin_cancelling_prompt_if_matches(&session, target_agent_id, Some(prompt_id))
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.into(),
            })?;
        // The Stop is written before its task is cancelled: a restart in between finds the turn
        // Cancelling by its person and finishes the stop, not a settled task to hand off.
        let (active_prompt, queued_prompts) = owned
            .prompt_state_owner
            .state_parts(&session, target_agent_id);
        owned.mirror_prompt_owner_agent_state(
            session_id,
            target_agent_id,
            active_prompt,
            queued_prompts,
        )?;
        use crate::durable_state::agent_lifecycle::Outcome;
        let mut provider_run_id = prompt
            .durable_delivery_provider_run_id()
            .map(str::to_string);
        let settlement = if let Some(task) =
            owned
                .durable_state_store
                .agent_turn_task(session_id, target_agent_id, prompt_id)?
        {
            if provider_run_id.is_none() {
                provider_run_id = task.provider_run_id.clone();
            }
            if let Some(run) = provider_run_id.as_deref() {
                owned
                    .private_work_results
                    .discard(session_id, target_agent_id, prompt_id, run);
            }
            let Outcome::Task(task) =
                owned
                    .durable_state_store
                    .agent_lifecycle(initiator.cancel_task(
                        task.task_id,
                        session.owner_user_id().into(),
                        task.revision,
                    ))?
            else {
                unreachable!()
            };
            Some((task, false))
        } else {
            None
        };
        let cancellation = owned.finalize_local_prompt_cancellation_deferring_queue_head(
            session_id,
            target_agent_id,
            prompt_id,
            provider_run_id.as_deref(),
        )?;
        let response = cancellation.cancellation.clone();
        // A workflow cancel stops its prompts here while it holds every run lane in the
        // Room; the task's owned work takes them again, so it is finished outside.
        if let Some(settlement) = settlement {
            self.spawn_workflow_prompt_dispatches(WorkflowPromptDispatches {
                stopped_task_settlements: vec![(settlement, prompt.clone())],
                ..Default::default()
            });
        }
        self.start_queue_head_after_cancellation(session_id, target_agent_id, cancellation)
            .await;
        Ok(crate::app::KernelPromptCancellation {
            cancellation: response,
            session: owned.session_snapshot(session_id)?,
            dispatch: None,
        })
    }
}
