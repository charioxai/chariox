// SPDX-License-Identifier: AGPL-3.0-only

//! Places a new or a moved agent on a worker: planned under the app lock, set up on the
//! worker without it, committed under it (row 1758). The Room has no half-made agent in the
//! meantime: a new agent enters it together with its binding.
use super::*;

pub(crate) struct RemoteAgentSpawnPlan {
    pub(crate) authorizer: BindingAuthorizer,
    route: RemoteWorkerRoute,
    kernel_ref: String,
    /// What the agent is created from at the commit; its placement is in the fields below.
    request: CreateAgentRequest,
    agent: AgentInstance,
    worktree_id: Option<String>,
    worktree_placement: Option<crate::agent::GitWorktreePlacement>,
    settings: RemoteExecutionSettings,
}

/// An agent the worker has and the home has not recorded yet: commit it or `release` it.
pub(crate) struct PlacedRemoteAgent {
    request: CreateAgentRequest,
    agent: AgentInstance,
    settings: RemoteExecutionSettings,
    established: EstablishedRemoteBinding,
}

impl PlacedRemoteAgent {
    pub(crate) async fn release(&self) {
        self.established.release().await;
    }
}

impl RemoteAgentSpawnPlan {
    pub(crate) async fn execute(self) -> Result<PlacedRemoteAgent, DaemonError> {
        (self.authorizer)()?;
        let kernel_ref = self.kernel_ref.as_str();
        let provider = self.request.provider.as_str();
        // Until a worker is chosen nothing exists over there: the caller may settle its obligation.
        let unplaced = |error: DaemonError| match error {
            error @ DaemonError::NoRemoteKernelAvailable { .. } => error,
            error => DaemonError::NoRemoteKernelAvailable {
                machine_ref: kernel_ref.to_string(),
                provider: provider.to_string(),
                message: error.to_string(),
            },
        };
        let relay_override = self.route.slice_relay_config_for_kernel_ref(kernel_ref);
        let relay_config = relay_override
            .clone()
            .unwrap_or_else(|| self.route.config.clone());
        let discovery = self
            .route
            .remote_worker_discovery_config(kernel_ref, relay_config)
            .await
            .map_err(unplaced)?;
        let worker = self
            .route
            .select_remote_kernel_by_ref_with_config(kernel_ref, provider, &discovery)
            .await
            .map_err(unplaced)?;
        let worktree_id = self
            .route
            .worker_worktree_id_for_kernel_ref(kernel_ref, self.worktree_id);
        let established = RemoteBindingSetup {
            authorizer: self.authorizer,
            route: self.route,
            agent: self.agent.clone(),
            worker,
            worktree_id,
            worktree_placement: self.worktree_placement,
            relay_override,
            settings: self.settings,
            move_identity: None,
        }
        .establish()
        .await?;
        Ok(PlacedRemoteAgent {
            request: self.request,
            agent: self.agent,
            settings: self.settings,
            established,
        })
    }
}

/// Binds an agent whose Project already lies on the target of its Move.
pub(crate) struct RemoteAgentMovePlan {
    pub(crate) authorizer: BindingAuthorizer,
    route: RemoteWorkerRoute,
    agent: AgentInstance,
    identity: crate::agent_move::AgentMoveIdentity,
    primary: String,
    settings: RemoteExecutionSettings,
}

pub(crate) struct PlacedAgentMove {
    agent_id: String,
    primary: String,
    established: EstablishedRemoteBinding,
}

impl PlacedAgentMove {
    pub(crate) async fn release(&self) {
        self.established.release().await;
    }
}

impl RemoteAgentMovePlan {
    pub(crate) async fn execute(self) -> Result<PlacedAgentMove, DaemonError> {
        let (worker, relay_override) = self
            .route
            .resolve_agent_move_kernel(&self.agent, &self.identity.target_kernel_id)
            .await?;
        if worker.kernel_id != self.identity.target_kernel_id
            || crate::runtime::terminal_pairings::public_key_thumbprint(&worker.public_key)
                != self.identity.target_key_thumbprint
        {
            return Err(crate::agent_move::error(
                "Target kernel identity changed after the Project was imported",
            ));
        }
        let agent_id = self.agent.id().to_string();
        let established = RemoteBindingSetup {
            authorizer: self.authorizer,
            route: self.route,
            agent: self.agent,
            worker,
            worktree_id: Some(self.primary.clone()),
            worktree_placement: None,
            relay_override,
            settings: self.settings,
            move_identity: Some(self.identity),
        }
        .establish()
        .await?;
        Ok(PlacedAgentMove {
            agent_id,
            primary: self.primary,
            established,
        })
    }
}

impl DaemonApp {
    pub(crate) fn prepare_remote_agent_spawn(
        &self,
        mut request: CreateAgentRequest,
        kernel_ref: &str,
    ) -> Result<RemoteAgentSpawnPlan, DaemonError> {
        request.kernel_ref = None;
        let worktree_id = request.worktree_id.take();
        let worktree_placement = request.worktree_placement.take();
        let agent = self
            .agents
            .draft_agent(request.clone(), &self.session_state_store().read())?;
        Ok(RemoteAgentSpawnPlan {
            authorizer: Arc::new(|| Ok(())),
            route: self.remote_worker_route(),
            kernel_ref: kernel_ref.to_string(),
            settings: self.remote_execution_settings(&agent)?,
            request,
            agent,
            worktree_id,
            worktree_placement,
        })
    }

    pub(crate) fn commit_remote_agent_spawn(
        &mut self,
        placed: &PlacedRemoteAgent,
    ) -> Result<AgentInstance, DaemonError> {
        // The worker was told the settings of the plan; a Room or parent limited since then
        // must not get an agent that still has the wider ones.
        if self.remote_execution_settings(&placed.agent)? != placed.settings {
            return Err(DaemonError::LocalTransport {
                operation: "spawn remote agent",
                message: "the execution settings changed while the agent was being started; start it again".to_string(),
            });
        }
        let established = &placed.established;
        let session_store = self.session_state_store();
        let bound = self.agents.create_placed_agent(
            placed.request.clone(),
            &placed.agent,
            established.remote_execution.clone(),
            &mut session_store.write(),
        )?;
        self.commit_worker_model_selection(
            bound,
            established.worker_model.clone(),
            established.worker_effort.clone(),
            established.worker_service_tier.clone(),
        )
        .inspect_err(|_| {
            let _ = self
                .agents
                .destroy_agent(placed.agent.id(), &mut session_store.write());
        })
    }

    pub(crate) fn prepare_agent_move_binding(
        &self,
        agent: &AgentInstance,
        identity: &crate::agent_move::AgentMoveIdentity,
        primary: &std::path::Path,
    ) -> Result<RemoteAgentMovePlan, DaemonError> {
        Ok(RemoteAgentMovePlan {
            authorizer: Arc::new(|| Ok(())),
            route: self.remote_worker_route(),
            settings: self.remote_execution_settings(agent)?,
            agent: agent.clone(),
            identity: identity.clone(),
            primary: primary.display().to_string(),
        })
    }

    pub(crate) fn commit_agent_move_binding(
        &mut self,
        placed: &PlacedAgentMove,
    ) -> Result<AgentInstance, DaemonError> {
        if self
            .agents
            .get_agent(&placed.agent_id)?
            .remote_execution()
            .is_some()
        {
            return Err(crate::agent_move::error(
                "Agent execution changed while the Move was binding it; retry the Move",
            ));
        }
        let established = &placed.established;
        let bound = self
            .agents
            .bind_remote_execution(&placed.agent_id, established.remote_execution.clone())?;
        let moved = self
            .commit_worker_model_selection(
                bound,
                established.worker_model.clone(),
                established.worker_effort.clone(),
                established.worker_service_tier.clone(),
            )
            .and_then(|_| {
                self.agents.update_agent_config(
                    &placed.agent_id,
                    None,
                    None,
                    None,
                    Some(Some(placed.primary.clone())),
                )
            })
            .and_then(|moved| {
                self.durable_state_store().append_event(
                    "agent.updated",
                    Some(moved.id().to_string()),
                    serde_json::json!({"agent":moved,"source":"agent_move_workspace"}),
                )?;
                Ok(moved)
            });
        // The caller releases what the worker holds, so the agent must not keep naming it.
        if moved.is_err() {
            let _ = self.agents.clear_remote_execution(&placed.agent_id);
        }
        moved
    }
}
