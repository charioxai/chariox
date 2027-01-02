//! Agent-specific session-store request adapters.

use std::collections::HashMap;

use crate::agent::CreateAgentRequest;
use crate::error::DaemonError;
use crate::local::KernelConnectionClass;
use crate::local::{
    AliasAgentRequest, DeleteFinishedAgentsRequest, DestroyAgentRequest, ForkAgentRequest,
    LocalDaemonResponse, SpawnAgentRequest, SpawnAgentsRequest, UndoTurnRequest,
    UpdateAgentConfigRequest, UpdateAgentProfileRequest, UpdateAgentSubstitutesRequest,
};

use super::super::projection_policy::SessionProjectionAction;
use super::SessionRuntimeStore;
use crate::provider::{AgentExecutionMode, AgentPermissionLevel};

/// A child never has more authority than its parent: a level or mode the spawn does not ask
/// for is the parent's current limit, and one it asks for cannot be above it. A spawn from a
/// person (no parent) keeps the requested values, filled from the room defaults.
/// A model the request names must be one the account offers; one the Room default supplies is
/// already in use.
fn requested_model_source(named: bool) -> crate::runtime::state::ModelSource {
    if named {
        crate::runtime::state::ModelSource::Named
    } else {
        crate::runtime::state::ModelSource::Kept
    }
}

fn child_authority(
    parent: Option<crate::session::EffectiveAgentExecutionConfig>,
    mode: Option<AgentExecutionMode>,
    level: Option<AgentPermissionLevel>,
    defaults: &crate::session::SessionAgentDefaults,
) -> Result<(Option<AgentExecutionMode>, Option<AgentPermissionLevel>), DaemonError> {
    let Some(limit) = parent else {
        return Ok((
            mode.or(defaults.execution_mode),
            level.or(defaults.permission_level),
        ));
    };
    let (parent_mode, parent_level) = (limit.mode, limit.permission_level);
    let child_mode = mode.unwrap_or(parent_mode);
    let child_level = level.unwrap_or(parent_level);
    if !parent_mode.permits(child_mode) || !parent_level.permits(child_level) {
        return Err(DaemonError::LocalTransport {
            operation: "agent.spawn",
            message: format!(
                "a sub-agent cannot have more authority than its parent: the parent runs {parent_level:?} in {parent_mode} mode; spawn with a permission and mode at or below it"
            ),
        });
    }
    Ok((Some(child_mode), Some(child_level)))
}

/// An agent that calls is the origin of the change; so is an outside agent acting through an
/// owner grant. A client's call is the person's.
fn settings_context(
    caller_agent_id: Option<&str>,
    connection_class: Option<KernelConnectionClass>,
    reason: Option<String>,
) -> crate::runtime::state::SettingsContext {
    match (caller_agent_id, connection_class) {
        (Some(agent_id), _) => crate::runtime::state::SettingsContext::agent(agent_id, reason),
        (None, Some(KernelConnectionClass::ExternalAgent)) => {
            crate::runtime::state::SettingsContext::external_agent(reason)
        }
        (None, _) => crate::runtime::state::SettingsContext::person(),
    }
}

impl SessionRuntimeStore {
    const MAX_BATCH_SPAWN_AGENTS: usize = 500;

    pub async fn update_agent_config(
        &self,
        request: UpdateAgentConfigRequest,
        caller_user_id: String,
        caller_agent_id: Option<String>,
        connection_class: Option<KernelConnectionClass>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let session_id = request.session_id.clone();
        let kinds = [
            request.usage_limit.is_some(),
            request.instructions.is_some(),
            request.changes_config(),
        ];
        if kinds.into_iter().filter(|given| *given).count() > 1 {
            return self
                .with_session_projection_action_result(Err(DaemonError::LocalTransport {
                    operation: "agent.config",
                    message: "change the instructions, the usage-limit stop and the other settings each in a request of its own; nothing was changed".to_string(),
                }))
                .await;
        }
        if let Some(action) = request.usage_limit.clone() {
            let result = match self
                .state
                .resolve_usage_limit_stop(
                    &request.session_id,
                    &request.agent_id,
                    &caller_user_id,
                    caller_agent_id.as_deref(),
                    action,
                )
                .await
            {
                Ok(agent) => self
                    .state
                    .session_snapshot(&session_id)
                    .await
                    .map(|session| LocalDaemonResponse::AgentConfigUpdated {
                        agent,
                        session,
                        applies: Default::default(),
                    }),
                Err(error) => Err(error),
            };
            return self.with_session_projection_action_result(result).await;
        }
        if let Some(instructions) = request.instructions.as_deref() {
            let context =
                settings_context(caller_agent_id.as_deref(), connection_class, request.reason);
            let result = match self.state.set_agent_instructions(
                &request.session_id,
                &request.agent_id,
                &caller_user_id,
                instructions,
                &context,
            ) {
                Ok(agent) => self
                    .state
                    .session_snapshot(&session_id)
                    .await
                    .map(|session| LocalDaemonResponse::AgentConfigUpdated {
                        agent,
                        session,
                        applies: Default::default(),
                    }),
                Err(error) => Err(error),
            };
            return self.with_session_projection_action_result(result).await;
        }
        let execution_mode_override = if request.clear_execution_mode {
            Some(None)
        } else {
            request.execution_mode.map(Some)
        };
        let permission_level_override = if request.clear_permission_level {
            Some(None)
        } else {
            request.permission_level.map(Some)
        };
        let workspace_id = if request.clear_workspace_id {
            Some(None)
        } else {
            request.workspace_id.map(Some)
        };
        let worktree_id = if request.clear_worktree_id {
            Some(None)
        } else {
            request.worktree_id.map(Some)
        };
        let max_context_tokens = if request.clear_max_context_tokens {
            Some(None)
        } else {
            request.max_context_tokens.map(Some)
        };
        let context =
            settings_context(caller_agent_id.as_deref(), connection_class, request.reason);
        let result = match self
            .state
            .update_agent_config_as(
                &request.session_id,
                &request.agent_id,
                &caller_user_id,
                execution_mode_override,
                permission_level_override,
                workspace_id,
                worktree_id,
                max_context_tokens,
                context,
            )
            .await
        {
            Ok((agent, applies)) => self
                .state
                .session_snapshot(&session_id)
                .await
                .map(|session| LocalDaemonResponse::AgentConfigUpdated {
                    agent,
                    session,
                    applies,
                }),
            Err(error) => Err(error),
        };
        self.with_session_projection_action_result(result).await
    }

    pub async fn update_agent_profile(
        &self,
        request: UpdateAgentProfileRequest,
        caller_user_id: String,
        caller_agent_id: Option<String>,
        connection_class: Option<KernelConnectionClass>,
        at_turn_end: bool,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let session_id = request.session_id.clone();
        let effort = if request.clear_effort {
            Some(None)
        } else {
            request.effort.map(Some)
        };
        let service_tier = if request.clear_service_tier {
            Some(None)
        } else {
            request.service_tier.map(Some)
        };
        let mut context =
            settings_context(caller_agent_id.as_deref(), connection_class, request.reason);
        context.at_turn_end = at_turn_end;
        let result = match self
            .state
            .update_agent_profile_as(
                &request.session_id,
                &request.agent_id,
                &caller_user_id,
                request.provider,
                request.account_profile,
                request.model,
                effort,
                service_tier,
                context,
            )
            .await
        {
            Ok((agent, applies)) => self
                .state
                .session_snapshot(&session_id)
                .await
                .map(|session| LocalDaemonResponse::AgentProfileUpdated {
                    agent,
                    session,
                    applies,
                }),
            Err(error) => Err(error),
        };
        self.with_session_projection_action_result(result).await
    }

    pub async fn alias_agent(
        &self,
        request: AliasAgentRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let session_id = request.session_id.clone();
        let alias = request.alias.trim();
        let alias = if alias.is_empty() || matches!(alias, "clear" | "none" | "-") {
            None
        } else {
            Some(alias.to_string())
        };
        let result = match self
            .state
            .alias_agent(
                &request.session_id,
                &request.agent_id,
                &caller_user_id,
                alias,
            )
            .await
        {
            Ok(agent) => match self.reconcile_room_environment_actors_if_started(&session_id) {
                Ok(()) => self
                    .state
                    .session_snapshot(&session_id)
                    .await
                    .map(|session| LocalDaemonResponse::AgentAliased { agent, session }),
                Err(error) => Err(error),
            },
            Err(error) => Err(error),
        };
        self.with_session_projection_action_result(result).await
    }

    pub async fn update_agent_substitutes(
        &self,
        request: UpdateAgentSubstitutesRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let session_id = request.session_id.clone();
        let result = match self
            .state
            .update_agent_substitutes(
                &request.session_id,
                &request.agent_id,
                &caller_user_id,
                request.action,
            )
            .await
        {
            Ok(agent) => self
                .state
                .session_snapshot(&session_id)
                .await
                .map(|session| LocalDaemonResponse::AgentConfigUpdated {
                    agent,
                    session,
                    applies: Default::default(),
                }),
            Err(error) => Err(error),
        };
        self.with_session_projection_action_result(result).await
    }

    pub async fn spawn_agent(
        &self,
        request: SpawnAgentRequest,
        caller_user_id: String,
        caller_metaagent_id: Option<String>,
        connection_class: Option<KernelConnectionClass>,
        idempotency_key: Option<String>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        if let Err(error) = self.state.authorize_placement() {
            return self.with_session_projection_action_result(Err(error)).await;
        }
        if request.metaagent {
            return self
                .with_session_projection_action_result(Err(DaemonError::LocalTransport {
                    operation: "agent.spawn",
                    message: "creating separate metaagents is deprecated; send `/meta <task>` to a regular agent to enter meta mode".to_string(),
                }))
                .await;
        }
        let instructions = match request
            .instructions
            .as_deref()
            .map(crate::agent::checked_agent_instructions)
            .transpose()
        {
            Ok(instructions) => instructions,
            Err(error) => return self.with_session_projection_action_result(Err(error)).await,
        };
        let spawned_by = settings_context(caller_metaagent_id.as_deref(), connection_class, None);
        let peer_spawn = request.peer_spawn;
        if request.initial_task.as_deref().is_some_and(|task| {
            task.trim().is_empty() || (caller_metaagent_id.is_none() && peer_spawn.is_none())
        }) {
            return self
                .with_session_projection_action_result(Err(DaemonError::LocalTransport {
                    operation: "agent.spawn",
                    message: "an initial task must be nonempty and submitted by the spawning agent"
                        .to_string(),
                }))
                .await;
        }
        let session = match self.state.session_snapshot(&request.session_id).await {
            Ok(session) => session,
            Err(error) => return self.with_session_projection_action_result(Err(error)).await,
        };
        let slice_admission = match self
            .state
            .guard_slice_execution(
                Some(&request.session_id),
                [(request.slice_ref.as_deref(), request.kernel_ref.as_deref())],
                "agent.spawn",
            )
            .await
        {
            Ok(guards) => guards,
            Err(error) => return self.with_session_projection_action_result(Err(error)).await,
        };
        if let Err(error) = self.state.authorize_placement() {
            return self.with_session_projection_action_result(Err(error)).await;
        }
        let defaults = session.agent_defaults();
        let same_provider = request
            .provider
            .as_deref()
            .is_none_or(|provider| provider == defaults.provider);
        // A model the Room default supplies is already in use; one the request names must be offered.
        let model_source = requested_model_source(request.model.is_some());
        let model = request
            .model
            .or_else(|| same_provider.then(|| defaults.model.clone()).flatten());
        let effort = request
            .effort
            .or_else(|| same_provider.then(|| defaults.effort.clone()).flatten());
        let service_tier_source = if request.service_tier.is_some() {
            crate::runtime::state::ModelSource::Named
        } else {
            crate::runtime::state::ModelSource::Inherited
        };
        let service_tier = request.service_tier.or_else(|| {
            same_provider
                .then(|| defaults.service_tier.clone())
                .flatten()
        });
        let account_profile = request.account_profile.or_else(|| {
            same_provider
                .then(|| defaults.account_profile.clone())
                .flatten()
        });
        let parent = match caller_metaagent_id
            .as_deref()
            .map(|id| self.state.agent_for_parent(id))
            .transpose()
        {
            Ok(parent) => parent,
            Err(error) => return self.with_session_projection_action_result(Err(error)).await,
        };
        let author = peer_spawn
            .as_ref()
            .map(|peer| peer.author_name.as_str())
            .or_else(|| {
                parent
                    .as_ref()
                    .map(|agent| agent.alias().unwrap_or_else(|| agent.agent_ref()))
            });
        let initial_prompt = author.zip(request.initial_task);
        // A parent's command id, or a peer spawn's request from another kernel, names one agent.
        if let Some(key) = idempotency_key.as_deref() {
            let parent_id = parent.as_ref().map(|parent| parent.id());
            let existing = self
                .state
                .session_agents(&request.session_id)
                .into_iter()
                .find(|agent| {
                    agent.parent_agent_id() == parent_id && agent.spawn_key() == Some(key)
                });
            if let Some(agent) = existing {
                if let Err(error) =
                    self.state
                        .start_agent_with_instructions(&agent, instructions, &spawned_by)
                {
                    return self.with_session_projection_action_result(Err(error)).await;
                }
                if let Err(error) = self
                    .admit_spawn_follow_and_prompt(&agent, peer_spawn.as_ref(), initial_prompt)
                    .await
                {
                    return self.with_session_projection_action_result(Err(error)).await;
                }
                return self
                    .with_session_projection_action_result(Ok(LocalDaemonResponse::AgentSpawned {
                        agent,
                        event_subscription_error: None,
                        deadline_ms: None,
                        branch: None,
                    }))
                    .await;
            }
        }
        let parent_limit = match parent
            .as_ref()
            .map(|parent| self.state.parent_execution_limit(&session, parent))
            .transpose()
        {
            Ok(limit) => limit,
            Err(error) => return self.with_session_projection_action_result(Err(error)).await,
        };
        let (execution_mode, permission_level) = match child_authority(
            parent_limit,
            request.execution_mode,
            request.permission_level,
            defaults,
        ) {
            Ok(authority) => authority,
            Err(error) => return self.with_session_projection_action_result(Err(error)).await,
        };
        let spawn_provider = request
            .provider
            .clone()
            .unwrap_or_else(|| defaults.provider.clone());
        let settled_kernel_ref = match self.state.settle_kernel_ref(request.kernel_ref).await {
            Ok(kernel_ref) => kernel_ref,
            Err(error) => return self.with_session_projection_action_result(Err(error)).await,
        };
        if let Err(error) = crate::agent::ensure_spawn_max_context(
            &spawn_provider,
            request.max_context_tokens,
            settled_kernel_ref.is_some() || slice_admission.slice_ids.iter().any(Option::is_some),
        ) {
            return self.with_session_projection_action_result(Err(error)).await;
        }
        let owner_user_id = self
            .state
            .room_member_user_id(&request.session_id, &caller_user_id);
        let is_local_placement =
            settled_kernel_ref.is_none() && slice_admission.slice_ids.iter().all(Option::is_none);
        let (model, effort, service_tier) = if is_local_placement {
            match self
                .state
                .resolve_new_agent_selection(
                    &owner_user_id,
                    &spawn_provider,
                    account_profile.as_deref(),
                    model,
                    model_source,
                    effort,
                    service_tier,
                    service_tier_source,
                )
                .await
            {
                Ok(selection) => selection,
                Err(error) => {
                    return self
                        .with_session_projection_action_result(Err(error
                            .for_provider_profile_requester(
                                crate::error::provider_profile_refusal::spawn_requester(
                                    request.alias.as_deref(),
                                    &spawn_provider,
                                    account_profile.as_deref(),
                                ),
                            )))
                        .await;
                }
            }
        } else {
            (model, effort, service_tier)
        };
        let mut create_request = CreateAgentRequest::new(&request.session_id, spawn_provider)
            .with_owner_user_id(owner_user_id);
        if initial_prompt.is_some() {
            create_request.peer_spawn_limit = peer_spawn.as_ref().map(|peer| peer.limit);
        }
        let create_request = match parent.as_ref() {
            Some(parent) => create_request.with_parent(parent),
            None => create_request,
        };
        // A parent's spawn always carries a key: it marks the child as the parent's own.
        let create_request = match (idempotency_key, parent.as_ref()) {
            (Some(key), _) => create_request.with_spawn_key(key),
            (None, Some(_)) => {
                create_request.with_spawn_key(format!("spawn-{:032x}", rand::random::<u128>()))
            }
            (None, None) => create_request,
        };
        let create_request = if let Some(alias) = request.alias {
            create_request.with_alias(alias)
        } else {
            create_request
        };
        let create_request = if let Some(model) = model {
            create_request.with_model(model)
        } else {
            create_request
        };
        let create_request = if let Some(effort) = effort {
            create_request.with_effort(effort)
        } else {
            create_request
        };
        let create_request = if let Some(service_tier) = service_tier {
            create_request
                .with_service_tier(service_tier)
                .with_service_tier_inherited(
                    !is_local_placement
                        && matches!(
                            service_tier_source,
                            crate::runtime::state::ModelSource::Inherited
                        ),
                )
        } else {
            create_request
        };
        let create_request = if let Some(account_profile) = account_profile {
            create_request.with_account_profile(account_profile)
        } else {
            create_request
        };
        let create_request = if let Some(execution_mode) = execution_mode {
            create_request.with_execution_mode_override(execution_mode)
        } else {
            create_request
        };
        let create_request = if let Some(permission_level) = permission_level {
            create_request.with_permission_level_override(permission_level)
        } else {
            create_request
        };
        let create_request = create_request.with_max_context_tokens(request.max_context_tokens);
        let requested_worktree_for_scope = request.worktree_id.clone();
        let create_request = if let Some(worktree_id) = request.worktree_id {
            create_request.with_worktree(worktree_id)
        } else {
            create_request
        };
        let slice_ref_for_agent = match slice_admission.slice_ids.as_slice() {
            [slice_ref] => slice_ref.clone(),
            _ => {
                return self
                    .with_session_projection_action_result(Err(DaemonError::InternalInvariant {
                        operation: "agent.spawn",
                        message: "slice admission target count mismatch".to_string(),
                    }))
                    .await;
            }
        };
        let slice_kernel_ref = match slice_ref_for_agent.as_deref() {
            Some(slice_ref) => {
                let session = match self.state.session_snapshot(&request.session_id).await {
                    Ok(session) => session,
                    Err(error) => {
                        return self.with_session_projection_action_result(Err(error)).await;
                    }
                };
                let requested_worktree_id = requested_worktree_for_scope
                    .as_deref()
                    .unwrap_or_else(|| session.worktree_id());
                let scope_result = self
                    .state
                    .ensure_slice_worktree_scope(
                        slice_ref,
                        session.workspace_id(),
                        requested_worktree_id,
                    )
                    .await;
                if let Err(error) = scope_result {
                    return self.with_session_projection_action_result(Err(error)).await;
                }
                match self.state.resolve_slice_worker_kernel_ref(slice_ref).await {
                    Ok(kernel_ref) => Some(kernel_ref),
                    Err(error) => {
                        return self.with_session_projection_action_result(Err(error)).await;
                    }
                }
            }
            None => None,
        };
        let create_request = if let Some(kernel_ref) = slice_kernel_ref.or(settled_kernel_ref) {
            create_request.with_kernel(kernel_ref)
        } else {
            create_request
        };
        let create_request = if let Some(placement) = request.worktree_placement {
            create_request.with_worktree_placement(placement)
        } else {
            create_request
        };
        let result = match self.state.spawn_agent(create_request).await {
            Ok(agent) => {
                let session_id = agent.session_id().to_string();
                if let Some(slice_ref) = slice_ref_for_agent {
                    let agent_id = agent.id().to_string();
                    let attached = self
                        .state
                        .attach_slice_agent(&slice_ref, &session_id, &agent_id)
                        .await
                        .and_then(|slice| slice.ok_or(DaemonError::AgentNotFound { agent_id }));
                    if let Err(error) = attached {
                        return self.with_session_projection_action_result(Err(error)).await;
                    }
                }
                if let Err(error) =
                    self.state
                        .start_agent_with_instructions(&agent, instructions, &spawned_by)
                {
                    return self.with_session_projection_action_result(Err(error)).await;
                }
                if let Err(error) = self
                    .admit_spawn_follow_and_prompt(&agent, peer_spawn.as_ref(), initial_prompt)
                    .await
                {
                    return self.with_session_projection_action_result(Err(error)).await;
                }
                // A person's new agent becomes the focus and gets the session's
                // foreground App, like any focus change. An agent-initiated
                // spawn does not: it would bind without authorization.
                #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
                if caller_metaagent_id.is_none() {
                    self.state.bind_foreground_app(&session_id).await;
                }
                if caller_metaagent_id.is_none() && !agent.is_metaagent() {
                    let _ = self
                        .state
                        .inject_metaagent_agent_lifecycle_event_for_agent(
                            &session_id,
                            &agent,
                            "agent.spawned",
                        )
                        .await;
                }
                match self.reconcile_room_environment_actors_if_started(&session_id) {
                    Ok(()) => self.state.session_snapshot(&session_id).await.map(|_| {
                        LocalDaemonResponse::AgentSpawned {
                            agent,
                            event_subscription_error: None,
                            deadline_ms: None,
                            branch: None,
                        }
                    }),
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        };
        self.with_session_projection_action_result(result).await
    }

    async fn admit_spawn_follow_and_prompt(
        &self,
        agent: &crate::agent::AgentInstance,
        peer_spawn: Option<&crate::local::PeerSpawnOrigin>,
        initial_prompt: Option<(&str, String)>,
    ) -> Result<(), DaemonError> {
        // Register the follower before dispatch so a fast first turn still reports its result.
        if let Some(peer) = peer_spawn {
            if let Some(follow) = peer.follow.clone() {
                self.state.follow_spawned_room_peer(
                    &peer.kernel_id,
                    &peer.owner_id,
                    follow,
                    agent.session_id(),
                    agent.id(),
                )?;
            }
        }
        if let Some((author, task)) = initial_prompt {
            self.state.start_spawn_prompt(agent, author, task).await?;
        }
        Ok(())
    }

    pub async fn spawn_agents(
        &self,
        request: SpawnAgentsRequest,
        caller_user_id: String,
        caller_metaagent_id: Option<String>,
        connection_class: Option<KernelConnectionClass>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        if let Err(error) = self.state.authorize_placement() {
            return self.with_session_projection_action_result(Err(error)).await;
        }
        if caller_metaagent_id.is_none() && request.agents.len() > Self::MAX_BATCH_SPAWN_AGENTS {
            return self
                .with_session_projection_action_result(Err(DaemonError::LocalTransport {
                    operation: "agents.spawn",
                    message: format!(
                        "batch spawn is limited to {} agents per request",
                        Self::MAX_BATCH_SPAWN_AGENTS
                    ),
                }))
                .await;
        }
        // New agents belong to the room member the caller is.
        let member_user_id = self
            .state
            .room_member_user_id(&request.session_id, &caller_user_id);
        if request.agents.is_empty() {
            let projection_action = self
                .state
                .session_snapshot(&request.session_id)
                .await
                .ok()
                .map(SessionProjectionAction::Update);
            return (
                Ok(LocalDaemonResponse::AgentsSpawned {
                    agents: Vec::new(),
                    event_subscription_error: None,
                }),
                projection_action,
            );
        }
        let session = match self.state.session_snapshot(&request.session_id).await {
            Ok(session) => session,
            Err(error) => return self.with_session_projection_action_result(Err(error)).await,
        };
        let slice_admission = match self
            .state
            .guard_slice_execution(
                Some(&request.session_id),
                request
                    .agents
                    .iter()
                    .map(|item| (item.slice_ref.as_deref(), item.kernel_ref.as_deref())),
                "agents.spawn",
            )
            .await
        {
            Ok(guards) => guards,
            Err(error) => return self.with_session_projection_action_result(Err(error)).await,
        };
        if let Err(error) = self.state.authorize_placement() {
            return self.with_session_projection_action_result(Err(error)).await;
        }
        let defaults = session.agent_defaults();
        let default_provider = defaults.provider.clone();
        let default_model = defaults.model.clone();
        let default_effort = defaults.effort.clone();
        let default_service_tier = defaults.service_tier.clone();
        let default_account_profile = defaults.account_profile.clone();
        let room_agents = self.state.session_agents(&request.session_id);
        let parent = caller_metaagent_id
            .as_deref()
            .and_then(|id| room_agents.iter().find(|agent| agent.id() == id).cloned());
        let parent_limit = match parent
            .as_ref()
            .map(|parent| self.state.parent_execution_limit(&session, parent))
            .transpose()
        {
            Ok(limit) => limit,
            Err(error) => return self.with_session_projection_action_result(Err(error)).await,
        };
        let workspace_id = session.workspace_id().to_string();
        let default_worktree_id = session.worktree_id().to_string();

        if slice_admission.slice_ids.len() != request.agents.len() {
            return self
                .with_session_projection_action_result(Err(DaemonError::InternalInvariant {
                    operation: "agents.spawn",
                    message: "slice admission target count mismatch".to_string(),
                }))
                .await;
        }
        let mut slice_kernel_refs = HashMap::<String, String>::new();
        let mut create_requests = Vec::with_capacity(request.agents.len());
        let mut slice_refs_for_agents = Vec::with_capacity(request.agents.len());
        let mut instructions_for_agents = Vec::with_capacity(request.agents.len());
        for (item, slice_ref_for_agent) in
            request.agents.into_iter().zip(&slice_admission.slice_ids)
        {
            if item.metaagent {
                return self
                    .with_session_projection_action_result(Err(DaemonError::LocalTransport {
                        operation: "agents.spawn",
                        message: "creating separate metaagents is deprecated; send `/meta <task>` to a regular agent to enter meta mode".to_string(),
                    }))
                    .await;
            }
            let same_provider = item
                .provider
                .as_deref()
                .is_none_or(|provider| provider == default_provider);
            let model_source = requested_model_source(item.model.is_some());
            let model = item
                .model
                .or_else(|| same_provider.then(|| default_model.clone()).flatten());
            let effort = item
                .effort
                .or_else(|| same_provider.then(|| default_effort.clone()).flatten());
            let service_tier_source = if item.service_tier.is_some() {
                crate::runtime::state::ModelSource::Named
            } else {
                crate::runtime::state::ModelSource::Inherited
            };
            let service_tier = item.service_tier.or_else(|| {
                same_provider
                    .then(|| default_service_tier.clone())
                    .flatten()
            });
            let (execution_mode, permission_level) = match child_authority(
                parent_limit,
                item.execution_mode,
                item.permission_level,
                defaults,
            ) {
                Ok(authority) => authority,
                Err(error) => return self.with_session_projection_action_result(Err(error)).await,
            };
            let requested_worktree_for_scope = item.worktree_id.clone();
            let slice_ref_for_agent = slice_ref_for_agent.clone();
            let slice_kernel_ref = match slice_ref_for_agent.clone() {
                Some(slice_ref) => {
                    let requested_worktree_id = requested_worktree_for_scope
                        .as_deref()
                        .unwrap_or(default_worktree_id.as_str());
                    if let Err(error) = self
                        .state
                        .ensure_slice_worktree_scope(
                            &slice_ref,
                            &workspace_id,
                            requested_worktree_id,
                        )
                        .await
                    {
                        return self.with_session_projection_action_result(Err(error)).await;
                    }
                    match slice_kernel_refs.get(&slice_ref) {
                        Some(kernel_ref) => Some(kernel_ref.clone()),
                        None => {
                            match self.state.resolve_slice_worker_kernel_ref(&slice_ref).await {
                                Ok(kernel_ref) => {
                                    slice_kernel_refs.insert(slice_ref, kernel_ref.clone());
                                    Some(kernel_ref)
                                }
                                Err(error) => {
                                    return self
                                        .with_session_projection_action_result(Err(error))
                                        .await;
                                }
                            }
                        }
                    }
                }
                None => None,
            };

            let item_provider = item
                .provider
                .clone()
                .unwrap_or_else(|| default_provider.clone());
            let item_account_profile = item.account_profile.clone().or_else(|| {
                same_provider
                    .then(|| default_account_profile.clone())
                    .flatten()
            });
            let settled_kernel_ref = match self.state.settle_kernel_ref(item.kernel_ref).await {
                Ok(kernel_ref) => kernel_ref,
                Err(error) => {
                    return self.with_session_projection_action_result(Err(error)).await;
                }
            };
            let is_local_placement = slice_kernel_ref.is_none() && settled_kernel_ref.is_none();
            let (model, effort, service_tier) = if is_local_placement {
                match self
                    .state
                    .resolve_new_agent_selection(
                        &member_user_id,
                        &item_provider,
                        item_account_profile.as_deref(),
                        model,
                        model_source,
                        effort,
                        service_tier,
                        service_tier_source,
                    )
                    .await
                {
                    Ok(selection) => selection,
                    Err(error) => {
                        return self
                            .with_session_projection_action_result(Err(error
                                .for_provider_profile_requester(
                                    crate::error::provider_profile_refusal::spawn_requester(
                                        item.alias.as_deref(),
                                        &item_provider,
                                        item_account_profile.as_deref(),
                                    ),
                                )))
                            .await;
                    }
                }
            } else {
                (model, effort, service_tier)
            };
            if let Err(error) = crate::agent::ensure_spawn_max_context(
                &item_provider,
                item.max_context_tokens,
                settled_kernel_ref.is_some() || slice_kernel_ref.is_some(),
            ) {
                return self.with_session_projection_action_result(Err(error)).await;
            }
            match item
                .instructions
                .as_deref()
                .map(crate::agent::checked_agent_instructions)
                .transpose()
            {
                Ok(instructions) => instructions_for_agents.push(instructions),
                Err(error) => return self.with_session_projection_action_result(Err(error)).await,
            }
            let mut create_request = CreateAgentRequest::new(&request.session_id, item_provider)
                .with_max_context_tokens(item.max_context_tokens)
                .with_owner_user_id(member_user_id.clone());
            if let Some(metaagent_id) = caller_metaagent_id.as_deref() {
                create_request = create_request.with_parent_agent_id(metaagent_id);
            }
            if let Some(alias) = item.alias {
                create_request = create_request.with_alias(alias);
            }
            if let Some(model) = model {
                create_request = create_request.with_model(model);
            }
            if let Some(effort) = effort {
                create_request = create_request.with_effort(effort);
            }
            if let Some(service_tier) = service_tier {
                create_request = create_request
                    .with_service_tier(service_tier)
                    .with_service_tier_inherited(
                        !is_local_placement
                            && matches!(
                                service_tier_source,
                                crate::runtime::state::ModelSource::Inherited
                            ),
                    );
            }
            if let Some(account_profile) = item_account_profile {
                create_request = create_request.with_account_profile(account_profile);
            }
            if let Some(execution_mode) = execution_mode {
                create_request = create_request.with_execution_mode_override(execution_mode);
            }
            if let Some(permission_level) = permission_level {
                create_request = create_request.with_permission_level_override(permission_level);
            }
            if let Some(worktree_id) = item.worktree_id {
                create_request = create_request.with_worktree(worktree_id);
            }
            if let Some(kernel_ref) = slice_kernel_ref.or(settled_kernel_ref) {
                create_request = create_request.with_kernel(kernel_ref);
            }
            if let Some(placement) = item.worktree_placement {
                create_request = create_request.with_worktree_placement(placement);
            }
            create_requests.push(create_request);
            slice_refs_for_agents.push(slice_ref_for_agent);
        }
        let agents = match self
            .state
            .spawn_agents(create_requests, &caller_user_id, &slice_refs_for_agents)
            .await
        {
            Ok(agents) => agents,
            Err(error) => {
                // A worker-backed failure may have created and then rolled back
                // agents. Publish the recovered state even though the request failed.
                let projection = self
                    .state
                    .session_snapshot(&request.session_id)
                    .await
                    .ok()
                    .map(SessionProjectionAction::Update);
                return (Err(error), projection);
            }
        };
        let spawned_by = settings_context(caller_metaagent_id.as_deref(), connection_class, None);
        for (agent, instructions) in agents.iter().zip(instructions_for_agents) {
            if self.state.owned.agent_store.get_agent(agent.id()).is_err() {
                continue;
            }
            if let Err(error) =
                self.state
                    .start_agent_with_instructions(agent, instructions, &spawned_by)
            {
                return self.with_session_projection_action_result(Err(error)).await;
            }
        }
        let slice_attachments = agents
            .iter()
            .zip(slice_refs_for_agents.iter())
            .filter_map(|(agent, slice_ref)| {
                slice_ref
                    .as_ref()
                    .map(|slice_ref| crate::slice::SliceAgentAttachment {
                        slice_ref: slice_ref.clone(),
                        session_id: agent.session_id().to_string(),
                        agent_id: agent.id().to_string(),
                    })
            })
            .collect::<Vec<_>>();
        if let Err(error) = self.state.attach_slice_agents(slice_attachments).await {
            return self.with_session_projection_action_result(Err(error)).await;
        }
        // Only the last (focus) agent of a person's batch gets the foreground App.
        #[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
        if caller_metaagent_id.is_none() {
            self.state.bind_foreground_app(&request.session_id).await;
        }
        if caller_metaagent_id.is_none() {
            let _ = self
                .state
                .inject_metaagent_agent_lifecycle_event_for_agents(
                    &request.session_id,
                    &agents,
                    "agents.spawned",
                )
                .await;
        }
        if let Err(error) = self.reconcile_room_environment_actors_if_started(&request.session_id) {
            return self.with_session_projection_action_result(Err(error)).await;
        }
        self.with_session_projection_action_result(Ok(LocalDaemonResponse::AgentsSpawned {
            agents,
            event_subscription_error: None,
        }))
        .await
    }

    pub async fn undo_turn(
        &self,
        request: UndoTurnRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = self
            .state
            .undo_turn(request, &caller_user_id)
            .await
            .map(|result| LocalDaemonResponse::TurnUndone { result });
        self.with_session_projection_action_result(result).await
    }

    pub async fn fork_agent(
        &self,
        request: ForkAgentRequest,
        caller_user_id: String,
        caller_agent_id: Option<String>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let forked = self
            .state
            .fork_agent(request, caller_user_id, caller_agent_id.as_deref())
            .await;
        let result = match forked {
            Ok((source_agent_id, agent, provider_run, session)) => {
                match self.reconcile_room_environment_actors_if_started(session.id()) {
                    Ok(()) => Ok(LocalDaemonResponse::AgentForked {
                        source_agent_id,
                        agent,
                        provider_run: provider_run.into(),
                        session,
                    }),
                    Err(error) => Err(error),
                }
            }
            Err(error) => Err(error),
        };
        self.with_session_projection_action_result(result).await
    }

    pub async fn hide_agent(
        &self,
        request: crate::local::HideAgentRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = match self.state.hide_agent_in_session(&request, &caller_user_id) {
            Ok(agent) => {
                if agent.parent_agent_id().is_some() {
                    self.state.publish_changed_agent_trees();
                }
                self.state
                    .session_snapshot(&request.session_id)
                    .await
                    .map(|session| LocalDaemonResponse::AgentHidden { session, agent })
            }
            Err(error) => Err(error),
        };
        self.with_session_projection_action_result(result).await
    }

    pub async fn hide_sub_agents(
        &self,
        request: crate::local::HideSubAgentsRequest,
        caller_user_id: String,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = match self
            .state
            .hide_sub_agents_in_session(&request, &caller_user_id)
        {
            Ok(affected_agent_ids) => {
                self.state.publish_changed_agent_trees();
                Ok(LocalDaemonResponse::SubAgentsHidden {
                    session_id: request.session_id,
                    agent_id: request.agent_id,
                    hidden: request.hidden,
                    affected_agent_ids,
                })
            }
            Err(error) => Err(error),
        };
        self.with_session_projection_action_result(result).await
    }

    pub async fn destroy_agent(
        &self,
        request: DestroyAgentRequest,
        caller_user_id: String,
        caller_is_metaagent: bool,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = match self
            .state
            .destroy_agent_in_session(&request.session_id, &request.agent_id, &caller_user_id)
            .await
        {
            Ok(agent) => {
                let session_id = agent.session_id().to_string();
                if !caller_is_metaagent && !agent.is_metaagent() {
                    let _ = self
                        .state
                        .inject_metaagent_agent_lifecycle_event_for_agent(
                            &session_id,
                            &agent,
                            "agent.deleted",
                        )
                        .await;
                }
                self.reconcile_room_environment_actors_if_started(&session_id)
                    .map(|_| LocalDaemonResponse::AgentDestroyed { agent })
            }
            Err(error) => Err(error),
        };
        (result, None)
    }

    pub async fn delete_finished_agents(
        &self,
        request: DeleteFinishedAgentsRequest,
        caller_user_id: String,
        caller_metaagent_id: Option<String>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<SessionProjectionAction>,
    ) {
        let result = match self
            .state
            .delete_finished_agents_in_session(
                &request.session_id,
                &request.agent_id,
                &caller_user_id,
                caller_metaagent_id.as_deref(),
                request.dry_run,
            )
            .await
        {
            Ok((deleted, kept)) => {
                if !request.dry_run && !deleted.is_empty() {
                    let mut touched_rooms = std::collections::BTreeSet::new();
                    touched_rooms.insert(request.session_id.clone());
                    for entry in &deleted {
                        touched_rooms.insert(entry.session_id.clone());
                    }
                    let mut refresh_error = None;
                    for room_id in touched_rooms {
                        if let Err(error) =
                            self.reconcile_room_environment_actors_if_started(&room_id)
                        {
                            refresh_error = Some(error);
                            break;
                        }
                    }
                    match refresh_error {
                        Some(error) => Err(error),
                        None => Ok(LocalDaemonResponse::FinishedAgentsDeleted {
                            dry_run: request.dry_run,
                            deleted,
                            kept,
                        }),
                    }
                } else {
                    Ok(LocalDaemonResponse::FinishedAgentsDeleted {
                        dry_run: request.dry_run,
                        deleted,
                        kept,
                    })
                }
            }
            Err(error) => Err(error),
        };
        (result, None)
    }

    /// Build outside the Room lock, then check membership and the person's choice
    /// under the same read guard through publication. A removed Room stays absent.
    pub(in crate::runtime::session_actor) fn refresh_after_deletion(
        &self,
        id: &str,
        rooms: &crate::runtime::projection::SessionStateProjectionStore,
        agents: &crate::runtime::projection::AgentRuntimeProjectionStore,
    ) -> Result<(), DaemonError> {
        use crate::runtime::projection::publish_session_runtime_projection;
        let owned = &self.state.owned;
        let mut snapshot = match owned.session_snapshot_without_projection_update(id) {
            Ok(session) => session,
            Err(DaemonError::SessionNotFound { .. }) => return Ok(()),
            Err(error) => return Err(error),
        };
        let changed = owned.session_store.with_live_session(id, |live| {
            if live.status() == crate::session::SessionStatus::Ended {
                return false;
            }
            // Room copies do not own membership. Another deletion can have
            // finished since the snapshot read the agent store.
            let mut members = owned.agent_store.get_session_agents(id);
            owned.clear_focus_on_stopped_deadline_agents(id, &mut members);
            snapshot.set_agents(members);
            if snapshot.focused_agent_id() != live.focused_agent_id() {
                snapshot.set_focused_agent(live.focused_agent_id().map(str::to_owned));
            }
            let changed = publish_session_runtime_projection(
                &owned.session_projection,
                &owned.agent_runtime_projection,
                &snapshot,
            );
            publish_session_runtime_projection(rooms, agents, &snapshot);
            changed
        });
        if changed == Some(true) {
            owned.publish_outside_run_states(Some(id));
            owned.runtime_projection_changes.record_change();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::state::SettingsOrigin;

    #[test]
    fn a_settings_call_is_the_agents_the_outside_agents_or_the_persons() {
        let origin = |agent: Option<&str>, class| settings_context(agent, class, None).origin;
        assert_eq!(
            origin(Some("agent-1"), Some(KernelConnectionClass::KernelAgent)),
            SettingsOrigin::Agent("agent-1".into())
        );
        assert_eq!(
            origin(None, Some(KernelConnectionClass::ExternalAgent)),
            SettingsOrigin::ExternalAgent,
            "an outside agent acts for the person through its grant"
        );
        assert_eq!(
            origin(None, Some(KernelConnectionClass::Terminal)),
            SettingsOrigin::Person
        );
        assert_eq!(origin(None, None), SettingsOrigin::Person);
    }
}
