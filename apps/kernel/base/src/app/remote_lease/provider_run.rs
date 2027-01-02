use crate::error::DaemonError;
use crate::execution_lease::LeasedAgent;
use crate::provider::LaunchProviderRequest;
use crate::transport::relay_peer::RequiredRemoteMcp;

use super::mcp_availability::provider_run_mcp_set_matches;
use super::RemoteLeaseRuntime;

#[allow(
    clippy::large_enum_variant,
    reason = "Preserve the existing LeasedProviderRunMatch typed actor payload layout"
)]
pub enum LeasedProviderRunMatch {
    Ready(String),
    LaunchRequired(LaunchProviderRequest),
}

fn native_runtime_catalog_refresh_pending_error() -> DaemonError {
    DaemonError::LocalTransport {
        operation: "remote runtime tool catalog reload",
        message: "native_runtime_catalog_refresh_pending: the native provider must fetch the updated catalog before this prompt is admitted".into(),
    }
}

/// The next prompt needs another provider run than the one still finishing the last turn.
/// The prompt stays open: the home sends it again until that turn has ended.
pub fn leased_turn_still_running_error(needs: &str) -> DaemonError {
    DaemonError::LocalTransport {
        operation: crate::transport::relay_peer::LEASED_TURN_STILL_RUNNING_OPERATION,
        message: format!(
            "the worker still finishes the last turn and the next one needs {needs}; retry after that turn ends"
        ),
    }
}

impl<'a> RemoteLeaseRuntime<'a> {
    /// Rejects a prompt before admission while the leased agent's native
    /// provider run has not loaded `remote_extension_manifest`, the same
    /// retryable rejection the provider-run match returns.
    pub fn ensure_leased_native_runtime_catalog_loaded(
        &self,
        leased_agent_id: &str,
        remote_extension_manifest: &crate::extension::RemoteExtensionManifest,
    ) -> Result<(), DaemonError> {
        let leased_agent = self.app.leased_agents.get(leased_agent_id).ok_or_else(|| {
            DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            }
        })?;
        let refresh_pending = self
            .app
            .providers
            .get_run_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .is_some_and(|run| {
                !run.client_interface().is_chariox()
                    && !run.remote_extension_catalog_matches_launch(remote_extension_manifest)
            });
        if refresh_pending {
            return Err(native_runtime_catalog_refresh_pending_error());
        }
        Ok(())
    }

    pub fn ensure_home_proxy_manifest_has_no_worker_collisions(
        &self,
        leased_agent: &LeasedAgent,
        required_mcps: &[RequiredRemoteMcp],
        remote_extension_manifest: &crate::extension::RemoteExtensionManifest,
        operation: &'static str,
    ) -> Result<(), DaemonError> {
        remote_extension_manifest.validate_unique_tool_names(operation)?;
        if remote_extension_manifest.is_empty() {
            return Ok(());
        }

        let _session = self
            .app
            .sessions
            .get_session(&leased_agent.backing_session_id)?;
        let backing_agent = self.app.agents.get_agent(&leased_agent.backing_agent_id)?;
        let mut worker_tool_names = std::collections::BTreeMap::<String, String>::new();
        for spec in crate::transport::runtime_tools::workspace_live_sync_runtime_tool_specs()
            .into_iter()
            .chain(crate::transport::runtime_tools::extension_runtime_tool_specs())
            .chain(crate::transport::runtime_tools::recall_runtime_tool_specs())
            .chain(crate::transport::runtime_tools::credential_runtime_tool_specs())
            .chain(crate::transport::runtime_tools::workflow_runtime_tool_specs())
        {
            worker_tool_names.insert(spec.name, "worker runtime tool".to_string());
        }

        let mcp_roots = crate::mcp::CharioxMcpRegistry::user_root()
            .map(|root| vec![root])
            .unwrap_or_default();
        let mcp_registry = crate::mcp::CharioxMcpRegistry::new(mcp_roots);
        for name in remote_extension_manifest.home_proxy_mcp_server_names() {
            if required_mcps
                .iter()
                .any(|required| required.config.name == name)
                || mcp_registry.get(name)?.is_some()
            {
                return Err(DaemonError::LocalTransport {
                    operation,
                    message: format!(
                        "home-proxy MCP `{name}` collides with a worker-local MCP; rename one before launching the remote agent"
                    ),
                });
            }
        }

        let script_roots = crate::script::CharioxScriptRegistry::user_root()
            .map(|root| vec![root])
            .unwrap_or_default();
        let script_registry = crate::script::CharioxScriptRegistry::new(script_roots);
        for grant in backing_agent.script_grants() {
            if let Some(script) = script_registry.get(&grant.name)? {
                worker_tool_names
                    .insert(script.name, format!("worker-local script `{}`", grant.name));
            }
        }

        let connector_registry = crate::connector::CharioxConnectorRegistry::user()?;
        for grant in backing_agent.connector_grants() {
            let Some(connector) = connector_registry.get(&grant.name)? else {
                continue;
            };
            let max_safety = crate::connector::ConnectorSafety::parse(grant.max_safety.as_deref())?;
            for operation_config in connector.operations {
                if operation_config.safety > max_safety {
                    continue;
                }
                worker_tool_names.insert(
                    crate::connector::connector_tool_name(&connector.name, &operation_config.name),
                    format!("worker-local connector `{}`", connector.name),
                );
            }
        }

        for tool in &remote_extension_manifest.tools {
            if tool.execution_location != crate::extension::ExtensionExecutionLocation::Home {
                continue;
            }
            if let Some(worker_source) = worker_tool_names.get(&tool.tool_name) {
                return Err(DaemonError::LocalTransport {
                    operation,
                    message: format!(
                        "home-proxy extension tool `{}` (`{}:{}`) collides with {worker_source}; rename one before launching the remote agent",
                        tool.tool_name,
                        tool.kind.as_str(),
                        tool.name
                    ),
                });
            }
        }

        Ok(())
    }

    pub fn seed_leased_agent_resume_state(
        &mut self,
        leased_agent_id: &str,
        resume: crate::provider::ProviderResumeState,
    ) -> Result<(), DaemonError> {
        let lease = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        if self
            .app
            .providers
            .get_run_for_agent(&lease.backing_session_id, &lease.backing_agent_id)
            .is_none()
        {
            self.app
                .agents_mut()
                .set_agent_provider_resume_state(&lease.backing_agent_id, resume)?;
        }
        Ok(())
    }

    pub fn prepare_leased_provider_run_matches_mcps(
        &mut self,
        leased_agent: &LeasedAgent,
        required_mcps: &[RequiredRemoteMcp],
        remote_extension_manifest: &crate::extension::RemoteExtensionManifest,
    ) -> Result<LeasedProviderRunMatch, DaemonError> {
        self.ensure_home_proxy_manifest_has_no_worker_collisions(
            leased_agent,
            required_mcps,
            remote_extension_manifest,
            "remote provider launch",
        )?;
        let lease = self
            .app
            .execution_leases
            .get(&leased_agent.lease_id)
            .cloned()
            .ok_or_else(|| DaemonError::ExecutionLeaseNotFound {
                lease_id: leased_agent.lease_id.clone(),
            })?;
        let existing = self.app.providers.get_run_for_agent(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        );
        let account_owner = crate::account_profile::provider_account_authority_owner_for_lease(
            self.app.config(),
            &self.app.provider_account_profiles,
            &lease.owner_user_id,
            &leased_agent.provider,
            &leased_agent.account_profile,
        )
        .unwrap_or_else(|_| {
            crate::account_profile::provider_account_authority_owner_user_id(
                self.app.config(),
                &lease.owner_user_id,
            )
        });
        let expected_provider = self
            .app
            .provider_account_profiles
            .resolve_claude_launch_provider(
                &account_owner,
                &leased_agent.provider,
                &leased_agent.account_profile,
            );
        let existing_profile_matches = existing.as_ref().is_some_and(|run| {
            run.provider() == expected_provider
                && (run.account_profile() == leased_agent.account_profile
                    || crate::account_profile::provider_account_selection_for_run(run)
                        == leased_agent.account_profile)
                && run.model() == leased_agent.model.as_deref().unwrap_or("default")
                && run.variant() == leased_agent.effort.as_deref()
                && run.service_tier() == leased_agent.service_tier.as_deref()
        });
        if let Some(run) = existing.as_ref() {
            // MP-08 / MP-10 / MP-11: Worker reuse resolves its own current values.
            let session = self
                .app
                .sessions
                .get_session(&leased_agent.backing_session_id)?;
            let agent = self.app.agents.get_agent(&leased_agent.backing_agent_id)?;
            let selection = crate::project_environment::attach_project_provider_environment(
                self.app.config(),
                &self.app.sessions,
                &session,
                Some(&agent),
                LaunchProviderRequest::new(
                    session.id(),
                    &leased_agent.provider,
                    &leased_agent.provider,
                    &leased_agent.account_profile,
                    leased_agent.model.as_deref().unwrap_or("default"),
                )
                .with_working_directory(std::path::PathBuf::from(session.worktree_id())),
            )?;
            let environment_matches = run.project_environment_revision()
                == selection.project_environment_revision.as_deref();
            let mcp_matches = provider_run_mcp_set_matches(run, required_mcps)?;
            let catalog_matches =
                run.remote_extension_catalog_matches_launch(remote_extension_manifest);
            if existing_profile_matches
                && environment_matches
                && mcp_matches
                && catalog_matches
                && !run.settings_stale()
            {
                if run.remote_extension_manifest() != remote_extension_manifest {
                    let updated = self.app.providers.update_run_remote_extension_manifest(
                        run.id(),
                        remote_extension_manifest.clone(),
                    )?;
                    self.app.update_provider_run_projection(updated);
                }
                return Ok(LeasedProviderRunMatch::Ready(run.id().to_string()));
            }
            let active = self
                .app
                .prompt_owner_active_prompt_for_agent(
                    &leased_agent.backing_session_id,
                    &leased_agent.backing_agent_id,
                )?
                .is_some();
            let queued = self
                .app
                .prompt_owner_peek_next_queued_prompt(
                    &leased_agent.backing_session_id,
                    &leased_agent.backing_agent_id,
                )?
                .is_some();
            if active && !existing_profile_matches {
                return Err(leased_turn_still_running_error(
                    "a provider run with the selected profile",
                ));
            }
            if queued && !existing_profile_matches {
                return Err(DaemonError::LocalTransport {
                    operation: "remote provider profile reconciliation",
                    message: "the worker provider run differs from the selected profile and still has pending work; settle or cancel it before retrying".to_string(),
                });
            }
            if !catalog_matches && !run.client_interface().is_chariox() {
                // The attached native terminal keeps this run identity. The
                // existing metadata sync queues an in-place provider refresh;
                // do not replace it with a managed run while refresh is pending.
                return Err(native_runtime_catalog_refresh_pending_error());
            }
            if active && !environment_matches {
                return Err(leased_turn_still_running_error(
                    "a provider run with the changed Project inputs",
                ));
            }
            if active && !mcp_matches {
                return Err(leased_turn_still_running_error(
                    "a provider run with the required MCP set",
                ));
            }
            if active && !catalog_matches {
                // Queue advance does not repeat provider admission. Accepting
                // this prompt on the old run would promise a catalog that its
                // provider has never loaded. Keep the current turn intact; the
                // existing home dispatch handshake can retry once it is idle.
                return Err(leased_turn_still_running_error(
                    "a provider run with the changed runtime tool catalog",
                ));
            }
            // Provider tools/list is a run-level snapshot. If only the
            // event capability differs, let a busy run finish its
            // already-admitted prompt and rotate it on the next idle boundary.
            // This preserves FIFO queueing without advertising a capability
            // change halfway through an active provider turn.
            if active {
                return Ok(LeasedProviderRunMatch::Ready(run.id().to_string()));
            }
            if !environment_matches
                && run.client_interface() == crate::provider::ProviderClientInterface::NativeTui
            {
                return Err(DaemonError::LocalTransport {
                    operation: "refresh native TUI Project environment",
                    message: "restart the native provider TUI to load changed Project inputs"
                        .into(),
                });
            }
            let run_id = run.id().to_string();
            let _ = crate::app::provider_runtime::ProviderProcessTracker::new(self.app)
                .remove_run(&run_id);
            if let Ok(outcome) = self
                .app
                .providers
                .terminate_run_provider_only(run.session_id(), run.id())
            {
                let _ = self
                    .app
                    .sessions
                    .set_active_provider_run(outcome.run().session_id(), None);
                self.app.update_provider_run_projection(outcome.into_run());
            }
        }

        let request = self.leased_launch_request(
            leased_agent,
            lease.owner_user_id,
            required_mcps
                .iter()
                .map(|required| required.config.clone())
                .collect(),
            remote_extension_manifest,
            existing.as_ref(),
            existing_profile_matches,
        )?;
        Ok(LeasedProviderRunMatch::LaunchRequired(request))
    }

    /// The launch of a replacement process for the turn the leased agent is running: it takes the
    /// MCP set and tool catalog of the process that ended, and the agent's conversation resumes.
    /// `None` when the backing agent is not a leased agent's.
    pub fn prepare_leased_turn_relaunch(
        &mut self,
        backing_session_id: &str,
        backing_agent_id: &str,
    ) -> Result<Option<LaunchProviderRequest>, DaemonError> {
        let Some(leased_agent) = self
            .app
            .leased_agents
            .values()
            .find(|leased| {
                leased.backing_session_id == backing_session_id
                    && leased.backing_agent_id == backing_agent_id
            })
            .cloned()
        else {
            return Ok(None);
        };
        let owner_user_id = self
            .app
            .execution_leases
            .get(&leased_agent.lease_id)
            .map(|lease| lease.owner_user_id.clone())
            .ok_or_else(|| DaemonError::ExecutionLeaseNotFound {
                lease_id: leased_agent.lease_id.clone(),
            })?;
        // After a hot reload the store is new: the turn's run is the one the swap handed over, as
        // a process or as the leased agent's run.
        let ended = self
            .app
            .providers
            .get_latest_run_for_agent(backing_session_id, backing_agent_id)
            .or_else(|| handed_over_run(backing_session_id, backing_agent_id))
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "relaunch leased provider",
                message: format!(
                    "leased agent `{}` has no provider run to continue",
                    leased_agent.id
                ),
            })?;
        self.leased_launch_request(
            &leased_agent,
            owner_user_id,
            ended.mcp_servers().to_vec(),
            &ended.remote_extension_manifest().clone(),
            None,
            false,
        )
        .map(Some)
    }

    fn leased_launch_request(
        &self,
        leased_agent: &LeasedAgent,
        owner_user_id: String,
        mcp_servers: Vec<crate::mcp::CharioxMcpServerConfig>,
        remote_extension_manifest: &crate::extension::RemoteExtensionManifest,
        existing: Option<&crate::provider::RuntimeProviderRun>,
        existing_profile_matches: bool,
    ) -> Result<LaunchProviderRequest, DaemonError> {
        let skill_cache_root = self.leased_skill_cache_root(&leased_agent.id)?;
        let mut request = LaunchProviderRequest::new(
            &leased_agent.backing_session_id,
            &leased_agent.provider,
            &leased_agent.provider,
            &leased_agent.account_profile,
            leased_agent
                .model
                .clone()
                .unwrap_or_else(|| "default".to_string()),
        )
        .with_agent_id(&leased_agent.backing_agent_id)
        .with_skill_cache_root(skill_cache_root)
        .with_owner_user_id(owner_user_id)
        .with_working_directory(std::path::PathBuf::from(
            self.app
                .sessions
                .get_session(&leased_agent.backing_session_id)?
                .worktree_id(),
        ))
        .with_mcp_servers(mcp_servers);
        let mut mcp_servers = request.mcp_servers.clone();
        for name in remote_extension_manifest.home_proxy_mcp_server_names() {
            if !mcp_servers.iter().any(|server| server.name == name) {
                mcp_servers.push(crate::mcp::CharioxMcpServerConfig::streamable_http(
                    name,
                    "http://127.0.0.1/mcp",
                ));
            }
        }
        request = request
            .with_mcp_servers(mcp_servers)
            .with_remote_extension_manifest(remote_extension_manifest.clone());
        if let Some(execution_mode) = leased_agent.execution_mode {
            request = request.with_execution_mode(execution_mode);
        }
        if let Some(permission_level) = leased_agent.permission_level {
            request = request.with_permission_level(permission_level);
        }
        if leased_agent.effort.is_some() {
            request = request.with_variant(leased_agent.effort.clone());
        }
        if leased_agent.service_tier.is_some() {
            request = request.with_service_tier(leased_agent.service_tier.clone());
        }
        if let Some(run) = existing.filter(|_| existing_profile_matches) {
            request = request.with_resume_state(run.resume_state().clone());
            // Catalog refresh must keep the environment validated by ordinary Project setup.
            if let Some((home, path)) = run.preparation_environment() {
                request = request.with_preparation_environment(home, path);
            }
            if request.variant.is_none() {
                request = request.with_variant(run.variant().map(str::to_string));
            }
            if request.service_tier.is_none() {
                request = request.with_service_tier(run.service_tier().map(str::to_string));
            }
        } else if existing.is_none() {
            // A fresh lease resumes the authoritative home thread after archive.
            request = request.with_resume_state(
                self.app
                    .agents
                    .get_agent(&leased_agent.backing_agent_id)?
                    .provider_resume_state()
                    .clone(),
            );
        }
        let session = self
            .app
            .sessions
            .get_session(&leased_agent.backing_session_id)?;
        request = request.with_workspace_live_sync_mode(
            crate::provider::provider_workspace_live_sync_mode_for_session(
                &leased_agent.provider,
                self.app.config(),
                Some(&session),
            ),
        );
        Ok(request)
    }
}

#[cfg(unix)]
fn handed_over_run(
    session_id: &str,
    agent_id: &str,
) -> Option<crate::provider::RuntimeProviderRun> {
    crate::hot_reload::reserved_leased_run_for_agent(session_id, agent_id)
}

#[cfg(not(unix))]
fn handed_over_run(_: &str, _: &str) -> Option<crate::provider::RuntimeProviderRun> {
    None
}
