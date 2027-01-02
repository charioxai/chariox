// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Structured provider-output polling and batch application.

use super::*;

pub(super) const HISTORY_WRITE_FAILED_TURN_ENDED: &str =
    "The turn finished, but some of its messages could not be saved to history.";
pub(super) const HISTORY_WRITE_FAILED_TURN_UNFINISHED: &str =
    "Some of this turn's messages could not be saved to history.";

pub(super) fn history_write_failure_outcome(reason: &str) -> crate::provider::TurnOutcome {
    crate::provider::TurnOutcome::new(crate::provider::TurnOutcomeKind::Other, false, reason)
}

impl KernelRuntimeState {
    /// How long after a poll that found nothing the run is read again: the busy rate while it
    /// holds a prompt or background work, the idle rate otherwise.
    fn quiet_poll_backoff_ms(&self, provider_run_id: &str) -> u64 {
        let busy = crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS;
        let owned = &self.owned;
        let Ok(run) = owned.provider_store.get_run(provider_run_id) else {
            return busy;
        };
        if owned.background_holds.holds_run(provider_run_id)
            || owned
                .provider_run_has_active_prompt(run.session_id(), &run)
                .unwrap_or(true)
        {
            return busy;
        }
        crate::app::provider_output::STRUCTURED_OUTPUT_IDLE_POLL_BACKOFF_MS
    }

    pub async fn pump_owned_structured_provider_output(
        &self,
        session_id: &str,
        provider_run_id: &str,
        recipient_attachment_ids: Vec<String>,
    ) -> Result<Vec<crate::terminal::TerminalOutputRecord>, DaemonError> {
        let owned = &self.owned;
        let mut provider_run = owned.ensure_provider_run_in_session(session_id, provider_run_id)?;
        if provider_run.state() == crate::provider::ProviderRunState::Parked {
            if !owned.provider_run_has_active_prompt(session_id, &provider_run)?
                && !owned.background_holds.holds_run(provider_run_id)
            {
                return Ok(owned
                    .structured_output_records
                    .take_and_stop_polling(provider_run_id));
            }
            provider_run = owned.provider_store.resume_run_detached(provider_run_id)?;
            owned.provider_run_projection.update(provider_run.clone());
        }
        if provider_run.endpoint_mode() != crate::provider::AgentEndpointMode::External {
            if let Some(Err(error)) = self.try_with_app_side_effect(|app| {
                app.drain_provider_pty_output_for_runtime(provider_run_id)
            }) {
                if self
                    .reconcile_provider_run_exit_for_output(session_id, provider_run_id)
                    .await?
                {
                    return Ok(owned
                        .structured_output_records
                        .take_and_stop_polling(provider_run_id));
                }
                if !matches!(error, DaemonError::PtyProcessNotFound { .. }) {
                    return Err(error);
                }
            }
        }
        let mut records = owned.structured_output_records.take(provider_run_id);
        let now_ms = crate::session::unix_epoch_ms();
        let Some(mut pending) = owned.provider_storage_waits.resume(
            provider_run_id,
            owned.durable_state_store.writer_condition(),
        ) else {
            return Ok(records);
        };
        if self.provider_history_appends.has_refusal(provider_run_id) {
            if let Err(error) = self.flush_provider_history(provider_run_id).await {
                if matches!(error, DaemonError::StorageFull { .. }) {
                    let prompt = self
                        .provider_history_appends
                        .refused_prompt_id(provider_run_id);
                    self.defer_for_storage(
                        session_id,
                        provider_run_id,
                        prompt.as_deref(),
                        pending,
                        false,
                    )
                    .await;
                }
                return Err(error);
            }
        }
        pending.extend(
            owned
                .provider_store
                .drain_finished_structured_output_poll_jobs_for_run(provider_run_id),
        );
        let mut pending = pending.into_iter();
        while let Some(finished) = pending.next() {
            let mut publication = finished.publication;
            let settlement_retry_attempt = finished.settlement_retry_attempt;
            let finished_run_id = finished.provider_run_id.clone();
            let prompt_identity = finished.prompt_identity;
            let polled_prompt_id = match &prompt_identity {
                crate::provider::ProviderOutputPromptIdentity::InFlightPoll => owned
                    .structured_output_records
                    .take_in_flight_prompt_id(&finished_run_id),
                crate::provider::ProviderOutputPromptIdentity::Captured(prompt_id) => {
                    Some(prompt_id.clone())
                }
            };
            let is_requested_run = finished_run_id == provider_run_id;
            crate::logging::debug_with_fields(
                "daemon.provider",
                "drained finished structured output poll",
                serde_json::json!({
                    "requested_provider_run_id": provider_run_id,
                    "finished_provider_run_id": finished_run_id,
                    "is_requested_run": is_requested_run,
                }),
            );
            let poll_result = match finished.result {
                Ok(Some(poll_result)) => {
                    owned
                        .structured_output_records
                        .mark_poll_succeeded(&finished_run_id);
                    if poll_result.has_output() {
                        let _ = owned.provider_store.record_run_output(&finished_run_id);
                    }
                    poll_result
                }
                Ok(None) => {
                    owned
                        .structured_output_records
                        .mark_poll_succeeded(&finished_run_id);
                    let backoff_ms = self.quiet_poll_backoff_ms(&finished_run_id);
                    owned
                        .structured_output_records
                        .schedule_next_poll(finished_run_id, now_ms.saturating_add(backoff_ms));
                    continue;
                }
                Err(error) => {
                    let reconcile_result = if is_requested_run {
                        self.reconcile_provider_run_exit_for_output(session_id, provider_run_id)
                            .await
                    } else {
                        match owned.provider_store.get_run(&finished_run_id) {
                            Ok(run) => {
                                self.reconcile_provider_run_exit_for_output(
                                    run.session_id(),
                                    &finished_run_id,
                                )
                                .await
                            }
                            Err(run_error) => Err(run_error),
                        }
                    };
                    let stale_replacement_prompt = self
                        .stale_structured_poll_has_replacement_prompt(
                            &finished_run_id,
                            polled_prompt_id.as_deref(),
                        )?;
                    match reconcile_result {
                        Ok(true) => {
                            owned
                                .structured_output_records
                                .stop_polling(&finished_run_id);
                            continue;
                        }
                        Ok(false) => {
                            if stale_replacement_prompt {
                                owned
                                    .structured_output_records
                                    .schedule_after_stale_poll_failure(&finished_run_id, now_ms);
                                crate::logging::warn_with_fields(
                                    "daemon.app",
                                    "stale structured output poll failed; replacement poll scheduled",
                                    serde_json::json!({
                                        "session_id": if is_requested_run {
                                            Some(session_id)
                                        } else {
                                            None
                                        },
                                        "provider_run_id": finished_run_id,
                                        "polled_prompt_id": polled_prompt_id,
                                        "retry_limit": crate::app::provider_output::STRUCTURED_OUTPUT_POLL_FAILURE_RETRY_LIMIT,
                                        "error": error.to_string(),
                                    }),
                                );
                                continue;
                            }
                            let retry_attempt = owned
                                .structured_output_records
                                .schedule_after_poll_failure_for_prompt(
                                    &finished_run_id,
                                    polled_prompt_id.as_deref(),
                                    now_ms,
                                );
                            if retry_attempt.is_none() {
                                let failure_session_id = owned
                                    .provider_store
                                    .get_run(&finished_run_id)
                                    .map(|run| run.session_id().to_string())
                                    .unwrap_or_else(|_| session_id.to_string());
                                let _ = self
                                    .settle_repeated_structured_poll_failure_if_matches(
                                        &failure_session_id,
                                        &finished_run_id,
                                        polled_prompt_id.as_deref(),
                                        &error,
                                    )
                                    .await?;
                                crate::logging::error_with_fields(
                                    "daemon.app",
                                    "structured output polling abandoned after repeated failures",
                                    serde_json::json!({
                                        "session_id": if is_requested_run {
                                            Some(session_id)
                                        } else {
                                            None
                                        },
                                        "provider_run_id": finished_run_id,
                                        "retry_limit": crate::app::provider_output::STRUCTURED_OUTPUT_POLL_FAILURE_RETRY_LIMIT,
                                        "error": error.to_string(),
                                    }),
                                );
                                if is_requested_run {
                                    return Err(error);
                                }
                                continue;
                            }
                            crate::logging::warn_with_fields(
                                "daemon.app",
                                "structured output poll failed; retry scheduled",
                                serde_json::json!({
                                    "session_id": if is_requested_run {
                                        Some(session_id)
                                    } else {
                                        None
                                    },
                                    "provider_run_id": finished_run_id,
                                    "retry_attempt": retry_attempt,
                                    "error": error.to_string(),
                                }),
                            );
                            continue;
                        }
                        Err(reconcile_error) if is_requested_run => {
                            if stale_replacement_prompt {
                                owned
                                    .structured_output_records
                                    .schedule_after_stale_poll_failure(&finished_run_id, now_ms);
                                crate::logging::warn_with_fields(
                                    "daemon.app",
                                    "stale structured output poll reconciliation failed; replacement poll scheduled",
                                    serde_json::json!({
                                        "session_id": session_id,
                                        "provider_run_id": finished_run_id,
                                        "polled_prompt_id": polled_prompt_id,
                                        "error": reconcile_error.to_string(),
                                    }),
                                );
                                continue;
                            }
                            return Err(reconcile_error);
                        }
                        Err(reconcile_error) => {
                            if stale_replacement_prompt {
                                owned
                                    .structured_output_records
                                    .schedule_after_stale_poll_failure(&finished_run_id, now_ms);
                                crate::logging::warn_with_fields(
                                    "daemon.app",
                                    "stale structured output poll reconciliation failed; replacement poll scheduled",
                                    serde_json::json!({
                                        "provider_run_id": finished_run_id,
                                        "polled_prompt_id": polled_prompt_id,
                                        "error": reconcile_error.to_string(),
                                    }),
                                );
                                continue;
                            }
                            let retry_attempt = owned
                                .structured_output_records
                                .schedule_after_poll_failure_for_prompt(
                                    &finished_run_id,
                                    polled_prompt_id.as_deref(),
                                    now_ms,
                                );
                            if retry_attempt.is_none() {
                                let failure_session_id = owned
                                    .provider_store
                                    .get_run(&finished_run_id)
                                    .map(|run| run.session_id().to_string())
                                    .unwrap_or_else(|_| session_id.to_string());
                                let _ = self
                                    .settle_repeated_structured_poll_failure_if_matches(
                                        &failure_session_id,
                                        &finished_run_id,
                                        polled_prompt_id.as_deref(),
                                        &reconcile_error,
                                    )
                                    .await?;
                            }
                            let message = if retry_attempt.is_some() {
                                "background structured output poll reconciliation failed; retry scheduled"
                            } else {
                                "background structured output poll reconciliation abandoned after repeated failures"
                            };
                            crate::logging::error_with_fields(
                                "daemon.app",
                                message,
                                serde_json::json!({
                                    "provider_run_id": finished_run_id,
                                    "retry_attempt": retry_attempt,
                                    "retry_limit": crate::app::provider_output::STRUCTURED_OUTPUT_POLL_FAILURE_RETRY_LIMIT,
                                    "error": reconcile_error.to_string(),
                                }),
                            );
                            continue;
                        }
                    }
                }
            };
            let active_prompt = owned
                .provider_store
                .get_run(&finished_run_id)
                .ok()
                .and_then(|run| {
                    run.agent_instance_id()
                        .map(str::to_string)
                        .map(|agent_id| (run, agent_id))
                })
                .and_then(|(run, agent_id)| {
                    owned
                        .session_store
                        .get_session(run.session_id())
                        .ok()
                        .and_then(|session| {
                            owned
                                .prompt_state_owner
                                .active_prompt_for_agent(&session, &agent_id)
                        })
                });
            let active_prompt_id = active_prompt.as_ref().map(|prompt| prompt.id().to_string());
            let active_prompt_is_dispatching = active_prompt
                .as_ref()
                .is_some_and(|prompt| prompt.delivery_pending());
            if polled_prompt_id != active_prompt_id || active_prompt_is_dispatching {
                if let Some(message) = poll_result.terminal_failure.as_deref().filter(|_| {
                    polled_prompt_id.is_none()
                        && !poll_result.prompt_completed
                        && active_prompt_is_dispatching
                        && active_prompt
                            .as_ref()
                            .and_then(|prompt| prompt.durable_delivery_provider_run_id())
                            != Some(finished_run_id.as_str())
                }) {
                    // An idle poll can report the exit only once. Retire the
                    // run without applying the old batch to its next prompt.
                    owned.provider_store.record_terminal_diagnostic(
                        &finished_run_id,
                        provider_prompt_dispatch_failure_notice(message),
                    )?;
                    self.retire_owned_provider_run_after_terminal_failure(
                        session_id,
                        &finished_run_id,
                    )
                    .await;
                    owned
                        .structured_output_records
                        .stop_polling(&finished_run_id);
                    return Ok(records);
                }
                crate::logging::debug_with_fields(
                    "daemon.provider",
                    "discarding stale structured output poll before prompt delivery",
                    serde_json::json!({
                        "provider_run_id": finished_run_id,
                        "polled_prompt_id": polled_prompt_id,
                        "active_prompt_id": active_prompt_id,
                        "active_prompt_is_dispatching": active_prompt_is_dispatching,
                    }),
                );
                owned
                    .structured_output_records
                    .schedule_next_poll(finished_run_id, now_ms);
                continue;
            }
            let run = match owned.provider_store.get_run(&finished_run_id) {
                Ok(run) => run,
                Err(_) => {
                    owned.structured_output_records.clear(&finished_run_id);
                    continue;
                }
            };
            let next_due_at_ms =
                if crate::app::provider_output::structured_output_batch_should_poll_immediately(
                    &poll_result,
                ) {
                    now_ms
                } else {
                    now_ms.saturating_add(self.quiet_poll_backoff_ms(&finished_run_id))
                };
            let run_session_id = run.session_id().to_string();
            let recipients = if is_requested_run {
                recipient_attachment_ids.clone()
            } else {
                owned
                    .attachment_store
                    .list_session_attachment_ids(&run_session_id)
            };
            let retry_poll_result = poll_result.clone();
            let poll_result = match self.prepare_owned_structured_output_batch(
                &run_session_id,
                &finished_run_id,
                poll_result,
            ) {
                Ok(poll_result) => poll_result,
                Err(error) if crate::durable_state::is_retryable_durable_write_error(&error) => {
                    if matches!(
                        prompt_identity,
                        crate::provider::ProviderOutputPromptIdentity::InFlightPoll
                    ) {
                        owned
                            .structured_output_records
                            .mark_poll_enqueued(&finished_run_id, polled_prompt_id.clone());
                    }
                    let job = crate::provider::FinishedProviderOutputPollJob {
                        prompt_identity,
                        provider_run_id: finished_run_id.clone(),
                        result: Ok(Some(retry_poll_result)),
                        publication,
                        settlement_retry_attempt,
                    };
                    if matches!(error, DaemonError::StorageFull { .. }) {
                        self.defer_for_storage(
                            &run_session_id,
                            &finished_run_id,
                            polled_prompt_id.as_deref(),
                            std::iter::once(job).chain(pending).collect(),
                            false,
                        )
                        .await;
                        return Ok(records);
                    }
                    owned
                        .provider_store
                        .schedule_finished_structured_output_poll_retry(job);
                    crate::logging::warn_with_fields(
                        "durable_state.recovery",
                        "deferred structured output after a storage write failure",
                        serde_json::json!({
                            "provider_run_id": &finished_run_id,
                            "settlement_retry_attempt": settlement_retry_attempt.saturating_add(1),
                            "error": error.to_string(),
                        }),
                    );
                    continue;
                }
                Err(error) => return Err(error),
            };
            let applied = match self
                .publish_prepared_owned_structured_output_batch(
                    &run_session_id,
                    &finished_run_id,
                    recipients,
                    poll_result,
                    &mut publication,
                    true,
                )
                .await
            {
                Ok(applied) => applied,
                Err(error) => {
                    if matches!(error, DaemonError::StorageFull { .. }) && pending.len() != 0 {
                        self.defer_for_storage(
                            &run_session_id,
                            &finished_run_id,
                            polled_prompt_id.as_deref(),
                            pending.collect(),
                            false,
                        )
                        .await;
                    }
                    return Err(error);
                }
            };
            if is_requested_run {
                records.extend(applied);
            } else {
                owned
                    .structured_output_records
                    .append(finished_run_id.clone(), applied);
            }
            owned
                .structured_output_records
                .schedule_next_poll(finished_run_id, next_due_at_ms);
        }
        // A run that took a prompt since its last empty poll leaves the idle rate now.
        if self.quiet_poll_backoff_ms(provider_run_id)
            == crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS
        {
            owned.structured_output_records.cap_next_poll(
                provider_run_id,
                crate::session::unix_epoch_ms().saturating_add(
                    crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS,
                ),
            );
        }
        if owned
            .structured_output_records
            .poll_due(provider_run_id, crate::session::unix_epoch_ms())
        {
            let active_prompt = owned
                .provider_store
                .get_run(provider_run_id)
                .ok()
                .and_then(|run| {
                    run.agent_instance_id()
                        .map(str::to_string)
                        .map(|agent_id| (run, agent_id))
                })
                .and_then(|(run, agent_id)| {
                    owned
                        .session_store
                        .get_session(run.session_id())
                        .ok()
                        .and_then(|session| {
                            owned
                                .prompt_state_owner
                                .active_prompt_for_agent(&session, &agent_id)
                        })
                });
            if active_prompt
                .as_ref()
                .is_some_and(|prompt| prompt.delivery_pending())
            {
                owned.structured_output_records.schedule_after_empty_poll(
                    provider_run_id.to_string(),
                    crate::session::unix_epoch_ms(),
                );
                return Ok(records);
            }
            let prompt_id = active_prompt.map(|prompt| prompt.id().to_string());
            match owned.structured_output_records.enqueue_poll(
                provider_run_id,
                prompt_id,
                || {
                    owned
                        .provider_store
                        .enqueue_structured_output_poll(provider_run_id)
                },
            )? {
                true => {}
                false => owned.structured_output_records.schedule_after_empty_poll(
                    provider_run_id.to_string(),
                    crate::session::unix_epoch_ms(),
                ),
            }
        }
        if owned.prompt_completion_settlement_pending(provider_run_id) {
            let _ = self
                .settle_owned_provider_prompt(session_id, provider_run_id, false, false, false)
                .await?;
        }
        owned.clear_storage_wait(session_id, provider_run_id);
        Ok(records)
    }

    fn stale_structured_poll_has_replacement_prompt(
        &self,
        provider_run_id: &str,
        polled_prompt_id: Option<&str>,
    ) -> Result<bool, DaemonError> {
        let provider_run = match self.owned.provider_store.get_run(provider_run_id) {
            Ok(provider_run) => provider_run,
            Err(_) => return Ok(false),
        };
        if !matches!(
            provider_run.state(),
            crate::provider::ProviderRunState::Running
                | crate::provider::ProviderRunState::Starting
        ) {
            return Ok(false);
        }
        let Some(agent_id) = provider_run.agent_instance_id() else {
            return Ok(false);
        };
        let session = match self
            .owned
            .session_store
            .get_session(provider_run.session_id())
        {
            Ok(session) => session,
            Err(_) => return Ok(false),
        };
        let Some(active_prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        else {
            return Ok(false);
        };
        if active_prompt.is_external()
            || polled_prompt_id
                .is_some_and(|polled_prompt_id| active_prompt.id() == polled_prompt_id)
        {
            return Ok(false);
        }
        self.owned
            .provider_run_has_active_prompt(provider_run.session_id(), &provider_run)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn apply_owned_structured_output_batch(
        &self,
        session_id: &str,
        provider_run_id: &str,
        recipient_attachment_ids: Vec<String>,
        poll_result: crate::provider::ProviderPromptSignalBatch,
    ) -> Result<Vec<crate::terminal::TerminalOutputRecord>, DaemonError> {
        let poll_result =
            self.prepare_owned_structured_output_batch(session_id, provider_run_id, poll_result)?;
        self.apply_prepared_owned_structured_output_batch(
            session_id,
            provider_run_id,
            recipient_attachment_ids,
            poll_result,
        )
        .await
    }

    pub fn prepare_owned_structured_output_batch(
        &self,
        session_id: &str,
        provider_run_id: &str,
        mut poll_result: crate::provider::ProviderPromptSignalBatch,
    ) -> Result<crate::provider::ProviderPromptSignalBatch, DaemonError> {
        let owned = &self.owned;
        let provider_run = owned.ensure_provider_run_in_session(session_id, provider_run_id)?;
        let session = owned.session_store.get_session(session_id)?;
        reject_workflow_publication_opencode_model_substitution(
            session.is_hidden() && !session.workflow_publications().is_empty(),
            &provider_run,
            &mut poll_result,
        );
        // A job's row is the kernel's: the provider's row of the call that started it would be a second one.
        poll_result
            .chunks
            .retain(|chunk| !jobs::is_job_launch_snapshot(&chunk.kind, &chunk.bytes));
        for chunk in &mut poll_result.chunks {
            if let Some(row) = call_read::row_without_call_words(&chunk.kind, &chunk.bytes) {
                chunk.bytes = row;
            }
        }
        if !poll_result.chunks.is_empty()
            || !poll_result.completions.is_empty()
            || !poll_result.notices.is_empty()
            || poll_result.prompt_completed
            || poll_result.terminal_failure.is_some()
            || poll_result.resolved_model.is_some()
            || poll_result.resolved_variant.is_some()
            || poll_result.resolved_usage_tokens_total.is_some()
            || poll_result.resolved_usage.is_some()
            || poll_result.account_usage.is_some()
            || poll_result.resolved_resume_state.is_some()
        {
            crate::logging::debug_with_fields(
                "daemon.provider",
                "applying structured output batch",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "chunks": poll_result.chunks.len(),
                    "completions": poll_result.completions.len(),
                    "prompt_completed": poll_result.prompt_completed,
                    "terminal_failure": poll_result
                        .terminal_failure
                        .as_deref()
                        .map(crate::provider::sanitize_provider_diagnostic),
                }),
            );
        }
        // Leased credentials and their account registry belong to the home
        // kernel. Native quota metadata must not require that home profile to
        // be registered on the worker, or block its output and completion.
        if let Some(usage) = poll_result.account_usage.clone().filter(|_| {
            !owned
                .provider_run_projection
                .is_leased_provider_run(provider_run_id)
        }) {
            let account_owner_user_id =
                crate::account_profile::provider_account_authority_owner_user_id(
                    &owned.config_projection.snapshot(),
                    provider_run.owner_user_id(),
                );
            owned.provider_account_profiles.record_observed_usage(
                &account_owner_user_id,
                provider_run.provider(),
                provider_run.account_profile(),
                usage,
            );
        }
        let projected_provider_run = owned
            .provider_store
            .preview_structured_output_metadata(provider_run_id, &poll_result)?;
        let active_usage_prompt = provider_run
            .agent_instance_id()
            .and_then(|agent_id| {
                owned
                    .prompt_state_owner
                    .active_prompt_for_agent_snapshot(&session, agent_id)
                    .map(|prompt| (agent_id, prompt))
            })
            .filter(|(_, prompt)| {
                prompt.durable_delivery_provider_run_id() == Some(provider_run_id)
            });
        if let Some((agent_id, prompt)) = active_usage_prompt.as_ref() {
            owned.structured_output_records.note_active_usage_prompt(
                provider_run_id,
                agent_id,
                prompt.id(),
            );
        }
        for flushed in owned.operational_history_store.flush_pending_model_usage() {
            self.evaluate_model_usage_alerts(
                &flushed.session_id,
                &flushed.agent_id,
                &flushed.run_id,
                &flushed.account_provider,
                flushed.account_profile.as_deref(),
                &flushed.owner_user_id,
                flushed.recorded_at_ms,
            );
        }
        if !poll_result.model_usage.is_empty() {
            let usage_target = active_usage_prompt
                .map(|(agent_id, prompt)| (agent_id.to_string(), prompt.id().to_string()))
                .or_else(|| {
                    let expected_agent = provider_run.agent_instance_id()?;
                    owned
                        .structured_output_records
                        .last_usage_prompt(provider_run_id)
                        .filter(|(agent_id, _)| agent_id == expected_agent)
                });
            if let Some((agent_id, prompt_id)) = usage_target {
                let recorded_at_ms = crate::session::unix_epoch_ms();
                let account_profile = Some(projected_provider_run.account_profile());
                let claude_session_id = (provider_run.adapter_key() == "claude").then(|| {
                    projected_provider_run
                        .provider_session_id()
                        .unwrap_or(provider_run_id)
                        .to_string()
                });
                let claude_deferred_behind_pending =
                    claude_session_id.as_deref().is_some_and(|claude_sid| {
                        owned
                            .operational_history_store
                            .has_pending_claude_model_usage(session_id, &agent_id, claude_sid)
                    });
                if claude_deferred_behind_pending {
                    // Keep cumulative Claude reports for the same session strictly ordered behind
                    // any earlier failed report without delaying turn completion.
                    owned.operational_history_store.queue_failed_model_usage(
                        crate::history::model_usage::PendingModelUsageWrite {
                            session_id: session_id.to_string(),
                            agent_id: agent_id.clone(),
                            prompt_id: prompt_id.clone(),
                            run_id: provider_run_id.to_string(),
                            provider: provider_run.adapter_key().to_string(),
                            account_provider: provider_run.provider().to_string(),
                            claude_session_id,
                            account_profile: account_profile.map(str::to_string),
                            owner_user_id: provider_run.owner_user_id().to_string(),
                            recorded_at_ms,
                            usage: poll_result.model_usage.clone(),
                        },
                    );
                } else {
                    let recorded = if let Some(claude_session_id) = claude_session_id.as_deref() {
                        owned
                            .operational_history_store
                            .save_claude_model_usage_with_account(
                                session_id,
                                &agent_id,
                                &prompt_id,
                                provider_run_id,
                                claude_session_id,
                                account_profile,
                                recorded_at_ms,
                                &poll_result.model_usage,
                            )
                    } else {
                        owned
                            .operational_history_store
                            .save_model_usage_with_account(
                                session_id,
                                &agent_id,
                                &prompt_id,
                                provider_run_id,
                                provider_run.adapter_key(),
                                account_profile,
                                recorded_at_ms,
                                &poll_result.model_usage,
                            )
                    };
                    if let Err(error) = recorded {
                        // Usage is advisory: a failed write must not block reply completion, so queue
                        // it for retry on the next poll or usage read instead of dropping it.
                        owned.operational_history_store.queue_failed_model_usage(
                            crate::history::model_usage::PendingModelUsageWrite {
                                session_id: session_id.to_string(),
                                agent_id: agent_id.clone(),
                                prompt_id: prompt_id.clone(),
                                run_id: provider_run_id.to_string(),
                                provider: provider_run.adapter_key().to_string(),
                                account_provider: provider_run.provider().to_string(),
                                claude_session_id,
                                account_profile: account_profile.map(str::to_string),
                                owner_user_id: provider_run.owner_user_id().to_string(),
                                recorded_at_ms,
                                usage: poll_result.model_usage.clone(),
                            },
                        );
                        tracing::warn!(
                            session_id,
                            agent_id = %agent_id,
                            %error,
                            "could not record model usage; queued for retry"
                        );
                    } else {
                        self.evaluate_model_usage_alerts(
                            session_id,
                            &agent_id,
                            provider_run_id,
                            provider_run.provider(),
                            account_profile,
                            provider_run.owner_user_id(),
                            recorded_at_ms,
                        );
                    }
                }
            }
        }
        if let Some(resume_state) = poll_result.resolved_resume_state.as_ref() {
            if let Some((agent_id, provider_session_id)) = projected_provider_run
                .agent_instance_id()
                .zip(resume_state.provider_session_id(projected_provider_run.adapter_key()))
            {
                if let Some((prompt_id, phase)) = owned
                    .prompt_state_owner
                    .active_prompt_for_agent_snapshot(&session, agent_id)
                    .as_ref()
                    .and_then(|prompt| {
                        crate::app::delivery_without_session(prompt, provider_run_id)
                    })
                {
                    owned.mark_active_prompt_delivery(
                        session_id,
                        agent_id,
                        &prompt_id,
                        phase,
                        Some(provider_run_id.to_string()),
                        Some(provider_session_id.to_string()),
                    )?;
                }
            }
            // A substitute run reruns one turn; it never becomes the agent's profile.
            if let Some(agent_id) = projected_provider_run
                .agent_instance_id()
                .filter(|_| projected_provider_run.turn_substitute().is_none())
            {
                owned.agent_store.set_agent_provider_resume_state_durably(
                    &owned.durable_state_store,
                    agent_id,
                    resume_state.clone(),
                    projected_provider_run.id(),
                    (
                        projected_provider_run.provider(),
                        crate::account_profile::provider_account_selection_for_run(
                            &projected_provider_run,
                        ),
                    ),
                )?;
            }
        }
        // Accounting can be the first history write to hit a full disk.
        // Keep the entire batch eligible for retry until that write succeeds.
        owned.record_provider_usage(session_id, provider_run_id, &poll_result)?;
        Ok(poll_result)
    }

    #[allow(clippy::too_many_arguments)]
    fn evaluate_model_usage_alerts(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
        provider: &str,
        account_profile: Option<&str>,
        owner_user_id: &str,
        recorded_at_ms: u64,
    ) {
        let owned = &self.owned;
        if let Err(error) = crate::runtime::usage_alerts::evaluate_agent_alert_from_runtime(
            self, session_id, agent_id,
        ) {
            tracing::warn!(session_id, agent_id, %error, "could not evaluate agent usage alert");
        }
        if !owned
            .provider_run_projection
            .is_leased_provider_run(provider_run_id)
        {
            if let Some(account_profile) = account_profile {
                let account_owner_user_id =
                    self.provider_account_authority_owner_user_id(owner_user_id);
                if let Ok(profile) = owned.provider_account_profiles.get(
                    &account_owner_user_id,
                    provider,
                    account_profile,
                ) {
                    if let Ok(Some(rule)) = owned.durable_state_store.usage_alert_rule_for_target(
                        &account_owner_user_id,
                        &crate::local::UsageAlertTarget::Account {
                            provider: profile.provider.clone(),
                            profile_id: profile.profile_id.clone(),
                        },
                    ) {
                        let _ = crate::runtime::usage_alerts::evaluate_account_rule_with_profile(
                            &owned.durable_state_store,
                            &owned.operational_history_store,
                            || self.record_person_inbox_change(),
                            &rule,
                            &profile,
                            recorded_at_ms,
                        );
                    }
                }
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn apply_prepared_owned_structured_output_batch(
        &self,
        session_id: &str,
        provider_run_id: &str,
        recipient_attachment_ids: Vec<String>,
        poll_result: crate::provider::ProviderPromptSignalBatch,
    ) -> Result<Vec<crate::terminal::TerminalOutputRecord>, DaemonError> {
        self.publish_prepared_owned_structured_output_batch(
            session_id,
            provider_run_id,
            recipient_attachment_ids,
            poll_result,
            &mut None,
            true,
        )
        .await
    }

    pub async fn publish_prepared_owned_structured_output_batch(
        &self,
        session_id: &str,
        provider_run_id: &str,
        recipient_attachment_ids: Vec<String>,
        mut poll_result: crate::provider::ProviderPromptSignalBatch,
        publication: &mut Option<crate::provider::OutputPublicationClaim>,
        settle_prompt: bool,
    ) -> Result<Vec<crate::terminal::TerminalOutputRecord>, DaemonError> {
        let owned = &self.owned;
        // The first output of a process the next dispatch started on new settings says that a
        // change which waited for a background command took effect, whatever the turn does.
        // Every batch of the production pump and of the test wrapper is applied here.
        owned.announce_settings_taken_by_run(session_id, provider_run_id);
        owned
            .provider_store
            .apply_structured_output_metadata(provider_run_id, &poll_result)?;
        let held_release = self
            .follow_provider_own_turn(session_id, provider_run_id, &poll_result)
            .await?;
        let provider_run = owned.ensure_provider_run_in_session(session_id, provider_run_id)?;
        if let Some(detail) = poll_result
            .provider_api_retry
            .as_deref()
            .filter(|_| !poll_result.prompt_completed && poll_result.terminal_failure.is_none())
        {
            self.call_agent_provider_retrying(&provider_run, detail);
        }
        if let Some(request) = poll_result.claude_notification_context.take() {
            self.reply_to_claude_notification_context(session_id, &provider_run, &request)?;
        }
        let active_prompt = if let Some(agent) = provider_run.agent_instance_id() {
            let session = owned.session_store.get_session(session_id)?;
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent)
        } else {
            None
        };
        if let (Some(agent_id), Some(prompt)) =
            (provider_run.agent_instance_id(), active_prompt.as_ref())
        {
            owned.record_background_answer_turn(
                session_id,
                agent_id,
                provider_run_id,
                prompt,
                &poll_result.background_notifications,
            )?;
        }
        owned.note_output_of_held_run(
            provider_run_id,
            active_prompt.as_ref().map(|prompt| prompt.id()),
            &poll_result.chunks,
        );
        let requires_authoritative_turn_completion =
            crate::provider::provider_run_requires_authoritative_turn_completion(&provider_run);
        let agent_id = provider_run.agent_instance_id().map(str::to_string);
        let adapter_key = provider_run.adapter_key().to_string();
        if let Some(agent_id) = provider_run.agent_instance_id() {
            owned.external_provider_sessions.mark_provider_run_attached(
                provider_run.adapter_key(),
                provider_run.account_profile(),
                provider_run.provider_session_id(),
                provider_run.resume_state(),
                provider_run.session_id(),
                agent_id,
            );
        }
        let provider_run_snapshot = provider_run.clone();
        owned.provider_run_projection.update(provider_run);
        let terminal_failure = poll_result
            .terminal_failure
            .as_ref()
            .map(|message| owned.scrub_room_provider_diagnostic(session_id, message.clone()));
        // Scrub Room Vault values before bounding the native error or projecting it anywhere.
        let native_error = terminal_failure
            .as_deref()
            .map(|message| provider_error_message(message).unwrap_or_else(|| message.to_string()));
        let mut terminal_failure = terminal_failure
            .as_deref()
            .map(provider_prompt_dispatch_failure_notice);
        let mut failure = poll_result.turn_outcome.clone().or_else(|| {
            native_error
                .as_deref()
                .map(|message| crate::provider::TurnOutcome::classify(&adapter_key, message))
        });
        if let Some(outcome) = failure.as_mut() {
            outcome.reason = owned
                .scrub_room_provider_diagnostic(session_id, std::mem::take(&mut outcome.reason));
        }
        // Only adapter-protocol error frames set this provenance bit. PTY or
        // stderr text may still fail the prompt, but never becomes durable
        // provider termination evidence.
        let mut provider_termination = poll_result
            .process_memory_limit_bytes
            .map(|limit| {
                crate::provider::ProviderRunTermination::memory_limit_with_notice(
                    limit,
                    poll_result.terminal_failure.clone(),
                    crate::session::unix_epoch_ms(),
                )
            })
            .or_else(|| {
                poll_result.process_outside_ended.then(|| {
                    crate::provider::ProviderRunTermination::outside_end(
                        crate::session::unix_epoch_ms(),
                    )
                })
            })
            .or_else(|| {
                poll_result
                    .explicit_provider_error
                    .then_some(native_error.as_deref())
                    .flatten()
                    .map(|message| {
                        crate::provider::ProviderRunTermination::explicit_provider_error(
                            &adapter_key,
                            message,
                            crate::session::unix_epoch_ms(),
                        )
                    })
            });
        // A kernel-ended tree (memory limit, controller stop) names its own
        // outcome; otherwise the harness's error is classified.
        let mut failure = provider_termination
            .as_ref()
            .and_then(|termination| termination.failure.clone())
            .or(failure);
        // Every client renders this calm explanation and recovery; a usage-limit turn the kernel
        // resumes by itself says when instead of asking to send the request again.
        let failure_notice = failure.as_ref().map(|failure| {
            agent_id
                .as_deref()
                .zip(active_prompt.as_ref())
                .and_then(|(agent_id, prompt)| {
                    self.usage_limit_resume_notice(agent_id, prompt, failure)
                })
                .unwrap_or_else(|| failure.notice())
        });
        if settle_prompt
            && failure
                .as_ref()
                .is_some_and(crate::provider::TurnOutcome::is_error)
            && native_error.as_deref().is_some_and(|message| {
                crate::app::is_opencode_compaction_poison_failure(&provider_run_snapshot, message)
            })
        {
            // Flush any earlier output batches into durable history before deciding whether
            // this turn is untouched and eligible for silent compaction-poison replay.
            self.flush_provider_history(provider_run_id).await?;
        }
        let suppress_opencode_compaction_replay = settle_prompt
            && failure
                .as_ref()
                .is_some_and(crate::provider::TurnOutcome::is_error)
            && active_prompt
                .as_ref()
                .zip(native_error.as_deref())
                .is_some_and(|(prompt, message)| {
                    self.can_silently_replay_opencode_compaction_poison(
                        &provider_run_snapshot,
                        prompt,
                        message,
                        &poll_result.chunks,
                    )
                });
        if suppress_opencode_compaction_replay
            || active_prompt
                .as_ref()
                .zip(failure.as_ref())
                .is_some_and(|(prompt, failure)| {
                    owned.home_decides_failed_turn(provider_run_id, prompt, failure)
                })
        {
            // No line tells the person to send a request again that the home or fresh-session
            // recovery is about to repeat silently.
            poll_result
                .chunks
                .retain(|chunk| chunk.kind != crate::terminal::TerminalOutputKind::ProviderError);
            if suppress_opencode_compaction_replay {
                poll_result.notices.clear();
            }
        } else {
            project_terminal_failure_chunk(&mut poll_result, failure_notice.as_deref());
        }
        let mut recorded_notice_messages = std::collections::HashSet::new();
        recorded_notice_messages.extend(terminal_failure.iter().cloned());
        recorded_notice_messages.extend(
            poll_result
                .terminal_failure
                .as_deref()
                .map(provider_notice_message),
        );
        recorded_notice_messages.extend(failure_notice);
        let notice_kind = crate::history::RuntimeNoticeKind::Error;
        for notice in &poll_result.notices {
            let message = provider_notice_message(notice);
            if !recorded_notice_messages.insert(message.clone()) {
                continue;
            }
            owned.record_notice_with_kind(
                session_id,
                Some(provider_run_id),
                recipient_attachment_ids.clone(),
                notice_kind,
                message,
            );
        }
        for notice in &poll_result.internal_notices {
            let message = provider_notice_message(notice);
            if !recorded_notice_messages.insert(message.clone()) {
                continue;
            }
            owned.record_internal_notice(
                session_id,
                Some(provider_run_id),
                recipient_attachment_ids.clone(),
                message,
            );
        }
        let saw_response_content = poll_result.chunks.iter().any(|chunk| {
            matches!(
                chunk.kind,
                crate::terminal::TerminalOutputKind::ProviderOutput
                    | crate::terminal::TerminalOutputKind::ProviderReasoning
            )
        });
        let saw_runtime_activity = poll_result.chunks.iter().any(|chunk| {
            matches!(
                chunk.kind,
                crate::terminal::TerminalOutputKind::ProviderOutput
                    | crate::terminal::TerminalOutputKind::ProviderReasoning
                    | crate::terminal::TerminalOutputKind::ProviderTool
                    | crate::terminal::TerminalOutputKind::ProviderStatus
            )
        });
        let saw_settlement_blocking_activity = poll_result.chunks.iter().any(|chunk| {
            matches!(
                chunk.kind,
                crate::terminal::TerminalOutputKind::ProviderOutput
                    | crate::terminal::TerminalOutputKind::ProviderReasoning
                    | crate::terminal::TerminalOutputKind::ProviderTool
            )
        });
        // Turn progress clears the ephemeral background launches recorded before this batch, never
        // one a ProviderTool chunk of this same batch records (it is applied before them); usage,
        // config and other metadata-only ACP updates are not progress.
        if saw_response_content || (!saw_runtime_activity && poll_result.thinking_tokens.is_some())
        {
            owned.note_prompt_turn_progress(provider_run_id);
        }
        for chunk in &poll_result.chunks {
            if chunk.kind == crate::terminal::TerminalOutputKind::ProviderTool {
                owned.note_prompt_tool_output(
                    provider_run_id,
                    chunk.merge_key.as_deref(),
                    &chunk.bytes,
                );
            }
        }
        if saw_response_content {
            owned.note_prompt_response_content(provider_run_id);
        } else if saw_runtime_activity {
            owned.note_prompt_output(provider_run_id);
        } else {
            if poll_result.thinking_tokens.is_some()
                || poll_result.resolved_usage.is_some()
                || poll_result.provider_activity
            {
                owned.note_prompt_non_streaming_activity(provider_run_id);
            }
            if let Some(tokens) = poll_result.thinking_tokens {
                owned.active_turns.mark_thinking(provider_run_id, tokens);
            }
        }
        // A step is finished when the batch ends on a tool call's end or an assistant message's
        // end: the provider is between two steps then, not inside one.
        let step_finished = !poll_result.completions.is_empty()
            || poll_result.chunks.last().is_some_and(|chunk| {
                chunk.kind == crate::terminal::TerminalOutputKind::ProviderTool
            });
        // Everything that follows the turn has seen the output by now; what is left is what the Room keeps of it.
        if agent_id.as_deref().is_some_and(|agent_id| {
            self.turn_holds_call_words(session_id, agent_id, active_prompt.as_ref())
        }) {
            call_room::take_out_call_words(&mut poll_result.chunks);
        }
        let completions = poll_result.completions;
        let prompt_completed = poll_result.prompt_completed;
        if let Some(message) = terminal_failure.as_deref() {
            let run = owned
                .provider_store
                .record_terminal_diagnostic(provider_run_id, message.to_string())?;
            owned.provider_run_projection.update(run);
        }
        let prompt_metadata =
            owned.active_prompt_transcript_metadata_for_agent(session_id, agent_id.as_deref());
        let terminal_outputs = poll_result
            .chunks
            .into_iter()
            .map(|chunk| {
                let history_entry = (chunk.kind != crate::terminal::TerminalOutputKind::PromptEcho)
                    .then(|| {
                        crate::history::SessionHistoryEntry::provider_output(
                            session_id,
                            provider_run_id,
                            agent_id.as_deref(),
                            chunk.kind.clone(),
                            chunk.merge_key.clone(),
                            String::from_utf8_lossy(&chunk.bytes).into_owned(),
                        )
                        .with_prompt_origin(prompt_metadata.prompt_origin)
                        .with_source_attachment_id(prompt_metadata.source_attachment_id.clone())
                    });
                (
                    super::prompt_transcript_owned_state::TerminalOutputBatchAppend {
                        provider_run_id: provider_run_id.to_string(),
                        agent_id: agent_id.clone(),
                        kind: chunk.kind,
                        merge_key: chunk.merge_key,
                        sequence: None,
                        prompt: None,
                        bytes: chunk.bytes,
                    },
                    history_entry,
                )
            })
            .collect::<Vec<_>>();
        let (mut terminal_outputs, history_entries): (Vec<_>, Vec<_>) =
            terminal_outputs.into_iter().unzip();
        let positions = history_entries
            .iter()
            .enumerate()
            .filter_map(|(position, entry)| entry.as_ref().map(|_| position))
            .collect::<Vec<_>>();
        // Capacity is reserved before publication; no await can cancel the handoff.
        let history_lease = self
            .reserve_provider_history(provider_run_id, !positions.is_empty())
            .await?;
        let mut prepared = owned
            .prepare_history_entries(session_id, history_entries.into_iter().flatten().collect());
        let mut unsequenced_unread = Vec::new();
        for item in &prepared {
            let output = &mut terminal_outputs[positions[item.position]];
            // A row that took an earlier one's place keeps that row's turn.
            output.sequence = item.sequence;
            output.prompt = item.kept_in_prompt.clone();
            if item.sequence.is_none() && !item.replaced_in_place {
                unsequenced_unread.push(item.entry.clone());
            }
        }
        prepared.retain(|item| item.sequence.is_some());
        // A view attached from here on reads these rows from history; one that
        // attached earlier is a recipient now, whatever the pump saw before it
        // waited for the run lane.
        self.enqueue_provider_history(prepared, history_lease);
        // No await separates the durable handoff from releasing publication
        // ownership. Completion callbacks may reenter cancellation afterwards.
        drop(publication.take());
        for entry in &unsequenced_unread {
            owned.note_unsequenced_unread_output(entry);
        }
        let recipient_attachment_ids = owned
            .attachment_store
            .list_session_attachment_ids(session_id);
        let records = owned.fan_out_terminal_outputs_to_recipients(
            session_id,
            recipient_attachment_ids.clone(),
            terminal_outputs,
        );
        let mut history_flush_failed = false;
        if !completions.is_empty()
            || prompt_completed
            || terminal_failure.is_some()
            || held_release.is_some()
        {
            if let Err(error) = self.flush_provider_history(provider_run_id).await {
                if matches!(error, DaemonError::StorageFull { .. }) {
                    // The ordered writer owns these rows. Replaying the poll here
                    // would publish them twice. Abort has its own flush loop.
                    if !settle_prompt {
                        return Ok(records);
                    }
                    if let Some(message) = terminal_failure.as_ref() {
                        owned.structured_output_records.retain_terminal_outcome(
                            provider_run_id,
                            prompt_metadata.prompt_id.clone(),
                            message.clone(),
                            provider_termination.clone(),
                            failure.clone(),
                            suppress_opencode_compaction_replay,
                        );
                    }
                    let current = self
                        .defer_for_storage(
                            session_id,
                            provider_run_id,
                            prompt_metadata.prompt_id.as_deref(),
                            Vec::new(),
                            prompt_completed && terminal_failure.is_none(),
                        )
                        .await;
                    if current && (prompt_completed || terminal_failure.is_some()) {
                        owned.retry_failed_prompt_settlement(provider_run_id, true);
                    }
                    return Err(error);
                }
                history_flush_failed = true;
                crate::logging::warn_with_fields(
                    "daemon.provider_output",
                    "could not save provider output to history; continuing without leaking raw database error",
                    serde_json::json!({
                        "session_id": session_id,
                        "provider_run_id": provider_run_id,
                        "prompt_id": prompt_metadata.prompt_id,
                        "prompt_completed": prompt_completed,
                        "error": error.to_string(),
                    }),
                );
                if prompt_completed || terminal_failure.is_some() {
                    if terminal_failure.is_none() {
                        let outcome =
                            history_write_failure_outcome(HISTORY_WRITE_FAILED_TURN_ENDED);
                        terminal_failure = Some(HISTORY_WRITE_FAILED_TURN_ENDED.to_string());
                        failure = Some(outcome);
                    }
                } else {
                    // Mid-turn write failure: keep the running turn alive in a separate marker so
                    // only turn end turns it into a failed outcome (and Stop/failure clears it).
                    owned.structured_output_records.note_lost_history_write(
                        provider_run_id,
                        prompt_metadata.prompt_id.clone(),
                    );
                }
            }
        }
        let leased_notification_released = matches!(
            held_release,
            Some(super::provider_turn_adoption::HeldRelease::LeasedNotification { .. })
        );
        if let Some(release) = held_release {
            self.release_held_after_own_turn(session_id, release, failure.as_ref())
                .await?;
        }
        for completion in &completions {
            owned.record_assistant_message_completion(
                session_id,
                provider_run_id,
                recipient_attachment_ids.clone(),
                &completion.message_id,
                completion.completed_at_ms,
            );
            if !requires_authoritative_turn_completion {
                owned.mark_prompt_completion_recorded(provider_run_id);
            }
        }
        // An empty follow-up poll must not erase a terminal result whose
        // settlement is held behind another prompt-owned publication.
        if settle_prompt {
            if terminal_failure.is_some() {
                let _ = owned
                    .structured_output_records
                    .take_lost_history_write(provider_run_id, &prompt_metadata.prompt_id);
            } else if prompt_completed
                && owned
                    .structured_output_records
                    .take_lost_history_write(provider_run_id, &prompt_metadata.prompt_id)
            {
                terminal_failure = Some(HISTORY_WRITE_FAILED_TURN_ENDED.to_string());
                failure = Some(history_write_failure_outcome(
                    HISTORY_WRITE_FAILED_TURN_ENDED,
                ));
            }
            if let Some(message) = terminal_failure.as_ref() {
                owned.structured_output_records.retain_terminal_outcome(
                    provider_run_id,
                    prompt_metadata.prompt_id.clone(),
                    message.clone(),
                    provider_termination.clone(),
                    failure.clone(),
                    suppress_opencode_compaction_replay,
                );
            }
            if prompt_completed
                && !(leased_notification_released
                    && !owned.provider_run_has_bound_prompt(session_id, provider_run_id)?)
            {
                owned.mark_prompt_completion_recorded(provider_run_id);
                owned.note_prompt_settlement_requested(provider_run_id);
            }
        }
        if !settle_prompt
            || owned
                .provider_store
                .output_publication_pending(provider_run_id)
        {
            return Ok(records);
        }
        let mut suppressed_failure_output = suppress_opencode_compaction_replay;
        if let Some(deferred) = owned
            .structured_output_records
            .terminal_outcome(provider_run_id, &prompt_metadata.prompt_id)
        {
            let _ = owned
                .structured_output_records
                .take_lost_history_write(provider_run_id, &prompt_metadata.prompt_id);
            terminal_failure = Some(deferred.message);
            provider_termination = deferred.termination;
            failure = deferred.outcome;
            suppressed_failure_output = deferred.suppressed_failure_output;
        }
        if let Some(message) = terminal_failure {
            if !history_flush_failed {
                if let Err(error) = self.flush_provider_history(provider_run_id).await {
                    if matches!(error, DaemonError::StorageFull { .. }) {
                        return Err(error);
                    }
                    crate::logging::warn_with_fields(
                        "daemon.provider_output",
                        "could not flush history before ending a failed turn; continuing settlement",
                        serde_json::json!({
                            "session_id": session_id,
                            "provider_run_id": provider_run_id,
                            "error": error.to_string(),
                        }),
                    );
                }
            }
            if !prompt_completed
                && !owned.provider_run_has_bound_prompt(session_id, provider_run_id)?
            {
                // The provider ended between turns: no prompt reached it, so its end
                // retires the run and the next prompt starts on a fresh one.
                self.retire_owned_provider_run_after_terminal_failure(session_id, provider_run_id)
                    .await;
                owned
                    .structured_output_records
                    .finish_terminal_outcome(provider_run_id, &prompt_metadata.prompt_id);
                return Ok(records);
            }
            self.fail_owned_provider_prompt_with_termination_if_matches(
                session_id,
                provider_run_id,
                &message,
                suppressed_failure_output,
                prompt_metadata.prompt_id.as_deref(),
                provider_termination,
                failure,
            )
            .await?;
            owned
                .structured_output_records
                .finish_terminal_outcome(provider_run_id, &prompt_metadata.prompt_id);
            return Ok(records);
        }
        if !self
            .reconcile_provider_run_exit_for_output(session_id, provider_run_id)
            .await?
        {
            let settle_completed = prompt_completed
                && !(leased_notification_released
                    && !owned.provider_run_has_bound_prompt(session_id, provider_run_id)?);
            let _ = self
                .settle_owned_provider_prompt(
                    session_id,
                    provider_run_id,
                    settle_completed,
                    saw_settlement_blocking_activity,
                    false,
                )
                .await?;
        }
        if prompt_completed {
            self.observe_git_after_provider_activity_if_pending(provider_run_id)
                .await;
        } else if step_finished {
            // The swap sends a prompt, which pumps output: the boxed future ends the recursion.
            Box::pin(self.swap_turn_process_at_step_boundary(session_id, provider_run_id)).await?;
        }
        Ok(records)
    }
}

pub fn reject_workflow_publication_opencode_model_substitution(
    is_publication_runtime: bool,
    provider_run: &crate::provider::RuntimeProviderRun,
    poll_result: &mut crate::provider::ProviderPromptSignalBatch,
) -> Option<String> {
    if !is_publication_runtime
        || provider_run.adapter_key() != "opencode"
        || provider_run.model() == "default"
    {
        return None;
    }
    let resolved_model = poll_result.resolved_model.as_deref()?;
    if resolved_model == provider_run.model() {
        return None;
    }

    let failure = format!(
        "deployed workflow provider model substitution is disabled: requested `{}`, OpenCode resolved `{resolved_model}`",
        provider_run.model(),
    );
    crate::logging::warn_with_fields(
        "daemon.provider.opencode",
        "rejected deployed workflow provider model substitution",
        serde_json::json!({
            "provider_run_id": provider_run.id(),
            "requested_model": provider_run.model(),
            "resolved_model": resolved_model,
            "resolved_model_source": poll_result.resolved_model_source,
        }),
    );
    poll_result.resolved_model = None;
    poll_result.resolved_model_source = None;
    poll_result.prompt_completed = true;
    if poll_result.terminal_failure.is_none() {
        poll_result.terminal_failure = Some(failure.clone());
    }
    Some(failure)
}

fn provider_prompt_dispatch_failure_notice(message: &str) -> String {
    format!(
        "Provider prompt dispatch failed: {}",
        provider_error_message(message).unwrap_or_else(|| compact_provider_notice_message(message))
    )
}

fn project_terminal_failure_chunk(
    poll_result: &mut crate::provider::ProviderPromptSignalBatch,
    message: Option<&str>,
) {
    let Some(message) = message else {
        return;
    };
    poll_result
        .chunks
        .retain(|chunk| chunk.kind != crate::terminal::TerminalOutputKind::ProviderError);
    poll_result
        .chunks
        .push(crate::provider::ProviderPromptChunk {
            kind: crate::terminal::TerminalOutputKind::ProviderError,
            merge_key: None,
            bytes: message.as_bytes().to_vec(),
        });
}

fn provider_notice_message(message: &str) -> String {
    let rendered = provider_error_message(message)
        .map(|message| format!("Provider prompt dispatch failed: {message}"))
        .unwrap_or_else(|| message.to_string());
    let rendered = crate::provider::sanitize_provider_diagnostic(&rendered);
    if rendered.is_empty() {
        "provider reported an explicit error".to_string()
    } else {
        rendered
    }
}

pub(super) fn provider_error_message(message: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(message).ok()?;
    value
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(serde_json::Value::as_str)
        .or_else(|| value.get("message").and_then(serde_json::Value::as_str))
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(ToOwned::to_owned)
}

fn compact_provider_notice_message(message: &str) -> String {
    let mut compact = message.split_whitespace().collect::<Vec<_>>().join(" ");
    const MAX_CHARS: usize = 500;
    if compact.chars().count() > MAX_CHARS {
        compact = compact.chars().take(MAX_CHARS).collect::<String>();
        compact.push_str("...");
    }
    compact
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn projected_failures_keep_their_reason_for_the_substitute_notice() {
        let failure = crate::provider::classify_provider_terminal_failure_output_text(
            "claude",
            "You've hit your session limit · resets 10:40pm (Europe/Madrid)",
        )
        .expect("the provider dialog should terminate the turn");
        let notice = provider_prompt_dispatch_failure_notice(&failure);
        assert_eq!(
            crate::provider::TurnOutcome::classify("claude", &notice).reason,
            "You've hit your session limit · resets 10:40pm (Europe/Madrid)"
        );
        let codex = provider_prompt_dispatch_failure_notice(
            "Codex error [server_overloaded]: Selected model is at capacity.",
        );
        assert_eq!(
            crate::provider::TurnOutcome::classify("codex", &codex).reason,
            "Selected model is at capacity."
        );
    }

    #[test]
    fn representative_provider_exhaustion_envelopes_project_one_canonical_error() {
        let cases = [
            (
                "Codex",
                r#"{"error":{"type":"usage_limit_reached","message":"You have no weighted tokens left"}}"#,
                "You have no weighted tokens left",
            ),
            (
                "Claude",
                "You've hit your usage limit. Your limit will reset later.",
                "You've hit your usage limit. Your limit will reset later.",
            ),
            (
                "OpenCode",
                "Insufficient balance. Manage your billing to continue.",
                "Insufficient balance. Manage your billing to continue.",
            ),
        ];

        for (provider, envelope, expected) in cases {
            let mut batch = crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderError,
                    merge_key: None,
                    bytes: format!("provider-specific rendering for {provider}").into_bytes(),
                }],
                terminal_failure: Some(envelope.to_string()),
                ..Default::default()
            };
            let message = provider_prompt_dispatch_failure_notice(envelope);

            project_terminal_failure_chunk(&mut batch, Some(&message));

            let errors = batch
                .chunks
                .iter()
                .filter(|chunk| chunk.kind == crate::terminal::TerminalOutputKind::ProviderError)
                .collect::<Vec<_>>();
            assert_eq!(errors.len(), 1, "{provider} should project one error");
            assert_eq!(
                String::from_utf8_lossy(&errors[0].bytes),
                format!("Provider prompt dispatch failed: {expected}"),
                "{provider} should preserve the provider explanation",
            );
        }
    }
}
