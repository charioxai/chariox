// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Shared mutation fence below clients/provider bridges. MP-08 / MP-11, A01.
use super::*;
use crate::runtime::room_tool_admission::{denied, in_subtree};

impl KernelRuntimeState {
    /// MP-08 / MP-11: retain the admitted typed operation across asynchronous waits.
    pub fn with_room_request_origin(
        &self,
        actor: Option<&str>,
        request: &LocalDaemonRequest,
    ) -> Self {
        let mut state = self.clone();
        if self.room_agent_tools_enabled() {
            state.room_request_origin =
                actor.map(|actor| Box::new((actor.to_owned(), request.clone())));
        }
        state
    }

    pub fn with_room_provider_origin(&self, actor: Option<&str>, run: Option<&str>) -> Self {
        let mut state = self.clone();
        if self.room_agent_tools_enabled() {
            state.room_provider_origin = actor
                .zip(run)
                .map(|(actor, run)| (actor.to_owned(), run.to_owned()));
        }
        state
    }

    pub fn authorize_room_provider_epoch(
        &self,
        actor: Option<&str>,
        run: Option<&str>,
    ) -> Result<(), DaemonError> {
        if !self.room_agent_tools_enabled() {
            return Ok(());
        }
        if let (Some(actor), Some(run)) = (actor, run) {
            let agent = self.owned.agent_store.get_agent(actor)?;
            if agent.archived() {
                return Err(denied("unarchive this agent before using Room tools"));
            }
            // MP-08 / MP-10 / MP-11 A10-S02: a home-owned remote agent has
            // a projected worker epoch, not a local provider-store run. The
            // forwarding seam already checks the authenticated current lease.
            let current = if let Some(remote) = agent.remote_execution() {
                remote
                    .active_worker_provider_run_id
                    .as_deref()
                    .is_some_and(|worker| {
                        crate::provider::projected_leased_provider_run_id(
                            &remote.leased_agent_id,
                            worker,
                        ) == run
                    })
            } else {
                self.owned
                    .provider_store
                    .get_tool_run_for_agent(agent.session_id(), agent.id())
                    .is_some_and(|current| {
                        current.id() == run && current.owner_user_id() == agent.owner_user_id()
                    })
            };
            if !current {
                return Err(denied("room tool caller provider run is stale"));
            }
        }
        Ok(())
    }

    pub fn authorize_room_agent_request(
        &self,
        actor_id: &str,
        request: &LocalDaemonRequest,
    ) -> Result<(), DaemonError> {
        let actor = self.owned.agent_store.get_agent(actor_id);
        if let Ok(actor) = &actor {
            // A visitor is a stranger, whether or not the owner's agents have Room tools.
            if actor.answers_visitor() {
                return Err(denied(
                    "a visitor's agent reaches no Room and no other agent",
                ));
            }
            if self.owned.is_assistant_agent(actor) {
                return Ok(());
            }
        }
        let rooms_made_by_agents = self.room_agent_tools_enabled();
        if !rooms_made_by_agents {
            return Ok(());
        }
        let actor = actor?;
        if actor.archived() {
            return Err(denied("unarchive this agent before using Room tools"));
        }
        if matches!(request, LocalDaemonRequest::CreateSession(_)) {
            return self.authorize_room_create(&actor);
        }
        if let LocalDaemonRequest::DeleteSession(r) = request {
            return self.authorize_room_delete(&actor, r);
        }
        if let LocalDaemonRequest::SpawnAgent(r) = request {
            if r.session_id != actor.session_id() {
                return self.authorize_cross_room_spawn(&actor, r);
            }
            return Ok(());
        }
        // A peer may stop a turn in another room of the same owner, so a cancel is admitted
        // against its target before the caller-room fence below.
        if let LocalDaemonRequest::CancelActivePrompt(r) = request {
            return match r.target_agent_id.as_deref() {
                // An agent may always stop its own turn.
                Some(target) if target == actor.id() && r.session_id == actor.session_id() => {
                    Ok(())
                }
                Some(target) => {
                    let target = self
                        .owned
                        .agent_store
                        .get_agent(target)
                        .ok()
                        .filter(|target| target.session_id() == r.session_id)
                        .ok_or_else(|| denied("agent is unavailable in that room"))?;
                    self.authorize_peer_control(
                        &actor,
                        &target,
                        super::peer_rooms::PeerControl::Cancel,
                    )
                }
                None => Err(denied("cancel names the agent whose turn it stops")),
            };
        }
        let deadline_target = |room: &str, agent: &str| {
            self.owned
                .agent_store
                .get_agent(agent)
                .ok()
                .filter(|target| target.session_id() == room)
                .ok_or_else(|| denied("agent is unavailable in that room"))
        };
        if let LocalDaemonRequest::SetAgentDeadline(r) = request {
            let target = deadline_target(&r.session_id, &r.agent_id)?;
            if target.id() == actor.id() {
                return Err(denied(
                    "only the owner or another authorized agent can change your deadline",
                ));
            }
            return self.authorize_peer_control(
                &actor,
                &target,
                super::peer_rooms::PeerControl::Cancel,
            );
        }
        // PA10: whoever may stop an agent's turn in another room of the owner may also take back
        // or re-arm its usage-limit resume there (`agent resume [cancel] --room`).
        if let LocalDaemonRequest::UpdateAgentConfig(r) = request {
            if r.session_id != actor.session_id() && only_usage_limit(r) {
                let target = deadline_target(&r.session_id, &r.agent_id)?;
                return self.authorize_peer_control(
                    &actor,
                    &target,
                    super::peer_rooms::PeerControl::Cancel,
                );
            }
        }
        // Who may change a deadline in another room may read it there.
        if let LocalDaemonRequest::GetAgentDeadline(r) = request {
            if r.session_id != actor.session_id() {
                let target = deadline_target(&r.session_id, &r.agent_id)?;
                return self.authorize_peer_control(
                    &actor,
                    &target,
                    super::peer_rooms::PeerControl::Cancel,
                );
            }
        }
        // Rows 1134, 1189: reading what another of the owner's agents did in another room is
        // allowed to whoever may steer that agent (the owner's agents reach every room).
        let read_target = match request {
            LocalDaemonRequest::PeekAgentTranscript(r) => Some((&r.session_id, &r.agent_id)),
            LocalDaemonRequest::ReadAgentTranscriptEntry(r) => Some((&r.session_id, &r.agent_id)),
            _ => None,
        };
        if let Some((room, agent)) = read_target.filter(|(room, _)| *room != actor.session_id()) {
            let target = deadline_target(room, agent)?;
            return self.authorize_peer_control(
                &actor,
                &target,
                super::peer_rooms::PeerControl::Steer,
            );
        }
        // Row 1291: reading the agent roster of another Room of the same owner (used by
        // `chariox agent delete --session <room>` and cross-room inspection) stays open to
        // the owner's agents and refused to guests or other owners.
        if let LocalDaemonRequest::ListAgents(r) = request {
            if r.session_id != actor.session_id() {
                let source = self.owned.session_store.get_session(actor.session_id())?;
                let destination = self.owned.session_store.get_session(&r.session_id)?;
                if self.drives_as_room_guest(&source, &actor)
                    || !self.same_owner(source.owner_user_id(), destination.owner_user_id())
                {
                    return Err(denied("target is outside the caller room"));
                }
            }
            return Ok(());
        }
        // Row 405: a request aimed at one of the owner's agents in another room is judged by
        // the peer check below, like one in the caller's room.
        let cross_room_target = match request {
            LocalDaemonRequest::DestroyAgent(r) => r.session_id != actor.session_id(),
            LocalDaemonRequest::DeleteFinishedAgents(r) => r.session_id != actor.session_id(),
            LocalDaemonRequest::ListDescendants(r) => r.session_id != actor.session_id(),
            LocalDaemonRequest::AliasAgent(r) => r.session_id != actor.session_id(),
            LocalDaemonRequest::UpdateAgentConfig(r) => r.session_id != actor.session_id(),
            LocalDaemonRequest::UpdateAgentProfile(r) => r.session_id != actor.session_id(),
            LocalDaemonRequest::UpdateAgentSubstitutes(r) => r.session_id != actor.session_id(),
            _ => false,
        };
        if !cross_room_target
            && rooms_named(request)
                .iter()
                .any(|room| room != actor.session_id())
        {
            return Err(denied("request is outside the caller room"));
        }
        let (room, target_id, deleting) = match request {
            LocalDaemonRequest::GetAgentDeadline(r) => (&r.session_id, &r.agent_id, false),
            LocalDaemonRequest::ListDescendants(r) => (&r.session_id, &r.agent_id, false),
            LocalDaemonRequest::AliasAgent(r) => (&r.session_id, &r.agent_id, false),
            // Organising the owner's agents and managing waits are ordinary owner actions (rows 405, 1256).
            LocalDaemonRequest::HideAgent(_)
            | LocalDaemonRequest::HideSubAgents(_)
            | LocalDaemonRequest::SetAgentParent(_)
            | LocalDaemonRequest::CancelAgentWake(_)
            | LocalDaemonRequest::CancelAgentWait(_) => {
                return Ok(());
            }
            LocalDaemonRequest::DestroyAgent(r) => (&r.session_id, &r.agent_id, true),
            LocalDaemonRequest::DeleteFinishedAgents(r) => (&r.session_id, &r.agent_id, true),
            LocalDaemonRequest::UpdateAgentConfig(r) => (&r.session_id, &r.agent_id, false),
            LocalDaemonRequest::UpdateAgentProfile(r)
            | LocalDaemonRequest::UpdateAgentProfileAtTurnEnd(r) => {
                (&r.session_id, &r.agent_id, false)
            }
            LocalDaemonRequest::UpdateAgentSubstitutes(r) => (&r.session_id, &r.agent_id, false),
            // Ending, archiving and deleting are the owner's ordinary actions (row 405).
            LocalDaemonRequest::EndSession(_)
            | LocalDaemonRequest::ArchiveProject(_)
            | LocalDaemonRequest::DeleteProject(_)
            | LocalDaemonRequest::DeleteKernel(_) => {
                return Ok(());
            }
            LocalDaemonRequest::ForkAgent(_) => {
                return Err(denied(
                    "use room spawn; provider forks are outside the PR1 surface",
                ));
            }
            LocalDaemonRequest::MoveAgentToRemote(r) => {
                let agents = self
                    .owned
                    .agent_store
                    .get_session_agents(actor.session_id());
                let target = crate::runtime::room_tool_admission::resolve_agent(
                    &agents,
                    actor.session_id(),
                    &r.agent_ref,
                )?;
                if r.session_id != actor.session_id() {
                    return Err(denied("placement is outside the caller room"));
                }
                return in_subtree(&actor, target, &agents);
            }
            LocalDaemonRequest::MoveAgentToLocal(r) => {
                let agents = self
                    .owned
                    .agent_store
                    .get_session_agents(actor.session_id());
                let target = crate::runtime::room_tool_admission::resolve_agent(
                    &agents,
                    actor.session_id(),
                    &r.agent_ref,
                )?;
                if r.session_id != actor.session_id() {
                    return Err(denied("placement is outside the caller room"));
                }
                return in_subtree(&actor, target, &agents);
            }
            // MP-08/MP-11 A05: App bindings only for self or an immutable direct
            // child; the binding path checks request causation and the subset.
            LocalDaemonRequest::GrantAgentExtension(r) => {
                return self.authorize_room_extension_target(&actor, &r.agent_ref);
            }
            LocalDaemonRequest::RevokeAgentExtension(r) => {
                return self.authorize_room_extension_target(&actor, &r.agent_ref);
            }
            LocalDaemonRequest::AttachToSession(r) => {
                if r.session_id != actor.session_id() {
                    return Err(denied("attachment is outside the caller room"));
                }
                return Ok(());
            }
            _ => return Ok(()),
        };
        let target = self.owned.agent_store.get_agent(target_id)?;
        if target.session_id() != room {
            return Err(denied("agent is unavailable in that room"));
        }
        if room != actor.session_id() {
            let source = self.owned.session_store.get_session(actor.session_id())?;
            let destination = self.owned.session_store.get_session(room)?;
            if self.drives_as_room_guest(&source, &actor)
                || !self.same_owner(source.owner_user_id(), destination.owner_user_id())
            {
                return Err(denied("target is outside the caller room"));
            }
        }
        // An agent changes its own settings within what the person allowed it; the kernel's
        // settings gate holds it to that set. Everything else needs the agent to be above.
        let own_settings = target.id() == actor.id()
            && match request {
                LocalDaemonRequest::UpdateAgentProfile(_)
                | LocalDaemonRequest::UpdateAgentProfileAtTurnEnd(_) => true,
                LocalDaemonRequest::UpdateAgentConfig(r) => r.usage_limit.is_none(),
                _ => false,
            };
        // Row 754: an agent reads its own time limit so it can plan and warn its parent; changing
        // the limit stays with the agents above it (`SetAgentDeadline` refuses the self-edit).
        let own_deadline_read =
            target.id() == actor.id() && matches!(request, LocalDaemonRequest::GetAgentDeadline(_));
        // Row 405: an agent above it, or another of the owner's agents the peer check admits
        // (its permission comparison keeps the owner's per-agent settings).
        if !own_settings && !own_deadline_read && target.id() == actor.id() {
            return Err(denied("only the agents above an agent can control it"));
        }
        // Deleting an agent that is not below the caller: its own Room and owner, never the
        // caller itself or an agent above it (deleting that would delete the caller).
        if deleting && !self.owned.agent_store.is_ancestor(actor.id(), &target) {
            if target.session_id() == actor.session_id() {
                self.authorize_delete_scope(&actor, &target)?;
            } else if self.owned.agent_store.is_ancestor(target.id(), &actor) {
                // Another Room of the same owner (row 405 PA12): never an agent above the caller.
                return Err(denied(
                    "that agent is above you; deleting it would delete you",
                ));
            }
        }
        // Row 1291: the Room agent that created another Room owns cleanup of agents in that
        // Room (such as removing its default idle agent), even if that Room's defaults carry
        // higher permissions than the creator.
        let launcher_delete_owner = target.session_id() != actor.session_id()
            && matches!(
                request,
                LocalDaemonRequest::DestroyAgent(_)
                    | LocalDaemonRequest::DeleteFinishedAgents(_)
                    | LocalDaemonRequest::ListDescendants(_)
            )
            && self
                .owned
                .session_store
                .get_session(room)
                .is_ok_and(|destination| destination.created_by_agent_id() == Some(actor.id()));
        if !own_settings
            && !own_deadline_read
            && !launcher_delete_owner
            && !self.owned.agent_store.is_ancestor(actor.id(), &target)
        {
            let is_settings_change = matches!(
                request,
                LocalDaemonRequest::UpdateAgentProfile(_)
                    | LocalDaemonRequest::UpdateAgentProfileAtTurnEnd(_)
            ) || matches!(
                request,
                LocalDaemonRequest::UpdateAgentConfig(r) if !only_usage_limit(r)
            );
            if is_settings_change && self.owned.agent_store.is_ancestor(target.id(), &actor) {
                return Err(denied(
                    "you cannot change the settings of an agent above you; ask that agent, an agent above it, or the owner",
                ));
            }
            self.authorize_peer_control(&actor, &target, super::peer_rooms::PeerControl::Cancel)?;
            if let LocalDaemonRequest::UpdateAgentConfig(r) = request {
                self.keep_peer_config_within_own(&actor, &target, r)?;
            }
        }
        if let LocalDaemonRequest::UpdateAgentConfig(r) = request {
            self.keep_configured_folders_inside_parent(&target, r)?;
        }
        // Deleting an agent ends its sub-agents with it (A4); only its own unsettled runs refuse.
        if deleting {
            let session = self.owned.session_store.get_session(room)?;
            if session.workflow_runs().iter().any(|run| {
                !run.status().is_terminal() && run.created_by_agent_id() == Some(target.id())
            }) {
                return Err(denied(
                    "child has unsettled workflow runs; ask it to settle them first",
                ));
            }
        }
        Ok(())
    }
}

impl KernelRuntimeState {
    /// Who may delete an agent that is not below the caller: the same owner, in the caller's own
    /// Room, never the caller itself or an agent above it (deleting that would delete the caller).
    pub fn authorize_delete_scope(
        &self,
        actor: &crate::agent::AgentInstance,
        target: &crate::agent::AgentInstance,
    ) -> Result<(), DaemonError> {
        self.authorize_cleanup_scope(actor, target)?;
        if self.owned.agent_store.is_ancestor(target.id(), actor) {
            return Err(denied(
                "that agent is above you; deleting it would delete you",
            ));
        }
        Ok(())
    }

    /// The same owner, in the caller's own Room, never the caller itself.
    pub fn authorize_cleanup_scope(
        &self,
        actor: &crate::agent::AgentInstance,
        target: &crate::agent::AgentInstance,
    ) -> Result<(), DaemonError> {
        let room = self.owned.session_store.get_session(actor.session_id())?;
        if target.session_id() != actor.session_id() {
            return Err(denied("target is outside the caller room"));
        }
        if target.id() == actor.id() {
            return Err(denied("an agent cannot delete itself"));
        }
        if !self.same_owner(actor.owner_user_id(), target.owner_user_id())
            || self.drives_as_room_guest(&room, actor)
        {
            return Err(denied(
                "an agent can only delete agents of its own owner in its Room",
            ));
        }
        Ok(())
    }
}

/// Every room a request acts on. Membership scope leaves out the requests whose handler checks the
/// agent's owner itself, or that act on a Room's workflows and Apps, so they are named here.
pub fn rooms_named(request: &LocalDaemonRequest) -> Vec<String> {
    use crate::runtime::session_membership::scope::{
        request_session_scope, SessionMembershipScope,
    };
    match request_session_scope(request) {
        Some(SessionMembershipScope::SessionId(room)) => return vec![room],
        Some(SessionMembershipScope::SessionIds(rooms)) => return rooms,
        // References and attachment ids resolve to a room inside their handler.
        Some(_) => return Vec::new(),
        None => {}
    }
    let room = match request {
        LocalDaemonRequest::UndoTurn(r) => &r.session_id,
        LocalDaemonRequest::SetWorkspaceLiveSyncMode(r) => &r.session_id,
        LocalDaemonRequest::GenerateWorkspaceCommitMessage(r) => &r.session_id,
        LocalDaemonRequest::RunAgentUtility(r) => &r.session_id,
        LocalDaemonRequest::AcceptAppHostAction(r) => &r.session_id,
        LocalDaemonRequest::GrantAppFile(r) => &r.session_id,
        LocalDaemonRequest::OpenAppExternalFiles(r) => match r.session_id.as_ref() {
            Some(room) => room,
            None => return Vec::new(),
        },
        LocalDaemonRequest::SaveAppFileExport(r) => &r.session_id,
        LocalDaemonRequest::BeginAppPublisherEnrollment(r) => &r.session_id,
        LocalDaemonRequest::BeginAppInstall(r) => &r.session_id,
        LocalDaemonRequest::BeginAppDevPush(r) => &r.session_id,
        LocalDaemonRequest::BeginAppUpdate(r) => &r.session_id,
        LocalDaemonRequest::PrepareDeploymentApps(r) => &r.session_id,
        LocalDaemonRequest::ApplyWorkflowCodeArtifact(r) => &r.session_id,
        LocalDaemonRequest::RunWorkflowCodeArtifact(r) => &r.session_id,
        LocalDaemonRequest::BindWorkflowCodeSource(r) => &r.session_id,
        LocalDaemonRequest::RebuildWorkflowCodeSource(r) => &r.session_id,
        LocalDaemonRequest::UpdateWorkflowCodeSourceFromWorkflow(r) => &r.session_id,
        LocalDaemonRequest::ListWorkflowRegistry(r) => &r.session_id,
        LocalDaemonRequest::GetWorkflowRegistryEntry(r) => &r.session_id,
        LocalDaemonRequest::AddWorkflowRegistryEntry(r) => &r.session_id,
        LocalDaemonRequest::AddWorkflowRegistryEntryFromWorkflow(r) => &r.session_id,
        LocalDaemonRequest::DeleteWorkflowRegistryEntry(r) => &r.session_id,
        LocalDaemonRequest::LoadWorkflowRegistryEntry(r) => &r.session_id,
        LocalDaemonRequest::RunWorkflowRegistryEntry(r) => &r.session_id,
        _ => return Vec::new(),
    };
    vec![room.clone()]
}

impl KernelRuntimeState {
    /// Every Room a request addresses, with references and attachments resolved. It does
    /// not depend on the Room agent tools setting, so a credential that names one Room
    /// is held to it either way. A reference that does not resolve addresses no Room
    /// here; the request then fails where it is handled.
    pub async fn rooms_addressed(&self, request: &LocalDaemonRequest) -> Vec<String> {
        use crate::runtime::session_membership::scope::{
            request_session_scope, SessionMembershipScope,
        };
        let resolved = match request_session_scope(request) {
            Some(SessionMembershipScope::SessionRef {
                session_ref,
                workspace_id,
            }) => {
                self.resolve_session_ref_id(&session_ref, workspace_id.as_deref())
                    .await
            }
            Some(SessionMembershipScope::DeleteSessionRef {
                session_ref,
                workspace_id,
            }) => {
                self.resolve_session_ref_id_for_delete(&session_ref, workspace_id.as_deref())
                    .await
            }
            Some(SessionMembershipScope::AttachmentId(attachment)) => {
                self.attachment_session_id(&attachment).await
            }
            _ => return rooms_named(request),
        };
        resolved.into_iter().collect()
    }

    /// Whether `request` of an agent that acts in the owner's place (row 2823) is about what a Room
    /// agent does not reach as itself: a workflow that is not its own, the focus of another Room, or
    /// hiding, moving or giving a new parent or an App to an agent outside its own tree. It then
    /// asks as the owner's client does.
    ///
    /// The owner's own settings per agent stay: an agent does not reach one above it or one with more
    /// authority, and only one without a limit starts agents that way, because agents started for the
    /// owner's client have none.
    pub fn reaches_beyond_its_room(&self, actor_id: &str, request: &LocalDaemonRequest) -> bool {
        use LocalDaemonRequest as R;
        let agents = &self.owned.agent_store;
        let Ok(actor) = agents.get_agent(actor_id) else {
            return false;
        };
        let as_itself = || self.authorize_room_agent_request(actor_id, request).is_ok();
        if actor.archived() {
            return false;
        }
        if crate::runtime::workflow_actor::is_workflow_command(request) {
            let its_own = as_itself()
                && self
                    .owned
                    .ensure_workflow_request_controlled_by_metaagent(request, actor_id)
                    .is_ok();
            return !its_own && (!starts_agents(request) || self.works_without_a_limit(&actor));
        }
        let everyone = agents.list_agents();
        let (room, target) = match request {
            // The focus of another Room, whoever is in it.
            R::FocusAgent(crate::local::FocusAgentRequest { session_id, .. })
            | R::CycleAgentFocus(crate::local::CycleAgentFocusRequest { session_id }) => {
                return session_id != actor.session_id()
                    && (self.owned.session_store.get_session(session_id)).is_ok_and(|room| {
                        self.same_owner(room.owner_user_id(), actor.owner_user_id())
                    });
            }
            R::HideAgent(r) => (Some(&r.session_id), &r.agent_id),
            R::HideSubAgents(r) => (Some(&r.session_id), &r.agent_id),
            R::SetAgentParent(r) => (Some(&r.session_id), &r.agent_id),
            R::MoveAgentToRemote(r) => (Some(&r.session_id), &r.agent_ref),
            R::MoveAgentToLocal(r) => (Some(&r.session_id), &r.agent_ref),
            R::GrantAgentExtension(r) => (None, &r.agent_ref),
            R::RevokeAgentExtension(r) => (None, &r.agent_ref),
            _ => return false,
        };
        let target = match room {
            Some(room) => {
                crate::runtime::room_tool_admission::resolve_agent(&everyone, room, target).ok()
            }
            None => {
                (everyone.iter()).find(|agent| agent.id() == target || agent.agent_ref() == target)
            }
        };
        // A new parent can take the limit off an agent that has the same authority only because of
        // its parent now, so an agent with a limit gives none.
        let may_place =
            !matches!(request, R::SetAgentParent(_)) || self.works_without_a_limit(&actor);
        target.is_some_and(|target| {
            target.id() != actor.id()
                && may_place
                && (target.session_id() != actor.session_id() || !as_itself())
                && self
                    .authorize_peer_control(&actor, target, super::peer_rooms::PeerControl::Cancel)
                    .is_ok()
        })
    }

    fn works_without_a_limit(&self, agent: &crate::agent::AgentInstance) -> bool {
        self.owned
            .session_store
            .get_session(agent.session_id())
            .is_ok_and(|room| {
                let mine = self.owned.agent_store.effective_execution_config(
                    &room,
                    agent,
                    &self.owned.session_store,
                );
                mine.permission_level == crate::provider::AgentPermissionLevel::Yolo
                    && mine.mode == crate::provider::AgentExecutionMode::Build
            })
    }

    /// Only an agent of the kernel's owner makes Rooms; a guest's agent and an agent of another
    /// owner ask the owner.
    pub fn authorize_room_create(
        &self,
        actor: &crate::agent::AgentInstance,
    ) -> Result<(), DaemonError> {
        let home = self.owned.session_store.get_session(actor.session_id())?;
        if self.drives_as_room_guest(&home, actor)
            || !self.acts_for_kernel_owner(actor.owner_user_id())
        {
            return Err(denied(
                "only the kernel owner's agents can create Rooms; ask the owner to create it",
            ));
        }
        Ok(())
    }

    /// Row 598: the kernel owner's agents may delete any of the owner's Rooms (not only Rooms
    /// they created). Guests (including an owner's agent driven by a guest prompt) and non-owner
    /// agents cannot delete Rooms, and an agent can never delete another owner's Room.
    pub fn authorize_room_delete(
        &self,
        actor: &crate::agent::AgentInstance,
        request: &crate::local::DeleteSessionRequest,
    ) -> Result<(), DaemonError> {
        let owner_only = || {
            denied(
                "only the kernel owner's agents can delete the owner's Rooms; ask the owner to delete this one",
            )
        };
        let home = self.owned.session_store.get_session(actor.session_id())?;
        if self.drives_as_room_guest(&home, actor)
            || !self.acts_for_kernel_owner(actor.owner_user_id())
        {
            return Err(owner_only());
        }
        let room = self
            .owned
            .session_store
            .read()
            .resolve_session_ref_for_delete(&request.session_ref, request.workspace_id.as_deref())
            .map_err(|_| denied("room is unavailable; pass a room id from `room list`"))?;
        if !self.same_owner(room.owner_user_id(), actor.owner_user_id()) {
            return Err(owner_only());
        }
        Ok(())
    }

    /// A child may start in another Room of the same owner.
    pub fn authorize_cross_room_spawn(
        &self,
        actor: &crate::agent::AgentInstance,
        request: &crate::local::SpawnAgentRequest,
    ) -> Result<(), DaemonError> {
        if request.worktree_id.is_some()
            || request.kernel_ref.is_some()
            || request.slice_ref.is_some()
            || request.worktree_placement.is_some()
        {
            return Err(denied(
                "a sub-agent in another Room starts in that Room's own folder",
            ));
        }
        let rooms = &self.owned.session_store;
        let own_room = rooms.get_session(actor.session_id())?;
        if self.drives_as_room_guest(&own_room, actor) {
            return Err(denied("the destination Room does not exist"));
        }
        let (Some(own_owner), Some(room_owner)) = (
            rooms.session_owner_user_id(actor.session_id()),
            rooms.session_owner_user_id(&request.session_id),
        ) else {
            return Err(denied("the destination Room does not exist"));
        };
        if !self.same_owner(&own_owner, &room_owner) {
            return Err(denied(
                "a sub-agent can only be created in a Room of the same owner",
            ));
        }
        Ok(())
    }

    /// A5: moving a sub-agent keeps it inside the folders of its own parent.
    /// A peer sets another agent's mode and permission only within its own; clearing them
    /// returns the agent to the Room's default, judged the same way.
    pub fn keep_peer_config_within_own(
        &self,
        actor: &crate::agent::AgentInstance,
        target: &crate::agent::AgentInstance,
        request: &crate::local::UpdateAgentConfigRequest,
    ) -> Result<(), DaemonError> {
        let actor_room = self.owned.session_store.get_session(actor.session_id())?;
        let mine = self.owned.agent_store.effective_execution_config(
            &actor_room,
            actor,
            &self.owned.session_store,
        );
        let target_room = self.owned.session_store.get_session(target.session_id())?;
        let room_default = crate::session::effective_agent_execution_config(&target_room, None);
        let level = request.permission_level.or(request
            .clear_permission_level
            .then_some(room_default.permission_level));
        let mode = request
            .execution_mode
            .or(request.clear_execution_mode.then_some(room_default.mode));
        if level.is_some_and(|level| !mine.permission_level.permits(level))
            || mode.is_some_and(|mode| !mine.mode.permits(mode))
        {
            return Err(denied(format!(
                "you run {:?} in {} mode, so you cannot set {} above that; ask the person or an agent above it",
                mine.permission_level,
                mine.mode,
                target.alias().unwrap_or(target.agent_ref()),
            )));
        }
        Ok(())
    }

    pub fn keep_configured_folders_inside_parent(
        &self,
        target: &crate::agent::AgentInstance,
        request: &crate::local::UpdateAgentConfigRequest,
    ) -> Result<(), DaemonError> {
        let Some(parent_id) = target.parent_agent_id() else {
            return Ok(());
        };
        let parent = self.owned.agent_store.get_agent(parent_id)?;
        let session = self.owned.session_store.get_session(parent.session_id())?;
        for directory in [&request.workspace_id, &request.worktree_id]
            .into_iter()
            .flatten()
            .map(|directory| directory.trim())
            .filter(|directory| !directory.is_empty())
        {
            crate::agent::authority_limit::check_directory(&parent, &session, directory)?;
        }
        Ok(())
    }

    pub fn authorize_room_extension_target(
        &self,
        actor: &crate::agent::AgentInstance,
        reference: &str,
    ) -> Result<(), DaemonError> {
        let agents = self
            .owned
            .agent_store
            .get_session_agents(actor.session_id());
        let target = crate::runtime::room_tool_admission::resolve_agent(
            &agents,
            actor.session_id(),
            reference,
        )?;
        if target.id() == actor.id() {
            return Ok(());
        }
        in_subtree(actor, target, &agents)
    }
}

impl KernelRuntimeOwnedState {
    /// Row 1162: an assistant works above Rooms with the owner's own reach, so the Room
    /// confinement of Room agents does not apply to its thread's agent. What the owner's own
    /// client is refused (payments and secrets, `authorize_reach_request`, checked before this)
    /// stays refused to it.
    pub fn is_assistant_agent(&self, agent: &crate::agent::AgentInstance) -> bool {
        self.session_store
            .get_session(agent.session_id())
            .is_ok_and(|room| room.is_assistant_agent(agent))
    }
}

/// A workflow request that can start agents of its own.
fn starts_agents(request: &LocalDaemonRequest) -> bool {
    matches!(
        request,
        LocalDaemonRequest::CreateAgentWorkflow(_)
            | LocalDaemonRequest::ApplyWorkflowCode(_)
            | LocalDaemonRequest::ApplyWorkflowCodeArtifact(_)
            | LocalDaemonRequest::RunWorkflowCode(_)
            | LocalDaemonRequest::RunWorkflowCodeArtifact(_)
            | LocalDaemonRequest::RebuildWorkflowCodeSource(_)
            | LocalDaemonRequest::ApplyWorkflowDesignOp(_)
            | LocalDaemonRequest::LoadWorkflowRegistryEntry(_)
            | LocalDaemonRequest::RunWorkflowRegistryEntry(_)
            | LocalDaemonRequest::MaterializeWorkflowPublication(_)
            | LocalDaemonRequest::ActivateWorkflowPublicationRuntime(_)
    )
}

/// A config change that only takes back or re-arms the usage-limit resume.
pub fn only_usage_limit(r: &crate::local::UpdateAgentConfigRequest) -> bool {
    r.usage_limit.is_some() && r.instructions.is_none() && !r.changes_config()
}
