// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::HashSet;

use crate::durable_state::DurableKernelStateStore;
use crate::error::DaemonError;
use crate::extension::{ExtensionGrant, ExtensionKind, RemoteExtensionManifestSyncStatus};
use crate::provider::{
    AgentExecutionMode, AgentPermissionLevel, ExternalProviderImportMetadata, ProviderResumeState,
};
use crate::session::{RuntimeSession, SessionService, SessionStatus};

use super::{
    calculate_agent_layout, generate_agent_ref, recalculate_positions, AgentInstance, AgentState,
    AgentStore, AgentSubstituteProfile, CreateAgentRequest, FailedRequest, GridPosition,
    RemoteAgentBinding, UsageLimitStop,
};

/// The source of a record that changes only a leased agent's worker run.
pub const REMOTE_WORKER_RUN_CHANGED: &str = "remote_worker_run_changed";

#[derive(Debug, Clone)]
pub struct AgentService {
    store: AgentStore,
    /// The kernel's durable state. A service without it (bare unit tests) has no lifecycle work.
    durable_state: Option<DurableKernelStateStore>,
    pub outside_events: Option<crate::durable_state::DurableKernelStateStore>,
}

impl AgentService {
    pub fn new() -> Self {
        Self {
            store: AgentStore::new(),
            durable_state: None,
            outside_events: None,
        }
    }

    /// A restarted home resumes a leased turn against the worker run its binding names,
    /// so every change of that run is written as the agent's durable update. The same state
    /// tells admission which children still hold lifecycle work.
    pub fn with_durable_state(mut self, state: DurableKernelStateStore) -> Self {
        self.durable_state = Some(state);
        self
    }

    /// Create a new agent in a session
    pub fn create_agent(
        &mut self,
        request: CreateAgentRequest,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        self.create_agents_with_operation(vec![request], sessions, "create agent")?
            .into_iter()
            .next()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "create agent",
                message: "single-agent create returned no agent".to_string(),
            })
    }

    pub fn create_agents(
        &mut self,
        requests: Vec<CreateAgentRequest>,
        sessions: &mut SessionService,
    ) -> Result<Vec<AgentInstance>, DaemonError> {
        self.create_agents_with_operation(requests, sessions, "create agents")
    }

    /// The agent `request` would create now. It is not in the Room: `create_placed_agent` puts
    /// it there once its worker has it.
    pub fn draft_agent(
        &mut self,
        request: CreateAgentRequest,
        sessions: &SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        let mut drafts = self.admit_agents(vec![request], sessions, "create agent")?;
        Ok(drafts.remove(0))
    }

    /// Creates the drafted agent with its worker. The Room is checked again: it may have ended,
    /// or taken the alias, while the worker answered.
    pub fn create_placed_agent(
        &mut self,
        request: CreateAgentRequest,
        draft: &AgentInstance,
        binding: RemoteAgentBinding,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        let take_focus = Self::may_focus(&request, sessions);
        let mut agent = self
            .admit_agents(vec![request], sessions, "create agent")?
            .remove(0);
        agent.take_identity(draft);
        agent.set_remote_execution(Some(binding));
        Ok(self
            .insert_admitted_agents(vec![agent], take_focus, sessions)?
            .remove(0))
    }

    fn may_focus(request: &CreateAgentRequest, sessions: &SessionService) -> bool {
        match request.focus {
            super::SpawnFocus::Normal => true,
            super::SpawnFocus::IfUnchanged(generation) => {
                generation == sessions.active_focus_generation(&request.session_id)
            }
            super::SpawnFocus::AfterBatch => false,
        }
    }

    fn create_agents_with_operation(
        &mut self,
        requests: Vec<CreateAgentRequest>,
        sessions: &mut SessionService,
        operation: &'static str,
    ) -> Result<Vec<AgentInstance>, DaemonError> {
        let take_focus = requests
            .first()
            .is_some_and(|request| Self::may_focus(request, sessions));
        let agents = self.admit_agents(requests, sessions, operation)?;
        self.insert_admitted_agents(agents, take_focus, sessions)
    }

    fn admit_agents(
        &mut self,
        mut requests: Vec<CreateAgentRequest>,
        sessions: &SessionService,
        operation: &'static str,
    ) -> Result<Vec<AgentInstance>, DaemonError> {
        for request in &mut requests {
            request.alias = normalize_agent_alias(request.alias.take());
        }
        let Some(first) = requests.first() else {
            return Ok(Vec::new());
        };
        let session_id = first.session_id.clone();
        if requests
            .iter()
            .any(|request| request.session_id.as_str() != session_id)
        {
            return Err(DaemonError::LocalTransport {
                operation,
                message: "batch create requires all agents to target the same session".to_string(),
            });
        }

        let session = sessions.get_session(&session_id)?;
        if session.status() == SessionStatus::Ended {
            return Err(DaemonError::SessionOperationNotAllowed {
                session_id,
                status: session.status(),
                operation,
            });
        }
        // A thread has one root. Only its own tree may grow inside its hidden Room.
        if session.assistant().is_some() {
            let empty = self.get_session_agents(session.id()).is_empty();
            let allowed = if empty {
                requests.len() == 1 && first.parent_agent_id.is_none()
            } else {
                requests.iter().all(|request| {
                    request
                        .parent_agent_id
                        .as_ref()
                        .and_then(|edge| self.store.get(edge.agent_id()))
                        .is_some_and(|parent| parent.session_id() == session.id())
                })
            };
            if !allowed {
                return Err(crate::room_exec::error(
                    "assistant_refused",
                    "an assistant thread has one root; start a helper with chariox.agents.run",
                ));
            }
        }

        let mut aliases = self.store.session_aliases(session.id());
        let new_count = requests.len();

        for request in &requests {
            self.check_authority_limit(request, &session, |id| sessions.get_session(id).ok())?;
            if request.role == crate::agent::AgentRole::Meta {
                return Err(DaemonError::LocalTransport {
                    operation,
                    message: "creating separate metaagents is deprecated; create a regular agent and send `/meta <task>` to enter meta mode".to_string(),
                });
            }
            if let Some(alias) = request.alias.as_deref() {
                if self.is_alias_taken(session.id(), alias) {
                    return Err(DaemonError::AgentAliasConflict {
                        session_id: session.id().to_string(),
                        alias: alias.to_string(),
                    });
                }
                let normalized = alias.trim().to_lowercase();
                if !aliases.insert(normalized) {
                    return Err(DaemonError::AgentAliasConflict {
                        session_id: session.id().to_string(),
                        alias: alias.to_string(),
                    });
                }
            }
        }

        let agent_ids = self.store.next_agent_ids(new_count);
        let mut created_agents = Vec::with_capacity(new_count);
        for (agent_id, request) in agent_ids.into_iter().zip(requests.into_iter()) {
            let agent_ref = generate_agent_ref();
            let alias = request
                .alias
                .or_else(|| Some(self.next_default_alias(&request.session_id, &mut aliases)));
            let mut agent = AgentInstance::new(
                agent_id,
                agent_ref,
                request.session_id,
                alias,
                request.provider,
                request.model,
                request.effort,
                request.worktree_id,
                GridPosition::new(0, 0, 1, 1),
            );
            agent.set_owner_user_id(request.owner_user_id);
            agent.set_parent_agent(request.parent_agent_id);
            agent.set_spawn_key(request.spawn_key);
            agent.set_peer_spawn_limit(request.peer_spawn_limit);
            agent.set_answers_visitor(request.answers_visitor);
            agent.set_works_for_a_guest(request.works_for_a_guest);
            agent.set_role(request.role);
            agent.set_service_tier(request.service_tier);
            agent.set_service_tier_inherited(request.service_tier_inherited);
            agent.set_account_profile(request.account_profile);
            agent.set_execution_mode_override(request.execution_mode_override);
            agent.set_permission_level_override(request.permission_level_override);
            agent.set_max_context_tokens(request.max_context_tokens);
            created_agents.push(agent);
        }
        Ok(created_agents)
    }

    fn insert_admitted_agents(
        &mut self,
        created_agents: Vec<AgentInstance>,
        take_focus: bool,
        sessions: &mut SessionService,
    ) -> Result<Vec<AgentInstance>, DaemonError> {
        let Some(first) = created_agents.first() else {
            return Ok(created_agents);
        };
        let session = sessions.get_session(first.session_id())?;
        let new_focus_target = new_agent_focus_target(&created_agents)
            .filter(|_| take_focus)
            .map(|agent| agent.id().to_string());
        let focused_agent_id = new_focus_target
            .clone()
            .or_else(|| session.focused_agent_id().map(str::to_string));
        let created_agents = self.store.insert_session_batch_and_apply_layout(
            session.id(),
            created_agents,
            focused_agent_id.as_deref(),
        );
        if let Some(new_focus_target) = new_focus_target {
            sessions.set_focused_agent(session.id(), Some(new_focus_target))?;
        }

        for agent in &created_agents {
            self.publish_outside_membership(agent, crate::local::EventSessionState::AgentAdded)?;
        }
        Ok(created_agents)
    }

    /// Check the parent's current authority where the child is created.
    fn check_authority_limit(
        &self,
        request: &CreateAgentRequest,
        session: &RuntimeSession,
        find_room: impl Fn(&str) -> Option<RuntimeSession>,
    ) -> Result<(), DaemonError> {
        let Some(edge) = request.parent_agent_id.as_ref() else {
            return Ok(());
        };
        let parent = self.get_agent(edge.agent_id())?;
        let parent_room = if parent.session_id() == session.id() {
            session.clone()
        } else {
            find_room(parent.session_id()).ok_or_else(|| DaemonError::SessionNotFound {
                session_id: parent.session_id().to_owned(),
            })?
        };
        let limit = crate::session::effective_agent_execution_config_with_parents(
            &parent_room,
            &parent,
            |id| self.get_agent(id).ok(),
            find_room,
        );
        super::authority_limit::check_spawn(request, limit)
    }

    pub fn create_agent_for_session(
        &mut self,
        request: CreateAgentRequest,
        session: &RuntimeSession,
    ) -> Result<AgentInstance, DaemonError> {
        let mut request = request;
        request.alias = normalize_agent_alias(request.alias.take());
        if session.status() == SessionStatus::Ended {
            return Err(DaemonError::SessionOperationNotAllowed {
                session_id: request.session_id.clone(),
                status: session.status(),
                operation: "create agent",
            });
        }

        self.check_authority_limit(&request, session, |_| None)?;

        // Validate alias uniqueness within session
        if let Some(ref alias) = request.alias {
            if self.is_alias_taken(&request.session_id, alias) {
                return Err(DaemonError::AgentAliasConflict {
                    session_id: request.session_id.clone(),
                    alias: alias.clone(),
                });
            }
        }

        // Calculate position for new agent
        let position = self.calculate_position_for_new_agent(&request.session_id);

        let alias = request.alias.or_else(|| {
            let mut taken = self.store.session_aliases(&request.session_id);
            Some(self.next_default_alias(&request.session_id, &mut taken))
        });

        // Create agent
        let agent_ref = generate_agent_ref();
        let mut agent = AgentInstance::new(
            self.store.next_agent_id(),
            agent_ref,
            request.session_id,
            alias,
            request.provider,
            request.model,
            request.effort,
            request.worktree_id,
            position,
        );
        agent.set_owner_user_id(request.owner_user_id);
        agent.set_parent_agent(request.parent_agent_id);
        agent.set_spawn_key(request.spawn_key);
        agent.set_peer_spawn_limit(request.peer_spawn_limit);
        agent.set_answers_visitor(request.answers_visitor);
        agent.set_works_for_a_guest(request.works_for_a_guest);
        if request.role == crate::agent::AgentRole::Meta {
            return Err(DaemonError::LocalTransport {
                operation: "create agent",
                message: "creating separate metaagents is deprecated; create a regular agent and send `/meta <task>` to enter meta mode".to_string(),
            });
        }
        agent.set_role(request.role);
        agent.set_service_tier(request.service_tier);
        agent.set_service_tier_inherited(request.service_tier_inherited);
        agent.set_account_profile(request.account_profile);
        agent.set_execution_mode_override(request.execution_mode_override);
        agent.set_permission_level_override(request.permission_level_override);
        agent.set_max_context_tokens(request.max_context_tokens);
        let agent_id = agent.id().to_string();
        let session_id = agent.session_id().to_string();

        self.store.insert(agent);

        self.store
            .apply_session_layout_and_focus(&session_id, Some(&agent_id));
        let agent = self
            .store
            .get(&agent_id)
            .cloned()
            .expect("new agent should be stored");
        Ok(agent)
    }

    pub fn has_pending_profile(&self, agent_id: &str) -> bool {
        self.store
            .get(agent_id)
            .is_some_and(|agent| agent.pending_profile().is_some())
    }

    pub fn restore_agent(&mut self, agent: AgentInstance) -> AgentInstance {
        self.store.insert_restored(agent)
    }

    /// Changes the owner of an agent that still belongs to `old`, and nothing else.
    pub fn enroll_agent_owner(&mut self, agent_id: &str, old: &str, owner: &str) {
        if let Some(agent) = self.store.get_mut(agent_id) {
            if agent.owner_user_id() == old {
                agent.set_owner_user_id(owner);
            }
        }
    }

    pub fn materialize_publication_agent(
        &mut self,
        agent: AgentInstance,
        session_id: &str,
        owner_user_id: Option<&str>,
    ) -> AgentInstance {
        let mut agent = agent.materialized_for_publication_runtime(
            self.store.next_agent_id(),
            generate_agent_ref(),
            session_id,
        );
        if let Some(owner_user_id) = owner_user_id {
            agent.set_owner_user_id(owner_user_id);
        }
        self.store.insert(agent)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn materialize_workflow_runtime_agent(
        &mut self,
        agent: AgentInstance,
        session_id: &str,
        worktree_id: &str,
    ) -> AgentInstance {
        self.materialize_workflow_runtime_agent_by_agent(agent, session_id, worktree_id, None)
    }

    pub fn materialize_workflow_runtime_agent_by_agent(
        &mut self,
        agent: AgentInstance,
        session_id: &str,
        worktree_id: &str,
        creator: Option<&str>,
    ) -> AgentInstance {
        // A workflow instance copy must never reuse the source agent's visible
        // alias; allocate a deterministic user-facing alias by appending the
        // next available numeric suffix (e.g. `pr-reviewer` -> `pr-reviewer-2`).
        // Runtime ids/refs stay internal and are freshly minted below.
        let copied_alias = agent
            .alias()
            .map(|source_alias| self.next_workflow_copy_alias(session_id, source_alias));
        let mut agent = agent.materialized_for_workflow_runtime(
            self.store.next_agent_id(),
            generate_agent_ref(),
            session_id,
            worktree_id,
        );
        agent.set_parent_agent(creator.map(crate::agent::AgentRef::local));
        if let Some(copied_alias) = copied_alias {
            agent.set_alias(Some(copied_alias));
        }
        self.store.insert(agent)
    }

    /// Allocate the next collision-free visible alias for a workflow instance
    /// copy of `base_alias` within `session_id`. Copies start at `-2` and skip
    /// any alias already present in the session (including the source alias and
    /// earlier copies).
    fn next_workflow_copy_alias(&self, session_id: &str, base_alias: &str) -> String {
        let taken: std::collections::HashSet<String> = self
            .store
            .get_by_session(session_id)
            .into_iter()
            .filter_map(|agent| agent.alias().map(str::to_string))
            .collect();
        let mut suffix: u64 = 2;
        loop {
            let candidate = format!("{base_alias}-{suffix}");
            if !taken.contains(&candidate) {
                return candidate;
            }
            suffix = suffix.saturating_add(1);
        }
    }

    pub fn remove_workflow_runtime_agent(
        &mut self,
        agent_id: &str,
        is_processing: bool,
    ) -> Option<AgentInstance> {
        let agent = self.store.get(agent_id)?;
        if agent.visible_in_freeform() || is_processing {
            return None;
        }
        self.store.remove(agent_id)
    }

    pub fn destroy_workflow_runtime_agent(
        &mut self,
        agent_id: &str,
        is_processing: bool,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        if agent.visible_in_freeform() || is_processing {
            return Err(DaemonError::LocalTransport {
                operation: "cleanup workflow runtime instance",
                message: format!("runtime agent `{agent_id}` remained active"),
            });
        }
        self.destroy_agent(agent_id, sessions)
    }

    /// Create default agent for a new session
    pub fn create_default_agent(
        &mut self,
        session_id: &str,
        worktree_id: &str,
        provider: &str,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        let request = CreateAgentRequest::new(session_id, provider).with_worktree(worktree_id);

        self.create_agent(request, sessions)
    }

    /// Destroy an agent
    pub fn destroy_agent(
        &mut self,
        agent_id: &str,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        let agent =
            self.store
                .get(agent_id)
                .cloned()
                .ok_or_else(|| DaemonError::AgentNotFound {
                    agent_id: agent_id.to_string(),
                })?;

        let session_id = agent.session_id().to_string();
        let session_focused_agent_id = sessions
            .get_session(&session_id)?
            .focused_agent_id()
            .map(str::to_string);
        let was_focused = agent.state() == AgentState::Focused
            || session_focused_agent_id.as_deref() == Some(agent_id);

        self.publish_outside_membership(&agent, crate::local::EventSessionState::AgentRemoved)?;
        // Remove the agent and what fires prompts into it
        self.store.remove(agent_id);
        sessions.remove_agent_triggers_for_agent(&session_id, agent_id)?;

        // Recalculate positions for remaining agents
        let mut remaining_agents: Vec<_> = self
            .store
            .get_by_session(&session_id)
            .into_iter()
            .filter(|agent| !agent.archived() && agent.is_room_agent())
            .collect();

        if !remaining_agents.is_empty() {
            recalculate_positions(&mut remaining_agents);

            // Update stored positions
            for agent in &remaining_agents {
                if let Some(stored) = self.store.get_mut(agent.id()) {
                    stored.set_position(agent.position().clone());
                }
            }

            let focus_is_stale_after_destroy =
                session_focused_agent_id
                    .as_deref()
                    .is_some_and(|focused_agent_id| {
                        !remaining_agents
                            .iter()
                            .any(|agent| agent.id() == focused_agent_id)
                    });

            // Runtime workflow copies have no Freeform pane. If canonical focus
            // disappears, prefer a visible agent or leave the session unfocused.
            if was_focused || focus_is_stale_after_destroy {
                let replacement = remaining_agents
                    .iter()
                    .find(|agent| agent.visible_in_freeform())
                    .map(|agent| agent.id().to_string());
                for agent in &remaining_agents {
                    if let Some(stored) = self.store.get_mut(agent.id()) {
                        stored.set_state(
                            stored
                                .state()
                                .with_focus(replacement.as_deref() == Some(stored.id())),
                        );
                    }
                }
                sessions.set_focused_agent(&session_id, replacement)?;
            }
        } else {
            // No agents left, clear focused agent
            sessions.set_focused_agent(&session_id, None)?;
        }

        Ok(agent)
    }

    /// Only tests build archived agents: no request archives an agent any more, so the flag stays false in the product.
    #[cfg(any(test, feature = "test-support"))]
    pub fn archive_agent(
        &mut self,
        agent_id: &str,
        archived: bool,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self.get_agent(agent_id)?;
        let session_id = agent.session_id().to_string();
        sessions.get_session(&session_id)?;
        self.store
            .get_mut(agent_id)
            .expect("agent checked")
            .set_archived(archived);
        let mut active: Vec<_> = self
            .store
            .get_by_session(&session_id)
            .into_iter()
            .filter(|a| !a.archived())
            .collect();
        recalculate_positions(&mut active);
        for agent in active {
            self.store
                .get_mut(agent.id())
                .expect("stored agent")
                .set_position(agent.position().clone());
        }
        self.repair_stale_session_focus(&session_id, sessions)?;
        self.get_agent(agent_id)
    }

    pub fn set_agent_hidden(
        &mut self,
        agent_id: &str,
        hidden: bool,
    ) -> Result<AgentInstance, DaemonError> {
        self.get_agent(agent_id)?;
        self.store
            .get_mut(agent_id)
            .expect("agent checked")
            .set_hidden(hidden);
        self.get_agent(agent_id)
    }

    pub fn repair_stale_session_focus(
        &mut self,
        session_id: &str,
        sessions: &mut SessionService,
    ) -> Result<bool, DaemonError> {
        let focused_agent_id = sessions
            .get_session(session_id)?
            .focused_agent_id()
            .map(str::to_string);
        let agents = self.store.get_by_session(session_id);
        let visible_agents = agents
            .iter()
            .filter(|agent| agent.visible_in_freeform())
            .collect::<Vec<_>>();
        let focus_is_valid = match focused_agent_id.as_deref() {
            Some(focused_agent_id) => visible_agents
                .iter()
                .any(|agent| agent.id() == focused_agent_id),
            None => visible_agents.is_empty(),
        };
        if focus_is_valid {
            return Ok(false);
        }

        let replacement = visible_agents.first().map(|agent| agent.id().to_string());
        for agent in agents {
            if let Some(stored) = self.store.get_mut(agent.id()) {
                stored.set_state(
                    stored
                        .state()
                        .with_focus(replacement.as_deref() == Some(stored.id())),
                );
            }
        }
        sessions.set_focused_agent(session_id, replacement)?;
        Ok(true)
    }

    /// Focus an agent (tap navigation)
    pub fn focus_agent(
        &mut self,
        session_id: &str,
        agent_id: &str,
        sessions: &mut SessionService,
    ) -> Result<AgentInstance, DaemonError> {
        let agents: Vec<_> = self.store.get_by_session(session_id);

        // Validate agent exists in session
        let _target_agent = agents
            .iter()
            .find(|a| a.id() == agent_id && !a.archived())
            .cloned()
            .ok_or_else(|| DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            })?;

        // Unfocus all other agents in session
        for agent in &agents {
            if agent.id() != agent_id && agent.state() == AgentState::Focused {
                if let Some(stored) = self.store.get_mut(agent.id()) {
                    stored.set_state(AgentState::Idle);
                }
            }
        }

        // Focus target agent
        if let Some(stored) = self.store.get_mut(agent_id) {
            stored.set_state(stored.state().with_focus(true));
        }

        sessions.set_focused_agent(session_id, Some(agent_id.to_string()))?;

        Ok(self.store.get(agent_id).cloned().unwrap())
    }

    /// Get next agent in session (for tap navigation)
    pub fn get_next_agent_in_session(
        &self,
        session_id: &str,
        current_agent_id: &str,
    ) -> Option<AgentInstance> {
        let agents: Vec<_> = self
            .store
            .get_by_session(session_id)
            .into_iter()
            .filter(|agent| !agent.archived())
            .collect();

        if let Some(current_index) = agents.iter().position(|a| a.id() == current_agent_id) {
            let next_index = (current_index + 1) % agents.len();
            agents.get(next_index).cloned()
        } else {
            agents.first().cloned()
        }
    }

    /// Cycle focus to next agent (tap navigation)
    pub fn cycle_focus(
        &mut self,
        session_id: &str,
        sessions: &mut SessionService,
    ) -> Result<Option<AgentInstance>, DaemonError> {
        let agents: Vec<_> = self
            .store
            .get_by_session(session_id)
            .into_iter()
            .filter(|agent| !agent.archived())
            .collect();

        if agents.is_empty() {
            return Ok(None);
        }

        // Canonical focus belongs to the session. Runtime states such as Error
        // and Working must remain visible while that agent is focused.
        let current_focused = sessions
            .get_session(session_id)?
            .focused_agent_id()
            .map(str::to_string);

        let next_agent_id = if let Some(current_id) = current_focused {
            self.get_next_agent_in_session(session_id, &current_id)
                .map(|a| a.id().to_string())
        } else {
            agents.first().map(|a| a.id().to_string())
        };

        if let Some(next_id) = next_agent_id {
            let agent = self.focus_agent(session_id, &next_id, sessions)?;
            Ok(Some(agent))
        } else {
            Ok(None)
        }
    }

    /// Update agent state
    pub fn set_agent_state(
        &mut self,
        agent_id: &str,
        state: AgentState,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;

        agent.set_state(state);
        let agent = agent.clone();
        Ok(agent)
    }

    /// Set agent processing state
    pub fn set_agent_processing(
        &mut self,
        agent_id: &str,
        is_processing: bool,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;

        agent.set_processing(is_processing);
        Ok(agent.clone())
    }

    /// An event the kernel recorded for the agent moves its liveness
    /// (coalesced); false when it did not move or the agent is gone.
    pub fn note_agent_event_activity(&mut self, agent_id: &str, at_ms: u64) -> bool {
        self.store
            .get_mut(agent_id)
            .is_some_and(|agent| agent.note_event_activity(at_ms))
    }

    pub fn note_prompt_sent_at(
        &mut self,
        agent_id: &str,
        timestamp_ms: u64,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.note_prompt_sent_at(timestamp_ms);
        Ok(agent.clone())
    }

    pub fn set_agent_runtime_profile(
        &mut self,
        agent_id: &str,
        provider: &str,
        model: Option<String>,
        effort: Option<String>,
        resume_state: ProviderResumeState,
    ) -> Result<AgentInstance, DaemonError> {
        self.set_agent_runtime_profile_with_account_profile(
            agent_id,
            provider,
            model,
            effort,
            None,
            resume_state,
        )
    }

    pub fn set_agent_provider_resume_state(
        &mut self,
        agent_id: &str,
        resume_state: ProviderResumeState,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.set_provider_resume_state(resume_state);
        Ok(agent.clone())
    }

    pub fn set_agent_failed_requests(
        &mut self,
        agent_id: &str,
        failed_requests: Vec<FailedRequest>,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.set_failed_requests(failed_requests);
        Ok(agent.clone())
    }

    pub fn set_agent_runtime_profile_with_account_profile(
        &mut self,
        agent_id: &str,
        provider: &str,
        model: Option<String>,
        effort: Option<String>,
        account_profile: Option<String>,
        resume_state: ProviderResumeState,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.set_provider(provider.to_string());
        agent.set_model(model);
        agent.set_effort(effort);
        if account_profile.is_some() {
            agent.set_account_profile(account_profile);
        }
        agent.set_provider_resume_state(resume_state);
        Ok(agent.clone())
    }

    pub fn set_agent_model_selection(
        &mut self,
        agent_id: &str,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.set_model(model);
        agent.set_effort(effort);
        if service_tier.is_some() {
            agent.set_service_tier(service_tier);
        }
        Ok(agent.clone())
    }

    pub fn set_remote_extension_manifest_sync(
        &mut self,
        agent_id: &str,
        status: Option<RemoteExtensionManifestSyncStatus>,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.set_remote_extension_manifest_sync(status);
        Ok(agent.clone())
    }

    pub fn set_external_provider_import(
        &mut self,
        agent_id: &str,
        import: Option<ExternalProviderImportMetadata>,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.set_external_provider_import(import);
        Ok(agent.clone())
    }

    pub fn update_agent_config(
        &mut self,
        agent_id: &str,
        execution_mode_override: Option<Option<AgentExecutionMode>>,
        permission_level_override: Option<Option<AgentPermissionLevel>>,
        workspace_id: Option<Option<String>>,
        worktree_id: Option<Option<String>>,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        if let Some(execution_mode_override) = execution_mode_override {
            agent.set_execution_mode_override(execution_mode_override);
        }
        if let Some(permission_level_override) = permission_level_override {
            agent.set_permission_level_override(permission_level_override);
        }
        if let Some(workspace_id) = workspace_id {
            agent.set_workspace_id(workspace_id);
        }
        if let Some(worktree_id) = worktree_id {
            agent.set_worktree_id(worktree_id);
        }
        Ok(agent.clone())
    }

    pub fn set_max_context_tokens(
        &mut self,
        agent_id: &str,
        max_context_tokens: Option<u64>,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.set_max_context_tokens(max_context_tokens);
        Ok(agent.clone())
    }

    pub fn update_agent_profile(
        &mut self,
        agent_id: &str,
        provider: Option<String>,
        model: Option<String>,
        effort: Option<Option<String>>,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        if let Some(provider) = provider {
            agent.set_provider(provider);
        }
        if let Some(model) = model {
            agent.set_model(Some(model));
        }
        if let Some(effort) = effort {
            agent.set_effort(effort);
        }
        Ok(agent.clone())
    }

    pub fn alias_agent(
        &mut self,
        agent_id: &str,
        alias: Option<String>,
    ) -> Result<AgentInstance, DaemonError> {
        let alias = normalize_agent_alias(alias);
        let session_id = self
            .store
            .get(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?
            .session_id()
            .to_string();
        if let Some(alias) = alias.as_deref() {
            if self.is_alias_taken_by_other(&session_id, agent_id, alias) {
                return Err(DaemonError::AgentAliasConflict {
                    session_id,
                    alias: alias.to_string(),
                });
            }
        }
        // Clearing the name gives the agent a fresh default one, so an agent
        // never shows as a bare id.
        let alias = alias.or_else(|| {
            let mut taken = self.store.session_aliases(&session_id);
            if let Some(own) = self.store.get(agent_id).and_then(|agent| agent.alias()) {
                taken.remove(&normalized_agent_alias_key(own));
            }
            Some(self.next_default_alias(&session_id, &mut taken))
        });
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.set_alias(alias);
        Ok(agent.clone())
    }

    /// Names every visible agent that has no alias, oldest first, so sessions
    /// saved before default names existed show `agent-<n>` like new ones.
    /// Returns how many agents were named.
    pub fn assign_missing_default_aliases(&mut self) -> usize {
        let mut unnamed = self
            .store
            .list()
            .into_iter()
            .filter(|agent| agent.alias().is_none() && agent.visible_in_freeform())
            .collect::<Vec<_>>();
        unnamed.sort_by(|left, right| {
            (left.created_at_ms(), left.id()).cmp(&(right.created_at_ms(), right.id()))
        });
        let named = unnamed.len();
        for agent in unnamed {
            let mut taken = self.store.session_aliases(agent.session_id());
            let alias = self.next_default_alias(agent.session_id(), &mut taken);
            if let Some(agent) = self.store.get_mut(agent.id()) {
                agent.set_alias(Some(alias));
            }
        }
        named
    }

    pub fn add_agent_substitute(
        &mut self,
        agent_id: &str,
        profile: AgentSubstituteProfile,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.add_substitute(profile);
        Ok(agent.clone())
    }

    pub fn remove_agent_substitute(
        &mut self,
        agent_id: &str,
        index: usize,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        if agent.remove_substitute(index).is_none() {
            return Err(DaemonError::LocalTransport {
                operation: "remove agent substitute",
                message: format!("agent `{agent_id}` has no substitute at index {index}"),
            });
        }
        Ok(agent.clone())
    }

    pub fn move_agent_substitute(
        &mut self,
        agent_id: &str,
        from_index: usize,
        to_index: usize,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        if !agent.move_substitute(from_index, to_index) {
            return Err(DaemonError::LocalTransport {
                operation: "move agent substitute",
                message: format!(
                    "agent `{agent_id}` cannot move substitute {from_index} to {to_index}"
                ),
            });
        }
        Ok(agent.clone())
    }

    pub fn set_agent_parent_limit_waived(
        &mut self,
        agent_id: &str,
        waived: bool,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.set_parent_limit_waived(waived);
        Ok(agent.clone())
    }

    pub fn clear_agent_substitutes(
        &mut self,
        agent_id: &str,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.clear_substitutes();
        Ok(agent.clone())
    }

    /// Moves the agent's stop on when `next` accepts the stop it holds now (`None` when it holds
    /// none): `Some(stop)` writes it, `Some(None)` ends the stop, `None` leaves it as it is. The
    /// check and the write happen under one lock, so two events that read the same stop cannot
    /// both win. `None` comes back when nothing was written.
    pub fn change_usage_limit_stop(
        &mut self,
        agent_id: &str,
        next: impl FnOnce(Option<&UsageLimitStop>) -> Option<Option<UsageLimitStop>>,
    ) -> Result<Option<AgentInstance>, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        let Some(changed) = next(agent.usage_limit_stop()) else {
            return Ok(None);
        };
        agent.set_usage_limit_stop(changed);
        Ok(Some(agent.clone()))
    }

    pub fn set_agent_substitution_timeout(
        &mut self,
        agent_id: &str,
        timeout_ms: Option<u64>,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.set_substitution_timeout_ms(timeout_ms);
        Ok(agent.clone())
    }

    /// The model, variant, and speed tier the worker chose for a remote agent: the worker runs
    /// it, so its choice is the agent's.
    pub fn set_worker_model_selection(
        &mut self,
        agent_id: &str,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        // Preserve inheritance when the worker only updates model/effort and keeps the same tier,
        // so a later binding refresh can still drop the inherited tier if the catalog removes it.
        let keep_inherited_tier =
            agent.service_tier_inherited() && agent.service_tier() == service_tier.as_deref();
        agent.set_model(model);
        agent.set_effort(effort);
        agent.set_service_tier(service_tier);
        if keep_inherited_tier {
            agent.set_service_tier_inherited(true);
        }
        Ok(agent.clone())
    }

    pub fn bind_remote_execution(
        &mut self,
        agent_id: &str,
        remote_execution: RemoteAgentBinding,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.set_remote_execution(Some(remote_execution));
        Ok(agent.clone())
    }

    /// Records the connection format the worker of this lease speaks now. False: the agent has
    /// another lease by now, and nothing changed.
    pub fn set_remote_worker_format(
        &mut self,
        agent_id: &str,
        leased_agent_id: &str,
        format: u32,
    ) -> Result<bool, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        let Some(mut binding) = agent
            .remote_execution()
            .filter(|binding| binding.leased_agent_id == leased_agent_id)
            .cloned()
        else {
            return Ok(false);
        };
        let previous = agent.clone();
        binding.relay_peer_protocol_version = Some(format);
        agent.set_remote_execution(Some(binding));
        let updated = agent.clone();
        if let Some(state) = self.durable_state.as_ref() {
            if let Err(error) = state.append_event(
                "agent.updated",
                Some(updated.id().to_string()),
                serde_json::json!({ "agent": &updated, "source": "remote_worker_format_changed" }),
            ) {
                self.store.insert_restored(previous);
                return Err(error);
            }
        }
        Ok(true)
    }

    /// Records the worker run a native provider launch or a verified worker receipt found;
    /// replay takes only that run from the record.
    pub fn set_remote_execution_active_worker_provider_run_id(
        &mut self,
        agent_id: &str,
        provider_run_id: Option<String>,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        let previous = agent.clone();
        agent.set_remote_execution_active_worker_provider_run_id(provider_run_id);
        if agent.remote_execution() == previous.remote_execution() {
            return Ok(previous);
        }
        let updated = agent.clone();
        if let Some(state) = self.durable_state.as_ref() {
            if let Err(error) = state.append_event(
                "agent.updated",
                Some(updated.id().to_string()),
                serde_json::json!({ "agent": &updated, "source": REMOTE_WORKER_RUN_CHANGED }),
            ) {
                self.store.insert_restored(previous);
                return Err(error);
            }
        }
        Ok(updated)
    }

    /// Applies what a prompt commit left on the agent, in memory only: the commit's own
    /// prompt-state event records it, and a restart replays it in event order.
    pub fn apply_committed_agent_fields(
        &mut self,
        agent_id: &str,
        fields: &crate::durable_prompt_state::CommittedAgentFields,
    ) -> Result<(), DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        if let Some(state) = fields.state {
            agent.set_state(state);
        }
        if let Some(run) = &fields.worker_run {
            agent.set_remote_execution_active_worker_provider_run_id(match run {
                crate::durable_prompt_state::CommittedWorkerRun::Bound(run) => Some(run.clone()),
                crate::durable_prompt_state::CommittedWorkerRun::Unbound => None,
            });
        }
        Ok(())
    }

    pub fn clear_remote_execution(&mut self, agent_id: &str) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.set_remote_execution(None);
        Ok(agent.clone())
    }

    /// Get agent by ID
    pub fn is_ancestor(&self, ancestor_id: &str, agent: &AgentInstance) -> bool {
        let mut seen = HashSet::from([agent.id()]);
        let mut edge = agent.parent_agent_id();
        while let Some(id) = edge {
            if !seen.insert(id) {
                return false;
            }
            if id == ancestor_id {
                return true;
            }
            edge = self.store.get(id).and_then(AgentInstance::parent_agent_id);
        }
        false
    }

    pub fn get_agent(&self, agent_id: &str) -> Result<AgentInstance, DaemonError> {
        self.store
            .get(agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })
    }

    /// Get agent by reference
    pub fn get_agent_by_ref(&self, agent_ref: &str) -> Result<AgentInstance, DaemonError> {
        self.store
            .get_by_ref(agent_ref)
            .cloned()
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_ref.to_string(),
            })
    }

    /// Get all agents in a session
    pub fn get_session_agents(&self, session_id: &str) -> Vec<AgentInstance> {
        self.store.get_by_session(session_id)
    }

    pub fn get_session_sub_agents(&self, session_id: &str) -> Vec<AgentInstance> {
        self.store.sub_agents_of_session(session_id)
    }

    /// The edge change of `SetAgentParent`; the caller has checked who may place the agent.
    pub fn set_parent_agent(
        &mut self,
        agent_id: &str,
        parent: Option<crate::agent::AgentRef>,
    ) -> Result<AgentInstance, DaemonError> {
        self.store
            .set_parent_agent(agent_id, parent)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })
    }

    pub fn activate_agent_meta_mode(
        &mut self,
        agent_id: &str,
        task_id: Option<String>,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.activate_meta_mode(task_id);
        Ok(agent.clone())
    }

    pub fn deactivate_agent_meta_mode(
        &mut self,
        agent_id: &str,
    ) -> Result<AgentInstance, DaemonError> {
        let agent = self
            .store
            .get_mut(agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_id.to_string(),
            })?;
        agent.deactivate_meta_mode();
        Ok(agent.clone())
    }

    pub fn list_agents(&self) -> Vec<AgentInstance> {
        self.store.list()
    }

    /// Get focused agent in session
    pub fn get_focused_agent(&self, session_id: &str) -> Option<AgentInstance> {
        self.store.focused_agent(session_id).cloned()
    }

    pub fn grant_mcp(
        &mut self,
        agent_ref: &str,
        name: String,
    ) -> Result<AgentInstance, DaemonError> {
        self.grant_extension(agent_ref, ExtensionGrant::new(ExtensionKind::Mcp, name))
    }

    pub fn grant_extension(
        &mut self,
        agent_ref: &str,
        grant: ExtensionGrant,
    ) -> Result<AgentInstance, DaemonError> {
        let agent_id = self.resolve_agent_id(agent_ref)?;
        let agent = self
            .store
            .get_mut(&agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_ref.to_string(),
            })?;
        agent.grant_extension(grant);
        crate::boundary_stores::mcp_catalog_changed();
        Ok(agent.clone())
    }

    pub fn revoke_mcp(
        &mut self,
        agent_ref: &str,
        name: &str,
    ) -> Result<AgentInstance, DaemonError> {
        let agent_id = self.resolve_agent_id(agent_ref)?;
        let agent = self
            .store
            .get_mut(&agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_ref.to_string(),
            })?;
        agent.revoke_extension(ExtensionKind::Mcp, name);
        Ok(agent.clone())
    }

    pub fn revoke_extension(
        &mut self,
        agent_ref: &str,
        kind: ExtensionKind,
        name: &str,
    ) -> Result<AgentInstance, DaemonError> {
        let agent_id = self.resolve_agent_id(agent_ref)?;
        let agent = self
            .store
            .get_mut(&agent_id)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_ref.to_string(),
            })?;
        agent.revoke_extension(kind, name);
        crate::boundary_stores::mcp_catalog_changed();
        Ok(agent.clone())
    }

    fn resolve_agent_id(&self, agent_ref: &str) -> Result<String, DaemonError> {
        if let Some(agent) = self.store.get(agent_ref) {
            return Ok(agent.id().to_string());
        }
        self.store
            .get_by_ref(agent_ref)
            .map(|agent| agent.id().to_string())
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: agent_ref.to_string(),
            })
    }

    /// Remove all agents for a session (called when session ends)
    pub fn remove_session_agents(&mut self, session_id: &str) -> Vec<AgentInstance> {
        self.store.remove_by_session(session_id)
    }

    fn calculate_position_for_new_agent(&self, session_id: &str) -> GridPosition {
        let current_count = self.store.count_room_agents(session_id);
        let positions = calculate_agent_layout(current_count + 1);

        positions
            .get(current_count)
            .cloned()
            .unwrap_or_else(|| GridPosition::new(0, 0, 1, 1))
    }

    /// The lowest `agent-<n>` free in the session: not another agent's alias,
    /// id or ref. Only the kernel hands out this form; `is_alias_taken_by_other`
    /// keeps refusing it from users. A rename frees the name for the next agent.
    fn next_default_alias(&self, session_id: &str, taken: &mut HashSet<String>) -> String {
        let identities = self
            .store
            .get_by_session(session_id)
            .iter()
            .flat_map(|agent| [agent.id().to_lowercase(), agent.agent_ref().to_lowercase()])
            .collect::<HashSet<_>>();
        let mut number = 1u64;
        loop {
            let candidate = format!("agent-{number}");
            if !taken.contains(&candidate) && !identities.contains(&candidate) {
                taken.insert(candidate.clone());
                return candidate;
            }
            number += 1;
        }
    }

    fn is_alias_taken(&self, session_id: &str, alias: &str) -> bool {
        self.is_alias_taken_by_other(session_id, "", alias)
    }

    fn is_alias_taken_by_other(&self, session_id: &str, agent_id: &str, alias: &str) -> bool {
        let normalized = normalized_agent_alias_key(alias);
        // Reserve current and legacy ID forms even before an identity exists.
        if normalized.strip_prefix("agent-").is_some_and(|suffix| {
            !suffix.is_empty()
                && (suffix.bytes().all(|byte| byte.is_ascii_digit())
                    || (suffix.len() == 32 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())))
        }) {
            return true;
        }
        self.is_reference_taken_by_other(session_id, agent_id, alias)
    }

    fn is_reference_taken_by_other(&self, session_id: &str, agent_id: &str, alias: &str) -> bool {
        let normalized = normalized_agent_alias_key(alias);
        self.store.get_by_session(session_id).iter().any(|agent| {
            agent.id() != agent_id
                && (normalized_agent_alias_key(agent.id()) == normalized
                    || normalized_agent_alias_key(agent.agent_ref()) == normalized
                    || agent
                        .alias()
                        .map(normalized_agent_alias_key)
                        .is_some_and(|candidate| candidate == normalized))
        })
    }

    pub fn store(&self) -> &AgentStore {
        &self.store
    }
}

fn normalize_agent_alias(alias: Option<String>) -> Option<String> {
    alias.and_then(|alias| {
        let alias = alias.trim();
        (!alias.is_empty()).then(|| alias.to_string())
    })
}

fn normalized_agent_alias_key(alias: &str) -> String {
    alias.trim().to_lowercase()
}

impl Default for AgentService {
    fn default() -> Self {
        Self::new()
    }
}

/// The new agent that takes the session focus: a person's last new agent.
/// Only a person moves the focus, so an agent created on a parent's behalf
/// (a spawn, or workflow code for a metaagent) never takes it.
pub fn new_agent_focus_target(agents: &[AgentInstance]) -> Option<&AgentInstance> {
    agents
        .iter()
        .rev()
        .find(|agent| agent.parent_agent_id().is_none())
}

#[cfg(test)]
mod workflow_copy_alias_tests {
    use super::*;
    use crate::config::DaemonConfig;
    use crate::provider::{AgentExecutionMode, AgentPermissionLevel};
    use crate::session::CreateSessionRequest;

    fn insert_source(service: &mut AgentService, session_id: &str, alias: &str) -> AgentInstance {
        let id = service.store.next_agent_id();
        let mut agent = AgentInstance::new(
            id,
            generate_agent_ref(),
            session_id,
            Some(alias.to_string()),
            "codex",
            Some("gpt-5-codex".to_string()),
            Some("high".to_string()),
            Some("wt-source".to_string()),
            GridPosition::new(0, 0, 1, 1),
        );
        agent.set_execution_mode_override(Some(AgentExecutionMode::Build));
        agent.set_permission_level_override(Some(AgentPermissionLevel::Yolo));
        agent.set_account_profile(Some("acct-primary".to_string()));
        agent.grant_mcp("home_browser");
        service.store.insert(agent)
    }

    // MP-11 F6: reserve the whole ID namespace before the target exists.
    #[test]
    fn security_f6_alias_cannot_squat_on_future_agent_id() {
        let mut service = AgentService::new();
        let source = insert_source(&mut service, "room", "child");
        assert!(service
            .alias_agent(source.id(), Some("agent-999999".into()))
            .is_err());
        assert_eq!(
            service.get_agent(source.id()).unwrap().alias(),
            Some("child")
        );
        assert!(service
            .alias_agent(
                source.id(),
                Some("agent-0123456789abcdef0123456789abcdef".into())
            )
            .is_err());
        assert!(service
            .alias_agent(source.id(), Some("agent-helper".into()))
            .is_ok());
    }

    #[test]
    fn sequential_copies_receive_incrementing_numeric_suffixes() {
        let mut service = AgentService::new();
        let source = insert_source(&mut service, "s1", "pr-reviewer");

        let copy_a = service.materialize_workflow_runtime_agent(source.clone(), "s1", "wt-a");
        let copy_b = service.materialize_workflow_runtime_agent(source.clone(), "s1", "wt-b");

        assert_eq!(copy_a.alias(), Some("pr-reviewer-2"));
        assert_eq!(copy_b.alias(), Some("pr-reviewer-3"));
        // Runtime ids/refs stay internal and are freshly minted per copy.
        assert_ne!(copy_a.id(), source.id());
        assert_ne!(copy_a.agent_ref(), source.agent_ref());
        assert_ne!(copy_a.id(), copy_b.id());
        assert!(!copy_a.visible_in_freeform());
    }

    #[test]
    fn copies_skip_pre_existing_alias_collisions() {
        let mut service = AgentService::new();
        let source = insert_source(&mut service, "s2", "pr-reviewer");
        // A pre-existing agent already occupies the first suffixed alias.
        let _collision = insert_source(&mut service, "s2", "pr-reviewer-2");

        let copy = service.materialize_workflow_runtime_agent(source, "s2", "wt");

        assert_eq!(copy.alias(), Some("pr-reviewer-3"));
    }

    #[test]
    fn multiple_agents_get_independent_suffix_sequences() {
        let mut service = AgentService::new();
        let reviewer = insert_source(&mut service, "s3", "pr-reviewer");
        let tester = insert_source(&mut service, "s3", "tester");

        let reviewer_copy = service.materialize_workflow_runtime_agent(reviewer, "s3", "wt");
        let tester_copy = service.materialize_workflow_runtime_agent(tester, "s3", "wt");

        assert_eq!(reviewer_copy.alias(), Some("pr-reviewer-2"));
        assert_eq!(tester_copy.alias(), Some("tester-2"));
    }

    #[test]
    fn copy_preserves_provider_model_effort_permissions_and_extensions() {
        let mut service = AgentService::new();
        let source = insert_source(&mut service, "s4", "pr-reviewer");

        let copy = service.materialize_workflow_runtime_agent(source.clone(), "s4", "wt");

        assert_eq!(copy.provider(), source.provider());
        assert_eq!(copy.model(), source.model());
        assert_eq!(copy.effort(), source.effort());
        assert_eq!(
            copy.execution_mode_override(),
            source.execution_mode_override()
        );
        assert_eq!(
            copy.permission_level_override(),
            source.permission_level_override()
        );
        assert_eq!(copy.account_profile(), source.account_profile());
        assert_eq!(copy.extension_grants(), source.extension_grants());
        // The copy is pinned to its own instance worktree, not the source's.
        assert_eq!(copy.worktree_id(), Some("wt"));
        assert_ne!(copy.worktree_id(), source.worktree_id());
        // The visible alias is the only identity that changes.
        assert_ne!(copy.alias(), source.alias());
    }

    #[test]
    fn durable_reconstruction_continues_the_suffix_sequence() {
        // Simulate a restart where an earlier copy (pr-reviewer-2) has been
        // restored into the session store from durable state. A fresh copy must
        // continue from the next available suffix rather than reuse it.
        let mut service = AgentService::new();
        let source = insert_source(&mut service, "s5", "pr-reviewer");

        let restored = service.materialize_workflow_runtime_agent(source.clone(), "s5", "wt");
        assert_eq!(restored.alias(), Some("pr-reviewer-2"));

        let next = service.materialize_workflow_runtime_agent(source, "s5", "wt");
        assert_eq!(next.alias(), Some("pr-reviewer-3"));
    }

    #[test]
    fn agents_without_a_source_alias_stay_unaliased() {
        let mut service = AgentService::new();
        let id = service.store.next_agent_id();
        let source = AgentInstance::new(
            id,
            generate_agent_ref(),
            "s6",
            None,
            "codex",
            None,
            None,
            Some("wt".to_string()),
            GridPosition::new(0, 0, 1, 1),
        );
        let source = service.store.insert(source);

        let copy = service.materialize_workflow_runtime_agent(source, "s6", "wt");

        assert_eq!(copy.alias(), None);
    }

    #[test]
    fn destroying_a_focused_runtime_copy_repairs_canonical_session_focus() {
        let mut service = AgentService::new();
        let mut sessions = SessionService::new(&DaemonConfig::for_tests());
        let session = sessions
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .expect("session should be created");
        let source = insert_source(&mut service, session.id(), "reviewer");
        let copy = service.materialize_workflow_runtime_agent(
            source.clone(),
            session.id(),
            "runtime-worktree",
        );
        service
            .focus_agent(session.id(), copy.id(), &mut sessions)
            .expect("runtime copy should focus");

        service
            .destroy_workflow_runtime_agent(copy.id(), false, &mut sessions)
            .expect("idle runtime copy should be destroyed");

        assert_eq!(
            sessions
                .get_session(session.id())
                .expect("session should remain")
                .focused_agent_id(),
            Some(source.id())
        );
        assert_eq!(
            service
                .get_focused_agent(session.id())
                .expect("remaining source should focus")
                .id(),
            source.id()
        );
    }

    #[test]
    fn an_agent_a_metaagent_spawns_does_not_take_the_session_focus() {
        let mut service = AgentService::new();
        let mut sessions = SessionService::new(&DaemonConfig::for_tests());
        let session = sessions
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .expect("session should be created");
        let focused = |sessions: &SessionService| {
            sessions
                .get_session(session.id())
                .expect("session should remain")
                .focused_agent_id()
                .map(str::to_string)
        };
        let person_agent = service
            .create_agent(
                CreateAgentRequest::new(session.id(), "codex"),
                &mut sessions,
            )
            .expect("a person's agent should be created");
        assert_eq!(focused(&sessions), Some(person_agent.id().to_string()));

        // A meta-mode agent spawns a helper: the person's focus stays.
        let helper = service
            .create_agent(
                CreateAgentRequest::new(session.id(), "codex")
                    .with_parent_agent_id(person_agent.id()),
                &mut sessions,
            )
            .expect("the metaagent's agent should be created");
        assert_eq!(focused(&sessions), Some(person_agent.id().to_string()));
        assert_ne!(
            service
                .get_agent(helper.id())
                .expect("helper should exist")
                .state(),
            AgentState::Focused
        );

        // A batch mixing both focuses the person's agent, whatever its order.
        let batch = service
            .create_agents(
                vec![
                    CreateAgentRequest::new(session.id(), "codex"),
                    CreateAgentRequest::new(session.id(), "codex")
                        .with_parent_agent_id(person_agent.id()),
                ],
                &mut sessions,
            )
            .expect("a mixed batch should be created");
        assert_eq!(
            new_agent_focus_target(&batch).map(|agent| agent.id()),
            Some(batch[0].id())
        );
        assert_eq!(focused(&sessions), Some(batch[0].id().to_string()));
        // A metaagent-only batch (as a worker-backed spawn returns it) has no
        // focus target: the session keeps its focus.
        assert!(new_agent_focus_target(&batch[1..]).is_none());

        // A person's spawn still takes the focus.
        let next = service
            .create_agent(
                CreateAgentRequest::new(session.id(), "codex"),
                &mut sessions,
            )
            .expect("a person's second agent should be created");
        assert_eq!(focused(&sessions), Some(next.id().to_string()));
    }

    #[test]
    fn stale_restored_focus_repairs_to_a_visible_agent() {
        let mut service = AgentService::new();
        let mut sessions = SessionService::new(&DaemonConfig::for_tests());
        let session = sessions
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .expect("session should be created");
        let source = insert_source(&mut service, session.id(), "reviewer");
        let copy = service.materialize_workflow_runtime_agent(
            source.clone(),
            session.id(),
            "runtime-worktree",
        );
        sessions
            .set_focused_agent(session.id(), Some(copy.id().to_string()))
            .expect("hidden runtime focus should be stored");

        assert!(service
            .repair_stale_session_focus(session.id(), &mut sessions)
            .expect("stale focus should repair"));
        assert_eq!(
            sessions
                .get_session(session.id())
                .expect("session should remain")
                .focused_agent_id(),
            Some(source.id())
        );
        assert_eq!(
            service
                .get_agent(source.id())
                .expect("source should remain")
                .state(),
            AgentState::Focused
        );
        assert_ne!(
            service
                .get_agent(copy.id())
                .expect("copy should remain")
                .state(),
            AgentState::Focused
        );
        assert!(!service
            .repair_stale_session_focus(session.id(), &mut sessions)
            .expect("valid focus should stay unchanged"));
    }

    #[test]
    fn destroying_a_focused_runtime_copy_skips_remaining_hidden_copies() {
        let mut service = AgentService::new();
        let mut sessions = SessionService::new(&DaemonConfig::for_tests());
        let session = sessions
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .expect("session should be created");
        let first_hidden = insert_source(&mut service, session.id(), "legacy-runtime");
        service
            .store
            .get_mut(first_hidden.id())
            .expect("first runtime agent should exist")
            .set_visible_in_freeform(false);
        let second_hidden = service.materialize_workflow_runtime_agent(
            first_hidden.clone(),
            session.id(),
            "runtime-worktree-2",
        );
        let visible = insert_source(&mut service, session.id(), "reviewer");
        service
            .focus_agent(session.id(), first_hidden.id(), &mut sessions)
            .expect("runtime agent should focus for the legacy-state fixture");

        service
            .destroy_workflow_runtime_agent(first_hidden.id(), false, &mut sessions)
            .expect("focused runtime copy should be destroyed");

        assert_eq!(
            sessions
                .get_session(session.id())
                .expect("session should remain")
                .focused_agent_id(),
            Some(visible.id())
        );
        assert_eq!(
            service
                .get_agent(visible.id())
                .expect("visible agent should remain")
                .state(),
            AgentState::Focused
        );
        assert_ne!(
            service
                .get_agent(second_hidden.id())
                .expect("hidden copy should remain")
                .state(),
            AgentState::Focused
        );
    }

    #[test]
    fn workflow_runtime_agent_removal_and_destruction_respect_live_processing_flag() {
        let mut service = AgentService::new();
        let mut sessions = SessionService::new(&DaemonConfig::for_tests());
        let session = sessions
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .expect("session should be created");
        let source = insert_source(&mut service, session.id(), "reviewer");
        let copy = service.materialize_workflow_runtime_agent(
            source,
            session.id(),
            "runtime-worktree-active",
        );
        assert!(
            !copy.is_processing(),
            "local workflow copies keep stored is_processing=false"
        );

        assert!(
            service
                .remove_workflow_runtime_agent(copy.id(), true)
                .is_none(),
            "active runtime copy must not be removed during rollback"
        );
        let err = service
            .destroy_workflow_runtime_agent(copy.id(), true, &mut sessions)
            .expect_err("active runtime copy must not be destroyed");
        assert!(
            err.to_string().contains("remained active"),
            "unexpected error: {err}"
        );
        assert!(service.get_agent(copy.id()).is_ok());

        service
            .destroy_workflow_runtime_agent(copy.id(), false, &mut sessions)
            .expect("idle runtime copy should be destroyed");
        assert!(service.get_agent(copy.id()).is_err());
    }

    #[test]
    fn repair_clears_focus_when_only_hidden_runtime_agents_remain() {
        let mut service = AgentService::new();
        let mut sessions = SessionService::new(&DaemonConfig::for_tests());
        let session = sessions
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .expect("session should be created");
        let hidden = insert_source(&mut service, session.id(), "legacy-runtime");
        service
            .store
            .get_mut(hidden.id())
            .expect("runtime agent should exist")
            .set_visible_in_freeform(false);
        service
            .focus_agent(session.id(), hidden.id(), &mut sessions)
            .expect("legacy hidden focus should be stored");

        assert!(service
            .repair_stale_session_focus(session.id(), &mut sessions)
            .expect("hidden-only focus should repair"));
        assert_eq!(
            sessions
                .get_session(session.id())
                .expect("session should remain")
                .focused_agent_id(),
            None
        );
        assert_ne!(
            service
                .get_agent(hidden.id())
                .expect("hidden agent should remain")
                .state(),
            AgentState::Focused
        );
    }
}

#[cfg(test)]
mod default_agent_alias_tests {
    use super::*;
    use crate::config::DaemonConfig;
    use crate::session::CreateSessionRequest;

    fn setup() -> (AgentService, SessionService, String) {
        let service = AgentService::new();
        let mut sessions = SessionService::new(&DaemonConfig::for_tests());
        let session = sessions
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .expect("session should be created");
        (service, sessions, session.id().to_string())
    }

    fn spawn(
        service: &mut AgentService,
        sessions: &mut SessionService,
        session_id: &str,
    ) -> String {
        service
            .create_agent(CreateAgentRequest::new(session_id, "codex"), sessions)
            .expect("agent should be created")
            .alias()
            .expect("kernel should name the agent")
            .to_string()
    }

    fn restored(
        service: &mut AgentService,
        session_id: &str,
        alias: Option<&str>,
        created_at_ms: u64,
    ) -> AgentInstance {
        let id = service.store.next_agent_id();
        let agent = AgentInstance::new(
            id,
            generate_agent_ref(),
            session_id,
            alias.map(str::to_string),
            "codex",
            None,
            None,
            None,
            GridPosition::new(0, 0, 1, 1),
        );
        let mut value = serde_json::to_value(&agent).expect("agent should serialize");
        value["created_at_ms"] = created_at_ms.into();
        let agent = serde_json::from_value(value).expect("agent should deserialize");
        service.restore_agent(agent)
    }

    /// Row 1902: an agent renamed while its owner signs in keeps the new name, and another
    /// person's agent keeps its owner.
    #[test]
    fn enrolling_an_agents_owner_changes_nothing_else() {
        let mut service = AgentService::new();
        let mut agent = restored(&mut service, "session-1", Some("before"), 1);
        let id = agent.id().to_owned();
        agent.set_owner_user_id("local");
        service.restore_agent(agent);
        service.alias_agent(&id, Some("after".into())).unwrap();
        let renamed = service.get_agent(&id).unwrap();

        service.enroll_agent_owner(&id, "someone-else", "person");
        assert_eq!(service.get_agent(&id).unwrap(), renamed);
        service.enroll_agent_owner(&id, "local", "person");
        let mut expected = renamed;
        expected.set_owner_user_id("person");
        assert_eq!(service.get_agent(&id).unwrap(), expected);
    }

    #[test]
    fn default_and_spawned_agents_are_named_in_creation_order() {
        let (mut service, mut sessions, session_id) = setup();
        assert_eq!(spawn(&mut service, &mut sessions, &session_id), "agent-1");
        assert_eq!(spawn(&mut service, &mut sessions, &session_id), "agent-2");
        let batch = service
            .create_agents(
                vec![
                    CreateAgentRequest::new(&session_id, "codex"),
                    CreateAgentRequest::new(&session_id, "codex").with_alias("lead"),
                    CreateAgentRequest::new(&session_id, "codex"),
                ],
                &mut sessions,
            )
            .expect("batch should be created");
        let names = batch
            .iter()
            .map(|agent| agent.alias().unwrap().to_string())
            .collect::<Vec<_>>();
        assert_eq!(names, ["agent-3", "lead", "agent-4"]);
    }

    #[test]
    fn numbering_is_per_session() {
        let (mut service, mut sessions, first) = setup();
        let second = sessions
            .create_session(CreateSessionRequest::new("workspace", "worktree-2"))
            .expect("second session should be created")
            .id()
            .to_string();
        spawn(&mut service, &mut sessions, &first);
        assert_eq!(spawn(&mut service, &mut sessions, &second), "agent-1");
    }

    #[test]
    fn a_taken_number_is_skipped() {
        let (mut service, mut sessions, session_id) = setup();
        restored(&mut service, &session_id, Some("agent-2"), 1);
        assert_eq!(spawn(&mut service, &mut sessions, &session_id), "agent-1");
        assert_eq!(spawn(&mut service, &mut sessions, &session_id), "agent-3");
    }

    #[test]
    fn a_rename_frees_the_name_for_the_next_agent() {
        let (mut service, mut sessions, session_id) = setup();
        let first = service
            .create_agent(CreateAgentRequest::new(&session_id, "codex"), &mut sessions)
            .expect("agent should be created");
        spawn(&mut service, &mut sessions, &session_id);
        service
            .alias_agent(first.id(), Some("lead".to_string()))
            .expect("rename should succeed");
        assert_eq!(spawn(&mut service, &mut sessions, &session_id), "agent-1");
    }

    #[test]
    fn clearing_the_alias_gives_a_fresh_default_name() {
        let (mut service, mut sessions, session_id) = setup();
        let first = service
            .create_agent(CreateAgentRequest::new(&session_id, "codex"), &mut sessions)
            .expect("agent should be created");
        let cleared = service
            .alias_agent(first.id(), None)
            .expect("clearing should succeed");
        assert_eq!(cleared.alias(), Some("agent-1"));
    }

    #[test]
    fn a_person_cannot_pick_an_agent_number_name() {
        let (mut service, mut sessions, session_id) = setup();
        let agent = service
            .create_agent(CreateAgentRequest::new(&session_id, "codex"), &mut sessions)
            .expect("agent should be created");
        for alias in ["agent-1", "agent-7", "Agent-42"] {
            assert!(matches!(
                service.alias_agent(agent.id(), Some(alias.to_string())),
                Err(DaemonError::AgentAliasConflict { .. })
            ));
        }
        assert!(service
            .create_agent(
                CreateAgentRequest::new(&session_id, "codex").with_alias("agent-9"),
                &mut sessions,
            )
            .is_err());
    }

    #[test]
    fn restored_agents_without_alias_are_named_oldest_first() {
        let (mut service, _sessions, session_id) = setup();
        let newer = restored(&mut service, &session_id, None, 20);
        let older = restored(&mut service, &session_id, None, 10);
        restored(&mut service, &session_id, Some("agent-1"), 30);
        assert_eq!(service.assign_missing_default_aliases(), 2);
        assert_eq!(
            service.get_agent(older.id()).unwrap().alias(),
            Some("agent-2")
        );
        assert_eq!(
            service.get_agent(newer.id()).unwrap().alias(),
            Some("agent-3")
        );
        assert_eq!(service.assign_missing_default_aliases(), 0);
    }
}
