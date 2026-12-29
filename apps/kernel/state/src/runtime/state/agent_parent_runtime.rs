// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! The owner moves an agent in the agent tree, or an agent of the owner does with the owner's reach.
use super::*;
use crate::agent::AgentRef;
use crate::local::{LocalDaemonResponse, SetAgentParentRequest};

impl KernelRuntimeState {
    pub async fn set_agent_parent(
        &self,
        caller_user_id: &str,
        moved_by_agent_id: Option<&str>,
        request: SetAgentParentRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.ensure_agent_owner(&request.agent_id, caller_user_id, "set agent parent")
            .await?;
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
        // The owner's Stop holds an agent's messages until someone takes it up again. A new
        // parent does, so what waited for the agent runs now, within the new parent's tree.
        if let Some((task, revision)) = placement.handed_over {
            self.owned.durable_state_store.agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::LiftOwnerStop { task, revision },
            )?;
            // The move is committed by now. A start the provider refuses is the inbox's to
            // record and retry, as for any message; it does not make the move a failure.
            if let Err(error) =
                Box::pin(self.deliver_agent_inbox(&request.session_id, placement.agent.id())).await
            {
                tracing::warn!(%error, agent_id = %placement.agent.id(),
                    "the moved agent's held messages wait for their next start");
            }
        }
        if placement.agent.parent_agent_id().is_some() {
            super::notify_mcp_catalog_changed();
        }
        Ok(LocalDaemonResponse::AgentParentChanged {
            agent: placement.agent,
        })
    }
}

pub struct AgentPlacement {
    pub agent: crate::agent::AgentInstance,
    pub moved: Vec<super::decision_holder::MovedDecision>,
    /// The leased agents of the moved team, by home agent id.
    pub leased: Vec<String>,
    /// The local agents of the moved team.
    pub local: Vec<String>,
    /// The owner-stopped task (id, revision) a move to a different parent takes up once the
    /// moved team's limits are applied.
    pub handed_over: Option<(String, u64)>,
}

impl KernelRuntimeOwnedState {
    /// Checks the new edge, sets it and moves the open decisions of the moved subtree as one step
    /// under the interaction lock, so no decision is raised or answered against a half-moved tree.
    pub fn place_agent(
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
        if self
            .prompt_state_owner
            .is_fenced_for_deletion(&request.agent_id)
        {
            return Err(DaemonError::LocalTransport {
                operation: "set agent parent",
                message: format!("agent `{}` is being deleted", request.agent_id),
            });
        }
        if let Some(parent_id) = request
            .parent_agent_id
            .as_deref()
            .filter(|parent_id| self.prompt_state_owner.is_fenced_for_deletion(parent_id))
        {
            return Err(DaemonError::LocalTransport {
                operation: "set agent parent",
                message: format!("parent agent `{parent_id}` is being deleted"),
            });
        }
        let agent = self.agent_store.get_agent(&request.agent_id)?;
        if agent.session_id() != request.session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: request.session_id.clone(),
                agent_id: request.agent_id.clone(),
            });
        }
        let room = self.session_store.get_session(&request.session_id)?;
        if room.assistant().is_some() && agent.is_sub_agent() != request.parent_agent_id.is_some() {
            return Err(crate::room_exec::error(
                "assistant_refused",
                "keep the assistant as the only root of its thread",
            ));
        }
        let left_parent = agent
            .parent_agent_id()
            .filter(|old| request.parent_agent_id.as_deref() != Some(*old))
            .map(str::to_owned);
        let parent_ref = if let Some(parent_id) = request.parent_agent_id.as_deref() {
            let unknown = || DaemonError::AgentNotInSession {
                session_id: request.session_id.clone(),
                agent_id: parent_id.to_owned(),
            };
            let parent = self
                .agent_store
                .get_agent(parent_id)
                .map_err(|_| unknown())?;
            if parent.session_id() != request.session_id
                && (room.assistant().is_some() || !self.is_assistant_agent(&parent))
            {
                return Err(unknown());
            }
            // A parent answers its children's decisions with its own authority, so the caller
            // places only under an agent it acts for; another user's agent reads as unknown.
            if !self.acts_for_owner(parent.session_id(), caller_user_id, parent.owner_user_id()) {
                return Err(unknown());
            }
            crate::agent::authority_limit::check_placement(
                &agent,
                &parent,
                &self.agent_store.list_agents(),
            )
            .map_err(crate::runtime::room_tool_admission::denied)?;
            Some(AgentRef::for_child(&parent, agent.session_id()))
        } else {
            None
        };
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
        use crate::durable_state::agent_lifecycle::{Operation, Outcome};
        let newest = self
            .durable_state_store
            .agent_tasks(Some(&request.session_id), Some(&request.agent_id))?
            .pop();
        let handed_over = match (newest, request.parent_agent_id.as_deref()) {
            // Placing an agent under the parent it already has takes nobody new up: the Stop
            // stays. A move there that saved the handover and has not finished it is the same
            // placement: this request shares that handover, so whichever of them gets the new
            // limits to the worker takes the agent up.
            (Some(task), Some(parent)) if agent.parent_agent_id() == Some(parent) => {
                task.handing_over().then_some((task.task_id, task.revision))
            }
            // A move to another parent hands the owner-stopped agent over, anew if a move
            // elsewhere had begun one: that move no longer takes it up.
            (Some(task), Some(_)) if task.stopped_by_owner() => {
                match self
                    .durable_state_store
                    .agent_lifecycle(Operation::HandOverOwnerStop {
                        task: task.task_id,
                        revision: task.revision,
                    })? {
                    Outcome::Task(task) => Some((task.task_id, task.revision)),
                    _ => None,
                }
            }
            // A root has no parent to take it up: the handover a move began ends here, and the
            // Stop stays when that move finishes.
            (Some(task), None) if task.handing_over() => {
                self.durable_state_store
                    .agent_lifecycle(Operation::KeepOwnerStop {
                        task: task.task_id,
                        revision: task.revision,
                    })?;
                None
            }
            _ => None,
        };
        let agent = self
            .agent_store
            .set_parent_agent(&request.agent_id, parent_ref)?;
        let moved = self.move_subtree_decisions(agent.id())?;
        let leased = self.leased_subtree(&request.session_id, agent.id());
        let local = self.local_subtree(&request.session_id, agent.id());
        Ok(AgentPlacement {
            agent,
            moved,
            leased,
            local,
            handed_over,
        })
    }
}
