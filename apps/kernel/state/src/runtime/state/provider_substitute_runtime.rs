//! Rerun a turn whose provider failed on the agent's next substitute.

use super::provider_prompt_failure_runtime::{FailedProviderAttempt, SubstituteRerun};
use super::*;

impl KernelRuntimeState {
    /// Every provider failure of a turn reruns that same turn on the first
    /// configured substitute this turn has not tried yet, in list order, until
    /// none is left. The list is read at each failure, so edits made during the
    /// turn apply and no substitute runs twice. The substitute serves only this
    /// turn. A user cancel or a stop from Health is not a provider failure; remote, external and
    /// provider-native turns are not rerun.
    pub async fn rerun_failed_turn_on_substitute(
        &self,
        attempt: &FailedProviderAttempt<'_>,
        active_prompt: &crate::session::PromptQueueItem,
    ) -> Result<SubstituteRerun, DaemonError> {
        let failed_run = attempt.provider_run;
        self.owned
            .mark_account_refused_by_provider(failed_run, attempt.failure);
        if active_prompt.status() == crate::session::PromptStatus::Cancelling
            || !attempt.failure.is_error()
            || active_prompt.is_external()
            || failed_run
                .resume_state()
                .required_native_session()
                .is_some()
            || !failed_run.client_interface().is_chariox()
            || failed_run
                .turn_substitute()
                .is_some_and(|turn| !turn.serves(active_prompt))
        {
            return Ok(SubstituteRerun::NotApplicable);
        }
        let agent = self.owned.agent_store.get_agent(attempt.agent_id)?;
        if agent.remote_execution().is_some() || self.workspace_of_run_is_lost(failed_run) {
            return Ok(SubstituteRerun::NotApplicable);
        }
        let session_id = failed_run.session_id();
        if active_prompt.workflow_run_id().is_none()
            && self.owned.turn_has_open_accepted_yield(
                session_id,
                attempt.agent_id,
                active_prompt.id(),
            )
        {
            return Ok(SubstituteRerun::NotApplicable);
        }
        let mut failed_label = provider_profile_label(failed_run.provider(), failed_run.model());
        let mut reason = crate::agent::failed_request_reason(Some(attempt.failure));
        let mut tried = failed_run
            .turn_substitute()
            .map(|turn| turn.tried.clone())
            .unwrap_or_default();
        let Some(mut index) = self.owned.next_untried_substitute_index(&agent, &tried)? else {
            if failed_run.turn_substitute().is_some() {
                self.record_turn_substitute_error_notice(
                    session_id,
                    failed_run.id(),
                    no_substitute_left_notice(&failed_label, &reason),
                );
            }
            return Ok(SubstituteRerun::NotApplicable);
        };
        // Unbind the turn before retiring its run, so that run's exit cannot
        // settle it while the substitute starts.
        self.owned.mark_active_prompt_delivery(
            session_id,
            attempt.agent_id,
            active_prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Accepted,
            None,
            None,
        )?;
        self.clear_failed_provider_resume_state_from_message(failed_run, attempt.message)?;
        self.record_failed_provider_attempt(attempt).await?;
        loop {
            let substitute = &agent.substitutes()[index];
            tried.push(substitute.clone());
            let label = provider_profile_label(&substitute.provider, &substitute.model);
            self.record_turn_substitute_notice(
                session_id,
                failed_run.id(),
                format!(
                    "This turn runs on {label} because {failed_label} failed: {}.",
                    reason.trim_end_matches('.')
                ),
            );
            let session_for_launch = session_id.to_owned();
            let agent_for_launch = attempt.agent_id.to_owned();
            let prompt_for_launch = active_prompt.clone();
            let tried_for_launch = tried.clone();
            let launched = async {
                let (started, fresh_context) = self
                    .retry_process_retirement(move |app| {
                        app.start_turn_substitute_run(
                            &session_for_launch,
                            &agent_for_launch,
                            &prompt_for_launch,
                            tried_for_launch.clone(),
                        )
                    })
                    .await?;
                // The task moves to the substitute's run before its start, which can take minutes:
                // a Stop during it ends the turn on that run.
                let moved = if self.owned.config_projection.snapshot().room_agent_tools {
                    self.owned.bind_agent_task_run(
                        session_id,
                        attempt.agent_id,
                        active_prompt.id(),
                        started.provider_run_id(),
                    )
                } else {
                    Ok(())
                };
                let provider_run_id = self.await_prompt_provider_start(started).await?;
                moved?;
                self.with_app_side_effect(|app| {
                    app.bind_turn_substitute_run(
                        session_id,
                        attempt.agent_id,
                        active_prompt,
                        fresh_context,
                        provider_run_id,
                    )
                })
                .await
            }
            .await;
            // The start can take minutes, and the person can stop the turn meanwhile.
            let session = self.owned.session_store.get_session(session_id)?;
            match self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, attempt.agent_id)
                .filter(|current| current.id() == active_prompt.id())
            {
                Some(current) if current.status() != crate::session::PromptStatus::Cancelling => {}
                stopped => {
                    // The Stop ends the substitute's tracking only; the failed
                    // attempt's would keep the agent working after its turn.
                    let _ = self.owned.clear_prompt_activity(failed_run.id());
                    if let Some(stopped) = stopped {
                        self.finish_stop_on_latest_run(session_id, attempt.agent_id, &stopped);
                    }
                    return Ok(SubstituteRerun::Started);
                }
            }
            let error = match launched {
                Ok(provider_run_id) => {
                    // The failed attempt's turn tracking ends here; the turn
                    // continues on the substitute run.
                    let _ = self.owned.clear_prompt_activity(failed_run.id());
                    if active_prompt.workflow_run_id().is_none() {
                        // A conversation's substitute starts from its history.
                        if let Ok(substitute_run) =
                            self.owned.provider_store.get_run(&provider_run_id)
                        {
                            self.owned.prepare_turn_substitute_context_handoff(
                                failed_run,
                                Some(substitute_run.id()),
                                substitute_run.provider(),
                                substitute_run.account_profile(),
                                Some(substitute_run.model()),
                            );
                        }
                    }
                    let dispatch =
                        self.turn_rerun_dispatch(session_id, &provider_run_id, active_prompt)?;
                    if let Err(error) = self.enqueue_prompt_dispatch(&dispatch).await {
                        let _ = self.fail_prompt_dispatch(dispatch, error).await;
                    }
                    return Ok(SubstituteRerun::Started);
                }
                Err(error) => error,
            };
            failed_label = label;
            reason = format!(
                "could not start: {}",
                crate::provider::sanitize_provider_diagnostic(&error.to_string())
            );
            match self.owned.next_untried_substitute_index(&agent, &tried)? {
                Some(next) => index = next,
                None => {
                    self.record_turn_substitute_error_notice(
                        session_id,
                        failed_run.id(),
                        no_substitute_left_notice(&failed_label, &reason),
                    );
                    return Ok(SubstituteRerun::Exhausted);
                }
            }
        }
    }

    /// A Stop aimed at the failed run cannot end the turn once the substitute's
    /// run took that run's place, so it is carried out on the substitute's.
    pub(super) fn finish_stop_on_latest_run(
        &self,
        session_id: &str,
        agent_id: &str,
        stopped: &crate::session::PromptQueueItem,
    ) {
        let Some(run) = self
            .owned
            .provider_store
            .get_latest_run_for_agent(session_id, agent_id)
        else {
            return;
        };
        self.spawn_prompt_abort(
            crate::app::KernelPromptAbortDispatch {
                session_id: session_id.to_owned(),
                provider_run_id: run.id().to_owned(),
                prompt_id: stopped.id().to_owned(),
                source_attachment_id: stopped.source_attachment_id().to_owned(),
                pty_input: b"\x03",
            },
            self.provider_runtime_lanes.clone(),
        );
    }

    fn record_turn_substitute_notice(
        &self,
        session_id: &str,
        provider_run_id: &str,
        notice: String,
    ) {
        self.owned.record_internal_notice(
            session_id,
            Some(provider_run_id),
            self.owned
                .attachment_store
                .list_session_attachment_ids(session_id),
            notice,
        );
    }

    fn record_turn_substitute_error_notice(
        &self,
        session_id: &str,
        provider_run_id: &str,
        notice: String,
    ) {
        self.owned.record_error_notice(
            session_id,
            Some(provider_run_id),
            self.owned
                .attachment_store
                .list_session_attachment_ids(session_id),
            notice,
        );
    }

    pub(super) fn turn_rerun_dispatch(
        &self,
        session_id: &str,
        provider_run_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<crate::app::KernelPromptDispatch, DaemonError> {
        Ok(crate::app::KernelPromptDispatch {
            session_id: session_id.to_string(),
            provider_run_id: provider_run_id.to_string(),
            agent_id: prompt.target_agent_id().to_string(),
            prompt_id: prompt.id().to_string(),
            target_active_prompt_id: None,
            source_attachment_id: self
                .owned
                .promoted_prompt_source_attachment_id(session_id, prompt.source_attachment_id())?,
            prompt: prompt.prompt().to_string(),
            hidden_system_context: prompt.hidden_system_context().to_string(),
            attachments: prompt.attachments().to_vec(),
            prompt_origin: prompt.prompt_origin(),
            external_provider: prompt.external_provider().map(str::to_string),
            external_provider_session_id: prompt.external_provider_session_id().map(str::to_string),
            external_provider_turn_id: prompt.external_provider_turn_id().map(str::to_string),
            steering: false,
        })
    }
}

impl KernelRuntimeOwnedState {
    /// A provider that refused a turn because the usage of its model is used up
    /// leaves a mark on the account under that model with the reset it named,
    /// which the stopped turn resumes at. Later turns still go to the provider.
    pub fn mark_account_refused_by_provider(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        failure: &crate::provider::TurnOutcome,
    ) {
        if failure.kind != crate::provider::TurnOutcomeKind::UsageLimit || failure.retryable {
            return;
        }
        let Some(provider) = crate::provider::canonical_provider_family(run.provider()) else {
            return;
        };
        let config = self.config_projection.snapshot();
        let marked = crate::account_profile::provider_account_authority_for_run(
            &config,
            &self.provider_account_profiles,
            run,
        )
        .and_then(|owner| {
            let now = crate::session::unix_epoch_ms();
            let observed_reset = self
                .provider_account_profiles
                .get(&owner, provider, run.account_profile())?
                .usage_limit_reset_at_ms(Some(run.model()), now);
            let named_reset = crate::provider::usage_limit_reset_at_ms(&failure.reason, now);
            let reset = match (observed_reset, named_reset) {
                (Some(observed), Some(named)) => Some(observed.max(named)),
                (observed, named) => observed.or(named),
            };
            self.provider_account_profiles.mark_usage_refused(
                &owner,
                provider,
                run.account_profile(),
                run.model(),
                reset,
            )
        });
        if let Err(error) = marked {
            crate::logging::warn_with_fields(
                "daemon.provider",
                "could not record the provider's usage refusal on the account",
                serde_json::json!({"provider_run_id": run.id(), "error": error.to_string()}),
            );
        }
    }

    /// Hands a conversational turn answered by a substitute to the agent's
    /// configured profile, which starts the next turn.
    pub fn prepare_turn_substitute_return_handoff(
        &self,
        substitute_run: &crate::provider::RuntimeProviderRun,
    ) {
        let Some(agent) = substitute_run
            .agent_instance_id()
            .and_then(|agent_id| self.agent_store.get_agent(agent_id).ok())
        else {
            return;
        };
        let account = if crate::provider::canonical_provider_family(agent.provider()).is_some() {
            let owner = crate::account_profile::provider_account_authority_owner_user_id(
                &self.config_projection.snapshot(),
                agent.owner_user_id(),
            );
            self.provider_account_profiles
                .get(&owner, agent.provider(), agent.provider_account_profile())
                .map(|account| account.profile_id)
                .unwrap_or_else(|_| agent.provider_account_profile().to_string())
        } else {
            agent.provider_account_profile().to_string()
        };
        self.prepare_turn_substitute_context_handoff(
            substitute_run,
            None,
            agent.provider(),
            &account,
            agent.model(),
        );
    }

    /// The first configured substitute not in `tried` whose saved account can
    /// run its model now.
    pub fn next_untried_substitute_index(
        &self,
        agent: &crate::agent::AgentInstance,
        tried: &[crate::agent::AgentSubstituteProfile],
    ) -> Result<Option<usize>, DaemonError> {
        let config = self.config_projection.snapshot();
        let crate::substitute_admission::SubstituteChoice { index, skipped } =
            crate::substitute_admission::first_usable_substitute(
                &self.provider_account_profiles,
                &config,
                agent,
                tried,
            )?;
        for (skipped_index, reason) in skipped {
            self.record_internal_notice(
                agent.session_id(),
                None,
                self.attachment_store
                    .list_session_attachment_ids(agent.session_id()),
                format!(
                    "Skipping substitute {} for agent `{}`: {reason}.",
                    skipped_index + 1,
                    agent.id()
                ),
            );
        }
        Ok(index)
    }
}

fn no_substitute_left_notice(failed_label: &str, reason: &str) -> String {
    format!(
        "No substitute is left for this turn: {failed_label} failed: {}.",
        reason.trim_end_matches('.')
    )
}

/// The model a provider profile runs, or the provider when it uses its default.
fn provider_profile_label(provider: &str, model: &str) -> String {
    let model = model.trim();
    if model.is_empty() || model == "default" {
        provider.to_string()
    } else {
        model.to_string()
    }
}
