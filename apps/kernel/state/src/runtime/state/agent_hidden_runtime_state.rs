//! MP-08 / MP-09 / MP-10 / MP-11: keep an agent out of the Room's panes while its work goes on.
use super::*;

impl KernelRuntimeState {
    /// Hiding changes only what clients show: the run, the queue, wakes and triggers are untouched.
    pub fn hide_agent_in_session(
        &self,
        request: &crate::local::HideAgentRequest,
        caller_user_id: &str,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.authorize_current_external_command()?;
        let agent =
            self.owned
                .ensure_agent_owner(&request.agent_id, caller_user_id, "hide agent")?;
        if agent.session_id() != request.session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: request.session_id.clone(),
                agent_id: request.agent_id.clone(),
            });
        }
        if agent.archived() || agent.hidden() == request.hidden {
            return Ok(agent);
        }
        let agent = self
            .owned
            .agent_store
            .set_agent_hidden(agent.id(), request.hidden)?;
        self.record_agent_durable_event("agent.updated", &agent, None)?;
        self.owned.record_agent_visibility_change();
        Ok(agent)
    }

    /// Row 1256: hide or show every descendant sub-agent of `request.agent_id` in kernel state
    /// without stopping, pausing, or deleting any of them. Seen by every client via `ListDescendants`.
    pub fn hide_sub_agents_in_session(
        &self,
        request: &crate::local::HideSubAgentsRequest,
        caller_user_id: &str,
    ) -> Result<Vec<String>, DaemonError> {
        self.authorize_current_external_command()?;
        let root =
            self.owned
                .ensure_agent_owner(&request.agent_id, caller_user_id, "hide sub-agents")?;
        if root.session_id() != request.session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: request.session_id.clone(),
                agent_id: request.agent_id.clone(),
            });
        }
        let session = self.owned.session_store.get_session(&request.session_id)?;
        let agents = self.owned.agent_store.list_agents();
        let mut children =
            std::collections::HashMap::<&str, Vec<&crate::agent::AgentInstance>>::new();
        for agent in &agents {
            if let Some(parent) = agent.parent_agent_id() {
                children.entry(parent).or_default().push(agent);
            }
        }
        let mut seen = std::collections::HashSet::from([root.id()]);
        let mut queue = std::collections::VecDeque::from([root.id()]);
        let mut descendants = Vec::new();
        while let Some(parent_id) = queue.pop_front() {
            for child in children.get(parent_id).into_iter().flatten() {
                if seen.insert(child.id()) {
                    descendants.push((*child).clone());
                    queue.push_back(child.id());
                }
            }
        }
        descendants.sort_by(|a, b| (a.created_at_ms(), a.id()).cmp(&(b.created_at_ms(), b.id())));
        let mut affected = Vec::new();
        for child in descendants {
            if !self.owned.acts_for_owner_in(
                session.owner_user_id(),
                caller_user_id,
                child.owner_user_id(),
            ) {
                continue;
            }
            if child.archived() || child.hidden() == request.hidden {
                continue;
            }
            let updated = self
                .owned
                .agent_store
                .set_agent_hidden(child.id(), request.hidden)?;
            self.record_agent_durable_event("agent.updated", &updated, None)?;
            affected.push(updated.id().to_string());
        }
        if !affected.is_empty() {
            self.owned.record_agent_visibility_change();
        }
        Ok(affected)
    }
}

impl KernelRuntimeOwnedState {
    /// The Room list shows or leaves out the agent; both it and the person's Inbox list a held
    /// question while the panel its card stands in is hidden.
    fn record_agent_visibility_change(&self) {
        self.runtime_projection_changes.record_change();
        self.person_inbox_changes.record_change();
    }

    /// A hidden agent comes back in every client's Room: when its last active or queued prompt is over, or when it needs a decision.
    pub fn unhide_agent(&self, agent_id: &str) -> Result<(), DaemonError> {
        let Ok(agent) = self.agent_store.get_agent(agent_id) else {
            return Ok(());
        };
        if !agent.hidden() {
            return Ok(());
        }
        let agent = self.agent_store.set_agent_hidden(agent_id, false)?;
        self.durable_state_store.append_event(
            "agent.updated",
            Some(agent.id().to_string()),
            serde_json::json!({ "agent": agent, "capability_name": serde_json::Value::Null }),
        )?;
        self.record_agent_visibility_change();
        Ok(())
    }

    /// A workflow settlement removes the prompt without the mirror above, so it asks whether any work is left.
    pub fn unhide_agent_without_prompt_work(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        if session.active_prompt_for_agent(agent_id).is_some()
            || session
                .queued_prompts_for_agent(agent_id)
                .is_some_and(|held| !held.is_empty())
        {
            return Ok(());
        }
        self.unhide_agent(agent_id)
    }
}
