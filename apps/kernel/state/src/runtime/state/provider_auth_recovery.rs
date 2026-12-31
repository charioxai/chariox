//! MP-08/MP-10/MP-11: receiving-kernel login; no credential synchronization.
use super::*;
use crate::local::{LocalDaemonResponse, ProviderLoginProcessState};
use crate::session::{
    RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle,
    RuntimeInteractionKind, RuntimeInteractionLevel,
};

struct RecoveryClaim {
    run_id: String,
    claims: Arc<std::sync::Mutex<BTreeSet<String>>>,
}
impl Drop for RecoveryClaim {
    fn drop(&mut self) {
        self.claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.run_id);
    }
}

impl KernelRuntimeState {
    pub async fn publish_credential_copy_notices(&self, session_id: &str) {
        let config = self.owned.config_projection.snapshot();
        if !self
            .owned
            .provider_account_profiles
            .credential_copy_notice_waiting(&config.host_machine_id)
        {
            return;
        }
        for agent in self
            .owned
            .agent_store
            .list_agents()
            .into_iter()
            .filter(|agent| agent.session_id() == session_id && agent.remote_execution().is_none())
        {
            // Notices can wait for the next pump; ready provider output cannot.
            let Some(owner) = self.try_with_app_side_effect(|app| {
                app.provider_account_owner_for_execution(session_id, Some(agent.id()))
            }) else {
                return;
            };
            let Ok(owner) = owner.and_then(|owner| {
                if owner
                    != crate::account_profile::provider_account_authority_owner_user_id(
                        &config,
                        agent.owner_user_id(),
                    )
                {
                    return Ok(owner);
                }
                crate::account_profile::provider_account_authority_owner_for_profile(
                    &config,
                    &self.owned.provider_account_profiles,
                    agent.owner_user_id(),
                    agent.provider(),
                    agent.provider_account_profile(),
                )
            }) else {
                continue;
            };
            if let Ok(Some(message)) = self
                .owned
                .provider_account_profiles
                .take_credential_copy_notice(
                    &owner,
                    agent.provider(),
                    agent.provider_account_profile(),
                    &config.host_machine_id,
                )
            {
                self.owned.record_internal_notice_for_agent(
                    session_id,
                    None,
                    Some(agent.id()),
                    self.owned
                        .attachment_store
                        .list_session_attachment_ids(session_id),
                    message,
                );
            }
        }
    }

    pub async fn resolved_provider_account_owner_for_run(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<String, DaemonError> {
        let owner = self.provider_account_owner_for_run(run).await?;
        let config = self.owned.config_projection.snapshot();
        if owner
            != crate::account_profile::provider_account_authority_owner_user_id(
                &config,
                run.owner_user_id(),
            )
        {
            return Ok(owner);
        }
        crate::account_profile::provider_account_authority_for_run(
            &config,
            &self.owned.provider_account_profiles,
            run,
        )
    }

    pub fn spawn_structured_prompt_auth_recovery(
        &self,
        finished: crate::provider::FinishedProviderPromptSubmitJob,
    ) {
        let state = self.clone();
        tokio::spawn(async move {
            let _permit = state
                .provider_runtime_lanes
                .acquire(&finished.provider_run_id)
                .await;
            if let (Ok(run), Err(error)) = (
                state
                    .owned
                    .provider_store
                    .get_run(&finished.provider_run_id),
                &finished.result,
            ) {
                let message = error.to_string();
                let failure = crate::provider::TurnOutcome::classify(run.adapter_key(), &message);
                match state
                    .try_provider_auth_recovery(&run, &message, failure, Some(&finished.prompt_id))
                    .await
                {
                    Ok(true) => return,
                    Ok(false) => {}
                    Err(error) => crate::logging::warn_with_fields(
                        "provider.account",
                        "could not open provider sign-in recovery",
                        serde_json::json!({ "provider_run_id": run.id(), "error": error.to_string() }),
                    ),
                }
            }
            state.spawn_workflow_prompt_dispatches(
                state.owned.settle_failed_structured_prompt_submit(finished),
            );
        });
    }

    pub fn try_provider_auth_recovery<'a>(
        &'a self,
        run: &'a crate::provider::RuntimeProviderRun,
        message: &'a str,
        failure: crate::provider::TurnOutcome,
        expected_prompt_id: Option<&'a str>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, DaemonError>> + Send + 'a>>
    {
        self.start_provider_auth_recovery(run, message, failure, expected_prompt_id, None)
    }

    pub fn try_provider_launch_auth_recovery<'a>(
        &'a self,
        started: &'a crate::app::StartedProviderLaunch,
        message: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, DaemonError>> + Send + 'a>>
    {
        let failure = crate::provider::TurnOutcome::classify(started.run.adapter_key(), message);
        self.start_provider_auth_recovery(
            &started.run,
            message,
            failure,
            None,
            Some(started.clone()),
        )
    }

    fn start_provider_auth_recovery<'a>(
        &'a self,
        run: &'a crate::provider::RuntimeProviderRun,
        message: &'a str,
        failure: crate::provider::TurnOutcome,
        expected_prompt_id: Option<&'a str>,
        failed_launch: Option<crate::app::StartedProviderLaunch>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, DaemonError>> + Send + 'a>>
    {
        Box::pin(async move {
            if !crate::provider::renewal_failure::renewal_failed(run.adapter_key(), message) {
                if crate::provider::renewal_failure::account_verification_required(
                    run.adapter_key(),
                    message,
                ) {
                    return self
                        .start_provider_verification_recovery(
                            run,
                            message,
                            failure,
                            expected_prompt_id,
                            failed_launch,
                        )
                        .await;
                }
                return Ok(false);
            }
            let owner = self.resolved_provider_account_owner_for_run(run).await?;
            let account = self.owned.provider_account_profiles.get(
                &owner,
                run.adapter_key(),
                run.account_profile(),
            )?;
            let account = self.owned.provider_account_profiles.update_observation(
                &owner,
                run.adapter_key(),
                run.account_profile(),
                crate::account_profile::ProviderAccountAuthState::Expired,
                account.identity_summary,
                account.plan,
                account.detected_provider_version,
                None,
            )?;
            self.notify_provider_account_sign_in(&account).await?;
            let Some(agent_id) = run.agent_instance_id() else {
                return Ok(false);
            };
            // Row 1273: an agent on a live phone call cannot hold the caller in silence while
            // waiting for interactive sign-in; settle the turn so the kernel hands the call over.
            if self
                .owned
                .calls
                .active_agent_call_of(run.session_id(), agent_id)
                .is_some()
            {
                return Ok(false);
            }
            let setup_token = run.adapter_key() == "claude"
                && crate::provider::provider_account_credential_registered(
                    &owner,
                    "claude",
                    run.account_profile(),
                )?;
            if !setup_token
                && !crate::provider::renewal_failure::oauth_renewal_evidence(message)
                && !self
                    .owned
                    .provider_account_profiles
                    .has_renewable_login(&owner, run.adapter_key(), run.account_profile())
                    .unwrap_or(false)
            {
                return Ok(false);
            }
            let claims = Arc::clone(&self.owned.provider_auth_recovery_runs);
            if !claims
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(run.id().into())
            {
                return Ok(true);
            }
            let claim = RecoveryClaim {
                run_id: run.id().into(),
                claims,
            };
            let session = self.owned.session_store.get_session(run.session_id())?;
            let prompt = self
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id);
            if expected_prompt_id
                .is_some_and(|id| prompt.as_ref().is_none_or(|prompt| id != prompt.id()))
                || (prompt.is_none() && failed_launch.is_none())
            {
                return Ok(false);
            }
            let id = format!("provider-auth-recovery:{}", run.id());
            if session
                .active_interactions()
                .iter()
                .any(|interaction| interaction.id().starts_with(&id))
            {
                return Ok(true);
            }
            // Never replace a provider permission or another kernel interaction.
            if session.active_interaction_for_agent(agent_id).is_some() {
                return Ok(false);
            }
            let provider = provider_label(run.adapter_key()).to_string();
            let machine = machine_label(&self.owned.config_projection.snapshot());
            let reason = crate::provider::renewal_failure::renewal_failure_reason(message);
            if !setup_token {
                self.with_app_side_effect(|app| app.invalidate_provider_catalog_cache())
                    .await;
                self.record_room_list_change();
            }
            let sudo_entry = self
                .sudo_for_provider_run(run.id())
                .ok()
                .map(|turn| turn.entry_id);
            let receiver = if setup_token || sudo_entry.is_some() {
                // An official authentication refusal is already enough to
                // start OAuth. The shared popup shows its link directly.
                if setup_token {
                    let _ = self.owned.provider_account_profiles.update_observation(
                        &owner,
                        "claude",
                        run.account_profile(),
                        crate::account_profile::ProviderAccountAuthState::Expired,
                        None,
                        None,
                        None,
                        None,
                    );
                }
                None
            } else {
                let body = if run.adapter_key() == "claude" {
                    verification_card_copy(
                        "claude_setup_token_recovery_body",
                        &[
                            ("provider", &provider),
                            ("machine", &machine),
                            ("reason", reason),
                        ],
                    )
                } else {
                    format!("{provider} on {machine}: {reason}. Other machines are not affected. The new sign-in stays on {machine}.")
                };
                Some(
                    self.create_runtime_interaction(
                        crate::runtime::state::InteractionSurface::named("provider_auth_recovery"),
                        run.session_id(),
                        RuntimeInteraction::new(
                            &id,
                            agent_id,
                            RuntimeInteractionKind::Choice,
                            RuntimeInteractionLevel::Warning,
                            Some(format!("Sign in again on {machine}")),
                            body,
                            vec![
                                choice("login", "Sign in", RuntimeInteractionChoiceStyle::Primary),
                                choice(
                                    "cancel",
                                    "Cancel",
                                    RuntimeInteractionChoiceStyle::Secondary,
                                ),
                            ],
                            None,
                            Some(600),
                            None,
                        ),
                    )
                    .await?,
                )
            };
            self.owned.clear_prompt_activity(run.id());
            let state = self.clone();
            let run = run.clone();
            tokio::spawn(async move {
                let _claim = claim;
                let outcome = state
                    .recover_provider_login(&run, &id, receiver, sudo_entry)
                    .await;
                if outcome.is_ok_and(|succeeded| succeeded) {
                    let _permit = state.provider_runtime_lanes.acquire(run.id()).await;
                    let current = state
                        .owned
                        .provider_store
                        .get_run_for_agent(run.session_id(), agent_id_for(&run));
                    if current
                        .as_ref()
                        .is_none_or(|current| current.id() != run.id())
                    {
                        return;
                    }
                    // Reload the official harness so its in-memory auth cannot retain the invalidated copy.
                    if state
                        .restart_provider_after_login(&run, prompt.as_ref(), _claim)
                        .await
                        .is_ok()
                    {
                        return;
                    }
                }
                // Settle through the ordinary failure path without triggering recovery again.
                let _permit = state.provider_runtime_lanes.acquire(run.id()).await;
                let message = format!(
                    "{provider} sign-in on {machine} did not complete ({reason}); sign in again on {machine}, then retry."
                );
                if let Some(started) = failed_launch.as_ref() {
                    state
                        .fail_provider_launch_in_lane(
                            started,
                            &DaemonError::LocalTransport {
                                operation: "provider login recovery",
                                message: message.clone(),
                            },
                        )
                        .await;
                } else if let Some(prompt) = prompt.as_ref() {
                    let _ = state
                        .fail_owned_provider_prompt_with_termination_if_matches(
                            run.session_id(),
                            run.id(),
                            &message,
                            true,
                            Some(prompt.id()),
                            None,
                            Some(failure),
                        )
                        .await;
                }
            });
            Ok(true)
        })
    }

    /// Row 1184: surface a kernel-owned session interaction card when a provider refuses a turn
    /// with "Verification Required", naming the exact account, showing the verification link /
    /// steps, and letting the owner retry after verifying or dismiss to switch provider/account.
    async fn start_provider_verification_recovery(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        message: &str,
        failure: crate::provider::TurnOutcome,
        expected_prompt_id: Option<&str>,
        failed_launch: Option<crate::app::StartedProviderLaunch>,
    ) -> Result<bool, DaemonError> {
        let Some(agent_id) = run.agent_instance_id() else {
            return Ok(false);
        };
        if self
            .owned
            .calls
            .active_agent_call_of(run.session_id(), agent_id)
            .is_some()
        {
            return Ok(false);
        }
        let account_display = self
            .resolved_provider_account_owner_for_run(run)
            .await
            .ok()
            .and_then(|owner| {
                self.owned
                    .provider_account_profiles
                    .get(&owner, run.adapter_key(), run.account_profile())
                    .ok()
            })
            .map(|account| {
                format_account_display(
                    &account.label,
                    account.identity_summary.as_deref(),
                    run.account_profile(),
                )
            })
            .unwrap_or_else(|| run.account_profile().to_string());

        let claims = Arc::clone(&self.owned.provider_auth_recovery_runs);
        if !claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(run.id().into())
        {
            return Ok(true);
        }
        let claim = RecoveryClaim {
            run_id: run.id().into(),
            claims,
        };
        let session = self.owned.session_store.get_session(run.session_id())?;
        let prompt = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id);
        if expected_prompt_id
            .is_some_and(|id| prompt.as_ref().is_none_or(|prompt| id != prompt.id()))
            || (prompt.is_none() && failed_launch.is_none())
        {
            return Ok(false);
        }
        let id = format!("provider-auth-recovery:{}", run.id());
        if session
            .active_interactions()
            .iter()
            .any(|interaction| interaction.id().starts_with(&id))
        {
            return Ok(true);
        }
        if session.active_interaction_for_agent(agent_id).is_some() {
            return Ok(false);
        }
        let provider = provider_label(run.adapter_key()).to_string();
        let machine = machine_label(&self.owned.config_projection.snapshot());
        let verification_url = crate::provider::renewal_failure::extract_verification_url(message);
        let card_body = build_verification_card_message(
            &provider,
            &account_display,
            &machine,
            verification_url.as_deref(),
        );
        let receiver = self
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("provider_auth_recovery"),
                run.session_id(),
                RuntimeInteraction::new(
                    &id,
                    agent_id,
                    RuntimeInteractionKind::Choice,
                    RuntimeInteractionLevel::Warning,
                    Some(verification_card_copy(
                        "verification_title",
                        &[("provider", &provider), ("account", &account_display)],
                    )),
                    card_body,
                    vec![
                        choice(
                            "retry",
                            &verification_card_copy("verification_retry_label", &[]),
                            RuntimeInteractionChoiceStyle::Primary,
                        ),
                        choice(
                            "cancel",
                            &verification_card_copy("verification_dismiss_label", &[]),
                            RuntimeInteractionChoiceStyle::Secondary,
                        ),
                    ],
                    None,
                    Some(600),
                    None,
                ),
            )
            .await?;
        self.owned.clear_prompt_activity(run.id());
        let state = self.clone();
        let run = run.clone();
        tokio::spawn(async move {
            let _claim = claim;
            let resolution = tokio::time::timeout(Duration::from_secs(600), receiver).await;
            let _ = state
                .timeout_runtime_interaction(run.session_id(), &id)
                .await;
            let retry_chosen = resolution.is_ok_and(|reply| {
                reply.is_ok_and(|reply| reply.choice_id.as_deref() == Some("retry"))
            });
            if retry_chosen {
                let _permit = state.provider_runtime_lanes.acquire(run.id()).await;
                let current = state
                    .owned
                    .provider_store
                    .get_run_for_agent(run.session_id(), agent_id_for(&run));
                if current
                    .as_ref()
                    .is_none_or(|current| current.id() != run.id())
                {
                    return;
                }
                if state
                    .restart_provider_after_login(&run, prompt.as_ref(), _claim)
                    .await
                    .is_ok()
                {
                    return;
                }
            }
            let _permit = state.provider_runtime_lanes.acquire(run.id()).await;
            let settled_message = format_verification_settled_message(
                &provider,
                &account_display,
                &machine,
                verification_url.as_deref(),
            );
            if let Some(started) = failed_launch.as_ref() {
                state
                    .fail_provider_launch_in_lane(
                        started,
                        &DaemonError::LocalTransport {
                            operation: "provider account verification",
                            message: settled_message,
                        },
                    )
                    .await;
            } else if let Some(prompt) = prompt.as_ref() {
                let _ = state
                    .fail_owned_provider_prompt_with_termination_if_matches(
                        run.session_id(),
                        run.id(),
                        &settled_message,
                        true,
                        Some(prompt.id()),
                        None,
                        Some(failure),
                    )
                    .await;
            }
        });
        Ok(true)
    }

    async fn redispatch_after_provider_login(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<bool, DaemonError> {
        let session = self.owned.session_store.get_session(run.session_id())?;
        if self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id_for(run))
            .is_none_or(|active| active.id() != prompt.id())
        {
            return Ok(false);
        }
        // Auth refused the previous run before the prompt ran; reset the delivery phase to
        // Accepted on the fresh post-login run so handover reroutes see it as unwritten.
        let _ = self.owned.mark_active_prompt_delivery(
            run.session_id(),
            agent_id_for(run),
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Accepted,
            Some(run.id().into()),
            None,
        );
        let dispatch = crate::app::KernelPromptDispatch {
            session_id: run.session_id().into(),
            provider_run_id: run.id().into(),
            agent_id: agent_id_for(run).into(),
            prompt_id: prompt.id().into(),
            target_active_prompt_id: None,
            source_attachment_id: prompt.source_attachment_id().into(),
            prompt: prompt.prompt().into(),
            hidden_system_context: prompt.hidden_system_context().into(),
            attachments: prompt.attachments().to_vec(),
            prompt_origin: prompt.prompt_origin(),
            external_provider: prompt.external_provider().map(str::to_string),
            external_provider_session_id: prompt.external_provider_session_id().map(str::to_string),
            external_provider_turn_id: prompt.external_provider_turn_id().map(str::to_string),
            steering: false,
        };
        self.enqueue_prompt_dispatch_after_liveness_with_acceptance(&dispatch, &self.owned)
            .await
            .map(|acceptance| {
                acceptance
                    != super::local_prompt_dispatch_runtime::PromptDispatchAcceptance::Dropped
            })
    }

    async fn restart_provider_after_login(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        prompt: Option<&crate::session::PromptQueueItem>,
        claim: RecoveryClaim,
    ) -> Result<(), DaemonError> {
        let agent_id = agent_id_for(run);
        let config = self.owned.config_projection.snapshot();
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let request = super::provider_reload::policy_reload_launch_request(
            run,
            agent_id,
            agent.provider_resume_state().clone(),
        )
        .with_client_interface(run.client_interface())
        .with_workspace_live_sync_mode(
            crate::provider::provider_workspace_live_sync_mode_for_session(
                run.provider(),
                &config,
                self.owned
                    .session_store
                    .get_session(run.session_id())
                    .ok()
                    .as_ref(),
            ),
        );
        let request = self
            .prepare_provider_launch_request_with_vault(request, "resume after provider login")
            .await?;
        // Capture the still-live grant before retiring the official harness.
        let sudo = self.sudo_for_provider_run(run.id()).ok();
        self.retire_owned_provider_run_after_terminal_failure(run.session_id(), run.id())
            .await;
        self.spawn_provider_relaunch(
            request,
            config.provider_runtime_init_delay_ms,
            Some(run.id().into()),
            0,
        );
        if let Some(prompt) = prompt.cloned() {
            let state = self.clone();
            let session_id = run.session_id().to_string();
            let agent_id = agent_id.to_string();
            let previous_run = run.id().to_string();
            tokio::spawn(async move {
                // Keep recovery's bounded hold until the replacement is bound.
                let _claim = claim;
                // Relaunch retains the admitted prompt; dispatch only when the replacement is ready.
                let outcome = tokio::time::timeout(Duration::from_secs(60), async {
                    loop {
                        if let Some(run) = state
                            .owned
                            .provider_store
                            .get_run_for_agent(&session_id, &agent_id)
                        {
                            if run.id() != previous_run
                                && run.state() == crate::provider::ProviderRunState::Running
                            {
                                let _permit = state.provider_runtime_lanes.acquire(run.id()).await;
                                if let Some(original) = sudo.as_ref() {
                                    if !state
                                        .rebind_sudo_after_provider_login(original, &run, &prompt)?
                                    {
                                        return Ok(false);
                                    }
                                }
                                return state.redispatch_after_provider_login(&run, &prompt).await;
                            }
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                })
                .await;
                if !matches!(outcome, Ok(Ok(true))) {
                    let _ = state
                        .fail_provider_login_redispatch(
                            &session_id,
                            &agent_id,
                            &previous_run,
                            &prompt,
                        )
                        .await;
                }
            });
        }
        Ok(())
    }

    async fn fail_provider_login_redispatch(
        &self,
        session_id: &str,
        agent_id: &str,
        previous_run_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<bool, DaemonError> {
        let run = match self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)
        {
            Some(run) => run,
            None => self.owned.provider_store.get_run(previous_run_id)?,
        };
        let _permit = self.provider_runtime_lanes.acquire(run.id()).await;
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(active) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        else {
            return Ok(false);
        };
        if active.id() != prompt.id() {
            return Ok(false);
        }
        // MP-08/MP-10/MP-11: transfer the retained turn's failure ownership to
        // its replacement, including a run still initializing at the deadline.
        // The shared failure path then retires it and advances the backlog once.
        if active
            .durable_delivery_provider_run_id()
            .is_some_and(|id| id != previous_run_id && id != run.id())
        {
            return Ok(false);
        }
        self.owned.mark_active_prompt_delivery(
            session_id,
            agent_id,
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Accepted,
            Some(run.id().to_string()),
            None,
        )?;
        self.fail_owned_provider_prompt_with_termination_if_matches(
            session_id,
            run.id(),
            "Provider could not resume the turn after login; retry on this machine.",
            true,
            Some(prompt.id()),
            None,
            None,
        )
        .await
    }

    async fn recover_provider_login(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        id: &str,
        receiver: Option<tokio::sync::oneshot::Receiver<PendingInteractionResolution>>,
        sudo_entry: Option<String>,
    ) -> Result<bool, DaemonError> {
        let automatic = receiver.is_none();
        if let Some(receiver) = receiver {
            let resolution = tokio::time::timeout(Duration::from_secs(600), receiver).await;
            let _ = self.timeout_runtime_interaction(run.session_id(), id).await;
            if !resolution.is_ok_and(|reply| {
                reply.is_ok_and(|reply| reply.choice_id.as_deref() == Some("login"))
            }) {
                return Ok(false);
            }
        }
        // A queued recovery must not outlive the work that authorized it.
        if sudo_entry.as_deref().is_some_and(|entry| {
            self.sudo_for_provider_run(run.id())
                .ok()
                .is_none_or(|turn| turn.entry_id != entry)
        }) {
            return Ok(false);
        }
        let owner = self.resolved_provider_account_owner_for_run(run).await?;
        let response = crate::runtime::provider_auth_control::execute_start_provider_login_request(
            self,
            &owner,
            crate::local::StartProviderLoginRequest {
                provider: run.adapter_key().into(),
                account_profile: run.account_profile().into(),
                method: None,
            },
        )
        .await?;
        let LocalDaemonResponse::ProviderLoginStarted { login } = response else {
            return Ok(false);
        };
        if login.login_id.is_none() {
            return Ok(false);
        }
        let progress_id = if automatic {
            id.to_string()
        } else {
            format!("{id}:login")
        };
        let result = self
            .wait_for_account_login_state(
                run.session_id(),
                agent_id_for(run),
                &owner,
                &progress_id,
                &login,
                Some(&format!(
                    "Sign in again on {}",
                    machine_label(&self.owned.config_projection.snapshot())
                )),
            )
            .await;
        // MP-08/MP-11: only the execution kernel can read this login store.
        // Public outcome notices use the existing leased-runtime projection,
        // reaching home-attached Web/TUI clients without forwarding challenges
        // or polling worker login IDs against the home's provider state.
        let state = result
            .as_ref()
            .copied()
            .unwrap_or(ProviderLoginProcessState::Failed);
        if let Some(message) = provider_login_outcome_notice(
            &self.owned.config_projection.snapshot().daemon_id,
            &login,
            state,
        ) {
            let notice_kind = if state == ProviderLoginProcessState::Failed {
                crate::history::RuntimeNoticeKind::Error
            } else {
                crate::history::RuntimeNoticeKind::Internal
            };
            self.owned.record_notice_for_agent_with_kind(
                run.session_id(),
                Some(run.id()),
                Some(agent_id_for(run)),
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(run.session_id()),
                notice_kind,
                message,
            );
        }
        result.map(|state| state == ProviderLoginProcessState::Succeeded)
    }
}

fn machine_label(config: &crate::config::DaemonConfig) -> String {
    config
        .machine_name()
        .as_deref()
        .map(str::trim)
        .filter(|alias| !alias.is_empty())
        .unwrap_or(&config.host_machine_id)
        .to_string()
}

fn provider_login_outcome_notice(
    kernel_id: &str,
    login: &crate::provider::ProviderLoginStart,
    state: ProviderLoginProcessState,
) -> Option<String> {
    let provider = provider_label(&login.provider);
    let account = &login.account_profile;
    let outcome = match state {
        ProviderLoginProcessState::Succeeded => format!("Signed in to {provider} on {kernel_id} · saved to {account}"),
        ProviderLoginProcessState::Failed => format!("{provider} · {account} on {kernel_id}: sign-in failed. Check provider status and retry login on this machine."),
        ProviderLoginProcessState::Cancelled => format!("{provider} · {account} on {kernel_id}: sign-in cancelled"),
        ProviderLoginProcessState::Running => return None,
    };
    Some(outcome)
}

fn agent_id_for(run: &crate::provider::RuntimeProviderRun) -> &str {
    run.agent_instance_id().unwrap_or_default()
}
pub fn provider_label(provider: &str) -> &str {
    crate::provider::provider_descriptor(provider)
        .map_or(provider, |descriptor| descriptor.display_name)
}
fn choice(id: &str, label: &str, style: RuntimeInteractionChoiceStyle) -> RuntimeInteractionChoice {
    RuntimeInteractionChoice::new(id, label, id, Some(style))
}

fn format_account_display(label: &str, identity_summary: Option<&str>, profile_id: &str) -> String {
    let base = if label.trim().is_empty() {
        profile_id.trim()
    } else {
        label.trim()
    };
    let identity = identity_summary
        .map(str::trim)
        .filter(|value| !value.is_empty() && !value.eq_ignore_ascii_case(base));
    match identity {
        Some(identity) => format!("{base} ({identity})"),
        None => base.to_string(),
    }
}

fn verification_card_copy(key: &str, vars: &[(&str, &str)]) -> String {
    let template = crate::session::runtime_card_copy("provider_auth_recovery", key)
        .unwrap_or_else(|| {
            panic!("provider_auth_recovery copy `{key}` must be registered in docs/runtime-card-types.json")
        });
    let mut rendered = template.to_string();
    for (name, value) in vars {
        rendered = rendered.replace(&format!("{{{name}}}"), value);
    }
    rendered
}

fn build_verification_card_message(
    provider: &str,
    account_display: &str,
    machine: &str,
    verification_url: Option<&str>,
) -> String {
    match verification_url {
        Some(url) => verification_card_copy(
            "verification_body_with_link",
            &[
                ("provider", provider),
                ("account", account_display),
                ("machine", machine),
                ("url", url),
            ],
        ),
        None => verification_card_copy(
            "verification_body",
            &[
                ("provider", provider),
                ("account", account_display),
                ("machine", machine),
            ],
        ),
    }
}

fn format_verification_settled_message(
    provider: &str,
    account_display: &str,
    machine: &str,
    verification_url: Option<&str>,
) -> String {
    match verification_url {
        Some(url) => format!(
            "{provider} account `{account_display}` on {machine} still requires verification ({url}). Complete verification in your browser or switch this agent to another provider/account, then retry."
        ),
        None => format!(
            "{provider} account `{account_display}` on {machine} still requires verification. Complete verification in your browser or switch this agent to another provider/account, then retry."
        ),
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn row_1184_verification_card_copy_names_account_link_and_switch_option() {
        for key in [
            "verification_title",
            "verification_body_with_link",
            "verification_body",
            "verification_retry_label",
            "verification_dismiss_label",
            "claude_setup_token_recovery_body",
        ] {
            assert!(
                crate::session::runtime_card_copy("provider_auth_recovery", key).is_some(),
                "provider_auth_recovery copy `{key}` must be registered in docs/runtime-card-types.json"
            );
        }
        let display =
            format_account_display("Work Google", Some("alice@example.test"), "antigravity-1");
        assert_eq!(display, "Work Google (alice@example.test)");
        let with_url = build_verification_card_message(
            "Antigravity",
            &display,
            "MacBook Pro",
            Some("https://accounts.example.test/verify"),
        );
        assert!(with_url.contains("Work Google (alice@example.test)"));
        assert!(with_url.contains("https://accounts.example.test/verify"));
        assert!(with_url.contains("switch the agent to another provider or account"));

        let without_url =
            build_verification_card_message("Antigravity", "default", "MacBook Pro", None);
        assert!(without_url.contains("default"));
        assert!(without_url.contains("Provider Accounts"));
        assert!(without_url.contains("switch the agent to another provider or account"));
    }

    #[tokio::test]
    async fn row_1184_antigravity_verification_required_opens_kernel_owned_session_card() {
        let worktree = crate::test_support::TestWorktree::new("row-1184-verify-card");
        let mut config = crate::config::DaemonConfig::for_tests();
        config.machine_name_for_tests = Some("Staging Mac".into());
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let profile = app
            .provider_account_profile_registry()
            .create_managed("local", "antigravity", "Work Google")
            .unwrap();
        let _ = app.provider_account_profile_registry().update_observation(
            "local",
            "antigravity",
            &profile.profile_id,
            crate::account_profile::ProviderAccountAuthState::Authenticated,
            Some("alice@example.test".into()),
            None,
            None,
            None,
        );
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(
                worktree.session_request().with_agent_defaults(
                    crate::session::SessionAgentDefaults::new("antigravity")
                        .with_account_profile(&profile.profile_id),
                ),
            )
            .unwrap();
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let launch_request = crate::provider::LaunchProviderRequest::new(
            &session_id,
            "antigravity",
            "antigravity",
            &profile.profile_id,
            "gemini-2.5-pro",
        )
        .with_agent_id(&agent_id)
        .with_working_directory(worktree.path().to_path_buf());
        let run = crate::provider::RuntimeProviderRun::new(
            "run-verify-1184",
            &launch_request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "run-verify-1184".into(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: Some(worktree.path().to_path_buf()),
                structured_endpoint: None,
            },
        );
        let prompt = crate::session::PromptQueueItem::new(
            "prompt-verify-1184",
            "att-1",
            &agent_id,
            "hello",
            crate::session::PromptStatus::Running,
        );
        let prompt_id = prompt.id().to_string();
        app.prompt_owner_sync_external_active_prompt(&session_id, &agent_id, Some(prompt))
            .expect("active prompt should be registered");
        let app = Arc::new(Mutex::new(app));
        let state = super::provider_launch_owned_state::owned_runtime_state(&app).await;
        state
            .owned
            .provider_store
            .write()
            .insert_run_for_test(run.clone());

        let banner = "Verification Required Please verify your account in your browser to continue: https://accounts.example.test/verify";
        let failure = crate::provider::TurnOutcome::classify("antigravity", banner);
        let opened = state
            .try_provider_auth_recovery(&run, banner, failure, Some(&prompt_id))
            .await
            .expect("verification recovery should succeed");
        assert!(
            opened,
            "expected verification recovery to open a session card"
        );

        let interactions = state
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap()
            .active_interactions()
            .to_vec();
        assert_eq!(
            interactions.len(),
            1,
            "expected exactly 1 active session card"
        );
        let card = &interactions[0];
        assert_eq!(card.id(), "provider-auth-recovery:run-verify-1184");
        assert_eq!(card.agent_id(), Some(agent_id.as_str()));
        assert_eq!(card.kind(), RuntimeInteractionKind::Choice);
        assert!(card.provider_login_is_human_only());
        assert!(
            card.title()
                .unwrap_or_default()
                .contains("Work Google (alice@example.test)"),
            "card title must name exact account: {:?}",
            card.title()
        );
        assert!(
            card.message()
                .contains("https://accounts.example.test/verify"),
            "card message must include verification URL: {}",
            card.message()
        );
        assert!(
            card.message()
                .contains("switch the agent to another provider or account"),
            "card message must explain how to switch provider/account: {}",
            card.message()
        );
        assert_eq!(card.choices().len(), 2);
        assert_eq!(card.choices()[0].id(), "retry");
        assert_eq!(card.choices()[1].id(), "cancel");

        // Dismissing the card resolves the interaction and settles the turn cleanly.
        state
            .resolve_runtime_interaction(&session_id, card.id(), "cancel", None)
            .await
            .expect("dismissing verification card should succeed");
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let active = state
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .unwrap()
                    .active_interactions()
                    .len();
                if active == 0 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("dismissed verification card should clear promptly");
    }

    #[test]
    fn completion_notices_expose_public_outcomes_without_login_challenges() {
        let login = crate::provider::ProviderLoginStart {
            provider: "codex".into(),
            account_profile: "worker-profile".into(),
            login_kind: "chatgptDeviceCode".into(),
            login_id: Some("private-login-id".into()),
            auth_url: Some("https://provider.test/authorize".into()),
            verification_url: Some("https://provider.test/verify".into()),
            user_code: Some("private-device-code".into()),
        };
        for (state, outcome) in [
            (ProviderLoginProcessState::Succeeded, "Signed in to Codex"),
            (ProviderLoginProcessState::Failed, "sign-in failed"),
            (ProviderLoginProcessState::Cancelled, "sign-in cancelled"),
        ] {
            let notice = provider_login_outcome_notice("worker-kernel", &login, state).unwrap();
            assert!(notice.contains(outcome));
            assert!(notice.contains("worker-profile"));
            assert!(notice.contains("worker-kernel"));
            for challenge in [
                "private-login-id",
                "https://provider.test/authorize",
                "https://provider.test/verify",
                "private-device-code",
            ] {
                assert!(!notice.contains(challenge));
            }
        }
        assert!(provider_login_outcome_notice(
            "worker-kernel",
            &login,
            ProviderLoginProcessState::Running
        )
        .is_none());
    }
}
