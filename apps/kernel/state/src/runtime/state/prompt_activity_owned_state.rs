// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Prompt activity, transcript, terminal fan-out, history, and workspace-claim side effects.
//!
//! Prompt lifecycle state transitions stay in `prompt`; this module owns the observable side
//! effects and activity bookkeeping those transitions rely on.

use super::*;

const PROMPT_SETTLEMENT_RECHECK_DELAY: std::time::Duration = std::time::Duration::from_millis(50);
const FAILED_SETTLEMENT_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(5);
// Periodic observation only. Elapsed silence must never settle a turn.
const QUIET_PROVIDER_RECHECK_MS: u64 = 10 * 60 * 1000;

fn ceiling_delay_ms(delay: std::time::Duration) -> u64 {
    if delay.is_zero() {
        return 0;
    }
    // `unix_epoch_ms()` floors wall-clock nanoseconds to whole milliseconds; add
    // one extra millisecond after rounding up so the deadline never fires before
    // `Instant::elapsed() >= delay`.
    let ceil_ms = delay
        .as_millis()
        .saturating_add(u128::from(!delay.subsec_nanos().is_multiple_of(1_000_000)))
        .saturating_add(1);
    ceil_ms.min(u128::from(u64::MAX)) as u64
}

enum FailedPromptResumePreparation {
    NotRequired,
    Cleared {
        claim: crate::runtime::prompt_state::PromptDeliverySettlementClaim,
        /// The owner's cancellation reached the prompt before the refusal: the turn ends cancelled,
        /// as the owner asked, and the stale thread is still retired.
        cancelled_first: bool,
    },
    Superseded,
}

enum MissingResumeRedispatch {
    Redispatch(Box<crate::app::KernelPromptDispatch>),
    Superseded,
    FallThrough,
}

impl KernelRuntimeOwnedState {
    pub fn cancelling_prompt_for_abort(
        &self,
        session_id: &str,
        provider_run_id: &str,
        prompt_id: &str,
    ) -> Option<(String, crate::session::PromptQueueItem)> {
        let provider_run = self.provider_store.get_run(provider_run_id).ok()?;
        if provider_run.session_id() != session_id {
            return None;
        }
        let agent_id = provider_run.agent_instance_id()?;
        let session = self.session_store.get_session(session_id).ok()?;
        let prompt = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)?;
        (prompt.id() == prompt_id && prompt.status() == crate::session::PromptStatus::Cancelling)
            .then(|| (agent_id.to_string(), prompt))
    }

    pub fn settled_native_abort_has_no_successor(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) -> bool {
        if run.state() != crate::provider::ProviderRunState::Running
            || !crate::provider::provider_run_uses_claude_native_bridge(run)
        {
            return false;
        }
        let Some(agent_id) = run.agent_instance_id() else {
            return false;
        };
        self.session_store
            .get_session(run.session_id())
            .is_ok_and(|session| {
                self.prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
                    .is_none()
            })
    }

    pub fn prompt_completion_recorded(&self, provider_run_id: &str) -> bool {
        self.prompt_activity
            .read()
            .get(provider_run_id)
            .map(|state| state.completion_recorded)
            .unwrap_or(false)
    }

    pub fn prompt_completion_settlement_pending(&self, provider_run_id: &str) -> bool {
        self.prompt_activity
            .read()
            .get(provider_run_id)
            .map(|state| state.completion_recorded && state.settlement_requested)
            .unwrap_or(false)
    }

    pub fn prompt_has_response_content(&self, provider_run_id: &str) -> bool {
        self.prompt_activity
            .read()
            .get(provider_run_id)
            .is_some_and(|state| state.saw_response_content && state.last_output_at.is_some())
    }

    pub fn prompt_output_quiet_after_response(
        &self,
        provider_run_id: &str,
        quiet_for: std::time::Duration,
    ) -> bool {
        self.prompt_activity
            .output_quiet_after_response(provider_run_id, quiet_for)
    }

    pub fn mark_prompt_completion_recorded(&self, provider_run_id: &str) {
        self.prompt_activity
            .write()
            .entry(provider_run_id.to_string())
            .or_default()
            .completion_recorded = true;
    }

    /// Applies finished structured prompt jobs. Returns queue recovery and abort
    /// follow-ups for the shared runtime dispatcher; see
    /// `KernelRuntimeState::reap_structured_prompt_jobs_and_dispatch`.
    pub fn reap_structured_prompt_jobs(&self) -> WorkflowPromptDispatches {
        let mut follow_ups = WorkflowPromptDispatches::default();
        self.provider_store
            .apply_finished_provider_run_selection_sync_jobs();
        for finished in self
            .provider_store
            .drain_finished_structured_prompt_submit_jobs()
        {
            // The retry of a held turn's settlement: its delivery was handled before the removal.
            if self
                .prompt_state_owner
                .held_ended_turn(&finished.session_id, &finished.agent_id)
                .is_some_and(|ended_turn| ended_turn.prompt.id() == finished.prompt_id)
            {
                follow_ups.extend(self.settle_ended_structured_prompt_submit(finished));
                continue;
            }
            if matches!(
                finished.failure,
                crate::provider::DeliveryFailureReport::Local(_)
            ) {
                follow_ups.extend(self.settle_failed_local_delivery(finished));
                continue;
            }
            if matches!(
                &finished.result,
                Err(DaemonError::IdleProviderProcessExited { .. })
            ) {
                match self.redispatch_after_idle_provider_exit(&finished) {
                    Ok(Some(dispatch)) => {
                        follow_ups.retire_provider_before_launch(
                            finished.provider_run_id.clone(),
                            finished.provider_run_id.clone(),
                        );
                        follow_ups.local.push(dispatch);
                        continue;
                    }
                    Ok(None) => continue,
                    Err(error)
                        if crate::durable_state::is_retryable_durable_write_error(&error) =>
                    {
                        self.provider_store
                            .schedule_finished_structured_prompt_submit_retry(finished);
                        continue;
                    }
                    Err(error) => {
                        crate::logging::warn_with_fields(
                            "daemon.prompt_delivery",
                            "could not retire the exited provider before retrying its prompt",
                            serde_json::json!({
                                "provider_run_id": &finished.provider_run_id,
                                "prompt_id": &finished.prompt_id,
                                "error": error.to_string(),
                            }),
                        );
                    }
                }
            }
            // Row 1091: when a deferred provider resume fails before any turn starts (e.g., Codex
            // `no rollout found for thread id` after a kernel restart), clear the stale provider
            // session durably, retire the run before prompt write, and immediately recover this
            // exact turn from Chariox history on a fresh provider run while preserving its wait.
            if let Err(error) = &finished.result {
                if let Ok(provider_run) = self.provider_store.get_run(&finished.provider_run_id) {
                    if provider_run
                        .resume_state()
                        .required_native_session()
                        .is_none()
                        && crate::app::failed_provider_resume_state_replacement(
                            &provider_run,
                            error,
                        )
                        .is_some()
                    {
                        match self
                            .redispatch_after_missing_provider_resume(&finished, &provider_run)
                        {
                            Ok(MissingResumeRedispatch::Redispatch(dispatch)) => {
                                follow_ups.retire_provider_before_launch(
                                    finished.provider_run_id.clone(),
                                    finished.provider_run_id.clone(),
                                );
                                follow_ups.local.push(*dispatch);
                                continue;
                            }
                            Ok(MissingResumeRedispatch::Superseded) => continue,
                            Ok(MissingResumeRedispatch::FallThrough) => {}
                            Err(clear_error)
                                if crate::durable_state::is_retryable_durable_write_error(
                                    &clear_error,
                                ) =>
                            {
                                crate::logging::warn_with_fields(
                                    "durable_state.recovery",
                                    "failed to durably clear missing provider resume before history recovery",
                                    serde_json::json!({
                                        "session_id": &finished.session_id,
                                        "agent_id": &finished.agent_id,
                                        "prompt_id": &finished.prompt_id,
                                        "provider_run_id": &finished.provider_run_id,
                                        "error": clear_error.to_string(),
                                    }),
                                );
                                self.provider_store
                                    .schedule_finished_structured_prompt_submit_retry(finished);
                                continue;
                            }
                            Err(clear_error) => {
                                crate::logging::warn_with_fields(
                                    "daemon.prompt_delivery",
                                    "could not recover missing provider resume from history; falling back to turn failure",
                                    serde_json::json!({
                                        "session_id": &finished.session_id,
                                        "agent_id": &finished.agent_id,
                                        "prompt_id": &finished.prompt_id,
                                        "provider_run_id": &finished.provider_run_id,
                                        "error": clear_error.to_string(),
                                    }),
                                );
                            }
                        }
                    }
                }
            }
            match crate::durable_state::agent_lifecycle::finish_provider_event_submit(
                &self.durable_state_store,
                self.provider_store.structured_submit_epoch(),
                &finished,
            ) {
                Ok(Some(receipt)) => {
                    if let Some(event) = &receipt.refused {
                        self.record_wake_refused(event);
                    }
                    if let Some(notice) = receipt.notice {
                        let recipients = self
                            .attachment_store
                            .list_session_attachment_ids(&finished.session_id);
                        self.record_notice_with_kind(
                            &finished.session_id,
                            Some(&finished.provider_run_id),
                            recipients,
                            receipt
                                .notice_kind
                                .unwrap_or(crate::history::RuntimeNoticeKind::Status),
                            notice,
                        );
                    }
                    if receipt.steered || receipt.stale {
                        continue;
                    }
                }
                Ok(None) => {}
                Err(_) => {
                    self.provider_store
                        .schedule_finished_structured_prompt_submit_retry(finished);
                    continue;
                }
            }
            // Row 1788: who steered was told of the refusal and still has the message. Sent from
            // the queue, it can already run as the next turn under the same id: this result is
            // not that turn's and must not end it.
            if matches!(
                &finished.result,
                Err(DaemonError::ProviderPromptSteerRejected { .. }
                    | DaemonError::OpenCodeSteerConflict)
            ) {
                continue;
            }
            if let Err(error) = &finished.result {
                if self
                    .provider_store
                    .get_run(&finished.provider_run_id)
                    .is_ok_and(|run| {
                        crate::provider::renewal_failure::renewal_failed(
                            run.adapter_key(),
                            &error.to_string(),
                        )
                    })
                {
                    // Thread preparation can refuse a login before a turn has any output.
                    // Let the async recovery path claim the prompt before settling it.
                    follow_ups.provider_auth_failures.push(finished);
                    continue;
                }
            }
            let settlement_retry_attempt = finished.settlement_retry_attempt;
            match finished.result {
                Ok(acknowledgement) => {
                    if let Err(error) = self.finish_structured_prompt_delivery(
                        &finished.session_id,
                        &finished.agent_id,
                        &finished.prompt_id,
                        &finished.provider_run_id,
                        &acknowledgement,
                    ) {
                        crate::logging::warn_with_fields(
                            "daemon.prompt_delivery",
                            "failed to persist structured prompt acknowledgement",
                            serde_json::json!({
                                "session_id": &finished.session_id,
                                "agent_id": &finished.agent_id,
                                "prompt_id": &finished.prompt_id,
                                "provider_run_id": &finished.provider_run_id,
                                "error": error.to_string(),
                            }),
                        );
                        if crate::durable_state::is_retryable_durable_write_error(&error) {
                            self.provider_store
                                .schedule_finished_structured_prompt_submit_retry(
                                    crate::provider::FinishedProviderPromptSubmitJob {
                                        session_id: finished.session_id,
                                        provider_run_id: finished.provider_run_id,
                                        agent_id: finished.agent_id,
                                        prompt_id: finished.prompt_id,
                                        result: Ok(acknowledgement),
                                        settlement_retry_attempt,
                                        failure: crate::provider::DeliveryFailureReport::Unreported,
                                    },
                                );
                        }
                    }
                }
                Err(_) => {
                    follow_ups.extend(self.settle_failed_structured_prompt_submit(finished));
                }
            }
        }
        for finished in self
            .provider_store
            .drain_finished_structured_prompt_abort_jobs()
        {
            // A provider run can outlive several prompts. An old abort receipt
            // must never settle a resumed prompt, including a newer cancellation.
            let Some((_agent_id, prompt)) = self.cancelling_prompt_for_abort(
                &finished.session_id,
                &finished.provider_run_id,
                &finished.prompt_id,
            ) else {
                continue;
            };
            if let Err(error) = finished.result {
                let recipients = self
                    .attachment_store
                    .list_session_attachment_ids(&finished.session_id);
                self.record_error_notice(
                    &finished.session_id,
                    Some(&finished.provider_run_id),
                    recipients,
                    format!(
                        "Could not stop the reply: {}",
                        crate::error::person_error_message(&error)
                    ),
                );
                // Keep the cancelling owner until the bounded abort supervisor
                // has terminated the process; an RPC error is not physical settlement.
            } else {
                follow_ups
                    .completed_prompt_aborts
                    .push(crate::app::KernelPromptAbortDispatch {
                        session_id: finished.session_id,
                        provider_run_id: finished.provider_run_id,
                        prompt_id: finished.prompt_id,
                        source_attachment_id: prompt.source_attachment_id().into(),
                        pty_input: b"\x03",
                    });
            }
        }
        follow_ups
    }

    pub fn settle_failed_structured_prompt_submit(
        &self,
        finished: crate::provider::FinishedProviderPromptSubmitJob,
    ) -> WorkflowPromptDispatches {
        let mut follow_ups = WorkflowPromptDispatches::default();
        let Err(error) = finished.result else {
            return follow_ups;
        };
        let settlement_retry_attempt = finished.settlement_retry_attempt;
        let failure_reported = matches!(
            finished.failure,
            crate::provider::DeliveryFailureReport::Reported
        );
        let Ok(session) = self.session_store.get_session(&finished.session_id) else {
            return follow_ups;
        };
        let Some(failed_prompt) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, &finished.agent_id)
            .filter(|prompt| prompt.id() == finished.prompt_id)
        else {
            return self.settle_ended_structured_prompt_submit(
                crate::provider::FinishedProviderPromptSubmitJob {
                    result: Err(error),
                    ..finished
                },
            );
        };
        let provider_run = self.provider_store.get_run(&finished.provider_run_id).ok();
        let mut _settlement_claim = None;
        let mut cancelled_first = false;
        let diagnostic = format!("Provider prompt dispatch failed: {error}");
        if let Some(provider_run) = provider_run.as_ref() {
            match self.prepare_failed_prompt_resume_invalidation(
                &finished.session_id,
                &finished.agent_id,
                &finished.prompt_id,
                provider_run,
                &error,
                &diagnostic,
            ) {
                Ok(FailedPromptResumePreparation::NotRequired) => {}
                Ok(FailedPromptResumePreparation::Cleared {
                    claim,
                    cancelled_first: cancelled,
                }) => {
                    _settlement_claim = Some(claim);
                    cancelled_first = cancelled;
                }
                Ok(FailedPromptResumePreparation::Superseded) => {
                    crate::logging::warn_with_fields(
                        "daemon.prompt_delivery",
                        "structured prompt failure was superseded by newer delivery state",
                        serde_json::json!({
                            "session_id": &finished.session_id,
                            "agent_id": &finished.agent_id,
                            "prompt_id": &finished.prompt_id,
                            "provider_run_id": &finished.provider_run_id,
                        }),
                    );
                    return follow_ups;
                }
                Err(clear_error) => {
                    crate::logging::warn_with_fields(
                        "durable_state.recovery",
                        "failed to durably invalidate provider resume after prompt dispatch failure",
                        serde_json::json!({
                            "session_id": &finished.session_id,
                            "agent_id": &finished.agent_id,
                            "prompt_id": &finished.prompt_id,
                            "provider_run_id": &finished.provider_run_id,
                            "error": clear_error.to_string(),
                        }),
                    );
                    if crate::durable_state::is_retryable_durable_write_error(&clear_error) {
                        self.provider_store
                            .schedule_finished_structured_prompt_submit_retry(
                                crate::provider::FinishedProviderPromptSubmitJob {
                                    session_id: finished.session_id,
                                    provider_run_id: finished.provider_run_id,
                                    agent_id: finished.agent_id,
                                    prompt_id: finished.prompt_id,
                                    result: Err(error),
                                    settlement_retry_attempt,
                                    failure: crate::provider::DeliveryFailureReport::Unreported,
                                },
                            );
                    }
                    return follow_ups;
                }
            }
        }
        if _settlement_claim.is_none() {
            let Some(claim) = self
                .prompt_state_owner
                .try_claim_active_prompt_delivery_settlement(
                    &session,
                    &finished.agent_id,
                    &finished.prompt_id,
                    &finished.provider_run_id,
                )
            else {
                return follow_ups;
            };
            _settlement_claim = Some(claim);
        }
        if provider_run.is_some() {
            if let Ok(outcome) = self
                .provider_store
                .terminate_run_provider_only(&finished.session_id, &finished.provider_run_id)
            {
                let ended = outcome.into_run();
                let _ = self
                    .clear_active_provider_run_session_pointer(&finished.session_id, ended.id());
                follow_ups
                    .retired_provider_runs
                    .push(ended.id().to_string());
                self.provider_run_projection.update(ended);
            }
        }
        if let Ok(run) = self
            .provider_store
            .record_terminal_diagnostic(&finished.provider_run_id, diagnostic.clone())
        {
            self.provider_run_projection.update(run);
        }
        let adapter_key = provider_run
            .as_ref()
            .map(|run| run.adapter_key())
            .unwrap_or_default();
        let half_handed_over_restart = provider_run
            .as_ref()
            .is_some_and(|run| run.state() == crate::provider::ProviderRunState::Ended)
            && failed_prompt.durable_delivery_phase()
                == Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
            && !crate::provider::failed_to_start_before_prompt(&error);
        let failure = if failure_reported {
            self.dispatch_failure_outcome(&finished.session_id, adapter_key, &error)
        } else {
            self.record_dispatch_failure_output(
                &finished.session_id,
                &finished.provider_run_id,
                &finished.agent_id,
                adapter_key,
                &error,
            )
        }
        .or_else(|| {
            half_handed_over_restart.then(|| {
                let outcome = provider_run
                    .as_ref()
                    .and_then(|run| run.terminal_diagnostic())
                    .map(|diag| {
                        let scrubbed = self
                            .scrub_room_provider_diagnostic(&finished.session_id, diag.to_string());
                        crate::provider::TurnOutcome::classify(adapter_key, &scrubbed)
                    })
                    .unwrap_or_else(|| {
                        let reason = if provider_run
                            .as_ref()
                            .is_some_and(|run| run.ended_for_profile_change())
                        {
                            "The agent's provider restarted while handing over your message, so it may have partly run."
                        } else {
                            "The agent's provider stopped while handing over your message, so it may have partly run."
                        };
                        crate::provider::TurnOutcome::new(
                            crate::provider::TurnOutcomeKind::InterruptedByRestart,
                            false,
                            reason,
                        )
                    });
                if !failure_reported {
                    self.record_provider_failure_notice(
                        &finished.session_id,
                        &finished.provider_run_id,
                        &finished.agent_id,
                        outcome.notice(),
                    );
                }
                outcome
            })
        });
        let already_shown_outcome = failure.is_some();
        let provider_name = provider_run
            .as_ref()
            .map(|run| run.provider())
            .unwrap_or(adapter_key);
        let provider_termination =
            crate::provider::is_unresponsive_provider_error(&error).then(|| {
                let reason =
                    self.scrub_room_provider_diagnostic(&finished.session_id, diagnostic.clone());
                crate::provider::ProviderRunTermination::unresponsive_provider(
                    provider_name,
                    &reason,
                    crate::session::unix_epoch_ms(),
                )
            });
        match self.settle_failed_local_prompt_without_advance(
            &finished.session_id,
            &finished.agent_id,
            &finished.prompt_id,
            &finished.provider_run_id,
            &diagnostic,
            failure.clone().filter(|_| !cancelled_first).map(|failure| {
                super::prompt::FailedDeliveryOutcome {
                    failure,
                    provider_termination,
                }
            }),
        ) {
            Ok(Some(released_claim)) => {
                if half_handed_over_restart {
                    if let Some(reason) = failure.as_ref().map(|outcome| outcome.reason.clone()) {
                        follow_ups.interrupted_inbox_deliveries.push((
                            finished.session_id.clone(),
                            finished.agent_id.clone(),
                            finished.prompt_id.clone(),
                            reason,
                        ));
                    }
                }
                self.record_failed_request(
                    &finished.session_id,
                    &finished.provider_run_id,
                    &finished.agent_id,
                    &failed_prompt,
                    failure.as_ref(),
                );
                if let Some(run) = provider_run {
                    let call_failure = failure.unwrap_or_else(|| {
                        let scrubbed = self.scrub_room_provider_diagnostic(
                            &finished.session_id,
                            error.to_string(),
                        );
                        crate::provider::TurnOutcome::classify(run.adapter_key(), &scrubbed)
                    });
                    follow_ups.call_agent_turn_failures.push(
                        super::workflow_prompt_dispatches::CallAgentTurnFailure {
                            session_id: finished.session_id.clone(),
                            agent_id: finished.agent_id.clone(),
                            failure: call_failure,
                            provider_run: run,
                        },
                    );
                }
                // MP-08/MP-10: the retired run cannot deliver the accepted
                // backlog. Re-enter the normal Vault-aware queue path.
                follow_ups
                    .project_queue_promotions
                    .push((finished.session_id.clone(), finished.agent_id.clone()));
                if released_claim {
                    follow_ups.extend(self.workflow_retry_blocked_claims());
                }
            }
            Ok(None) => {}
            Err(settlement_error) => {
                crate::logging::warn_with_fields(
                    "daemon.prompt_delivery",
                    "failed to settle structured prompt dispatch failure",
                    serde_json::json!({
                        "session_id": finished.session_id,
                        "agent_id": finished.agent_id,
                        "prompt_id": finished.prompt_id,
                        "provider_run_id": finished.provider_run_id,
                        "error": settlement_error.to_string(),
                    }),
                );
                // A turn whose removal is durable failed, and its settlement's retry ends it and
                // promotes the queue. Otherwise the turn keeps its prompt, claim and activity,
                // and the kernel's durable mark for restart recovery; this same settlement runs
                // again once its writes land, and its success arm promotes the queue.
                if self.retry_held_turn_settlement(
                    &finished.session_id,
                    &finished.agent_id,
                    &finished.prompt_id,
                    &finished.provider_run_id,
                    settlement_retry_attempt,
                ) {
                    self.record_failed_request(
                        &finished.session_id,
                        &finished.provider_run_id,
                        &finished.agent_id,
                        &failed_prompt,
                        failure.as_ref(),
                    );
                    if let Some(run) = provider_run {
                        let call_failure = failure.unwrap_or_else(|| {
                            let scrubbed = self.scrub_room_provider_diagnostic(
                                &finished.session_id,
                                error.to_string(),
                            );
                            crate::provider::TurnOutcome::classify(run.adapter_key(), &scrubbed)
                        });
                        follow_ups.call_agent_turn_failures.push(
                            super::workflow_prompt_dispatches::CallAgentTurnFailure {
                                session_id: finished.session_id.clone(),
                                agent_id: finished.agent_id.clone(),
                                failure: call_failure,
                                provider_run: run,
                            },
                        );
                    }
                } else if crate::durable_state::is_retryable_durable_write_error(&settlement_error)
                {
                    self.provider_store
                        .schedule_finished_structured_prompt_submit_retry(
                            crate::provider::FinishedProviderPromptSubmitJob {
                                session_id: finished.session_id,
                                provider_run_id: finished.provider_run_id,
                                agent_id: finished.agent_id,
                                prompt_id: finished.prompt_id,
                                result: Err(error),
                                settlement_retry_attempt,
                                failure: crate::provider::DeliveryFailureReport::Reported,
                            },
                        );
                    return follow_ups;
                }
                let _ = self.session_snapshot(&finished.session_id);
            }
        }
        crate::logging::warn_with_fields(
            "daemon.prompt_delivery",
            "structured prompt dispatch failed",
            serde_json::json!({
                "session_id": finished.session_id,
                "agent_id": finished.agent_id,
                "prompt_id": finished.prompt_id,
                "provider_run_id": finished.provider_run_id,
            }),
        );
        // When `record_dispatch_failure_output` already wrote the classified provider outcome,
        // do not emit a second notice line for the same failure.
        if !already_shown_outcome {
            let recipients = self
                .attachment_store
                .list_session_attachment_ids(&finished.session_id);
            self.record_error_notice(
                &finished.session_id,
                Some(&finished.provider_run_id),
                recipients,
                crate::terminal::dispatch_failure_owner_notice(None, &error),
            );
        }
        follow_ups
    }

    /// The retry of a local dispatch failure whose settlement could not be written: the turn keeps
    /// its prompt, claim and activity until this ends it with the failure the dispatch saw, then the
    /// agent's queue is promoted as the first pass would have. It runs again while writes fail.
    fn settle_failed_local_delivery(
        &self,
        finished: crate::provider::FinishedProviderPromptSubmitJob,
    ) -> WorkflowPromptDispatches {
        let mut follow_ups = WorkflowPromptDispatches::default();
        let crate::provider::DeliveryFailureReport::Local(local) = finished.failure else {
            return follow_ups;
        };
        let crate::provider::LocalDeliveryFailure {
            reason,
            outcome,
            provider_termination,
        } = *local;
        let Some(failed_prompt) = self
            .session_store
            .get_session(&finished.session_id)
            .ok()
            .and_then(|session| {
                self.prompt_state_owner
                    .active_prompt_for_agent(&session, &finished.agent_id)
            })
            .filter(|prompt| prompt.id() == finished.prompt_id)
        else {
            // Settled meanwhile by its owner's Stop or a restart.
            return follow_ups;
        };
        match self.settle_failed_local_prompt_without_advance(
            &finished.session_id,
            &finished.agent_id,
            &finished.prompt_id,
            &finished.provider_run_id,
            &reason,
            outcome
                .clone()
                .map(|failure| super::prompt::FailedDeliveryOutcome {
                    failure,
                    provider_termination: provider_termination.clone(),
                }),
        ) {
            Ok(Some(released_claim)) => {
                self.record_failed_request(
                    &finished.session_id,
                    &finished.provider_run_id,
                    &finished.agent_id,
                    &failed_prompt,
                    outcome.as_ref(),
                );
                follow_ups
                    .project_queue_promotions
                    .push((finished.session_id, finished.agent_id));
                if released_claim {
                    follow_ups.extend(self.workflow_retry_blocked_claims());
                }
            }
            Ok(None) => {}
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.prompt_delivery",
                    "failed to settle prompt after dispatch failure",
                    serde_json::json!({
                        "session_id": &finished.session_id,
                        "agent_id": &finished.agent_id,
                        "prompt_id": &finished.prompt_id,
                        "provider_run_id": &finished.provider_run_id,
                        "settlement_retry_attempt": finished.settlement_retry_attempt,
                        "error": error.to_string(),
                    }),
                );
                if self.retry_held_turn_settlement(
                    &finished.session_id,
                    &finished.agent_id,
                    &finished.prompt_id,
                    &finished.provider_run_id,
                    finished.settlement_retry_attempt,
                ) {
                    self.record_failed_request(
                        &finished.session_id,
                        &finished.provider_run_id,
                        &finished.agent_id,
                        &failed_prompt,
                        outcome.as_ref(),
                    );
                } else {
                    self.retry_failed_local_delivery(
                        crate::provider::FinishedProviderPromptSubmitJob {
                            failure: crate::provider::DeliveryFailureReport::Local(Box::new(
                                crate::provider::LocalDeliveryFailure {
                                    reason,
                                    outcome,
                                    provider_termination,
                                },
                            )),
                            ..finished
                        },
                        &error,
                    );
                }
            }
        }
        follow_ups
    }

    /// A local dispatch failure whose turn could not be ended yet keeps its prompt, claim and
    /// activity; while the failure is a write that can still land, its own retry ends the turn.
    /// False when the failure cannot be retried.
    pub fn retry_failed_local_delivery(
        &self,
        finished: crate::provider::FinishedProviderPromptSubmitJob,
        settlement_error: &DaemonError,
    ) -> bool {
        if !crate::durable_state::is_retryable_durable_write_error(settlement_error) {
            return false;
        }
        self.provider_store
            .schedule_finished_structured_prompt_submit_retry(finished);
        true
    }

    /// Hands a held turn's settlement to its retry, which ends the turn and promotes the agent's
    /// queue however long storage takes; that queue waits until then. False when `prompt_id` is
    /// not held.
    pub fn retry_held_turn_settlement(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: &str,
        settlement_retry_attempt: u32,
    ) -> bool {
        if self
            .prompt_state_owner
            .held_ended_turn(session_id, agent_id)
            .is_none_or(|ended_turn| ended_turn.prompt.id() != prompt_id)
        {
            return false;
        }
        self.provider_store
            .schedule_finished_structured_prompt_submit_retry(
                crate::provider::FinishedProviderPromptSubmitJob {
                    session_id: session_id.to_string(),
                    provider_run_id: provider_run_id.to_string(),
                    agent_id: agent_id.to_string(),
                    prompt_id: prompt_id.to_string(),
                    result: Err(DaemonError::LocalTransport {
                        operation: "durable_state.settle_ended_turn",
                        message: "the ended turn's settlement is not published yet".to_string(),
                    }),
                    settlement_retry_attempt,
                    failure: crate::provider::DeliveryFailureReport::Reported,
                },
            );
        true
    }

    /// The retry of a turn whose removal was written before its settlement finished (a failure
    /// after that commit, or a restart): the settlement finishes from the removal's record, and the
    /// queue is promoted as the first pass would have. It runs again while the turn is held.
    fn settle_ended_structured_prompt_submit(
        &self,
        finished: crate::provider::FinishedProviderPromptSubmitJob,
    ) -> WorkflowPromptDispatches {
        let mut follow_ups = WorkflowPromptDispatches::default();
        let ended_turn = match self.settle_ended_turn(
            &finished.session_id,
            &finished.agent_id,
            &finished.prompt_id,
        ) {
            Ok(Some(ended_turn)) => ended_turn,
            Ok(None) => return follow_ups,
            Err(settlement_error) => {
                crate::logging::warn_with_fields(
                    "daemon.prompt_delivery",
                    "failed to finish the settlement of an ended prompt",
                    serde_json::json!({
                        "session_id": &finished.session_id,
                        "agent_id": &finished.agent_id,
                        "prompt_id": &finished.prompt_id,
                        "provider_run_id": &finished.provider_run_id,
                        "error": settlement_error.to_string(),
                    }),
                );
                self.provider_store
                    .schedule_finished_structured_prompt_submit_retry(finished);
                return follow_ups;
            }
        };
        // The first pass reported the failure when it handed the turn over.
        if let Some(failure) = ended_turn.failure.as_ref() {
            let suppress_error_state = failure.kind == crate::provider::TurnOutcomeKind::UsageLimit
                && self
                    .agent_store
                    .get_agent(&finished.agent_id)
                    .is_ok_and(|agent| agent.usage_limit_auto_resuming());
            if !suppress_error_state {
                let _ = self
                    .agent_store
                    .set_agent_state(&finished.agent_id, crate::agent::AgentState::Error);
            }
        }
        let released_claim = self.clear_prompt_activity(&finished.provider_run_id);
        follow_ups
            .project_queue_promotions
            .push((finished.session_id.clone(), finished.agent_id.clone()));
        if ended_turn.workflow_step.is_some() {
            // Its step's end released the step's claim and may let its workflow go on.
            follow_ups.extend(self.workflow_maybe_start_next_queued_prompt(&finished.session_id));
            follow_ups.extend(self.workflow_retry_blocked_claims());
        } else if released_claim {
            follow_ups.extend(self.workflow_retry_blocked_claims());
        }
        follow_ups
    }

    fn redispatch_after_idle_provider_exit(
        &self,
        finished: &crate::provider::FinishedProviderPromptSubmitJob,
    ) -> Result<Option<crate::app::KernelPromptDispatch>, DaemonError> {
        let session = self.session_store.get_session(&finished.session_id)?;
        let Some(_claim) = self
            .prompt_state_owner
            .try_claim_active_prompt_delivery_settlement(
                &session,
                &finished.agent_id,
                &finished.prompt_id,
                &finished.provider_run_id,
            )
        else {
            return Ok(None);
        };
        let Some(prompt) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, &finished.agent_id)
            .filter(|prompt| {
                prompt.id() == finished.prompt_id
                    && prompt.status() != crate::session::PromptStatus::Cancelling
            })
        else {
            return Ok(None);
        };
        // The same step as the idle sweep: a process that ended before its
        // first turn leaves a session the next run must not resume again.
        self.end_runs_whose_idle_process_exited(Some(&finished.provider_run_id));
        let ended = self.provider_store.retire_run_before_prompt_write(
            &finished.session_id,
            &finished.provider_run_id,
            &finished.prompt_id,
        )?;
        self.clear_active_provider_run_session_pointer(&finished.session_id, ended.id())?;
        self.provider_run_projection.update(ended);
        // The actor refused before any provider write. Keep the same admitted
        // prompt and its event receipt, and let dispatch rebind it to a fresh run.
        Ok(Some(crate::app::KernelPromptDispatch {
            session_id: finished.session_id.clone(),
            provider_run_id: finished.provider_run_id.clone(),
            agent_id: finished.agent_id.clone(),
            prompt_id: finished.prompt_id.clone(),
            target_active_prompt_id: None,
            source_attachment_id: prompt.source_attachment_id().to_string(),
            prompt: prompt.prompt().to_string(),
            hidden_system_context: prompt.hidden_system_context().to_string(),
            attachments: prompt.attachments().to_vec(),
            prompt_origin: prompt.prompt_origin(),
            external_provider: prompt.external_provider().map(str::to_string),
            external_provider_session_id: prompt.external_provider_session_id().map(str::to_string),
            external_provider_turn_id: prompt.external_provider_turn_id().map(str::to_string),
            steering: false,
        }))
    }

    /// Row 1091: recovers a turn whose deferred provider resume failed before `turn/start`
    /// (for example Codex `no rollout found for thread id` after a kernel restart) by durably
    /// clearing the stale provider session, retiring the failed run, and redispatching the
    /// exact same turn on a fresh run that rebuilds context from Chariox history.
    fn redispatch_after_missing_provider_resume(
        &self,
        finished: &crate::provider::FinishedProviderPromptSubmitJob,
        provider_run: &crate::provider::RuntimeProviderRun,
    ) -> Result<MissingResumeRedispatch, DaemonError> {
        let session = self.session_store.get_session(&finished.session_id)?;
        let Some(prompt) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, &finished.agent_id)
            .filter(|prompt| prompt.id() == finished.prompt_id)
        else {
            return Ok(MissingResumeRedispatch::FallThrough);
        };
        // Respect owner cancellation and already-marked failing deliveries.
        if prompt.is_external()
            || prompt.status() == crate::session::PromptStatus::Cancelling
            || prompt.durable_delivery_failure_pending()
        {
            return Ok(MissingResumeRedispatch::FallThrough);
        }
        let recovery_op_id = prompt
            .durable_recovery_operation_id()
            .filter(|_| {
                prompt.durable_recovery_phase()
                    != Some(crate::session::DurablePromptDeliveryPhase::Delivered)
            })
            .map(str::to_string);
        if recovery_op_id.is_none()
            && prompt.durable_delivery_phase()
                == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        {
            return Ok(MissingResumeRedispatch::FallThrough);
        }
        let provider = provider_run.adapter_key();
        let Some(stale_provider_session_id) = prompt
            .durable_delivery_provider_session_id()
            .map(str::to_string)
            .or_else(|| {
                provider_run
                    .resume_state()
                    .provider_session_id(provider)
                    .map(str::to_string)
            })
        else {
            return Ok(MissingResumeRedispatch::FallThrough);
        };
        let Some(_claim) = self
            .prompt_state_owner
            .try_claim_active_prompt_delivery_settlement(
                &session,
                &finished.agent_id,
                &finished.prompt_id,
                &finished.provider_run_id,
            )
        else {
            return Ok(MissingResumeRedispatch::Superseded);
        };
        match self
            .agent_store
            .clear_provider_resume_state_durably_if_matches(
                &self.durable_state_store,
                &finished.agent_id,
                provider,
                &stale_provider_session_id,
                provider_run.id(),
                "failed_provider_resume_state_cleared",
            )? {
            crate::agent::ProviderResumeClearOutcome::Cleared
            | crate::agent::ProviderResumeClearOutcome::AlreadyAbsent => {}
            crate::agent::ProviderResumeClearOutcome::Required => {
                return Ok(MissingResumeRedispatch::FallThrough);
            }
            crate::agent::ProviderResumeClearOutcome::Superseded { .. } => {
                return Ok(MissingResumeRedispatch::Superseded);
            }
        }
        self.record_internal_notice(
            provider_run.session_id(),
            Some(provider_run.id()),
            self.attachment_store
                .list_session_attachment_ids(provider_run.session_id()),
            "The previous provider session is no longer available. Recovering this turn from saved history.",
        );
        let ended = self.provider_store.retire_run_before_prompt_write(
            &finished.session_id,
            &finished.provider_run_id,
            &finished.prompt_id,
        )?;
        self.clear_active_provider_run_session_pointer(&finished.session_id, ended.id())?;
        self.provider_run_projection.update(ended);
        let dispatch = if let Some(operation_id) = recovery_op_id {
            super::restart_recovery_runtime::recovery_continuation_dispatch_for_history_rebuild(
                &session,
                &prompt,
                finished.provider_run_id.clone(),
                &operation_id,
            )
        } else {
            crate::app::KernelPromptDispatch {
                session_id: finished.session_id.clone(),
                provider_run_id: finished.provider_run_id.clone(),
                agent_id: finished.agent_id.clone(),
                prompt_id: finished.prompt_id.clone(),
                target_active_prompt_id: None,
                source_attachment_id: prompt.source_attachment_id().to_string(),
                prompt: prompt.prompt().to_string(),
                hidden_system_context: prompt.hidden_system_context().to_string(),
                attachments: prompt.attachments().to_vec(),
                prompt_origin: prompt.prompt_origin(),
                external_provider: prompt.external_provider().map(str::to_string),
                external_provider_session_id: prompt
                    .external_provider_session_id()
                    .map(str::to_string),
                external_provider_turn_id: prompt.external_provider_turn_id().map(str::to_string),
                steering: false,
            }
        };
        Ok(MissingResumeRedispatch::Redispatch(Box::new(dispatch)))
    }

    fn prepare_failed_prompt_resume_invalidation(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        provider_run: &crate::provider::RuntimeProviderRun,
        error: &DaemonError,
        failure_reason: &str,
    ) -> Result<FailedPromptResumePreparation, DaemonError> {
        if crate::app::failed_provider_resume_state_replacement(provider_run, error).is_none() {
            return Ok(FailedPromptResumePreparation::NotRequired);
        }
        let provider = provider_run.adapter_key();
        let session = self.session_store.get_session(session_id)?;
        let Some(settlement_claim) = self
            .prompt_state_owner
            .try_claim_active_prompt_delivery_settlement(
                &session,
                agent_id,
                prompt_id,
                provider_run.id(),
            )
        else {
            return Ok(FailedPromptResumePreparation::Superseded);
        };
        let Some(active_prompt) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        else {
            return Ok(FailedPromptResumePreparation::Superseded);
        };
        let Some(stale_provider_session_id) = active_prompt
            .durable_delivery_provider_session_id()
            .map(str::to_string)
        else {
            return Err(DaemonError::LocalTransport {
                operation: "invalidate provider resume after prompt delivery failure",
                message: format!(
                    "prompt `{prompt_id}` has no durable provider session identity for run `{}`",
                    provider_run.id()
                ),
            });
        };
        let Some(marked) = self.compare_and_mark_active_prompt_delivery_failure(
            session_id,
            agent_id,
            prompt_id,
            provider_run.id(),
            &stale_provider_session_id,
            (
                active_prompt.status(),
                crate::session::PromptStatus::Cancelling,
            ),
            failure_reason,
        )?
        else {
            return Ok(FailedPromptResumePreparation::Superseded);
        };
        // The first mark decided whether the owner's cancellation came first; a retry after a
        // failed resume-state write finds the turn cancelling by that mark, not by the owner.
        let cancelled_first = marked.durable_delivery_failure_owner_cancelled();
        let cleared = self
            .agent_store
            .clear_provider_resume_state_durably_if_matches(
                &self.durable_state_store,
                agent_id,
                provider,
                &stale_provider_session_id,
                provider_run.id(),
                "failed_provider_resume_state_cleared",
            )?;
        match cleared {
            crate::agent::ProviderResumeClearOutcome::Cleared => {}
            crate::agent::ProviderResumeClearOutcome::Required => {
                return Ok(FailedPromptResumePreparation::NotRequired);
            }
            crate::agent::ProviderResumeClearOutcome::AlreadyAbsent => {
                return Ok(FailedPromptResumePreparation::Cleared {
                    claim: settlement_claim,
                    cancelled_first,
                });
            }
            crate::agent::ProviderResumeClearOutcome::Superseded {
                current_provider_session_id,
            } => {
                self.restore_active_prompt_after_resume_superseded(
                    session_id,
                    agent_id,
                    prompt_id,
                    provider_run.id(),
                    &stale_provider_session_id,
                    &current_provider_session_id,
                )?;
                return Ok(FailedPromptResumePreparation::Superseded);
            }
        }
        self.record_error_notice(
            provider_run.session_id(),
            Some(provider_run.id()),
            self.attachment_store
                .list_session_attachment_ids(provider_run.session_id()),
            crate::provider::provider_resume_failure_notice(provider, &stale_provider_session_id)
                .unwrap_or_else(|| {
                    "The previous provider session is no longer available. The next turn will start fresh."
                        .to_string()
                }),
        );
        Ok(FailedPromptResumePreparation::Cleared {
            claim: settlement_claim,
            cancelled_first,
        })
    }

    fn finish_structured_prompt_delivery(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: &str,
        acknowledgement: &crate::provider::ProviderPromptSubmitAcknowledgement,
    ) -> Result<(), DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let Some(_settlement_claim) = self
            .prompt_state_owner
            .try_claim_active_prompt_delivery_settlement(
                &session,
                agent_id,
                prompt_id,
                provider_run_id,
            )
        else {
            return Ok(());
        };
        let run = self.provider_store.get_run(provider_run_id)?;
        // A substitute run reruns one turn; it never becomes the agent's profile.
        if let Some(run_agent_id) = run
            .agent_instance_id()
            .filter(|_| run.turn_substitute().is_none())
        {
            self.agent_store.set_agent_provider_resume_state_durably(
                &self.durable_state_store,
                run_agent_id,
                acknowledgement.resume_state.clone(),
                run.id(),
                (
                    run.provider(),
                    crate::account_profile::provider_account_selection_for_run(&run),
                ),
            )?;
        }
        self.provider_store.acknowledge_skill_prompt_delivery(
            session_id,
            agent_id,
            prompt_id,
            provider_run_id,
        )?;
        let run = self
            .provider_store
            .apply_prompt_submit_acknowledgement(provider_run_id, acknowledgement)?;
        self.provider_run_projection.update(run.clone());
        self.mark_active_prompt_delivery(
            session_id,
            agent_id,
            prompt_id,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(provider_run_id.to_string()),
            run.provider_session_id().map(str::to_string),
        )?;
        self.consume_delivered_turn_context(session_id, agent_id, prompt_id, &run);
        let session = self.session_store.get_session(session_id)?;
        if let Some(active) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        {
            if active.id() == prompt_id
                && active.durable_recovery_phase()
                    == Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
            {
                if let Some(operation_id) = active.durable_recovery_operation_id() {
                    self.mark_active_prompt_recovery_phase(
                        session_id,
                        agent_id,
                        prompt_id,
                        operation_id,
                        crate::session::DurablePromptDeliveryPhase::Delivered,
                    )?;
                }
            }
        }
        Ok(())
    }

    pub fn clear_prompt_activity(&self, provider_run_id: &str) -> bool {
        self.clear_prompt_activity_at(provider_run_id, None)
    }

    pub fn clear_prompt_activity_at(
        &self,
        provider_run_id: &str,
        observed_at_ms: Option<u64>,
    ) -> bool {
        self.clear_prompt_activity_at_with_activity_mutation(
            provider_run_id,
            observed_at_ms,
            self.begin_managed_activity_mutation(),
        )
    }

    pub fn clear_prompt_activity_at_with_activity_mutation(
        &self,
        provider_run_id: &str,
        observed_at_ms: Option<u64>,
        activity_mutation: super::managed_activity_runtime_state::ManagedActivityMutation<'_>,
    ) -> bool {
        self.provider_output_deadlines.clear(provider_run_id);
        self.structured_output_records
            .clear_lost_history_writes(provider_run_id);
        let prompt_activity = self.prompt_activity.write().remove(provider_run_id);
        let active_turn = self.active_turns.get(provider_run_id);
        if prompt_activity.is_some() || active_turn.is_some() {
            if let Ok(run) = self.provider_store.get_run(provider_run_id) {
                crate::runtime::command_latency::log_provider_turn_completed(
                    &run,
                    active_turn.as_ref(),
                    prompt_activity.as_ref(),
                );
            }
        }
        self.active_turns.clear(provider_run_id);
        crate::runtime::process_resources::set_open_tools_for_key(provider_run_id, false, false);
        let released_claim = self.prompt_workspace_claims.remove(provider_run_id);
        // Prompt state is mirrored before settlement history is appended. The active turn is
        // the reporter's barrier across that window, so publish a second change only after the
        // turn has been cleared by the completed settlement path.
        if let Some(turn) = active_turn.as_ref() {
            if let Err(error) = self.record_session_activity(
                &turn.session_id,
                observed_at_ms.unwrap_or_else(crate::session::unix_epoch_ms),
            ) {
                crate::logging::error_with_fields(
                    "daemon.activity",
                    "Could not persist session turn activity",
                    serde_json::json!({"session_id": turn.session_id, "error": error.to_string()}),
                );
            }
            activity_mutation.record_prompt_finish_at(observed_at_ms);
            self.runtime_projection_changes.record_change();
        } else {
            activity_mutation.record();
        }
        released_claim
    }

    pub fn clear_session_prompt_runtime_state(&self, session_id: &str) {
        let provider_run_ids = self
            .provider_store
            .list_runs()
            .into_iter()
            .filter(|run| run.session_id() == session_id)
            .map(|run| run.id().to_string())
            .collect::<Vec<_>>();
        for provider_run_id in provider_run_ids {
            let _ = self.clear_prompt_activity(&provider_run_id);
        }
        let activity_mutation = self.begin_managed_activity_mutation();
        let cleared_active_turns = self.active_turns.clear_session(session_id);
        if cleared_active_turns > 0 {
            activity_mutation.record_prompt_finish_at(None);
            self.runtime_projection_changes.record_change();
        }
        let _ = self
            .prompt_workspace_claims
            .remove_matching(|claim| claim.session_id == session_id);
    }

    pub fn clear_agent_prompt_runtime_state(&self, session_id: &str, agent_id: &str) {
        let provider_run_ids = self
            .provider_store
            .list_runs()
            .into_iter()
            .filter(|run| {
                run.session_id() == session_id && run.agent_instance_id() == Some(agent_id)
            })
            .map(|run| run.id().to_string())
            .collect::<Vec<_>>();
        for provider_run_id in provider_run_ids {
            let _ = self.clear_prompt_activity(&provider_run_id);
        }
        let activity_mutation = self.begin_managed_activity_mutation();
        let cleared_active_turns = self.active_turns.clear_agent(session_id, agent_id);
        if cleared_active_turns > 0 {
            activity_mutation.record_prompt_finish_at(None);
            self.runtime_projection_changes.record_change();
        }
    }

    pub fn release_workflow_node_workspace_claim(
        &self,
        session_id: &str,
        workflow_run_id: &str,
        workflow_node_run_id: &str,
    ) -> bool {
        let owner = format!("{workflow_run_id}:{workflow_node_run_id}");
        self.prompt_workspace_claims.remove_matching(|claim| {
            claim.session_id == session_id
                && claim.attachment_id.as_deref() == Some(owner.as_str())
                && claim.operation == "workflow_node_dispatch"
        }) > 0
    }

    pub fn note_prompt_started(&self, provider_run_id: &str) {
        let active_turn = self
            .provider_store
            .get_run(provider_run_id)
            .ok()
            .and_then(|run| {
                let session_id = run.session_id().to_string();
                let agent_id = run.agent_instance_id()?.to_string();
                let session = self.session_store.get_session(&session_id).ok()?;
                let prompt = self
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &agent_id)?;
                let prompt_id = prompt.id().to_string();
                Some(
                    crate::app::ActiveTurnState::new(
                        session_id,
                        agent_id,
                        prompt_id,
                        provider_run_id.to_string(),
                    )
                    .with_prompt_metadata(&prompt)
                    .with_phase(crate::app::ActiveTurnPhase::AwaitingFirstOutput),
                )
            });
        let incoming_prompt_id = active_turn
            .as_ref()
            .map(|incoming| incoming.prompt_id.as_str());
        let same_active_turn = active_turn.as_ref().is_some_and(|incoming| {
            self.active_turns
                .get(provider_run_id)
                .is_some_and(|existing| {
                    existing.session_id == incoming.session_id
                        && existing.agent_id == incoming.agent_id
                        && existing.prompt_id == incoming.prompt_id
                })
        });
        {
            let mut prompt_activity = self.prompt_activity.write();
            let activity = prompt_activity
                .entry(provider_run_id.to_owned())
                .or_default();
            // The PTY reader can deliver a response between worker admission
            // and the write acknowledgement. Starting the same prompt again
            // must not erase that response or restart its quiet window.
            let same_prompt =
                incoming_prompt_id.is_some() && activity.prompt_id.as_deref() == incoming_prompt_id;
            if !same_prompt {
                if same_active_turn {
                    // Early tool updates can precede their prompt association.
                    activity.last_output_at = None;
                    activity.saw_response_content = false;
                } else {
                    *activity = Default::default();
                }
                activity.prompt_id = incoming_prompt_id.map(str::to_owned);
            }
            activity.completion_recorded = false;
            activity.settlement_requested = false;
        }
        crate::runtime::process_resources::wake_for_key(provider_run_id);
        if let Some(turn) = active_turn {
            if let Err(error) =
                self.record_session_activity(&turn.session_id, crate::session::unix_epoch_ms())
            {
                crate::logging::error_with_fields(
                    "daemon.activity",
                    "Could not persist session turn activity",
                    serde_json::json!({"session_id": turn.session_id, "error": error.to_string()}),
                );
            }
            let activity_mutation = self.begin_managed_activity_mutation();
            self.active_turns.start(turn);
            self.active_turns
                .mark_awaiting_first_output(provider_run_id);
            activity_mutation.record();
            self.schedule_quiet_provider_recheck(provider_run_id);
        }
    }

    /// Advances run output activity without promoting `Thinking` to `Streaming`.
    pub fn note_prompt_non_streaming_activity(&self, provider_run_id: &str) {
        let _ = self.provider_store.record_run_output(provider_run_id);
        let tracked = if let Some(state) = self.prompt_activity.write().get_mut(provider_run_id) {
            state.last_output_at = Some(Instant::now());
            true
        } else {
            false
        };
        if tracked {
            self.schedule_quiet_provider_recheck(provider_run_id);
        }
    }

    pub fn note_prompt_output(&self, provider_run_id: &str) {
        let _ = self.provider_store.record_run_output(provider_run_id);
        let tracked = if let Some(state) = self.prompt_activity.write().get_mut(provider_run_id) {
            state.last_output_at = Some(Instant::now());
            true
        } else {
            false
        };
        self.active_turns.mark_streaming(provider_run_id);
        if tracked {
            self.schedule_quiet_provider_recheck(provider_run_id);
        }
    }

    pub fn note_prompt_response_content(&self, provider_run_id: &str) {
        let _ = self.provider_store.record_run_output(provider_run_id);
        let first_response_content = {
            let mut prompt_activity = self.prompt_activity.write();
            if let Some(state) = prompt_activity.get_mut(provider_run_id) {
                let first_response_content = !state.saw_response_content;
                state.last_output_at = Some(Instant::now());
                state.saw_response_content = true;
                first_response_content
            } else {
                false
            }
        };
        if first_response_content {
            self.active_turns.mark_streaming(provider_run_id);
            if let Ok(run) = self.provider_store.get_run(provider_run_id) {
                let active_turn = self.active_turns.get(provider_run_id);
                crate::runtime::command_latency::log_provider_first_response_content(
                    &run,
                    active_turn.as_ref(),
                );
            }
        }
        if self.prompt_activity.read().contains_key(provider_run_id) {
            self.schedule_quiet_provider_recheck(provider_run_id);
        }
    }

    /// The provider resumed its turn (text, reasoning or thinking) after a background launch:
    /// Antigravity's ephemeral background entries no longer hold the turn open. Output alone is
    /// not this: a metadata-only update or the launch's own tool chunk must not clear them.
    pub fn note_prompt_turn_progress(&self, provider_run_id: &str) {
        if let Some(state) = self.prompt_activity.write().get_mut(provider_run_id) {
            state.clear_ephemeral_background_tools();
        }
    }

    pub fn note_prompt_tool_output(
        &self,
        provider_run_id: &str,
        merge_key: Option<&str>,
        bytes: &[u8],
    ) {
        {
            let mut prompt_activity = self.prompt_activity.write();
            if let Some(state) = prompt_activity.get_mut(provider_run_id) {
                let opened = state.observe_provider_tool(merge_key, bytes);
                let has_open_tools = !state.active_tools.is_empty();
                drop(prompt_activity);
                crate::runtime::process_resources::set_open_tools_for_key(
                    provider_run_id,
                    has_open_tools,
                    opened,
                );
                return;
            }
        }
        // After a hot reload or before a native-bridge/PTY hook ack, an active turn may emit
        // tool updates before `note_prompt_started` populates `prompt_activity`. Release the
        // `prompt_activity` write guard before touching `provider_store` / `session_store`.
        let active_prompt_id = self
            .active_turns
            .get(provider_run_id)
            .map(|turn| turn.prompt_id)
            .or_else(|| {
                let run = self.provider_store.get_run(provider_run_id).ok()?;
                let agent_id = run.agent_instance_id()?;
                let session = self.session_store.get_session(run.session_id()).ok()?;
                self.prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
                    .map(|prompt| prompt.id().to_owned())
            });
        if let Some(prompt_id) = active_prompt_id {
            let (opened, has_open_tools) = {
                let mut prompt_activity = self.prompt_activity.write();
                let entry = prompt_activity
                    .entry(provider_run_id.to_string())
                    .or_default();
                if entry.prompt_id.is_none() {
                    entry.prompt_id = Some(prompt_id);
                }
                let opened = entry.observe_provider_tool(merge_key, bytes);
                (opened, !entry.active_tools.is_empty())
            };
            crate::runtime::process_resources::set_open_tools_for_key(
                provider_run_id,
                has_open_tools,
                opened,
            );
        }
    }

    /// G18: the provider's completion signal is consumed when its settlement
    /// fails (a durable write refused). Keep the completed turn pending and
    /// retry it, so the agent does not stay busy after the writer recovers.
    pub fn retry_failed_prompt_settlement(&self, provider_run_id: &str) {
        self.active_turns.mark_settling(provider_run_id);
        self.prompt_activity
            .write()
            .entry(provider_run_id.to_string())
            .and_modify(|state| {
                state.completion_recorded = true;
                state.request_settlement();
            })
            .or_insert(crate::app::ActivePromptState {
                prompt_id: None,
                last_output_at: Some(Instant::now()),
                saw_response_content: true,
                completion_recorded: true,
                settlement_requested: true,
                active_tools: Default::default(),
                active_tool_started_at_ms: Default::default(),
                active_tool_output: Default::default(),
                active_background_tools: Default::default(),
            });
        self.schedule_provider_output_check_after(provider_run_id, FAILED_SETTLEMENT_RETRY_DELAY);
    }

    pub fn note_prompt_settlement_requested(&self, provider_run_id: &str) {
        self.active_turns.mark_settling(provider_run_id);
        self.prompt_activity
            .write()
            .entry(provider_run_id.to_string())
            .and_modify(|state| {
                state.request_settlement();
            })
            .or_insert(crate::app::ActivePromptState {
                prompt_id: None,
                last_output_at: Some(Instant::now()),
                saw_response_content: true,
                completion_recorded: false,
                settlement_requested: true,
                active_tools: Default::default(),
                active_tool_started_at_ms: Default::default(),
                active_tool_output: Default::default(),
                active_background_tools: Default::default(),
            });
        self.schedule_provider_output_check_after(provider_run_id, PROMPT_SETTLEMENT_RECHECK_DELAY);
    }

    pub fn schedule_provider_output_check_after(
        &self,
        provider_run_id: &str,
        delay: std::time::Duration,
    ) {
        self.provider_output_deadlines.schedule(
            provider_run_id,
            crate::session::unix_epoch_ms().saturating_add(ceiling_delay_ms(delay)),
        );
    }

    /// Checks the run again soon, unless a check is already due sooner.
    pub fn schedule_provider_output_check_within(
        &self,
        provider_run_id: &str,
        delay: std::time::Duration,
    ) {
        self.provider_output_deadlines.schedule_no_later_than(
            provider_run_id,
            crate::session::unix_epoch_ms().saturating_add(ceiling_delay_ms(delay)),
        );
    }

    pub fn schedule_provider_output_check_when_quiet(
        &self,
        provider_run_id: &str,
        quiet_for: std::time::Duration,
    ) {
        let delay = self
            .prompt_activity
            .read()
            .get(provider_run_id)
            .and_then(|state| state.last_output_at)
            .map(|last_output_at| quiet_for.saturating_sub(last_output_at.elapsed()))
            .unwrap_or(quiet_for);
        self.schedule_provider_output_check_after(provider_run_id, delay);
    }

    pub fn ensure_quiet_provider_recheck_scheduled(&self, provider_run_id: &str) {
        if !self.prompt_activity.read().contains_key(provider_run_id) {
            return;
        }
        self.provider_output_deadlines.schedule_if_absent(
            provider_run_id,
            crate::session::unix_epoch_ms().saturating_add(QUIET_PROVIDER_RECHECK_MS),
        );
    }

    fn schedule_quiet_provider_recheck(&self, provider_run_id: &str) {
        self.provider_output_deadlines.schedule(
            provider_run_id,
            crate::session::unix_epoch_ms().saturating_add(QUIET_PROVIDER_RECHECK_MS),
        );
    }

    pub fn acquire_workflow_node_workspace_claim(
        &self,
        session_id: &str,
        claim_id: &str,
        agent_id: &str,
        workflow_run_id: &str,
        workflow_node_run_id: &str,
    ) -> Result<(), DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        self.acquire_workflow_node_workspace_claim_in(
            &session,
            claim_id,
            agent_id,
            workflow_run_id,
            workflow_node_run_id,
        )
    }

    /// Reads no session itself: queue promotion calls it while it holds the prompt state.
    fn acquire_workflow_node_workspace_claim_in(
        &self,
        session: &crate::session::RuntimeSession,
        claim_id: &str,
        agent_id: &str,
        workflow_run_id: &str,
        workflow_node_run_id: &str,
    ) -> Result<(), DaemonError> {
        if self.prompt_workspace_claims.contains(claim_id) {
            return Ok(());
        }
        let agent = self.agent_store.get_agent(agent_id)?;
        let workspace_id = session.workspace_id().to_string();
        let worktree_id = agent
            .worktree_id()
            .unwrap_or_else(|| session.worktree_id())
            .to_string();
        let claim = self.workspace_coordinator.acquire_worktree_write_claim(
            workspace_id,
            worktree_id,
            session.id(),
            Some(format!("{workflow_run_id}:{workflow_node_run_id}")),
            "workflow_node_dispatch",
        )?;
        self.prompt_workspace_claims
            .insert(claim_id.to_string(), claim);
        Ok(())
    }

    pub fn ensure_workflow_prompt_workspace_claim(
        &self,
        session: &crate::session::RuntimeSession,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<Option<bool>, DaemonError> {
        let (Some(workflow_run_id), Some(workflow_node_run_id)) =
            (prompt.workflow_run_id(), prompt.workflow_node_run_id())
        else {
            return Ok(None);
        };
        let claim_id =
            self.workflow_dispatch_claim_id(session.id(), workflow_run_id, workflow_node_run_id);
        // The launch path keys the same node's claim by provider run, not by node.
        let owner = format!("{workflow_run_id}:{workflow_node_run_id}");
        if self.prompt_workspace_claims.contains(&claim_id)
            || self.prompt_workspace_claims.any_matching(|claim| {
                claim.session_id == session.id()
                    && claim.attachment_id.as_deref() == Some(owner.as_str())
                    && claim.operation == "workflow_node_dispatch"
            })
        {
            return Ok(Some(false));
        }
        self.acquire_workflow_node_workspace_claim_in(
            session,
            &claim_id,
            prompt.target_agent_id(),
            workflow_run_id,
            workflow_node_run_id,
        )?;
        Ok(Some(true))
    }
}
