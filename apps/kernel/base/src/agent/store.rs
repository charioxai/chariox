use std::collections::{HashMap, HashSet};

use super::{calculate_agent_layout, AgentInstance, AgentState};

#[derive(Debug, Default, Clone)]
pub struct AgentStore {
    agents: HashMap<String, AgentInstance>,
    pub(super) fresh_agent_ids: Option<std::sync::Arc<std::sync::Mutex<HashSet<String>>>>,
    agent_ids_by_session: HashMap<String, Vec<String>>,
    child_ids_by_parent: HashMap<String, Vec<String>>,
}

impl AgentStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn next_agent_id(&mut self) -> String {
        // A live-agent snapshot omits deleted identities. Random IDs do not depend
        // on that snapshot and cannot transfer a retired agent's authority on restart.
        let id = format!("agent-{:032x}", rand::random::<u128>());
        if let Some(fresh) = &self.fresh_agent_ids {
            fresh
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(id.clone());
        }
        id
    }

    pub fn next_agent_ids(&mut self, count: usize) -> Vec<String> {
        (0..count).map(|_| self.next_agent_id()).collect()
    }

    pub fn insert(&mut self, agent: AgentInstance) -> AgentInstance {
        self.insert_owned(agent.clone());
        agent
    }

    pub fn insert_session_batch_and_apply_layout(
        &mut self,
        session_id: &str,
        mut agents: Vec<AgentInstance>,
        focused_agent_id: Option<&str>,
    ) -> Vec<AgentInstance> {
        let existing_agent_ids = self
            .session_agent_ids(session_id)
            .into_iter()
            .flatten()
            .filter(|agent_id| {
                self.agents
                    .get(*agent_id)
                    .is_some_and(|agent| !agent.archived() && agent.is_room_agent())
            })
            .cloned()
            .collect::<Vec<_>>();
        let room_agents = agents.iter().filter(|agent| agent.is_room_agent()).count();
        let positions = calculate_agent_layout(existing_agent_ids.len() + room_agents);

        for (index, agent_id) in existing_agent_ids.iter().enumerate() {
            if let Some(agent) = self.agents.get_mut(agent_id) {
                if let Some(position) = positions.get(index) {
                    agent.set_position(position.clone());
                }
                agent.set_state(
                    agent
                        .state()
                        .with_focus(focused_agent_id == Some(agent.id())),
                );
            }
        }

        self.agents.reserve(agents.len());
        let session_index = self
            .agent_ids_by_session
            .entry(session_id.to_string())
            .or_default();
        session_index.reserve(agents.len());

        let mut next_cell = existing_agent_ids.len();
        let mut stored_agents = Vec::with_capacity(agents.len());
        for mut agent in agents.drain(..) {
            debug_assert_eq!(agent.session_id(), session_id);
            if agent.is_room_agent() {
                if let Some(position) = positions.get(next_cell) {
                    agent.set_position(position.clone());
                }
                next_cell += 1;
            }
            agent.set_state(
                agent
                    .state()
                    .with_focus(focused_agent_id == Some(agent.id())),
            );
            let agent_id = agent.id().to_string();
            if !session_index.iter().any(|existing| existing == &agent_id) {
                session_index.push(agent_id.clone());
            }
            if let Some(old_parent) = self
                .agents
                .get(&agent_id)
                .and_then(AgentInstance::parent_agent_id)
                .map(str::to_owned)
            {
                Self::remove_parent_entry(&mut self.child_ids_by_parent, &old_parent, &agent_id);
            }
            if let Some(parent_id) = agent.parent_agent_id().map(str::to_owned) {
                Self::add_parent_entry(&mut self.child_ids_by_parent, &parent_id, &agent_id);
            }
            stored_agents.push(agent.clone());
            self.agents.insert(agent_id, agent);
        }
        stored_agents
    }

    fn insert_owned(&mut self, agent: AgentInstance) {
        let agent_id = agent.id().to_string();
        let existing_session_id = self
            .agents
            .get(&agent_id)
            .map(|existing| existing.session_id().to_string());
        if existing_session_id
            .as_deref()
            .is_some_and(|session_id| session_id != agent.session_id())
        {
            if let Some(session_id) = existing_session_id {
                self.remove_session_index_entry(&session_id, &agent_id);
            }
        }
        let session_index = self
            .agent_ids_by_session
            .entry(agent.session_id().to_string())
            .or_default();
        if !session_index.iter().any(|existing| existing == &agent_id) {
            session_index.push(agent_id.clone());
        }
        let existing_parent_id = self
            .agents
            .get(&agent_id)
            .and_then(AgentInstance::parent_agent_id)
            .map(str::to_owned);
        if let Some(old_parent) = existing_parent_id {
            self.remove_parent_index_entry(&old_parent, &agent_id);
        }
        if let Some(parent_id) = agent.parent_agent_id().map(str::to_owned) {
            self.add_parent_index_entry(&parent_id, &agent_id);
        }
        self.agents.insert(agent_id, agent);
    }

    pub fn insert_restored(&mut self, agent: AgentInstance) -> AgentInstance {
        self.insert(agent)
    }

    pub fn get(&self, agent_id: &str) -> Option<&AgentInstance> {
        self.agents.get(agent_id)
    }

    pub fn get_mut(&mut self, agent_id: &str) -> Option<&mut AgentInstance> {
        self.agents.get_mut(agent_id)
    }

    pub fn set_parent_agent(
        &mut self,
        agent_id: &str,
        parent: Option<crate::agent::AgentRef>,
    ) -> Option<AgentInstance> {
        let old_parent = self
            .agents
            .get(agent_id)?
            .parent_agent_id()
            .map(str::to_owned);
        if let Some(old_parent) = old_parent {
            self.remove_parent_index_entry(&old_parent, agent_id);
        }
        let agent = self.agents.get_mut(agent_id)?;
        agent.set_parent_agent(parent);
        let new_parent = agent.parent_agent_id().map(str::to_owned);
        let updated = agent.clone();
        if let Some(new_parent) = new_parent {
            self.add_parent_index_entry(&new_parent, agent_id);
        }
        Some(updated)
    }

    pub fn remove(&mut self, agent_id: &str) -> Option<AgentInstance> {
        let removed = self.agents.remove(agent_id)?;
        self.remove_session_index_entry(removed.session_id(), agent_id);
        if let Some(parent_id) = removed.parent_agent_id() {
            self.remove_parent_index_entry(parent_id, agent_id);
        }
        Some(removed)
    }

    pub fn get_by_ref(&self, agent_ref: &str) -> Option<&AgentInstance> {
        self.agents
            .values()
            .find(|agent| agent.agent_ref() == agent_ref)
    }

    pub fn get_by_session(&self, session_id: &str) -> Vec<AgentInstance> {
        self.session_agent_ids(session_id)
            .into_iter()
            .flatten()
            .filter_map(|agent_id| self.agents.get(agent_id).cloned())
            .collect()
    }

    pub fn apply_session_layout_and_focus(
        &mut self,
        session_id: &str,
        focused_agent_id: Option<&str>,
    ) {
        let agent_ids = self
            .session_agent_ids(session_id)
            .into_iter()
            .flatten()
            .filter(|agent_id| {
                self.agents
                    .get(*agent_id)
                    .is_some_and(|agent| !agent.archived())
            })
            .cloned()
            .collect::<Vec<_>>();
        let positions = calculate_agent_layout(agent_ids.len());
        for (index, agent_id) in agent_ids.iter().enumerate() {
            if let Some(agent) = self.agents.get_mut(agent_id) {
                if let Some(position) = positions.get(index) {
                    agent.set_position(position.clone());
                }
                let next_state = agent
                    .state()
                    .with_focus(focused_agent_id == Some(agent.id()));
                agent.set_state(next_state);
            }
        }
    }

    pub fn list(&self) -> Vec<AgentInstance> {
        let mut agents = self.agents.values().cloned().collect::<Vec<_>>();
        agents.sort_by(|left, right| left.id().cmp(right.id()));
        agents
    }

    pub fn count_by_session(&self, session_id: &str) -> usize {
        self.session_agent_ids(session_id).map_or(0, Vec::len)
    }

    /// The room's own agents: sub-agents hold no cell and no slot.
    pub fn count_room_agents(&self, session_id: &str) -> usize {
        self.session_agent_ids(session_id).map_or(0, |ids| {
            ids.iter()
                .filter_map(|id| self.agents.get(id))
                .filter(|agent| agent.is_room_agent())
                .count()
        })
    }

    pub fn session_aliases(&self, session_id: &str) -> HashSet<String> {
        self.session_agent_ids(session_id)
            .into_iter()
            .flatten()
            .filter_map(|id| self.agents.get(id)?.alias())
            .map(|alias| alias.trim().to_lowercase())
            .collect()
    }

    pub fn focused_agent(&self, session_id: &str) -> Option<&AgentInstance> {
        self.session_agent_ids(session_id)?
            .iter()
            .filter_map(|agent_id| self.agents.get(agent_id))
            .find(|agent| agent.state() == AgentState::Focused)
    }

    pub fn remove_by_session(&mut self, session_id: &str) -> Vec<AgentInstance> {
        let to_remove = self
            .agent_ids_by_session
            .remove(session_id)
            .unwrap_or_default();
        let mut removed = Vec::with_capacity(to_remove.len());
        for id in to_remove {
            if let Some(agent) = self.agents.remove(&id) {
                if let Some(parent_id) = agent.parent_agent_id() {
                    self.remove_parent_index_entry(parent_id, &id);
                }
                removed.push(agent);
            }
        }
        removed
    }

    /// The sub-agents, in any Room, of the agents of `session_id`.
    pub fn sub_agents_of_session(&self, session_id: &str) -> Vec<AgentInstance> {
        let Some(parent_ids) = self.session_agent_ids(session_id) else {
            return Vec::new();
        };
        let mut sub_agents = Vec::new();
        for parent_id in parent_ids {
            if let Some(children) = self.child_ids_by_parent.get(parent_id) {
                for child_id in children {
                    if let Some(agent) = self.agents.get(child_id) {
                        sub_agents.push(agent.clone());
                    }
                }
            }
        }
        sub_agents
    }

    pub fn all(&self) -> impl Iterator<Item = &AgentInstance> {
        self.agents.values()
    }

    pub fn len(&self) -> usize {
        self.agents.len()
    }

    pub fn is_empty(&self) -> bool {
        self.agents.is_empty()
    }

    fn session_agent_ids(&self, session_id: &str) -> Option<&Vec<String>> {
        self.agent_ids_by_session.get(session_id)
    }

    fn remove_session_index_entry(&mut self, session_id: &str, agent_id: &str) {
        let should_remove_session =
            if let Some(agent_ids) = self.agent_ids_by_session.get_mut(session_id) {
                agent_ids.retain(|id| id != agent_id);
                agent_ids.is_empty()
            } else {
                false
            };
        if should_remove_session {
            self.agent_ids_by_session.remove(session_id);
        }
    }

    fn add_parent_index_entry(&mut self, parent_id: &str, child_id: &str) {
        Self::add_parent_entry(&mut self.child_ids_by_parent, parent_id, child_id);
    }

    fn remove_parent_index_entry(&mut self, parent_id: &str, child_id: &str) {
        Self::remove_parent_entry(&mut self.child_ids_by_parent, parent_id, child_id);
    }

    fn add_parent_entry(
        child_ids_by_parent: &mut HashMap<String, Vec<String>>,
        parent_id: &str,
        child_id: &str,
    ) {
        let children = child_ids_by_parent
            .entry(parent_id.to_string())
            .or_default();
        if !children.iter().any(|existing| existing == child_id) {
            children.push(child_id.to_string());
        }
    }

    fn remove_parent_entry(
        child_ids_by_parent: &mut HashMap<String, Vec<String>>,
        parent_id: &str,
        child_id: &str,
    ) {
        let should_remove = if let Some(children) = child_ids_by_parent.get_mut(parent_id) {
            children.retain(|id| id != child_id);
            children.is_empty()
        } else {
            false
        };
        if should_remove {
            child_ids_by_parent.remove(parent_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::GridPosition;

    // MP-11 F2: a snapshot contains live agents, not the deleted ID high-water mark.
    #[test]
    fn security_f2_deleted_agent_identity_is_not_reallocated_after_restore() {
        let mut store = AgentStore::new();
        let live_id = store.next_agent_id();
        store.insert(agent(&live_id, "room", None));
        let deleted_id = store.next_agent_id();
        store.insert(agent(&deleted_id, "room", None));
        store.remove(&deleted_id).unwrap();
        let mut restored = AgentStore::new();
        for live in store.list() {
            restored.insert_restored(live);
        }
        assert_ne!(restored.next_agent_id(), deleted_id);
        // Ended sessions may leave an entirely empty snapshot.
        assert_ne!(AgentStore::new().next_agent_id(), live_id);
    }

    fn agent(id: &str, session_id: &str, alias: Option<&str>) -> AgentInstance {
        AgentInstance::new(
            id,
            format!("ref-{id}"),
            session_id,
            alias.map(str::to_string),
            "codex",
            None,
            None,
            None,
            GridPosition::new(0, 0, 1, 1),
        )
    }

    #[test]
    fn session_aliases_normalizes_aliases_without_sorting() {
        let mut store = AgentStore::new();
        store.insert(agent("agent-1", "session-a", Some("Alpha")));
        store.insert(agent("agent-2", "session-a", Some("BETA")));
        store.insert(agent("agent-3", "session-a", None));
        store.insert(agent("agent-4", "session-b", Some("alpha")));

        let aliases = store.session_aliases("session-a");
        assert!(aliases.contains("alpha"));
        assert!(aliases.contains("beta"));
        assert_eq!(aliases.len(), 2);
    }

    #[test]
    fn sub_agents_keep_their_alias_without_taking_a_layout_cell() {
        let mut store = AgentStore::new();
        store.insert(agent("agent-1", "session-a", Some("root")));
        let mut worker = agent("agent-2", "session-a", Some("worker"));
        worker.set_parent_agent(Some(crate::agent::AgentRef::local("agent-1")));
        store.insert(worker);

        assert!(store.session_aliases("session-a").contains("worker"));

        let mut second = agent("agent-3", "session-a", Some("second"));
        second.set_parent_agent(None);
        let stored = store.insert_session_batch_and_apply_layout("session-a", vec![second], None);
        let layout = calculate_agent_layout(2);
        assert_eq!(
            stored[0].position(),
            &layout[1],
            "the next room agent takes the second cell, not the third"
        );
    }

    #[test]
    fn session_index_updates_when_agent_moves_or_is_removed() {
        let mut store = AgentStore::new();
        store.insert(agent("agent-1", "session-a", Some("one")));
        store.insert(agent("agent-2", "session-a", Some("two")));
        store.insert(agent("agent-1", "session-b", Some("moved")));

        assert_eq!(store.count_by_session("session-a"), 1);
        assert_eq!(store.count_by_session("session-b"), 1);
        assert!(store.session_aliases("session-b").contains("moved"));

        let removed = store
            .remove("agent-1")
            .expect("moved agent should be removed");

        assert_eq!(removed.session_id(), "session-b");
        assert_eq!(store.count_by_session("session-b"), 0);
        assert!(store.get_by_session("session-b").is_empty());
    }

    #[test]
    fn remove_by_session_uses_and_clears_session_index() {
        let mut store = AgentStore::new();
        store.insert(agent("agent-1", "session-a", Some("one")));
        store.insert(agent("agent-2", "session-a", Some("two")));
        store.insert(agent("agent-3", "session-b", Some("three")));

        let removed = store.remove_by_session("session-a");

        assert_eq!(removed.len(), 2);
        assert_eq!(store.count_by_session("session-a"), 0);
        assert!(store.get("agent-1").is_none());
        assert!(store.get("agent-2").is_none());
        assert!(store.get("agent-3").is_some());
        assert_eq!(store.count_by_session("session-b"), 1);
    }

    #[test]
    fn session_index_preserves_creation_order_independent_of_positions() {
        let mut store = AgentStore::new();
        let mut second = agent("agent-2", "session-a", Some("two"));
        second.set_position(GridPosition::new(0, 0, 1, 1));
        let mut first = agent("agent-1", "session-a", Some("one"));
        first.set_position(GridPosition::new(9, 9, 1, 1));

        store.insert(first);
        store.insert(second);

        let session_agents = store.get_by_session("session-a");
        assert_eq!(
            session_agents
                .iter()
                .map(|agent| agent.id())
                .collect::<Vec<_>>(),
            vec!["agent-1", "agent-2"]
        );
    }

    #[test]
    fn replacing_agent_in_same_session_does_not_duplicate_session_index() {
        let mut store = AgentStore::new();
        store.insert(agent("agent-1", "session-a", Some("one")));
        store.insert(agent("agent-1", "session-a", Some("renamed")));

        let session_agents = store.get_by_session("session-a");
        assert_eq!(session_agents.len(), 1);
        assert_eq!(session_agents[0].alias(), Some("renamed"));
    }

    #[test]
    fn apply_session_layout_and_focus_updates_indexed_session_only() {
        let mut store = AgentStore::new();
        store.insert(agent("agent-1", "session-a", Some("one")));
        store.insert(agent("agent-2", "session-a", Some("two")));
        store.insert(agent("agent-3", "session-a", Some("three")));
        store.insert(agent("agent-4", "session-b", Some("four")));

        store.apply_session_layout_and_focus("session-a", Some("agent-2"));

        let session_agents = store.get_by_session("session-a");
        assert_eq!(
            session_agents
                .iter()
                .map(|agent| agent.id())
                .collect::<Vec<_>>(),
            vec!["agent-1", "agent-2", "agent-3"]
        );
        assert_eq!(session_agents[0].position(), &GridPosition::new(0, 0, 1, 1));
        assert_eq!(session_agents[1].position(), &GridPosition::new(0, 1, 1, 1));
        assert_eq!(session_agents[2].position(), &GridPosition::new(1, 0, 1, 1));
        assert_eq!(session_agents[0].state(), AgentState::Idle);
        assert_eq!(session_agents[1].state(), AgentState::Focused);
        assert_eq!(session_agents[2].state(), AgentState::Idle);

        let other_session_agent = store.get("agent-4").expect("agent should remain stored");
        assert_eq!(other_session_agent.state(), AgentState::Idle);
        assert_eq!(
            other_session_agent.position(),
            &GridPosition::new(0, 0, 1, 1)
        );
    }

    #[test]
    fn insert_session_batch_applies_layout_in_batch_order_without_resorting_new_agents() {
        let mut store = AgentStore::new();
        store.insert(agent("agent-1", "session-a", Some("existing")));

        let created = store.insert_session_batch_and_apply_layout(
            "session-a",
            vec![
                agent("agent-2", "session-a", Some("first")),
                agent("agent-10", "session-a", Some("second")),
            ],
            Some("agent-10"),
        );

        assert_eq!(
            created.iter().map(|agent| agent.id()).collect::<Vec<_>>(),
            vec!["agent-2", "agent-10"]
        );
        let session_agents = store.get_by_session("session-a");
        assert_eq!(
            session_agents
                .iter()
                .map(|agent| agent.id())
                .collect::<Vec<_>>(),
            vec!["agent-1", "agent-2", "agent-10"]
        );
        assert_eq!(session_agents[0].position(), &GridPosition::new(0, 0, 1, 1));
        assert_eq!(session_agents[1].position(), &GridPosition::new(0, 1, 1, 1));
        assert_eq!(session_agents[2].position(), &GridPosition::new(1, 0, 1, 1));
        assert_eq!(session_agents[2].state(), AgentState::Focused);
        assert_eq!(store.count_by_session("session-a"), 3);
    }
}
