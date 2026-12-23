// SPDX-License-Identifier: AGPL-3.0-only

use std::{path::PathBuf, sync::Arc, time::Duration};

use chariox_relay::protocol::{ClientTarget, RelayKernelPresence};

use crate::agent::{AgentInstance, CreateAgentRequest, RemoteAgentBinding};
use crate::app::DaemonApp;
use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::transport::relay_client::{
    discover_paired_worker, send_peer_request_via_connected_relay_authorized,
    send_peer_request_via_temporary_connection_authorized, RelayClientState,
};
use crate::transport::relay_discovery;
use crate::transport::relay_peer::{
    RelayPeerRequest, RelayPeerResponse, MINIMUM_RELAY_PEER_RUNTIME_VERSION,
};

use super::remote_kernel_selection::{
    ensure_kernel_can_host_provider, kernel_presence_matches_ref,
    no_remote_kernel_available_message, select_remote_kernel, usable_kernel_refs_message,
};

mod cleanup;
mod lease_context;
mod slice_recovery;
use slice_recovery::SliceBindingRecovery;

const REMOTE_KERNEL_REF_DISCOVERY_ATTEMPTS: usize = 20;
const REMOTE_KERNEL_REF_DISCOVERY_RETRY_DELAY_MS: u64 = 250;

pub(crate) struct RemoteAgentBindingRefreshPlan {
    pub(crate) authorizer: Arc<dyn Fn() -> Result<(), DaemonError> + Send + Sync>,
    agent: AgentInstance,
    expected_binding: RemoteAgentBinding,
    config: DaemonConfig,
    relay_config: DaemonConfig,
    relay_override: Option<DaemonConfig>,
    relay_state: Arc<tokio::sync::RwLock<RelayClientState>>,
    provider_account_profiles: crate::account_profile::ProviderAccountProfileRegistry,
    slice_store: crate::slice::SliceStore,
    projected_kernels: Vec<RelayKernelPresence>,
    execution_mode: crate::provider::AgentExecutionMode,
    permission_level: crate::provider::AgentPermissionLevel,
    workspace_live_sync_mode: crate::config::WorkspaceLiveSyncMode,
    slice_recovery: Option<SliceBindingRecovery>,
}

pub(crate) async fn execute_remote_agent_binding_refresh(
    plan: RemoteAgentBindingRefreshPlan,
) -> Result<RemoteAgentBindingRefreshResult, DaemonError> {
    (plan.authorizer)()?;
    let old_binding = plan.expected_binding.clone();
    let old_worker_ref = old_binding.worker_kernel_id.clone();
    let mut discovery_config = plan.relay_config.clone();
    let hosted_shared_slice = plan
        .slice_recovery
        .as_ref()
        .is_some_and(|recovery| recovery.uses_connected_relay(&plan.config));
    let direct = if plan.slice_recovery.is_none() {
        discover_paired_worker(&plan.relay_config, &plan.relay_state, &old_worker_ref).await?
    } else {
        None
    };
    if hosted_shared_slice {
        let profile =
            discovery_config
                .cloud_relay
                .clone()
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "discover hosted slice worker",
                    message: "hosted shared slice requires a Cloud relay profile".to_string(),
                })?;
        let owner_kernel_ref = plan.config.daemon_id.clone();
        let worker_kernel_ref = old_worker_ref.clone();
        let token = crate::runtime::cloud_api_client::issue_cloud_slice_discovery_token(
            &profile,
            &owner_kernel_ref,
            &worker_kernel_ref,
        )
        .await?;
        discovery_config = relay_discovery::with_metadata_token(&discovery_config, token.token);
    } else if direct.is_none() {
        discovery_config =
            crate::runtime::cloud_api_client::relay_metadata_discovery_config(&discovery_config)
                .await?;
    }

    let machine_ref =
        crate::config::DaemonConfig::resolve_registered_machine_ref(&old_binding.worker_machine_id)
            .unwrap_or_else(|| old_binding.worker_machine_id.clone());
    let can_use_connected_inventory = discovery_config.relay_url == plan.config.relay_url
        && (discovery_config.relay_token == plan.config.relay_token || hosted_shared_slice);
    let select_worker = |kernels| match plan.slice_recovery.as_ref() {
        Some(recovery) => recovery.select(kernels, plan.agent.provider()),
        None => Ok(select_remote_kernel(
            slice_recovery::ordinary_machine_workers(&plan.slice_store, kernels),
            &machine_ref,
            plan.agent.provider(),
        )),
    };
    let worker_kernel = async {
        if let Some(worker) = direct {
            return ensure_kernel_can_host_provider(worker, &old_worker_ref, plan.agent.provider());
        }
        if can_use_connected_inventory {
            if let Some(worker) = select_worker(plan.projected_kernels.clone())? {
                return Ok(worker);
            }
        }
        let kernels =
            relay_discovery::list_live_kernels_for_machine(&discovery_config, &machine_ref).await?;
        let message =
            no_remote_kernel_available_message(&kernels, &machine_ref, plan.agent.provider());
        select_worker(kernels)?.ok_or_else(|| match plan.slice_recovery.as_ref() {
            Some(recovery) => recovery.unavailable(),
            None => DaemonError::NoRemoteKernelAvailable {
                machine_ref: machine_ref.clone(),
                provider: plan.agent.provider().to_string(),
                message,
            },
        })
    }
    .await?;
    let worker_worktree_id = plan
        .slice_recovery
        .as_ref()
        .map(SliceBindingRecovery::worktree_id)
        .or_else(|| {
            plan.agent
                .remote_execution()
                .and_then(|binding| binding.worker_worktree_id.clone())
        })
        .or_else(|| plan.agent.worktree_id().map(ToOwned::to_owned));
    let relay_config = plan.relay_config.clone();
    let use_connected_relay = hosted_shared_slice
        || plan
            .relay_state
            .read()
            .await
            .direct_worker(&worker_kernel.kernel_id)
            .is_some();
    remember_remote_worker_public_key_off_lock(&relay_config, &worker_kernel, &plan.relay_state)
        .await?;
    let target = ClientTarget {
        daemon_id: Some(worker_kernel.kernel_id.clone()),
        daemon_alias: None,
    };
    let (lease, relay_peer_protocol_version) = match send_remote_binding_request_off_lock(
        &relay_config,
        &plan.relay_state,
        target.clone(),
        RelayPeerRequest::CreateExecutionLease {
            home_kernel_id: plan.config.daemon_id.clone(),
            home_session_id: plan.agent.session_id().to_string(),
            home_agent_id: plan.agent.id().to_string(),
            home_agent_metaagent: plan.agent.is_metaagent(),
            owner_user_id: plan.agent.owner_user_id().to_string(),
        },
        use_connected_relay,
        plan.authorizer.as_ref(),
    )
    .await?
    {
        RelayPeerResponse::ExecutionLeaseCreated {
            lease,
            relay_peer_protocol_version,
        } => (lease, relay_peer_protocol_version),
        other => {
            return Err(DaemonError::LocalTransport {
                operation: "create remote execution lease",
                message: format!("unexpected peer response: {other:?}"),
            });
        }
    };
    if relay_peer_protocol_version < MINIMUM_RELAY_PEER_RUNTIME_VERSION {
        cleanup_remote_binding_setup_off_lock(
            &relay_config,
            &plan.relay_state,
            &target,
            &lease.id,
            None,
            use_connected_relay,
        )
        .await;
        return Err(DaemonError::LocalTransport {
            operation: "create remote execution lease",
            message: format!(
                "remote worker `{}` uses relay peer protocol {}, but this home kernel requires {}. Upgrade and restart the worker kernel, then retry the remote agent.",
                worker_kernel.kernel_id,
                relay_peer_protocol_version,
                MINIMUM_RELAY_PEER_RUNTIME_VERSION
            ),
        });
    }
    let lease_id = lease.id.clone();
    let mut materialized_account = None;
    if remote_binding_uses_account_materialization(plan.agent.provider()) {
        let materialization_target_kind = if plan.slice_recovery.is_some() {
            crate::account_profile::ProviderAccountMaterializationTargetKind::Slice
        } else {
            crate::account_profile::ProviderAccountMaterializationTargetKind::Worker
        };
        let materialization_target_ref = worker_kernel.kernel_id.clone();
        let account_owner_user_id =
            crate::account_profile::provider_account_authority_owner_user_id(
                &plan.config,
                plan.agent.owner_user_id(),
            );
        let source_profile = match plan.provider_account_profiles.get(
            &account_owner_user_id,
            plan.agent.provider(),
            plan.agent.provider_account_profile(),
        ) {
            Ok(profile) => profile,
            Err(error) => {
                cleanup_remote_binding_setup_off_lock(
                    &relay_config,
                    &plan.relay_state,
                    &target,
                    &lease_id,
                    None,
                    use_connected_relay,
                )
                .await;
                return Err(error);
            }
        };
        if let Some(installed) = installed_remote_account_metadata(
            &source_profile,
            materialization_target_kind,
            &materialization_target_ref,
            plan.agent.owner_user_id(),
        ) {
            materialized_account = Some(installed);
        } else {
            let mut account_materialization =
                match plan.provider_account_profiles.export_materialization(
                    &account_owner_user_id,
                    plan.agent.provider(),
                    plan.agent.provider_account_profile(),
                ) {
                    Ok(materialization) => materialization,
                    Err(error) => {
                        let _ = update_remote_binding_materialization_status(
                            &plan.provider_account_profiles,
                            &account_owner_user_id,
                            &plan.agent,
                            materialization_target_kind,
                            &materialization_target_ref,
                            crate::account_profile::ProviderAccountMaterializationState::Error,
                            Some("account materialization export failed"),
                        );
                        cleanup_remote_binding_setup_off_lock(
                            &relay_config,
                            &plan.relay_state,
                            &target,
                            &lease_id,
                            None,
                            use_connected_relay,
                        )
                        .await;
                        return Err(error);
                    }
                };
            account_materialization.profile.owner_user_id = plan.agent.owner_user_id().to_string();
            strip_worker_lease_credentials(
                materialization_target_kind,
                plan.agent.provider(),
                &mut account_materialization,
            );
            let expected_account = account_materialization.profile.clone();
            let credentialless = account_materialization.is_credentialless_opencode();
            match send_remote_binding_request_off_lock(
                &relay_config,
                &plan.relay_state,
                target.clone(),
                RelayPeerRequest::EnsureRemoteProviderAccount {
                    context: crate::transport::relay_peer::RemoteProviderAccountSyncContext {
                        home_kernel_id: plan.config.daemon_id.clone(),
                        home_session_id: plan.agent.session_id().to_string(),
                        home_agent_id: plan.agent.id().to_string(),
                        execution_lease_id: lease_id.clone(),
                    },
                    materialization: account_materialization,
                },
                use_connected_relay,
                plan.authorizer.as_ref(),
            )
            .await
            {
                Ok(response)
                    if remote_provider_account_confirmed(&response, &expected_account)
                        .is_some() =>
                {
                    let confirmed = remote_provider_account_confirmed(&response, &expected_account);
                    // The home's own record says "installed" only for the copy it made; a login the worker already held is asked about again.
                    if !credentialless
                        && confirmed.as_ref().is_some_and(|account| {
                            account.profile_id == expected_account.profile_id
                        })
                    {
                        if let Err(error) = update_remote_binding_materialization_status(
                        &plan.provider_account_profiles,
                        &account_owner_user_id,
                        &plan.agent,
                        materialization_target_kind,
                        &materialization_target_ref,
                        crate::account_profile::ProviderAccountMaterializationState::Materialized,
                        None,
                    ) {
                        cleanup_remote_binding_setup_off_lock(
                            &relay_config,
                            &plan.relay_state,
                            &target,
                            &lease_id,
                            None,
                            use_connected_relay,
                        )
                        .await;
                        return Err(error);
                    }
                    }
                    materialized_account = confirmed;
                }
                Ok(other) => {
                    let _ = update_remote_binding_materialization_status(
                        &plan.provider_account_profiles,
                        &account_owner_user_id,
                        &plan.agent,
                        materialization_target_kind,
                        &materialization_target_ref,
                        crate::account_profile::ProviderAccountMaterializationState::Error,
                        Some("worker rejected account materialization"),
                    );
                    cleanup_remote_binding_setup_off_lock(
                        &relay_config,
                        &plan.relay_state,
                        &target,
                        &lease_id,
                        None,
                        use_connected_relay,
                    )
                    .await;
                    return Err(DaemonError::LocalTransport {
                        operation: "materialize remote provider account",
                        message: format!("unexpected peer response: {other:?}"),
                    });
                }
                Err(error) => {
                    let _ = update_remote_binding_materialization_status(
                        &plan.provider_account_profiles,
                        &account_owner_user_id,
                        &plan.agent,
                        materialization_target_kind,
                        &materialization_target_ref,
                        crate::account_profile::ProviderAccountMaterializationState::Error,
                        Some("account materialization failed"),
                    );
                    cleanup_remote_binding_setup_off_lock(
                        &relay_config,
                        &plan.relay_state,
                        &target,
                        &lease_id,
                        None,
                        use_connected_relay,
                    )
                    .await;
                    return Err(error);
                }
            }
        }
    }

    let leased_agent = match send_remote_binding_request_off_lock(
        &relay_config,
        &plan.relay_state,
        target.clone(),
        RelayPeerRequest::SpawnLeasedAgent {
            lease_id: lease_id.clone(),
            provider: plan.agent.provider().to_string(),
            account_profile: worker_account_profile_for_spawn(
                plan.agent.provider_account_profile(),
                materialized_account.as_ref(),
            ),
            model: plan.agent.model().map(ToOwned::to_owned),
            effort: plan.agent.effort().map(ToOwned::to_owned),
            service_tier: plan.agent.service_tier().map(ToOwned::to_owned),
            service_tier_inherited: plan.agent.service_tier_inherited().then_some(true),
            execution_mode: Some(plan.execution_mode),
            permission_level: Some(plan.permission_level),
            workspace_live_sync_mode: Some(plan.workspace_live_sync_mode),
            worktree_id: worker_worktree_id.clone(),
            worktree_placement: None,
        },
        use_connected_relay,
        plan.authorizer.as_ref(),
    )
    .await
    {
        Ok(RelayPeerResponse::LeasedAgentSpawned { leased_agent }) => leased_agent,
        Ok(other) => {
            cleanup_remote_binding_setup_off_lock(
                &relay_config,
                &plan.relay_state,
                &target,
                &lease_id,
                None,
                use_connected_relay,
            )
            .await;
            return Err(DaemonError::LocalTransport {
                operation: "spawn remote leased agent",
                message: format!("unexpected peer response: {other:?}"),
            });
        }
        Err(error) => {
            cleanup_remote_binding_setup_off_lock(
                &relay_config,
                &plan.relay_state,
                &target,
                &lease_id,
                None,
                use_connected_relay,
            )
            .await;
            return Err(error);
        }
    };
    let leased_agent_id = leased_agent.id;
    let worker_model = leased_agent.model;
    let worker_effort = leased_agent.effort;
    let worker_service_tier = leased_agent.service_tier;
    let remote_execution = RemoteAgentBinding {
        worker_kernel_id: worker_kernel.kernel_id,
        worker_machine_id: worker_kernel.machine_id,
        execution_lease_id: lease_id.clone(),
        leased_agent_id: leased_agent_id.clone(),
        active_worker_provider_run_id: None,
        relay_url: plan
            .relay_override
            .as_ref()
            .and_then(|config| config.relay_url.clone()),
        relay_token: plan
            .relay_override
            .as_ref()
            .and_then(|config| config.relay_token.clone()),
        relay_peer_protocol_version: Some(relay_peer_protocol_version),
        worker_worktree_id,
    };
    Ok(RemoteAgentBindingRefreshResult {
        agent_id: plan.agent.id().to_string(),
        expected_binding: plan.expected_binding,
        remote_execution,
        worker_model,
        worker_effort,
        worker_service_tier,
        relay_config,
        relay_state: plan.relay_state,
        use_connected_relay,
        _slice_recovery: plan.slice_recovery,
    })
}

pub(crate) struct RemoteAgentBindingRefreshResult {
    agent_id: String,
    expected_binding: RemoteAgentBinding,
    pub(crate) remote_execution: RemoteAgentBinding,
    worker_model: Option<String>,
    worker_effort: Option<String>,
    worker_service_tier: Option<String>,
    relay_config: DaemonConfig,
    relay_state: Arc<tokio::sync::RwLock<RelayClientState>>,
    use_connected_relay: bool,
    _slice_recovery: Option<SliceBindingRecovery>,
}

#[derive(Clone, Copy)]
enum RemoteBindingContext<'a> {
    Fresh,
    Recreated,
    Move(&'a crate::agent_move::AgentMoveIdentity),
}

impl DaemonApp {
    pub(crate) async fn execute_remote_agent_binding_refresh(
        plan: RemoteAgentBindingRefreshPlan,
    ) -> Result<RemoteAgentBindingRefreshResult, DaemonError> {
        execute_remote_agent_binding_refresh(plan).await
    }

    pub(crate) async fn cleanup_remote_agent_binding_refresh(
        refresh: &RemoteAgentBindingRefreshResult,
    ) {
        cleanup_remote_agent_binding_refresh(refresh).await;
    }

    #[cfg(test)]
    pub(crate) fn remote_extension_manifest_for_agent(
        &self,
        agent: &AgentInstance,
    ) -> Result<crate::extension::RemoteExtensionManifest, DaemonError> {
        if agent.remote_execution().is_none() {
            return Ok(crate::extension::RemoteExtensionManifest::default());
        }
        self.extension_manifest_for_agent_move(agent)
    }

    pub(crate) fn extension_manifest_for_agent_move(
        &self,
        agent: &AgentInstance,
    ) -> Result<crate::extension::RemoteExtensionManifest, DaemonError> {
        let session = self.sessions.get_session(agent.session_id())?;
        let mut tools = Vec::new();

        let mcp_roots = app_mcp_registry_roots(session.workspace_id());
        let mcp_registry = crate::mcp::CharioxMcpRegistry::new(mcp_roots);
        for name in agent.mcp_grants() {
            let Some(config) = mcp_registry.get(&name)? else {
                return Err(DaemonError::LocalTransport {
                    operation: "remote extension manifest",
                    message: format!("MCP `{name}` is granted but is not installed on home"),
                });
            };
            tools.push(crate::extension::RemoteExtensionTool {
                kind: crate::extension::ExtensionKind::Mcp,
                name: name.clone(),
                tool_name: name,
                description: "Home-proxied MCP server".to_string(),
                input_schema: serde_json::json!({}),
                authority: crate::extension::ExtensionAuthority::Home,
                definition_origin: crate::extension::ExtensionDefinitionOrigin::Home,
                execution_location: crate::extension::ExtensionExecutionLocation::Home,
                safety: None,
                timeout_sec: config.tool_timeout_sec,
                version_hash: Some(config.definition_hash()?),
            });
        }

        let script_roots = app_script_registry_roots(session.workspace_id());
        let script_registry = crate::script::CharioxScriptRegistry::new(script_roots);
        for grant in agent.script_grants() {
            let Some(script) = script_registry.get(&grant.name)? else {
                return Err(DaemonError::LocalTransport {
                    operation: "remote extension manifest",
                    message: format!(
                        "script `{}` is granted but is not registered on home",
                        grant.name
                    ),
                });
            };
            tools.push(crate::extension::RemoteExtensionTool {
                kind: crate::extension::ExtensionKind::Script,
                name: grant.name,
                tool_name: script.name,
                description: script.description,
                input_schema: script.input_schema,
                authority: crate::extension::ExtensionAuthority::Home,
                definition_origin: crate::extension::ExtensionDefinitionOrigin::Home,
                execution_location: crate::extension::ExtensionExecutionLocation::Home,
                safety: None,
                timeout_sec: Some(
                    script
                        .timeout_sec
                        .unwrap_or(crate::script::DEFAULT_SCRIPT_EXECUTION_TIMEOUT_SEC),
                ),
                version_hash: Some(script.definition_hash),
            });
        }

        let connector_registry = crate::connector::CharioxConnectorRegistry::user()?;
        for grant in agent.connector_grants() {
            let Some(connector) = connector_registry.get(&grant.name)? else {
                return Err(DaemonError::LocalTransport {
                    operation: "remote extension manifest",
                    message: format!(
                        "connector `{}` is granted but is not registered on home",
                        grant.name
                    ),
                });
            };
            let max_safety = crate::connector::ConnectorSafety::parse(grant.max_safety.as_deref())?;
            let definition_hash = connector.definition_hash()?;
            for operation in connector.operations {
                if operation.safety > max_safety {
                    continue;
                }
                tools.push(crate::extension::RemoteExtensionTool {
                    kind: crate::extension::ExtensionKind::Connector,
                    name: connector.name.clone(),
                    tool_name: crate::connector::connector_tool_name(
                        &connector.name,
                        &operation.name,
                    ),
                    description: operation.description,
                    input_schema: operation.input_schema,
                    authority: crate::extension::ExtensionAuthority::Home,
                    definition_origin: crate::extension::ExtensionDefinitionOrigin::Home,
                    execution_location: crate::extension::ExtensionExecutionLocation::Home,
                    safety: Some(operation.safety.as_str().to_string()),
                    timeout_sec: Some(connector.timeout_ms / 1000),
                    version_hash: Some(definition_hash.clone()),
                });
            }
        }
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        {
            let occupied = tools.iter().map(|tool| tool.tool_name.clone()).collect();
            tools.extend(
                self.app_control_service()
                    .app_extension_tools_for_agent(agent, &occupied)
                    .map_err(|error| DaemonError::LocalTransport {
                        operation: "remote App tool catalog",
                        message: error.to_string(),
                    })?,
            );
            let off = self.app_control_service().turned_off_for(agent);
            tools.extend(
                crate::runtime::state::KernelRuntimeState::remote_app_view_tools(agent, &off),
            );
        }
        Ok(crate::extension::RemoteExtensionManifest {
            tools,
            room_browser_available: self.slices.environment_slice(agent.session_id()).is_some(),
        })
    }

    #[cfg(test)]
    pub(crate) fn required_remote_mcps_for_native_provider_launch(
        &self,
        agent: &AgentInstance,
    ) -> Result<Vec<crate::transport::relay_peer::RequiredRemoteMcp>, DaemonError> {
        // Home grants execute through the same home proxy in every client mode.
        // Worker-local definitions are admitted separately by RequiredRemoteMcp.
        if agent.remote_execution().is_some() {
            return Ok(Vec::new());
        }
        let mcp_grants = agent.mcp_grants();
        if mcp_grants.is_empty() {
            return Ok(Vec::new());
        }
        let session = self.sessions.get_session(agent.session_id())?;
        let registry =
            crate::mcp::CharioxMcpRegistry::new(app_mcp_registry_roots(session.workspace_id()));
        mcp_grants
            .iter()
            .map(|grant| {
                let config = registry
                    .get(grant)?
                    .ok_or_else(|| DaemonError::LocalTransport {
                        operation: "remote native provider capabilities",
                        message: format!("MCP `{grant}` is granted but is not installed"),
                    })?;
                Ok(crate::transport::relay_peer::RequiredRemoteMcp {
                    definition_hash: config.definition_hash()?,
                    config,
                })
            })
            .collect()
    }

    #[cfg(test)]
    #[allow(
        clippy::type_complexity,
        reason = "Keep the explicit remote_prompt_capabilities_for_agent state or return type at the existing boundary"
    )]
    pub(crate) fn remote_prompt_capabilities_for_agent(
        &self,
        agent: &AgentInstance,
    ) -> Result<
        (
            Vec<crate::transport::relay_peer::RequiredRemoteMcp>,
            crate::extension::RemoteExtensionManifest,
        ),
        DaemonError,
    > {
        let manifest = self.remote_extension_manifest_for_agent(agent)?;
        let native_provider_run = self
            .provider_run_projection
            .get_for_agent(agent.session_id(), agent.id())
            .is_some_and(|run| !run.client_interface().is_chariox());
        if native_provider_run {
            return Ok((
                self.required_remote_mcps_for_native_provider_launch(agent)?,
                manifest,
            ));
        }
        Ok((Vec::new(), manifest))
    }

    pub(crate) fn kernel_ref_is_local(&self, kernel_ref: &str) -> bool {
        let kernel_ref = kernel_ref.trim();
        !kernel_ref.is_empty() && self.config.daemon_id == kernel_ref
    }

    pub(crate) fn spawn_worker_agent(
        &mut self,
        mut request: CreateAgentRequest,
        kernel_ref: &str,
        authorize: &(dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> Result<AgentInstance, DaemonError> {
        authorize()?;
        let relay_override = self.slice_relay_config_for_kernel_ref(kernel_ref);
        let relay_config = relay_override
            .clone()
            .unwrap_or_else(|| self.config.clone());
        // Until a worker is chosen nothing exists over there: the caller may settle its obligation.
        let unplaced = |error: DaemonError| match error {
            error @ DaemonError::NoRemoteKernelAvailable { .. } => error,
            error => DaemonError::NoRemoteKernelAvailable {
                machine_ref: kernel_ref.to_string(),
                provider: request.provider.clone(),
                message: error.to_string(),
            },
        };
        let discovery_config = self
            .remote_worker_discovery_config(kernel_ref, relay_config.clone())
            .map_err(unplaced)?;
        let worker_kernel = self
            .select_remote_kernel_by_ref_with_config(
                kernel_ref,
                &request.provider,
                &discovery_config,
            )
            .map_err(unplaced)?;
        authorize()?;
        let worker_worktree_id =
            self.worker_worktree_id_for_kernel_ref(kernel_ref, request.worktree_id.clone());
        let worktree_placement = request.worktree_placement.clone();
        request.kernel_ref = None;
        request.worktree_id = None;
        request.worktree_placement = None;
        let session_store = self.session_state_store();
        let agent = {
            let mut sessions = session_store.write();
            self.agents.create_agent(request, &mut sessions)?
        };
        let remote_setup = self.bind_remote_agent_to_worker_authorized(
            &agent,
            &worker_kernel,
            worker_worktree_id,
            worktree_placement,
            relay_override,
            authorize,
            RemoteBindingContext::Fresh,
        );
        if remote_setup.is_err() {
            let mut sessions = session_store.write();
            let _ = self.agents.destroy_agent(agent.id(), &mut sessions);
            drop(sessions);
        }
        remote_setup
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_remote_agent_to_worker_authorized(
        &mut self,
        agent: &AgentInstance,
        worker_kernel: &RelayKernelPresence,
        worker_worktree_id: Option<String>,
        worktree_placement: Option<crate::agent::GitWorktreePlacement>,
        relay_override: Option<DaemonConfig>,
        authorize: &(dyn Fn() -> Result<(), DaemonError> + Send + Sync),
        context: RemoteBindingContext<'_>,
    ) -> Result<AgentInstance, DaemonError> {
        authorize()?;
        let worktree_id = worker_worktree_id.or_else(|| agent.worktree_id().map(ToOwned::to_owned));
        let relay_config = relay_override
            .clone()
            .unwrap_or_else(|| self.config.clone());
        let session = self.sessions().get_session(agent.session_id())?;
        let effective_config =
            self.agents
                .effective_execution_config(&session, agent, &self.sessions);
        let workspace_live_sync_mode =
            crate::provider::provider_workspace_live_sync_mode_for_session(
                agent.provider(),
                &self.config,
                Some(&session),
            );
        let target = ClientTarget {
            daemon_id: Some(worker_kernel.kernel_id.clone()),
            daemon_alias: None,
        };
        self.remember_remote_worker_public_key(&relay_config, worker_kernel)?;
        let state = self.relay_client_state();
        let use_connected_relay = self
            .hosted_shared_slice_uses_connected_relay(&worker_kernel.kernel_id)
            || self.block_on_relay_future(async {
                Ok(state
                    .read()
                    .await
                    .direct_worker(&worker_kernel.kernel_id)
                    .is_some())
            })?;
        let lease_request = match context {
            RemoteBindingContext::Move(identity) => RelayPeerRequest::AgentMove {
                request: crate::agent_move::peer::AgentMovePeerRequest::CreateLease {
                    identity: identity.clone(),
                    home_agent_metaagent: agent.is_metaagent(),
                },
            },
            _ => RelayPeerRequest::CreateExecutionLease {
                home_kernel_id: self.config.daemon_id.clone(),
                home_session_id: agent.session_id().to_string(),
                home_agent_id: agent.id().to_string(),
                home_agent_metaagent: agent.is_metaagent(),
                owner_user_id: agent.owner_user_id().to_string(),
            },
        };
        let (lease, relay_peer_protocol_version) = match self
            .send_remote_binding_request_authorized(
                &relay_config,
                target.clone(),
                lease_request,
                use_connected_relay,
                authorize,
            )? {
            RelayPeerResponse::ExecutionLeaseCreated {
                lease,
                relay_peer_protocol_version,
            }
            | RelayPeerResponse::AgentMove {
                response:
                    crate::agent_move::peer::AgentMovePeerResponse::LeaseCreated {
                        lease,
                        relay_peer_protocol_version,
                    },
            } => (lease, relay_peer_protocol_version),
            other => {
                return Err(DaemonError::LocalTransport {
                    operation: "create remote execution lease",
                    message: format!("unexpected peer response: {other:?}"),
                });
            }
        };
        let cleanup_remote_setup =
            |app: &mut DaemonApp,
             relay_config: &DaemonConfig,
             target: &ClientTarget,
             lease_id: &str,
             leased_agent_id: Option<&str>| {
                if let Some(leased_agent_id) = leased_agent_id {
                    let _ = app.send_remote_binding_request(
                        relay_config,
                        target.clone(),
                        RelayPeerRequest::DestroyLeasedAgent {
                            leased_agent_id: leased_agent_id.to_string(),
                        },
                        use_connected_relay,
                    );
                }
                let _ = app.send_remote_binding_request(
                    relay_config,
                    target.clone(),
                    RelayPeerRequest::DestroyExecutionLease {
                        lease_id: lease_id.to_string(),
                    },
                    use_connected_relay,
                );
            };
        if relay_peer_protocol_version < MINIMUM_RELAY_PEER_RUNTIME_VERSION {
            cleanup_remote_setup(self, &relay_config, &target, &lease.id, None);
            return Err(DaemonError::LocalTransport {
                operation: "create remote execution lease",
                message: format!(
                    "remote worker `{}` uses relay peer protocol {}, but this home kernel requires {}. Upgrade and restart the worker kernel, then retry the remote agent.",
                    worker_kernel.kernel_id,
                    relay_peer_protocol_version,
                    MINIMUM_RELAY_PEER_RUNTIME_VERSION
                ),
            });
        }
        if let Err(error) = authorize() {
            cleanup_remote_setup(self, &relay_config, &target, &lease.id, None);
            return Err(error);
        }
        let mut materialized_account = None;
        if remote_binding_uses_account_materialization(agent.provider()) {
            let materialization_target_kind =
                self.remote_account_materialization_target_kind(&worker_kernel.kernel_id);
            let materialization_target_ref = worker_kernel.kernel_id.clone();
            let account_owner_user_id =
                crate::account_profile::provider_account_authority_owner_user_id(
                    &self.config,
                    agent.owner_user_id(),
                );
            let source_profile = match self.provider_account_profiles.get(
                &account_owner_user_id,
                agent.provider(),
                agent.provider_account_profile(),
            ) {
                Ok(profile) => profile,
                Err(error) => {
                    cleanup_remote_setup(self, &relay_config, &target, &lease.id, None);
                    return Err(error);
                }
            };
            if let Some(installed) = installed_remote_account_metadata(
                &source_profile,
                materialization_target_kind,
                &materialization_target_ref,
                agent.owner_user_id(),
            ) {
                materialized_account = Some(installed);
            } else {
                let mut account_materialization = match self
                    .provider_account_profiles
                    .export_materialization(
                        &account_owner_user_id,
                        agent.provider(),
                        agent.provider_account_profile(),
                    ) {
                    Ok(materialization) => materialization,
                    Err(error) => {
                        let _ = self.provider_account_profiles.update_materialization_status(
                                &account_owner_user_id,
                                agent.provider(),
                                agent.provider_account_profile(),
                                crate::account_profile::ProviderAccountMaterializationStatus {
                                    target_kind: materialization_target_kind,
                                    target_ref: materialization_target_ref.clone(),
                                    state: crate::account_profile::ProviderAccountMaterializationState::Error,
                                    observed_at_ms: crate::session::unix_epoch_ms(),
                                    last_error: Some(
                                        "account materialization export failed".to_string(),
                                    ),
                                },
                            );
                        cleanup_remote_setup(self, &relay_config, &target, &lease.id, None);
                        return Err(error);
                    }
                };
                // The home registry aliases the configured Cloud owner to `local`.
                // The worker lease remains scoped to the runtime owner identity, so
                // stamp that identity on the encrypted replica envelope.
                account_materialization.profile.owner_user_id = agent.owner_user_id().to_string();
                strip_worker_lease_credentials(
                    materialization_target_kind,
                    agent.provider(),
                    &mut account_materialization,
                );
                let expected_account = account_materialization.profile.clone();
                let credentialless = account_materialization.is_credentialless_opencode();
                match self.send_remote_binding_request_authorized(
                    &relay_config,
                    target.clone(),
                    RelayPeerRequest::EnsureRemoteProviderAccount {
                        context: crate::transport::relay_peer::RemoteProviderAccountSyncContext {
                            home_kernel_id: self.config.daemon_id.clone(),
                            home_session_id: agent.session_id().to_string(),
                            home_agent_id: agent.id().to_string(),
                            execution_lease_id: lease.id.clone(),
                        },
                        materialization: account_materialization,
                    },
                    use_connected_relay,
                    authorize,
                ) {
                    Ok(response)
                        if remote_provider_account_confirmed(&response, &expected_account)
                            .is_some() =>
                    {
                        let confirmed =
                            remote_provider_account_confirmed(&response, &expected_account);
                        if !credentialless
                            && confirmed.as_ref().is_some_and(|account| {
                                account.profile_id == expected_account.profile_id
                            })
                        {
                            if let Err(error) = self
                            .provider_account_profiles
                            .update_materialization_status(
                                &account_owner_user_id,
                                agent.provider(),
                                agent.provider_account_profile(),
                                crate::account_profile::ProviderAccountMaterializationStatus {
                                    target_kind: materialization_target_kind,
                                    target_ref: materialization_target_ref.clone(),
                                    state: crate::account_profile::ProviderAccountMaterializationState::Materialized,
                                    observed_at_ms: crate::session::unix_epoch_ms(),
                                    last_error: None,
                                },
                            )
                        {
                            cleanup_remote_setup(self, &relay_config, &target, &lease.id, None);
                            return Err(error);
                        }
                        }
                        materialized_account = confirmed;
                    }
                    Ok(other) => {
                        let _ = self.provider_account_profiles.update_materialization_status(
                            &account_owner_user_id,
                            agent.provider(),
                            agent.provider_account_profile(),
                            crate::account_profile::ProviderAccountMaterializationStatus {
                                target_kind: materialization_target_kind,
                                target_ref: materialization_target_ref.clone(),
                                state:
                                    crate::account_profile::ProviderAccountMaterializationState::Error,
                                observed_at_ms: crate::session::unix_epoch_ms(),
                                last_error: Some(
                                    "worker rejected account materialization".to_string(),
                                ),
                            },
                        );
                        cleanup_remote_setup(self, &relay_config, &target, &lease.id, None);
                        return Err(DaemonError::LocalTransport {
                            operation: "materialize remote provider account",
                            message: format!("unexpected peer response: {other:?}"),
                        });
                    }
                    Err(error) => {
                        let _ = self.provider_account_profiles.update_materialization_status(
                            &account_owner_user_id,
                            agent.provider(),
                            agent.provider_account_profile(),
                            crate::account_profile::ProviderAccountMaterializationStatus {
                                target_kind: materialization_target_kind,
                                target_ref: materialization_target_ref,
                                state:
                                    crate::account_profile::ProviderAccountMaterializationState::Error,
                                observed_at_ms: crate::session::unix_epoch_ms(),
                                last_error: Some("account materialization failed".to_string()),
                            },
                        );
                        cleanup_remote_setup(self, &relay_config, &target, &lease.id, None);
                        return Err(error);
                    }
                }
            }
        }
        let leased_agent = match self.send_remote_binding_request_authorized(
            &relay_config,
            target.clone(),
            RelayPeerRequest::SpawnLeasedAgent {
                lease_id: lease.id.clone(),
                provider: agent.provider().to_string(),
                account_profile: worker_account_profile_for_spawn(
                    agent.provider_account_profile(),
                    materialized_account.as_ref(),
                ),
                model: agent.model().map(ToOwned::to_owned),
                effort: agent.effort().map(ToOwned::to_owned),
                service_tier: agent.service_tier().map(ToOwned::to_owned),
                service_tier_inherited: agent.service_tier_inherited().then_some(true),
                execution_mode: Some(effective_config.mode),
                permission_level: Some(effective_config.permission_level),
                workspace_live_sync_mode: Some(workspace_live_sync_mode),
                worktree_id: worktree_id.clone(),
                worktree_placement,
            },
            use_connected_relay,
            authorize,
        ) {
            Ok(RelayPeerResponse::LeasedAgentSpawned { leased_agent }) => leased_agent,
            Ok(other) => {
                cleanup_remote_setup(self, &relay_config, &target, &lease.id, None);
                return Err(DaemonError::LocalTransport {
                    operation: "spawn remote leased agent",
                    message: format!("unexpected peer response: {other:?}"),
                });
            }
            Err(error) => {
                cleanup_remote_setup(self, &relay_config, &target, &lease.id, None);
                return Err(error);
            }
        };
        if let Err(error) = authorize() {
            cleanup_remote_setup(
                self,
                &relay_config,
                &target,
                &lease.id,
                Some(&leased_agent.id),
            );
            return Err(error);
        }
        let (worker_model, worker_effort, worker_service_tier) = (
            leased_agent.model.clone(),
            leased_agent.effort.clone(),
            leased_agent.service_tier.clone(),
        );
        let leased_agent_id = leased_agent.id.clone();
        let lease_id = lease.id.clone();
        let remote_execution = RemoteAgentBinding {
            worker_kernel_id: worker_kernel.kernel_id.clone(),
            worker_machine_id: worker_kernel.machine_id.clone(),
            execution_lease_id: lease.id,
            leased_agent_id: leased_agent.id,
            active_worker_provider_run_id: None,
            relay_url: relay_override
                .as_ref()
                .and_then(|config| config.relay_url.clone()),
            relay_token: relay_override
                .as_ref()
                .and_then(|config| config.relay_token.clone()),
            relay_peer_protocol_version: Some(relay_peer_protocol_version),
            // The agent runs in the checkout the worker created, not the folder it started from.
            worker_worktree_id: leased_agent.created_worktree_id.or(worktree_id),
        };
        let bound_result = if matches!(context, RemoteBindingContext::Recreated) {
            self.commit_recreated_remote_execution(agent, remote_execution)
        } else {
            self.agents
                .bind_remote_execution(agent.id(), remote_execution)
        }
        .and_then(|bound| {
            self.commit_worker_model_selection(
                bound,
                worker_model,
                worker_effort,
                worker_service_tier,
            )
        });
        let bound = match bound_result {
            Ok(bound) => bound,
            Err(error) => {
                cleanup_remote_setup(
                    self,
                    &relay_config,
                    &target,
                    &lease_id,
                    Some(&leased_agent_id),
                );
                return Err(error);
            }
        };
        Ok(bound)
    }

    fn commit_worker_model_selection(
        &mut self,
        bound: AgentInstance,
        worker_model: Option<String>,
        worker_effort: Option<String>,
        worker_service_tier: Option<String>,
    ) -> Result<AgentInstance, DaemonError> {
        if (bound.model(), bound.effort(), bound.service_tier())
            == (
                worker_model.as_deref(),
                worker_effort.as_deref(),
                worker_service_tier.as_deref(),
            )
        {
            return Ok(bound);
        }
        self.agents.set_worker_model_selection(
            bound.id(),
            worker_model,
            worker_effort,
            worker_service_tier,
        )
    }

    pub(crate) fn prepare_remote_agent_binding_refresh(
        &self,
        agent_id: &str,
        expected_binding: &RemoteAgentBinding,
    ) -> Result<RemoteAgentBindingRefreshPlan, DaemonError> {
        let agent = self.agents.get_agent(agent_id)?;
        let Some(current_binding) = agent.remote_execution().cloned() else {
            return Err(DaemonError::LocalTransport {
                operation: "refresh remote agent binding",
                message: format!("agent `{agent_id}` is not remote-backed"),
            });
        };
        if &current_binding != expected_binding {
            return Err(DaemonError::LocalTransport {
                operation: "refresh remote agent binding",
                message: format!("agent `{agent_id}` remote binding changed before refresh"),
            });
        }
        let session = self.sessions.get_session(agent.session_id())?;
        let effective_config =
            self.agents
                .effective_execution_config(&session, &agent, &self.sessions);
        let workspace_live_sync_mode =
            crate::provider::provider_workspace_live_sync_mode_for_session(
                agent.provider(),
                &self.config,
                Some(&session),
            );
        let relay_config = self.relay_config_for_remote_execution(&current_binding);
        let uses_remote_execution_relay =
            current_binding.relay_url.is_some() && current_binding.relay_token.is_some();
        let (_, projected_kernels) = self.remote_relay_inventory_projection_store().snapshot();
        let slice_recovery =
            SliceBindingRecovery::admit(&self.slices, &current_binding, agent.session_id(), None)?;
        Ok(RemoteAgentBindingRefreshPlan {
            authorizer: Arc::new(|| Ok(())),
            agent,
            expected_binding: current_binding.clone(),
            config: self.config.clone(),
            relay_override: uses_remote_execution_relay.then_some(relay_config.clone()),
            relay_config,
            relay_state: self.relay_client_state(),
            provider_account_profiles: self.provider_account_profiles.clone(),
            slice_store: self.slices.clone(),
            projected_kernels,
            execution_mode: effective_config.mode,
            permission_level: effective_config.permission_level,
            workspace_live_sync_mode,
            slice_recovery,
        })
    }

    pub(crate) fn commit_remote_agent_binding_refresh(
        &mut self,
        refresh: &RemoteAgentBindingRefreshResult,
    ) -> (Result<AgentInstance, DaemonError>, bool) {
        let agent = self
            .agents
            .get_agent(&refresh.agent_id)
            .map_err(|error| (error, false));
        let agent = match agent {
            Ok(agent) => agent,
            Err((error, committed)) => return (Err(error), committed),
        };
        if agent.remote_execution() != Some(&refresh.expected_binding) {
            return (
                Err(DaemonError::LocalTransport {
                    operation: "refresh remote agent binding",
                    message: format!(
                        "agent `{}` remote binding changed while refresh was in flight",
                        refresh.agent_id
                    ),
                }),
                false,
            );
        }
        let rebound = match self
            .commit_recreated_remote_execution(&agent, refresh.remote_execution.clone())
        {
            Ok(rebound) => rebound,
            Err(error) => return (Err(error), false),
        };
        let rebound = match self.commit_worker_model_selection(
            rebound,
            refresh.worker_model.clone(),
            refresh.worker_effort.clone(),
            refresh.worker_service_tier.clone(),
        ) {
            Ok(rebound) => rebound,
            Err(error) => return (Err(error), true),
        };
        if let Err(error) = self.durable_state_store().append_event(
            "agent.updated",
            Some(rebound.id().to_string()),
            serde_json::json!({
                "agent": &rebound,
                "source": "remote_agent_binding_refreshed",
            }),
        ) {
            return (Err(error), true);
        }
        if let Ok(session) = self.sessions.get_session(rebound.session_id()) {
            self.update_session_projection(session);
        }
        (Ok(rebound), true)
    }

    pub(crate) fn refresh_remote_agent_binding_authorized(
        &mut self,
        agent_id: &str,
        authorize: &(dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> Result<AgentInstance, DaemonError> {
        authorize()?;
        let agent = self.agents.get_agent(agent_id)?;
        let Some(remote_execution) = agent.remote_execution().cloned() else {
            return Err(DaemonError::LocalTransport {
                operation: "refresh remote agent binding",
                message: format!("agent `{agent_id}` is not remote-backed"),
            });
        };
        let slice_recovery =
            SliceBindingRecovery::admit(&self.slices, &remote_execution, agent.session_id(), None)?;
        let relay_config = self.relay_config_for_remote_execution(&remote_execution);
        let discovery_config = self.remote_worker_discovery_config(
            &remote_execution.worker_kernel_id,
            relay_config.clone(),
        )?;
        let uses_remote_execution_relay =
            remote_execution.relay_url.is_some() && remote_execution.relay_token.is_some();
        let state = self.relay_client_state();
        let direct = self.block_on_relay_future(async {
            Ok(state
                .read()
                .await
                .direct_worker(&remote_execution.worker_kernel_id))
        })?;
        let worker_kernel = match (slice_recovery.as_ref(), direct) {
            (Some(recovery), _) => recovery.require_worker(
                self.select_remote_kernel_by_ref_with_config(
                    &remote_execution.worker_kernel_id,
                    agent.provider(),
                    &discovery_config,
                )?,
                agent.provider(),
            )?,
            (None, Some(worker)) => ensure_kernel_can_host_provider(
                worker,
                &remote_execution.worker_kernel_id,
                agent.provider(),
            )?,
            (None, None) => self.select_remote_kernel_for_machine_with_config(
                &remote_execution.worker_machine_id,
                agent.provider(),
                &discovery_config,
            )?,
        };
        let worker_worktree_id = self
            .worker_worktree_id_for_rebound_worker(
                &worker_kernel.kernel_id,
                &worker_kernel.machine_id,
            )
            .or_else(|| remote_execution.worker_worktree_id.clone());
        authorize()?;
        let rebound = self.bind_remote_agent_to_worker_authorized(
            &agent,
            &worker_kernel,
            worker_worktree_id,
            None,
            uses_remote_execution_relay.then_some(relay_config),
            authorize,
            RemoteBindingContext::Recreated,
        )?;
        self.durable_state_store().append_event(
            "agent.updated",
            Some(rebound.id().to_string()),
            serde_json::json!({
                "agent": &rebound,
                "source": "remote_agent_binding_refreshed",
            }),
        )?;
        if let Ok(session) = self.sessions.get_session(rebound.session_id()) {
            self.update_session_projection(session);
        }
        Ok(rebound)
    }

    #[cfg(test)]
    pub(crate) fn refresh_remote_agent_binding_to_worker_kernel(
        &mut self,
        agent_id: &str,
        worker_kernel: &RelayKernelPresence,
    ) -> Result<AgentInstance, DaemonError> {
        self.refresh_remote_agent_binding_to_worker_kernel_with_operation(
            agent_id,
            worker_kernel,
            None,
        )
    }

    pub(crate) fn refresh_remote_agent_binding_to_worker_kernel_with_operation(
        &mut self,
        agent_id: &str,
        worker_kernel: &RelayKernelPresence,
        operation: Option<&crate::slice::SliceOperationGuard>,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self.agents.get_agent(agent_id)?;
        let Some(remote_execution) = agent.remote_execution().cloned() else {
            return Err(DaemonError::LocalTransport {
                operation: "refresh remote agent binding",
                message: format!("agent `{agent_id}` is not remote-backed"),
            });
        };
        let slice_recovery = SliceBindingRecovery::admit(
            &self.slices,
            &remote_execution,
            agent.session_id(),
            operation,
        )?;
        if let Some(recovery) = slice_recovery.as_ref() {
            recovery.require_worker(worker_kernel.clone(), agent.provider())?;
        }
        let relay_config = self.relay_config_for_remote_execution(&remote_execution);
        let uses_remote_execution_relay =
            remote_execution.relay_url.is_some() && remote_execution.relay_token.is_some();
        let worker_worktree_id = self
            .worker_worktree_id_for_rebound_worker(
                &worker_kernel.kernel_id,
                &worker_kernel.machine_id,
            )
            .or_else(|| remote_execution.worker_worktree_id.clone());
        let rebound = self.bind_remote_agent_to_worker_authorized(
            &agent,
            worker_kernel,
            worker_worktree_id,
            None,
            uses_remote_execution_relay.then_some(relay_config),
            &|| Ok(()),
            RemoteBindingContext::Recreated,
        )?;
        self.durable_state_store().append_event(
            "agent.updated",
            Some(rebound.id().to_string()),
            serde_json::json!({
                "agent": &rebound,
                "source": "remote_agent_binding_refreshed",
            }),
        )?;
        if let Ok(session) = self.sessions.get_session(rebound.session_id()) {
            self.update_session_projection(session);
        }
        Ok(rebound)
    }

    pub(crate) fn destroy_remote_execution_binding(
        &self,
        remote_execution: &RemoteAgentBinding,
        authorize: &(dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> Result<(), DaemonError> {
        authorize()?;
        let plan = self.prepare_remote_execution_cleanup(remote_execution);
        let result = self.block_on_relay_future(async { Ok(plan.execute(authorize).await) })?;
        self.commit_remote_execution_cleanup(result)
    }

    fn select_remote_kernel_for_machine_with_config(
        &self,
        machine_ref: &str,
        provider: &str,
        relay_config: &DaemonConfig,
    ) -> Result<RelayKernelPresence, DaemonError> {
        let machine_ref = crate::config::DaemonConfig::resolve_registered_machine_ref(machine_ref)
            .unwrap_or_else(|| machine_ref.to_string());
        if self.can_use_connected_relay_inventory(&machine_ref, relay_config) {
            let (_, projected_kernels) = self.remote_relay_inventory_projection_store().snapshot();
            if let Some(kernel) = select_remote_kernel(
                slice_recovery::ordinary_machine_workers(&self.slices, projected_kernels),
                &machine_ref,
                provider,
            ) {
                return Ok(kernel);
            }
        }
        let kernels = self.block_on_relay_future(
            relay_discovery::list_live_kernels_for_machine(relay_config, &machine_ref),
        )?;
        let kernels = slice_recovery::ordinary_machine_workers(&self.slices, kernels);
        let message = no_remote_kernel_available_message(&kernels, &machine_ref, provider);
        select_remote_kernel(kernels, &machine_ref, provider).ok_or_else(|| {
            DaemonError::NoRemoteKernelAvailable {
                machine_ref,
                provider: provider.to_string(),
                message,
            }
        })
    }

    fn select_remote_kernel_by_ref_with_config(
        &self,
        kernel_ref: &str,
        provider: &str,
        relay_config: &DaemonConfig,
    ) -> Result<RelayKernelPresence, DaemonError> {
        let kernel_ref = kernel_ref.trim();
        let expected_slice_worker =
            slice_recovery::recorded_slice_worker_id(&self.slices, kernel_ref)?;
        if expected_slice_worker.is_none() {
            let state = self.relay_client_state();
            if let Some(worker) = self
                .block_on_relay_future(async { Ok(state.read().await.direct_worker(kernel_ref)) })?
            {
                return ensure_kernel_can_host_provider(worker, kernel_ref, provider);
            }
        }
        if self.can_use_connected_relay_inventory(kernel_ref, relay_config) {
            let (_, projected_kernels) = self.remote_relay_inventory_projection_store().snapshot();
            if let Some(kernel) =
                projected_kernels
                    .iter()
                    .find(|kernel| match expected_slice_worker.as_deref() {
                        Some(expected) => kernel.kernel_id == expected,
                        None => kernel_presence_matches_ref(kernel, kernel_ref),
                    })
            {
                return ensure_kernel_can_host_provider(kernel.clone(), kernel_ref, provider);
            }
            // A machine name, as the machine and kernel pickers show it.
            if expected_slice_worker.is_none() {
                if let Some(kernel) = select_remote_kernel(
                    slice_recovery::ordinary_machine_workers(&self.slices, projected_kernels),
                    kernel_ref,
                    provider,
                ) {
                    return Ok(kernel);
                }
            }
        }
        // The relay resolves a machine name too, also before this kernel's own
        // inventory has synced; a refusal is final and needs no waiting.
        if expected_slice_worker.is_none() {
            match self.block_on_relay_future(relay_discovery::list_live_kernels_for_machine(
                relay_config,
                kernel_ref,
            )) {
                Ok(kernels) => {
                    if let Some(kernel) = select_remote_kernel(
                        slice_recovery::ordinary_machine_workers(&self.slices, kernels),
                        kernel_ref,
                        provider,
                    ) {
                        return Ok(kernel);
                    }
                }
                Err(error) if relay_discovery::is_admission_refusal(&error) => {
                    return Err(self.kernel_ref_not_available(
                        kernel_ref,
                        provider,
                        &error,
                        Vec::new(),
                    ));
                }
                Err(_) => {}
            }
        }
        let mut last_error = None;
        for attempt in 0..REMOTE_KERNEL_REF_DISCOVERY_ATTEMPTS {
            match self.block_on_relay_future(relay_discovery::get_live_kernel(
                relay_config,
                expected_slice_worker.as_deref().unwrap_or(kernel_ref),
            )) {
                Ok(kernel) => {
                    let kernel = slice_recovery::require_selected_slice_worker(
                        expected_slice_worker.as_deref(),
                        kernel,
                    )?;
                    return ensure_kernel_can_host_provider(kernel, kernel_ref, provider);
                }
                Err(error) => {
                    let refused = relay_discovery::is_admission_refusal(&error);
                    last_error = Some(error);
                    if refused {
                        break;
                    }
                    if attempt + 1 < REMOTE_KERNEL_REF_DISCOVERY_ATTEMPTS {
                        std::thread::sleep(Duration::from_millis(
                            REMOTE_KERNEL_REF_DISCOVERY_RETRY_DELAY_MS,
                        ));
                    }
                }
            }
        }
        let error = last_error.unwrap_or_else(|| DaemonError::LocalTransport {
            operation: "select remote kernel",
            message: format!("kernel `{kernel_ref}` did not appear"),
        });
        let machines = if relay_discovery::is_admission_refusal(&error) {
            Vec::new()
        } else {
            self.block_on_relay_future(relay_discovery::list_live_machines(relay_config))
                .unwrap_or_default()
        };
        Err(self.kernel_ref_not_available(kernel_ref, provider, &error, machines))
    }

    fn kernel_ref_not_available(
        &self,
        kernel_ref: &str,
        provider: &str,
        error: &DaemonError,
        live_machines: Vec<chariox_relay::protocol::RelayMachinePresence>,
    ) -> DaemonError {
        let (_, projected_kernels) = self.remote_relay_inventory_projection_store().snapshot();
        DaemonError::NoRemoteKernelAvailable {
            machine_ref: kernel_ref.to_string(),
            provider: provider.to_string(),
            message: format!(
                "{error}; {}",
                usable_kernel_refs_message(&projected_kernels, &live_machines, provider)
            ),
        }
    }

    fn can_use_connected_relay_inventory(
        &self,
        kernel_or_machine_ref: &str,
        relay_config: &DaemonConfig,
    ) -> bool {
        let current = self.config_projection.snapshot();
        relay_config.relay_url == current.relay_url
            && (relay_config.relay_token == current.relay_token
                || self.hosted_shared_slice_uses_connected_relay(kernel_or_machine_ref))
    }

    fn slice_relay_config_for_kernel_ref(&self, kernel_ref: &str) -> Option<DaemonConfig> {
        let slice = self.resolve_slice_by_connected_worker_ref(kernel_ref)?;
        self.config.slice_relay_override(&slice)
    }

    fn hosted_shared_slice_uses_connected_relay(&self, kernel_ref: &str) -> bool {
        self.resolve_slice_by_connected_worker_ref(kernel_ref)
            .and_then(|slice| slice.relay_endpoint)
            .is_some_and(|endpoint| {
                !endpoint.private && self.config.relay_url_uses_cloud_profile(&endpoint.url)
            })
    }

    fn resolve_slice_by_connected_worker_ref(
        &self,
        worker_ref: &str,
    ) -> Option<crate::slice::SliceRecord> {
        self.slices
            .resolve_by_worker_kernel_ref(worker_ref)
            .or_else(|| {
                let (_, projected_kernels) =
                    self.remote_relay_inventory_projection_store().snapshot();
                let worker = projected_kernels
                    .iter()
                    .find(|kernel| kernel_presence_matches_ref(kernel, worker_ref))?;
                let slice = [
                    worker.kernel_alias.as_deref(),
                    worker.relay_alias.as_deref(),
                    worker.machine_alias.as_deref(),
                    Some(worker.machine_id.as_str()),
                ]
                .into_iter()
                .flatten()
                .find_map(|candidate| self.slices.resolve_by_worker_kernel_ref(candidate));
                slice
            })
    }

    fn remote_account_materialization_target_kind(
        &self,
        kernel_ref: &str,
    ) -> crate::account_profile::ProviderAccountMaterializationTargetKind {
        if self
            .resolve_slice_by_connected_worker_ref(kernel_ref)
            .is_some()
        {
            crate::account_profile::ProviderAccountMaterializationTargetKind::Slice
        } else {
            crate::account_profile::ProviderAccountMaterializationTargetKind::Worker
        }
    }

    fn remote_worker_discovery_config(
        &self,
        kernel_ref: &str,
        config: DaemonConfig,
    ) -> Result<DaemonConfig, DaemonError> {
        if !self.hosted_shared_slice_uses_connected_relay(kernel_ref) {
            let state = self.relay_client_state();
            let ordinary =
                slice_recovery::recorded_slice_worker_id(&self.slices, kernel_ref)?.is_none();
            return self.block_on_relay_future(async move {
                if ordinary
                    && discover_paired_worker(&config, &state, kernel_ref)
                        .await?
                        .is_some()
                {
                    return Ok(config);
                }
                crate::runtime::cloud_api_client::relay_metadata_discovery_config(&config).await
            });
        }
        let profile = config
            .cloud_relay
            .clone()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "discover hosted slice worker",
                message: "hosted shared slice requires a Cloud relay profile".to_string(),
            })?;
        let owner_kernel_ref = self.config.daemon_id.clone();
        let worker_kernel_ref = kernel_ref.to_string();
        let token = self.block_on_relay_future(async move {
            crate::runtime::cloud_api_client::issue_cloud_slice_discovery_token(
                &profile,
                &owner_kernel_ref,
                &worker_kernel_ref,
            )
            .await
        })?;
        Ok(relay_discovery::with_metadata_token(&config, token.token))
    }

    fn send_remote_binding_request(
        &self,
        relay_config: &DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
        use_connected_relay: bool,
    ) -> Result<RelayPeerResponse, DaemonError> {
        self.send_remote_binding_request_authorized(
            relay_config,
            target,
            request,
            use_connected_relay,
            &|| Ok(()),
        )
    }

    fn send_remote_binding_request_authorized(
        &self,
        relay_config: &DaemonConfig,
        target: ClientTarget,
        request: RelayPeerRequest,
        use_connected_relay: bool,
        authorize: &(dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> Result<RelayPeerResponse, DaemonError> {
        let timeout = Duration::from_millis(relay_config.relay_request_timeout_ms);
        if use_connected_relay {
            let relay_state = self.relay_client_state();
            self.block_on_relay_future(send_peer_request_via_connected_relay_authorized(
                relay_config,
                &relay_state,
                target,
                request,
                timeout,
                authorize,
            ))
        } else {
            self.block_on_relay_future(send_peer_request_via_temporary_connection_authorized(
                relay_config,
                target,
                request,
                timeout,
                authorize,
            ))
        }
    }

    fn worker_worktree_id_for_kernel_ref(
        &self,
        kernel_ref: &str,
        requested_worktree_id: Option<String>,
    ) -> Option<String> {
        self.resolve_slice_by_connected_worker_ref(kernel_ref)
            .map(|slice| {
                slice
                    .development_publication
                    .map(|publication| publication.primary_repository_path)
                    .unwrap_or_else(|| "/workspace".to_string())
            })
            .or(requested_worktree_id)
    }

    fn worker_worktree_id_for_rebound_worker(
        &self,
        worker_kernel_id: &str,
        worker_machine_id: &str,
    ) -> Option<String> {
        self.worker_worktree_id_for_kernel_ref(worker_kernel_id, None)
            .or_else(|| self.worker_worktree_id_for_kernel_ref(worker_machine_id, None))
    }

    pub(crate) fn relay_config_for_remote_execution(
        &self,
        remote_execution: &RemoteAgentBinding,
    ) -> DaemonConfig {
        let mut config = self.config.clone();
        if let (Some(relay_url), Some(relay_token)) = (
            remote_execution.relay_url.clone(),
            remote_execution.relay_token.clone(),
        ) {
            config.apply_remote_relay_override(relay_url, relay_token);
        }
        config
    }

    pub(crate) fn ensure_remote_agent_binding_protocol(
        &self,
        remote_execution: &RemoteAgentBinding,
    ) -> Result<(), DaemonError> {
        if remote_execution.relay_peer_protocol_compatible() {
            return Ok(());
        }
        Err(DaemonError::LocalTransport {
            operation: "dispatch remote agent prompt",
            message: format!(
                "remote worker `{}` has an incompatible or legacy relay peer protocol {:?}; rebind the remote agent before dispatch (current protocol {})",
                remote_execution.worker_kernel_id,
                remote_execution.relay_peer_protocol_version,
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
        })
    }

    fn remember_remote_worker_public_key(
        &self,
        relay_config: &DaemonConfig,
        worker_kernel: &RelayKernelPresence,
    ) -> Result<(), DaemonError> {
        if !DaemonConfig::claim_relay_peer_public_key(
            &worker_kernel.kernel_id,
            &worker_kernel.public_key,
        )? {
            return Err(DaemonError::LocalTransport {
                operation: "bind remote worker identity",
                message: format!(
                    "remote worker `{}` changed its public key",
                    worker_kernel.kernel_id
                ),
            });
        }
        let Some(relay_url) = relay_config.relay_url.clone() else {
            return Ok(());
        };
        let relay_state = self.relay_client_state();
        let kernel_id = worker_kernel.kernel_id.clone();
        let public_key = worker_kernel.public_key.clone();
        self.block_on_relay_future(async move {
            let mut state = relay_state.write().await;
            if state.connected()
                && state.connected_relay_url().as_deref() == Some(relay_url.as_str())
                && !state.claim_peer_public_key(&kernel_id, &public_key)
            {
                return Err(DaemonError::LocalTransport {
                    operation: "bind remote worker identity",
                    message: format!("remote worker `{kernel_id}` changed its public key"),
                });
            }
            Ok(())
        })
    }
}

async fn send_remote_binding_request_off_lock(
    relay_config: &DaemonConfig,
    relay_state: &Arc<tokio::sync::RwLock<RelayClientState>>,
    target: ClientTarget,
    request: RelayPeerRequest,
    use_connected_relay: bool,
    authorize: &(dyn Fn() -> Result<(), DaemonError> + Send + Sync),
) -> Result<RelayPeerResponse, DaemonError> {
    let timeout = request
        .off_lock_response_timeout(Duration::from_millis(relay_config.relay_request_timeout_ms));
    if use_connected_relay {
        send_peer_request_via_connected_relay_authorized(
            relay_config,
            relay_state,
            target,
            request,
            timeout,
            authorize,
        )
        .await
    } else {
        send_peer_request_via_temporary_connection_authorized(
            relay_config,
            target,
            request,
            timeout,
            authorize,
        )
        .await
    }
}

async fn cleanup_remote_binding_setup_off_lock(
    relay_config: &DaemonConfig,
    relay_state: &Arc<tokio::sync::RwLock<RelayClientState>>,
    target: &ClientTarget,
    lease_id: &str,
    leased_agent_id: Option<&str>,
    use_connected_relay: bool,
) {
    if let Some(leased_agent_id) = leased_agent_id {
        let _ = send_remote_binding_request_off_lock(
            relay_config,
            relay_state,
            target.clone(),
            RelayPeerRequest::DestroyLeasedAgent {
                leased_agent_id: leased_agent_id.to_string(),
            },
            use_connected_relay,
            &|| Ok(()),
        )
        .await;
    }
    let _ = send_remote_binding_request_off_lock(
        relay_config,
        relay_state,
        target.clone(),
        RelayPeerRequest::DestroyExecutionLease {
            lease_id: lease_id.to_string(),
        },
        use_connected_relay,
        &|| Ok(()),
    )
    .await;
}

async fn remember_remote_worker_public_key_off_lock(
    relay_config: &DaemonConfig,
    worker_kernel: &RelayKernelPresence,
    relay_state: &Arc<tokio::sync::RwLock<RelayClientState>>,
) -> Result<(), DaemonError> {
    if !DaemonConfig::claim_relay_peer_public_key(
        &worker_kernel.kernel_id,
        &worker_kernel.public_key,
    )? {
        return Err(DaemonError::LocalTransport {
            operation: "bind remote worker identity",
            message: format!(
                "remote worker `{}` changed its public key",
                worker_kernel.kernel_id
            ),
        });
    }
    let Some(relay_url) = relay_config.relay_url.as_deref() else {
        return Ok(());
    };
    let mut state = relay_state.write().await;
    if state.connected()
        && state.connected_relay_url().as_deref() == Some(relay_url)
        && !state.claim_peer_public_key(&worker_kernel.kernel_id, &worker_kernel.public_key)
    {
        return Err(DaemonError::LocalTransport {
            operation: "bind remote worker identity",
            message: format!(
                "remote worker `{}` changed its public key",
                worker_kernel.kernel_id
            ),
        });
    }
    Ok(())
}

fn update_remote_binding_materialization_status(
    registry: &crate::account_profile::ProviderAccountProfileRegistry,
    owner_user_id: &str,
    agent: &AgentInstance,
    target_kind: crate::account_profile::ProviderAccountMaterializationTargetKind,
    target_ref: &str,
    state: crate::account_profile::ProviderAccountMaterializationState,
    last_error: Option<&str>,
) -> Result<(), DaemonError> {
    registry
        .update_materialization_status(
            owner_user_id,
            agent.provider(),
            agent.provider_account_profile(),
            crate::account_profile::ProviderAccountMaterializationStatus {
                target_kind,
                target_ref: target_ref.to_string(),
                state,
                observed_at_ms: crate::session::unix_epoch_ms(),
                last_error: last_error.map(str::to_string),
            },
        )
        .map(|_| ())
}

pub(crate) async fn cleanup_remote_agent_binding_refresh(
    refresh: &RemoteAgentBindingRefreshResult,
) {
    let target = ClientTarget {
        daemon_id: Some(refresh.remote_execution.worker_kernel_id.clone()),
        daemon_alias: None,
    };
    cleanup_remote_binding_setup_off_lock(
        &refresh.relay_config,
        &refresh.relay_state,
        &target,
        &refresh.remote_execution.execution_lease_id,
        Some(&refresh.remote_execution.leased_agent_id),
        refresh.use_connected_relay,
    )
    .await;
}

/// The worker's profile for the account: the home's stable id when the worker made its copy, or the worker's own id when it already held a login from this account (a transfer installed it). Never an alias.
fn remote_provider_account_confirmed(
    response: &RelayPeerResponse,
    expected: &crate::account_profile::ProviderAccountReplicaMetadata,
) -> Option<crate::account_profile::ProviderAccountReplicaMetadata> {
    match response {
        RelayPeerResponse::RemoteProviderAccountEnsured {
            provider,
            account_profile,
        } if provider == &expected.provider
            && !account_profile.trim().is_empty()
            && account_profile != "default" =>
        {
            Some(crate::account_profile::ProviderAccountReplicaMetadata {
                profile_id: account_profile.clone(),
                ..expected.clone()
            })
        }
        _ => None,
    }
}

/// Row 713: Codex worker leases carry credentials only through the tracked account-copy path
/// (mirroring Claude Row 577), never inside `EnsureRemoteProviderAccount`. Managed slices keep
/// their separate slice path.
pub(crate) fn strip_worker_lease_credentials(
    target_kind: crate::account_profile::ProviderAccountMaterializationTargetKind,
    provider: &str,
    materialization: &mut crate::account_profile::ProviderAccountMaterialization,
) {
    if target_kind == crate::account_profile::ProviderAccountMaterializationTargetKind::Worker
        && crate::provider::canonical_provider_family(provider) == Some("codex")
    {
        materialization
            .files
            .retain(|file| file.relative_path != "auth.json");
    }
}

fn installed_remote_account_metadata(
    profile: &crate::account_profile::ProviderAccountProfile,
    target_kind: crate::account_profile::ProviderAccountMaterializationTargetKind,
    target_ref: &str,
    worker_owner_user_id: &str,
) -> Option<crate::account_profile::ProviderAccountReplicaMetadata> {
    profile.is_installed_at(target_kind, target_ref).then(|| {
        crate::account_profile::ProviderAccountReplicaMetadata {
            provider_account_id: None,
            owner_user_id: worker_owner_user_id.to_string(),
            provider: profile.provider.clone(),
            profile_id: profile.profile_id.clone(),
            label: profile.label.clone(),
            origin: profile.origin,
            is_default: profile.is_default,
        }
    })
}

/// Row 577 / Row 636: a leased Claude agent runs only from the worker's own tracked
/// copy installed via `CopyProviderAccountToKernel`, never from an empty replica
/// materialized under the home profile id during spawn.
fn remote_binding_uses_account_materialization(provider: &str) -> bool {
    crate::provider::canonical_provider_family(provider)
        .is_some_and(|provider| provider != "claude")
}

fn worker_account_profile_for_spawn(
    requested_account_profile: &str,
    materialized_account: Option<&crate::account_profile::ProviderAccountReplicaMetadata>,
) -> String {
    materialized_account
        .map(|account| account.profile_id.clone())
        .unwrap_or_else(|| requested_account_profile.to_string())
}

fn app_mcp_registry_roots(workspace_id: &str) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(not(test))]
    let _ = workspace_id;
    #[cfg(test)]
    if !workspace_id.trim().is_empty() {
        roots.push(crate::mcp::CharioxMcpRegistry::project_root(workspace_id));
    }
    if let Some(root) = crate::mcp::CharioxMcpRegistry::user_root() {
        roots.push(root);
    }
    roots
}

fn app_script_registry_roots(workspace_id: &str) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(not(test))]
    let _ = workspace_id;
    #[cfg(test)]
    if !workspace_id.trim().is_empty() {
        roots.push(crate::script::CharioxScriptRegistry::project_root(
            workspace_id,
        ));
    }
    if let Some(root) = crate::script::CharioxScriptRegistry::user_root() {
        roots.push(root);
    }
    roots
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};

    use crate::agent::RemoteAgentBinding;
    use crate::app::DaemonApp;
    use crate::config::{DaemonConfig, PersistedCloudRelayProfile};
    use crate::provider::{
        AgentEndpointMode, LaunchProviderRequest, ProviderClientInterface, ProviderLaunchResult,
        RuntimeProviderRun,
    };
    use crate::session::CreateSessionRequest;
    use crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION;

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn app_locked_account_sync_keeps_the_configured_response_bound() {
        let mut config = crate::config::DaemonConfig::for_tests();
        let worker = crate::config::DaemonConfig::for_tests();
        config.relay_url = Some("ws://127.0.0.1:1".into());
        config.relay_token = Some("account-sync-fixture-admission".into());
        config.relay_request_timeout_ms = 50;
        let home_public_key = config.relay_public_key.clone();
        let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
        let relay_state = app.relay_client_state();
        let (sender, mut replies, _events) =
            crate::transport::relay_client::RelayOutgoingSender::channel(4);
        {
            let mut state = relay_state.write().await;
            state.test_set_connected_sender(sender, "ws://127.0.0.1:1");
            state.remember_peer_public_key("worker", worker.relay_public_key.clone());
        }
        let task = tokio::task::spawn_blocking(move || {
            app.send_remote_binding_request_authorized(
                &config,
                chariox_relay::protocol::ClientTarget {
                    daemon_id: Some("worker".into()),
                    daemon_alias: None,
                },
                crate::transport::relay_peer::RelayPeerRequest::EnsureRemoteProviderAccount {
                    context: crate::transport::relay_peer::RemoteProviderAccountSyncContext {
                        home_kernel_id: "home".into(),
                        home_session_id: "session".into(),
                        home_agent_id: "agent".into(),
                        execution_lease_id: "lease".into(),
                    },
                    materialization: crate::account_profile::ProviderAccountMaterialization {
                        profile: crate::account_profile::ProviderAccountReplicaMetadata {
                            provider_account_id: None,
                            owner_user_id: "owner".into(),
                            provider: "opencode".into(),
                            profile_id: "go".into(),
                            label: "Go".into(),
                            origin: crate::account_profile::ProviderAccountProfileOrigin::Default,
                            is_default: true,
                        },
                        files: vec![],
                        generated_at_ms: 0,
                    },
                },
                true,
                &|| Ok(()),
            )
        });
        let envelope = tokio::time::timeout(std::time::Duration::from_secs(2), replies.recv())
            .await
            .unwrap()
            .unwrap();
        let chariox_relay::protocol::RelayEnvelope::DaemonPeerRequest { request_id, .. } = envelope
        else {
            panic!("expected encrypted account sync");
        };
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let reply = crate::transport::relay_peer::RelayPeerResponse::RemoteProviderAccountEnsured {
            provider: "opencode".into(),
            account_profile: "go".into(),
        };
        let encrypted = crate::transport::relay_crypto::encrypt_payload_for_peer(
            &worker.relay_private_key,
            &home_public_key,
            &serde_json::to_vec(&reply).unwrap(),
        )
        .unwrap();
        crate::transport::relay_client::resolve_pending_peer_response_for_test(
            &relay_state,
            request_id,
            "worker".into(),
            encrypted,
        )
        .await;
        let result = task.await.unwrap();
        assert!(
            matches!(result, Err(crate::error::DaemonError::LocalTransport {
        operation: "read relay peer response", ref message,
    }) if message.contains("timed out") && message.contains("50ms")),
            "app-locked account sync exceeded its configured response budget: {result:?}"
        );
    }

    #[test]
    fn off_lock_account_sync_wait_covers_both_native_probes() {
        let config = DaemonConfig::for_tests();
        let request = crate::transport::relay_peer::RelayPeerRequest::EnsureRemoteProviderAccount {
            context: crate::transport::relay_peer::RemoteProviderAccountSyncContext {
                home_kernel_id: "home".into(),
                home_session_id: "session".into(),
                home_agent_id: "agent".into(),
                execution_lease_id: "lease".into(),
            },
            materialization: crate::account_profile::ProviderAccountMaterialization {
                profile: crate::account_profile::ProviderAccountReplicaMetadata {
                    provider_account_id: None,
                    owner_user_id: "owner".into(),
                    provider: "opencode".into(),
                    profile_id: "go".into(),
                    label: "Go".into(),
                    origin: crate::account_profile::ProviderAccountProfileOrigin::Default,
                    is_default: true,
                },
                files: vec![],
                generated_at_ms: 0,
            },
        };
        let actual = request.off_lock_response_timeout(std::time::Duration::from_millis(
            config.relay_request_timeout_ms,
        ));
        let ordinary =
            crate::transport::relay_peer::RelayPeerRequest::ListWorkflowNotificationSources {
                protocol_version: crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            };
        assert_eq!(
            ordinary.off_lock_response_timeout(std::time::Duration::from_millis(
                config.relay_request_timeout_ms
            )),
            std::time::Duration::from_millis(config.relay_request_timeout_ms)
        );
        let mut longer = config.clone();
        longer.relay_request_timeout_ms = 200_000;
        assert_eq!(
            request.off_lock_response_timeout(std::time::Duration::from_millis(
                longer.relay_request_timeout_ms
            )),
            std::time::Duration::from_secs(200)
        );
        assert!(
            actual >= std::time::Duration::from_secs(150),
            "home expires before worker auth + model refresh + reply"
        );
    }
    #[test]
    fn remote_account_receipt_names_the_workers_profile_never_an_alias() {
        let expected = crate::account_profile::ProviderAccountReplicaMetadata {
            provider_account_id: None,
            owner_user_id: "user-home".to_string(),
            provider: "codex".to_string(),
            profile_id: "codex-1-vfx4dshw".to_string(),
            label: "Codex".to_string(),
            origin: crate::account_profile::ProviderAccountProfileOrigin::Default,
            is_default: true,
        };
        let ensured = |provider: &str, account_profile: &str| {
            crate::transport::relay_peer::RelayPeerResponse::RemoteProviderAccountEnsured {
                provider: provider.to_string(),
                account_profile: account_profile.to_string(),
            }
        };

        assert_eq!(
            super::remote_provider_account_confirmed(
                &ensured("codex", "codex-1-vfx4dshw"),
                &expected
            ),
            Some(expected.clone()),
            "the copy the worker made carries the home's id"
        );
        assert_eq!(
            super::remote_provider_account_confirmed(
                &ensured("codex", "codex-1-worker"),
                &expected
            )
            .map(|account| account.profile_id),
            Some("codex-1-worker".to_string()),
            "a login the worker already held is used under its own id"
        );
        assert!(
            super::remote_provider_account_confirmed(&ensured("codex", "default"), &expected)
                .is_none()
        );
        assert!(
            super::remote_provider_account_confirmed(&ensured("codex", " "), &expected).is_none()
        );
        assert!(super::remote_provider_account_confirmed(
            &ensured("claude", "codex-1-vfx4dshw"),
            &expected
        )
        .is_none());
    }

    #[test]
    fn remote_binding_skips_legacy_account_materialization_for_claude() {
        for claude in ["claude", "claude-p", "claude-headless"] {
            assert!(
                !super::remote_binding_uses_account_materialization(claude),
                "{claude} must rely on its tracked worker copy instead of materializing a duplicate replica"
            );
        }
        for materialized in ["codex", "opencode", "antigravity"] {
            assert!(
                super::remote_binding_uses_account_materialization(materialized),
                "{materialized} keeps remote binding account materialization"
            );
        }
        assert!(!super::remote_binding_uses_account_materialization(
            "dev-stub"
        ));
    }

    #[test]
    fn remote_agent_launch_uses_the_materialized_profile_id() {
        let materialized = crate::account_profile::ProviderAccountReplicaMetadata {
            provider_account_id: None,
            owner_user_id: "user-home".to_string(),
            provider: "codex".to_string(),
            profile_id: "codex-1-vfx4dshw".to_string(),
            label: "Codex".to_string(),
            origin: crate::account_profile::ProviderAccountProfileOrigin::Default,
            is_default: true,
        };

        assert_eq!(
            super::worker_account_profile_for_spawn("default", Some(&materialized)),
            "codex-1-vfx4dshw"
        );
    }

    #[test]
    fn installed_remote_account_is_reused_without_another_transfer() {
        let root = std::env::temp_dir().join(format!(
            "chariox-installed-remote-account-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let registry = crate::account_profile::ProviderAccountProfileRegistry::open(
            root.join("profiles.json"),
        )
        .unwrap();
        let profile = registry
            .create_managed("home-owner", "codex", "Work")
            .unwrap();
        let profile = registry
            .update_materialization_status(
                "home-owner",
                "codex",
                &profile.profile_id,
                crate::account_profile::ProviderAccountMaterializationStatus {
                    target_kind:
                        crate::account_profile::ProviderAccountMaterializationTargetKind::Worker,
                    target_ref: "worker-kernel".to_string(),
                    state:
                        crate::account_profile::ProviderAccountMaterializationState::Materialized,
                    observed_at_ms: 1,
                    last_error: None,
                },
            )
            .unwrap();

        let installed = super::installed_remote_account_metadata(
            &profile,
            crate::account_profile::ProviderAccountMaterializationTargetKind::Worker,
            "worker-kernel",
            "worker-owner",
        )
        .unwrap();

        assert_eq!(installed.owner_user_id, "worker-owner");
        assert_eq!(installed.profile_id, profile.profile_id);
        assert!(super::installed_remote_account_metadata(
            &profile,
            crate::account_profile::ProviderAccountMaterializationTargetKind::Worker,
            "another-worker",
            "worker-owner",
        )
        .is_none());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn strip_worker_lease_credentials_removes_codex_auth_for_workers_only() {
        let make = || crate::account_profile::ProviderAccountMaterialization {
            profile: crate::account_profile::ProviderAccountReplicaMetadata {
                provider_account_id: None,
                owner_user_id: "local".into(),
                provider: "codex".into(),
                profile_id: "codex-1".into(),
                label: "Codex".into(),
                origin: crate::account_profile::ProviderAccountProfileOrigin::CharioxCreated,
                is_default: false,
            },
            files: vec![
                crate::account_profile::ProviderAccountMaterializationFile {
                    relative_path: "auth.json".into(),
                    contents_base64: "e30=".into(),
                },
                crate::account_profile::ProviderAccountMaterializationFile {
                    relative_path: "config.toml".into(),
                    contents_base64: "Cg==".into(),
                },
            ],
            generated_at_ms: 1,
        };
        let mut worker = make();
        super::strip_worker_lease_credentials(
            crate::account_profile::ProviderAccountMaterializationTargetKind::Worker,
            "codex",
            &mut worker,
        );
        assert_eq!(worker.files.len(), 1);
        assert_eq!(worker.files[0].relative_path, "config.toml");

        let mut slice = make();
        super::strip_worker_lease_credentials(
            crate::account_profile::ProviderAccountMaterializationTargetKind::Slice,
            "codex",
            &mut slice,
        );
        assert_eq!(slice.files.len(), 2);
    }

    #[test]
    fn restored_stale_or_unversioned_binding_is_rejected_until_rebound() {
        let legacy = RemoteAgentBinding {
            worker_kernel_id: "worker-kernel".to_string(),
            worker_machine_id: "worker-machine".to_string(),
            execution_lease_id: "lease-1".to_string(),
            leased_agent_id: "agent-1".to_string(),
            active_worker_provider_run_id: None,
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: None,
            worker_worktree_id: None,
        };
        assert!(!legacy.relay_peer_protocol_compatible());
        let stale = RemoteAgentBinding {
            relay_peer_protocol_version: Some(38),
            ..legacy.clone()
        };
        assert!(!stale.relay_peer_protocol_compatible());
        let origin_without_required_tool_field = RemoteAgentBinding {
            relay_peer_protocol_version: Some(56),
            ..legacy.clone()
        };
        assert!(!origin_without_required_tool_field.relay_peer_protocol_compatible());
        // MP-08/MP-10/MP-11: v70 cannot decode Artifact or opaque upload commands.
        let pre_artifact = RemoteAgentBinding {
            relay_peer_protocol_version: Some(70),
            ..legacy.clone()
        };
        assert!(!pre_artifact.relay_peer_protocol_compatible());
        let previous = RemoteAgentBinding {
            relay_peer_protocol_version: Some(RELAY_PEER_PROTOCOL_VERSION - 1),
            ..legacy.clone()
        };
        assert!(!previous.relay_peer_protocol_compatible());
        // MP-08/MP-10/MP-11: a 189 worker cannot report compactions.
        let before_compaction_report = RemoteAgentBinding {
            relay_peer_protocol_version: Some(189),
            ..previous.clone()
        };
        assert!(!before_compaction_report.relay_peer_protocol_compatible());
        let current = RemoteAgentBinding {
            relay_peer_protocol_version: Some(RELAY_PEER_PROTOCOL_VERSION),
            ..legacy
        };
        assert!(current.relay_peer_protocol_compatible());
        let newer = RemoteAgentBinding {
            relay_peer_protocol_version: Some(RELAY_PEER_PROTOCOL_VERSION + 1),
            ..current
        };
        assert!(newer.relay_peer_protocol_compatible());
    }

    fn cloud_relay_profile(relay_url: &str) -> PersistedCloudRelayProfile {
        PersistedCloudRelayProfile {
            kernel_id: None,
            kernel_credential: None,
            kernel_public_key_thumbprint: None,
            api_url: "https://cloud.example.test".to_string(),
            email: "user@example.test".to_string(),
            account_id: "account-1".to_string(),
            user_id: "user-1".to_string(),
            account_slug: "acct".to_string(),
            realm_id: "realm-1".to_string(),
            relay_url: relay_url.to_string(),
            issuer_id: "issuer-1".to_string(),
            client_id: None,
            client_alias: None,
            machine_id: Some("machine-1".to_string()),
            machine_credential: Some("machine-secret".to_string()),
            cloud_session_token: None,
            cloud_session_expires_at_ms: None,
            kernel_unlinked: false,
            kernel_removal_pending: false,
            token_expires_at_ms: Some(42),
            direct_lease_public_key: None,
        }
    }

    fn accept_cloud_request(
        listener: &std::net::TcpListener,
        timeout: std::time::Duration,
    ) -> std::io::Result<(std::net::TcpStream, std::net::SocketAddr)> {
        listener.set_nonblocking(true)?;
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match listener.accept() {
                Ok(connection) => return Ok(connection),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    if std::time::Instant::now() >= deadline {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "timed out waiting for Cloud fixture request",
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(error) => return Err(error),
            }
        }
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> String {
        let mut request = Vec::new();
        loop {
            let mut chunk = [0_u8; 4096];
            let bytes = stream.read(&mut chunk).expect("read Cloud request");
            if bytes == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..bytes]);
            let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if request.len() >= header_end + 4 + content_length {
                break;
            }
        }
        String::from_utf8(request).expect("Cloud request should be UTF-8")
    }

    #[test]
    fn cloud_request_fixture_accept_is_bounded() {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("Cloud fixture should bind");

        let error = accept_cloud_request(&listener, std::time::Duration::from_millis(20))
            .expect_err("fixture accept should time out without a request");

        assert_eq!(error.kind(), std::io::ErrorKind::TimedOut);
    }

    #[test]
    fn native_remote_prompt_keeps_granted_mcp_on_home() {
        let workspace = std::env::temp_dir().join(format!(
            "chariox-native-remote-prompt-capabilities-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&workspace).expect("workspace should create");
        let mcp_name = format!(
            "native-remote-prompt-mcp-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        );
        let mcp = crate::mcp::CharioxMcpServerConfig::stdio(
            &mcp_name,
            std::env::current_exe()
                .expect("current test executable should resolve")
                .display()
                .to_string(),
            Vec::new(),
        );
        crate::mcp::CharioxMcpRegistry::new(vec![crate::mcp::CharioxMcpRegistry::project_root(
            &workspace,
        )])
        .install(&mcp)
        .expect("project MCP should install");

        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let workspace_id = workspace.to_string_lossy().to_string();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(&workspace_id, &workspace_id))
            .expect("session should create");
        let agent = app
            .agents()
            .bind_remote_execution(
                agent.id(),
                RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel".to_string(),
                    worker_machine_id: "worker-machine".to_string(),
                    execution_lease_id: "lease-1".to_string(),
                    leased_agent_id: "leased-agent-1".to_string(),
                    active_worker_provider_run_id: Some("worker-provider-run-1".to_string()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("agent should bind to worker");
        let agent = app
            .agents()
            .grant_mcp(agent.id(), mcp_name.clone())
            .expect("MCP grant should apply");

        let (required_mcps, manifest) = app
            .remote_prompt_capabilities_for_agent(&agent)
            .expect("Chariox prompt capabilities should resolve");
        assert!(required_mcps.is_empty());

        assert_eq!(
            manifest.home_proxy_mcp_server_names().collect::<Vec<_>>(),
            vec![mcp_name.as_str()]
        );

        let request = LaunchProviderRequest::new(
            session.id(),
            "claude",
            "claude",
            "default",
            "claude-sonnet-4-6",
        )
        .with_agent_id(agent.id())
        .with_client_interface(ProviderClientInterface::NativeTui);
        app.update_provider_run_projection(RuntimeProviderRun::new(
            "leased:leased-agent-1:worker-provider-run-1",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "claude:claude:claude-sonnet-4-6".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: Some(workspace.clone()),
                structured_endpoint: None,
            },
        ));

        let (required_mcps, manifest) = app
            .remote_prompt_capabilities_for_agent(&agent)
            .expect("native prompt capabilities should resolve");
        assert!(required_mcps.is_empty());

        assert_eq!(
            manifest.home_proxy_mcp_server_names().collect::<Vec<_>>(),
            vec![mcp_name.as_str()]
        );

        std::fs::remove_dir_all(workspace).expect("workspace should clean up");
    }

    #[test]
    fn slice_worker_kernel_refs_resolve_to_private_relay_config() {
        let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let slice = app
            .slices()
            .create(
                &app.config().daemon_id,
                &app.config().host_machine_id,
                crate::slice::CreateSliceInput {
                    source_slice_ref: None,
                    name: "linux-dev".to_string(),
                    backend: crate::slice::SliceBackendKind::LocalDocker,
                    os: "linux".to_string(),
                    display_mode: crate::slice::SliceDisplayMode::Headed,
                    display_backend: Default::default(),
                    workspace_id: None,
                    worktree_id: None,
                    workspace_mount: Some("/repo".to_string()),
                    development: None,
                    worker_kernel_ref: None,
                    display_url: Some("http://127.0.0.1:6080".to_string()),
                    provider_auth: Vec::new(),
                    from_saved_state: None,
                    now_ms: 42,
                },
            )
            .expect("slice should create");

        let relay_config = app
            .slice_relay_config_for_kernel_ref(&slice.worker_kernel_ref)
            .expect("slice worker ref should have relay config");
        assert_eq!(
            app.worker_worktree_id_for_kernel_ref(
                &slice.worker_kernel_ref,
                Some("/host/worktree".to_string()),
            )
            .as_deref(),
            Some("/workspace")
        );
        app.slices()
            .set_development_publication(
                &slice.id,
                crate::slice::SliceDevelopmentPublication {
                    publication_id: "development".to_string(),
                    destination_root: "/state/development".to_string(),
                    primary_repository_path: "/state/development/primary".to_string(),
                    repository_paths: vec![
                        "/state/development/primary".to_string(),
                        "/state/development/supporting".to_string(),
                    ],
                },
                43,
            )
            .expect("slice publication should update");
        assert_eq!(
            app.worker_worktree_id_for_kernel_ref(
                &slice.worker_kernel_ref,
                Some("/host/worktree".to_string()),
            )
            .as_deref(),
            Some("/state/development/primary")
        );
        assert_eq!(
            app.worker_worktree_id_for_kernel_ref(
                "standard-worker",
                Some("/worker/worktree".to_string()),
            )
            .as_deref(),
            Some("/worker/worktree")
        );
        let ports = slice
            .local_docker_ports
            .expect("local Docker slice should have assigned ports");

        let expected_relay_url = format!("ws://127.0.0.1:{}", ports.relay);
        assert_eq!(
            relay_config.relay_url.as_deref(),
            Some(expected_relay_url.as_str())
        );
        assert_eq!(
            relay_config.relay_token.as_deref(),
            Some("slice-local-daemon-test-slice-1")
        );
        assert!(relay_config.cloud_relay.is_none());
    }

    #[test]
    fn slice_worker_machine_ids_resolve_to_private_relay_config() {
        let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let slice = app
            .slices()
            .create(
                &app.config().daemon_id,
                &app.config().host_machine_id,
                crate::slice::CreateSliceInput {
                    source_slice_ref: None,
                    name: "linux-dev".to_string(),
                    backend: crate::slice::SliceBackendKind::LocalDocker,
                    os: "linux".to_string(),
                    display_mode: crate::slice::SliceDisplayMode::Headed,
                    display_backend: Default::default(),
                    workspace_id: None,
                    worktree_id: None,
                    workspace_mount: Some("/repo".to_string()),
                    development: None,
                    worker_kernel_ref: None,
                    display_url: Some("http://127.0.0.1:6080".to_string()),
                    provider_auth: Vec::new(),
                    from_saved_state: None,
                    now_ms: 42,
                },
            )
            .expect("slice should create");
        app.slices()
            .set_worker_presence(
                &slice.id,
                Some("slice-kernel-1".to_string()),
                Some("slice:slice-1".to_string()),
                vec!["codex".to_string()],
                43,
            )
            .expect("slice worker presence should update");

        let relay_config = app
            .slice_relay_config_for_kernel_ref("slice:slice-1")
            .expect("slice worker machine id should have relay config");
        assert_eq!(
            app.worker_worktree_id_for_kernel_ref(
                "slice:slice-1",
                Some("/host/worktree".to_string()),
            )
            .as_deref(),
            Some("/workspace")
        );
        assert_eq!(
            app.worker_worktree_id_for_rebound_worker("slice-kernel-1", "slice:slice-1")
                .as_deref(),
            Some("/workspace")
        );
        let ports = slice
            .local_docker_ports
            .expect("local Docker slice should have assigned ports");

        let expected_relay_url = format!("ws://127.0.0.1:{}", ports.relay);
        assert_eq!(
            relay_config.relay_url.as_deref(),
            Some(expected_relay_url.as_str())
        );
        assert_eq!(
            relay_config.relay_token.as_deref(),
            Some("slice-local-daemon-test-slice-1")
        );
        assert!(relay_config.cloud_relay.is_none());
    }

    #[test]
    fn slice_worker_kernel_refs_resolve_to_recorded_shared_relay_config() {
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("ws://127.0.0.1:54909".to_string());
        config.relay_token = Some("home-relay-token".to_string());
        let app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let slice = app
            .slices()
            .create(
                &app.config().daemon_id,
                &app.config().host_machine_id,
                crate::slice::CreateSliceInput {
                    source_slice_ref: None,
                    name: "linux-dev".to_string(),
                    backend: crate::slice::SliceBackendKind::LocalDocker,
                    os: "linux".to_string(),
                    display_mode: crate::slice::SliceDisplayMode::Headed,
                    display_backend: Default::default(),
                    workspace_id: None,
                    worktree_id: None,
                    workspace_mount: Some("/repo".to_string()),
                    development: None,
                    worker_kernel_ref: None,
                    display_url: Some("http://127.0.0.1:6080".to_string()),
                    provider_auth: Vec::new(),
                    from_saved_state: None,
                    now_ms: 42,
                },
            )
            .expect("slice should create");
        app.slices()
            .set_relay_endpoint(
                &slice.id,
                Some(crate::slice::SliceRelayEndpoint {
                    url: "ws://127.0.0.1:54909".to_string(),
                    private: false,
                }),
                43,
            )
            .expect("slice relay endpoint should update");

        let relay_config = app
            .slice_relay_config_for_kernel_ref(&slice.worker_kernel_ref)
            .expect("slice worker ref should have relay config");

        assert_eq!(
            relay_config.relay_url.as_deref(),
            Some("ws://127.0.0.1:54909")
        );
        assert_eq!(
            relay_config.relay_token.as_deref(),
            Some("home-relay-token")
        );
        assert!(relay_config.cloud_relay.is_none());
    }

    #[test]
    fn slice_worker_kernel_refs_use_home_cloud_relay_profile_for_hosted_shared_relay() {
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("wss://relay.example.test".to_string());
        config.relay_token = Some("short-lived-token".to_string());
        config.cloud_relay = Some(cloud_relay_profile("wss://relay.example.test"));
        let app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let slice = app
            .slices()
            .create(
                &app.config().daemon_id,
                &app.config().host_machine_id,
                crate::slice::CreateSliceInput {
                    source_slice_ref: None,
                    name: "linux-dev".to_string(),
                    backend: crate::slice::SliceBackendKind::LocalDocker,
                    os: "linux".to_string(),
                    display_mode: crate::slice::SliceDisplayMode::Headed,
                    display_backend: Default::default(),
                    workspace_id: None,
                    worktree_id: None,
                    workspace_mount: Some("/repo".to_string()),
                    development: None,
                    worker_kernel_ref: None,
                    display_url: Some("http://127.0.0.1:6080".to_string()),
                    provider_auth: Vec::new(),
                    from_saved_state: None,
                    now_ms: 42,
                },
            )
            .expect("slice should create");
        app.slices()
            .set_relay_endpoint(
                &slice.id,
                Some(crate::slice::SliceRelayEndpoint {
                    url: "wss://relay.example.test".to_string(),
                    private: false,
                }),
                43,
            )
            .expect("slice relay endpoint should update");

        assert!(app
            .slice_relay_config_for_kernel_ref(&slice.worker_kernel_ref)
            .is_none());
        assert!(app.hosted_shared_slice_uses_connected_relay(&slice.worker_kernel_ref));
        assert_eq!(
            app.remote_account_materialization_target_kind(&slice.worker_kernel_ref),
            crate::account_profile::ProviderAccountMaterializationTargetKind::Slice
        );
    }

    #[test]
    fn hosted_shared_slice_uses_connected_inventory_with_a_scoped_discovery_token() {
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("ws://127.0.0.1:1".to_string());
        config.relay_token = Some("home-runtime-token".to_string());
        config.relay_request_timeout_ms = 1;
        config.cloud_relay = Some(cloud_relay_profile("ws://127.0.0.1:1"));
        let app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let slice = app
            .slices()
            .create(
                &app.config().daemon_id,
                &app.config().host_machine_id,
                crate::slice::CreateSliceInput {
                    source_slice_ref: None,
                    name: "hosted-linux-dev".to_string(),
                    backend: crate::slice::SliceBackendKind::LocalDocker,
                    os: "linux".to_string(),
                    display_mode: crate::slice::SliceDisplayMode::Headed,
                    display_backend: crate::slice::SliceDisplayBackend::default(),
                    workspace_id: None,
                    worktree_id: None,
                    workspace_mount: Some("/repo".to_string()),
                    development: None,
                    worker_kernel_ref: None,
                    display_url: None,
                    provider_auth: Vec::new(),
                    from_saved_state: None,
                    now_ms: 42,
                },
            )
            .expect("slice should create");
        app.slices()
            .set_relay_endpoint(
                &slice.id,
                Some(crate::slice::SliceRelayEndpoint {
                    url: "ws://127.0.0.1:1".to_string(),
                    private: false,
                }),
                43,
            )
            .expect("slice relay endpoint should update");
        let worker = chariox_relay::protocol::RelayKernelPresence {
            kernel_id: "kernel-worker".to_string(),
            machine_id: "slice:slice-1".to_string(),
            machine_alias: None,
            relay_alias: Some(slice.worker_kernel_ref.clone()),
            kernel_alias: Some(slice.worker_kernel_ref.clone()),
            available_providers: vec!["codex".to_string()],
            provider_accounts: Vec::new(),
            capabilities: Vec::new(),
            accepting_remote_leases: true,
            leased_agent_count: 0,
            local_session_count: 0,
            public_key: "worker-public-key".to_string(),
            local_protocol: None,
            kernel_started_at_ms: None,
        };
        app.remote_relay_inventory_projection_store()
            .update(Default::default(), vec![worker.clone()]);
        let mut discovery_config = app.config().clone();
        discovery_config.relay_token = Some("scoped-discovery-token".to_string());

        let selected = app
            .select_remote_kernel_by_ref_with_config(&worker.kernel_id, "codex", &discovery_config)
            .expect("connected hosted inventory should resolve the slice worker");

        assert_eq!(selected, worker);
        assert!(app.hosted_shared_slice_uses_connected_relay(&worker.kernel_id));
        assert_eq!(
            app.remote_account_materialization_target_kind(&worker.kernel_id),
            crate::account_profile::ProviderAccountMaterializationTargetKind::Slice
        );
        assert_eq!(
            app.worker_worktree_id_for_kernel_ref(&worker.kernel_id, None),
            Some("/workspace".to_string())
        );
    }

    #[test]
    fn direct_signal_unavailable_without_a_relay_ends_before_inventory_retries() {
        crate::test_support::isolated_env_test!();
        let config = DaemonConfig::for_tests();
        let app = DaemonApp::bootstrap(config.clone()).unwrap();
        unsafe { std::env::set_var("CHARIOX_DIRECT_PEERS", "worker=127.0.0.1:9") };
        // An address alone does not grant access. In this case discovery must
        // finish without trying the relay inventory or waiting for it.
        let result = app.remote_worker_discovery_config("worker", config.clone());
        assert!(matches!(
            result,
            Err(crate::DaemonError::LocalTransport {
                operation: "connect paired machine",
                ..
            })
        ));
        let mut fallback = config;
        fallback.relay_url = Some("ws://127.0.0.1:9".into());
        let next = app
            .remote_worker_discovery_config("worker", fallback.clone())
            .unwrap();
        assert_eq!(next.relay_url, fallback.relay_url);
    }

    #[test]
    fn ordinary_self_hosted_worker_discovery_preserves_its_token() {
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("wss://relay.example.test".to_string());
        config.relay_token = Some("kernel-registration-token".to_string());
        config.cloud_relay = Some(cloud_relay_profile("wss://relay.example.test"));
        let app = DaemonApp::bootstrap(config).unwrap();
        let mut local_relay = app.config().clone();
        local_relay.relay_url = Some("ws://127.0.0.1:9".to_string());
        local_relay.relay_token = Some("self-hosted-token".to_string());
        let discovery = app
            .remote_worker_discovery_config("worker", local_relay.clone())
            .unwrap();
        assert_eq!(discovery.relay_url, local_relay.relay_url);
        assert_eq!(discovery.relay_token, local_relay.relay_token);
    }

    // MP-08 / MP-10 / MP-11: ordinary hosted workers use client metadata scope.
    #[test]
    fn ordinary_hosted_worker_discovery_uses_scoped_metadata_token() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let fixture = std::thread::spawn(move || {
            let (mut stream, _) =
                accept_cloud_request(&listener, std::time::Duration::from_secs(30)).unwrap();
            let request = read_http_request(&mut stream);
            let body = r#"{"token":"worker-metadata-token","expiresAt":"2099-01-01T00:00:00Z"}"#;
            stream.write_all(format!("HTTP/1.1 201 Created\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}", body.len(), body).as_bytes()).unwrap();
            request
        });
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("wss://relay.example.test".to_string());
        config.relay_token = Some("kernel-registration-token".to_string());
        let mut profile = cloud_relay_profile("wss://relay.example.test");
        profile.api_url = format!("http://{address}");
        config.cloud_relay = Some(profile);
        let app = DaemonApp::bootstrap(config).unwrap();
        let discovery = app
            .remote_worker_discovery_config("ordinary-worker", app.config().clone())
            .unwrap();
        assert_eq!(
            discovery.relay_token.as_deref(),
            Some("worker-metadata-token")
        );
        assert_eq!(
            app.config().relay_token.as_deref(),
            Some("kernel-registration-token")
        );
        let request = fixture.join().unwrap();
        assert!(request.starts_with("POST /relay/token HTTP/1.1"));
        assert!(request.contains(&format!(
            r#""subject":"relay-inventory:{}""#,
            app.config().daemon_id
        )));
        assert!(request.contains(r#""subjectKind":"client""#));
        assert!(request.contains(r#""allowedActions":["client.metadata.read"]"#));
    }

    #[test]
    fn hosted_shared_slice_discovery_uses_scoped_metadata_token() {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("Cloud fixture should bind");
        let address = listener.local_addr().expect("Cloud fixture address");
        // The window covers daemon bootstrap and slice setup below, which can
        // take several seconds while the full suite runs in parallel. The
        // fixture still returns as soon as the request arrives.
        let fixture = std::thread::spawn(move || {
            let (mut stream, _) =
                accept_cloud_request(&listener, std::time::Duration::from_secs(30))
                    .expect("accept Cloud request");
            let request = read_http_request(&mut stream);
            let body = r#"{"token":"slice-metadata-token","expiresAt":"2099-01-01T00:00:00Z"}"#;
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 201 Created\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .as_bytes(),
                )
                .expect("write Cloud response");
            request
        });

        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("wss://relay.example.test".to_string());
        config.relay_token = Some("home-runtime-token".to_string());
        let mut profile = cloud_relay_profile("wss://relay.example.test");
        profile.api_url = format!("http://{address}");
        config.cloud_relay = Some(profile);
        let app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let slice = app
            .slices()
            .create(
                &app.config().daemon_id,
                &app.config().host_machine_id,
                crate::slice::CreateSliceInput {
                    source_slice_ref: None,
                    name: "hosted-linux-dev".to_string(),
                    backend: crate::slice::SliceBackendKind::LocalDocker,
                    os: "linux".to_string(),
                    display_mode: crate::slice::SliceDisplayMode::Headed,
                    display_backend: crate::slice::SliceDisplayBackend::default(),
                    workspace_id: None,
                    worktree_id: None,
                    workspace_mount: Some("/repo".to_string()),
                    development: None,
                    worker_kernel_ref: None,
                    display_url: None,
                    provider_auth: Vec::new(),
                    from_saved_state: None,
                    now_ms: 42,
                },
            )
            .expect("slice should create");
        app.slices()
            .set_relay_endpoint(
                &slice.id,
                Some(crate::slice::SliceRelayEndpoint {
                    url: "wss://relay.example.test".to_string(),
                    private: false,
                }),
                43,
            )
            .expect("slice relay endpoint should update");

        let discovery = app
            .remote_worker_discovery_config(&slice.worker_kernel_ref, app.config().clone())
            .expect("hosted slice discovery config should issue a scoped token");
        assert_eq!(
            discovery.relay_token.as_deref(),
            Some("slice-metadata-token")
        );
        let request = fixture.join().expect("Cloud fixture should finish");
        assert!(request.starts_with("POST /relay/token HTTP/1.1"));
        assert!(request.contains(&format!(
            r#""subject":"slice-discovery:{}:{}""#,
            app.config().daemon_id,
            slice.worker_kernel_ref
        )));
        assert!(request.contains(r#""allowUnpairedClientSubject":true"#));
        assert!(request.contains(r#""allowedActions":["client.metadata.read"]"#));
    }

    #[test]
    fn ordinary_remote_worker_keeps_temporary_relay_and_worker_materialization() {
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("wss://relay.example.test".to_string());
        config.relay_token = Some("refreshable-token".to_string());
        config.cloud_relay = Some(cloud_relay_profile("wss://relay.example.test"));
        let app = DaemonApp::bootstrap(config).expect("daemon should boot");

        assert!(!app.hosted_shared_slice_uses_connected_relay("kernel-remote"));
        assert_eq!(
            app.remote_account_materialization_target_kind("kernel-remote"),
            crate::account_profile::ProviderAccountMaterializationTargetKind::Worker
        );
    }

    #[test]
    fn remote_execution_matching_home_cloud_relay_keeps_refreshable_profile() {
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("wss://relay.example.test".to_string());
        config.relay_token = Some("refreshable-token".to_string());
        config.cloud_relay = Some(cloud_relay_profile("wss://relay.example.test/"));
        let app = DaemonApp::bootstrap(config).expect("daemon should boot");

        let relay_config = app.relay_config_for_remote_execution(&RemoteAgentBinding {
            worker_kernel_id: "worker-kernel".to_string(),
            worker_machine_id: "worker-machine".to_string(),
            execution_lease_id: "lease-1".to_string(),
            leased_agent_id: "leased-agent-1".to_string(),
            active_worker_provider_run_id: None,
            relay_url: Some("wss://relay.example.test".to_string()),
            relay_token: Some("short-lived-token".to_string()),
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        });

        assert_eq!(
            relay_config.relay_token.as_deref(),
            Some("refreshable-token")
        );
        assert!(relay_config.cloud_relay.is_some());
    }

    #[test]
    fn remote_execution_different_relay_uses_binding_token() {
        let mut config = DaemonConfig::for_tests();
        config.relay_url = Some("wss://relay.example.test".to_string());
        config.relay_token = Some("refreshable-token".to_string());
        config.cloud_relay = Some(cloud_relay_profile("wss://relay.example.test"));
        let app = DaemonApp::bootstrap(config).expect("daemon should boot");

        let relay_config = app.relay_config_for_remote_execution(&RemoteAgentBinding {
            worker_kernel_id: "worker-kernel".to_string(),
            worker_machine_id: "worker-machine".to_string(),
            execution_lease_id: "lease-1".to_string(),
            leased_agent_id: "leased-agent-1".to_string(),
            active_worker_provider_run_id: None,
            relay_url: Some("ws://127.0.0.1:54909".to_string()),
            relay_token: Some("binding-token".to_string()),
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        });

        assert_eq!(
            relay_config.relay_url.as_deref(),
            Some("ws://127.0.0.1:54909")
        );
        assert_eq!(relay_config.relay_token.as_deref(), Some("binding-token"));
        assert!(relay_config.cloud_relay.is_none());
    }
}

#[cfg(test)]
mod recovery_tests;

#[cfg(test)]
mod cleanup_tests {
    use super::*;

    #[test]
    fn cleanup_reconciliation_requires_bound_worker_resource_and_phase() {
        let app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let binding: RemoteAgentBinding = serde_json::from_value(serde_json::json!({
            "worker_kernel_id":"worker", "worker_machine_id":"machine",
            "execution_lease_id":"lease", "leased_agent_id":"agent"
        }))
        .unwrap();
        for (worker, resource, code) in [
            ("other-worker", "agent", "leased_agent_not_found"),
            ("", "agent", "leased_agent_not_found"),
            ("worker", "other-agent", "leased_agent_not_found"),
            ("worker", "agent", "execution_lease_not_found"),
        ] {
            assert!(app
                .reconcile_remote_cleanup_response(
                    &binding,
                    "agent",
                    "leased_agent_not_found",
                    Err(DaemonError::RelayPeerCleanupAbsent {
                        worker_kernel_id: worker.into(),
                        resource_id: resource.into(),
                        code
                    })
                )
                .is_err());
        }
        assert!(
            app.reconcile_remote_cleanup_response(
                &binding,
                "agent",
                "leased_agent_not_found",
                Err(DaemonError::RelayTransport {
                    operation: "test",
                    code: "leased_agent_not_found".into(),
                    message: "unverified absence".into(),
                    retryable: false
                })
            )
            .is_err(),
            "a code alone is insufficient"
        );
        assert!(app
            .reconcile_remote_cleanup_response(
                &binding,
                "agent",
                "leased_agent_not_found",
                Ok(RelayPeerResponse::LeasedAgentDestroyed {
                    leased_agent_id: "other-agent".into()
                })
            )
            .is_err());
        let receipts = app
            .durable_state_store()
            .load_events_by_kind("agent.worker_cleanup.already_absent")
            .unwrap();
        assert!(
            receipts.is_empty(),
            "rejected replies must not be recorded as cleanup"
        );
    }
    // MP-08 / MP-10 / MP-11: exercise the existing refresh commit, including restart durability.
    #[test]
    fn review976_binding_refresh_persists_exact_lease_context_marker() {
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "refresh-workspace",
                "refresh-worktree",
            ))
            .unwrap();
        let original = RemoteAgentBinding {
            worker_kernel_id: "refresh-worker".into(),
            worker_machine_id: "refresh-machine".into(),
            execution_lease_id: "old-execution".into(),
            leased_agent_id: "old-leased-agent".into(),
            active_worker_provider_run_id: None,
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        };
        app.agents
            .bind_remote_execution(agent.id(), original.clone())
            .unwrap();
        let mut replacement = original.clone();
        replacement.execution_lease_id = "new-execution".into();
        replacement.leased_agent_id = "new-leased-agent".into();
        let refresh = super::RemoteAgentBindingRefreshResult {
            agent_id: agent.id().into(),
            expected_binding: original.clone(),
            remote_execution: replacement.clone(),
            worker_model: agent.model().map(ToOwned::to_owned),
            worker_effort: agent.effort().map(ToOwned::to_owned),
            worker_service_tier: agent.service_tier().map(ToOwned::to_owned),
            relay_config: app.config().clone(),
            relay_state: app.relay_client_state(),
            use_connected_relay: false,
            _slice_recovery: None,
        };
        let (result, committed) = app.commit_remote_agent_binding_refresh(&refresh);
        assert!(committed);
        assert_eq!(result.unwrap().remote_execution(), Some(&replacement));
        let history = crate::history::OperationalHistoryStore::open(
            app.operational_history_store().path().to_path_buf(),
        )
        .unwrap();
        assert!(history
            .remote_lease_context_pending(session.id(), agent.id(), &replacement)
            .unwrap());
        assert!(!history
            .remote_lease_context_pending(session.id(), agent.id(), &original)
            .unwrap());
        let (result, committed) = app.commit_remote_agent_binding_refresh(&refresh);
        assert!(result.is_err());
        assert!(!committed);
        assert!(history
            .remote_lease_context_pending(session.id(), agent.id(), &replacement)
            .unwrap());
    }

    /// MP-08 / MP-09 / MP-10 / MP-11: a renewed binding launches the worker within the parent chain.
    #[test]
    fn binding_refresh_carries_the_parent_chain_limit() {
        use crate::provider::{AgentExecutionMode as Mode, AgentPermissionLevel as Level};
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
        let (session, root) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "limit-workspace",
                std::env::current_dir()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
            ))
            .unwrap();
        crate::test_support::admit_room_test_turn(&mut app, session.id(), root.id());
        let child = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_parent_agent_id(root.id()),
            )
            .unwrap();
        for (agent, mode, level) in [
            (root.id(), Mode::Plan, Level::Required),
            (child.id(), Mode::Build, Level::Yolo),
        ] {
            app.agents()
                .update_agent_config(agent, Some(Some(mode)), Some(Some(level)), None, None)
                .unwrap();
        }
        let binding = RemoteAgentBinding {
            worker_kernel_id: "limit-worker".into(),
            worker_machine_id: "limit-machine".into(),
            execution_lease_id: "limit-lease".into(),
            leased_agent_id: "limit-leased-agent".into(),
            active_worker_provider_run_id: None,
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        };
        app.agents()
            .bind_remote_execution(child.id(), binding)
            .unwrap();
        let binding = app
            .agents()
            .get_agent(child.id())
            .unwrap()
            .remote_execution()
            .cloned()
            .unwrap();

        let plan = app
            .prepare_remote_agent_binding_refresh(child.id(), &binding)
            .unwrap();

        assert_eq!(
            (plan.execution_mode, plan.permission_level),
            (Mode::Plan, Level::Required),
            "a Yolo/Build child below a Required/Plan root is renewed at Required/Plan"
        );
    }
}

impl DaemonApp {
    pub(crate) fn resolve_agent_move_kernel(
        &self,
        agent: &AgentInstance,
        kernel_id: &str,
    ) -> Result<(RelayKernelPresence, Option<DaemonConfig>), DaemonError> {
        let relay_override = self.slice_relay_config_for_kernel_ref(kernel_id);
        let relay = relay_override
            .clone()
            .unwrap_or_else(|| self.config.clone());
        let discovery = self.remote_worker_discovery_config(kernel_id, relay)?;
        let worker =
            self.select_remote_kernel_by_ref_with_config(kernel_id, agent.provider(), &discovery)?;
        Ok((worker, relay_override))
    }

    pub(crate) fn resolve_agent_move_destination(
        &self,
        agent: &AgentInstance,
        reference: &str,
    ) -> Result<(RelayKernelPresence, Option<DaemonConfig>), DaemonError> {
        let (_, projected) = self.remote_relay_inventory_projection_store().snapshot();
        if reference.starts_with("kernel-")
            || slice_recovery::recorded_slice_worker_id(&self.slices, reference)?.is_some()
            || projected
                .iter()
                .any(|kernel| kernel_presence_matches_ref(kernel, reference))
        {
            return self.resolve_agent_move_kernel(agent, reference);
        }
        let relay_override = self.slice_relay_config_for_kernel_ref(reference);
        let relay = relay_override
            .clone()
            .unwrap_or_else(|| self.config.clone());
        let discovery = self.remote_worker_discovery_config(reference, relay)?;
        let worker = self.select_remote_kernel_for_machine_with_config(
            reference,
            agent.provider(),
            &discovery,
        )?;
        Ok((worker, relay_override))
    }

    pub(crate) fn bind_materialized_agent_move(
        &mut self,
        agent: &AgentInstance,
        identity: &crate::agent_move::AgentMoveIdentity,
        primary: &std::path::Path,
        authorize: &(dyn Fn() -> Result<(), DaemonError> + Send + Sync),
    ) -> Result<AgentInstance, DaemonError> {
        let (worker, relay) = self.resolve_agent_move_kernel(agent, &identity.target_kernel_id)?;
        if worker.kernel_id != identity.target_kernel_id
            || crate::runtime::terminal_pairings::public_key_thumbprint(&worker.public_key)
                != identity.target_key_thumbprint
        {
            return Err(crate::agent_move::error(
                "Target kernel identity changed after the Project was imported",
            ));
        }
        let mut execution = agent.clone();
        execution.set_worktree_id(Some(primary.display().to_string()));
        self.bind_remote_agent_to_worker_authorized(
            &execution,
            &worker,
            Some(primary.display().to_string()),
            None,
            relay,
            authorize,
            RemoteBindingContext::Move(identity),
        )?;
        let moved = self.agents.update_agent_config(
            agent.id(),
            None,
            None,
            None,
            Some(Some(primary.display().to_string())),
        )?;
        self.durable_state_store().append_event(
            "agent.updated",
            Some(moved.id().to_string()),
            serde_json::json!({"agent":moved,"source":"agent_move_workspace"}),
        )?;
        Ok(moved)
    }
}
