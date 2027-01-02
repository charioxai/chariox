// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

impl KernelRuntimeOwnedState {
    pub fn launch_provider_request_from_local_request(
        &self,
        request: crate::local::LaunchProviderRunRequest,
    ) -> crate::provider::LaunchProviderRequest {
        let adapter_key =
            crate::provider::adapter_key_for_provider(&request.adapter_key).to_string();
        let mut launch_request = crate::provider::LaunchProviderRequest::new(
            request.session_id.clone(),
            adapter_key,
            request.provider,
            request.account_profile,
            request.model,
        )
        .with_variant(request.variant);
        if let Some(endpoint) = request.structured_endpoint {
            launch_request = launch_request.with_structured_endpoint(endpoint);
        }
        if request.native_tui {
            launch_request = launch_request
                .with_client_interface(crate::provider::ProviderClientInterface::NativeTui);
        }
        if let Some(provider_session_id) = request.provider_session_id {
            let resume_state = crate::provider::ProviderResumeState::from_external_provider_session(
                &launch_request.adapter_key,
                provider_session_id,
            );
            if !resume_state.is_empty() {
                launch_request = launch_request.with_resume_state(resume_state);
            }
        }
        if let Some(binding) = request.native_checkpoint_binding {
            launch_request = launch_request.with_native_checkpoint_binding(binding);
        }
        let config = self.config_projection.snapshot();
        let session = self.session_store.get_session(&request.session_id).ok();
        let workspace_live_sync_mode =
            crate::provider::provider_workspace_live_sync_mode_for_session(
                &launch_request.provider,
                &config,
                session.as_ref(),
            );
        launch_request = launch_request.with_workspace_live_sync_mode(workspace_live_sync_mode);
        if let Some(agent_id) = request.agent_id.clone().or_else(|| {
            self.session_store
                .get_session(&request.session_id)
                .ok()
                .and_then(|session| session.focused_agent_id().map(str::to_string))
                .or_else(|| {
                    self.agent_store
                        .get_focused_agent(&request.session_id)
                        .map(|agent| agent.id().to_string())
                })
        }) {
            launch_request = if let Ok(agent) = self.agent_store.get_agent(&agent_id) {
                let session = self.session_store.get_session(&request.session_id).ok();
                let effective_config = session
                    .as_ref()
                    .map(|session| {
                        self.agent_store.effective_execution_config(
                            session,
                            &agent,
                            &self.session_store,
                        )
                    })
                    .unwrap_or_default();
                let same_provider_family =
                    crate::provider::canonical_provider_family(&launch_request.provider)
                        .unwrap_or(&launch_request.provider)
                        == crate::provider::canonical_provider_family(agent.provider())
                            .unwrap_or(agent.provider());
                let mut launch_request = launch_request
                    .with_agent_id(agent_id)
                    .with_owner_user_id(agent.owner_user_id().to_string())
                    .with_execution_mode(effective_config.mode)
                    .with_permission_level(effective_config.permission_level);
                if launch_request
                    .variant
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .is_none()
                    && same_provider_family
                {
                    launch_request =
                        launch_request.with_variant(agent.effort().map(str::to_string));
                }
                if launch_request.service_tier.is_none()
                    && same_provider_family
                    && (agent.model().is_none()
                        || agent.model() == Some(launch_request.model.as_str()))
                {
                    launch_request =
                        launch_request.with_service_tier(agent.service_tier().map(str::to_string));
                }
                launch_request
            } else {
                launch_request.with_agent_id(agent_id)
            };
        } else {
            let session = self.session_store.get_session(&request.session_id).ok();
            let effective_config = session
                .as_ref()
                .map(|session| crate::session::effective_agent_execution_config(session, None))
                .unwrap_or_default();
            launch_request = launch_request
                .with_execution_mode(effective_config.mode)
                .with_permission_level(effective_config.permission_level);
        }
        launch_request
    }

    pub fn prepare_provider_launch_request(
        &self,
        request: crate::provider::LaunchProviderRequest,
        runtime_mcp_url: String,
    ) -> Result<crate::provider::LaunchProviderRequest, DaemonError> {
        let request = self.prepare_provider_launch_request_without_account_credentials(
            request,
            runtime_mcp_url,
        )?;
        let request = self.attach_provider_account_credentials(request)?;
        self.attach_project_environment(request)
    }

    // MP-08 / MP-10 / MP-11: a lease selects the transferred replica explicitly,
    // before the common account authority resolves home aliases.
    pub fn prepare_leased_provider_launch_account(
        &self,
        mut request: crate::provider::LaunchProviderRequest,
    ) -> Result<crate::provider::LaunchProviderRequest, DaemonError> {
        if crate::provider::canonical_provider_family(&request.provider).is_none() {
            return Ok(request);
        }
        let session = self.session_store.get_session(&request.session_id)?;
        request.owner_user_id = request
            .agent_id
            .as_deref()
            .map(|id| {
                self.agent_store
                    .get_agent(id)
                    .map(|agent| agent.owner_user_id().to_string())
            })
            .transpose()?
            .unwrap_or_else(|| session.owner_user_id().to_string());
        // Row 577: a copy the home made sits under the account authority (`local` for the
        // configured Cloud owner), never under the lease owner, who stays the runtime principal.
        let account_owner = crate::account_profile::provider_account_authority_owner_for_lease(
            &self.config_projection.snapshot(),
            &self.provider_account_profiles,
            &request.owner_user_id,
            &request.provider,
            &request.account_profile,
        )?;
        let missing = || DaemonError::LocalTransport {
            operation: crate::transport::relay_peer::REMOTE_PROVIDER_ACCOUNT_MISSING_OPERATION,
            message: "worker account missing; copy the selected account to this worker and retry"
                .into(),
        };
        let profile = self
            .provider_account_profiles
            .find(&account_owner, &request.provider, &request.account_profile)?
            .ok_or_else(missing)?;
        // An unsigned home replica names the account but cannot launch it. Return the same
        // pre-admission response as an absent copy so the home can restore its tracked copy.
        if crate::provider::canonical_provider_family(&request.provider) == Some("claude")
            && profile.auth_state != crate::account_profile::ProviderAccountAuthState::Authenticated
            && self.provider_account_profiles.is_materialized_replica(
                &account_owner,
                &request.provider,
                &profile.profile_id,
            )?
        {
            return Err(missing());
        }
        if crate::provider::canonical_provider_family(&request.provider) == Some("claude")
            && request.client_interface.is_chariox()
        {
            request.provider = profile
                .claude_mode
                .unwrap_or_default()
                .provider_id()
                .to_string();
        }
        let selection = request.account_profile.clone();
        request.account_profile = profile.profile_id;
        crate::account_profile::bind_provider_account_authority(
            &mut request,
            account_owner,
            selection,
        );
        Ok(request)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn prepare_leased_provider_launch_request(
        &self,
        request: crate::provider::LaunchProviderRequest,
        runtime_mcp_url: String,
    ) -> Result<crate::provider::LaunchProviderRequest, DaemonError> {
        let request = self.prepare_leased_provider_launch_account(request)?;
        self.prepare_provider_launch_request(request, runtime_mcp_url)
    }

    pub fn prepare_workflow_provider_launch_request(
        &self,
        request: crate::provider::LaunchProviderRequest,
        runtime_mcp_url: String,
    ) -> Result<crate::provider::LaunchProviderRequest, DaemonError> {
        let request = self.prepare_provider_launch_request_without_account_credentials(
            request,
            runtime_mcp_url,
        )?;
        let request = if self.provider_launch_request_uses_vaulted_account_credential(&request)? {
            request
        } else {
            self.attach_provider_account_credentials(request)?
        };
        match self.attach_project_environment(request.clone()) {
            Ok(attached) => Ok(attached),
            // Defer Project Environment secrets when the Vault is locked so the detached workflow
            // launch waits cleanly on the Room's unlock card instead of failing synchronously.
            Err(error) if crate::secret::is_chariox_vault_locked_error(&error) => Ok(request),
            Err(error) => Err(error),
        }
    }

    pub fn prepare_provider_launch_account(
        &self,
        mut request: crate::provider::LaunchProviderRequest,
    ) -> Result<crate::provider::LaunchProviderRequest, DaemonError> {
        let session = self.session_store.get_session(&request.session_id)?;
        let config = self.config_projection.snapshot();
        if request.agent_id.is_none() {
            request.agent_id = self
                .session_store
                .get_session(&request.session_id)?
                .focused_agent_id()
                .map(str::to_string)
                .or_else(|| {
                    self.agent_store
                        .get_focused_agent(&request.session_id)
                        .map(|agent| agent.id().to_string())
                });
        }
        let agent = request
            .agent_id
            .as_deref()
            .and_then(|agent_id| self.agent_store.get_agent(agent_id).ok());
        if let Some(agent) = agent.as_ref() {
            if agent.session_id() != session.id() {
                return Err(DaemonError::AgentNotInSession {
                    session_id: session.id().to_string(),
                    agent_id: agent.id().to_string(),
                });
            }
            // Return must probe its native session before committing the local
            // route. Only its durable preparation may cross this account guard.
            if agent.remote_execution().is_some_and(|source| {
                !self
                    .agent_moves
                    .prepares_return(&request, source, &config.daemon_id)
            }) {
                return Err(DaemonError::LocalTransport {
                    operation: "launch provider run",
                    message: format!(
                        "agent `{}` is remote-backed and must launch its provider on the worker kernel",
                        agent.id()
                    ),
                });
            }
            request = request.with_owner_user_id(agent.owner_user_id().to_string());
        } else {
            request = request.with_owner_user_id(session.owner_user_id().to_string());
        }
        if crate::provider::canonical_provider_family(&request.provider).is_some() {
            let account_owner_user_id = match request.provider_account_owner_user_id.clone() {
                Some(owner) => owner,
                None => crate::account_profile::provider_account_authority_for_launch(
                    &config,
                    &self.provider_account_profiles,
                    &request,
                )?,
            };
            let profile = self.provider_account_profiles.get(
                &account_owner_user_id,
                &request.provider,
                &request.account_profile,
            )?;
            let provider_account_env = self.provider_account_profiles.resolve_environment(
                &account_owner_user_id,
                &request.provider,
                &profile.profile_id,
            )?;
            if crate::provider::canonical_provider_family(&request.provider) == Some("claude")
                && request.client_interface.is_chariox()
            {
                request.provider = profile
                    .claude_mode
                    .unwrap_or_default()
                    .provider_id()
                    .to_string();
            }
            let selection = request
                .resolved_provider_account
                .as_ref()
                .map(|account| account.selection().to_string())
                .unwrap_or_else(|| request.account_profile.clone());
            request.account_profile = profile.profile_id;
            crate::account_profile::bind_provider_account_authority(
                &mut request,
                account_owner_user_id,
                selection,
            );
            request = request.with_provider_account_env(provider_account_env);
        }
        Ok(request)
    }

    pub fn prepare_provider_launch_request_without_account_credentials(
        &self,
        mut request: crate::provider::LaunchProviderRequest,
        runtime_mcp_url: String,
    ) -> Result<crate::provider::LaunchProviderRequest, DaemonError> {
        request.adapter_key =
            crate::provider::adapter_key_for_provider(&request.adapter_key).to_string();
        request = self.prepare_provider_launch_account(request)?;
        let session = self.session_store.get_session(&request.session_id)?;
        let session = request
            .agent_id
            .as_deref()
            .map(|agent| self.agent_moves.execution_session(&session, agent))
            .transpose()?
            .unwrap_or(session);
        let config = self.config_projection.snapshot();
        let agent = request
            .agent_id
            .as_deref()
            .and_then(|agent_id| self.agent_store.get_agent(agent_id).ok());
        if agent
            .as_ref()
            .is_some_and(|agent| session.is_assistant_agent(agent))
        {
            request = request.with_assistant();
        }
        request.local_access_socket = agent.as_ref().map(|_| config.local_socket_path.clone());
        let effective_config = match agent.as_ref() {
            Some(agent) => {
                self.agent_store
                    .effective_execution_config(&session, agent, &self.session_store)
            }
            None => crate::session::effective_agent_execution_config(&session, None),
        };
        if request.execution_mode.is_none() {
            request = request.with_execution_mode(effective_config.mode);
        }
        if request.permission_level.is_none() {
            request = request.with_permission_level(effective_config.permission_level);
        }
        if request.resume_state.is_none()
            || agent.as_ref().is_some_and(|agent| {
                agent
                    .provider_resume_state()
                    .required_native_session()
                    .is_some()
                    && request
                        .resume_state
                        .as_ref()
                        .is_none_or(|state| state.required_native_session().is_none())
            })
        {
            if let Some(agent) = agent.as_ref() {
                if agent
                    .provider_resume_state()
                    .required_native_session()
                    .is_some()
                    && request
                        .resume_state
                        .as_ref()
                        .and_then(|state| state.provider_session_id(&request.adapter_key))
                        .is_some_and(|id| {
                            Some(id)
                                != agent
                                    .provider_resume_state()
                                    .provider_session_id(&request.adapter_key)
                        })
                {
                    return Err(crate::provider::NativeCheckpointFailure::SessionChanged
                        .into_daemon_error());
                }

                let resume_state = crate::app::sanitize_resume_state_for_launch(&request, agent);
                if !resume_state.is_empty() {
                    request = request.with_resume_state(resume_state);
                }
            }
        }
        if let Some(agent) = agent.as_ref() {
            request = request.with_agent_settings(agent);
        }
        if request.working_directory.is_none() {
            request.working_directory = Some(crate::app::chosen_workspace(
                session.worktree_id(),
                agent.as_ref().and_then(|agent| agent.worktree_id()),
            ));
        }
        if request.uses_workspace_live_sync() && request.workspace_live_sync_roots.is_empty() {
            let workspace_live_sync_roots = crate::app::workspace_live_sync_protected_roots(
                &session,
                request.working_directory.as_deref(),
                &config.host_machine_id,
                &config.daemon_id,
            );
            request = request.with_workspace_live_sync_roots(workspace_live_sync_roots);
        }
        if !(crate::provider::managed_provider_isolation_required()
            && request.uses_workspace_live_sync())
        {
            if let Some(working_directory) = request.working_directory.as_deref() {
                crate::git_worktree_placement::preflight_working_directory(
                    working_directory,
                    "launch provider run",
                    false,
                    &[],
                )?;
            }
        }
        if request.runtime_mcp_binding.is_none() {
            let shared_auth_token = request
                .agent_id
                .is_none()
                .then(|| {
                    self.provider_store
                        .get_session_run_for_provider(&request.session_id, &request.provider)
                        .and_then(|run| run.runtime_mcp_auth_token().map(str::to_string))
                })
                .flatten();
            request = request.with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
                runtime_mcp_url,
                shared_auth_token.unwrap_or_else(crate::app::generate_runtime_mcp_auth_token),
            ));
        }
        if request.agent_id.is_some() {
            request.agent_cli_endpoint = Some(config.agent_cli_endpoint());
        }
        if request.provider_env_remove.is_empty() {
            request =
                request.with_provider_env_remove(crate::app::default_provider_env_remove(&config));
        }
        for name in crate::account_profile::provider_auth_env_vars(&request.provider) {
            if !request
                .provider_env_remove
                .iter()
                .any(|existing| existing == name)
            {
                request.provider_env_remove.push((*name).to_string());
            }
        }
        if request.mcp_servers.is_empty() {
            if let Some(agent) = agent.as_ref() {
                request =
                    request.with_mcp_servers(crate::app::granted_mcp_servers_for_agent_launch(
                        "provider.launch.mcps",
                        &session,
                        agent,
                    )?);
            }
        }
        let mcp_servers = std::mem::take(&mut request.mcp_servers);
        request = request.with_mcp_servers(crate::app::resolve_mcp_credentials_for_launch(
            &config,
            mcp_servers,
        )?);
        request = crate::app::apply_metaagent_launch_policy(request, agent.as_ref());
        if let Some(checkpoint) = self.agent_moves.checkpoint_for_launch(&request)? {
            request = request.with_native_checkpoint(checkpoint);
        }
        let workspace = crate::app::chosen_workspace(
            session.worktree_id(),
            agent.as_ref().and_then(|agent| agent.worktree_id()),
        );
        crate::provider::visitor_place::enter(request, agent.as_ref(), &workspace)
    }

    pub fn attach_project_environment(
        &self,
        request: crate::provider::LaunchProviderRequest,
    ) -> Result<crate::provider::LaunchProviderRequest, DaemonError> {
        let session = self.session_store.get_session(&request.session_id)?;
        let session = request
            .agent_id
            .as_deref()
            .map(|agent| self.agent_moves.execution_session(&session, agent))
            .transpose()?
            .unwrap_or(session);
        let agent = request
            .agent_id
            .as_deref()
            .and_then(|id| self.agent_store.get_agent(id).ok());
        // The Project's values are the owner's: a visitor's agent gets none.
        if agent.as_ref().is_some_and(|agent| agent.answers_visitor()) {
            return Ok(request);
        }
        crate::project_environment::attach_project_provider_environment(
            &self.config_projection.snapshot(),
            &self.session_store,
            &session,
            agent.as_ref(),
            request,
        )
    }

    pub fn claude_enrollment_is_rejected(
        &self,
        request: &crate::provider::LaunchProviderRequest,
    ) -> Result<bool, DaemonError> {
        if crate::provider::canonical_provider_family(&request.provider) != Some("claude") {
            return Ok(false);
        }
        let owner = crate::account_profile::provider_account_authority_for_launch(
            &self.config_projection.snapshot(),
            &self.provider_account_profiles,
            request,
        )?;
        let profile =
            self.provider_account_profiles
                .get(&owner, "claude", &request.account_profile)?;
        if !crate::provider::provider_account_credential_registered(
            &owner,
            "claude",
            &profile.profile_id,
        )? {
            return Ok(false);
        }
        let id =
            crate::provider::provider_account_credential_id(&owner, "claude", &profile.profile_id);
        Ok(
            profile.auth_state == crate::account_profile::ProviderAccountAuthState::Expired
                || self.claude_token_checks.is_rejected(&id),
        )
    }

    pub fn attach_provider_account_credentials(
        &self,
        mut request: crate::provider::LaunchProviderRequest,
    ) -> Result<crate::provider::LaunchProviderRequest, DaemonError> {
        if !request.provider_credential_env.is_empty()
            || self.claude_enrollment_is_rejected(&request)?
        {
            return Ok(request);
        }
        if crate::provider::canonical_provider_family(&request.provider).is_some() {
            let config = self.config_projection.snapshot();
            let account_owner_user_id = match request.provider_account_owner_user_id.clone() {
                Some(owner) => owner,
                None => crate::account_profile::provider_account_authority_for_launch(
                    &config,
                    &self.provider_account_profiles,
                    &request,
                )?,
            };
            let provider_credential_env = match crate::app::handed_over_credentials(&request) {
                Some(credentials) => credentials,
                None => crate::provider::resolve_provider_account_credentials_for_launch(
                    &config,
                    &self.provider_account_profiles,
                    &account_owner_user_id,
                    &request.provider,
                    &request.account_profile,
                    request.client_interface,
                )?,
            };
            let visitors_agent = request
                .agent_id
                .as_deref()
                .and_then(|id| self.agent_store.get_agent(id).ok())
                .filter(|agent| agent.answers_visitor());
            let provider_credential_env = match visitors_agent {
                Some(agent) => crate::provider::visitor_place::sign_in(
                    &self.provider_account_profiles,
                    &account_owner_user_id,
                    &request.account_profile,
                    &agent,
                    provider_credential_env,
                )?,
                None => provider_credential_env,
            };
            request = request.with_provider_credential_env(provider_credential_env);
        }
        Ok(request)
    }

    pub fn provider_launch_request_uses_vaulted_account_credential(
        &self,
        request: &crate::provider::LaunchProviderRequest,
    ) -> Result<bool, DaemonError> {
        if self.claude_enrollment_is_rejected(request)? {
            return Ok(false);
        }
        let config = self.config_projection.snapshot();
        if config.user_config.credential_vault.backend
            != crate::config::CredentialVaultBackend::CharioxEncrypted
            || crate::provider::canonical_provider_family(&request.provider) != Some("claude")
        {
            return Ok(false);
        }
        let account_owner_user_id = match request.provider_account_owner_user_id.clone() {
            Some(owner) => owner,
            None => crate::account_profile::provider_account_authority_for_launch(
                &config,
                &self.provider_account_profiles,
                request,
            )?,
        };
        crate::provider::launch_uses_vault_credential(
            &self.provider_account_profiles,
            &account_owner_user_id,
            &request.provider,
            &request.account_profile,
            request.client_interface,
        )
    }
}

#[cfg(any(test, feature = "test-support"))]
pub async fn owned_runtime_state(app: &Arc<Mutex<crate::app::DaemonApp>>) -> KernelRuntimeState {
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
    KernelRuntimeState::new_with_owned_state(
        Arc::clone(app),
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
    )
}
