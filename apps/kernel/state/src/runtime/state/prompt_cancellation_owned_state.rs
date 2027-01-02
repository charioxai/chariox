// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Local prompt cancellation state transitions.

use super::owned::OwnedPromptCancellation;
use super::*;

/// How the kernel itself ends an active prompt: a person cancelled it, or the
/// kernel restarted and could not resume it.
#[derive(Debug, Clone, Copy)]
pub enum PromptEnding {
    Cancelled,
    InterruptedByRestart(&'static str),
    /// The turn ends as cancelled while its task, and a workflow node it runs, go on: a wait
    /// handed off at restart keeps its node live for the wake.
    HandedOff,
}

impl PromptEnding {
    pub fn outcome(self) -> crate::provider::TurnOutcome {
        match self {
            Self::Cancelled | Self::HandedOff => crate::provider::TurnOutcome::cancelled(),
            Self::InterruptedByRestart(reason) => {
                crate::provider::TurnOutcome::interrupted_by_restart(reason)
            }
        }
    }
}

/// What ends a turn, as its removal stores it (`KernelRuntimeOwnedState::end_turn`).
#[derive(Debug, Default)]
pub struct TurnEnding {
    pub provider_run_id: Option<String>,
    /// The turn ends failed with this outcome; without one it ends cancelled.
    pub failure: Option<crate::provider::TurnOutcome>,
    /// What fails the turn's workflow step when neither a person's Stop nor the kernel's
    /// delivery-failure mark decides its end.
    pub step_failure: Option<String>,
    /// The step goes on: a wait handed off at restart keeps its node live for the wake.
    pub keeps_step: bool,
    /// The provider thread the failure retires.
    pub failed_thread: Option<crate::durable_prompt_state::FailedProviderThread>,
    pub provider_termination: Option<crate::provider::ProviderRunTermination>,
}

impl TurnEnding {
    /// How the turn's end ends its workflow step. A person's Stop (a Cancelling turn the kernel
    /// did not mark) stops it; the kernel's failed-delivery mark fails it with the mark's reason;
    /// otherwise the ending's `step_failure` fails it.
    fn workflow_step(
        &self,
        prompt: &crate::session::PromptQueueItem,
    ) -> Option<crate::durable_prompt_state::EndedWorkflowStep> {
        if self.keeps_step
            || prompt.workflow_run_id().is_none()
            || prompt.workflow_node_run_id().is_none()
        {
            return None;
        }
        if prompt.status() == crate::session::PromptStatus::Cancelling
            && !prompt.cancelling_for_delivery_failure()
        {
            return Some(crate::durable_prompt_state::EndedWorkflowStep::Stopped);
        }
        prompt
            .delivery_failure_reason()
            .map(str::to_string)
            .or_else(|| self.step_failure.clone())
            .map(|reason| crate::durable_prompt_state::EndedWorkflowStep::Failed { reason })
    }
}

impl KernelRuntimeOwnedState {
    #[cfg(any(test, feature = "test-support"))]
    pub fn cancel_active_prompt_only(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        self.end_active_prompt_only_for_provider_run(session_id, agent_id, None, None)
    }

    /// Ends the active turn whatever its status: failed with `failure`, else cancelled.
    #[cfg(any(test, feature = "test-support"))]
    pub fn end_active_prompt_only_for_provider_run(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
        failure: Option<crate::provider::TurnOutcome>,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        self.end_turn(
            session_id,
            agent_id,
            None,
            crate::runtime::prompt_state::TurnTake::Any,
            TurnEnding {
                provider_run_id: provider_run_id.map(str::to_string),
                failure,
                ..TurnEnding::default()
            },
        )
    }

    /// The one transition that ends a turn. Its removal's append is the single commit point and
    /// carries everything the rest needs: the turn, its outcome, its workflow step's end, the
    /// thread it retires and its provider's ending. Until that append commits nothing else sees
    /// the record, only the fenced slot; a rejected append puts the turn back and announces
    /// nothing. After it commits, `publish_ended_turn` finishes the rest from the record; a
    /// failure there, or a restart, leaves the same record to the settlement's retry.
    pub fn end_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: Option<&str>,
        take: crate::runtime::prompt_state::TurnTake,
        ending: TurnEnding,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        let removing = self.begin_managed_activity_mutation();
        let (committed, finished, ended_turn) =
            self.remove_turn(session_id, agent_id, prompt_id, take, ending)?;
        removing.record();
        // The step's end comes first after the commit, so nothing the turn's end does later
        // holds its workflow up; `publish_ended_turn` repeats it as a no-op.
        let finished_turn = self
            .end_ended_workflow_step(session_id, agent_id, &ended_turn)
            .and_then(|()| {
                self.finish_prompt_owner_agent_state_commit(
                    &committed,
                    agent_id,
                    finished,
                    self.begin_managed_activity_mutation(),
                    true,
                )
            })
            .and_then(|()| self.publish_ended_turn(session_id, agent_id, ended_turn.prompt.id()));
        if let Err(error) = finished_turn {
            // The turn is held with its record: the settlement's retry finishes it.
            self.retry_held_turn_settlement(
                session_id,
                agent_id,
                ended_turn.prompt.id(),
                ended_turn.provider_run_id.as_deref().unwrap_or_default(),
                0,
            );
            return Err(error);
        }
        Ok(ended_turn.prompt)
    }

    /// Ends a turn that was just admitted without touching operational history, releasing its
    /// `held_ended_turn` immediately so subsequent prompts or Resume are not held up by a stalled
    /// history disk while the caller records its settlement asynchronously.
    pub fn end_turn_without_history_publish(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: Option<&str>,
        take: crate::runtime::prompt_state::TurnTake,
        ending: TurnEnding,
    ) -> Result<crate::durable_prompt_state::EndedTurnSettlement, DaemonError> {
        let removing = self.begin_managed_activity_mutation();
        let (committed, finished, ended_turn) =
            self.remove_turn(session_id, agent_id, prompt_id, take, ending)?;
        removing.record();
        self.end_ended_workflow_step(session_id, agent_id, &ended_turn)?;
        self.finish_prompt_owner_agent_state_commit(
            &committed,
            agent_id,
            finished,
            self.begin_managed_activity_mutation(),
            true,
        )?;
        let _ = self.prompt_state_owner.release_ended_turn(
            session_id,
            agent_id,
            ended_turn.prompt.id(),
        );
        self.store_settled_prompt_state(session_id, agent_id, ended_turn.prompt.id());
        Ok(ended_turn)
    }

    /// Ends the workflow step the ended turn's record names, as the record says, then the step's
    /// blocked task. Done again it changes nothing: a step already stopped or failed only has its
    /// claim released, and an ended task is no longer blocked.
    fn end_ended_workflow_step(
        &self,
        session_id: &str,
        agent_id: &str,
        ended_turn: &crate::durable_prompt_state::EndedTurnSettlement,
    ) -> Result<(), DaemonError> {
        if ended_turn.workflow_step.is_none() {
            if ended_turn.prompt.workflow_run_id().is_some() {
                self.archive_and_publish_terminal_workflow_runs(session_id)?;
            }
            return Ok(());
        }
        // Only an ended run leaves the Room (for the archive): its step's end is already written.
        let run_archived = ended_turn
            .prompt
            .workflow_run_id()
            .is_some_and(|workflow_run_id| {
                self.session_store
                    .read()
                    .resolve_workflow_run_ref(session_id, workflow_run_id)
                    .is_err()
            });
        if !run_archived {
            match &ended_turn.workflow_step {
                Some(crate::durable_prompt_state::EndedWorkflowStep::Stopped) => {
                    self.workflow_cancel_prompt(session_id, &ended_turn.prompt)?
                }
                Some(crate::durable_prompt_state::EndedWorkflowStep::Failed { reason }) => {
                    self.workflow_fail_provider_prompt_without_queue_advance(
                        session_id,
                        &ended_turn.prompt,
                        ended_turn.provider_run_id.as_deref(),
                        reason,
                    )?;
                }
                None => {}
            }
        }
        // Once the turn is off the Room no blocked-task sweep finds its step, so the task ends here.
        self.end_blocked_task_of_ended_step(session_id, agent_id, ended_turn.prompt.id())
    }

    /// `end_turn`'s commit: the turn's removal and its record in one append, then the Room.
    /// Returns the Room, whether the agent's prompt work finished, and the held record.
    fn remove_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: Option<&str>,
        take: crate::runtime::prompt_state::TurnTake,
        ending: TurnEnding,
    ) -> Result<
        (
            crate::session::RuntimeSession,
            bool,
            crate::durable_prompt_state::EndedTurnSettlement,
        ),
        DaemonError,
    > {
        let agent = self.agent_store.get_agent(agent_id)?;
        if agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        let session = self.session_store.get_session(session_id)?;
        let provider_run_id = ending.provider_run_id.clone().or_else(|| {
            self.provider_store
                .get_run_for_agent(session_id, agent_id)
                .map(|run| run.id().to_string())
        });
        let removal = self
            .prompt_state_owner
            .begin_turn_removal(&session, agent_id, prompt_id, take, |taken| {
                let mut prompt = taken.clone();
                prompt.set_status(crate::session::PromptStatus::Cancelled);
                crate::durable_prompt_state::EndedTurnSettlement {
                    prompt,
                    provider_run_id,
                    workflow_step: ending.workflow_step(taken),
                    failure: ending.failure,
                    failed_thread: ending.failed_thread,
                    provider_termination: ending.provider_termination,
                }
            })
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        // The Room changes only after the append commits, so a rejected append leaves nothing to
        // undo there.
        self.session_store
            .note_session_activity(session_id, crate::session::unix_epoch_ms())?;
        let stored = self.session_store.get_session(session_id)?;
        crate::durable_prompt_state::append_prompt_state_payload(
            &self.durable_state_store,
            removal.payload(&stored),
        )?;
        let (active_prompt, queued_prompts) = removal.parts();
        let finished = active_prompt.is_none() && queued_prompts.is_empty();
        // On the Room before the removal lets checkpoints in, so none reads the held turn with
        // the turn still on the Room.
        let mirrored = self.session_store.mirror_agent_prompt_state(
            session_id,
            agent_id,
            active_prompt,
            queued_prompts,
        );
        let ended_turn = removal.commit();
        match mirrored {
            Ok(room) => Ok((room, finished, ended_turn)),
            Err(error) => {
                // The removal is durable: the settlement's retry mirrors the Room again and
                // finishes the turn from its record.
                self.retry_held_turn_settlement(
                    session_id,
                    agent_id,
                    ended_turn.prompt.id(),
                    ended_turn.provider_run_id.as_deref().unwrap_or_default(),
                    0,
                );
                Err(error)
            }
        }
    }

    /// Finishes a turn whose removal is durable and whose settlement is not published yet (a
    /// failure after the removal's commit, or a restart): what that removal still had to do,
    /// then its outcome and completion, once. `None` when no such turn of `prompt_id` is held.
    pub fn settle_ended_turn(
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
        // The Room takes the owner's state again, in case its mirror failed after the commit.
        let session = {
            let _writes = self.prompt_state_owner.lock_prompt_state_writes();
            let session = self.session_store.get_session(session_id)?;
            let (active_prompt, queued_prompts) =
                self.prompt_state_owner.state_parts(&session, agent_id);
            self.session_store.mirror_agent_prompt_state(
                session_id,
                agent_id,
                active_prompt,
                queued_prompts,
            )?
        };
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
    pub fn settle_ended_turns_after_restart(&self) {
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

    /// Finishes the held ended turn from its record, each part once: its workflow step's end,
    /// the retirement of the thread it failed on, then its outcome and completion (unless history
    /// already holds them), then lets it go. Each part is idempotent, so a retry after any
    /// failure, or after a restart, repeats nothing already done.
    pub fn publish_ended_turn(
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
        self.end_ended_workflow_step(session_id, agent_id, &ended_turn)?;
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
                Some(failure) => self.record_prompt_settlement(
                    session_id,
                    agent_id,
                    &ended_turn.prompt,
                    ended_turn.provider_run_id.as_deref(),
                    failure.settlement_status(),
                    Some(failure),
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

    pub fn finalize_local_prompt_cancellation_with_queued_advance(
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
    pub fn finalize_local_prompt_cancellation_deferring_queue_head(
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

    pub fn finalize_local_prompt_ending(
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
        // MP-08/MP-10/MP-11: Resume must not observe an empty owner until the
        // interrupted invocation's claim and activity have also settled.
        let activity_mutation = self.begin_managed_activity_mutation();
        let session = self.session_store.get_session(session_id)?;
        let cancellation_provider_run_id = provider_run_id.map(str::to_string).or_else(|| {
            self.provider_store
                .get_run_for_agent(session_id, agent_id)
                .map(|run| run.id().to_string())
        });
        let failure = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .filter(|prompt| prompt.id() == expected_prompt_id)
            .and_then(|prompt| self.prompt_ending_failure(session_id, agent_id, &prompt, ending));
        let (_, _, ended_turn) = self.remove_turn(
            session_id,
            agent_id,
            Some(expected_prompt_id),
            crate::runtime::prompt_state::TurnTake::Cancelling,
            TurnEnding {
                provider_run_id: cancellation_provider_run_id.clone(),
                failure,
                keeps_step: matches!(ending, PromptEnding::HandedOff),
                ..TurnEnding::default()
            },
        )?;
        let ended_step = ended_turn.workflow_step.is_some();
        let prompt = ended_turn.prompt;
        if matches!(ending, PromptEnding::InterruptedByRestart(_)) {
            // After the removal's commit the turn's end goes on; the agent's shown state is not
            // part of it.
            if let Err(error) = self
                .agent_store
                .set_agent_state(agent_id, crate::agent::AgentState::Error)
            {
                tracing::warn!(%error, "an agent whose turn the restart ended is not shown as failed");
            }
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
        // Published once the activity is settled (its step's end takes the activity lock); the
        // held turn keeps the queue waiting until then.
        if let Err(error) = self.publish_ended_turn(session_id, agent_id, prompt.id()) {
            self.retry_held_turn_settlement(
                session_id,
                agent_id,
                prompt.id(),
                cancellation_provider_run_id.as_deref().unwrap_or_default(),
                0,
            );
            return Err(error);
        }
        // Released once the step's end is written: by that end, or here for a step that goes on.
        let released_workflow_claim = ended_step
            || match (prompt.workflow_run_id(), prompt.workflow_node_run_id()) {
                (Some(workflow_run_id), Some(workflow_node_run_id)) => self
                    .release_workflow_node_workspace_claim(
                        session_id,
                        workflow_run_id,
                        workflow_node_run_id,
                    ),
                _ => false,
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
                    && !super::agent_settings_change::run_profile_is_stale_for_agent(
                        &provider_run,
                        &agent,
                    )
                {
                    if let Ok(_admission) = self.begin_managed_activity_admission() {
                        let acquired_workflow_claim = match self
                            .ensure_workflow_prompt_workspace_claim(&session, next_prompt)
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
                            self.mirror_prompt_owner_agent_state_with_activity_mutation(
                                session_id,
                                agent_id,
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
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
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

    pub fn record_cancelled_prompt_settlement(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        provider_run_id: Option<&str>,
    ) -> Result<crate::history::PromptSettlementWrite, DaemonError> {
        self.voice.replies().publish_turn_cancelled_for_prompt(
            session_id,
            agent_id,
            Some(prompt.id()),
        );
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
        match self.prompt_ending_failure(session_id, agent_id, prompt, ending) {
            Some(failure) => self.record_failed_prompt_settlement(
                session_id,
                agent_id,
                prompt,
                provider_run_id,
                failure,
                None,
            ),
            None => self.record_prompt_settlement(
                session_id,
                agent_id,
                prompt,
                provider_run_id,
                crate::git_observer::CompletedTurnSettlementStatus::Cancelled,
                None,
                None,
            ),
        }
    }

    /// The failure a kernel-made ending settles its turn with: the kernel's failed-delivery mark
    /// ends the turn with that failure, as it failed the step, whichever path (a later Stop,
    /// restart recovery) finalizes it; a restart that could not resume it ends it interrupted.
    fn prompt_ending_failure(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        ending: PromptEnding,
    ) -> Option<crate::provider::TurnOutcome> {
        if let Some(reason) = prompt
            .delivery_failure_reason()
            .filter(|_| !matches!(ending, PromptEnding::HandedOff))
        {
            let provider = self
                .agent_store
                .get_agent(agent_id)
                .map(|agent| agent.provider().to_string())
                .unwrap_or_default();
            return Some(crate::provider::TurnOutcome::classify(
                crate::provider::adapter_key_for_provider(&provider),
                &self.scrub_room_provider_diagnostic(session_id, reason.to_string()),
            ));
        }
        matches!(ending, PromptEnding::InterruptedByRestart(_)).then(|| ending.outcome())
    }

    /// A prompt the kernel could not deliver ends as a failed turn that says why,
    /// not as a cancelled one with no reason.
    pub fn record_failed_prompt_settlement(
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

    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_prompt_settlement(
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
        let appended = self.operational_history_store.append_prompt_settlement(
            archive_enabled,
            session_id,
            agent_id,
            prompt.id(),
            provider_run_id,
            settled_at_ms,
            status.as_str(),
            failure.as_ref(),
        );
        if let Err(error) = &appended {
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
        }
        // The turn's own settlement is what a worker's projection sends home; it does not wait
        // for the history row, so a cancellation whose row failed still reaches its home.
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
        appended
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn cancel_local_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        self.cancel_local_prompt_if_matches(session_id, target_agent_id, attachment_id, None)
    }

    pub fn cancel_local_prompt_if_matches(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected: Option<&str>,
    ) -> Result<Option<crate::app::KernelPromptCancellation>, DaemonError> {
        let initiator = self.cancel_initiator(attachment_id);
        self.cancel_local_prompt_with_initiator(
            session_id,
            target_agent_id,
            attachment_id,
            expected,
            initiator,
        )
    }

    pub fn cancel_local_prompt_with_initiator(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected: Option<&str>,
        initiator: crate::durable_state::agent_lifecycle::CancelInitiator,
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
            self.note_turn_cancel_with_initiator(
                session_id,
                target_agent_id,
                active_prompt.id(),
                initiator,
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
        self.voice.replies().publish_turn_cancelled_for_prompt(
            session_id,
            target_agent_id,
            Some(prompt.id()),
        );
        self.store_begun_cancellation(session_id, target_agent_id, &active_prompt)?;
        // Only a stop that counts names who asked for it: after one that was taken back, the next
        // one is the first again.
        self.note_turn_cancel_with_initiator(
            session_id,
            target_agent_id,
            prompt.id(),
            initiator,
            true,
        );
        self.note_prompt_settlement_requested(provider_run.id());
        let recipients = self.other_attachment_ids(session_id, attachment_id);
        self.record_internal_notice(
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
    pub async fn cancel_local_prompt_without_provider(
        &self,
        session_id: &str,
        target_agent_id: &str,
        prompt_id: &str,
        initiator: crate::durable_state::agent_lifecycle::CancelInitiator,
    ) -> Result<crate::app::KernelPromptCancellation, DaemonError> {
        let cancellation = self.end_local_turn_without_provider(
            session_id,
            target_agent_id,
            prompt_id,
            initiator,
        )?;
        let response = cancellation.cancellation.clone();
        self.start_queue_head_after_cancellation(session_id, target_agent_id, cancellation)
            .await;
        Ok(crate::app::KernelPromptCancellation {
            cancellation: response,
            session: self.owned.session_snapshot(session_id)?,
            dispatch: None,
        })
    }

    /// Ends the exact turn as cancelled; the caller moves the queue on.
    pub fn end_local_turn_without_provider(
        &self,
        session_id: &str,
        target_agent_id: &str,
        prompt_id: &str,
        initiator: crate::durable_state::agent_lifecycle::CancelInitiator,
    ) -> Result<OwnedPromptCancellation, DaemonError> {
        let owned = &self.owned;
        // A pending launch or an ended run has no provider to abort.
        // Fence the exact turn before settling it; an old dispatch
        // must not write it or a delayed Stop reach its successor.
        let session = owned.session_store.get_session(session_id)?;
        let before = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, target_agent_id);
        let prompt = owned
            .prompt_state_owner
            .begin_cancelling_prompt_if_matches(&session, target_agent_id, Some(prompt_id))
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.into(),
            })?;
        // The Stop is written before its task is cancelled: a restart in between finds the turn
        // Cancelling by its person and finishes the stop, not a settled task to hand off.
        owned.store_begun_cancellation(
            session_id,
            target_agent_id,
            before.as_ref().unwrap_or(&prompt),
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
        // A workflow cancel stops its prompts here while it holds every run lane in the
        // Room; the task's owned work takes them again, so it is finished outside.
        if let Some(settlement) = settlement {
            self.spawn_workflow_prompt_dispatches(WorkflowPromptDispatches {
                stopped_task_settlements: vec![(settlement, prompt.clone())],
                ..Default::default()
            });
        }
        Ok(cancellation)
    }
}
