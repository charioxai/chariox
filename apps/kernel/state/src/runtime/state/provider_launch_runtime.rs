// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

pub enum ProviderLaunchStartOutcome {
    Reused(crate::provider::RuntimeProviderRun),
    Started(crate::app::StartedProviderLaunch, u64),
}

/// How the start of a run for a prompt came out.
pub enum PromptProviderStart {
    Live(String),
    /// A Stop ended it: the prompt it was started for ends as a stopped turn.
    Stopped(crate::durable_state::agent_lifecycle::CancelInitiator),
}

impl KernelRuntimeState {
    pub async fn launch_provider_for_remote_lease_detached(
        &self,
        launch_request: crate::provider::LaunchProviderRequest,
    ) -> Result<crate::provider::RuntimeProviderRun, DaemonError> {
        let runtime_init_delay_ms;
        let started = {
            let owned = &self.owned;
            let config = owned.config_projection.snapshot();
            let agent = launch_request
                .agent_id
                .as_deref()
                .and_then(|agent_id| owned.agent_store.get_agent(agent_id).ok());
            let launch_request =
                crate::app::apply_metaagent_launch_policy(launch_request, agent.as_ref());
            if launch_request.client_interface
                == crate::provider::ProviderClientInterface::NativeTui
            {
                if let Some(run) = owned.reusable_provider_run_for_launch(&launch_request)? {
                    owned
                        .provider_run_projection
                        .mark_leased_provider_run(run.id());
                    return Ok(run);
                }
            }
            let launch_request = self
                .prepare_leased_provider_launch_request_with_vault(
                    launch_request,
                    "launch remote lease provider run",
                )
                .await?;
            crate::logging::info_with_fields(
                "daemon.app",
                "launching remote lease provider run",
                serde_json::json!({
                    "adapter_key": launch_request.adapter_key.clone(),
                    "agent_id": launch_request.agent_id.clone(),
                    "provider": launch_request.provider.clone(),
                    "session_id": launch_request.session_id.clone(),
                }),
            );
            let started = owned.start_provider_launch(launch_request)?;
            let run = started.run.clone();
            // Lease identity must be visible before the provider's first MCP
            // request, which can arrive immediately after the PTY is spawned.
            owned
                .provider_run_projection
                .mark_leased_provider_run(run.id());
            if let Some(previous_active_run_id) = started.previous_active_run_id.as_deref() {
                if let Ok(previous_run) = owned.provider_store.get_run(previous_active_run_id) {
                    owned.provider_run_projection.update(previous_run);
                }
            }
            crate::logging::info_with_fields(
                "daemon.app",
                "prepared remote lease provider run endpoint metadata",
                serde_json::json!({
                    "provider_run_id": run.id(),
                    "endpoint_mode": run.endpoint_mode().to_string(),
                    "session_id": run.session_id(),
                    "provider": run.provider(),
                }),
            );
            if let Err(error) = self
                .with_app_side_effect(|app| {
                    crate::app::ProviderLaunchProcessRuntime::new(app)
                        .spawn_for_launch_with_credentials(&run, &started.provider_credential_env)
                })
                .await
            {
                crate::logging::error_with_fields(
                    "daemon.app",
                    "PTY spawn failed for remote lease provider run",
                    serde_json::json!({
                        "provider_run_id": run.id(),
                        "session_id": run.session_id(),
                        "error": error.to_string(),
                    }),
                );
                if let Ok(outcome) = owned
                    .provider_store
                    .terminate_run_provider_only(run.session_id(), run.id())
                {
                    let _ = owned.clear_active_provider_run_session_pointer(
                        run.session_id(),
                        outcome.run().id(),
                    );
                    owned.provider_run_projection.update(outcome.into_run());
                }
                return Err(error);
            }
            owned.provider_run_projection.update(run);
            runtime_init_delay_ms = config.provider_runtime_init_delay_ms;
            started
        };

        let accepted = started.run.clone();
        let state = self.clone();
        tokio::spawn(async move {
            if runtime_init_delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(runtime_init_delay_ms)).await;
            }
            let run = started.run.clone();
            let provider_credential_env = started.provider_credential_env.clone();
            let binding_state = state.clone();
            let binding = tokio::task::spawn_blocking(move || {
                binding_state.initialize_provider_runtime_binding(&run, &provider_credential_env)
            })
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "initialize remote lease provider runtime",
                message: error.to_string(),
            });

            match binding {
                Ok(Ok(binding)) => state.finish_provider_launch(&started, binding).await,
                Ok(Err(error)) => state.fail_provider_launch(&started, &error).await,
                Err(error) => state.fail_provider_launch(&started, &error).await,
            }
        });
        Ok(accepted)
    }

    pub async fn launch_remote_native_provider_run(
        &self,
        request: &crate::local::LaunchProviderRunRequest,
        caller_user_id: &str,
    ) -> Result<Option<crate::local::LocalDaemonResponse>, DaemonError> {
        self.launch_remote_native_provider_run_with_grant(request, caller_user_id, None)
            .await
    }

    pub async fn launch_remote_native_provider_run_with_grant(
        &self,
        request: &crate::local::LaunchProviderRunRequest,
        caller_user_id: &str,
        external_grant_id: Option<&str>,
    ) -> Result<Option<crate::local::LocalDaemonResponse>, DaemonError> {
        // On the heap: its steps together are too large for the stack of a caller's task.
        Box::pin(self.launch_remote_native_run(request, caller_user_id, external_grant_id)).await
    }

    async fn launch_remote_native_run(
        &self,
        request: &crate::local::LaunchProviderRunRequest,
        caller_user_id: &str,
        external_grant_id: Option<&str>,
    ) -> Result<Option<crate::local::LocalDaemonResponse>, DaemonError> {
        self.authorize_provider_launch_grant(external_grant_id, request)?;
        if !request.native_tui {
            return Ok(None);
        }
        let session = self.owned.session_store.get_session(&request.session_id)?;
        let agent_id = request
            .agent_id
            .clone()
            .or_else(|| session.focused_agent_id().map(str::to_string))
            .or_else(|| {
                self.owned
                    .agent_store
                    .get_focused_agent(&request.session_id)
                    .map(|agent| agent.id().to_string())
            });
        let Some(agent_id) = agent_id else {
            return Ok(None);
        };
        let agent = self.owned.agent_store.get_agent(&agent_id)?;
        if agent.session_id() != request.session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: request.session_id.clone(),
                agent_id,
            });
        }
        if !self
            .owned
            .acts_for_owner(&request.session_id, caller_user_id, agent.owner_user_id())
        {
            return Err(DaemonError::OwnershipAccessDenied {
                user_id: caller_user_id.to_string(),
                owner_user_id: agent.owner_user_id().to_string(),
                resource: format!("provider run for agent `{agent_id}`"),
                operation: "launch provider run",
            });
        }
        if agent.remote_execution().is_none() {
            return Ok(None);
        }
        Box::pin(self.confirm_remote_worker_format(&agent_id)).await?;
        let agent = self.owned.agent_store.get_agent(&agent_id)?;
        let Some(remote_execution) = agent.remote_execution().cloned() else {
            return Ok(None);
        };
        super::remote_native_provider_launch::ensure_compatible_binding(&remote_execution)?;
        let account_state = self.clone();
        let account_agent_id = agent_id.clone();
        let send_state = self.clone();
        let send_request = request.clone();
        let send_agent_id = agent_id.clone();
        let send_grant_id = external_grant_id.map(str::to_owned);
        let refresh_request = LocalDaemonRequest::LaunchProviderRun(request.clone());
        let refresh_state = self
            .with_external_command_authority(external_grant_id.map(|id| (id, &refresh_request)));
        let refresh_agent_id = agent_id.clone();
        let refresh_session_id = request.session_id.clone();
        let refresh_caller_user_id = caller_user_id.to_string();
        let (response, remote_execution) =
            super::remote_native_provider_launch::launch_with_one_binding_refresh(
                remote_execution,
                move |recover_missing| {
                    let state = account_state.clone();
                    let agent_id = account_agent_id.clone();
                    Box::pin(async move {
                        if recover_missing {
                            state.reinstall_remote_native_account(&agent_id).await
                        } else {
                            state.ensure_agent_account_on_worker(&agent_id).await
                        }
                    })
                },
                move |binding| {
                    let state = send_state.clone();
                    let request = send_request.clone();
                    let grant_id = send_grant_id.clone();
                    let agent_id = send_agent_id.clone();
                    Box::pin(async move {
                        state
                            .send_remote_native_provider_launch_attempt(
                                &request,
                                &agent_id,
                                &binding,
                                grant_id.as_deref(),
                            )
                            .await
                    })
                },
                move || {
                    let state = refresh_state.clone();
                    let agent_id = refresh_agent_id.clone();
                    let session_id = refresh_session_id.clone();
                    let caller_user_id = refresh_caller_user_id.clone();
                    Box::pin(async move {
                        let agent = state.refresh_idle_remote_agent_binding_authorized(&agent_id).await?;
                        if agent.session_id() != session_id {
                            return Err(DaemonError::AgentNotInSession {
                                session_id,
                                agent_id,
                            });
                        }
                        if !state.acts_for_owner(&session_id, &caller_user_id, agent.owner_user_id()) {
                            return Err(DaemonError::OwnershipAccessDenied {
                                user_id: caller_user_id,
                                owner_user_id: agent.owner_user_id().to_string(),
                                resource: format!("provider run for agent `{agent_id}`"),
                                operation: "launch provider run",
                            });
                        }
                        agent.remote_execution().cloned().ok_or_else(|| {
                            DaemonError::LocalTransport {
                                operation: "refresh remote native provider binding",
                                message: format!(
                                    "agent `{agent_id}` did not have remote execution after binding refresh"
                                ),
                            }
                        })
                    })
                },
            )
            .await?;
        let leased_agent_id = remote_execution.leased_agent_id.clone();
        match response {
            RelayPeerResponse::LeasedNativeProviderRunLaunched { provider_run } => {
                let home_agent_id = agent_id.clone();
                let (worker_provider_run_id, projected_run) = provider_run
                    .project_leased_for_home_agent(
                        &leased_agent_id,
                        request.session_id.clone(),
                        agent_id,
                    );
                let _ = self
                    .owned
                    .agent_store
                    .set_remote_execution_active_worker_provider_run_id(
                        &home_agent_id,
                        Some(worker_provider_run_id),
                    )?;
                self.owned
                    .provider_run_projection
                    .update(projected_run.clone());
                self.owned.session_store.set_active_provider_run(
                    &request.session_id,
                    Some(projected_run.id().to_string()),
                )?;
                let _ = self.owned.session_snapshot(&request.session_id)?;
                Ok(Some(
                    crate::local::LocalDaemonResponse::ProviderRunLaunched {
                        provider_run: projected_run.into(),
                    },
                ))
            }
            other => Err(DaemonError::LocalTransport {
                operation: "launch remote native provider run",
                message: format!("unexpected remote native provider launch response: {other:?}"),
            }),
        }
    }

    pub async fn send_remote_native_provider_launch_attempt(
        &self,
        request: &crate::local::LaunchProviderRunRequest,
        agent_id: &str,
        remote_execution: &crate::agent::RemoteAgentBinding,
        external_grant_id: Option<&str>,
    ) -> Result<RelayPeerResponse, DaemonError> {
        self.authorize_provider_launch_grant(external_grant_id, request)?;
        let grant_id = external_grant_id.map(str::to_owned);
        let state = self.clone();
        let request = request.clone();
        let expected_leased_agent_id = remote_execution.leased_agent_id.clone();
        self.with_current_remote_extension_manifest(
            agent_id,
            &expected_leased_agent_id,
            move |agent, remote_execution, manifest| async move {
                state.authorize_provider_launch_grant(grant_id.as_deref(), &request)?;
                super::remote_native_provider_launch::ensure_compatible_binding(&remote_execution)?;
                let required_mcps =
                    state.required_remote_mcps_for_native_provider_launch(&agent)?;

                if !required_mcps.is_empty() {
                    state
                        .ensure_remote_mcp_requirements_available_for_agent(
                            &agent,
                            required_mcps.clone(),
                        )
                        .await?;
                }
                let mut relay_config = state.owned.config_projection.snapshot();
                if let (Some(relay_url), Some(relay_token)) = (
                    remote_execution.relay_url.clone(),
                    remote_execution.relay_token.clone(),
                ) {
                    relay_config.apply_remote_relay_override(relay_url, relay_token);
                }
                state
                    .ensure_native_launch_skills(&relay_config, &agent, &remote_execution)
                    .await?;
                let leased_agent_id = remote_execution.leased_agent_id.clone();
                let target = ClientTarget {
                    daemon_id: Some(remote_execution.worker_kernel_id.clone()),
                    daemon_alias: None,
                };
                let same_provider_family =
                    crate::provider::canonical_provider_family(&request.provider)
                        .unwrap_or(&request.provider)
                        == crate::provider::canonical_provider_family(agent.provider())
                            .unwrap_or(agent.provider());
                let variant = request
                    .variant
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string)
                    .or_else(|| {
                        same_provider_family
                            .then(|| agent.effort().map(str::to_string))
                            .flatten()
                    });
                let peer_request = RelayPeerRequest::LaunchLeasedNativeProviderRun {
                    leased_agent_id,
                    adapter_key: crate::provider::adapter_key_for_provider(&request.adapter_key)
                        .to_string(),
                    provider: request.provider.clone(),
                    account_profile: request.account_profile.clone(),
                    model: request.model.clone(),
                    variant,
                    structured_endpoint: request.structured_endpoint.clone(),
                    provider_session_id: request.provider_session_id.clone(),
                    required_mcps,
                    remote_extension_manifest: manifest,
                };
                state.authorize_provider_launch_grant(grant_id.as_deref(), &request)?;
                let authorize =
                    || state.authorize_provider_launch_grant(grant_id.as_deref(), &request);
                state
                    .owned
                    .relay_peer_client
                    .enqueue_peer_request(
                        crate::transport::relay_ports::PeerRelayRoute::ConnectedForPeerOrTemporary,
                        &relay_config,
                        target,
                        peer_request,
                        crate::transport::relay_ports::PeerRequestTimeout::ConfigDefault,
                        Some(&authorize),
                    )
                    .await
            },
        )
        .await?
        .await_response()
        .await
    }

    pub async fn start_provider_launch(
        &self,
        request: crate::local::LaunchProviderRunRequest,
        caller_user_id: String,
    ) -> Result<ProviderLaunchStartOutcome, DaemonError> {
        self.start_provider_launch_with_grant(request, caller_user_id, None)
            .await
    }

    pub fn authorize_provider_launch_grant(
        &self,
        external_grant_id: Option<&str>,
        request: &crate::local::LaunchProviderRunRequest,
    ) -> Result<(), DaemonError> {
        if let Some(grant_id) = external_grant_id {
            self.authorize_external_request(
                grant_id,
                &crate::local::LocalDaemonRequest::LaunchProviderRun(request.clone()),
            )?;
        }
        if request.native_checkpoint_binding.is_some() {
            crate::provider::native_checkpoint_support(
                crate::provider::adapter_key_for_provider(&request.adapter_key),
                if request.native_tui {
                    crate::provider::ProviderClientInterface::NativeTui
                } else {
                    crate::provider::ProviderClientInterface::Chariox
                },
            )
            .map_err(crate::provider::NativeCheckpointFailure::into_daemon_error)?;
        }
        Ok(())
    }

    pub async fn start_provider_launch_with_grant(
        &self,
        request: crate::local::LaunchProviderRunRequest,
        caller_user_id: String,
        external_grant_id: Option<&str>,
    ) -> Result<ProviderLaunchStartOutcome, DaemonError> {
        self.authorize_provider_launch_grant(external_grant_id, &request)?;
        let launch_request = self
            .owned
            .launch_provider_request_from_local_request(request.clone());
        {
            let owned = &self.owned;
            if !owned.acts_for_owner(
                &launch_request.session_id,
                &caller_user_id,
                &launch_request.owner_user_id,
            ) {
                return Err(DaemonError::OwnershipAccessDenied {
                    user_id: caller_user_id,
                    owner_user_id: launch_request.owner_user_id.clone(),
                    resource: format!(
                        "provider run for agent `{}`",
                        launch_request.agent_id.as_deref().unwrap_or("<focused>")
                    ),
                    operation: "launch provider run",
                });
            }
            let config = owned.config_projection.snapshot();
            let explicit_model_requested =
                !request.model.trim().is_empty() && request.model.trim() != "default";
            let mut launch_request = self
                .prepare_provider_launch_request_with_vault(launch_request, "launch provider run")
                .await?;
            self.validate_provider_launch_model(&mut launch_request, explicit_model_requested)
                .await?;
            self.authorize_provider_launch_grant(external_grant_id, &request)?;
            if let Some(run) = owned.reusable_provider_run_for_launch(&launch_request)? {
                return Ok(ProviderLaunchStartOutcome::Reused(run));
            }
            crate::logging::info_with_fields(
                "daemon.app",
                "launching provider run",
                serde_json::json!({
                    "adapter_key": launch_request.adapter_key.clone(),
                    "agent_id": launch_request.agent_id.clone(),
                    "provider": launch_request.provider.clone(),
                    "session_id": launch_request.session_id.clone(),
                }),
            );
            let started = owned.start_provider_launch(launch_request)?;
            let run = started.run.clone();
            if let Some(previous_active_run_id) = started.previous_active_run_id.as_deref() {
                if let Ok(previous_run) = owned.provider_store.get_run(previous_active_run_id) {
                    owned.provider_run_projection.update(previous_run);
                }
            }
            crate::logging::info_with_fields(
                "daemon.app",
                "prepared provider run endpoint metadata",
                serde_json::json!({
                    "provider_run_id": run.id(),
                    "endpoint_mode": run.endpoint_mode().to_string(),
                    "session_id": run.session_id(),
                    "provider": run.provider(),
                }),
            );
            if let Err(error) = self
                .with_app_side_effect(|app| {
                    self.authorize_provider_launch_grant(external_grant_id, &request)?;
                    crate::app::ProviderLaunchProcessRuntime::new(app)
                        .spawn_for_launch_with_credentials(&run, &started.provider_credential_env)
                })
                .await
            {
                crate::logging::error_with_fields(
                    "daemon.app",
                    "PTY spawn failed for provider run",
                    serde_json::json!({
                        "provider_run_id": run.id(),
                        "session_id": run.session_id(),
                        "error": error.to_string(),
                    }),
                );
                if let Ok(outcome) = owned
                    .provider_store
                    .terminate_run_provider_only(run.session_id(), run.id())
                {
                    owned.provider_run_projection.update(outcome.into_run());
                }
                let recipients = owned
                    .attachment_store
                    .list_session_attachment_ids(run.session_id());
                match owned.restore_provider_launch_predecessor(
                    &run,
                    started.previous_active_run_id.as_deref(),
                ) {
                    Ok(Some(resumed_run)) => {
                        owned.record_internal_notice(
                            run.session_id(),
                            Some(resumed_run.id()),
                            recipients,
                            format!(
                                "Provider switch failed for session `{}`. Chariox resumed the previous provider run `{}` automatically.",
                                run.session_id(),
                                resumed_run.id()
                            ),
                        );
                    }
                    Ok(None) => {}
                    Err(resume_error) => {
                        owned.record_error_notice(
                            run.session_id(),
                            None,
                            recipients,
                            format!(
                                "Provider switch failed and the previous provider could not be resumed: {}",
                                crate::error::person_error_message(&resume_error)
                            ),
                        );
                    }
                }
                return Err(error);
            }
            owned.provider_run_projection.update(run);
            Ok(ProviderLaunchStartOutcome::Started(
                started,
                config.provider_runtime_init_delay_ms,
            ))
        }
    }

    /// Runs the provider handshake of a run started for a turn without the app, so a provider
    /// slow to answer holds back only that turn, then takes the run live under the app. It goes
    /// on by itself when its caller goes away: a started run never stays Starting. A Stop that ends
    /// the start is no failure: the caller ends the prompt it started the run for (row 1527).
    pub async fn finish_prompt_provider_start(
        &self,
        started: crate::app::PromptProviderRun,
    ) -> Result<PromptProviderStart, DaemonError> {
        let run_id = started.provider_run_id().to_string();
        match self.await_prompt_provider_start(started).await {
            Ok(provider_run_id) => Ok(PromptProviderStart::Live(provider_run_id)),
            Err(error) => self
                .start_stopped_by(&run_id)
                .map(PromptProviderStart::Stopped)
                .ok_or(error),
        }
    }

    pub async fn await_prompt_provider_start(
        &self,
        started: crate::app::PromptProviderRun,
    ) -> Result<String, DaemonError> {
        if let crate::app::PromptProviderRun::Ready(provider_run_id) = started {
            return Ok(provider_run_id);
        }
        let _starting_guard = started.starting_target().map(|(session_id, agent_id)| {
            self.owned
                .session_projection
                .begin_starting_prompt_run(session_id, agent_id)
        });
        let handshake_failed = |error: tokio::task::JoinError| DaemonError::LocalTransport {
            operation: "initialize provider runtime",
            message: error.to_string(),
        };
        let run_id = started.provider_run_id().to_string();
        let start_cancel = self.owned.provider_store.start_cancellation(&run_id);
        let task_cancel = start_cancel.clone();
        let state = self.clone();
        let handle = tokio::spawn(async move {
            let _permit = state
                .provider_runtime_lanes
                .acquire(started.provider_run_id())
                .await;
            let handshake = started.handshake(state.owned.provider_store.spawn_gate(), task_cancel);
            let binding = tokio::task::spawn_blocking(handshake)
                .await
                .unwrap_or_else(|error| Err(handshake_failed(error)));
            // The handshake has answered: from here the caller gets this task's own result. The
            // cleanup of a failed start ends the run, which must not read as a Stop.
            state
                .owned
                .provider_store
                .clear_start_cancellation(started.provider_run_id());
            state
                .with_app_side_effect(|app| app.finish_prompt_provider_run(started, binding))
                .await
        });
        tokio::select! {
            result = handle => result.unwrap_or_else(|error| Err(handshake_failed(error))),
            _ = start_cancel.cancelled() => Err(DaemonError::InvalidProviderRunState {
                provider_run_id: run_id,
                state: crate::provider::ProviderRunState::Ended,
                operation: "finish prompt provider start",
            }),
        }
    }

    /// Who stopped `run_id` while it was still starting, once its start has failed.
    pub fn start_stopped_by(
        &self,
        run_id: &str,
    ) -> Option<crate::durable_state::agent_lifecycle::CancelInitiator> {
        self.owned
            .provider_store
            .get_run(run_id)
            .ok()?
            .start_stopped_by()
    }

    /// The prompt that was to run on a stopped start stays in the conversation as a stopped turn.
    pub fn settle_prompt_of_stopped_start(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
        stopped_by: crate::durable_state::agent_lifecycle::CancelInitiator,
    ) -> Result<crate::app::KernelPromptSubmission, DaemonError> {
        let mut submission = self.owned.admit_prompt_of_stopped_start(prepared)?;
        if let crate::session::PromptSubmissionOutcome::Started { prompt } = &submission.outcome {
            submission.session = self.end_turn_of_stopped_start(
                &prepared.session_id,
                prompt.target_agent_id(),
                prompt.id(),
                stopped_by,
            )?;
        }
        Ok(submission)
    }

    /// A prompt whose pre-start preparation timed out stays in the conversation as a failed turn
    /// with a plain reason and a resumable blocked task so Resume sends the original message and
    /// attached files once after the hold clears. Returns the background operational-history task
    /// so the caller can await it for a bounded window without holding `prompt.submit` when the
    /// history disk is stalled.
    pub fn settle_prompt_of_timed_out_start(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
        reason: &str,
    ) -> Result<
        (
            crate::app::KernelPromptSubmission,
            Option<tokio::task::JoinHandle<()>>,
        ),
        DaemonError,
    > {
        let (mut submission, started_at_ms) = self
            .owned
            .admit_prompt_of_stopped_start_without_history(prepared)?;
        let mut history_persist_handle = None;
        if let crate::session::PromptSubmissionOutcome::Started { prompt } = &submission.outcome {
            let session_id = prepared.session_id.as_str();
            let agent_id = prompt.target_agent_id();
            let outcome = crate::provider::TurnOutcome::new(
                crate::provider::TurnOutcomeKind::Other,
                true,
                reason,
            );
            let ended_turn = match self.owned.end_turn_without_history_publish(
                session_id,
                agent_id,
                Some(prompt.id()),
                crate::runtime::prompt_state::TurnTake::Any,
                super::prompt_cancellation_owned_state::TurnEnding {
                    failure: Some(outcome.clone()),
                    step_failure: Some(reason.to_string()),
                    ..Default::default()
                },
            ) {
                Ok(ended) => Some(ended),
                Err(DaemonError::NoActivePrompt { .. }) => None,
                Err(error) => return Err(error),
            };
            if self.owned.config_projection.snapshot().room_agent_tools {
                if let Some(task) = self.owned.durable_state_store.agent_turn_task(
                    session_id,
                    agent_id,
                    prompt.id(),
                )? {
                    if task.state == crate::durable_state::agent_lifecycle::ExecutionState::Working
                    {
                        let prev_blocked_revision = task.blocked_revision;
                        let crate::durable_state::agent_lifecycle::Outcome::Task(blocked) =
                            self.owned.durable_state_store.agent_lifecycle(
                                crate::durable_state::agent_lifecycle::Operation::BlockInterrupted {
                                    task: task.task_id,
                                    prompt: prompt.id().to_string(),
                                    reason: reason.to_string(),
                                },
                            )?
                        else {
                            unreachable!()
                        };
                        let unsent_prompt =
                            if prev_blocked_revision == 0 && prompt.id() == blocked.task_id {
                                Some(crate::durable_state::agent_lifecycle::UnsentTaskPrompt {
                                    text: prompt.prompt().to_string(),
                                    attachments: prompt.attachments().to_vec(),
                                })
                            } else if prev_blocked_revision > 0
                                && crate::durable_state::agent_lifecycle::goals::is_owner_resume_prompt_id(
                                    prompt.id(),
                                )
                            {
                                // Carry forward the original unsent user prompt cleanly across repeat
                                // pre-start timeouts on an owner-resume retry without saving appended
                                // continuation context back or replaying an already-delivered prompt.
                                self.owned
                                    .durable_state_store
                                    .unsent_task_prompt(&blocked.task_id, prev_blocked_revision)?
                            } else {
                                None
                            };
                        if let Some(unsent_prompt) = unsent_prompt {
                            self.owned.durable_state_store.agent_lifecycle(
                                crate::durable_state::agent_lifecycle::Operation::RecordUnsentTaskPrompt {
                                    task: blocked.task_id.clone(),
                                    blocked_revision: blocked.blocked_revision,
                                    prompt: unsent_prompt,
                                },
                            )?;
                        }
                        let state = self.clone();
                        tokio::spawn(async move {
                            let _ = state.announce_blocked_task(&blocked).await;
                        });
                    }
                }
            }
            let notice_entry = crate::history::SessionHistoryEntry::notice(
                session_id,
                None,
                Some(agent_id),
                reason,
            )
            .with_notice_kind(crate::history::RuntimeNoticeKind::Error);
            let persist_notice = self.owned.emit_live_notice_entry_without_history(
                &notice_entry,
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(session_id),
            );
            submission.session = self.owned.session_snapshot(session_id)?;

            let owned = self.owned.clone();
            let history_session_id = session_id.to_string();
            let history_agent_id = agent_id.to_string();
            let history_prompt = prompt.clone();
            history_persist_handle = Some(tokio::task::spawn_blocking(move || {
                if let Some(started_at_ms) = started_at_ms {
                    let _ = owned.append_started_user_prompt_history(
                        &history_session_id,
                        history_prompt.source_attachment_id(),
                        &history_prompt,
                        started_at_ms,
                    );
                }
                if let Some(ended) = ended_turn {
                    if let Some(failure) = ended.failure.clone() {
                        let _ = owned.record_prompt_settlement(
                            &history_session_id,
                            &history_agent_id,
                            &ended.prompt,
                            ended.provider_run_id.as_deref(),
                            failure.settlement_status(),
                            Some(failure),
                            ended.provider_termination.clone(),
                        );
                    }
                }
                if persist_notice {
                    let _ = owned.append_operational_history_entry_sequence(
                        &notice_entry,
                        None,
                        None,
                        None,
                    );
                }
            }));
        }
        Ok((submission, history_persist_handle))
    }

    /// The same for the queued prompt `queue_id`. Whether the queue has another prompt to go on
    /// with, which is the caller's part: `false` when `queue_id` still heads it.
    pub fn settle_queued_prompt_of_stopped_start(
        &self,
        session_id: &str,
        agent_id: &str,
        queue_id: &str,
        stopped_by: crate::durable_state::agent_lifecycle::CancelInitiator,
    ) -> Result<bool, DaemonError> {
        if let Some(prompt) = self
            .owned
            .activate_queued_prompt_of_stopped_start(session_id, agent_id, queue_id)?
        {
            match self.end_local_turn_without_provider(
                session_id,
                agent_id,
                prompt.id(),
                stopped_by,
            ) {
                Ok(_) | Err(DaemonError::NoActivePrompt { .. }) => {}
                Err(error) => return Err(error),
            }
            self.owned.session_snapshot(session_id)?;
            return Ok(true);
        }
        // It left the queue with its cancelled task, or another turn runs.
        let session = self.owned.session_store.get_session(session_id)?;
        Ok(self
            .owned
            .prompt_state_owner
            .peek_next_queued_prompt(&session, agent_id)
            .is_some_and(|head| head.id() != queue_id))
    }

    /// The turn of a prompt whose agent was stopped before its start was through (row 1527) ends
    /// as any stopped turn. What waits behind it starts by itself and holds back no answer. A turn
    /// that a second Stop has ended already is over: its own ending moves the queue on.
    pub fn end_turn_of_stopped_start(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        stopped_by: crate::durable_state::agent_lifecycle::CancelInitiator,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        match self.end_local_turn_without_provider(session_id, agent_id, prompt_id, stopped_by) {
            Ok(cancellation) => {
                let state = self.clone();
                let (session, agent) = (session_id.to_string(), agent_id.to_string());
                tokio::spawn(async move {
                    state
                        .start_queue_head_after_cancellation(&session, &agent, cancellation)
                        .await;
                });
            }
            Err(DaemonError::NoActivePrompt { .. }) => {}
            Err(error) => return Err(error),
        }
        self.owned.session_snapshot(session_id)
    }

    pub fn starting_run_id_without_active_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<String> {
        let run = self
            .owned
            .provider_store
            .get_run_for_agent(session_id, agent_id)?;
        if run.state() != crate::provider::ProviderRunState::Starting {
            return None;
        }
        let has_active_prompt = self.agent_has_active_prompt(session_id, agent_id).ok()?;
        (!has_active_prompt).then(|| run.id().to_string())
    }

    /// Row 2058: returns the registration id when an idle agent's prompt is still resolving
    /// provider account/model prerequisites before a `Starting` provider run exists.
    pub fn preparing_prompt_start_without_active_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Option<u64> {
        let has_active_prompt = self.agent_has_active_prompt(session_id, agent_id).ok()?;
        if has_active_prompt {
            return None;
        }
        self.owned
            .provider_store
            .preparing_prompt_start_id(session_id, agent_id)
    }

    /// Whether an idle agent's start is still being prepared: its account check, its model or the
    /// end of its old run may outlast the delivery window, also because the machine slept. The
    /// turn has its executor then, although no provider run shows it yet.
    pub fn prompt_start_is_prepared(&self, session_id: &str, agent_id: &str) -> bool {
        self.owned
            .provider_store
            .preparing_prompt_start_id(session_id, agent_id)
            .is_some()
    }

    /// Cancels an observed pre-start prompt preparation only if that exact preparation is still
    /// active and the agent still has no active prompt. Returns `Ok(false)` if preparation already
    /// handed off to a `Starting` run or activated a prompt.
    pub fn stop_preparing_prompt_start_for_stop(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        expected_id: u64,
    ) -> Result<bool, DaemonError> {
        if self.agent_has_active_prompt(session_id, agent_id)? {
            return Ok(false);
        }
        let stopped_by = self.owned.cancel_initiator(attachment_id);
        Ok(self.owned.provider_store.stop_preparing_prompt_start(
            session_id,
            agent_id,
            expected_id,
            stopped_by,
        ))
    }

    pub fn agent_has_active_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<bool, DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        Ok(self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .is_some())
    }

    /// Ends the observed `Starting` run for Stop only if, under the app lock at the mutation
    /// boundary, that exact run is still `Starting` and the agent still has no active prompt.
    /// Returns `Ok(false)` when startup already completed or a prompt started, so Stop continues
    /// through the ordinary agent-actor cancellation path.
    pub async fn end_starting_provider_run_for_stop(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        expected_run_id: &str,
    ) -> Result<bool, DaemonError> {
        let stopped_by = self.owned.cancel_initiator(attachment_id);
        let session_id = session_id.to_string();
        let agent_id = agent_id.to_string();
        let expected_run_id = expected_run_id.to_string();
        self.with_app_side_effect(move |app| {
            let Some(run) = app.providers().get_run_for_agent(&session_id, &agent_id) else {
                return Ok(false);
            };
            if run.id() != expected_run_id
                || run.state() != crate::provider::ProviderRunState::Starting
            {
                return Ok(false);
            }
            if app
                .prompt_owner_active_prompt_for_agent(&session_id, &agent_id)?
                .is_some()
            {
                return Ok(false);
            }
            app.providers()
                .note_start_stopped(&expected_run_id, stopped_by)?;
            if let Err(error) = app.end_agent_provider_run(&session_id, &agent_id) {
                app.providers().forget_start_stopped(&expected_run_id);
                return Err(error);
            }
            Ok(true)
        })
        .await
    }

    /// Whether another agent of the Room gets its provider while the handshake `hold` holds is
    /// still waiting, as during OpenCode's install. Ends the hold.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn another_agent_starts_during(
        &self,
        hold: &crate::provider::ProviderInitializationHold,
        session_id: &str,
    ) -> bool {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !hold.entered() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the first agent's start should reach its handshake");
        let started = self
            .with_app_side_effect(|app| {
                let other = crate::app::KernelSessionService::new(app).spawn_agent(
                    crate::agent::CreateAgentRequest::new(session_id, "dev-stub"),
                )?;
                app.start_prompt_provider_run_for_agent(session_id, other.id())
            })
            .await
            .expect("the second agent's provider should start");
        self.finish_prompt_provider_start(started)
            .await
            .expect("the second agent's provider should be ready");
        let during = hold.holding();
        hold.release();
        during
    }

    /// Runs on a blocking thread; refused once the kernel stops (see the store's).
    pub fn initialize_provider_runtime_binding(
        &self,
        run: &crate::provider::RuntimeProviderRun,
        credentials: &crate::provider::ProviderCredentialEnvironment,
    ) -> Result<Option<crate::provider::ProviderRuntimeBinding>, DaemonError> {
        self.owned
            .provider_store
            .initialize_runtime_binding_with_credentials(run, credentials)
    }

    pub async fn finish_provider_launch(
        &self,
        started: &crate::app::StartedProviderLaunch,
        binding: Option<crate::provider::ProviderRuntimeBinding>,
    ) {
        let _permit = self.provider_runtime_lanes.acquire(started.run.id()).await;
        self.finish_provider_launch_in_lane(started, binding).await;
    }

    async fn finish_provider_launch_in_lane(
        &self,
        started: &crate::app::StartedProviderLaunch,
        binding: Option<crate::provider::ProviderRuntimeBinding>,
    ) {
        if let Ok(run) = self.owned.provider_store.get_run(started.run.id()) {
            if provider_launch_completion_is_stale(run.state()) {
                crate::logging::info_with_fields(
                    "daemon.provider",
                    "ignoring stale provider runtime launch completion",
                    serde_json::json!({
                        "provider_run_id": run.id(),
                        "session_id": run.session_id(),
                        "state": format!("{:?}", run.state()),
                    }),
                );
                return;
            }
        }
        let mut retry_metaagent_event_dispatches = WorkflowPromptDispatches::default();
        let mut launched_run = None;
        {
            let owned = &self.owned;
            let result = owned.finish_provider_launch_success(started, binding);
            match result {
                Ok(run) => {
                    if let Some(agent_id) = run.agent_instance_id() {
                        match owned.retry_pending_metaagent_event_prompts_for_provider_run(&run) {
                            Ok(dispatches) => {
                                retry_metaagent_event_dispatches = dispatches;
                            }
                            Err(error) => {
                                self.fail_provider_launch_in_lane(started, &error).await;
                                return;
                            }
                        }
                        // The queue promoter owns preparation as well as activation.
                        // A readiness wake must not consume its head against the old run
                        // while it is preparing a fresh workflow provider context.
                        retry_metaagent_event_dispatches
                            .project_queue_promotions
                            .push((run.session_id().to_string(), agent_id.to_string()));
                        owned.log_ready_run_queue_look(&run, agent_id);
                        let _ = owned.session_snapshot(run.session_id());
                    }
                    launched_run = Some(run);
                }
                Err(error) => {
                    self.fail_provider_launch_in_lane(started, &error).await;
                }
            }
        }
        if let Some(run) = launched_run {
            self.with_app_side_effect(|app| {
                app.retain_leased_provider_run_if_leased(&run);
            })
            .await;
        }
        self.spawn_workflow_prompt_dispatches(retry_metaagent_event_dispatches);
    }
}

fn provider_launch_completion_is_stale(state: crate::provider::ProviderRunState) -> bool {
    state != crate::provider::ProviderRunState::Starting
}

#[cfg(test)]
mod tests {
    use super::provider_launch_completion_is_stale;
    use crate::provider::ProviderRunState;

    #[test]
    fn duplicate_or_cancelled_provider_launch_completion_is_stale() {
        assert!(!provider_launch_completion_is_stale(
            ProviderRunState::Starting
        ));
        assert!(provider_launch_completion_is_stale(
            ProviderRunState::Running
        ));
        assert!(provider_launch_completion_is_stale(
            ProviderRunState::Parked
        ));
        assert!(provider_launch_completion_is_stale(ProviderRunState::Ended));
    }
}
