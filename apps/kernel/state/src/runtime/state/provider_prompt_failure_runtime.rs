// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Provider prompt failure forwarding, local settlement, and substitute reruns.

use super::owned::OwnedPromptCompletion;
use super::*;

pub(super) enum FailureSettlement {
    Unclaimed,
    Continued,
    Failed,
    SuccessorFailed(DaemonError),
}

#[derive(PartialEq, Eq)]
pub(super) enum FailureOutput {
    ProjectDiagnostic,
    SkipDiagnostic,
    // Liveness writes one notice after it knows whether the next turn started.
    DeferredExit,
}

impl KernelRuntimeState {
    pub async fn fail_owned_provider_prompt(
        &self,
        session_id: &str,
        provider_run_id: &str,
        message: &str,
        project_failure_output: bool,
    ) -> Result<(), DaemonError> {
        self.fail_owned_provider_prompt_with_termination(
            session_id,
            provider_run_id,
            message,
            project_failure_output,
            None,
        )
        .await
    }

    pub async fn fail_owned_provider_prompt_with_termination(
        &self,
        session_id: &str,
        provider_run_id: &str,
        message: &str,
        project_failure_output: bool,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
    ) -> Result<(), DaemonError> {
        self.fail_owned_provider_prompt_with_termination_if_matches(
            session_id,
            provider_run_id,
            message,
            project_failure_output,
            None,
            provider_termination,
            None,
        )
        .await
        .map(|_| ())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn fail_provider_run_for_test(
        &self,
        session_id: &str,
        provider_run_id: &str,
        termination: crate::provider::ProviderRunTermination,
    ) -> Result<(), DaemonError> {
        let message = termination.reason.clone();
        self.fail_owned_provider_prompt_with_termination(
            session_id,
            provider_run_id,
            &message,
            true,
            Some(termination),
        )
        .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep native failure evidence separate from termination and recovery diagnostics"
    )]
    pub async fn fail_owned_provider_prompt_with_termination_if_matches(
        &self,
        session_id: &str,
        provider_run_id: &str,
        message: &str,
        project_failure_output: bool,
        expected_prompt_id: Option<&str>,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
        failure_override: Option<crate::provider::TurnOutcome>,
    ) -> Result<bool, DaemonError> {
        self.settle_provider_failure_if_matches(
            session_id,
            provider_run_id,
            message,
            if project_failure_output {
                FailureOutput::ProjectDiagnostic
            } else {
                FailureOutput::SkipDiagnostic
            },
            expected_prompt_id,
            provider_termination,
            failure_override,
        )
        .await
        .and_then(|result| match result {
            FailureSettlement::SuccessorFailed(error) => Err(error),
            FailureSettlement::Unclaimed => Ok(false),
            FailureSettlement::Continued | FailureSettlement::Failed => Ok(true),
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Keep native failure evidence separate from termination and recovery diagnostics"
    )]
    pub(super) async fn settle_provider_failure_if_matches(
        &self,
        session_id: &str,
        provider_run_id: &str,
        message: &str,
        output: FailureOutput,
        expected_prompt_id: Option<&str>,
        mut provider_termination: Option<crate::provider::ProviderRunTermination>,
        failure_override: Option<crate::provider::TurnOutcome>,
    ) -> Result<FailureSettlement, DaemonError> {
        use super::structured_provider_output_runtime::{
            HISTORY_WRITE_FAILED_TURN_ENDED, HISTORY_WRITE_FAILED_TURN_UNFINISHED,
        };
        let owned = &self.owned;
        let provider_run = owned.ensure_provider_run_in_session(session_id, provider_run_id)?;
        let agent_id = provider_run
            .agent_instance_id()
            .map(str::to_string)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: "provider run has no agent".to_string(),
            })?;
        // MP-08/MP-10: liveness may already have replaced this run and
        // promoted its backlog before an asynchronous dispatch reports failure.
        let session = owned.session_store.get_session(session_id)?;
        let Some(active_prompt) = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
        else {
            return Ok(FailureSettlement::Unclaimed);
        };
        let bound_to_another_run = active_prompt
            .durable_delivery_provider_run_id()
            .is_some_and(|current| current != provider_run_id);
        let ended_run_replaced = provider_run.state() == crate::provider::ProviderRunState::Ended
            && owned
                .provider_store
                .get_run_for_agent(session_id, &agent_id)
                .is_some_and(|current| current.id() != provider_run_id);
        if bound_to_another_run || ended_run_replaced {
            return Ok(FailureSettlement::Unclaimed);
        }
        // The batch has already published its diagnostic. Stop retains the
        // prompt, task and queue until its physical finisher confirms exit.
        if active_prompt.status() == crate::session::PromptStatus::Cancelling {
            return Ok(FailureSettlement::Unclaimed);
        }
        if expected_prompt_id
            .is_some_and(|id| id != active_prompt.id() || active_prompt.is_external())
        {
            return Ok(FailureSettlement::Unclaimed);
        }
        // The step's work is done and stands. The end of its turn is then the normal end, never a
        // failure that asks for the request again, a sign-in recovery or a rerun.
        // A turn whose messages could not be stored still says so.
        let history_lost = failure_override.as_ref().is_some_and(|failure| {
            matches!(
                failure.reason.as_str(),
                HISTORY_WRITE_FAILED_TURN_ENDED | HISTORY_WRITE_FAILED_TURN_UNFINISHED
            )
        });
        if !history_lost
            && owned
                .durable_state_store
                .workflow_step_is_done(&session, &active_prompt)?
        {
            Box::pin(self.settle_owned_provider_prompt(
                session_id,
                provider_run_id,
                false,
                false,
                true,
            ))
            .await?;
            let turn_ended = owned
                .prompt_state_owner
                .active_prompt_for_agent(&owned.session_store.get_session(session_id)?, &agent_id)
                .is_none_or(|prompt| prompt.id() != active_prompt.id());
            if turn_ended {
                return Ok(FailureSettlement::Continued);
            }
        }
        if let Some(termination) = provider_termination.as_mut() {
            termination.reason = owned.scrub_room_provider_diagnostic(
                session_id,
                std::mem::take(&mut termination.reason),
            );
            if let Some(outcome) = termination.failure.as_mut() {
                outcome.reason = owned.scrub_room_provider_diagnostic(
                    session_id,
                    std::mem::take(&mut outcome.reason),
                );
            }
        }
        let guarded_prompt_id = active_prompt.id().to_string();
        // A stop from Health is plain to the person; what the provider printed
        // while its tree was stopped stays in the kernel log.
        let stopped_reason = provider_termination
            .as_ref()
            .filter(|termination| {
                termination.category == crate::provider::ProviderRunTerminationCategory::OutsideEnd
            })
            .map(|termination| termination.reason.clone());
        if stopped_reason.is_some() {
            tracing::info!(
                provider_run_id,
                detail = %crate::secret_redaction::redact_secrets(message),
                "provider turn stopped by a session controller"
            );
        }
        let message = stopped_reason.as_deref().unwrap_or(message);
        // The settled turn always says why it failed. A failure without
        // termination evidence, such as a rejected dispatch, is typed from its
        // text but never becomes evidence of how the provider run ended. Login
        // recovery keeps the same failure for when it ends in a failed turn.
        let mut failure = failure_override
            .or_else(|| {
                provider_termination
                    .as_ref()
                    .and_then(|termination| termination.failure.clone())
            })
            .unwrap_or_else(|| {
                let message = owned.scrub_room_provider_diagnostic(session_id, message.to_string());
                crate::provider::TurnOutcome::classify(provider_run.adapter_key(), &message)
            });
        failure.reason = owned.scrub_room_provider_diagnostic(session_id, failure.reason);
        if provider_termination.is_some() || failure.is_error() {
            // Settle tools before sign-in recovery or failure clears activity, and before a
            // queued turn is promoted. A failure needs no termination to end its tools.
            let reason = provider_termination
                .as_ref()
                .map_or(&failure.reason, |termination| &termination.reason);
            owned.record_failed_provider_tools(session_id, provider_run_id, &agent_id, reason);
        }
        if let Err(error) = self.flush_provider_history(provider_run_id).await {
            if matches!(error, DaemonError::StorageFull { .. }) {
                return Err(error);
            }
            crate::logging::warn_with_fields(
                "daemon.provider_output",
                "history flush failed while settling a failed turn; continuing so the turn still ends",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "error": error.to_string(),
                }),
            );
        }
        if self
            .try_provider_auth_recovery(&provider_run, message, failure.clone(), expected_prompt_id)
            .await?
        {
            return Ok(FailureSettlement::Continued);
        }
        // A failed history append is a local storage failure. Changing the
        // provider account or model cannot restore the missing messages.
        let safe_message = match (failure.kind, failure.retryable, failure.reason.as_str()) {
            (
                crate::provider::TurnOutcomeKind::Other,
                false,
                HISTORY_WRITE_FAILED_TURN_ENDED | HISTORY_WRITE_FAILED_TURN_UNFINISHED,
            ) => failure.reason.clone(),
            _ => failure.notice(),
        };
        let resume_notice = self.usage_limit_resume_notice(&agent_id, &active_prompt, &failure);
        let mut failed_attempt = FailedProviderAttempt {
            provider_run: &provider_run,
            agent_id: &agent_id,
            message,
            failure: &failure,
            resume_notice,
            project_failure_output: output == FailureOutput::ProjectDiagnostic,
            // Exit reconciliation may guard the prompt after the provider has
            // already supplied its definitive diagnostic. Keep that original.
            record_diagnostic: expected_prompt_id.is_some()
                && (provider_run.state() != crate::provider::ProviderRunState::Ended
                    || provider_run.terminal_diagnostic().is_none()),
        };
        let mut expected_active_prompt = None;
        let mut expected_completion = None;
        let mut attempt_recorded = false;
        if let Some(expected_prompt_id) = expected_prompt_id {
            let session = owned.session_store.get_session(session_id)?;
            let Some(active_prompt) = owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
            else {
                return Ok(FailureSettlement::Unclaimed);
            };
            if active_prompt.id() != expected_prompt_id || active_prompt.is_external() {
                return Ok(FailureSettlement::Unclaimed);
            }
            if self
                .settle_leased_workflow_provider_failure_if_matches(
                    session_id,
                    &agent_id,
                    &provider_run,
                    message,
                    Some(expected_prompt_id),
                    provider_termination.clone(),
                    failure.clone(),
                )
                .await?
            {
                if failed_attempt.record_diagnostic {
                    let diagnosed = owned
                        .provider_store
                        .record_terminal_diagnostic(provider_run_id, message.to_string())?;
                    owned.provider_run_projection.update(diagnosed);
                }
                self.retire_owned_provider_run_after_terminal_failure(session_id, provider_run_id)
                    .await;
                return Ok(FailureSettlement::Failed);
            }
            // An untouched OpenCode turn hitting a poisoned compaction session replays once on
            // a fresh session rebuilt from Chariox durable history before surfacing any error.
            match Box::pin(
                self.try_replay_poisoned_opencode_session_turn(&failed_attempt, &active_prompt),
            )
            .await?
            {
                SubstituteRerun::Started => return Ok(FailureSettlement::Continued),
                SubstituteRerun::Exhausted => attempt_recorded = true,
                SubstituteRerun::NotApplicable => {}
            }
            // Reruns dispatch to a new provider run whose output pump can fail
            // back into this path; keep that future off the caller's stack.
            match Box::pin(self.rerun_failed_turn_on_substitute(&failed_attempt, &active_prompt))
                .await?
            {
                SubstituteRerun::Started => return Ok(FailureSettlement::Continued),
                SubstituteRerun::Exhausted => attempt_recorded = true,
                SubstituteRerun::NotApplicable => {}
            }
            if !attempt_recorded && failed_attempt.project_failure_output {
                owned.record_provider_failure_notice(
                    session_id,
                    provider_run_id,
                    &agent_id,
                    failed_attempt
                        .resume_notice
                        .clone()
                        .unwrap_or_else(|| failed_attempt.failure.notice()),
                );
                failed_attempt.project_failure_output = false;
            }
            let completion = match self.fail_turn_of_provider_run(
                session_id,
                &agent_id,
                &provider_run,
                expected_prompt_id,
                message,
                provider_termination.clone(),
                failure.clone(),
                true,
            ) {
                Ok(completion) => completion,
                Err(DaemonError::NoActivePrompt { .. }) => return Ok(FailureSettlement::Unclaimed),
                Err(error) => return Err(error),
            };
            let Some(completion) = completion else {
                return Ok(FailureSettlement::Unclaimed);
            };
            expected_active_prompt = Some(active_prompt);
            expected_completion = Some(completion);
        } else if self
            .settle_leased_workflow_provider_failure(
                session_id,
                &agent_id,
                &provider_run,
                message,
                provider_termination.clone(),
                failure.clone(),
            )
            .await?
        {
            self.retire_owned_provider_run_after_terminal_failure(session_id, provider_run_id)
                .await;
            return Ok(FailureSettlement::Failed);
        }

        let session = owned.session_store.get_session(session_id)?;
        let active_prompt = if let Some(active_prompt) = expected_active_prompt {
            active_prompt
        } else {
            let Some(active_prompt) = owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
            else {
                self.clear_failed_provider_resume_state_from_message(&provider_run, message)?;
                return Ok(FailureSettlement::Unclaimed);
            };
            if active_prompt.id() != guarded_prompt_id {
                return Ok(FailureSettlement::Unclaimed);
            }
            if active_prompt.is_external() {
                self.clear_failed_provider_resume_state_from_message(&provider_run, message)?;
                let _ = owned.clear_prompt_activity(provider_run_id);
                let _ = owned.sync_focused_provider_run_if_idle(session_id);
                let _ = owned.session_snapshot(session_id);
                return Ok(FailureSettlement::Failed);
            }
            // An untouched OpenCode turn hitting a poisoned compaction session replays once on
            // a fresh session rebuilt from Chariox durable history before surfacing any error.
            match Box::pin(
                self.try_replay_poisoned_opencode_session_turn(&failed_attempt, &active_prompt),
            )
            .await?
            {
                SubstituteRerun::Started => return Ok(FailureSettlement::Continued),
                SubstituteRerun::Exhausted => attempt_recorded = true,
                SubstituteRerun::NotApplicable => {}
            }
            // Reruns dispatch to a new provider run whose output pump can fail
            // back into this path; keep that future off the caller's stack.
            match Box::pin(self.rerun_failed_turn_on_substitute(&failed_attempt, &active_prompt))
                .await?
            {
                SubstituteRerun::Started => return Ok(FailureSettlement::Continued),
                SubstituteRerun::Exhausted => attempt_recorded = true,
                SubstituteRerun::NotApplicable => {}
            }
            if !attempt_recorded && failed_attempt.project_failure_output {
                owned.record_provider_failure_notice(
                    session_id,
                    provider_run_id,
                    &agent_id,
                    failed_attempt
                        .resume_notice
                        .clone()
                        .unwrap_or_else(|| failed_attempt.failure.notice()),
                );
                failed_attempt.project_failure_output = false;
            }
            active_prompt
        };
        // Win the failure transition before retiring the run. A concurrent Stop
        // can otherwise become the owner while retirement is being awaited.
        if expected_completion.is_none() {
            let completion = self.fail_turn_of_provider_run(
                session_id,
                &agent_id,
                &provider_run,
                active_prompt.id(),
                message,
                provider_termination.clone(),
                failure.clone(),
                true,
            )?;
            let Some(completion) = completion else {
                return Ok(FailureSettlement::Unclaimed);
            };
            expected_completion = Some(completion);
        }
        // Settle the durable task synchronously right after `fail_turn_of_provider_run`
        // cleared `active_prompt`, before any `.await` (such as run retirement) can yield
        // to a concurrent `deliver_agent_inbox` that would otherwise observe an idle agent
        // with a still-`Working` task and orphan the task into a duplicate turn.
        let mut goal_retry_to_spawn: Option<(
            crate::durable_state::agent_lifecycle::AgentTaskExecution,
            String,
            u64,
        )> = None;
        let mut stored_repeat_delay_ms = None;
        let mut crash_retry_to_spawn: Option<(
            String,
            String,
            crate::session::PromptQueueItem,
            u64,
            super::agent_goal_runtime::UnresponsiveRetryMode,
        )> = None;
        let home_decides =
            owned.home_decides_failed_turn(provider_run_id, &active_prompt, &failure);
        let mut settlement_guard = None;
        let task_settlement = if !failure.is_error() {
            // A stop the person made (from Health) ends the task as a Stop does.
            owned.clear_unresponsive_turn_retries(&agent_id);
            settlement_guard = owned
                .durable_state_store
                .agent_turn_task(session_id, &agent_id, active_prompt.id())
                .ok()
                .flatten()
                .and_then(|task| self.hold_task_settlement(&task.task_id));
            owned.settle_stopped_agent_task(session_id, &agent_id, &active_prompt, provider_run_id)
        } else if owned.config_projection.snapshot().room_agent_tools {
            let mut settle = || -> Result<Option<(crate::durable_state::agent_lifecycle::AgentTaskExecution, bool)>, DaemonError> {
                let prepared = crate::app::KernelPreparedPromptSubmission {
                    session_id: session_id.into(),
                    prompt: active_prompt.clone(),
                    force_queue: false,
                    refresh_projection: false,
                };
                owned.admit_agent_task(&prepared)?;
                // What goes on after this failure goes on for the guest who wrote in the turn.
                owned.ensure_agent_task(
                    session_id,
                    &agent_id,
                    &active_prompt,
                    Some(provider_run_id),
                )?;
                let task = owned
                    .durable_state_store
                    .agent_turn_task(session_id, &agent_id, active_prompt.id())?
                    .ok_or_else(|| {
                        crate::durable_state::agent_lifecycle::error("failed turn has no task")
                    })?;
                // Row 1389: if a non-workflow turn already had a valid open `chariox.events.yield`
                // accepted before the provider stalled/failed to close the turn, commit that wait
                // cleanly into `ExecutionState::Waiting` rather than marking the task `Blocked`
                // and swallowing pending wakes. Workflow turns are excluded because
                // `fail_turn_of_provider_run` already failed the workflow step/run.
                if active_prompt.workflow_run_id().is_none()
                    && owned.task_has_open_accepted_yield(&task)
                {
                    let crate::durable_state::agent_lifecycle::Outcome::Settled {
                        task: settled,
                        correction,
                    } = owned.durable_state_store.agent_lifecycle(
                        crate::durable_state::agent_lifecycle::Operation::Settle {
                            room: session_id.into(),
                            agent: agent_id.clone(),
                            prompt: active_prompt.id().into(),
                            run: provider_run_id.into(),
                            has_answer: false,
                            cancelled: false,
                            now: crate::session::unix_epoch_ms(),
                        },
                    )?
                    else {
                        unreachable!("Settle always returns Outcome::Settled");
                    };
                    return Ok(Some((settled, correction)));
                }
                // Row 1477: retryable provider errors on `/goal` work turns retry with
                // bounded backoff before transitioning the goal to `Blocked`.
                if active_prompt.workflow_run_id().is_none() && failure.retryable {
                    if let Some((retrying, delay_ms)) = owned
                        .try_schedule_goal_continuation_retry(
                            &task,
                            active_prompt.id(),
                            &safe_message,
                        )?
                    {
                        goal_retry_to_spawn = Some((
                            retrying.clone(),
                            active_prompt.source_attachment_id().to_string(),
                            delay_ms,
                        ));
                        return Ok(Some((retrying, false)));
                    }
                }
                // Row 1477 / Row 1601: when a provider stops responding (`StreamEnded`) or
                // crashes mid-turn (`ProviderCrashed`) on a non-goal turn, retry with backoff
                // before surfacing a failure notice. A dead provider process continues once
                // without re-sending already executed steps into a resumed conversation.
                // A leased turn repeated here would run under a prompt the home does not know,
                // also after the home was told that the turn is over.
                if active_prompt.workflow_run_id().is_none()
                    && !home_decides
                    && task.goal.is_none()
                    && failure.retryable
                    && matches!(
                        failure.kind,
                        crate::provider::TurnOutcomeKind::StreamEnded
                            | crate::provider::TurnOutcomeKind::ProviderCrashed
                    )
                    // A message behind an unanswered turn goes on instead, and the person reads
                    // that this one stopped. A crashed turn continues behind that message.
                    && (failure.kind == crate::provider::TurnOutcomeKind::ProviderCrashed
                        || !owned.has_queued_prompt(session_id, &agent_id)?)
                {
                    let (max_retries, crash_mode) = match failure.kind {
                        crate::provider::TurnOutcomeKind::ProviderCrashed => (
                            super::agent_goal_runtime::PROVIDER_CRASHED_TURN_MAX_RETRIES,
                            // A request the provider never received is not in its conversation.
                            Some(if active_prompt.delivery_pending() {
                                super::agent_goal_runtime::UnresponsiveRetryMode::ResendRequest
                            } else {
                                super::agent_goal_runtime::UnresponsiveRetryMode::ContinueCrashedTurn
                            }),
                        ),
                        _ => (
                            super::agent_goal_runtime::UNRESPONSIVE_TURN_MAX_RETRIES,
                            None,
                        ),
                    };
                    if let Some((attempt, delay_ms)) =
                        owned.next_unresponsive_turn_retry(&agent_id, max_retries)
                    {
                        let queued_again = if crash_mode.is_some() {
                            Ok(())
                        } else {
                            self.store_repeat_of_unanswered_turn(
                                session_id,
                                &agent_id,
                                &active_prompt,
                            )
                        };
                        match queued_again {
                            Ok(()) => {
                                crate::logging::info_with_fields(
                                    "daemon.provider",
                                    "retrying unresponsive provider request with backoff before surfacing stopped notice",
                                    serde_json::json!({
                                        "session_id": session_id,
                                        "agent_id": agent_id,
                                        "prompt_id": active_prompt.id(),
                                        "attempt": attempt,
                                        "delay_ms": delay_ms,
                                        "failure_kind": format!("{:?}", failure.kind),
                                    }),
                                );
                                if crash_mode.is_none() {
                                    stored_repeat_delay_ms = Some(delay_ms);
                                }
                                crate::durable_state::agent_lifecycle::end_failed_turn(
                                    &owned.durable_state_store,
                                    &task,
                                    // Without "Send the request again.": the kernel is about to do that.
                                    failure.reason.clone(),
                                )?;
                                if let Some(mode) = crash_mode {
                                    crash_retry_to_spawn = Some((
                                        session_id.to_string(),
                                        agent_id.clone(),
                                        active_prompt.clone(),
                                        delay_ms,
                                        mode,
                                    ));
                                }
                                return Ok(None);
                            }
                            // Nothing repeats it, so it ends as stopped below and the person reads it.
                            Err(error) => crate::logging::warn_with_fields(
                                "daemon.provider",
                                "an unanswered request could not be queued again and ends as stopped",
                                serde_json::json!({
                                    "session_id": session_id,
                                    "agent_id": agent_id,
                                    "prompt_id": active_prompt.id(),
                                    "error": crate::secret_redaction::redact_secrets(&error.to_string()).into_owned(),
                                }),
                            ),
                        }
                    }
                }
                owned.clear_goal_continuation_retries(&task.task_id);
                owned.clear_unresponsive_turn_retries(&agent_id);
                settlement_guard = self.hold_task_settlement(&task.task_id);
                crate::durable_state::agent_lifecycle::end_failed_turn(
                    &owned.durable_state_store,
                    &task,
                    safe_message.clone(),
                )?;
                Ok(owned
                    .durable_state_store
                    .agent_tasks(Some(session_id), Some(&agent_id))?
                    .into_iter()
                    .find(|t| t.task_id == task.task_id)
                    .map(|t| (t, false)))
            };
            match settle() {
                Ok(current) => current,
                Err(error) => {
                    tracing::warn!(error=%crate::secret_redaction::redact_secrets(&error.to_string()), "MP-08/MP-09/MP-10/MP-11 A02: failed turn task disposition retained");
                    None
                }
            }
        } else {
            None
        };
        let goal_retrying = goal_retry_to_spawn.is_some();
        let unresponsive_retrying =
            stored_repeat_delay_ms.is_some() || crash_retry_to_spawn.is_some();
        let settled_to_waiting = task_settlement.as_ref().is_some_and(|(task, _)| {
            task.state == crate::durable_state::agent_lifecycle::ExecutionState::Waiting
        });
        let suppressed_failure = settled_to_waiting || goal_retrying || unresponsive_retrying;
        if suppressed_failure {
            owned.agent_store.clear_local_prompt_error(&agent_id)?;
            owned
                .agent_store
                .set_agent_state(&agent_id, crate::agent::AgentState::Idle)?;
            let _ = owned.session_snapshot(session_id);
        }
        if !attempt_recorded {
            self.record_failed_provider_attempt(&failed_attempt).await?;
        }
        if failure.is_error() && !suppressed_failure {
            let _ = self.inject_metaagent_turn_failure_event(
                session_id,
                &agent_id,
                &active_prompt,
                Some(provider_run_id),
                &safe_message,
            );
        }
        // The turn's removal carried its workflow step's failure.
        let workflow_failed = active_prompt.workflow_run_id().is_some();
        let completion = expected_completion;
        if !suppressed_failure {
            self.note_usage_limit_stop(&agent_id, &active_prompt, &failure, &provider_run)
                .await;
            self.call_agent_turn_failed(session_id, &agent_id, &failure, &provider_run);
        }
        if let Some((task, _)) = task_settlement.as_ref().filter(|_| home_decides) {
            // Counts as told: the home tells it, or repeats the turn.
            let _ = owned.task_settlement_changed(task);
        }
        Box::pin(self.finish_failed_agent_task_settlement(
            task_settlement,
            &active_prompt,
            Some(&failure),
        ))
        .await?;
        drop(settlement_guard);
        if let Some((retrying, source_attachment_id, delay_ms)) = goal_retry_to_spawn {
            self.publish_task_change(session_id);
            self.spawn_goal_continuation_retry(retrying, source_attachment_id, delay_ms);
        }
        if let Some(delay_ms) = stored_repeat_delay_ms {
            self.publish_task_change(session_id);
            self.start_stored_repeat_after(session_id, &agent_id, delay_ms);
        }
        if let Some((retry_room, retry_agent, retry_prompt, delay_ms, retry_mode)) =
            crash_retry_to_spawn
        {
            self.publish_task_change(session_id);
            self.spawn_unresponsive_turn_retry(
                retry_room,
                retry_agent,
                retry_prompt,
                delay_ms,
                retry_mode,
            );
        }
        // Recorded before any queued prompt or substitute is started, so the
        // agent's next turn carries the note (skip when an accepted yield settled cleanly or a retry is armed).
        if !suppressed_failure
            && (home_decides || (failure.is_error() && output == FailureOutput::DeferredExit))
        {
            // The home or the exit notice owns the visible line. Keep the note for the agent.
            owned.remember_failed_request(session_id, &agent_id, &active_prompt, Some(&failure));
        } else if failure.is_error() && !suppressed_failure {
            owned.record_failed_request(
                session_id,
                provider_run_id,
                &agent_id,
                &active_prompt,
                Some(&failure),
            );
        }
        if workflow_failed {
            let dispatches = owned.workflow_maybe_start_next_queued_prompt(session_id);
            owned
                .persist_workflow_runtime_session(session_id, "workflow_provider_prompt_failed")?;
            self.spawn_workflow_prompt_dispatches(dispatches);
        }
        if completion
            .as_ref()
            .is_some_and(|completion| completion.released_claim)
            && active_prompt.workflow_run_id().is_none()
        {
            self.spawn_workflow_prompt_dispatches(owned.workflow_retry_blocked_claims());
        }
        // A turn still held for its settlement moves the queue on from its retry, after its
        // thread is retired; no provider run is made ready for the queue before that.
        let held_ended = owned
            .prompt_state_owner
            .held_ended_turn(session_id, &agent_id)
            .is_some();
        // A stored repeat starts after its delay.
        let queue_head = if held_ended || stored_repeat_delay_ms.is_some() {
            None
        } else {
            owned
                .prompt_state_owner
                .peek_next_queued_prompt(&owned.session_store.get_session(session_id)?, &agent_id)
        };
        let queued_prompt_pending = queue_head.is_some();
        if !held_ended {
            self.retire_stale_local_run_after_turn_end(session_id, &agent_id)
                .await;
        }
        if let Some(queue_head) = queue_head {
            let session_for_retry = session_id.to_owned();
            let agent_for_retry = agent_id.clone();
            // The old prompt has settled. Its exit advice must survive a
            // refusal to start the next prompt, even on a repeated observation.
            let successor_failed = |error| {
                if suppressed_failure {
                    Err(error)
                } else {
                    Ok(FailureSettlement::SuccessorFailed(error))
                }
            };
            let started_next = match async {
                let (session, agent) = (session_for_retry.clone(), agent_for_retry.clone());
                let started = self
                    .retry_process_retirement(move |app| {
                        app.start_prompt_provider_run_for_agent(&session, &agent)
                    })
                    .await?;
                let _starting_guard = started.starting_target().map(|(session_id, agent_id)| {
                    self.owned
                        .session_projection
                        .begin_starting_prompt_run(session_id, agent_id)
                });
                if let PromptProviderStart::Stopped(stopped_by) =
                    self.finish_prompt_provider_start(started).await?
                {
                    // The Stop ends this prompt; the ones behind it start by themselves.
                    if self.settle_queued_prompt_of_stopped_start(
                        &session_for_retry,
                        &agent_for_retry,
                        queue_head.id(),
                        stopped_by,
                    )? {
                        self.spawn_idle_local_prompt_queue_promotion(
                            &session_for_retry,
                            &agent_for_retry,
                        )?;
                    }
                    return Ok(None);
                }
                self.retry_process_retirement(move |app| {
                    app.advance_next_queued_prompt(&session_for_retry, &agent_for_retry)
                })
                .await
            }
            .await
            {
                Ok(started) => started,
                Err(error)
                    if matches!(
                        &error,
                        DaemonError::ProviderProfileRefused {
                            reason: crate::error::ProviderProfileRefusal::UsageExhausted,
                            ..
                        }
                    ) =>
                {
                    let failed_workflow_prompts = owned
                        .fail_queued_workflow_prompts_on_usage_exhausted(
                            session_id, &agent_id, &error,
                        );
                    if failed_workflow_prompts > 0 {
                        crate::logging::warn_with_fields(
                            "daemon.prompt_queue",
                            "failed queued workflow prompt(s) because provider initialization hit an exhausted account",
                            serde_json::json!({
                                "session_id": session_id,
                                "agent_id": agent_id,
                                "failed_workflow_prompts": failed_workflow_prompts,
                                "error": error.to_string(),
                            }),
                        );
                        owned.persist_workflow_runtime_session(
                            session_id,
                            "workflow_queued_prompt_usage_exhausted",
                        )?;
                        None
                    } else {
                        return successor_failed(error);
                    }
                }
                Err(error) => return successor_failed(error),
            };
            if started_next.is_some() {
                owned.agent_store.clear_local_prompt_error(&agent_id)?;
                let _ = owned.session_snapshot(session_id)?;
            } else {
                // Failing a queued workflow prompt on an exhausted account releases
                // its runtime instance; drain any workflow runs waiting behind it.
                let dispatches = owned.workflow_maybe_start_next_queued_prompt(session_id);
                owned.persist_workflow_runtime_session(
                    session_id,
                    "workflow_queued_prompt_usage_exhausted_drain",
                )?;
                self.spawn_workflow_prompt_dispatches(dispatches);
            }
        }
        if !queued_prompt_pending && settled_to_waiting {
            if let Err(error) = Box::pin(self.deliver_agent_inbox(session_id, &agent_id)).await {
                tracing::warn!(
                    error = %crate::secret_redaction::redact_secrets(&error.to_string()),
                    session_id,
                    agent_id,
                    "post-yield settled turn inbox wake delivery deferred to sweep"
                );
            }
        }
        if workflow_failed {
            // Workflow failures bypass the non-workflow claim-release retry above. Sweep after
            // queued-prompt/provider recovery so newly eligible work is not left pending.
            self.spawn_workflow_prompt_dispatches(owned.workflow_retry_blocked_claims());
        }
        Ok(if suppressed_failure {
            FailureSettlement::Continued
        } else {
            FailureSettlement::Failed
        })
    }

    /// Ends the failed turn `prompt_id` (`end_turn`): its removal stores its failure, the
    /// provider's ending, the thread the failure retires and, when `fails_step`, its workflow
    /// step's failure, so a write failing after it, or a restart, leaves all of them to the
    /// settlement's retry, which also moves the agent's queue on.
    #[expect(
        clippy::too_many_arguments,
        reason = "The failure evidence the turn's ended record carries"
    )]
    pub fn fail_turn_of_provider_run(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run: &crate::provider::RuntimeProviderRun,
        prompt_id: &str,
        message: &str,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
        failure: crate::provider::TurnOutcome,
        fails_step: bool,
    ) -> Result<Option<OwnedPromptCompletion>, DaemonError> {
        let owned = &self.owned;
        let failed_thread = crate::app::failed_provider_resume_state_replacement_from_message(
            provider_run,
            message,
        )
        .and_then(|_| {
            provider_run
                .resume_state()
                .provider_session_id(provider_run.adapter_key())
        })
        .map(
            |provider_session_id| crate::durable_prompt_state::FailedProviderThread {
                provider: provider_run.adapter_key().to_string(),
                provider_session_id: provider_session_id.to_string(),
            },
        );
        // A home's leased turn settles from its worker's projection.
        if failed_thread.is_none()
            && owned
                .agent_store
                .get_agent(agent_id)?
                .remote_execution()
                .is_some()
        {
            return Ok(None);
        }
        let session = owned.session_store.get_session(session_id)?;
        // A physical cancellation owns its turn's settlement.
        if owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .is_none_or(|prompt| {
                prompt.id() != prompt_id
                    || prompt.status() == crate::session::PromptStatus::Cancelling
            })
        {
            return Ok(None);
        }
        let failed = failure.settlement_status()
            == crate::git_observer::CompletedTurnSettlementStatus::Failed;
        let ending = super::prompt_cancellation_owned_state::TurnEnding {
            provider_run_id: Some(provider_run.id().to_string()),
            step_failure: fails_step.then(|| failure.notice()),
            failure: Some(failure),
            failed_thread,
            provider_termination,
            ..Default::default()
        };
        let (completed, released_claim) = match owned.end_turn(
            session_id,
            agent_id,
            Some(prompt_id),
            crate::runtime::prompt_state::TurnTake::Any,
            ending,
        ) {
            Ok(completed) => {
                if failed {
                    owned
                        .agent_store
                        .set_agent_state(agent_id, crate::agent::AgentState::Error)?;
                }
                let released_claim = owned.clear_prompt_activity(provider_run.id());
                if failed {
                    // Refresh the cached session projection after marking the agent Error so
                    // pre-lane reads like ListAgents do not observe the pre-error state
                    // published by `end_turn`.
                    let _ = owned.session_snapshot(session_id);
                }
                (completed, released_claim)
            }
            Err(error) => {
                let Some(held) = owned
                    .prompt_state_owner
                    .held_ended_turn(session_id, agent_id)
                    .filter(|held| held.prompt.id() == prompt_id)
                else {
                    return Err(error);
                };
                crate::logging::warn_with_fields(
                    "daemon.prompt_delivery",
                    "a failed turn's step, thread or outcome is not stored yet; its retry finishes it",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "prompt_id": prompt_id,
                        "provider_run_id": provider_run.id(),
                        "error": error.to_string(),
                    }),
                );
                owned.retry_held_turn_settlement(
                    session_id,
                    agent_id,
                    prompt_id,
                    provider_run.id(),
                    0,
                );
                (held.prompt, false)
            }
        };
        Ok(Some(OwnedPromptCompletion {
            completion: crate::session::PromptCompletion {
                completed,
                started_next: None,
            },
            released_claim,
            dispatch: None,
        }))
    }

    /// Keeps a failed provider attempt visible and retires its run. The thread a failure retires
    /// goes with the turn's settlement (`fail_turn_of_provider_run`), or before a substitute
    /// reruns the turn.
    pub async fn record_failed_provider_attempt(
        &self,
        attempt: &FailedProviderAttempt<'_>,
    ) -> Result<(), DaemonError> {
        let provider_run = attempt.provider_run;
        let session_id = provider_run.session_id();
        if attempt.record_diagnostic {
            let diagnosed = self
                .owned
                .provider_store
                .record_terminal_diagnostic(provider_run.id(), attempt.message.to_string())?;
            self.owned.provider_run_projection.update(diagnosed);
        }
        if attempt.project_failure_output {
            self.owned.record_provider_failure_notice(
                session_id,
                provider_run.id(),
                attempt.agent_id,
                attempt
                    .resume_notice
                    .clone()
                    .unwrap_or_else(|| attempt.failure.notice()),
            );
        }
        self.retire_owned_provider_run_after_terminal_failure(session_id, provider_run.id())
            .await;
        Ok(())
    }

    pub fn clear_failed_provider_resume_state_from_message(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        message: &str,
    ) -> Result<bool, DaemonError> {
        let Some(_) = crate::app::failed_provider_resume_state_replacement_from_message(
            provider_run,
            message,
        ) else {
            return Ok(false);
        };
        Ok(matches!(
            self.apply_provider_resume_state_replacement(
                provider_run,
                provider_run
                    .resume_state()
                    .provider_session_id(provider_run.adapter_key())
                    .expect("classified resume failure must retain its provider session"),
                "failed_provider_resume_state_cleared",
            )?,
            crate::agent::ProviderResumeClearOutcome::Cleared
                | crate::agent::ProviderResumeClearOutcome::AlreadyAbsent
        ))
    }

    pub fn clear_unresponsive_provider_resume_state(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        expected_provider_session_id: &str,
    ) -> Result<crate::agent::ProviderResumeClearOutcome, DaemonError> {
        let Some(agent_id) = provider_run.agent_instance_id() else {
            return Ok(crate::agent::ProviderResumeClearOutcome::AlreadyAbsent);
        };
        self.owned.clear_provider_resume_state_for_identity(
            provider_run.session_id(),
            agent_id,
            provider_run.adapter_key(),
            expected_provider_session_id,
            provider_run.id(),
            "unresponsive_provider_resume_state_cleared",
        )
    }

    fn apply_provider_resume_state_replacement(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        expected_provider_session_id: &str,
        reason: &'static str,
    ) -> Result<crate::agent::ProviderResumeClearOutcome, DaemonError> {
        let Some(agent_id) = provider_run.agent_instance_id() else {
            return Ok(crate::agent::ProviderResumeClearOutcome::AlreadyAbsent);
        };
        self.owned.clear_provider_resume_state_for_identity(
            provider_run.session_id(),
            agent_id,
            provider_run.adapter_key(),
            expected_provider_session_id,
            provider_run.id(),
            reason,
        )
    }

    pub async fn retire_owned_provider_run_after_terminal_failure(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) {
        let owned = &self.owned;
        if let Ok(outcome) = owned
            .provider_store
            .terminate_run_provider_only(session_id, provider_run_id)
        {
            let _ = owned.clear_active_provider_run_session_pointer(session_id, outcome.run().id());
            // The settlement reads the run's tool rows, including queued ones.
            if self.flush_provider_history(provider_run_id).await.is_ok() {
                owned.end_background_provider_tools_of_ended_run(outcome.run());
            }
            owned.provider_run_projection.update(outcome.into_run());
        }
        let owned_for_removal = owned.clone();
        let session_id = session_id.to_owned();
        let run_id = provider_run_id.to_owned();
        // Drive retirement to completion outside the app lock so an immediate
        // substitute, usage-limit retry, or next primary turn does not collide
        // with the dying process.
        let removal = self
            .retry_process_retirement(move |app| {
                let run = owned_for_removal.provider_store.get_run(&run_id)?;
                let session = owned_for_removal.session_store.get_session(&session_id)?;
                let Some(agent_id) = run.agent_instance_id() else {
                    return crate::app::ProviderLaunchProcessRuntime::new(app)
                        .remove_run(&run_id)
                        .map(Some);
                };
                owned_for_removal.prompt_state_owner.with_active_prompt(
                    &session,
                    agent_id,
                    |prompt| {
                        if prompt.is_some_and(|prompt| {
                            prompt.status() == crate::session::PromptStatus::Cancelling
                                && prompt
                                    .durable_delivery_provider_run_id()
                                    .is_none_or(|id| id == run_id)
                        }) {
                            return Ok(None);
                        }
                        crate::app::ProviderLaunchProcessRuntime::new(app)
                            .remove_run(&run_id)
                            .map(Some)
                    },
                )
            })
            .await;
        let process_key = match removal {
            Ok(Some((_, process_key))) => process_key,
            Ok(None) => return,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.provider",
                    "Provider process cleanup remains pending",
                    serde_json::json!({"provider_run_id": provider_run_id, "error": error.to_string()}),
                );
                return;
            }
        };
        owned.remove_provider_process_tracking_for_run(provider_run_id, process_key);
        owned
            .connector_adapter_processes
            .shutdown_run(provider_run_id)
            .await;
    }

    pub async fn settle_leased_workflow_provider_failure(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run: &crate::provider::RuntimeProviderRun,
        message: &str,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
        failure: crate::provider::TurnOutcome,
    ) -> Result<bool, DaemonError> {
        self.settle_leased_workflow_provider_failure_if_matches(
            session_id,
            agent_id,
            provider_run,
            message,
            None,
            provider_termination,
            failure,
        )
        .await
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "The failed run and its message decide whether the turn retires its thread"
    )]
    async fn settle_leased_workflow_provider_failure_if_matches(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run: &crate::provider::RuntimeProviderRun,
        message: &str,
        expected_prompt_id: Option<&str>,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
        failure: crate::provider::TurnOutcome,
    ) -> Result<bool, DaemonError> {
        let leased_context = self
            .with_app_side_effect(|app| {
                crate::app::RemoteLeaseRuntime::new(app)
                    .leased_workflow_turn_context_for_provider_run(provider_run.id())
            })
            .await;
        let Some(_) = leased_context else {
            return Ok(false);
        };
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(prompt_id) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .map(|prompt| prompt.id().to_string())
            .filter(|prompt_id| expected_prompt_id.is_none_or(|expected| expected == prompt_id))
        else {
            return Ok(false);
        };
        // The home learns failure through the same correlated, replayable runtime
        // projection as completion. Worker settlement must not wait for the home
        // to be reachable or admit another turn on this failed provider. A thread the
        // failure retires goes with the turn's settlement, as for a local turn.
        let completion = match self.fail_turn_of_provider_run(
            session_id,
            agent_id,
            provider_run,
            &prompt_id,
            message,
            provider_termination,
            failure,
            false,
        ) {
            Ok(completion) => completion,
            Err(DaemonError::NoActivePrompt { .. }) if expected_prompt_id.is_some() => {
                return Ok(false)
            }
            Err(error) => return Err(error),
        };
        Ok(completion.is_some())
    }

    pub async fn settle_repeated_structured_poll_failure_if_matches(
        &self,
        session_id: &str,
        provider_run_id: &str,
        expected_prompt_id: Option<&str>,
        error: &DaemonError,
    ) -> Result<bool, DaemonError> {
        let Some(expected_prompt_id) = expected_prompt_id else {
            return Ok(false);
        };
        let diagnostic =
            format!("Structured provider output polling failed after repeated failures: {error}");
        let run = self.owned.provider_store.get_run(provider_run_id)?;
        let adapter_key = run.adapter_key().to_string();
        let termination = if crate::provider::is_unresponsive_provider_error(error) {
            crate::provider::ProviderRunTermination::unresponsive_provider(
                run.provider(),
                &diagnostic,
                crate::session::unix_epoch_ms(),
            )
        } else {
            crate::provider::ProviderRunTermination::explicit_provider_error(
                &adapter_key,
                &diagnostic,
                crate::session::unix_epoch_ms(),
            )
        };
        self.fail_owned_provider_prompt_with_termination_if_matches(
            session_id,
            provider_run_id,
            &diagnostic,
            false,
            Some(expected_prompt_id),
            Some(termination),
            None,
        )
        .await
    }
}

impl KernelRuntimeOwnedState {
    pub fn clear_provider_resume_state_for_identity(
        &self,
        session_id: &str,
        agent_id: &str,
        provider: &str,
        expected_provider_session_id: &str,
        provider_run_id: &str,
        reason: &'static str,
    ) -> Result<crate::agent::ProviderResumeClearOutcome, DaemonError> {
        let outcome = self
            .agent_store
            .clear_provider_resume_state_durably_if_matches(
                &self.durable_state_store,
                agent_id,
                provider,
                expected_provider_session_id,
                provider_run_id,
                reason,
            )?;
        if matches!(outcome, crate::agent::ProviderResumeClearOutcome::Cleared) {
            self.record_error_notice(
                session_id,
                Some(provider_run_id),
                self
                    .attachment_store
                    .list_session_attachment_ids(session_id),
                crate::provider::provider_resume_failure_notice(
                    provider,
                    expected_provider_session_id,
                )
                .unwrap_or_else(|| {
                    "The previous provider session is no longer available. The next turn will start fresh."
                        .to_string()
                }),
            );
        }
        Ok(outcome)
    }

    pub fn scrub_room_provider_diagnostic(&self, room: &str, diagnostic: String) -> String {
        self.room_secret_observations
            .scrub_runtime_result(room, diagnostic)
            .unwrap_or_else(|_| "[redacted]".into())
    }

    /// Whether `task` already has a valid `chariox.events.yield` whose wait is still open
    /// (at least one waited registration is still live or an awaited outcome is still unread/unhandled),
    /// so settling a stalled/failed provider turn should commit `ExecutionState::Waiting` and
    /// preserve pending wakes rather than marking the task `Blocked` or rerunning on a substitute.
    pub fn task_has_open_accepted_yield(
        &self,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
    ) -> bool {
        if task.state != crate::durable_state::agent_lifecycle::ExecutionState::Working
            || task.pending_prompt_id.is_some()
        {
            return false;
        }
        let Some(wait) = task.wait.as_ref() else {
            return false;
        };
        if wait.registration_ids.is_empty()
            || !wait
                .deadline_ms
                .is_none_or(|deadline| deadline > wait.started_at_ms)
        {
            return false;
        }
        let Ok(regs) = self.durable_state_store.agent_registrations(&task.task_id) else {
            return false;
        };
        if !wait
            .registration_ids
            .iter()
            .all(|id| regs.iter().any(|r| &r.id == id))
        {
            return false;
        }
        if regs
            .iter()
            .any(|r| r.live && wait.registration_ids.contains(&r.id))
        {
            return true;
        }
        let Ok(inbox) =
            self.durable_state_store
                .agent_work_inbox(&task.room_id, &task.agent_id, 0, None)
        else {
            return false;
        };
        inbox.iter().any(|event| {
            matches!(
                event.kind.as_str(),
                "source_completed" | "source_lost" | "child_finished" | "peer_event"
            ) && !matches!(event.state.as_str(), "handled" | "expired" | "failed")
                && (event.payload["task_id"].as_str() == Some(task.task_id.as_str())
                    || event.payload["task_ids"].as_array().is_some_and(|ids| {
                        ids.iter()
                            .any(|id| id.as_str() == Some(task.task_id.as_str()))
                    })
                    || regs.iter().any(|r| {
                        wait.registration_ids.contains(&r.id)
                            && (r.source_id == event.source_id
                                || event.payload["child_task_id"].as_str()
                                    == Some(r.source_id.as_str()))
                    }))
        })
    }

    pub fn turn_has_open_accepted_yield(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> bool {
        if !self.config_projection.snapshot().room_agent_tools {
            return false;
        }
        self.durable_state_store
            .agent_turn_task(session_id, agent_id, prompt_id)
            .ok()
            .flatten()
            .is_some_and(|task| self.task_has_open_accepted_yield(&task))
    }
}

/// One provider attempt at a turn that the provider failed.
pub struct FailedProviderAttempt<'a> {
    pub provider_run: &'a crate::provider::RuntimeProviderRun,
    pub agent_id: &'a str,
    pub message: &'a str,
    /// The failure the turn settles with; the transcript entry renders this one.
    pub failure: &'a crate::provider::TurnOutcome,
    /// The failed turn's line when the kernel resumes it by itself; else the failure's own notice.
    pub resume_notice: Option<String>,
    pub project_failure_output: bool,
    pub record_diagnostic: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubstituteRerun {
    /// The turn is not a local provider failure with a substitute left.
    NotApplicable,
    /// The turn is running again on a substitute.
    Started,
    /// The failed attempt was recorded, but no substitute could start.
    Exhausted,
}

impl KernelRuntimeState {
    /// Row 3039: returns `None` when `prompt` hit OpenCode's poisoned-compaction failure before
    /// emitting any text or tool call and has not already replayed once, or `Some(reason)` naming
    /// why silent replay is ineligible.
    pub fn opencode_compaction_replay_ineligibility_reason(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        active_prompt: &crate::session::PromptQueueItem,
        message: &str,
        batch_chunks: &[crate::provider::ProviderPromptChunk],
    ) -> Option<&'static str> {
        let Some(agent_id) = provider_run.agent_instance_id() else {
            return Some("missing_agent_id");
        };
        if active_prompt.status() == crate::session::PromptStatus::Cancelling {
            return Some("prompt_cancelling");
        }
        if active_prompt.is_external() {
            return Some("external_prompt");
        }
        if active_prompt.workflow_run_id().is_some() {
            return Some("workflow_prompt");
        }
        if provider_run
            .resume_state()
            .required_native_session()
            .is_some()
        {
            return Some("required_native_session");
        }
        if !provider_run.client_interface().is_chariox() {
            return Some("non_chariox_interface");
        }
        if !crate::app::is_opencode_compaction_poison_failure(provider_run, message) {
            return Some("not_compaction_poison_failure");
        }
        if self
            .owned
            .has_replayed_opencode_compaction_prompt(active_prompt.id())
        {
            return Some("already_replayed");
        }
        let Ok(agent) = self.owned.agent_store.get_agent(agent_id) else {
            return Some("missing_agent");
        };
        if agent.remote_execution().is_some() {
            return Some("remote_agent");
        }
        if self.workspace_of_run_is_lost(provider_run) {
            return Some("workspace_lost");
        }
        if self.owned.turn_has_open_accepted_yield(
            provider_run.session_id(),
            agent_id,
            active_prompt.id(),
        ) {
            return Some("open_accepted_yield");
        }
        let batch_emitted_work = batch_chunks.iter().any(|chunk| {
            matches!(
                chunk.kind,
                crate::terminal::TerminalOutputKind::ProviderOutput
                    | crate::terminal::TerminalOutputKind::ProviderReasoning
                    | crate::terminal::TerminalOutputKind::ProviderTool
            )
        });
        if batch_emitted_work {
            return Some("batch_emitted_work");
        }
        if self.owned.prompt_has_emitted_work(
            provider_run.session_id(),
            agent_id,
            provider_run.id(),
            active_prompt.id(),
        ) {
            return Some("prompt_emitted_work");
        }
        None
    }

    /// Row 3039: returns true when `prompt` hit OpenCode's poisoned-compaction failure before
    /// emitting any text or tool call and has not already replayed once, so the failure batch
    /// suppresses its red error chunk and notice before silent single replay.
    pub fn can_silently_replay_opencode_compaction_poison(
        &self,
        provider_run: &crate::provider::RuntimeProviderRun,
        active_prompt: &crate::session::PromptQueueItem,
        message: &str,
        batch_chunks: &[crate::provider::ProviderPromptChunk],
    ) -> bool {
        self.opencode_compaction_replay_ineligibility_reason(
            provider_run,
            active_prompt,
            message,
            batch_chunks,
        )
        .is_none()
    }

    /// Row 3039: recovers a turn that hit an already-poisoned OpenCode session before doing any
    /// work (no text emitted, no tool run) by clearing the poisoned `opencode_session_id` and
    /// replaying the turn ONCE on a fresh OpenCode session rebuilt from Chariox durable history.
    async fn try_replay_poisoned_opencode_session_turn(
        &self,
        attempt: &FailedProviderAttempt<'_>,
        active_prompt: &crate::session::PromptQueueItem,
    ) -> Result<SubstituteRerun, DaemonError> {
        let failed_run = attempt.provider_run;
        if !attempt.failure.is_error() {
            return Ok(SubstituteRerun::NotApplicable);
        }
        if let Some(reason) = self.opencode_compaction_replay_ineligibility_reason(
            failed_run,
            active_prompt,
            attempt.message,
            &[],
        ) {
            if failed_run.adapter_key().eq_ignore_ascii_case("opencode")
                && attempt.message.to_ascii_lowercase().contains("compaction")
            {
                crate::logging::info_with_fields(
                    "daemon.provider.opencode",
                    "skipped silent OpenCode compaction-poison replay",
                    serde_json::json!({
                        "session_id": failed_run.session_id(),
                        "agent_id": attempt.agent_id,
                        "prompt_id": active_prompt.id(),
                        "provider_run_id": failed_run.id(),
                        "reason": reason,
                        "has_opencode_session_id": failed_run.resume_state().opencode_session_id().is_some(),
                    }),
                );
            }
            return Ok(SubstituteRerun::NotApplicable);
        }
        let Some(poisoned_session_id) = failed_run
            .resume_state()
            .opencode_session_id()
            .map(str::to_string)
        else {
            return Ok(SubstituteRerun::NotApplicable);
        };
        if !self
            .owned
            .claim_opencode_compaction_replay(active_prompt.id())
        {
            return Ok(SubstituteRerun::NotApplicable);
        }
        let session_id = failed_run.session_id();
        let agent_id = attempt.agent_id;
        // Unbind the turn before retiring its poisoned run so the dying run cannot settle it.
        self.owned.mark_active_prompt_delivery(
            session_id,
            agent_id,
            active_prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Accepted,
            None,
            None,
        )?;
        // Clear the poisoned OpenCode session durably without emitting a warning notice or card.
        self.owned
            .agent_store
            .clear_provider_resume_state_durably_if_matches(
                &self.owned.durable_state_store,
                agent_id,
                failed_run.adapter_key(),
                &poisoned_session_id,
                failed_run.id(),
                "opencode_compaction_poison_cleared",
            )?;
        self.retire_owned_provider_run_after_terminal_failure(session_id, failed_run.id())
            .await;

        let session_for_launch = session_id.to_owned();
        let agent_for_launch = agent_id.to_owned();
        let launched = async {
            let started = self
                .retry_process_retirement(move |app| {
                    app.start_prompt_provider_run_for_agent(&session_for_launch, &agent_for_launch)
                })
                .await?;
            let moved = if self.owned.config_projection.snapshot().room_agent_tools {
                self.owned.bind_agent_task_run(
                    session_id,
                    agent_id,
                    active_prompt.id(),
                    started.provider_run_id(),
                )
            } else {
                Ok(())
            };
            let fresh_run_id = self.await_prompt_provider_start(started).await?;
            moved?;
            Ok::<String, DaemonError>(fresh_run_id)
        }
        .await;

        let session = self.owned.session_store.get_session(session_id)?;
        match self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .filter(|current| current.id() == active_prompt.id())
        {
            Some(current) if current.status() != crate::session::PromptStatus::Cancelling => {}
            stopped => {
                let _ = self.owned.clear_prompt_activity(failed_run.id());
                if let Some(stopped) = stopped {
                    self.finish_stop_on_latest_run(session_id, agent_id, &stopped);
                }
                return Ok(SubstituteRerun::Started);
            }
        }

        let replay_dispatch = match launched {
            Ok(fresh_run_id) => {
                let _ = self.owned.clear_prompt_activity(failed_run.id());
                if let Ok(fresh_run) = self.owned.provider_store.get_run(&fresh_run_id) {
                    self.owned.prepare_turn_substitute_context_handoff(
                        failed_run,
                        Some(fresh_run.id()),
                        fresh_run.provider(),
                        fresh_run.account_profile(),
                        Some(fresh_run.model()),
                    );
                }
                self.turn_rerun_dispatch(session_id, &fresh_run_id, active_prompt)
                    .map(|dispatch| (fresh_run_id, dispatch))
            }
            Err(error) => Err(error),
        };
        match replay_dispatch {
            Ok((fresh_run_id, dispatch)) => {
                if let Err(error) = self.enqueue_prompt_dispatch(&dispatch).await {
                    let _ = self.fail_prompt_dispatch(dispatch, error).await;
                }
                crate::logging::info_with_fields(
                    "daemon.provider.opencode",
                    "replayed untouched turn once on a fresh OpenCode session after compaction poison",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "prompt_id": active_prompt.id(),
                        "poisoned_session_id": poisoned_session_id,
                        "fresh_provider_run_id": fresh_run_id,
                    }),
                );
                Ok(SubstituteRerun::Started)
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.provider.opencode",
                    "fresh OpenCode session launch after compaction poison failed; settling turn",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "prompt_id": active_prompt.id(),
                        "error": crate::secret_redaction::redact_secrets(&error.to_string()).into_owned(),
                    }),
                );
                let visible_attempt = FailedProviderAttempt {
                    provider_run: attempt.provider_run,
                    agent_id: attempt.agent_id,
                    message: attempt.message,
                    failure: attempt.failure,
                    resume_notice: attempt.resume_notice.clone(),
                    project_failure_output: true,
                    record_diagnostic: attempt.record_diagnostic,
                };
                self.record_failed_provider_attempt(&visible_attempt)
                    .await?;
                Ok(SubstituteRerun::Exhausted)
            }
        }
    }

    /// Row 1960: puts a local turn whose provider stopped answering into the agent's stored queue
    /// once more. It starts from there after its delay, so a restart in between does not lose it.
    fn store_repeat_of_unanswered_turn(
        &self,
        session_id: &str,
        agent_id: &str,
        unanswered: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        let owned = &self.owned;
        let agent = owned.agent_store.get_agent(agent_id)?;
        let repeat_id = format!("{}{}", crate::app::TURN_REPEAT_PREFIX, unanswered.id());
        let mut repeat =
            self.interrupted_request_again(&agent, unanswered, repeat_id.clone(), None)?;
        repeat.force_queue = true;
        owned.admit_agent_task(&repeat)?;
        let stored = owned
            .submit_local_prepared_prompt(&repeat)
            .and_then(|queued| {
                queued.ok_or_else(|| DaemonError::LocalTransport {
                    operation: "repeat an unanswered request",
                    message: "the agent works on another machine by now".into(),
                })
            });
        if stored.is_err() {
            // It may stand in the queue although writing it down failed. The person reads that the
            // request stopped, so this copy must not run.
            if let Ok(session) = owned.session_store.get_session(session_id) {
                owned
                    .prompt_state_owner
                    .remove_queued_prompt(&session, agent_id, &repeat_id);
            }
            owned.withdraw_agent_task(&repeat_id)?;
            return stored.map(|_| ());
        }
        owned.durable_state_store.agent_bind_reply_repeat(
            session_id,
            agent_id,
            unanswered.id(),
            &repeat_id,
        )?;
        Ok(())
    }
}

impl KernelRuntimeOwnedState {
    fn has_queued_prompt(&self, session_id: &str, agent_id: &str) -> Result<bool, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        Ok(self
            .prompt_state_owner
            .peek_next_queued_prompt(&session, agent_id)
            .is_some())
    }

    /// Returns true if the active turn already emitted assistant text or ran any tool (either
    /// observed live on this run or already recorded in durable history for `prompt_id`).
    pub fn prompt_has_emitted_work(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
        prompt_id: &str,
    ) -> bool {
        // `ActivePromptState::request_settlement` sets `saw_response_content = true` to drive the
        // quiet-settlement timer even on an empty failed turn. Ignore that synthetic flag once
        // settlement has been requested; any real output from earlier batches is already flushed
        // into durable operational history before failure settlement runs.
        if self
            .prompt_activity
            .read()
            .get(provider_run_id)
            .is_some_and(|state| {
                (!state.settlement_requested
                    && state.saw_response_content
                    && state.last_output_at.is_some())
                    || !state.active_tools.is_empty()
                    || !state.active_background_tools.is_empty()
            })
        {
            return true;
        }
        self.operational_history_store
            .load_session_events(session_id, Some(agent_id))
            .map(|events| {
                events.iter().any(|event| {
                    event.prompt_id.as_deref() == Some(prompt_id)
                        && matches!(
                            event.kind,
                            crate::history::HistoryEventKind::ProviderOutput
                                | crate::history::HistoryEventKind::ProviderReasoning
                                | crate::history::HistoryEventKind::ProviderTool
                        )
                })
            })
            // Fail closed: if history cannot be inspected, treat work as possibly emitted so we
            // never duplicate side effects on a replay.
            .unwrap_or(true)
    }

    pub fn has_replayed_opencode_compaction_prompt(&self, prompt_id: &str) -> bool {
        self.opencode_compaction_replayed_prompts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .any(|existing| existing == prompt_id)
    }

    pub fn claim_opencode_compaction_replay(&self, prompt_id: &str) -> bool {
        const MAX_REPLAYED_PROMPTS: usize = 256;
        let mut replayed = self
            .opencode_compaction_replayed_prompts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if replayed.iter().any(|existing| existing == prompt_id) {
            return false;
        }
        if replayed.len() >= MAX_REPLAYED_PROMPTS {
            replayed.pop_front();
        }
        replayed.push_back(prompt_id.to_string());
        true
    }
}

#[cfg(test)]
mod row3039_opencode_recovery_tests {
    use super::*;
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, ProviderPromptChunk,
        ProviderResumeState, RuntimeProviderRun,
    };
    use crate::session::{PromptQueueItem, PromptStatus};
    use crate::terminal::TerminalOutputKind;

    async fn test_runtime_state() -> (
        KernelRuntimeState,
        String,
        String,
        String,
        crate::test_support::TestTempDir,
    ) {
        let dir = crate::test_support::TestTempDir::new("row3039-recovery");
        let mut app = crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("bootstrap app");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "ws-row3039",
                dir.path().to_string_lossy(),
            ))
            .expect("create session");
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let attachment = app
            .attach(crate::attachment::AttachRequest::new(
                &session_id,
                "client-row3039",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attach test client");
        let attachment_id = attachment.id().to_string();
        let app = Arc::new(tokio::sync::Mutex::new(app));
        let (
            config_projection,
            session_store,
            agent_store,
            attachment_store,
            provider_store,
            provider_process_tracking,
            slice_store,
            session_projection,
            provider_run_projection,
            operational_history_store,
            durable_state_store,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        ) = {
            let app = app.lock().await;
            (
                app.config_projection_store(),
                app.session_state_store(),
                app.agents().clone(),
                app.attachments().clone(),
                app.providers().clone(),
                app.provider_process_tracking_store(),
                app.slices(),
                app.session_state_projection_store(),
                app.provider_run_projection_store(),
                app.operational_history_store(),
                app.durable_state_store(),
                app.prompt_state_owner(),
                app.active_turn_store(),
                app.prompt_activity_store(),
                app.prompt_workspace_claim_store(),
                app.structured_output_record_store(),
                app.terminal_stream_store(),
                app.workflow_design_event_store(),
                app.metaagent_event_store(),
                app.workspace_coordinator(),
            )
        };
        let state = KernelRuntimeState::new_with_owned_state(
            Arc::clone(&app),
            config_projection,
            session_store,
            agent_store,
            attachment_store,
            provider_store,
            provider_process_tracking,
            slice_store,
            session_projection,
            provider_run_projection,
            operational_history_store,
            durable_state_store,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        );
        (state, session_id, agent_id, attachment_id, dir)
    }

    fn opencode_run_with_id(run_id: &str, session_id: &str, agent_id: &str) -> RuntimeProviderRun {
        let request = LaunchProviderRequest::new(
            session_id,
            "opencode",
            "opencode",
            "default",
            "opencode/big-pickle",
        )
        .with_agent_id(agent_id)
        .with_resume_state(ProviderResumeState::from_opencode_session_id(
            "ses-poisoned",
        ));
        RuntimeProviderRun::new(
            run_id,
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "opencode".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        )
    }

    fn opencode_run(session_id: &str, agent_id: &str) -> RuntimeProviderRun {
        opencode_run_with_id("run-poisoned", session_id, agent_id)
    }

    fn start_poisoned_opencode_turn(
        state: &KernelRuntimeState,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        run_id: &str,
        prompt_id: &str,
    ) -> (RuntimeProviderRun, String) {
        let mut run = opencode_run_with_id(run_id, session_id, agent_id);
        run.mark_running();
        state
            .owned
            .provider_store
            .write()
            .insert_run_for_test(run.clone());
        state.owned.provider_run_projection.update(run.clone());
        let prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: session_id.to_string(),
            prompt: PromptQueueItem::new(
                prompt_id,
                attachment_id,
                agent_id,
                "hello after 1mb file",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: false,
        };
        let submission = state
            .owned
            .submit_local_prepared_prompt_for_provider_run(&prepared, Some(run.id()), None)
            .expect("submit prompt onto poisoned run")
            .expect("prompt should submit locally");
        let admitted_prompt_id = match submission.outcome {
            crate::session::PromptSubmissionOutcome::Started { prompt }
            | crate::session::PromptSubmissionOutcome::Queued { prompt } => prompt.id().to_string(),
        };
        (run, admitted_prompt_id)
    }

    #[tokio::test]
    async fn row3039_silent_replay_only_when_untouched_once_and_never_on_healthy_overflow() {
        let (state, session_id, agent_id, _attachment_id, _dir) = test_runtime_state().await;
        let run = opencode_run(&session_id, &agent_id);
        let prompt = PromptQueueItem::new(
            "prompt-row3039",
            "att-1",
            &agent_id,
            "hello after 1mb file",
            PromptStatus::Running,
        );
        let poison_msg = "Compaction summary did not match the required template";

        // 1. Untouched turn qualifies for silent single replay, including after
        // `note_prompt_settlement_requested` marks the empty failure batch for settlement.
        assert!(
            state.can_silently_replay_opencode_compaction_poison(&run, &prompt, poison_msg, &[]),
            "untouched OpenCode turn hitting compaction poison must qualify for silent replay"
        );
        state.owned.mark_prompt_completion_recorded(run.id());
        state.owned.note_prompt_settlement_requested(run.id());
        assert!(
            state.can_silently_replay_opencode_compaction_poison(&run, &prompt, poison_msg, &[]),
            "synthetic saw_response_content from request_settlement must not block silent replay"
        );

        // 2. Healthy context overflow must NEVER trigger compaction poison replay.
        assert!(
            !state.can_silently_replay_opencode_compaction_poison(
                &run,
                &prompt,
                "OpenCode error (context_window_exceeded): context window exceeded",
                &[],
            ),
            "healthy context overflow must keep its existing behavior"
        );

        // 3. Batch containing assistant text or tool call disqualifies silent replay.
        let output_chunk = ProviderPromptChunk {
            kind: TerminalOutputKind::ProviderOutput,
            merge_key: None,
            bytes: b"partial reply".to_vec(),
        };
        assert!(!state.can_silently_replay_opencode_compaction_poison(
            &run,
            &prompt,
            poison_msg,
            &[output_chunk],
        ));
        let tool_chunk = ProviderPromptChunk {
            kind: TerminalOutputKind::ProviderTool,
            merge_key: Some("tool-1".into()),
            bytes: br#"{"id":"tool-1","status":"completed"}"#.to_vec(),
        };
        assert!(!state.can_silently_replay_opencode_compaction_poison(
            &run,
            &prompt,
            poison_msg,
            &[tool_chunk],
        ));

        // 4. Durable history showing a tool ran on this prompt disqualifies silent replay.
        let tool_entry = crate::history::SessionHistoryEntry::provider_output(
            &session_id,
            run.id(),
            Some(&agent_id),
            TerminalOutputKind::ProviderTool,
            Some("tool-1".into()),
            r#"{"id":"tool-1","status":"completed"}"#.to_string(),
        );
        let sequence = state.owned.operational_history_store.reserve_sequence();
        let tool_event = crate::history::HistoryEvent::transcript(
            sequence,
            &tool_entry,
            crate::history::HistoryEventTurnContext {
                prompt_id: Some(prompt.id().to_string()),
                ..Default::default()
            },
        );
        state
            .owned
            .operational_history_store
            .append(&tool_event)
            .expect("append tool event");
        assert!(!state.can_silently_replay_opencode_compaction_poison(
            &run,
            &prompt,
            poison_msg,
            &[],
        ));

        // 5. Exactly one replay per prompt — second claim is rejected so it can never loop.
        assert!(state.owned.claim_opencode_compaction_replay("prompt-once"));
        assert!(!state.owned.claim_opencode_compaction_replay("prompt-once"));
        assert!(state
            .owned
            .has_replayed_opencode_compaction_prompt("prompt-once"));
    }

    #[tokio::test]
    async fn row3039_thinking_text_plus_compaction_error_in_one_batch_ends_visibly_without_replay()
    {
        let (state, session_id, agent_id, attachment_id, _dir) = test_runtime_state().await;
        let (run, prompt_id) = start_poisoned_opencode_turn(
            &state,
            &session_id,
            &agent_id,
            &attachment_id,
            "run-thinking-poison",
            "prompt-thinking-plus-poison",
        );
        let poison_msg = "OpenCode error: Compaction summary did not match the required template";
        let batch = crate::provider::ProviderPromptSignalBatch {
            chunks: vec![
                ProviderPromptChunk {
                    kind: TerminalOutputKind::ProviderReasoning,
                    merge_key: Some("reason-1".into()),
                    bytes: b"Thinking about the attached file...".to_vec(),
                },
                ProviderPromptChunk {
                    kind: TerminalOutputKind::ProviderError,
                    merge_key: None,
                    bytes: poison_msg.as_bytes().to_vec(),
                },
            ],
            prompt_completed: true,
            terminal_failure: Some(poison_msg.to_string()),
            explicit_provider_error: true,
            ..Default::default()
        };
        state
            .apply_owned_structured_output_batch(&session_id, run.id(), vec![attachment_id], batch)
            .await
            .expect("apply thinking + compaction error batch");

        assert!(
            !state
                .owned
                .has_replayed_opencode_compaction_prompt(&prompt_id),
            "thinking text in the same batch must disqualify silent replay"
        );
        let session = state
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session");
        assert!(
            state
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_none(),
            "turn must settle visibly instead of staying active"
        );
        let events = state
            .owned
            .operational_history_store
            .load_session_events(&session_id, Some(&agent_id))
            .expect("history events");
        let reasoning_count = events
            .iter()
            .filter(|e| {
                e.prompt_id.as_deref() == Some(prompt_id.as_str())
                    && e.kind == crate::history::HistoryEventKind::ProviderReasoning
            })
            .count();
        let error_count = events
            .iter()
            .filter(|e| {
                e.prompt_id.as_deref() == Some(prompt_id.as_str())
                    && e.kind == crate::history::HistoryEventKind::ProviderError
            })
            .count();
        assert_eq!(reasoning_count, 1, "thinking text must stay recorded once");
        assert_eq!(
            error_count, 1,
            "turn must end visibly with exactly one error entry (no silent loss, no duplicate): {events:?}"
        );
    }

    #[tokio::test]
    async fn row3039_repeat_failure_and_failed_fresh_launch_both_end_visibly_once() {
        // Case A: fresh launch fails during silent replay -> turn ends visibly with 1 error.
        let (state, session_id, agent_id, attachment_id, _dir) = test_runtime_state().await;
        let (run_a, prompt_a) = start_poisoned_opencode_turn(
            &state,
            &session_id,
            &agent_id,
            &attachment_id,
            "run-launch-fails",
            "prompt-launch-fails",
        );
        let poison_msg = "OpenCode error: Compaction summary did not match the required template";
        let batch_a = crate::provider::ProviderPromptSignalBatch {
            chunks: vec![ProviderPromptChunk {
                kind: TerminalOutputKind::ProviderError,
                merge_key: None,
                bytes: poison_msg.as_bytes().to_vec(),
            }],
            prompt_completed: true,
            terminal_failure: Some(poison_msg.to_string()),
            explicit_provider_error: true,
            ..Default::default()
        };
        state
            .apply_owned_structured_output_batch(
                &session_id,
                run_a.id(),
                vec![attachment_id.clone()],
                batch_a,
            )
            .await
            .expect("apply untouched compaction error batch when fresh launch fails");

        assert!(
            state
                .owned
                .has_replayed_opencode_compaction_prompt(&prompt_a),
            "untouched turn should attempt silent replay once"
        );
        let session = state
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session");
        assert!(
            state
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_none(),
            "failed replay launch must settle the turn"
        );
        let events_a = state
            .owned
            .operational_history_store
            .load_session_events(&session_id, Some(&agent_id))
            .expect("history events");
        let errors_a = events_a
            .iter()
            .filter(|e| {
                e.prompt_id.as_deref() == Some(prompt_a.as_str())
                    && e.kind == crate::history::HistoryEventKind::ProviderError
            })
            .count();
        assert_eq!(
            errors_a, 1,
            "failed fresh replay launch must surface exactly one visible error: {events_a:?}"
        );

        // Case B: repeat attempt itself fails with compaction error -> ends visibly once, no loop.
        let (run_b, prompt_b) = start_poisoned_opencode_turn(
            &state,
            &session_id,
            &agent_id,
            &attachment_id,
            "run-repeat-fails",
            "prompt-repeat-fails",
        );
        assert!(state.owned.claim_opencode_compaction_replay(&prompt_b));
        let batch_b = crate::provider::ProviderPromptSignalBatch {
            chunks: vec![ProviderPromptChunk {
                kind: TerminalOutputKind::ProviderError,
                merge_key: None,
                bytes: poison_msg.as_bytes().to_vec(),
            }],
            prompt_completed: true,
            terminal_failure: Some(poison_msg.to_string()),
            explicit_provider_error: true,
            ..Default::default()
        };
        state
            .apply_owned_structured_output_batch(
                &session_id,
                run_b.id(),
                vec![attachment_id],
                batch_b,
            )
            .await
            .expect("apply repeat failure batch");

        let session = state
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session");
        assert!(
            state
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_none(),
            "failed repeat must settle the turn instead of looping"
        );
        let events_b = state
            .owned
            .operational_history_store
            .load_session_events(&session_id, Some(&agent_id))
            .expect("history events");
        let errors_b = events_b
            .iter()
            .filter(|e| {
                e.prompt_id.as_deref() == Some(prompt_b.as_str())
                    && e.kind == crate::history::HistoryEventKind::ProviderError
            })
            .count();
        assert_eq!(
            errors_b, 1,
            "failed repeat must surface exactly one visible error: {events_b:?}"
        );
    }

    #[tokio::test]
    async fn row3039_prior_output_before_compaction_error_never_replays_and_never_duplicates() {
        let poison_msg = "OpenCode error: Compaction summary did not match the required template";
        for track_prompt_activity in [true, false] {
            let (state, session_id, agent_id, attachment_id, _dir) = test_runtime_state().await;
            let (run, prompt_id) = start_poisoned_opencode_turn(
                &state,
                &session_id,
                &agent_id,
                &attachment_id,
                if track_prompt_activity {
                    "run-prior-output-tracked"
                } else {
                    "run-prior-output-flushed"
                },
                "prompt-prior-output",
            );
            if track_prompt_activity {
                state.owned.prompt_activity.write().insert(
                    run.id().to_string(),
                    crate::app::ActivePromptState {
                        prompt_id: Some(prompt_id.clone()),
                        ..Default::default()
                    },
                );
            }
            // Batch 1: visible assistant text already shown to the person.
            let batch_1 = crate::provider::ProviderPromptSignalBatch {
                chunks: vec![ProviderPromptChunk {
                    kind: TerminalOutputKind::ProviderOutput,
                    merge_key: Some("msg-1".into()),
                    bytes: b"Partial answer already shown.".to_vec(),
                }],
                ..Default::default()
            };
            state
                .apply_owned_structured_output_batch(
                    &session_id,
                    run.id(),
                    vec![attachment_id.clone()],
                    batch_1,
                )
                .await
                .expect("apply initial output batch");

            // Batch 2: compaction error arrives after output was already shown.
            let batch_2 = crate::provider::ProviderPromptSignalBatch {
                chunks: vec![ProviderPromptChunk {
                    kind: TerminalOutputKind::ProviderError,
                    merge_key: None,
                    bytes: poison_msg.as_bytes().to_vec(),
                }],
                prompt_completed: true,
                terminal_failure: Some(poison_msg.to_string()),
                explicit_provider_error: true,
                ..Default::default()
            };
            state
                .apply_owned_structured_output_batch(
                    &session_id,
                    run.id(),
                    vec![attachment_id],
                    batch_2,
                )
                .await
                .expect("apply compaction error batch after prior output");

            assert!(
                !state
                    .owned
                    .has_replayed_opencode_compaction_prompt(&prompt_id),
                "prior output must disqualify silent replay so nothing is said twice (tracked={track_prompt_activity})"
            );
            let session = state
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session");
            assert!(
                state
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &agent_id)
                    .is_none(),
                "turn must settle after error (tracked={track_prompt_activity})"
            );
            let events = state
                .owned
                .operational_history_store
                .load_session_events(&session_id, Some(&agent_id))
                .expect("history events");
            let output_count = events
                .iter()
                .filter(|e| {
                    e.prompt_id.as_deref() == Some(prompt_id.as_str())
                        && e.kind == crate::history::HistoryEventKind::ProviderOutput
                })
                .count();
            let error_count = events
                .iter()
                .filter(|e| {
                    e.prompt_id.as_deref() == Some(prompt_id.as_str())
                        && e.kind == crate::history::HistoryEventKind::ProviderError
                })
                .count();
            assert_eq!(
                output_count, 1,
                "prior output must appear once, never twice (tracked={track_prompt_activity})"
            );
            assert_eq!(
                error_count, 1,
                "error must appear visibly once, never lost and never duplicated (tracked={track_prompt_activity}): {events:?}"
            );
        }
    }
}
