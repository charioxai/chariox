// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Peers across the rooms of one owner on this kernel: any agent that is neither above nor
//! below the caller. A peer is addressed in its room. Row 405 (PA12): the owner's agents also name
//! the owner's sub-agents in another room; for guests and other owners they stay hidden in their tree.
use super::*;
use crate::runtime::room_tool_admission::{denied, resolve_agent};

/// Unknown rooms, other owners' rooms and hidden sub-agents give the same answer, so a peer
/// learns nothing about what it cannot address.
fn unavailable() -> DaemonError {
    denied("agent is unavailable in that room")
}

impl KernelRuntimeState {
    /// The message target: in the caller's room by default, or, when `room` names another room
    /// of the same owner, any of the owner's agents there (row 405, PA12: sub-agents too).
    pub fn resolve_message_target(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        room: Option<&str>,
        reference: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.resolve_exact_message_target(session, sender, room, reference)
            .map_err(|error| match error {
                DaemonError::MachineRequest { code, message }
                    if message.starts_with("agent is unavailable in ") =>
                {
                    let close = self.close_aliases(session, sender, reference);
                    DaemonError::MachineRequest {
                        message: if close.is_empty() {
                            message
                        } else {
                            format!("{message}; close aliases: {}", close.join(", "))
                        },
                        code,
                    }
                }
                error => error,
            })
    }

    /// The agents `sender` can address whose alias contains the unknown name or is contained in
    /// it, each with its Room: the near misses of a typed alias (`codexaccount`, `codexaccount-r2`).
    fn close_aliases(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        reference: &str,
    ) -> Vec<String> {
        const MIN_CHARS: usize = 3;
        const MAX_LISTED: usize = 5;
        let wanted = reference.trim().trim_start_matches('@').to_lowercase();
        if wanted.chars().count() < MIN_CHARS {
            return Vec::new();
        }
        let mut close = Vec::new();
        for room in self.reachable_rooms(session, sender) {
            let Some(room_id) = room["id"].as_str() else {
                continue;
            };
            let current = room_id == session.id();
            for agent in self.session_agents(room_id) {
                let Some(alias) = agent.alias().map(str::to_lowercase) else {
                    continue;
                };
                if (!current && (agent.is_sub_agent() || agent.archived()))
                    || alias.chars().count() < MIN_CHARS
                    || !(alias.contains(&wanted) || wanted.contains(&alias))
                {
                    continue;
                }
                close.push(format!(
                    "@{} (room `{room_id}`{})",
                    agent.alias().unwrap_or_default(),
                    room["name"]
                        .as_str()
                        .map_or_else(String::new, |name| format!(" \"{name}\""))
                ));
            }
        }
        close.sort();
        close.truncate(MAX_LISTED);
        close
    }

    /// Resolve the room ID that a scoped message (`scope: "descendants"` or `scope: "room"`)
    /// targets, enforcing guest isolation and same-owner access identically to single-target sends.
    pub fn resolve_message_scope_room(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        room: Option<&str>,
    ) -> Result<String, DaemonError> {
        let room = room
            .map(str::trim)
            .filter(|room| !room.is_empty())
            .unwrap_or(session.id());
        if room == session.id() {
            return Ok(session.id().to_owned());
        }
        if self.drives_as_room_guest(session, sender) {
            return Err(denied(
                "a guest of this room reaches only the agents in this room; ask the room's owner",
            ));
        }
        let resolved = self
            .owned
            .session_store
            .read()
            .resolve_session_ref(room, None)
            .map_err(|_| unavailable())?;
        if !self.same_owner(resolved.owner_user_id(), sender.owner_user_id()) {
            return Err(unavailable());
        }
        Ok(resolved.id().to_owned())
    }

    fn resolve_exact_message_target(
        &self,
        session: &crate::session::RuntimeSession,
        sender: &crate::agent::AgentInstance,
        room: Option<&str>,
        reference: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let reference = reference.trim_start_matches('@');
        let room = room
            .map(str::trim)
            .filter(|room| !room.is_empty())
            .unwrap_or(session.id());
        if room == session.id() {
            let target = resolve_agent(&self.session_agents(room), room, reference).cloned()?;
            if target.archived() {
                return Err(denied("agent is unavailable in this room"));
            }
            return Ok(target);
        }
        if self.drives_as_room_guest(session, sender) {
            return Err(denied(
                "a guest of this room reaches only the agents in this room; ask the room's owner",
            ));
        }
        let room = self
            .room_for_messages(room)
            .map_err(|_| unavailable())?
            .id()
            .to_owned();
        let target =
            self.resolve_same_owner_room_agent(sender.owner_user_id(), &room, reference)?;
        // Row 405 (PA12): the caller is the owner's agent (not a guest) and the room is the
        // owner's, so the owner's sub-agents there are addressable as the owner can see them;
        // what it may then do is the peer check's (the permission comparison stays).
        if !target.archived() {
            return Ok(target);
        }
        Err(unavailable())
    }

    /// The rooms `--room` accepts for `caller` on this kernel: its own, marked current, and the
    /// other rooms of its owner. A guest of a room reaches no other room.
    pub fn reachable_rooms(
        &self,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
    ) -> Vec<serde_json::Value> {
        let guest = self.drives_as_room_guest(session, caller);
        let mut rooms = self
            .owned
            .session_store
            .list_sessions()
            .into_iter()
            .filter(|room| {
                room.id() == session.id()
                    || (!guest
                        && !room.is_hidden()
                        && room.status() != crate::session::SessionStatus::Ended
                        && self.same_owner(room.owner_user_id(), caller.owner_user_id()))
            })
            .collect::<Vec<_>>();
        rooms.sort_by(|a, b| a.id().cmp(b.id()));
        rooms
            .iter()
            .map(|room| {
                serde_json::json!({
                    "id": room.id(),
                    "name": room.alias(),
                    "current": room.id() == session.id(),
                })
            })
            .collect()
    }

    /// The owner's tree across Rooms. Keep sub-agents out of the membership and
    /// pane lists, and never load work history to report who is working.
    pub fn owner_agent_page(
        &self,
        session: &crate::session::RuntimeSession,
        caller: &crate::agent::AgentInstance,
        after: Option<&str>,
    ) -> Result<serde_json::Value, DaemonError> {
        use super::tool_dispatch::list_page;
        if self.drives_as_room_guest(session, caller) {
            return Err(denied("A guest's agent cannot inspect other Rooms"));
        }
        let cursor = after
            .map(|value| {
                value
                    .split_once(':')
                    .filter(|(room, agent)| !room.is_empty() && !agent.is_empty())
                    .ok_or_else(|| denied("Use the next_after cursor from room agents"))
            })
            .transpose()?;
        let mut rooms = self.owned.session_store.list_sessions();
        rooms.sort_unstable_by(|a, b| a.id().cmp(b.id()));
        let rows = rooms
            .into_iter()
            .filter(|room| {
                cursor.is_none_or(|(id, _)| room.id() >= id)
                    && self
                        .owned
                        .authorize_owner_room(session, caller, room)
                        .is_ok()
            })
            .flat_map(|room| {
                let room = self.with_live_agent_activity(self.stored_session_for_read(room));
                let mut agents = room
                    .agents()
                    .iter()
                    .filter(|agent| {
                        agent.visible_in_freeform()
                            && self.same_owner(agent.owner_user_id(), caller.owner_user_id())
                            && (!agent.hidden() || room.has_prompt_work_for_agent(agent.id()))
                            && cursor.is_none_or(|key| (room.id(), agent.id()) > key)
                    })
                    .collect::<Vec<_>>();
                agents.sort_unstable_by_key(|agent| agent.id());
                agents
                    .into_iter()
                    .take(list_page::LIST_ROWS as usize + 1)
                    .map(|agent| {
                        let mut row = serde_json::json!({
                            "room_id": room.id(),
                            "id": agent.id(),
                            "alias": agent.alias(),
                            "state": agent.state(),
                            "is_processing": agent.is_processing(),
                            "parent_agent_id": agent.parent_agent_id(),
                        });
                        if let Some(parent_room) = agent.parent_room_id() {
                            row["parent_room_id"] = parent_room.into();
                        }
                        (format!("{}:{}", room.id(), agent.id()), row)
                    })
                    .collect::<Vec<_>>()
            });
        let (agents, next_after) = list_page::page_with_budget(rows, 14 * 1024)?;
        Ok(serde_json::json!({"agents": agents, "next_after": next_after}))
    }

    pub fn drives_as_room_guest(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
    ) -> bool {
        self.owned.drives_as_room_guest(session, agent)
    }

    /// An ordinary agent of a room of `owner`, the one address a peer has across rooms. Every
    /// other answer (another owner's room, a missing room, a sub-agent, an archived agent, an
    /// unknown or ambiguous name) is the same refusal.
    pub fn resolve_peer_agent(
        &self,
        owner: &str,
        room: &str,
        reference: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let target = self.resolve_same_owner_room_agent(owner, room, reference)?;
        if target.is_sub_agent() || target.archived() {
            return Err(unavailable());
        }
        Ok(target)
    }

    fn resolve_same_owner_room_agent(
        &self,
        owner: &str,
        room: &str,
        reference: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let reference = reference.trim().trim_start_matches('@');
        let other = self
            .owned
            .session_store
            .get_session(room)
            .map_err(|_| unavailable())?;
        if !self.same_owner(other.owner_user_id(), owner) {
            return Err(unavailable());
        }
        let agents = self.session_agents(room);
        resolve_agent(&agents, room, reference)
            .cloned()
            .map_err(|_| unavailable())
    }
}

/// What a peer does to another agent's running turn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PeerControl {
    Steer,
    Cancel,
}

impl KernelRuntimeState {
    /// Inside one tree the tree decides: the agents above an agent control it, and an agent
    /// only messages the agents above it. Any other agent of the same owner is a peer and may
    /// steer or cancel when its authority is at least the target's.
    /// Row 405: the owner's agents control any of the owner's agents: one above it, or a peer
    /// the peer check admits (same owner; the owner's per-agent permission comparison stays).
    pub fn authorize_agent_control(
        &self,
        actor: &crate::agent::AgentInstance,
        target: &crate::agent::AgentInstance,
    ) -> Result<(), DaemonError> {
        if actor.id() == target.id() {
            return Err(denied("only the agents above an agent can control it"));
        }
        if self.owned.agent_store.is_ancestor(actor.id(), target) {
            return Ok(());
        }
        self.authorize_peer_control(actor, target, PeerControl::Cancel)
    }

    pub fn authorize_peer_control(
        &self,
        actor: &crate::agent::AgentInstance,
        target: &crate::agent::AgentInstance,
        control: PeerControl,
    ) -> Result<(), DaemonError> {
        let store = &self.owned.agent_store;
        let actor_above = store.is_ancestor(actor.id(), target);
        let actor_below = store.is_ancestor(target.id(), actor);
        if actor_above || (actor_below && control == PeerControl::Steer) {
            if actor.session_id() != target.session_id() {
                let source = self.owned.session_store.get_session(actor.session_id())?;
                if self.drives_as_room_guest(&source, actor) {
                    return Err(unavailable());
                }
            }
            return Ok(());
        }
        if actor_below {
            return Err(denied("only the agents above an agent can control it"));
        }
        let target_session = self
            .owned
            .session_store
            .get_session(target.session_id())
            .map_err(|_| unavailable())?;
        // Row 405: any of the owner's agents, in any room.
        if !self.same_owner(target_session.owner_user_id(), actor.owner_user_id()) {
            return Err(unavailable());
        }
        let actor_session = self.owned.session_store.get_session(actor.session_id())?;
        let mine = self.owned.agent_store.effective_execution_config(
            &actor_session,
            actor,
            &self.owned.session_store,
        );
        self.peer_authority_covers(mine, &target_session, target)
            .map_err(|theirs| {
                denied(format!(
                    "{} has more authority than you ({:?} in {} mode, you run {:?} in {} mode); send it a message instead",
                    target.alias().unwrap_or(target.agent_ref()),
                    theirs.permission_level,
                    theirs.mode,
                    mine.permission_level,
                    mine.mode,
                ))
            })
    }

    /// The authority rule for a peer's steer or cancel: the caller's level and mode are at least
    /// the target's. Returns the target's authority when they are not.
    pub fn peer_authority_covers(
        &self,
        mine: crate::session::EffectiveAgentExecutionConfig,
        target_session: &crate::session::RuntimeSession,
        target: &crate::agent::AgentInstance,
    ) -> Result<(), crate::session::EffectiveAgentExecutionConfig> {
        let theirs = self.owned.agent_store.effective_execution_config(
            target_session,
            target,
            &self.owned.session_store,
        );
        if mine.permission_level.permits(theirs.permission_level) && mine.mode.permits(theirs.mode)
        {
            return Ok(());
        }
        Err(theirs)
    }
}

impl KernelRuntimeOwnedState {
    /// A guest of a room is a member that is not its owner under any identity: it owns the
    /// agent, or it started the agent's running turn. What a guest drives reaches only the agents
    /// of that room.
    pub fn drives_as_room_guest(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &crate::agent::AgentInstance,
    ) -> bool {
        agent.answers_visitor()
            || agent.works_for_a_guest()
            || !self.acts_for_owner_in(
                session.owner_user_id(),
                agent.owner_user_id(),
                session.owner_user_id(),
            )
            || match self
                .prompt_state_owner
                .active_prompt_for_agent(session, agent.id())
            {
                Some(prompt) => {
                    prompt.a_guest_wrote()
                        || prompt.source_user_id().is_some_and(|user| {
                            !self.acts_for_owner_in(
                                session.owner_user_id(),
                                user,
                                session.owner_user_id(),
                            )
                        })
                }
                None => self.provider_run_took_guest_words(session.id(), agent.id()),
            }
    }
}
