//! A4: ending, closing, archiving, or deleting any agent, Assistant, Room, or Project ends only
//! what lives in the same Room. Same-room sub-agents end with their parent; agents in other Rooms
//! stay alive, keep their name, settings, rights, and history, and belong to the person (`None`)
//! from then on, staying visible in their own Room.
use super::*;
use crate::durable_state::agent_subtree_deletion::AGENT_SUBTREE_DELETING;

impl KernelRuntimeState {
    /// Direct children of `parent_id`, oldest first, so a walk is stable.
    pub fn sub_agents_of(&self, parent_id: &str) -> Vec<crate::agent::AgentInstance> {
        let mut children = self
            .owned
            .agent_store
            .list_agents()
            .into_iter()
            .filter(|agent| agent.parent_agent_id() == Some(parent_id))
            .collect::<Vec<_>>();
        children.sort_by(|left, right| {
            (left.created_at_ms(), left.id()).cmp(&(right.created_at_ms(), right.id()))
        });
        children
    }

    /// Direct children of `parent_id` that live in `session_id`, oldest first.
    pub fn same_room_sub_agents_of(
        &self,
        parent_id: &str,
        session_id: &str,
    ) -> Vec<crate::agent::AgentInstance> {
        let mut children = self
            .owned
            .agent_store
            .list_agents()
            .into_iter()
            .filter(|agent| {
                agent.session_id() == session_id && agent.parent_agent_id() == Some(parent_id)
            })
            .collect::<Vec<_>>();
        children.sort_by(|left, right| {
            (left.created_at_ms(), left.id()).cmp(&(right.created_at_ms(), right.id()))
        });
        children
    }

    /// Every descendant of `root_id` in depth-first order, `root_id` excluded.
    pub fn descendants_depth_first(&self, root_id: &str) -> Vec<crate::agent::AgentInstance> {
        let mut found = Vec::new();
        let mut seen = std::collections::HashSet::from([root_id.to_owned()]);
        let mut stack = self.sub_agents_of(root_id);
        stack.reverse();
        while let Some(agent) = stack.pop() {
            if !seen.insert(agent.id().to_owned()) {
                continue;
            }
            let mut children = self.sub_agents_of(agent.id());
            children.reverse();
            stack.extend(children);
            found.push(agent);
        }
        found
    }

    /// Every descendant of `root_id` living in `session_id` in depth-first order, `root_id`
    /// excluded. Agents in other Rooms are never included.
    pub fn same_room_descendants_depth_first(
        &self,
        root_id: &str,
        session_id: &str,
    ) -> Vec<crate::agent::AgentInstance> {
        let mut found = Vec::new();
        let mut seen = std::collections::HashSet::from([root_id.to_owned()]);
        let mut stack = self.same_room_sub_agents_of(root_id, session_id);
        stack.reverse();
        while let Some(agent) = stack.pop() {
            if !seen.insert(agent.id().to_owned()) {
                continue;
            }
            let mut children = self.same_room_sub_agents_of(agent.id(), session_id);
            children.reverse();
            stack.extend(children);
            found.push(agent);
        }
        found
    }

    /// Marks the agent and every same-room descendant as deleting in one durable record.
    /// Agents in other Rooms are never marked deleting.
    pub fn mark_subtree_deleting(
        &self,
        agent_id: &str,
        caller_user_id: &str,
    ) -> Result<(), DaemonError> {
        self.authorize_current_external_command()?;
        let root = self
            .owned
            .ensure_agent_owner(agent_id, caller_user_id, "destroy agent")?;
        let descendants = self.same_room_descendants_depth_first(root.id(), root.session_id());
        if descendants.is_empty() {
            return Ok(());
        }
        let agent_ids = std::iter::once(root.id())
            .chain(descendants.iter().map(|agent| agent.id()))
            .collect::<Vec<_>>();
        self.owned.durable_state_store.append_event(
            AGENT_SUBTREE_DELETING,
            Some(root.id().to_owned()),
            serde_json::json!({ "session_id": root.session_id(), "agent_ids": agent_ids }),
        )?;
        Ok(())
    }

    /// Marks an already-planned finished subtree as deleting in one durable record.
    pub fn mark_selected_subtree_deleting(
        &self,
        root: &crate::agent::AgentInstance,
        selected_ids: &[String],
        caller_user_id: &str,
    ) -> Result<(), DaemonError> {
        self.authorize_current_external_command()?;
        self.owned
            .ensure_agent_owner(root.id(), caller_user_id, "delete finished agents")?;
        if selected_ids.len() <= 1 {
            return Ok(());
        }
        self.owned.durable_state_store.append_event(
            AGENT_SUBTREE_DELETING,
            Some(root.id().to_owned()),
            serde_json::json!({ "session_id": root.session_id(), "agent_ids": selected_ids }),
        )?;
        Ok(())
    }

    /// Destroys `agent_id` first — so a failed deletion (such as an unreachable worker machine)
    /// leaves children, open cards, and `created_peers` links completely untouched and retryable —
    /// then destroys its same-room sub-agents depth-first, detaches cross-room children to the
    /// person (`None`), hands up any remaining open cards held by departing agents for surviving
    /// askers, and releases `created_peers` links without deleting remote peers.
    pub async fn destroy_subtree(
        &self,
        agent_id: &str,
        caller_user_id: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let root = self
            .owned
            .ensure_agent_owner(agent_id, caller_user_id, "destroy agent")?;
        let session_id = root.session_id().to_owned();
        let same_room_descendants = self.same_room_descendants_depth_first(root.id(), &session_id);
        let departing_owned: Vec<String> = std::iter::once(root.id().to_owned())
            .chain(same_room_descendants.iter().map(|a| a.id().to_owned()))
            .collect();
        let departing_ids: std::collections::HashSet<&str> =
            departing_owned.iter().map(String::as_str).collect();
        let destroyed = self
            .destroy_one_agent(agent_id, caller_user_id, false)
            .await?;
        let destroyed_children = self
            .destroy_same_room_sub_agents_of(destroyed.id(), &session_id)
            .await;
        let mut destroyed_owned = Vec::with_capacity(1 + destroyed_children.len());
        destroyed_owned.push(destroyed.id().to_owned());
        destroyed_owned.extend(destroyed_children);
        let destroyed_ids: std::collections::HashSet<&str> =
            destroyed_owned.iter().map(String::as_str).collect();
        if let Err(error) = self
            .detach_cross_room_children_of_departing_agents(None, &session_id, &destroyed_ids)
            .await
        {
            tracing::warn!(%error, agent_id, "cross-room detach after single-agent delete retained for the next pass");
        }
        // Hand up any open cards still held by any destroyed agent (including cross-room chains
        // whose intermediate Room was already closed), skipping cards asked by departing same-room
        // helpers so no false alert or wake fires for a question deleted in the same step.
        for destroyed_id in &destroyed_owned {
            if let Err(error) = self
                .move_decisions_up_excluding(&session_id, destroyed_id, &departing_ids)
                .await
            {
                tracing::warn!(
                    %error,
                    agent_id = destroyed_id.as_str(),
                    "decision hand-up after single-agent delete retained for the next pass"
                );
            }
        }
        if let Err(error) = self.release_created_peers_for_deleted_agents(&destroyed_ids) {
            tracing::warn!(%error, agent_id, "created_peers release after single-agent delete retained for the next pass");
        }
        self.notify_lost_peer_follows();
        Ok(destroyed)
    }

    /// Destroys what is left below an agent in the SAME Room depth-first. Cross-room children are
    /// never destroyed; each same-room child is destroyed before any of its cross-room children or
    /// links are touched, so a failed remote worker deletion leaves that child intact for retry.
    /// Returns the IDs of same-room sub-agents that were actually destroyed.
    pub async fn destroy_same_room_sub_agents_of(
        &self,
        parent_id: &str,
        session_id: &str,
    ) -> Vec<String> {
        let mut destroyed_ids = Vec::new();
        let mut stack = self.same_room_sub_agents_of(parent_id, session_id);
        stack.reverse();
        while let Some(child) = stack.pop() {
            let owner = child.owner_user_id().to_owned();
            match self.destroy_one_agent(child.id(), &owner, true).await {
                Ok(_) => {
                    destroyed_ids.push(child.id().to_owned());
                    let mut grandchildren = self.same_room_sub_agents_of(child.id(), session_id);
                    grandchildren.reverse();
                    stack.extend(grandchildren);
                }
                Err(error) => tracing::warn!(%error, agent_id = child.id(),
                    "A4: sub-agent cleanup retained for the next pass"),
            }
        }
        destroyed_ids
    }

    /// Whether an agent's direct creator was itself deleted (`agent.deleted`). Closing, archiving,
    /// or deleting a Room (or an unreachable creator on another machine) never ends agents or
    /// peers in other Rooms.
    pub fn creator_permanently_deleted(
        &self,
        _parent_room_id: Option<&str>,
        parent_agent_id: &str,
        known_live_agents: Option<&std::collections::HashSet<String>>,
    ) -> bool {
        let creator_live = match known_live_agents {
            Some(known) => known.contains(parent_agent_id),
            None => self.owned.agent_store.get_agent(parent_agent_id).is_ok(),
        };
        if creator_live {
            return false;
        }
        self.deletion_recorded(parent_agent_id)
    }

    /// Single detachment rule for an agent in another Room whose parent (or parent Room) is gone
    /// for good: re-checks under the interaction lock that `child_id` still points at the
    /// departing Room/parent (so a concurrent live `SetAgentParent` is never overwritten), clears
    /// its parent to `None` (the person) — keeping it visible in its own Room with unchanged
    /// rights — persists `agent.updated` before updating memory, and moves its subtree's open
    /// decision cards to the person.
    pub async fn detach_cross_room_agent(
        &self,
        child_id: &str,
        departing_room_id: Option<&str>,
        departing_agent_ids: &std::collections::HashSet<&str>,
    ) -> Result<Option<String>, DaemonError> {
        let (updated, moved) = {
            let _mutation = self
                .owned
                .pending_interactions
                .mutation
                .lock()
                .map_err(|_| DaemonError::LocalTransport {
                    operation: "runtime interaction",
                    message: "Interaction store is unavailable".into(),
                })?;
            let Ok(current) = self.owned.agent_store.get_agent(child_id) else {
                return Ok(None);
            };
            let still_points_to_departing = departing_room_id
                .is_some_and(|room| current.parent_room_id() == Some(room))
                || current
                    .parent_agent_id()
                    .is_some_and(|parent| departing_agent_ids.contains(parent));
            if !still_points_to_departing {
                return Ok(None);
            }
            let mut detached = current.clone();
            detached.set_parent_agent(None);
            self.owned.durable_state_store.append_event(
                "agent.updated",
                Some(detached.id().to_string()),
                serde_json::json!({
                    "agent": detached,
                    "capability_name": null,
                    "moved_by": null,
                }),
            )?;
            let updated = self.owned.agent_store.set_parent_agent(child_id, None)?;
            let moved = self.owned.move_subtree_decisions(updated.id())?;
            (updated, moved)
        };
        self.finish_moved_decisions(&moved).await?;
        Ok(Some(updated.session_id().to_owned()))
    }

    /// Detaches every agent living outside `source_room_id` whose parent is in `departing_ids`
    /// (or whose `parent_room_id` is `departing_room_id`) so it belongs to the person (`None`),
    /// persists `agent.updated` before updating memory, moves open cards to the person, and
    /// refreshes affected Room snapshots.
    async fn detach_cross_room_children_of_departing_agents(
        &self,
        departing_room_id: Option<&str>,
        source_room_id: &str,
        departing_ids: &std::collections::HashSet<&str>,
    ) -> Result<(), DaemonError> {
        let mut to_detach: Vec<crate::agent::AgentInstance> = self
            .owned
            .agent_store
            .list_agents()
            .into_iter()
            .filter(|agent| {
                agent.session_id() != source_room_id
                    && (departing_room_id.is_some_and(|room| agent.parent_room_id() == Some(room))
                        || agent
                            .parent_agent_id()
                            .is_some_and(|parent| departing_ids.contains(parent)))
            })
            .collect();
        to_detach.sort_by(|left, right| {
            (left.session_id(), left.created_at_ms(), left.id()).cmp(&(
                right.session_id(),
                right.created_at_ms(),
                right.id(),
            ))
        });
        let to_detach_ids: Vec<String> = to_detach
            .into_iter()
            .map(|agent| agent.id().to_owned())
            .collect();
        let mut affected_rooms = std::collections::BTreeSet::new();
        for agent_id in &to_detach_ids {
            if let Some(room_id) = self
                .detach_cross_room_agent(agent_id, departing_room_id, departing_ids)
                .await?
            {
                affected_rooms.insert(room_id);
            }
        }
        for room_id in affected_rooms {
            let _ = self.owned.session_snapshot(&room_id);
        }
        Ok(())
    }

    /// Single rule for deleting ANY Room, Project, or Assistant (active or already closed):
    /// agents living in OTHER Rooms keep running (including working agents and their own helpers),
    /// keep their name, settings, rights, and history, and belong to the person (`None`) from then
    /// on, staying visible in their own Room. Cross-room/cross-kernel `created_peers` links for
    /// the deleted Room are released without deleting the remote peers. Durable writes happen
    /// before in-memory changes and every storage error is returned so `session.deleted` is never
    /// written until every detach and link release succeeds.
    pub async fn detach_cross_room_children_of_deleted_room(
        &self,
        session_id: &str,
        departing_agent_ids: &[String],
    ) -> Result<(), DaemonError> {
        let departing_ids: std::collections::HashSet<&str> =
            departing_agent_ids.iter().map(String::as_str).collect();
        self.detach_cross_room_children_of_departing_agents(
            Some(session_id),
            session_id,
            &departing_ids,
        )
        .await?;
        // Hand up any open cards still held by any departing agent of this Room (including
        // 3-Room chains where an intermediate Room was closed and removed from `agent_store`),
        // skipping cards asked by agents of this departing Room.
        for departing_id in departing_agent_ids {
            self.move_decisions_up_excluding(session_id, departing_id, &departing_ids)
                .await?;
        }
        self.release_created_peers_for_deleted_room(session_id)?;
        Ok(())
    }

    pub fn release_created_peers_for_deleted_room(
        &self,
        session_id: &str,
    ) -> Result<(), DaemonError> {
        let links = self.owned.durable_state_store.created_peers()?;
        for link in links {
            if link.creator_room == session_id {
                self.release_created_peer(link)?;
            }
        }
        Ok(())
    }

    pub fn release_created_peers_for_deleted_agents(
        &self,
        agent_ids: &std::collections::HashSet<&str>,
    ) -> Result<(), DaemonError> {
        if agent_ids.is_empty() {
            return Ok(());
        }
        let links = self.owned.durable_state_store.created_peers()?;
        for link in links {
            if agent_ids.contains(link.creator_agent.as_str()) {
                self.release_created_peer(link)?;
            }
        }
        Ok(())
    }

    /// Finishes what a crash or a failed cleanup cut short:
    /// 1. Same-room sub-agents marked deleting by direct single-agent deletion (`DestroyAgent`),
    ///    skipping any mark whose `session_id` does not match the agent's own Room.
    /// 2. Cross-room agents whose parent agent (`agent.deleted`) or parent Room (`session.deleted`)
    ///    is gone for good: runs the exact same `detach_cross_room_agent` rule (never ending them,
    ///    clearing parent to `None` so they belong to the person) and releases any leftover
    ///    `created_peers` links.
    /// 3. Same-room sub-agents whose direct parent agent in the same Room was deleted
    ///    (`agent.deleted`).
    ///
    /// A closed or archived Room (or an unreachable creator on another machine) is never deleted.
    /// Run at startup and by the scheduler. Returns how many roots it ended.
    pub async fn end_orphaned_sub_agents(&self) -> usize {
        let marked = match self.owned.durable_state_store.agents_marked_deleting() {
            Ok(marked) => marked,
            Err(error) => {
                tracing::warn!(%error, "A4: deletion pass retained for the next run");
                return 0;
            }
        };
        let mut ended = 0;
        for (mark_session_id, agent_id) in &marked {
            let Some(mark_session_id) = mark_session_id.as_deref() else {
                continue;
            };
            if let Ok(agent) = self.owned.agent_store.get_agent(agent_id) {
                if agent.session_id() == mark_session_id {
                    ended += self.end_retained(&agent).await;
                }
            }
        }
        let agents = self.owned.agent_store.list_agents();
        let known = agents
            .iter()
            .map(|agent| agent.id().to_owned())
            .collect::<std::collections::HashSet<_>>();
        let mut detached_rooms = std::collections::BTreeSet::new();
        let mut deleted_creator_rooms = std::collections::BTreeSet::new();
        let mut deleted_creator_agents = std::collections::BTreeSet::new();
        let cross_room_orphans: Vec<(String, String, String, bool)> = agents
            .iter()
            .filter_map(|agent| {
                let parent = agent.parent_agent_id()?;
                if known.contains(parent) {
                    return None;
                }
                let parent_room = agent.parent_room_id()?;
                if parent_room == agent.session_id() {
                    return None;
                }
                let room_deleted = self.owned.session_store.get_session(parent_room).is_err()
                    && self.session_deletion_recorded(parent_room);
                let agent_deleted = self.deletion_recorded(parent);
                if room_deleted || agent_deleted {
                    Some((
                        agent.id().to_owned(),
                        parent_room.to_owned(),
                        parent.to_owned(),
                        room_deleted,
                    ))
                } else {
                    None
                }
            })
            .collect();
        let detached_ids: std::collections::HashSet<&str> = cross_room_orphans
            .iter()
            .map(|(id, _, _, _)| id.as_str())
            .collect();
        for (agent_id, parent_room, parent_id, room_deleted) in &cross_room_orphans {
            let departing_parent = std::collections::HashSet::from([parent_id.as_str()]);
            match self
                .detach_cross_room_agent(
                    agent_id,
                    room_deleted.then_some(parent_room.as_str()),
                    &departing_parent,
                )
                .await
            {
                Ok(Some(room_id)) => {
                    detached_rooms.insert(room_id);
                    if *room_deleted {
                        deleted_creator_rooms.insert(parent_room.clone());
                    } else {
                        deleted_creator_agents.insert(parent_id.clone());
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(%error, agent_id, parent_room, parent_id, "cross-room detach retained for the next pass");
                }
            }
        }
        for room_id in detached_rooms {
            let _ = self.owned.session_snapshot(&room_id);
        }
        for deleted_room in deleted_creator_rooms {
            if let Err(error) = self.release_created_peers_for_deleted_room(&deleted_room) {
                tracing::warn!(%error, deleted_room, "created_peers link release for deleted Room retained for the next pass");
            }
        }
        if !deleted_creator_agents.is_empty() {
            let deleted_agent_refs: std::collections::HashSet<&str> =
                deleted_creator_agents.iter().map(String::as_str).collect();
            if let Err(error) = self.release_created_peers_for_deleted_agents(&deleted_agent_refs) {
                tracing::warn!(%error, "created_peers link release for deleted agents retained for the next pass");
            }
        }
        for orphan in agents.iter().filter(|agent| {
            !detached_ids.contains(agent.id())
                && agent
                    .parent_room_id()
                    .is_none_or(|room| room == agent.session_id())
                && agent.parent_agent_id().is_some_and(|parent| {
                    self.creator_permanently_deleted(agent.parent_room_id(), parent, Some(&known))
                })
        }) {
            ended += self.end_retained(orphan).await;
        }
        ended
    }

    pub fn session_deletion_recorded(&self, session_id: &str) -> bool {
        self.owned
            .durable_state_store
            .session_deletion_recorded(session_id)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, session_id, "A4: orphan retained for the next pass");
                false
            })
    }

    fn deletion_recorded(&self, agent_id: &str) -> bool {
        self.owned
            .durable_state_store
            .agent_deletion_recorded(agent_id)
            .unwrap_or_else(|error| {
                tracing::warn!(%error, agent_id, "A4: orphan retained for the next pass");
                false
            })
    }

    async fn end_retained(&self, agent: &crate::agent::AgentInstance) -> usize {
        let owner = agent.owner_user_id().to_owned();
        match self.destroy_subtree(agent.id(), &owner).await {
            Ok(_) => 1,
            Err(error) => {
                tracing::warn!(%error, agent_id = agent.id(),
                    "A4: sub-agent cleanup retained for the next pass");
                0
            }
        }
    }
}
