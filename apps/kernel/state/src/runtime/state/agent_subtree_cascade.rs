//! A4: a sub-agent ends with its parent. Before any of a subtree is torn
//! down, one durable record marks all of it as deleting, so a crash at any
//! later step leaves work to finish, never a parent restored without its
//! children. A destroy walks the subtree depth-first at once; the scheduler's
//! pass, also the first thing a restarted kernel runs, finishes every marked
//! agent still there and every sub-agent whose parent's deletion is durable.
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

    /// Marks the agent and every descendant as deleting in one durable record.
    /// A destroy that fails after the mark is finished by the pass.
    pub fn mark_subtree_deleting(
        &self,
        agent_id: &str,
        caller_user_id: &str,
    ) -> Result<(), DaemonError> {
        self.authorize_current_external_command()?;
        let root = self
            .owned
            .ensure_agent_owner(agent_id, caller_user_id, "destroy agent")?;
        let descendants = self.descendants_depth_first(root.id());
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

    /// Destroys the agent, then what is left below it depth-first.
    pub async fn destroy_subtree(
        &self,
        agent_id: &str,
        caller_user_id: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.destroy_confirmed_subtree(agent_id, caller_user_id, &Default::default())
            .await
    }

    pub(super) async fn destroy_confirmed_subtree(
        &self,
        agent_id: &str,
        caller_user_id: &str,
        ended: &std::collections::BTreeMap<String, String>,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let confirmed = |id: &str| ended.get(id).map(String::as_str);
        let destroyed = self
            .destroy_after_worker_ack(agent_id, caller_user_id, false, confirmed(agent_id))
            .await?;
        // A failure leaves that child with a durable mark for the next pass.
        let mut stack = self.sub_agents_of(agent_id);
        stack.reverse();
        while let Some(child) = stack.pop() {
            let owner = child.owner_user_id().to_owned();
            match self
                .destroy_after_worker_ack(child.id(), &owner, true, confirmed(child.id()))
                .await
            {
                Ok(_) => {
                    let mut grandchildren = self.sub_agents_of(child.id());
                    grandchildren.reverse();
                    stack.extend(grandchildren);
                }
                Err(error) => tracing::warn!(%error, agent_id = child.id(),
                    "A4: sub-agent cleanup retained for the next pass"),
            }
        }
        Ok(destroyed)
    }

    /// The single owner rule for whether an agent's creator is permanently deleted (never merely
    /// closed, archived, retired, or unreachable on another kernel). Shared by both the local
    /// orphan sweep (`end_orphaned_sub_agents`) and cross-kernel created-peer cleanup
    /// (`created_peer_creator_ended`).
    pub fn creator_permanently_deleted(
        &self,
        parent_room_id: Option<&str>,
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
        if self.deletion_recorded(parent_agent_id) {
            return true;
        }
        let Some(room) = parent_room_id else {
            return false;
        };
        // A Room that is still present (live OR closed/archived/retired) is not deleted.
        if self.owned.session_store.get_session(room).is_ok() {
            return false;
        }
        self.session_deletion_recorded(room)
    }

    /// Every live agent in OTHER Rooms that deleting `session_id` right now would take along,
    /// including their descendants, in deterministic order.
    ///
    /// Rule: deleting an already closed or archived (`Ended`) Room takes NO agents in other Rooms
    /// (they have been running independently; deleting the archived Room clears only their creator
    /// edge). Only deleting a still-active Room takes agents it started in other Rooms.
    /// Both the real deletion path and any read-only deletion preview call this exact function so
    /// the count and the deletion itself can never diverge.
    pub fn cross_room_agents_taken_by_room_deletion(
        &self,
        session_id: &str,
    ) -> Vec<crate::agent::AgentInstance> {
        let Ok(session) = self.owned.session_store.get_session(session_id) else {
            return Vec::new();
        };
        if session.status() == crate::session::SessionStatus::Ended {
            return Vec::new();
        }
        let room_agent_ids: std::collections::HashSet<String> = session
            .agents()
            .iter()
            .map(|agent| agent.id().to_owned())
            .chain(
                self.owned
                    .agent_store
                    .get_session_agents(session_id)
                    .into_iter()
                    .map(|agent| agent.id().to_owned()),
            )
            .collect();
        self.cross_room_agents_taken_for_room_agents(session_id, &room_agent_ids)
    }

    /// Computes every live agent in OTHER Rooms that descends from `session_id` or
    /// `room_agent_ids`, in deterministic order. Shared by preview and post-`session.deleted`
    /// active-Room teardown.
    pub fn cross_room_agents_taken_for_room_agents(
        &self,
        session_id: &str,
        room_agent_ids: &std::collections::HashSet<String>,
    ) -> Vec<crate::agent::AgentInstance> {
        let all_agents = self.owned.agent_store.list_agents();
        let mut direct_roots: Vec<crate::agent::AgentInstance> = all_agents
            .into_iter()
            .filter(|agent| {
                agent.session_id() != session_id
                    && (agent.parent_room_id() == Some(session_id)
                        || agent
                            .parent_agent_id()
                            .is_some_and(|parent| room_agent_ids.contains(parent)))
            })
            .collect();
        direct_roots.sort_by(|left, right| {
            (left.session_id(), left.created_at_ms(), left.id()).cmp(&(
                right.session_id(),
                right.created_at_ms(),
                right.id(),
            ))
        });
        let mut seen = std::collections::HashSet::new();
        let mut taken = Vec::new();
        for root in direct_roots {
            if seen.insert(root.id().to_owned()) {
                let descendants = self.descendants_depth_first(root.id());
                taken.push(root);
                for child in descendants {
                    if child.session_id() != session_id && seen.insert(child.id().to_owned()) {
                        taken.push(child);
                    }
                }
            }
        }
        taken
    }

    /// Durably marks cross-room agents taken by an active Room deletion AFTER `session.deleted`
    /// is durably recorded, so a crash mid-teardown finishes taking them while a failed or
    /// interrupted pre-delete never marks or ends any agent in another Room.
    pub fn mark_room_deletion_cross_room_agents(
        &self,
        session_id: &str,
        deleted_room_agent_ids: &std::collections::HashSet<String>,
        taken: &[crate::agent::AgentInstance],
    ) -> Result<Option<i64>, DaemonError> {
        let Some(first) = taken.first() else {
            return Ok(None);
        };
        let agent_ids: Vec<&str> = taken.iter().map(|agent| agent.id()).collect();
        let mut room_agents: Vec<&str> =
            deleted_room_agent_ids.iter().map(String::as_str).collect();
        room_agents.sort_unstable();
        let event = self.owned.durable_state_store.append_event(
            AGENT_SUBTREE_DELETING,
            Some(first.id().to_owned()),
            serde_json::json!({
                "deleted_parent_room_id": session_id,
                "deleted_room_agent_ids": room_agents,
                "agent_ids": agent_ids,
            }),
        )?;
        Ok(i64::try_from(event.sequence).ok())
    }

    /// Re-verifies right before teardown that `agent` still descends from the deleted Room (and
    /// was not re-parented to another live Room between awaits).
    fn agent_still_descends_from_deleted_room(
        &self,
        agent: &crate::agent::AgentInstance,
        deleted_session_id: &str,
        deleted_room_agent_ids: &std::collections::HashSet<String>,
    ) -> bool {
        let mut seen = std::collections::HashSet::from([agent.id().to_owned()]);
        let mut current = agent.clone();
        loop {
            if current.parent_room_id() == Some(deleted_session_id) {
                return true;
            }
            let Some(parent_id) = current.parent_agent_id() else {
                return false;
            };
            if deleted_room_agent_ids.contains(parent_id) {
                return true;
            }
            if !seen.insert(parent_id.to_owned()) {
                return false;
            }
            match self.owned.agent_store.get_agent(parent_id) {
                Ok(parent) => current = parent,
                Err(_) => return self.deletion_recorded(parent_id),
            }
        }
    }

    /// Single rule in one place for ending a marked deleting agent — shared by active Room
    /// deletion, the periodic orphan sweep, and kernel startup recovery. Right before ending a
    /// Room-deletion-marked agent, verifies it still descends from that deleted Room; if it was
    /// re-parented away, removes its mark and leaves the agent alive.
    async fn end_marked_deleting_agent(
        &self,
        mark: &crate::durable_state::agent_subtree_deletion::MarkedDeletingAgent,
    ) -> usize {
        let Ok(live) = self.owned.agent_store.get_agent(&mark.agent_id) else {
            return 0;
        };
        if let Some(deleted_room_id) = mark.deleted_parent_room_id.as_deref() {
            let deleted_room_agents: std::collections::HashSet<String> =
                mark.deleted_room_agent_ids.iter().cloned().collect();
            if !self.agent_still_descends_from_deleted_room(
                &live,
                deleted_room_id,
                &deleted_room_agents,
            ) {
                if mark.event_sequence > 0 {
                    if let Err(error) = self
                        .owned
                        .durable_state_store
                        .remove_agent_from_deleting_mark(mark.event_sequence, live.id())
                    {
                        tracing::warn!(
                            %error,
                            agent_id = live.id(),
                            "could not remove stale deletion mark for re-parented agent"
                        );
                    }
                }
                return 0;
            }
        }
        self.end_retained(&live).await
    }

    /// Tears down the cross-room agents taken by an active Room deletion through the single
    /// shared `end_marked_deleting_agent` rule (re-verifying parent descent and clearing stale
    /// marks for any agent re-parented during deletion).
    pub async fn destroy_cross_room_agents_for_deleted_room(
        &self,
        deleted_session_id: &str,
        deleted_room_agent_ids: &std::collections::HashSet<String>,
        mark_sequence: Option<i64>,
        taken: &[crate::agent::AgentInstance],
    ) {
        let room_agents: Vec<String> = deleted_room_agent_ids.iter().cloned().collect();
        for agent in taken {
            let mark = crate::durable_state::agent_subtree_deletion::MarkedDeletingAgent {
                event_sequence: mark_sequence.unwrap_or(0),
                agent_id: agent.id().to_owned(),
                deleted_parent_room_id: Some(deleted_session_id.to_owned()),
                deleted_room_agent_ids: room_agents.clone(),
            };
            let _ = self.end_marked_deleting_agent(&mark).await;
        }
    }

    /// Called before deleting an already closed or archived Room: its cross-room agents keep
    /// living and lose only their dormant creator edge, and any cross-kernel `created_peers` links
    /// for that Room are released without deleting the remote peers. Durable writes happen before
    /// in-memory changes and every storage error is returned so `session.deleted` is never written
    /// until every detach and release succeeds.
    pub async fn detach_cross_room_children_of_ended_room(
        &self,
        session_id: &str,
        retired_room_agents: &[crate::agent::AgentInstance],
    ) -> Result<(), DaemonError> {
        let retired_ids: std::collections::HashSet<&str> =
            retired_room_agents.iter().map(|agent| agent.id()).collect();
        let to_detach_ids: Vec<String> = self
            .owned
            .agent_store
            .list_agents()
            .into_iter()
            .filter(|agent| {
                agent.session_id() != session_id
                    && (agent.parent_room_id() == Some(session_id)
                        || agent
                            .parent_agent_id()
                            .is_some_and(|parent| retired_ids.contains(parent)))
            })
            .map(|agent| agent.id().to_owned())
            .collect();
        let mut affected_rooms = std::collections::BTreeSet::new();
        for agent_id in to_detach_ids {
            // Re-fetch right before persisting so settings updated during an earlier await stay
            // intact and an agent concurrently re-parented elsewhere keeps its new live parent.
            let Ok(current) = self.owned.agent_store.get_agent(&agent_id) else {
                continue;
            };
            if current.parent_room_id() != Some(session_id)
                && !current
                    .parent_agent_id()
                    .is_some_and(|parent| retired_ids.contains(parent))
            {
                continue;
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
            let updated = self.owned.agent_store.set_parent_agent(&agent_id, None)?;
            if let Ok(moved) = self.owned.recheck_subtree_decisions(updated.id()) {
                let _ = self.finish_moved_decisions(&moved).await;
            }
            affected_rooms.insert(updated.session_id().to_owned());
        }
        for room_id in affected_rooms {
            let _ = self.owned.session_snapshot(&room_id);
        }
        let links = self.owned.durable_state_store.created_peers()?;
        for link in links {
            if link.creator_room == session_id {
                self.release_created_peer(link)?;
            }
        }
        Ok(())
    }

    /// Finishes what a crash or a failed cleanup cut short: every agent still
    /// marked as deleting (through the single `end_marked_deleting_agent` rule),
    /// then every sub-agent whose creator's deletion is durable. A closed or
    /// archived Room (or an unreachable creator on another machine) is not
    /// deleted, so its cross-room agents stay alive.
    /// Run at startup and by the scheduler. Returns how many roots it ended.
    pub async fn end_orphaned_sub_agents(&self) -> usize {
        let marked = match self.owned.durable_state_store.marked_deleting_agents() {
            Ok(marked) => marked,
            Err(error) => {
                tracing::warn!(%error, "A4: deletion pass retained for the next run");
                return 0;
            }
        };
        let mut ended = 0;
        for mark in &marked {
            ended += self.end_marked_deleting_agent(mark).await;
        }
        let agents = self.owned.agent_store.list_agents();
        let known = agents
            .iter()
            .map(|agent| agent.id().to_owned())
            .collect::<std::collections::HashSet<_>>();
        for orphan in agents.iter().filter(|agent| {
            agent.parent_agent_id().is_some_and(|parent| {
                self.creator_permanently_deleted(agent.parent_room_id(), parent, Some(&known))
            })
        }) {
            ended += self.end_retained(orphan).await;
        }
        ended
    }

    fn session_deletion_recorded(&self, session_id: &str) -> bool {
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
