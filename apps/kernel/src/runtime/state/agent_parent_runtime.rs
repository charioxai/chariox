//! The owner moves an agent in the agent tree, or an agent of the owner does with the owner's reach.
use super::*;
use crate::agent::AgentRef;
use crate::local::{LocalDaemonResponse, SetAgentParentRequest};

impl KernelRuntimeState {
    pub(crate) async fn set_agent_parent(
        &self,
        caller_user_id: &str,
        moved_by_agent_id: Option<&str>,
        request: SetAgentParentRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let agent = self
            .ensure_agent_owner(&request.agent_id, caller_user_id, "set agent parent")
            .await?;
        if agent.session_id() != request.session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: request.session_id,
                agent_id: request.agent_id,
            });
        }
        let placement = self.owned.place_agent(caller_user_id, &request)?;
        // History names who moved the agent: the agent that did, or no agent when the owner did.
        self.owned.durable_state_store.append_event(
            "agent.updated",
            Some(placement.agent.id().to_string()),
            serde_json::json!({
                "agent": placement.agent,
                "capability_name": null,
                "moved_by": moved_by_agent_id,
            }),
        )?;
        self.finish_moved_decisions(&placement.moved).await?;
        // The moved team's existing local runs start their next turn within the new parent chain.
        self.limit_local_runs(
            "set agent parent",
            &request.session_id,
            placement.local,
            "place the agent again to retry",
        )
        .await?;
        // A worker launches a leased agent's next turn with what it was last told, so every leased
        // agent of the moved team is told the limit of its new parent chain.
        self.tell_workers_leased_limits(
            "set agent parent",
            &request.session_id,
            placement.leased,
            "place the agent again to retry",
        )
        .await?;
        Ok(LocalDaemonResponse::AgentParentChanged {
            agent: placement.agent,
        })
    }
}

struct AgentPlacement {
    agent: crate::agent::AgentInstance,
    moved: Vec<super::decision_holder::MovedDecision>,
    /// The leased agents of the moved team, by home agent id.
    leased: Vec<String>,
    /// The local agents of the moved team.
    local: Vec<String>,
}

impl KernelRuntimeOwnedState {
    /// Checks the new edge, sets it and moves the open decisions of the moved subtree as one step
    /// under the interaction lock, so no decision is raised or answered against a half-moved tree.
    fn place_agent(
        &self,
        caller_user_id: &str,
        request: &SetAgentParentRequest,
    ) -> Result<AgentPlacement, DaemonError> {
        let _mutation =
            self.pending_interactions
                .mutation
                .lock()
                .map_err(|_| DaemonError::LocalTransport {
                    operation: "runtime interaction",
                    message: "Interaction store is unavailable".into(),
                })?;
        let agents = self.agent_store.get_session_agents(&request.session_id);
        let find = |id: &str| {
            agents
                .iter()
                .find(|candidate| candidate.id() == id)
                .ok_or_else(|| DaemonError::AgentNotInSession {
                    session_id: request.session_id.clone(),
                    agent_id: id.to_owned(),
                })
        };
        let agent = find(&request.agent_id)?;
        let left_parent = agent
            .parent_agent_id()
            .filter(|old| request.parent_agent_id.as_deref() != Some(*old))
            .map(str::to_owned);
        if let Some(parent_id) = request.parent_agent_id.as_deref() {
            let parent = find(parent_id)?;
            // A parent answers its children's decisions with its own authority, so the caller
            // places only under an agent it acts for; another user's agent reads as unknown.
            if !self.acts_for_owner(&request.session_id, caller_user_id, parent.owner_user_id()) {
                return Err(DaemonError::AgentNotInSession {
                    session_id: request.session_id.clone(),
                    agent_id: parent_id.to_owned(),
                });
            }
            crate::agent::authority_limit::check_placement(
                agent,
                parent,
                &self.agent_store.list_agents(),
            )
            .map_err(crate::runtime::room_tool_admission::denied)?;
        }
        // The old parent no longer controls the moved agent, so its claim on the agent's work
        // ends with the move: nothing of it stays open or waits on an agent it gave up. The
        // release comes before the new edge, so a failed release leaves the old edge and a retry
        // releases again. It also records the move: a spawn receipt landing later ends the claim
        // the release could not see yet (`room_dispatch_registration::spawn_receipt`).
        if let Some(old) = left_parent {
            self.durable_state_store.agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::ReleaseMovedDelegate {
                    parent: old,
                    delegate: request.agent_id.clone(),
                },
            )?;
        }
        let agent = self.agent_store.set_parent_agent(
            &request.agent_id,
            request.parent_agent_id.clone().map(AgentRef::local),
        )?;
        let moved = self.move_subtree_decisions(agent.id())?;
        let leased = self.leased_subtree(&request.session_id, agent.id());
        let local = self.local_subtree(&request.session_id, agent.id());
        Ok(AgentPlacement {
            agent,
            moved,
            leased,
            local,
        })
    }
}

#[cfg(test)]
#[path = "agent_parent_runtime_tests.rs"]
mod tests;
