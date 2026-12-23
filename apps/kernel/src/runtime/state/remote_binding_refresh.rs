//! Renews an agent's lease on its worker. The worker may be waiting for this kernel at the same
//! moment, so the app lock is free while it answers (row 1758); two renewals of one agent wait
//! for each other instead, so the second starts from what the first one committed.
use super::*;
use crate::agent::{AgentInstance, RemoteAgentBinding};

impl KernelRuntimeState {
    pub(crate) async fn refresh_remote_agent_binding_authorized(
        &self,
        agent_id: &str,
    ) -> Result<AgentInstance, DaemonError> {
        self.authorize_current_external_command()?;
        let _renewal = self.remote_binding_renewals.lock(agent_id).await;
        let binding = self.remote_binding_of(agent_id)?;
        let authorizer = self.clone();
        self.renew_remote_binding(
            agent_id,
            &binding,
            None,
            Arc::new(move || authorizer.authorize_current_external_command()),
        )
        .await
    }

    /// [`Self::refresh_remote_agent_binding_authorized`] for everything but the agent's own
    /// prompt: reading its Skills, changing its settings, starting its provider. A turn the
    /// worker accepted is bound to its lease, and after a worker restart that turn's ending
    /// looks for exactly this lease. Renewed first, the lease no longer names the lost run and
    /// nobody ends the turn.
    pub(super) async fn refresh_idle_remote_agent_binding_authorized(
        &self,
        agent_id: &str,
    ) -> Result<AgentInstance, DaemonError> {
        self.authorize_current_external_command()?;
        let _renewal = self.remote_binding_renewals.lock(agent_id).await;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let binding = self.remote_binding_of(agent_id)?;
        self.keep_the_lease_of_a_lost_turn(&agent, &binding)?;
        let authorizer = self.clone();
        self.renew_remote_binding(
            agent_id,
            &binding,
            None,
            Arc::new(move || authorizer.authorize_current_external_command()),
        )
        .await
    }

    /// Refuses to renew `binding` while a turn is still bound to its run on that lease.
    fn keep_the_lease_of_a_lost_turn(
        &self,
        agent: &AgentInstance,
        binding: &RemoteAgentBinding,
    ) -> Result<(), DaemonError> {
        if binding.active_worker_provider_run_id.is_none() {
            return Ok(());
        }
        let session = self.owned.session_store.get_session(agent.session_id())?;
        if self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent.id())
            .is_some()
        {
            return Err(DaemonError::LostTurnEnding);
        }
        Ok(())
    }

    /// Renews only the lease the caller found; an agent that has another by now is refused. A
    /// message for a turn the worker lost has nothing to reach on a new lease.
    pub(super) async fn refresh_remote_agent_binding_for_steer(
        &self,
        agent_id: &str,
        expected_binding: &RemoteAgentBinding,
    ) -> Result<AgentInstance, DaemonError> {
        self.authorize_current_external_command()?;
        let _renewal = self.remote_binding_renewals.lock(agent_id).await;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        self.keep_the_lease_of_a_lost_turn(&agent, &self.remote_binding_of(agent_id)?)?;
        let authorizer = self.clone();
        self.renew_remote_binding(
            agent_id,
            expected_binding,
            None,
            Arc::new(move || authorizer.authorize_current_external_command()),
        )
        .await
    }

    /// The kernel's own recovery of a lost worker run: None when the agent has moved on.
    pub(super) async fn refresh_stale_remote_agent_binding(
        &self,
        agent_id: &str,
        stale_leased_agent_id: &str,
        stale_provider_run_id: &str,
    ) -> Result<Option<AgentInstance>, DaemonError> {
        let _renewal = self.remote_binding_renewals.lock(agent_id).await;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        let Some(binding) = agent.remote_execution().filter(|binding| {
            binding.leased_agent_id == stale_leased_agent_id
                && binding.active_worker_provider_run_id.as_deref() == Some(stale_provider_run_id)
        }) else {
            return Ok(None);
        };
        self.renew_remote_binding(agent_id, binding, None, Arc::new(|| Ok(())))
            .await
            .map(Some)
    }

    /// Takes the agent to the worker its restarted slice runs; `operation` admits it there.
    pub(super) async fn refresh_remote_agent_binding_on_slice(
        &self,
        agent_id: &str,
        worker: &chariox_relay::protocol::RelayKernelPresence,
        operation: &crate::slice::SliceOperationGuard,
    ) -> Result<AgentInstance, DaemonError> {
        let _renewal = self.remote_binding_renewals.lock(agent_id).await;
        let binding = self.remote_binding_of(agent_id)?;
        self.renew_remote_binding(
            agent_id,
            &binding,
            Some((worker, Some(operation))),
            Arc::new(|| Ok(())),
        )
        .await
    }

    fn remote_binding_of(&self, agent_id: &str) -> Result<RemoteAgentBinding, DaemonError> {
        self.owned
            .agent_store
            .get_agent(agent_id)?
            .remote_execution()
            .cloned()
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "refresh remote agent binding",
                message: format!("agent `{agent_id}` is not remote-backed"),
            })
    }

    async fn renew_remote_binding(
        &self,
        agent_id: &str,
        expected: &RemoteAgentBinding,
        restarted: Option<(
            &chariox_relay::protocol::RelayKernelPresence,
            Option<&crate::slice::SliceOperationGuard>,
        )>,
        authorizer: Arc<dyn Fn() -> Result<(), DaemonError> + Send + Sync>,
    ) -> Result<AgentInstance, DaemonError> {
        let mut plan = self
            .with_app_side_effect(|app| {
                authorizer()?;
                app.prepare_remote_agent_binding_refresh_on(agent_id, expected, restarted)
            })
            .await?;
        plan.authorizer = Arc::clone(&authorizer);
        // Boxed, as every wait for a worker here: the callers are deep in the request dispatch,
        // and the exchange must not become a part of each of their futures on the stack.
        let refresh = Box::pin(crate::app::DaemonApp::execute_remote_agent_binding_refresh(
            plan,
        ))
        .await?;
        let (result, committed) = self
            .with_app_side_effect(|app| match authorizer() {
                Ok(()) => app.commit_remote_agent_binding_refresh(&refresh),
                Err(error) => (Err(error), false),
            })
            .await;
        if !committed {
            Box::pin(crate::app::DaemonApp::cleanup_remote_agent_binding_refresh(
                &refresh,
            ))
            .await;
        }
        result
    }
}
