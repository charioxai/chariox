// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! MP-08/MP-11: wiring to existing agent lifecycle and wake ownership.
use super::kernel_browser_runtime::host_error;
use super::*;

impl KernelRuntimeState {
    /// Reconciling a holder only reads its session. The projection already holds the
    /// published state, so rebuilding and republishing it per holder on every
    /// transport wake would cost a full snapshot per holder.
    pub fn grant_holder_session(
        &self,
        session_id: &str,
    ) -> Result<std::sync::Arc<crate::session::RuntimeSession>, DaemonError> {
        self.owned.durable_state_store.require_writer_healthy()?;
        match self.owned.session_projection.get_shared(session_id) {
            Some(session) => Ok(session),
            None => self
                .owned
                .session_snapshot(session_id)
                .map(std::sync::Arc::new),
        }
    }

    /// Forgets the agents whose agent, Room or owner is gone, or that now execute
    /// elsewhere: their in-flight browser calls end with them.
    pub fn refresh_user_domain_grants(&self) {
        for (owner, id) in self.owned.kernel_browser_host.running_agents() {
            let Ok(agent) = self.owned.agent_store.get_agent(&id) else {
                self.owned.kernel_browser_host.revoke_agent(&id);
                continue;
            };
            let Ok(session) = self.grant_holder_session(agent.session_id()) else {
                self.owned.kernel_browser_host.revoke_agent(&id);
                continue;
            };
            // Remote agents use their Room route; only an explicit typed
            // leased desktop route keeps a HOME presence (MP-08/MP-11).
            let leased_desktop = self
                .owned
                .leased_computer_grants
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(&id);
            if (agent.remote_execution().is_some() && !leased_desktop)
                || session.status() == crate::session::SessionStatus::Ended
                || self.provider_account_authority_owner_user_id(agent.owner_user_id()) != owner
            {
                self.owned.kernel_browser_host.revoke_agent(&id);
            } else {
                self.owned
                    .kernel_browser_host
                    .release_ended_browser_turns(&owner, &id, || {
                        self.owned
                            .prompt_state_owner
                            .with_active_prompt(&session, &id, |prompt| {
                                Ok(prompt.map(|p| p.id().to_owned()))
                            })
                    });
            }
        }
    }
    pub fn user_domain_agent(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.refresh_user_domain_grants();
        self.user_domain_agent_authority(run)
    }
    // Cancellation checks can run while a browser actor is locked. They read
    // authority only; lifecycle reconciliation must not acquire that actor again.
    pub fn user_domain_agent_authority(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let agent = self.user_domain_agent_placement(run)?;
        if agent.archived() {
            return Err(host_error(
                "Unarchive this agent before using the browser".into(),
            ));
        }
        Ok(agent)
    }
    /// MP-08/MP-11: the run's agent executes here, in its live room.
    pub fn user_domain_agent_placement(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        if run.state() == crate::provider::ProviderRunState::Ended {
            return Err(host_error("MP-11: the provider run ended".into()));
        }
        let id = run
            .agent_instance_id()
            .ok_or_else(|| host_error("MP-08: admitted provider agent required".into()))?;
        let agent = self.owned.agent_store.get_agent(id)?;
        // The agent's current run is never an ended one; a run a hot reload handed over counts
        // until a recovered prompt claims it.
        if self
            .owned
            .provider_store
            .get_tool_run_for_agent(run.session_id(), id)
            .is_none_or(|current| current.id() != run.id())
        {
            return Err(host_error(
                "MP-11: the provider run was replaced or ended".into(),
            ));
        }

        if agent.remote_execution().is_some()
            || self.slice_kernel_id().is_some()
            || self
                .owned
                .provider_run_projection
                .is_leased_provider_run(run.id())
        {
            return Err(host_error("MP-08: leased or remote agents use their Room Browser/Computer route; user-domain control is unavailable".into()));
        }
        // Membership and status are stored on the Room; a full snapshot would also read its
        // tasks, wakes and queued messages and republish it, for every listed run.
        self.owned.durable_state_store.require_writer_healthy()?;
        let session = self.owned.session_store.get_session(run.session_id())?;
        if agent.session_id() != run.session_id()
            || !self.is_room_member(&session, agent.owner_user_id())
            || session.status() == crate::session::SessionStatus::Ended
        {
            return Err(host_error(
                "MP-08: the agent is not in this live Room".into(),
            ));
        }
        Ok(agent)
    }
    pub async fn user_domain_tool_agent(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        self.refuse_leased_user_domain_run(run).await?;
        self.user_domain_agent(run)
    }
    /// MP-08: leased agents use only their Room Browser/Computer route.
    pub async fn refuse_leased_user_domain_run(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        if self
            .owned
            .provider_run_projection
            .is_leased_provider_run(run.id())
        {
            let context = self
                .with_app_side_effect(|app| {
                    crate::app::RemoteLeaseRuntime::new(app)
                        .leased_extension_invocation_context_for_runtime_provider_run(run)
                })
                .await;
            if let Some(context) = context {
                let execution = self.owned.config_projection.snapshot().daemon_id;
                return Err(host_error(format!("MP-08: this agent executes on kernel {execution}; the user-domain window is on kernel {}. Cross-kernel control is unavailable.", context.home_kernel_id)));
            }
        }
        Ok(())
    }
    pub fn user_domain_owner_aliases(&self, owner: &str) -> Vec<String> {
        let canonical = self.provider_account_authority_owner_user_id(owner);
        let mut aliases = vec![canonical.clone()];
        if canonical == crate::session::DEFAULT_LOCAL_USER_ID {
            let owner = self.owned.config_projection.local_owner_user_id();
            if !owner.is_empty() && owner != canonical {
                aliases.push(owner);
            }
        }
        aliases
    }
}
