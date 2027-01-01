// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Prompt queue mirror and advancement mutations.
//!
//! This module owns synchronizing prompt-owner state back into sessions and advancing queued
//! prompts onto an existing provider run.

use super::*;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Runs once on a queued activation's thread after it read whether the head's task was
    /// cancelled, before it activates the head.
    pub static AFTER_QUEUED_TURN_TASK_READ: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
    /// Runs once on a Stop's thread after it stopped the workflow node of the task's queued turn,
    /// before it removes the turn.
    pub static AFTER_TASK_QUEUED_WORKFLOW_STOP: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
    /// Runs once on the owner's manual queue cancellation after it found the entry cancellable,
    /// before it withdraws the entry's task.
    pub static AFTER_MANUAL_QUEUE_CANCEL_CHECK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}

#[derive(Clone)]
pub struct RemoteQueuedPromptSteerPreparation {
    pub remote_execution: crate::agent::RemoteAgentBinding,
    pub target_active_prompt_id: String,
    pub provider_run_id: String,
    pub prompt: crate::session::PromptQueueItem,
}

pub enum RemoteQueuedPromptSteerReceiptSettlement {
    Pending,
    Accepted,
    Rejected,
    /// Nobody can say whether the agent has the message: it is in the transcript with a note.
    Unconfirmed,
    AlreadySettled,
}

pub struct RemoteQueuedPromptSteerReceiptQuery {
    pub target_home_prompt_id: String,
    pub worker_provider_run_id: String,
    pub worker_kernel_id: String,
    pub worker_machine_id: String,
    pub execution_lease_id: String,
    pub leased_agent_id: String,
}

/// How a queued steer is committed to the queue and the transcript.
#[derive(Clone, Copy, PartialEq, Eq)]
enum QueuedSteerCommit {
    /// The provider has the message: it enters the transcript now.
    Sent,
    /// A trigger firing was recorded before the provider write: only the queue
    /// removal and the echoes remain.
    Recorded { sequence: u64 },
}

pub struct LocalQueuedPromptSteerPreparation {
    context: QueuedPromptSteerContext,
    attachment_id: String,
    reservation: u64,
    pub dispatch: crate::app::KernelPromptDispatch,
}

impl Drop for LocalQueuedPromptSteerPreparation {
    fn drop(&mut self) {
        let _ = self
            .context
            .queued_prompt
            .release_remote_steer(self.reservation);
    }
}

#[derive(Clone)]
struct QueuedPromptSteerContext {
    session: crate::session::RuntimeSession,
    agent: crate::agent::AgentInstance,
    active_prompt: crate::session::PromptQueueItem,
    provider_run_id: String,
    queued_prompt: crate::session::PromptQueueItem,
}

impl KernelRuntimeOwnedState {
    pub fn remote_queued_prompt_steer_receipt_query(
        &self,
        session_id: &str,
        agent_id: &str,
        queued_prompt_id: &str,
    ) -> Result<Option<RemoteQueuedPromptSteerReceiptQuery>, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let (_, queued_prompts) = self.prompt_state_owner.state_parts(&session, agent_id);
        let Some(prompt) = queued_prompts
            .iter()
            .find(|prompt| prompt.id() == queued_prompt_id)
        else {
            return Ok(None);
        };
        let Some((
            target_home_prompt_id,
            worker_provider_run_id,
            worker_kernel_id,
            worker_machine_id,
            execution_lease_id,
            leased_agent_id,
        )) = prompt.remote_steer_outcome_uncertainty()
        else {
            return Ok(None);
        };
        let Some(worker_provider_run_id) = worker_provider_run_id.filter(|run| !run.is_empty())
        else {
            return Err(DaemonError::LocalTransport {
                operation: "query queued steer receipt",
                message: format!(
                    "queued prompt `{queued_prompt_id}` has no exact worker provider-run identity"
                ),
            });
        };
        Ok(Some(RemoteQueuedPromptSteerReceiptQuery {
            target_home_prompt_id,
            worker_provider_run_id,
            worker_kernel_id,
            worker_machine_id,
            execution_lease_id,
            leased_agent_id,
        }))
    }

    pub fn provider_account_allows_queued_prompt_advance(
        &self,
        session_id: &str,
        agent: &crate::agent::AgentInstance,
        operation: &'static str,
    ) -> bool {
        if self
            .ensure_agent_before_deadline(session_id, agent.id())
            .is_err()
        {
            return false;
        }
        let error = self.require_agent_account_authenticated(agent, None, operation);
        let Err(error) = error else {
            return true;
        };
        if let DaemonError::ProviderProfileRefused {
            reason: crate::error::ProviderProfileRefusal::UsageExhausted,
            ..
        } = &error
        {
            let failed_workflow_prompts = self.fail_queued_workflow_prompts_on_usage_exhausted(
                session_id,
                agent.id(),
                &error,
            );
            if failed_workflow_prompts > 0 {
                crate::logging::warn_with_fields(
                    "daemon.prompt_queue",
                    "failed queued workflow prompt(s) because the provider account is exhausted",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent.id(),
                        "failed_workflow_prompts": failed_workflow_prompts,
                        "error": error.to_string(),
                    }),
                );
                return false;
            }
        }
        // A workflow entry deferred for a recoverable account problem shows the
        // wait on its node, with the account and its reset, and tells the Room once.
        let newly_held = match &error {
            DaemonError::ProviderProfileRefused {
                reason,
                account_name,
                ..
            } if *reason != crate::error::ProviderProfileRefusal::UsageExhausted => self
                .session_store
                .get_session(session_id)
                .ok()
                .and_then(|session| {
                    self.prompt_state_owner
                        .peek_next_queued_prompt(&session, agent.id())
                })
                .and_then(|head| {
                    Some((
                        head.workflow_run_id()?.to_string(),
                        head.workflow_node_run_id()?.to_string(),
                    ))
                })
                .is_some_and(|(run_id, node_run_id)| {
                    self.workflow_hold_refused_entry(
                        session_id,
                        &run_id,
                        &node_run_id,
                        agent.id(),
                        (*reason).into(),
                        account_name,
                    )
                }),
            _ => false,
        };
        if newly_held || !matches!(error, DaemonError::ProviderProfileRefused { .. }) {
            crate::logging::warn_with_fields(
                "daemon.prompt_queue",
                "deferred queued prompt because its provider account is unavailable",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent.id(),
                    "error": error.to_string(),
                }),
            );
        }
        false
    }

    pub fn fail_queued_workflow_prompts_on_usage_exhausted(
        &self,
        session_id: &str,
        agent_id: &str,
        error: &DaemonError,
    ) -> usize {
        let mut failed = 0usize;
        let message = error.to_string();
        while let Ok(session) = self.session_store.get_session(session_id) {
            let Some(head) = self
                .prompt_state_owner
                .peek_next_queued_prompt(&session, agent_id)
            else {
                break;
            };
            if head.remote_steer_reserved()
                || head.workflow_run_id().is_none()
                || head.workflow_node_run_id().is_none()
            {
                break;
            }
            let Some(removed) =
                self.prompt_state_owner
                    .remove_queued_prompt(&session, agent_id, head.id())
            else {
                break;
            };
            let _ = self.mirror_prompt_owner_agent_state(session_id, agent_id);
            let _ = self.withdraw_agent_task(removed.id());
            let _ = self.workflow_fail_provider_prompt_without_queue_advance(
                session_id, &removed, None, &message,
            );
            failed += 1;
        }
        failed
    }

    pub fn prompt_source_attribution(
        &self,
        prompt: &crate::session::PromptQueueItem,
    ) -> (Option<String>, Option<String>) {
        let source_attachment = self
            .attachment_store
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
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(Option<String>, Option<String>), DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let prompt = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        Ok(self.prompt_source_attribution(&prompt))
    }

    fn ensure_queued_prompt_manually_mutable(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        operation: &'static str,
        action: &str,
    ) -> Result<(), DaemonError> {
        let prompt = self.queued_prompt(session, agent_id, prompt_id, operation)?;
        if prompt.workflow_run_id().is_some() {
            return Err(DaemonError::LocalTransport {
                operation,
                message: format!("workflow queued prompts cannot be {action} manually"),
            });
        }
        Self::ensure_no_remote_steer_in_flight(&prompt, operation)
    }

    fn queued_prompt(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        prompt_id: &str,
        operation: &'static str,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        let (_, queued_prompts) = self.prompt_state_owner.state_parts(session, agent_id);
        queued_prompts
            .into_iter()
            .find(|prompt| prompt.id() == prompt_id)
            .ok_or_else(|| DaemonError::LocalTransport {
                operation,
                message: format!(
                    "queued prompt `{prompt_id}` was not found for agent `{agent_id}`"
                ),
            })
    }

    fn ensure_no_remote_steer_in_flight(
        prompt: &crate::session::PromptQueueItem,
        operation: &'static str,
    ) -> Result<(), DaemonError> {
        if prompt.remote_steer_reserved() {
            return Err(DaemonError::LocalTransport {
                operation,
                message: format!(
                    "queued prompt `{}` already has an in-flight remote steer",
                    prompt.id()
                ),
            });
        }
        Ok(())
    }

    pub fn promoted_prompt_source_attachment_id(
        &self,
        session_id: &str,
        source_attachment_id: &str,
    ) -> Result<String, DaemonError> {
        let _ = self.session_store.get_session(session_id)?;
        Ok(source_attachment_id.to_string())
    }

    /// Mirrors the owner's prompt state for the agent onto the Room and stores it. The state is
    /// read under the writes every mirror takes (`commit_prompt_owner_agent_state`), so no mirror
    /// stores a copy older than one already stored.
    pub fn mirror_prompt_owner_agent_state(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let activity_mutation = self.begin_managed_activity_mutation();
        self.mirror_prompt_owner_agent_state_with_activity_mutation(
            session_id,
            agent_id,
            activity_mutation,
        )
    }

    pub fn mirror_prompt_owner_agent_state_with_activity_mutation(
        &self,
        session_id: &str,
        agent_id: &str,
        activity_mutation: super::managed_activity_runtime_state::ManagedActivityMutation<'_>,
    ) -> Result<(), DaemonError> {
        self.mirror_prompt_owner_agent_state_inner(session_id, agent_id, activity_mutation, true)
    }

    /// For a caller that already holds the interaction mutation guard: the same mirror, without
    /// the stale-interaction sweep, which takes that (non-reentrant) guard itself. The caller
    /// withdraws what it needs under its own guard.
    pub fn mirror_prompt_owner_agent_state_holding_interactions(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let activity_mutation = self.begin_managed_activity_mutation();
        self.mirror_prompt_owner_agent_state_inner(session_id, agent_id, activity_mutation, false)
    }

    fn mirror_prompt_owner_agent_state_inner(
        &self,
        session_id: &str,
        agent_id: &str,
        activity_mutation: super::managed_activity_runtime_state::ManagedActivityMutation<'_>,
        sweep_stale_interactions: bool,
    ) -> Result<(), DaemonError> {
        let (session, finished) = self.commit_prompt_owner_agent_state(session_id, agent_id)?;
        self.finish_prompt_owner_agent_state_commit(
            &session,
            agent_id,
            finished,
            activity_mutation,
            sweep_stale_interactions,
        )
    }

    /// A turn already waiting on storage can keep a Stop in memory until the
    /// writer recovers. Other failed stops roll back to the prior turn.
    pub fn store_begun_cancellation(
        &self,
        session_id: &str,
        agent_id: &str,
        before: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        let stored = self.mirror_prompt_owner_agent_state(session_id, agent_id);
        if stored.is_ok() || matches!(stored, Err(DaemonError::StorageFull { .. })) {
            if let Some(run) = self
                .provider_store
                .get_latest_run_for_agent(session_id, agent_id)
            {
                if self.provider_storage_waits.cancel(run.id(), before.id()) {
                    self.publish_storage_wait_change(session_id);
                    self.structured_output_records.stop_polling(run.id());
                    self.structured_output_records
                        .take_in_flight_prompt_id(run.id());
                    self.retry_failed_prompt_settlement(run.id(), true);
                    self.terminal_stream.record_notice(
                        session_id,
                        Some(run.id()),
                        Some(agent_id),
                        self.attachment_store
                            .list_session_attachment_ids(session_id),
                        "Stopped. The stop will be saved when disk space is available.",
                    );
                    return Ok(());
                }
            }
        }
        if stored.is_err() {
            let _writes = self.prompt_state_owner.lock_prompt_state_writes();
            let session = self.session_store.get_session(session_id)?;
            self.prompt_state_owner
                .take_back_cancellation(&session, agent_id, before);
            let (active, queued) = self.prompt_state_owner.state_parts(&session, agent_id);
            self.session_store
                .mirror_agent_prompt_state(session_id, agent_id, active, queued)?;
        }
        stored
    }

    /// The durable commit of a mirror: under `prompt_state_writes` the owner's state is read, the
    /// Room takes it and one append stores it. Returns the mirrored Room and whether the agent's
    /// prompt work finished.
    pub fn commit_prompt_owner_agent_state(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(crate::session::RuntimeSession, bool), DaemonError> {
        let writes = self.prompt_state_owner.lock_prompt_state_writes();
        let session = self.session_store.get_session(session_id)?;
        let (active_prompt, queued_prompts) =
            self.prompt_state_owner.state_parts(&session, agent_id);
        self.commit_prompt_state_copy(&writes, session_id, agent_id, active_prompt, queued_prompts)
    }

    /// The same commit of a state its caller read under `writes`, which it still holds: a turn's
    /// removal, or an agent's removal that stores no prompts.
    pub fn commit_prompt_state_copy(
        &self,
        _writes: &std::sync::MutexGuard<'_, ()>,
        session_id: &str,
        agent_id: &str,
        active_prompt: Option<crate::session::PromptQueueItem>,
        queued_prompts: std::collections::VecDeque<crate::session::PromptQueueItem>,
    ) -> Result<(crate::session::RuntimeSession, bool), DaemonError> {
        let before = self.session_store.get_session(session_id)?;
        let had_prompt_work = before.active_prompt_for_agent(agent_id).is_some()
            || before
                .queued_prompts_for_agent(agent_id)
                .is_some_and(|held| !held.is_empty());
        let previous_active = before
            .active_prompt_for_agent(agent_id)
            .map(|prompt| prompt.id());
        let next_active = active_prompt.as_ref().map(|prompt| prompt.id());
        let finished = had_prompt_work && active_prompt.is_none() && queued_prompts.is_empty();
        let submitted = queued_prompts.iter().any(|prompt| {
            !before
                .queued_prompts_for_agent(agent_id)
                .is_some_and(|held| held.iter().any(|held| held.id() == prompt.id()))
        });
        if previous_active != next_active || submitted {
            self.session_store
                .note_session_activity(session_id, crate::session::unix_epoch_ms())?;
        }
        let session = self.session_store.mirror_agent_prompt_state(
            session_id,
            agent_id,
            active_prompt,
            queued_prompts,
        )?;
        self.persist_prompt_session_state(&session, agent_id)?;
        Ok((session, finished))
    }

    /// What follows a durable prompt-state commit of `session` for one agent. `finished`: the
    /// agent's prompt work just ran out.
    pub fn finish_prompt_owner_mirror(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        finished: bool,
        activity_mutation: super::managed_activity_runtime_state::ManagedActivityMutation<'_>,
        sweep_stale_interactions: bool,
    ) -> Result<(), DaemonError> {
        self.finish_prompt_owner_agent_state_commit(
            session,
            agent_id,
            finished,
            activity_mutation,
            sweep_stale_interactions,
        )
    }

    /// What a mirror does once its prompt state is durable.
    pub fn finish_prompt_owner_agent_state_commit(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        finished: bool,
        activity_mutation: super::managed_activity_runtime_state::ManagedActivityMutation<'_>,
        sweep_stale_interactions: bool,
    ) -> Result<(), DaemonError> {
        let session_id = session.id();
        for prompt in session.active_prompt_for_agent(agent_id).into_iter().chain(
            session
                .queued_prompts_for_agent(agent_id)
                .into_iter()
                .flatten(),
        ) {
            if let Some(original_prompt_id) = prompt.trigger_resend_of() {
                self.session_store.write().move_trigger_delivery(
                    session_id,
                    original_prompt_id,
                    crate::session::TriggerDeliveryState::NotConfirmed,
                    crate::session::TriggerDeliveryState::Resent,
                )?;
            }
        }
        if finished {
            self.unhide_agent(agent_id)?;
        }
        activity_mutation.record();
        self.apply_agent_profile_after_turn(session, agent_id)?;
        if sweep_stale_interactions {
            self.withdraw_stale_agent_interactions();
        }
        self.provider_process_projection.invalidate();
        let _ = self.session_snapshot(session_id)?;
        Ok(())
    }

    pub fn persist_prompt_session_state(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        crate::durable_prompt_state::append_durable_prompt_state_event(
            &self.durable_state_store,
            &self.prompt_state_owner,
            session,
            agent_id,
        )
    }

    pub fn mark_active_prompt_delivery(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        phase: crate::session::DurablePromptDeliveryPhase,
        provider_run_id: Option<String>,
        provider_session_id: Option<String>,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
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
            .and_then(|run_id| self.provider_store.get_run(run_id).ok())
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
            self.session_store.mirror_agent_prompt_state(
                session_id,
                agent_id,
                active_prompt,
                queued_prompts,
            )?;
            return Err(error);
        }
        if let Some(provider_run_id) = prompt.durable_delivery_provider_run_id() {
            let run = self
                .provider_store
                .get_run(provider_run_id)
                .ok()
                .filter(|run| {
                    run.session_id() == session_id && run.agent_instance_id() == Some(agent_id)
                });
            if let Some(run) = run {
                if phase == crate::session::DurablePromptDeliveryPhase::Delivered {
                    self.settle_usage_limit_on_delivery(agent_id, prompt_id, &run)?;
                }
                self.structured_output_records
                    .reset_poll_failures_if_prompt_changed(
                        provider_run_id,
                        prompt.id(),
                        crate::session::unix_epoch_ms(),
                    );
            }
        }
        if phase == crate::session::DurablePromptDeliveryPhase::Delivered {
            self.settle_prompt_delivery(&session, agent_id, &prompt);
        }
        Ok(prompt)
    }

    /// What a delivered prompt settles after its commit: the release note it carried and a
    /// provider turn held behind it.
    pub fn settle_prompt_delivery(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) {
        self.acknowledge_agent_release_note(agent_id, prompt.id());
        if let Some(run) = prompt.durable_delivery_provider_run_id() {
            self.prompt_state_owner
                .fold_pending_held_turn(session, agent_id, run, prompt);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn compare_and_mark_active_prompt_delivery_failure(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: &str,
        provider_session_id: &str,
        status_transition: (crate::session::PromptStatus, crate::session::PromptStatus),
        failure_reason: &str,
    ) -> Result<Option<crate::session::PromptQueueItem>, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let prompt = self
            .prompt_state_owner
            .compare_and_mark_active_prompt_delivery_failure(
                &session,
                agent_id,
                prompt_id,
                provider_run_id,
                provider_session_id,
                status_transition,
                failure_reason,
            );
        if prompt.is_none() {
            return Ok(None);
        }
        if let Err(error) = self.mirror_prompt_owner_agent_state(session_id, agent_id) {
            let _ = self
                .prompt_state_owner
                .compare_and_mark_active_prompt_delivery_failure(
                    &session,
                    agent_id,
                    prompt_id,
                    provider_run_id,
                    provider_session_id,
                    (status_transition.1, status_transition.0),
                    failure_reason,
                );
            let (active_prompt, queued_prompts) =
                self.prompt_state_owner.state_parts(&session, agent_id);
            self.session_store.mirror_agent_prompt_state(
                session_id,
                agent_id,
                active_prompt,
                queued_prompts,
            )?;
            return Err(error);
        }
        Ok(prompt)
    }

    pub fn restore_active_prompt_after_resume_superseded(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: &str,
        failed_provider_session_id: &str,
        current_provider_session_id: &str,
    ) -> Result<Option<crate::session::PromptQueueItem>, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let Some((previous, restored)) = self
            .prompt_state_owner
            .compare_and_restore_active_prompt_after_resume_superseded(
                &session,
                agent_id,
                prompt_id,
                provider_run_id,
                failed_provider_session_id,
                current_provider_session_id,
            )
        else {
            return Ok(None);
        };
        if let Err(error) = self.mirror_prompt_owner_agent_state(session_id, agent_id) {
            let _ = self
                .prompt_state_owner
                .replace_active_prompt_if_matches(&session, agent_id, &restored, previous);
            let (active_prompt, queued_prompts) =
                self.prompt_state_owner.state_parts(&session, agent_id);
            self.session_store.mirror_agent_prompt_state(
                session_id,
                agent_id,
                active_prompt,
                queued_prompts,
            )?;
            return Err(error);
        }
        Ok(Some(restored))
    }

    pub fn begin_active_prompt_recovery(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let prompt = self
            .prompt_state_owner
            .begin_active_prompt_recovery(&session, agent_id, prompt_id)?;
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        Ok(prompt)
    }

    pub fn mark_active_prompt_recovery_phase(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        operation_id: &str,
        phase: crate::session::DurablePromptDeliveryPhase,
    ) -> Result<crate::session::PromptQueueItem, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let prompt = self.prompt_state_owner.mark_active_prompt_recovery_phase(
            &session,
            agent_id,
            prompt_id,
            operation_id,
            phase,
        )?;
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        Ok(prompt)
    }

    pub fn remove_queued_prompts_for_agent(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<usize, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let removed = self
            .prompt_state_owner
            .remove_queued_prompts_for_agent(&session, agent_id);
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        Ok(removed)
    }

    pub fn take_queued_workflow_prompts_for_agent(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<Vec<crate::session::PromptQueueItem>, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let (_, queued_prompts) = self.prompt_state_owner.state_parts(&session, agent_id);
        let workflow_prompts = queued_prompts
            .into_iter()
            .filter(|prompt| prompt.workflow_run_id().is_some())
            .collect::<Vec<_>>();
        if workflow_prompts.is_empty() {
            return Ok(workflow_prompts);
        }
        for prompt in &workflow_prompts {
            let _ = self
                .prompt_state_owner
                .remove_queued_prompt(&session, agent_id, prompt.id());
        }
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        Ok(workflow_prompts)
    }

    pub fn remove_queued_metaagent_event_prompts_for_agent(
        &self,
        session_id: &str,
        agent_id: &str,
        source_attachment_id: &str,
    ) -> Result<usize, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let removed = self
            .prompt_state_owner
            .remove_queued_metaagent_event_prompts_for_agent(
                &session,
                agent_id,
                source_attachment_id,
            );
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        Ok(removed)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn activate_next_queued_prompt_for_agent(
        &self,
        session_id: &str,
        agent_id: &str,
        expected_prompt_id: Option<&str>,
    ) -> Result<Option<crate::session::PromptQueueItem>, DaemonError> {
        self.expire_queued_agent_notifications(
            session_id,
            agent_id,
            crate::session::unix_epoch_ms(),
        )?;
        let session = self.session_store.get_session(session_id)?;
        let Some(next) = self
            .prompt_state_owner
            .peek_next_queued_prompt(&session, agent_id)
            .filter(|prompt| !prompt.remote_steer_reserved())
        else {
            return Ok(None);
        };
        let agent = self.agent_store.get_agent(agent_id)?;
        if agent.remote_execution().is_none()
            && self.hold_queued_provider_turn(&session, agent_id, &next)?
        {
            return Ok(None);
        }
        if !self.provider_account_allows_queued_prompt_advance(
            session_id,
            &agent,
            "activate queued prompt",
        ) {
            return Ok(None);
        }
        let _admission = match self.begin_managed_activity_admission() {
            Ok(admission) => admission,
            Err(_) => return Ok(None),
        };
        let activity_mutation = self.begin_managed_activity_mutation();
        let prompt = self
            .prompt_state_owner
            .activate_next_queued_prompt_for_dispatch(&session, agent_id, expected_prompt_id)?;
        self.mirror_prompt_owner_agent_state_with_activity_mutation(
            session_id,
            agent_id,
            activity_mutation,
        )?;
        Ok(prompt)
    }

    pub fn advance_next_queued_prompt_dispatch(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
    ) -> Result<Option<crate::app::KernelPromptDispatch>, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let Some(_promotion) = self
            .prompt_state_owner
            .try_claim_idle_queue_promotion(&session, agent_id)
        else {
            return Ok(None);
        };
        self.advance_queued_prompt_dispatch_for_head(session_id, agent_id, provider_run_id, None)
    }

    /// The queued prompt whose agent was stopped before its start was through becomes the agent's
    /// turn without a provider run, for that Stop to end it (row 1527). `None` when the prompt has
    /// left the head of the queue, or its own cancellation removes it.
    pub fn activate_queued_prompt_of_stopped_start(
        &self,
        session_id: &str,
        agent_id: &str,
        queue_id: &str,
    ) -> Result<Option<crate::session::PromptQueueItem>, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let Some(prompt) = self
            .prompt_state_owner
            .try_activate_next_queued_prompt_for_dispatch(&session, agent_id, queue_id, |_| {
                Ok(true)
            })?
        else {
            return Ok(None);
        };
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        let source_attachment_id =
            self.promoted_prompt_source_attachment_id(session_id, prompt.source_attachment_id())?;
        self.record_started_user_prompt(session_id, &source_attachment_id, &prompt)?;
        self.workflow_mark_prompt_started(session_id, &prompt)?;
        Ok(Some(prompt))
    }

    /// Drops any queued workflow prompts at the head of `agent_id`'s queue whose
    /// workflow run is already terminal, paused, or archived so they can never
    /// block later runs on the same agent.
    pub fn prune_non_runnable_queued_workflow_prompts(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<usize, DaemonError> {
        let mut pruned = 0;
        loop {
            let session = self.session_store.get_session(session_id)?;
            let Some(next_prompt) = self
                .prompt_state_owner
                .peek_next_queued_prompt(&session, agent_id)
            else {
                break;
            };
            let workflow_is_runnable =
                next_prompt.workflow_run_id().is_none_or(|workflow_run_id| {
                    session
                        .workflow_runs()
                        .iter()
                        .find(|workflow_run| workflow_run.id() == workflow_run_id)
                        .is_some_and(|workflow_run| {
                            matches!(
                                workflow_run.status(),
                                crate::session::WorkflowRunStatus::Created
                                    | crate::session::WorkflowRunStatus::Running
                                    | crate::session::WorkflowRunStatus::Waiting
                            )
                        })
                });
            if workflow_is_runnable {
                break;
            }
            let Some(removed) =
                self.prompt_state_owner
                    .remove_queued_prompt(&session, agent_id, next_prompt.id())
            else {
                continue;
            };
            self.release_unsent_agent_events(session_id, std::slice::from_ref(&removed));
            self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
            pruned += 1;
        }
        if pruned > 0 {
            self.archive_and_publish_terminal_workflow_runs(session_id)?;
        }
        Ok(pruned)
    }

    pub fn advance_queued_prompt_dispatch_for_head(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
        expected_queue_id: Option<&str>,
    ) -> Result<Option<crate::app::KernelPromptDispatch>, DaemonError> {
        self.expire_queued_agent_notifications(
            session_id,
            agent_id,
            crate::session::unix_epoch_ms(),
        )?;
        let idle_check_session = self.session_store.get_session(session_id)?;
        if self
            .prompt_state_owner
            .active_prompt_for_agent(&idle_check_session, agent_id)
            .is_some()
        {
            return Ok(None);
        }
        let (session, next_prompt) = {
            self.prune_non_runnable_queued_workflow_prompts(session_id, agent_id)?;
            let session = self.session_store.get_session(session_id)?;
            let Some(next_prompt) = self
                .prompt_state_owner
                .peek_next_queued_prompt(&session, agent_id)
            else {
                return Ok(None);
            };
            if next_prompt.remote_steer_reserved()
                || expected_queue_id.is_some_and(|id| id != next_prompt.id())
            {
                return Ok(None);
            }
            if self.hold_queued_provider_turn(&session, agent_id, &next_prompt)? {
                return Ok(None);
            }
            (session, next_prompt)
        };
        let agent = self.agent_store.get_agent(agent_id)?;
        if !self.provider_account_allows_queued_prompt_advance(
            session_id,
            &agent,
            "advance queued prompt",
        ) {
            return Ok(None);
        }
        let provider_run = self.ensure_provider_run_in_session(session_id, provider_run_id)?;
        if provider_run.state() != crate::provider::ProviderRunState::Running {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id: provider_run_id.to_string(),
                state: provider_run.state(),
                operation: "advance queued prompt",
            });
        }
        // The workspace claim is taken by the prompt owner's prepare callback
        // for the eligible head only, inside the activity mutation boundary.
        let _admission = match self.begin_managed_activity_admission() {
            Ok(admission) => admission,
            Err(_) => return Ok(None),
        };
        let activity_mutation = self.begin_managed_activity_mutation();
        let mut acquired_workflow_claim = None;
        let started_next = self
            .prompt_state_owner
            .try_activate_next_queued_prompt_for_dispatch(
                &session,
                agent_id,
                next_prompt.id(),
                |prompt| {
                    // A cancellation ends the task, under this lock, before it removes the
                    // task's queued turn; a promotion in between leaves the turn to it.
                    let cancelled =
                        self.queued_turn_task_is_cancelled(session_id, agent_id, prompt.id())?;
                    #[cfg(any(test, feature = "test-support"))]
                    AFTER_QUEUED_TURN_TASK_READ.with(|hook| {
                        if let Some(hook) = hook.borrow_mut().take() {
                            hook();
                        }
                    });
                    if cancelled {
                        return Ok(false);
                    }
                    acquired_workflow_claim =
                        self.ensure_workflow_prompt_workspace_claim(&session, prompt)?;
                    Ok(true)
                },
            );
        let started_next = match started_next {
            Ok(Some(prompt)) => prompt,
            Ok(None) => {
                if acquired_workflow_claim == Some(true) {
                    self.release_workflow_node_workspace_claim(
                        session_id,
                        next_prompt.workflow_run_id().unwrap_or_default(),
                        next_prompt.workflow_node_run_id().unwrap_or_default(),
                    );
                }
                return Ok(None);
            }
            Err(DaemonError::WorkspaceClaimConflict { .. }) => return Ok(None),
            Err(error) => {
                if acquired_workflow_claim == Some(true) {
                    self.release_workflow_node_workspace_claim(
                        session_id,
                        next_prompt.workflow_run_id().unwrap_or_default(),
                        next_prompt.workflow_node_run_id().unwrap_or_default(),
                    );
                }
                // Another queue-advancement path may have promoted a prompt
                // after our initial idle check. That path now owns the active
                // turn; leave any later queued work for its completion instead
                // of treating this provider run as a launch failure.
                if self
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
                    .is_some()
                {
                    return Ok(None);
                }
                return Err(error);
            }
        };
        let started_next =
            self.add_pending_wakes_to_notification(&session, agent_id, started_next)?;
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
            &started_next,
            Some(prompt_sent_at_ms),
        );
        self.workflow_mark_prompt_started(session_id, &started_next)?;
        let _ = self.session_snapshot(session_id)?;
        Ok(Some(crate::app::KernelPromptDispatch {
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
            external_provider_turn_id: started_next.external_provider_turn_id().map(str::to_string),
            steering: false,
        }))
    }

    fn queued_prompt_steer_context(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
        expected_reservation: Option<u64>,
    ) -> Result<QueuedPromptSteerContext, DaemonError> {
        self.expire_queued_agent_notifications(
            session_id,
            agent_id,
            crate::session::unix_epoch_ms(),
        )?;
        let _ = self.ensure_attachment_in_session(session_id, attachment_id)?;
        let target_agent = self.agent_store.get_agent(agent_id)?;
        if target_agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        let session = self.session_store.get_session(session_id)?;
        let (_, queued_prompts) = self.prompt_state_owner.state_parts(&session, agent_id);
        if let Some(prompt) = queued_prompts
            .iter()
            .find(|prompt| prompt.id() == prompt_id)
        {
            // A queued `/goal` starts its goal with its own turn (Row 1465); steered into the
            // running turn it would never start.
            if prompt.pending_goal().is_some() {
                return Err(DaemonError::LocalTransport {
                    operation: "steer queued prompt",
                    message: "a queued /goal starts with its own turn; it cannot be steered into the current turn".into(),
                }
                .steer_not_submitted(true));
            }
            if let Some((
                target_home_prompt_id,
                worker_provider_run_id,
                worker_kernel_id,
                _,
                _,
                _,
            )) = prompt.remote_steer_outcome_uncertainty()
            {
                let held_by_expected_reservation =
                    expected_reservation.is_some_and(|reservation| {
                        prompt.remote_steer_reservation_matches(reservation)
                    });
                if !held_by_expected_reservation {
                    return Err(DaemonError::LocalTransport {
                        operation: "steer queued prompt",
                        message: format!(
                            "queued prompt `{prompt_id}` has an uncertain remote steer outcome for home prompt `{}` on worker `{}` run `{}`; it remains blocked until an exact worker receipt is reconciled",
                            target_home_prompt_id,
                            worker_kernel_id,
                            worker_provider_run_id
                                .as_deref()
                                .unwrap_or("unknown"),
                        ),
                    });
                }
            }
        }
        let Some(active_prompt) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        else {
            return Err(DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            });
        };
        if self
            .prompt_state_owner
            .prompt_is_sudo_bound(&session, agent_id, active_prompt.id())
        {
            return Err(DaemonError::LocalTransport {
                operation: "steer queued prompt",
                message: "queued prompts cannot steer a human-authorized sudo turn".into(),
            }
            .steer_not_submitted(true));
        }
        if active_prompt.is_external() {
            return Err(DaemonError::LocalTransport {
                operation: "steer queued prompt",
                message: "queued prompts cannot be steered into externally started provider turns"
                    .to_string(),
            });
        }
        let provider_run_id = if let Some(remote_execution) = target_agent.remote_execution() {
            if let Some(provider_run) = self
                .provider_run_projection
                .get_for_agent(session_id, agent_id)
            {
                if provider_run.session_id() != session_id {
                    return Err(DaemonError::ProviderRunNotInSession {
                        session_id: session_id.to_string(),
                        provider_run_id: provider_run.id().to_string(),
                    });
                }
                if provider_run.state() != crate::provider::ProviderRunState::Running {
                    return Err(DaemonError::InvalidProviderRunState {
                        provider_run_id: provider_run.id().to_string(),
                        state: provider_run.state(),
                        operation: "steer queued prompt",
                    });
                }
            }
            remote_execution
                .active_worker_provider_run_id
                .clone()
                .ok_or_else(|| DaemonError::NoActiveProviderRun {
                    session_id: session_id.to_string(),
                })?
        } else {
            let provider_run = self
                .provider_store
                .get_run_for_agent(session_id, agent_id)
                .ok_or_else(|| DaemonError::NoActiveProviderRun {
                    session_id: session_id.to_string(),
                })?;
            let provider_run =
                self.ensure_provider_run_in_session(session_id, provider_run.id())?;
            if provider_run.state() != crate::provider::ProviderRunState::Running {
                return Err(DaemonError::InvalidProviderRunState {
                    provider_run_id: provider_run.id().to_string(),
                    state: provider_run.state(),
                    operation: "steer queued prompt",
                });
            }
            provider_run.id().to_string()
        };
        let (_, queued_prompts) = self.prompt_state_owner.state_parts(&session, agent_id);
        let queued_prompt = queued_prompts
            .iter()
            .find(|prompt| prompt.id() == prompt_id)
            .cloned()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "steer queued prompt",
                message: format!(
                    "queued prompt `{prompt_id}` was not found for agent `{agent_id}`"
                ),
            })?;
        if queued_prompt.workflow_run_id().is_some() {
            return Err(DaemonError::LocalTransport {
                operation: "steer queued prompt",
                message: "workflow queued prompts cannot be steered manually".to_string(),
            });
        }
        Ok(QueuedPromptSteerContext {
            session,
            agent: target_agent,
            active_prompt,
            provider_run_id,
            queued_prompt,
        })
    }

    pub fn prepare_remote_queued_prompt_steer(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
        expected_reservation: Option<u64>,
    ) -> Result<Option<RemoteQueuedPromptSteerPreparation>, DaemonError> {
        let context = self.queued_prompt_steer_context(
            session_id,
            agent_id,
            attachment_id,
            prompt_id,
            expected_reservation,
        )?;
        let Some(remote_execution) = context.agent.remote_execution().cloned() else {
            return Ok(None);
        };
        // Asked again after each wait: the person may have stopped the turn meanwhile.
        if context.active_prompt.status() != crate::session::PromptStatus::Running {
            return Err(DaemonError::LocalTransport {
                operation: "steer remote queued prompt",
                message: format!(
                    "the turn `{}` is no longer running",
                    context.active_prompt.id()
                ),
            });
        }
        Ok(Some(RemoteQueuedPromptSteerPreparation {
            remote_execution,
            target_active_prompt_id: context.active_prompt.id().to_string(),
            provider_run_id: context.provider_run_id,
            prompt: context.queued_prompt,
        }))
    }

    pub fn reserve_remote_queued_prompt_steer(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
        prepared: &RemoteQueuedPromptSteerPreparation,
    ) -> Result<u64, DaemonError> {
        let context =
            self.queued_prompt_steer_context(session_id, agent_id, attachment_id, prompt_id, None)?;
        if context.active_prompt.id() != prepared.target_active_prompt_id
            || context.provider_run_id != prepared.provider_run_id
            || context.agent.remote_execution() != Some(&prepared.remote_execution)
            || context.queued_prompt != prepared.prompt
        {
            return Err(DaemonError::LocalTransport {
                operation: "steer remote queued prompt",
                message: "queued prompt, active turn, or remote binding changed before reservation"
                    .to_string(),
            });
        }
        self.prompt_state_owner.reserve_queued_prompt_remote_steer(
            &context.session,
            agent_id,
            context.active_prompt.id(),
            &context.queued_prompt,
        )
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keeps the existing session, worker and lease binding fields explicit without a second protocol representation."
    )]
    pub fn mark_remote_queued_prompt_steer_uncertain(
        &self,
        session_id: &str,
        agent_id: &str,
        expected_prompt: &crate::session::PromptQueueItem,
        reservation: u64,
        target_home_prompt_id: String,
        worker_provider_run_id: Option<String>,
        worker_kernel_id: String,
        worker_machine_id: String,
        execution_lease_id: String,
        leased_agent_id: String,
    ) -> Result<(), DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let (_, mut queued_prompts) = self.prompt_state_owner.state_parts(&session, agent_id);
        let Some(current_prompt) = queued_prompts
            .iter_mut()
            .find(|prompt| prompt.id() == expected_prompt.id())
        else {
            return Err(DaemonError::LocalTransport {
                operation: "persist uncertain remote queued prompt steer",
                message: format!(
                    "queued prompt `{}` disappeared before its uncertain steer could be persisted",
                    expected_prompt.id()
                ),
            });
        };
        if current_prompt != expected_prompt
            || !current_prompt.remote_steer_reservation_matches(reservation)
            || !current_prompt.mark_remote_steer_outcome_uncertain(
                reservation,
                target_home_prompt_id,
                worker_provider_run_id,
                worker_kernel_id,
                worker_machine_id,
                execution_lease_id,
                leased_agent_id,
            )
        {
            return Err(DaemonError::LocalTransport {
                operation: "persist uncertain remote queued prompt steer",
                message: format!(
                    "queued prompt `{}` no longer matches the in-flight steer reservation",
                    expected_prompt.id()
                ),
            });
        }
        self.mirror_prompt_owner_agent_state(session_id, agent_id)
    }

    pub fn clear_remote_queued_prompt_steer_uncertainty(
        &self,
        session_id: &str,
        agent_id: &str,
        expected_prompt: &crate::session::PromptQueueItem,
        reservation: u64,
    ) -> Result<(), DaemonError> {
        let prompt_id = expected_prompt.id();
        let session = self.session_store.get_session(session_id)?;
        let (_, mut queued_prompts) = self.prompt_state_owner.state_parts(&session, agent_id);
        let Some(current_prompt) = queued_prompts
            .iter_mut()
            .find(|prompt| prompt.id() == prompt_id)
        else {
            return Err(DaemonError::LocalTransport {
                operation: "clear rejected remote queued prompt steer",
                message: format!(
                    "queued prompt `{prompt_id}` disappeared before rejection was persisted"
                ),
            });
        };
        if current_prompt != expected_prompt {
            return Err(DaemonError::LocalTransport {
                operation: "clear rejected remote queued prompt steer",
                message: format!(
                    "queued prompt `{prompt_id}` changed before rejection was persisted"
                ),
            });
        }
        let restore_prompt = current_prompt.clone();
        let Some(uncertainty) = current_prompt.clear_remote_steer_outcome_uncertainty(reservation)
        else {
            return Err(DaemonError::LocalTransport {
                operation: "clear rejected remote queued prompt steer",
                message: format!(
                    "queued prompt `{prompt_id}` no longer matches the uncertain steer reservation"
                ),
            });
        };
        let persisted = self.mirror_prompt_owner_agent_state(session_id, agent_id);
        if persisted.is_err() {
            let _ = restore_prompt.mark_remote_steer_outcome_uncertain(
                reservation,
                uncertainty.0,
                uncertainty.1,
                uncertainty.2,
                uncertainty.3,
                uncertainty.4,
                uncertainty.5,
            );
        }
        persisted
    }

    // Receipt settlement must distinguish a handoff from queued cancellation,
    // including when the receipt is associated after the prompt leaves the queue.
    fn persist_queued_prompt_steer_handoff(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        target_prompt_id: &str,
    ) -> Result<(), DaemonError> {
        // The steered prompt has no turn of its own, so its answer is read from the receiving one.
        let target_task_id = self
            .durable_state_store
            .agent_turn_or_continuation_task(session_id, agent_id, target_prompt_id)?
            .map(|task| task.task_id);
        self.durable_state_store.append_event(
            "session.prompt.steered",
            Some(session_id.to_string()),
            serde_json::json!({
                "agent_id": agent_id,
                "prompt_id": prompt_id,
                "target_prompt_id": target_prompt_id,
                "target_task_id": target_task_id,
            }),
        )?;
        Ok(())
    }

    fn commit_queued_prompt_steer(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
        context: QueuedPromptSteerContext,
        commit: QueuedSteerCommit,
    ) -> Result<crate::app::KernelQueuedPromptSteer, DaemonError> {
        let target_active_prompt_id = context.active_prompt.id().to_string();
        let source_attachment_id = self.promoted_prompt_source_attachment_id(
            session_id,
            context.queued_prompt.source_attachment_id(),
        )?;
        let sequence = match commit {
            QueuedSteerCommit::Recorded { sequence } => sequence,
            QueuedSteerCommit::Sent => self.append_steering_prompt_history(
                session_id,
                &context.provider_run_id,
                &target_active_prompt_id,
                &source_attachment_id,
                agent_id,
                context.queued_prompt.id(),
                context.queued_prompt.prompt(),
                context.queued_prompt.attachments(),
                context.queued_prompt.prompt_origin(),
            )?,
        };
        self.persist_queued_prompt_steer_handoff(
            session_id,
            agent_id,
            prompt_id,
            &target_active_prompt_id,
        )?;
        let prompt = self
            .prompt_state_owner
            .remove_queued_prompt(&context.session, agent_id, prompt_id)
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "steer queued prompt",
                message: format!(
                    "queued prompt `{prompt_id}` was not found for agent `{agent_id}`"
                ),
            })?;
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        self.echo_steering_prompt_to_other_attachments(
            session_id,
            &context.provider_run_id,
            agent_id,
            prompt.id(),
            &source_attachment_id,
            attachment_id,
            prompt.prompt(),
            prompt.attachments(),
            prompt.prompt_origin(),
            Some(sequence),
        );
        self.record_internal_notice(
            session_id,
            Some(&context.provider_run_id),
            self.other_attachment_ids(session_id, attachment_id),
            format!(
                "Attachment `{}` steered queued prompt `{}` to agent `{}`.",
                attachment_id,
                prompt.id(),
                agent_id
            ),
        );
        let session = self.session_snapshot(session_id)?;
        Ok(crate::app::KernelQueuedPromptSteer { prompt, session })
    }

    /// The steer without its provider write, for tests of what follows it.
    #[cfg(any(test, feature = "test-support"))]
    pub fn steer_queued_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
    ) -> Result<crate::app::KernelQueuedPromptSteer, DaemonError> {
        let prepared =
            self.prepare_local_queued_prompt_steer(session_id, agent_id, attachment_id, prompt_id)?;
        self.finish_sent_queued_prompt_steer(&prepared)
    }

    /// An agent acting on a notification needs its lineage from the first
    /// moment, so it is bound before the provider write.
    pub fn bind_local_queued_prompt_steer_lineage(
        &self,
        prepared: &LocalQueuedPromptSteerPreparation,
    ) -> Result<(), DaemonError> {
        let context = &prepared.context;
        if context.queued_prompt.prompt_origin() != crate::session::PromptOrigin::Notification {
            return Ok(());
        }
        self.durable_state_store.bind_agent_notification_steer(
            &prepared.dispatch.session_id,
            context.queued_prompt.id(),
            context.active_prompt.id(),
        )
    }

    pub fn finish_sent_queued_prompt_steer(
        &self,
        prepared: &LocalQueuedPromptSteerPreparation,
    ) -> Result<crate::app::KernelQueuedPromptSteer, DaemonError> {
        self.commit_queued_prompt_steer(
            &prepared.dispatch.session_id,
            &prepared.dispatch.agent_id,
            &prepared.attachment_id,
            &prepared.dispatch.prompt_id,
            prepared.context.clone(),
            QueuedSteerCommit::Sent,
        )
    }

    /// Persists the intent to steer before the provider write, so a crash
    /// between the provider receiving the message and the queue removal can
    /// never replay the firing.
    pub fn hold_local_queued_prompt_steer(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
        submitted: bool,
    ) -> Result<(), DaemonError> {
        let session_id = &dispatch.session_id;
        let agent_id = &dispatch.agent_id;
        let session = self.session_store.get_session(session_id)?;
        if !self
            .prompt_state_owner
            .set_queued_prompt_local_steer_submitted(
                &session,
                agent_id,
                &dispatch.prompt_id,
                submitted,
            )
        {
            return Err(DaemonError::LocalTransport {
                operation: "persist queued prompt steer intent",
                message: format!(
                    "queued prompt `{}` disappeared before its steer could be recorded",
                    dispatch.prompt_id
                ),
            });
        }
        self.mirror_prompt_owner_agent_state(session_id, agent_id)
    }

    /// The firing counts as sent, and an unconfirmed delivery is remembered
    /// for the person to resend. This must be durable before the queued copy
    /// leaves the queue: a stop in between would otherwise leave an overdue
    /// trigger without its firing, and it would fire a second time.
    pub fn settle_steered_firing(
        &self,
        session_id: &str,
        trigger_id: Option<&str>,
        prompt_id: &str,
        unconfirmed: Option<crate::session::TriggerDelivery>,
    ) -> Result<(), DaemonError> {
        let mut sessions = self.session_store.write();
        let before = sessions.get_session(session_id)?;
        let settled = (|| {
            let already_settled = self
                .durable_state_store
                .trigger_firing_settled(session_id, prompt_id)?
                || before
                    .trigger_deliveries()
                    .iter()
                    .any(|delivery| delivery.prompt_id() == prompt_id);
            sessions.settle_steered_firing(
                session_id,
                if already_settled { None } else { trigger_id },
                crate::session::unix_epoch_ms(),
                unconfirmed,
            )?;
            let session = sessions.get_session(session_id)?.durable_runtime_snapshot();
            self.durable_state_store.append_event(
                "session.updated",
                Some(session_id.to_string()),
                serde_json::json!({"session": session, "reason": "agent_trigger_fired", "settled_trigger_prompt_id": prompt_id}),
            )?;
            Ok(())
        })();
        if settled.is_err() {
            sessions.restore_session(before);
        }
        settled
    }

    /// Once its transient operation ends, a submitted steer may already sit
    /// in the provider's turn. Reconcile its durable hold without replaying it.
    pub fn reconcile_inactive_local_steers(&self) -> Vec<(String, String, String)> {
        let mut dropped = Vec::new();
        // Only a Room holding a submitted steer is copied; the scan costs no more per Room.
        let holding_rooms: Vec<String> = self
            .session_store
            .read()
            .all_session_refs()
            .filter(|session| {
                session.prompt_states().values().any(|prompt_state| {
                    prompt_state
                        .queued_prompts()
                        .iter()
                        .any(|prompt| prompt.local_steer_submitted())
                })
            })
            .map(|session| session.id().to_owned())
            .collect();
        for room in holding_rooms {
            let Ok(session) = self.session_store.get_session(&room) else {
                continue;
            };
            for (agent_id, prompt_state) in session.prompt_states() {
                for prompt in prompt_state.queued_prompts() {
                    if !prompt.local_steer_submitted() {
                        continue;
                    }
                    let Some(reservation) = prompt.reserve_remote_steer() else {
                        continue;
                    };
                    let _claim = super::prompt_dispatch::RemoteQueuedPromptSteerReservation::new(
                        prompt.clone(),
                        reservation,
                    );
                    // The original operation could have finished between the
                    // session snapshot and this claim. Never revive its row.
                    let (_, current_queue) =
                        self.prompt_state_owner.state_parts(&session, agent_id);
                    let Some(prompt) = current_queue.iter().find(|current| {
                        current.id() == prompt.id()
                            && current.local_steer_submitted()
                            && current.remote_steer_reservation_matches(reservation)
                    }) else {
                        continue;
                    };
                    if let Some(trigger_id) = prompt.agent_trigger_id() {
                        // This hold was created by Steer, even if its trigger
                        // has since retired or its policy has been changed.
                        let busy_policy = crate::session::AgentTriggerBusyPolicy::Steer;
                        if let Err(error) = self.settle_steered_firing(
                            session.id(),
                            prompt.trigger_resend_of().is_none().then_some(trigger_id),
                            prompt.id(),
                            Some(crate::session::TriggerDelivery::not_confirmed(
                                prompt.id(),
                                trigger_id,
                                agent_id,
                                prompt.prompt_origin(),
                                prompt.prompt(),
                                busy_policy,
                                crate::session::unix_epoch_ms(),
                            )),
                        ) {
                            crate::logging::error_with_fields(
                                "durable_state.recovery",
                                "failed to settle a submitted steer; retaining its delivery hold",
                                serde_json::json!({
                                    "session_id": session.id(),
                                    "prompt_id": prompt.id(),
                                    "error": error.to_string(),
                                }),
                            );
                            continue;
                        }
                    } else if let Err(error) =
                        self.record_stopped_queued_prompt_steer(session.id(), agent_id, prompt)
                    {
                        crate::logging::error_with_fields(
                            "durable_state.recovery",
                            "failed to show a message whose sending was cut off; keeping its delivery hold",
                            serde_json::json!({
                                "session_id": session.id(),
                                "prompt_id": prompt.id(),
                                "error": error.to_string(),
                            }),
                        );
                        continue;
                    }
                    let held_position = current_queue
                        .iter()
                        .position(|current| current.id() == prompt.id());
                    let Some(removed) = self.prompt_state_owner.remove_queued_prompt(
                        &session,
                        agent_id,
                        prompt.id(),
                    ) else {
                        continue;
                    };
                    match self.mirror_prompt_owner_agent_state(session.id(), agent_id) {
                        Ok(()) => {
                            crate::logging::warn_with_fields(
                                "durable_state.recovery",
                                "settled a held steer without replaying it; it may already have reached the agent",
                                serde_json::json!({
                                    "session_id": session.id(),
                                    "agent_id": agent_id,
                                    "prompt_id": removed.id(),
                                }),
                            );
                            dropped.push((
                                session.id().to_string(),
                                agent_id.to_string(),
                                removed.id().to_string(),
                            ));
                        }
                        Err(error) => {
                            crate::logging::error_with_fields(
                                "durable_state.recovery",
                                "failed to persist the removal of a held queued steer; keeping the hold for the next maintenance tick",
                                serde_json::json!({
                                    "session_id": session.id(),
                                    "agent_id": agent_id,
                                    "prompt_id": removed.id(),
                                    "error": error.to_string(),
                                }),
                            );
                            // The durable queue still holds the firing. Without it here
                            // too, no later pass would find the hold and the prompts
                            // behind it would never be woken.
                            self.prompt_state_owner.restore_queued_prompt(
                                &session,
                                agent_id,
                                held_position.unwrap_or(0),
                                removed,
                            );
                            let (active_prompt, queued_prompts) =
                                self.prompt_state_owner.state_parts(&session, agent_id);
                            if let Err(error) = self.session_store.mirror_agent_prompt_state(
                                session.id(),
                                agent_id,
                                active_prompt,
                                queued_prompts,
                            ) {
                                crate::logging::error_with_fields(
                                    "durable_state.recovery",
                                    "failed to restore the session view of a held queued steer",
                                    serde_json::json!({
                                        "session_id": session.id(),
                                        "agent_id": agent_id,
                                        "error": error.to_string(),
                                    }),
                                );
                            }
                        }
                    }
                }
            }
        }
        dropped
    }

    /// Chariox stopped inside the provider write of a "send now": nobody knows
    /// whether the agent has the message. It is not sent again by itself, so
    /// the transcript keeps its text and says so.
    fn record_stopped_queued_prompt_steer(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let active = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id);
        let run_id = active
            .as_ref()
            .and_then(|active| active.durable_delivery_provider_run_id())
            .unwrap_or_default();
        let turn_prompt_id = active.as_ref().map_or(prompt.id(), |active| active.id());
        self.append_steering_prompt_history(
            session_id,
            run_id,
            turn_prompt_id,
            prompt.source_attachment_id(),
            agent_id,
            prompt.id(),
            prompt.prompt(),
            prompt.attachments(),
            prompt.prompt_origin(),
        )?;
        self.record_steer_delivery_note(
            session_id,
            agent_id,
            run_id,
            turn_prompt_id,
            steer_delivery_notes::CHARIOX_STOPPED,
        );
        Ok(())
    }

    /// Nobody can say whether the agent has the message that was just recorded as sent: the person
    /// reads that directly after it, and decides whether to send it again.
    pub fn note_unconfirmed_queued_prompt_steer(
        &self,
        prepared: &LocalQueuedPromptSteerPreparation,
    ) {
        let (session_id, agent_id) = (&prepared.dispatch.session_id, &prepared.dispatch.agent_id);
        let turn_prompt_id = prepared.context.active_prompt.id();
        let turn_runs = self
            .session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| {
                self.prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
            })
            .is_some_and(|active| {
                active.id() == turn_prompt_id
                    && active.status() == crate::session::PromptStatus::Running
            });
        self.record_steer_delivery_note(
            session_id,
            agent_id,
            &prepared.context.provider_run_id,
            turn_prompt_id,
            if turn_runs {
                steer_delivery_notes::NOT_CONFIRMED_IN_TIME
            } else {
                steer_delivery_notes::TURN_ENDED_FIRST
            },
        );
    }

    fn record_steer_delivery_note(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
        turn_prompt_id: &str,
        note: &'static str,
    ) {
        self.record_notice_entry_in_turn(
            crate::history::SessionHistoryEntry::notice(
                session_id,
                (!provider_run_id.is_empty()).then_some(provider_run_id),
                Some(agent_id),
                note,
            )
            .with_notice_kind(crate::history::RuntimeNoticeKind::Error)
            .with_notice_reason(crate::history::SessionHistoryNoticeReason::SteerUnconfirmed),
            self.attachment_store
                .list_session_attachment_ids(session_id),
            Some(turn_prompt_id),
        );
    }

    /// Shows the firing in the transcript before the provider write, so it
    /// exists even when the kernel stops before the steer is recorded.
    pub fn record_local_queued_prompt_steer(
        &self,
        prepared: &LocalQueuedPromptSteerPreparation,
    ) -> Result<u64, DaemonError> {
        let context = &prepared.context;
        self.append_steering_prompt_history(
            &prepared.dispatch.session_id,
            &context.provider_run_id,
            context.active_prompt.id(),
            &prepared.dispatch.source_attachment_id,
            &prepared.dispatch.agent_id,
            context.queued_prompt.id(),
            context.queued_prompt.prompt(),
            context.queued_prompt.attachments(),
            context.queued_prompt.prompt_origin(),
        )
    }

    pub fn finish_local_queued_prompt_steer(
        &self,
        prepared: &LocalQueuedPromptSteerPreparation,
        recorded_sequence: u64,
    ) -> Result<crate::app::KernelQueuedPromptSteer, DaemonError> {
        self.commit_queued_prompt_steer(
            &prepared.dispatch.session_id,
            &prepared.dispatch.agent_id,
            &prepared.attachment_id,
            &prepared.dispatch.prompt_id,
            prepared.context.clone(),
            QueuedSteerCommit::Recorded {
                sequence: recorded_sequence,
            },
        )
    }

    fn queued_prompt_steer_dispatch(
        session_id: &str,
        agent_id: &str,
        context: &QueuedPromptSteerContext,
        source_attachment_id: &str,
    ) -> crate::app::KernelPromptDispatch {
        let prompt = &context.queued_prompt;
        crate::app::KernelPromptDispatch {
            session_id: session_id.to_string(),
            provider_run_id: context.provider_run_id.clone(),
            agent_id: agent_id.to_string(),
            prompt_id: prompt.id().to_string(),
            target_active_prompt_id: Some(context.active_prompt.id().to_string()),
            source_attachment_id: source_attachment_id.to_string(),
            prompt: prompt.prompt().to_string(),
            hidden_system_context: prompt.hidden_system_context().to_string(),
            attachments: prompt.attachments().to_vec(),
            prompt_origin: prompt.prompt_origin(),
            external_provider: prompt.external_provider().map(str::to_string),
            external_provider_session_id: prompt.external_provider_session_id().map(str::to_string),
            external_provider_turn_id: prompt.external_provider_turn_id().map(str::to_string),
            steering: true,
        }
    }

    pub fn prepare_local_queued_prompt_steer(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
    ) -> Result<LocalQueuedPromptSteerPreparation, DaemonError> {
        let context =
            self.queued_prompt_steer_context(session_id, agent_id, attachment_id, prompt_id, None)?;
        if context.agent.remote_execution().is_some() {
            return Err(DaemonError::LocalTransport {
                operation: "steer queued prompt",
                message: "agent moved to a remote worker before local steer preparation".into(),
            });
        }
        let source_attachment_id = self.promoted_prompt_source_attachment_id(
            session_id,
            context.queued_prompt.source_attachment_id(),
        )?;
        let dispatch = Self::queued_prompt_steer_dispatch(
            session_id,
            agent_id,
            &context,
            &source_attachment_id,
        );
        // The existing queue-owner reservation prevents completion from promoting
        // this firing while delivery waits for the provider lane. The durable
        // queue entry remains present until acceptance; dropping preparation on
        // any refusal or cancellation releases the reservation.
        let reservation = self.prompt_state_owner.reserve_queued_prompt_remote_steer(
            &context.session,
            agent_id,
            context.active_prompt.id(),
            &context.queued_prompt,
        )?;
        Ok(LocalQueuedPromptSteerPreparation {
            context,
            attachment_id: attachment_id.to_string(),
            reservation,
            dispatch,
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keeps the existing session, worker and lease binding fields explicit without a second protocol representation."
    )]
    pub fn finish_remote_queued_prompt_steer(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        prepared: &RemoteQueuedPromptSteerPreparation,
        expected_binding: &crate::agent::RemoteAgentBinding,
        reservation: u64,
        provider_run_id: &str,
    ) -> Result<crate::app::KernelQueuedPromptSteer, DaemonError> {
        if provider_run_id != prepared.provider_run_id {
            return Err(DaemonError::LocalTransport {
                operation: "steer remote queued prompt",
                message: "steer receipt selected another provider run".into(),
            });
        }

        if !prepared
            .prompt
            .remote_steer_reservation_matches(reservation)
        {
            return Err(DaemonError::LocalTransport {
                operation: "steer remote queued prompt",
                message: "remote queued prompt steer no longer owns its reservation".to_string(),
            });
        }
        let session = self.session_store.get_session(session_id)?;
        let current_agent = self.agent_store.get_agent(agent_id)?;
        if !remote_steer_binding_identity_matches(
            current_agent.remote_execution(),
            Some(expected_binding),
        ) {
            return Err(DaemonError::LocalTransport {
                operation: "steer remote queued prompt",
                message: "remote binding changed while the queued steer was in flight".to_string(),
            });
        }
        let (_, queued_prompts) = self.prompt_state_owner.state_parts(&session, agent_id);
        let Some(current_prompt) = queued_prompts.iter().find(|prompt| {
            prompt.id() == prepared.prompt.id()
                && prompt.remote_steer_reservation_matches(reservation)
        }) else {
            return Err(DaemonError::LocalTransport {
                operation: "steer remote queued prompt",
                message: format!(
                    "queued prompt `{}` no longer owns its reservation",
                    prepared.prompt.id()
                ),
            });
        };
        if current_prompt != &prepared.prompt {
            return Err(DaemonError::LocalTransport {
                operation: "steer remote queued prompt",
                message: format!(
                    "queued prompt `{}` changed while its remote steer was in flight",
                    prepared.prompt.id()
                ),
            });
        }
        let source_attachment_id = self.promoted_prompt_source_attachment_id(
            session_id,
            prepared.prompt.source_attachment_id(),
        )?;
        let sequence = self.append_steering_prompt_history(
            session_id,
            provider_run_id,
            &prepared.target_active_prompt_id,
            &source_attachment_id,
            agent_id,
            prepared.prompt.id(),
            prepared.prompt.prompt(),
            prepared.prompt.attachments(),
            prepared.prompt.prompt_origin(),
        )?;
        self.persist_queued_prompt_steer_handoff(
            session_id,
            agent_id,
            prepared.prompt.id(),
            &prepared.target_active_prompt_id,
        )?;
        let prompt = self
            .prompt_state_owner
            .remove_queued_prompt(&session, agent_id, prepared.prompt.id())
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "steer remote queued prompt",
                message: format!(
                    "queued prompt `{}` disappeared before commit",
                    prepared.prompt.id()
                ),
            })?;
        let _ = prompt.release_remote_steer(reservation);
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        let projected_provider_run_id = crate::provider::projected_leased_provider_run_id(
            &prepared.remote_execution.leased_agent_id,
            provider_run_id,
        );
        self.echo_steering_prompt_to_other_attachments(
            session_id,
            &projected_provider_run_id,
            agent_id,
            prompt.id(),
            &source_attachment_id,
            attachment_id,
            prompt.prompt(),
            prompt.attachments(),
            prompt.prompt_origin(),
            Some(sequence),
        );
        self.record_internal_notice(
            session_id,
            Some(&projected_provider_run_id),
            self.other_attachment_ids(session_id, attachment_id),
            format!(
                "Attachment `{attachment_id}` steered queued prompt `{}` to agent `{agent_id}`.",
                prompt.id()
            ),
        );
        let session = self.session_snapshot(session_id)?;
        Ok(crate::app::KernelQueuedPromptSteer { prompt, session })
    }

    pub fn reconcile_remote_queued_prompt_steer_receipt(
        &self,
        session_id: &str,
        agent_id: &str,
        queued_prompt_id: &str,
        receipt: &crate::transport::relay_peer::LeasedPromptReceipt,
    ) -> Result<RemoteQueuedPromptSteerReceiptSettlement, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let (_, queued_prompts) = self.prompt_state_owner.state_parts(&session, agent_id);
        let Some(queued_prompt) = queued_prompts
            .iter()
            .find(|prompt| prompt.id() == queued_prompt_id)
            .cloned()
        else {
            return Ok(RemoteQueuedPromptSteerReceiptSettlement::AlreadySettled);
        };
        if receipt.home_prompt_id != queued_prompt_id {
            return Err(DaemonError::LocalTransport {
                operation: "reconcile remote queued prompt steer",
                message: "worker receipt names a different queued prompt".to_string(),
            });
        }
        let Some(target_home_prompt_id) = receipt.target_home_prompt_id.as_deref() else {
            return Err(DaemonError::LocalTransport {
                operation: "reconcile remote queued prompt steer",
                message: "worker receipt omitted the target home prompt identity".to_string(),
            });
        };
        let Some(execution_lease_id) = receipt.execution_lease_id.as_deref() else {
            return Err(DaemonError::LocalTransport {
                operation: "reconcile remote queued prompt steer",
                message: "worker receipt omitted the execution lease identity".to_string(),
            });
        };
        let Some((
            expected_target_home_prompt_id,
            expected_worker_run_id,
            worker_kernel_id,
            worker_machine_id,
            expected_execution_lease_id,
            leased_agent_id,
        )) = queued_prompt.remote_steer_outcome_uncertainty()
        else {
            return Err(DaemonError::LocalTransport {
                operation: "reconcile remote queued prompt steer",
                message: "queued prompt has no durable uncertain-steer identity".to_string(),
            });
        };
        if expected_worker_run_id.as_deref() != Some(receipt.worker_provider_run_id.as_str())
            || expected_target_home_prompt_id != target_home_prompt_id
            || expected_execution_lease_id != execution_lease_id
        {
            return Err(DaemonError::LocalTransport {
                operation: "reconcile remote queued prompt steer",
                message:
                    "worker receipt conflicts with the durable queued-steer target, run, or lease"
                        .to_string(),
            });
        }
        if receipt.phase == crate::transport::relay_peer::LeasedPromptReceiptPhase::SteerDispatching
        {
            return Ok(RemoteQueuedPromptSteerReceiptSettlement::Pending);
        }
        match receipt.phase {
            crate::transport::relay_peer::LeasedPromptReceiptPhase::SteerAccepted => {
                let source_attachment_id = self.promoted_prompt_source_attachment_id(
                    session_id,
                    queued_prompt.source_attachment_id(),
                )?;
                let projected_provider_run_id = crate::provider::projected_leased_provider_run_id(
                    &leased_agent_id,
                    &receipt.worker_provider_run_id,
                );
                // The stable prompt merge key makes this idempotent if a crash
                // happens after history append but before the queue commit.
                self.append_steering_prompt_history(
                    session_id,
                    &receipt.worker_provider_run_id,
                    target_home_prompt_id,
                    &source_attachment_id,
                    agent_id,
                    queued_prompt_id,
                    queued_prompt.prompt(),
                    queued_prompt.attachments(),
                    queued_prompt.prompt_origin(),
                )?;
                self.persist_queued_prompt_steer_handoff(
                    session_id,
                    agent_id,
                    queued_prompt_id,
                    target_home_prompt_id,
                )?;
                self.prompt_state_owner
                    .remove_queued_prompt(&session, agent_id, queued_prompt_id)
                    .ok_or_else(|| DaemonError::LocalTransport {
                        operation: "reconcile remote queued prompt steer",
                        message: format!(
                            "queued prompt `{queued_prompt_id}` disappeared before receipt settlement"
                        ),
                    })?;
                self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
                self.record_internal_notice(
                    session_id,
                    Some(&projected_provider_run_id),
                    self.other_attachment_ids(session_id, &source_attachment_id),
                    format!(
                        "Recovered accepted queued steer `{queued_prompt_id}` from its exact worker receipt."
                    ),
                );
                Ok(RemoteQueuedPromptSteerReceiptSettlement::Accepted)
            }
            crate::transport::relay_peer::LeasedPromptReceiptPhase::SteerRejected => {
                let (_, mut queued_prompts) =
                    self.prompt_state_owner.state_parts(&session, agent_id);
                let Some(current_prompt) = queued_prompts
                    .iter_mut()
                    .find(|prompt| prompt.id() == queued_prompt_id)
                else {
                    return Ok(RemoteQueuedPromptSteerReceiptSettlement::AlreadySettled);
                };
                if current_prompt != &queued_prompt
                    || !current_prompt.clear_remote_steer_outcome_uncertainty_for_receipt(
                        target_home_prompt_id,
                        &receipt.worker_provider_run_id,
                        &worker_kernel_id,
                        &worker_machine_id,
                        execution_lease_id,
                        &leased_agent_id,
                    )
                {
                    return Err(DaemonError::LocalTransport {
                        operation: "reconcile remote queued prompt steer",
                        message: "exact rejection receipt could not release the durable queue hold"
                            .to_string(),
                    });
                }
                self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
                Ok(RemoteQueuedPromptSteerReceiptSettlement::Rejected)
            }
            crate::transport::relay_peer::LeasedPromptReceiptPhase::AdmissionRejected(
                crate::transport::relay_peer::LeasedPromptRejection::Interrupted,
            ) => self.settle_held_remote_steer_unconfirmed(session_id, agent_id, queued_prompt_id),
            _ => Err(DaemonError::LocalTransport {
                operation: "reconcile remote queued prompt steer",
                message: "worker returned a prompt receipt without a queued-steer outcome"
                    .to_string(),
            }),
        }
    }

    /// The turn a held message was sent into, while the agent still runs it. A turn is over once
    /// the prompt owner no longer holds it as the agent's active prompt.
    pub fn held_remote_steer_turn_runs(
        &self,
        session_id: &str,
        agent_id: &str,
        queued_prompt_id: &str,
    ) -> bool {
        let Ok(session) = self.session_store.get_session(session_id) else {
            return false;
        };
        let (active, queued) = self.prompt_state_owner.state_parts(&session, agent_id);
        queued
            .iter()
            .find(|prompt| prompt.id() == queued_prompt_id)
            .and_then(crate::session::PromptQueueItem::remote_steer_outcome_uncertainty)
            .is_some_and(|(target, ..)| active.is_some_and(|active| active.id() == target))
    }

    /// Ends the hold of a message when nobody can say whether the agent on the other machine has
    /// it. It is not sent again by itself: the transcript keeps its text and says so.
    pub fn settle_held_remote_steer_unconfirmed(
        &self,
        session_id: &str,
        agent_id: &str,
        queued_prompt_id: &str,
    ) -> Result<RemoteQueuedPromptSteerReceiptSettlement, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let (_, queued) = self.prompt_state_owner.state_parts(&session, agent_id);
        let Some((position, prompt)) = queued
            .iter()
            .enumerate()
            .find(|(_, prompt)| prompt.id() == queued_prompt_id)
        else {
            return Ok(RemoteQueuedPromptSteerReceiptSettlement::AlreadySettled);
        };
        let Some((target_prompt_id, worker_run_id, _, _, _, leased_agent_id)) =
            prompt.remote_steer_outcome_uncertainty()
        else {
            return Ok(RemoteQueuedPromptSteerReceiptSettlement::AlreadySettled);
        };
        let worker_run_id = worker_run_id.unwrap_or_default();
        self.append_steering_prompt_history(
            session_id,
            &worker_run_id,
            &target_prompt_id,
            prompt.source_attachment_id(),
            agent_id,
            prompt.id(),
            prompt.prompt(),
            prompt.attachments(),
            prompt.prompt_origin(),
        )?;
        if let Some(trigger_id) = prompt.agent_trigger_id() {
            self.settle_steered_firing(
                session_id,
                prompt.trigger_resend_of().is_none().then_some(trigger_id),
                prompt.id(),
                Some(crate::session::TriggerDelivery::not_confirmed(
                    prompt.id(),
                    trigger_id,
                    agent_id,
                    prompt.prompt_origin(),
                    prompt.prompt(),
                    crate::session::AgentTriggerBusyPolicy::Steer,
                    crate::session::unix_epoch_ms(),
                )),
            )?;
        }
        self.persist_queued_prompt_steer_handoff(
            session_id,
            agent_id,
            prompt.id(),
            &target_prompt_id,
        )?;
        let Some(removed) =
            self.prompt_state_owner
                .remove_queued_prompt(&session, agent_id, prompt.id())
        else {
            return Ok(RemoteQueuedPromptSteerReceiptSettlement::AlreadySettled);
        };
        if let Err(error) = self.mirror_prompt_owner_agent_state(session_id, agent_id) {
            // The stored queue still holds the message: keep it here too, for the next attempt.
            self.prompt_state_owner
                .restore_queued_prompt(&session, agent_id, position, removed);
            return Err(error);
        }
        let run_id = if worker_run_id.is_empty() {
            worker_run_id
        } else {
            crate::provider::projected_leased_provider_run_id(&leased_agent_id, &worker_run_id)
        };
        self.record_steer_delivery_note(
            session_id,
            agent_id,
            &run_id,
            &target_prompt_id,
            steer_delivery_notes::TURN_ENDED_FIRST,
        );
        Ok(RemoteQueuedPromptSteerReceiptSettlement::Unconfirmed)
    }

    pub fn cancel_queued_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
    ) -> Result<crate::app::KernelQueuedPromptCancellation, DaemonError> {
        let _ = self.ensure_attachment_in_session(session_id, attachment_id)?;
        self.cancel_queued_prompt_of_any_window(session_id, agent_id, attachment_id, prompt_id)
    }

    /// As `cancel_queued_prompt`, for a caller with its own authority over the prompt:
    /// `attachment_id` is only the window that sent it, and that may be gone.
    pub fn cancel_queued_prompt_of_any_window(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
    ) -> Result<crate::app::KernelQueuedPromptCancellation, DaemonError> {
        let target_agent = self.agent_store.get_agent(agent_id)?;
        if target_agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        let session = self.session_store.get_session(session_id)?;
        self.ensure_queued_prompt_manually_mutable(
            &session,
            agent_id,
            prompt_id,
            "cancel queued prompt",
            "cancelled",
        )?;
        #[cfg(any(test, feature = "test-support"))]
        AFTER_MANUAL_QUEUE_CANCEL_CHECK.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook();
            }
        });
        // Queued activation decides under the prompt owner whether the entry's task lets it
        // start; withdrawing the task there while the entry is still queued, either readiness
        // already started the entry, which is then no queued entry to cancel and keeps its task,
        // or it reads the task Cancelled and leaves the entry for its removal below.
        self.prompt_state_owner
            .with_queued_prompt(&session, agent_id, prompt_id, || {
                self.withdraw_queued_catalog_continuation(session_id, agent_id, prompt_id)
            })?;
        self.end_cancelled_queued_prompt(&session, agent_id, attachment_id, prompt_id)
    }

    /// The owner cancelled the task that `prompt_id` continues: its exact queue entry leaves with
    /// it, a workflow node's included, since the task's owner is the one cancelling. Other workflow
    /// prompts stay out of reach of a manual cancellation. The entry's source attachment may be a
    /// workflow run's or a client that left; the task's cancellation already checked the caller.
    pub fn cancel_task_queued_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        // Readiness drops the queued turns of a workflow that no longer runs, this one's as soon
        // as its node stops below: a turn already gone has ended with its task.
        let (_, queued_prompts) = self.prompt_state_owner.state_parts(&session, agent_id);
        let Some(prompt) = queued_prompts
            .into_iter()
            .find(|prompt| prompt.id() == prompt_id)
        else {
            return Ok(());
        };
        Self::ensure_no_remote_steer_in_flight(&prompt, "cancel queued prompt")?;
        // As an active turn's cancellation does, the workflow node it runs for stops and
        // releases its workspace claim while the prompt is still there to match.
        self.workflow_cancel_prompt(session_id, &prompt)?;
        #[cfg(any(test, feature = "test-support"))]
        AFTER_TASK_QUEUED_WORKFLOW_STOP.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook();
            }
        });
        let removed = self
            .remove_cancelled_queued_prompt(&session, agent_id, attachment_id, prompt_id)?
            .is_some();
        if removed || prompt.workflow_run_id().is_some() {
            self.archive_and_publish_terminal_workflow_runs(session_id)?;
        }
        if removed {
            self.session_snapshot(session_id)?;
        }
        Ok(())
    }

    fn end_cancelled_queued_prompt(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
    ) -> Result<crate::app::KernelQueuedPromptCancellation, DaemonError> {
        let prompt = self
            .remove_cancelled_queued_prompt(session, agent_id, attachment_id, prompt_id)?
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "cancel queued prompt",
                message: format!(
                    "queued prompt `{prompt_id}` was not found for agent `{agent_id}`"
                ),
            })?;
        let session = self.session_snapshot(session.id())?;
        Ok(crate::app::KernelQueuedPromptCancellation { prompt, session })
    }

    /// Removes `prompt_id` from the agent's queue as cancelled and tells the Room's other
    /// attachments; `None` when it already left the queue.
    fn remove_cancelled_queued_prompt(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
    ) -> Result<Option<crate::session::PromptQueueItem>, DaemonError> {
        let session_id = session.id();
        let Some(mut prompt) = self
            .prompt_state_owner
            .remove_queued_prompt(session, agent_id, prompt_id)
        else {
            return Ok(None);
        };
        prompt.set_status(crate::session::PromptStatus::Cancelled);
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        super::vault_unlock_requests::notify_queued_prompt_cancelled(session_id, agent_id);
        if !self.room_has_any_queued_prompt(session) {
            self.withdraw_room_vault_unlock_if_unwaited(session_id);
        }
        self.record_internal_notice(
            session_id,
            None,
            self.other_attachment_ids(session_id, attachment_id),
            format!(
                "Attachment `{}` cancelled queued prompt `{}` for agent `{}`.",
                attachment_id,
                prompt.id(),
                agent_id
            ),
        );
        Ok(Some(prompt))
    }

    /// A queued prompt whose Vault unlock timed out, was declined or was cancelled cannot start
    /// without the owner, and nothing else will start it: it ends with the reason in the Room,
    /// so the prompts behind it still get their turn.
    /// Answers the prompt it ended, `None` when it was already gone.
    pub fn end_queued_prompt_without_vault(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        refusal: &DaemonError,
    ) -> Result<Option<crate::session::PromptQueueItem>, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let Some(mut prompt) = self
            .prompt_state_owner
            .remove_queued_prompt(&session, agent_id, prompt_id)
        else {
            return Ok(None);
        };
        prompt.set_status(crate::session::PromptStatus::Cancelled);
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        super::vault_unlock_requests::notify_queued_prompt_cancelled(session_id, agent_id);
        if !self.room_has_any_queued_prompt(&session) {
            self.withdraw_room_vault_unlock_if_unwaited(session_id);
        }
        self.record_error_notice(
            session_id,
            None,
            self.attachment_store.list_session_attachment_ids(session_id),
            format!(
                "Your waiting message did not run: {refusal} Send it again once the Vault is unlocked."
            ),
        );
        Ok(Some(prompt))
    }

    /// While the agent is busy, a queue-mode occurrence joins the notification
    /// prompt already waiting in the agent's queue instead of queueing a turn
    /// of its own. Returns the prompt that now delivers it and whether it joined just
    /// now, or `None` when no such prompt waits and the occurrence needs its own.
    pub fn join_queued_agent_notification(
        &self,
        session_id: &str,
        agent_id: &str,
        trigger_id: &str,
        mut notification: crate::session::QueuedNotification,
        deadline_ms: u64,
    ) -> Result<Option<(String, bool)>, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let Some(trigger) = session
            .agent_triggers()
            .iter()
            .find(|trigger| trigger.id() == trigger_id)
        else {
            return Ok(None);
        };
        if !trigger.enabled()
            || trigger.busy_policy() != crate::session::AgentTriggerBusyPolicy::Queue
            || trigger.responsible_for().is_some()
        {
            return Ok(None);
        }
        notification.batch_instruction = Some(trigger.prompt().to_owned());
        let Some((prompt, changed)) = self.prompt_state_owner.join_queued_notification(
            &session,
            agent_id,
            notification,
            deadline_ms,
            super::agent_inbox_wake_text::coalesced_notification_notice,
        ) else {
            return Ok(None);
        };
        if changed {
            self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
            crate::logging::info_with_fields(
                "daemon.agent_notifications",
                "notification joined the agent's queued notification prompt",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "trigger_id": trigger_id,
                    "prompt_id": prompt.id(),
                    "occurrences": prompt.queued_notifications().len(),
                }),
            );
        }
        Ok(Some((prompt.id().to_string(), changed)))
    }

    pub fn update_queued_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
        prompt_text: &str,
        agent_user: Option<&str>,
    ) -> Result<crate::app::KernelQueuedPromptUpdate, DaemonError> {
        let attachment = self.ensure_attachment_in_session(session_id, attachment_id)?;
        let target_agent = self.agent_store.get_agent(agent_id)?;
        if target_agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        let session = self.session_store.get_session(session_id)?;
        self.ensure_queued_prompt_manually_mutable(
            &session,
            agent_id,
            prompt_id,
            "update queued prompt",
            "updated",
        )?;
        // Row 1465: editing a queued `/goal` edits its pending goal; editing a plain queued prompt
        // into `/goal [--interval N] <objective>` validates and admits the goal on that queued task.
        let (_, queued) = self.prompt_state_owner.state_parts(&session, agent_id);
        let existing_pending_goal = queued
            .iter()
            .find(|queued| queued.id() == prompt_id)
            .and_then(|queued| queued.pending_goal().cloned());
        let (updated_text, pending_goal, newly_admitted_goal) = match existing_pending_goal {
            Some(current) => {
                let (text, goal) =
                    super::agent_goal_runtime::edited_queued_goal(prompt_text, &current)?;
                (text, Some(goal), None)
            }
            None => {
                let goal = super::agent_goal_runtime::parse_goal_prompt(prompt_text)?;
                if goal.is_some() {
                    self.validate_goal_request(
                        session_id,
                        agent_id,
                        attachment_id,
                        prompt_id,
                        agent_user,
                    )?;
                }
                let text = goal
                    .as_ref()
                    .map(|goal| goal.objective.clone())
                    .unwrap_or_else(|| prompt_text.to_string());
                (text, None, goal)
            }
        };
        let owner_user_id = session.owner_user_id().to_string();
        let prompt = self
            .prompt_state_owner
            .update_queued_prompt_with(
                &session,
                agent_id,
                prompt_id,
                updated_text,
                pending_goal,
                &attachment,
                || {
                    if let Some(goal) = newly_admitted_goal.as_ref() {
                        self.start_edited_queued_goal(
                            session_id,
                            agent_id,
                            &owner_user_id,
                            prompt_id,
                            goal,
                        )?;
                    }
                    Ok(())
                },
            )?
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "update queued prompt",
                message: format!(
                    "queued prompt `{prompt_id}` was not found for agent `{agent_id}`"
                ),
            })?;
        self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        self.record_internal_notice(
            session_id,
            None,
            self.other_attachment_ids(session_id, attachment_id),
            format!(
                "Attachment `{}` updated queued prompt `{}` for agent `{}`.",
                attachment_id,
                prompt.id(),
                agent_id
            ),
        );
        let session = self.session_snapshot(session_id)?;
        Ok(crate::app::KernelQueuedPromptUpdate { prompt, session })
    }
}

fn remote_steer_binding_identity_matches(
    current: Option<&crate::agent::RemoteAgentBinding>,
    expected: Option<&crate::agent::RemoteAgentBinding>,
) -> bool {
    let (Some(current), Some(expected)) = (current, expected) else {
        return false;
    };
    current.worker_kernel_id == expected.worker_kernel_id
        && current.worker_machine_id == expected.worker_machine_id
        && current.execution_lease_id == expected.execution_lease_id
        && current.leased_agent_id == expected.leased_agent_id
        && current.relay_url == expected.relay_url
        && current.relay_token == expected.relay_token
}
