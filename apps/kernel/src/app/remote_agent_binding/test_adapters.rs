// SPDX-License-Identifier: AGPL-3.0-only

//! App-only fixtures have no runtime around them: these run plan, worker and commit in one
//! call. The product goes through `KernelRuntimeState`, which holds no lock in between.
use super::*;

type Authorize<'a> = &'a (dyn Fn() -> Result<(), DaemonError> + Send + Sync);

impl DaemonApp {
    pub(crate) fn spawn_worker_agent(
        &mut self,
        request: CreateAgentRequest,
        kernel_ref: &str,
        authorize: Authorize<'_>,
    ) -> Result<AgentInstance, DaemonError> {
        authorize()?;
        let plan = self.prepare_remote_agent_spawn(request, kernel_ref)?;
        let placed = self.block_on_relay_future(plan.execute())?;
        let committed = self.commit_remote_agent_spawn(&placed);
        if committed.is_err() {
            self.block_on_relay_future(async {
                placed.release().await;
                Ok(())
            })?;
        }
        committed
    }

    pub(crate) fn refresh_remote_agent_binding_authorized(
        &mut self,
        agent_id: &str,
        authorize: Authorize<'_>,
    ) -> Result<AgentInstance, DaemonError> {
        authorize()?;
        self.refresh_binding_for_test(agent_id, None)
    }

    pub(crate) fn refresh_remote_agent_binding_to_worker_kernel(
        &mut self,
        agent_id: &str,
        worker_kernel: &RelayKernelPresence,
    ) -> Result<AgentInstance, DaemonError> {
        self.refresh_binding_for_test(agent_id, Some((worker_kernel, None)))
    }

    pub(super) fn refresh_remote_agent_binding_to_worker_kernel_with_operation(
        &mut self,
        agent_id: &str,
        worker_kernel: &RelayKernelPresence,
        operation: Option<&crate::slice::SliceOperationGuard>,
    ) -> Result<AgentInstance, DaemonError> {
        self.refresh_binding_for_test(agent_id, Some((worker_kernel, operation)))
    }

    fn refresh_binding_for_test(
        &mut self,
        agent_id: &str,
        restarted: Option<(
            &RelayKernelPresence,
            Option<&crate::slice::SliceOperationGuard>,
        )>,
    ) -> Result<AgentInstance, DaemonError> {
        let binding = self
            .agents
            .get_agent(agent_id)?
            .remote_execution()
            .cloned()
            .expect("the fixture's agent runs on a worker");
        let plan = self.prepare_remote_agent_binding_refresh_on(agent_id, &binding, restarted)?;
        let refresh = self.block_on_relay_future(execute_remote_agent_binding_refresh(plan))?;
        let (result, committed) = self.commit_remote_agent_binding_refresh(&refresh);
        if !committed {
            self.block_on_relay_future(async {
                refresh.established.release().await;
                Ok(())
            })?;
        }
        result
    }

    pub(crate) fn destroy_remote_execution_binding(
        &self,
        remote_execution: &RemoteAgentBinding,
        authorize: Authorize<'_>,
    ) -> Result<(), DaemonError> {
        authorize()?;
        let plan = self.prepare_remote_execution_cleanup(remote_execution);
        let result = self.block_on_relay_future(async { Ok(plan.execute(authorize).await) })?;
        self.commit_remote_execution_cleanup(result)
    }

    pub(super) fn select_remote_kernel_by_ref_with_config(
        &self,
        kernel_ref: &str,
        provider: &str,
        relay_config: &DaemonConfig,
    ) -> Result<RelayKernelPresence, DaemonError> {
        let route = self.remote_worker_route();
        self.block_on_relay_future(route.select_remote_kernel_by_ref_with_config(
            kernel_ref,
            provider,
            relay_config,
        ))
    }

    pub(super) fn remote_worker_discovery_config(
        &self,
        kernel_ref: &str,
        config: DaemonConfig,
    ) -> Result<DaemonConfig, DaemonError> {
        let route = self.remote_worker_route();
        self.block_on_relay_future(route.remote_worker_discovery_config(kernel_ref, config))
    }

    pub(super) fn resolve_agent_move_destination(
        &self,
        agent: &AgentInstance,
        reference: &str,
    ) -> Result<(RelayKernelPresence, Option<DaemonConfig>), DaemonError> {
        let route = self.remote_worker_route();
        self.block_on_relay_future(route.resolve_agent_move_destination(agent, reference))
    }
}
