//! A job reaches its kernel with the same identity as whoever started it.
use std::collections::BTreeMap;

use super::*;

impl KernelRuntimeState {
    /// The kernel endpoint and credential a job's process gets. A job of an agent
    /// with a live run on this kernel uses that run's own credential, so it stops
    /// working when the run ends, exactly like the agent's shell.
    pub(crate) fn job_kernel_access(
        &self,
        intent: &crate::room_exec::LaunchIntent,
    ) -> BTreeMap<String, String> {
        let mut environment = BTreeMap::new();
        if let Some(run) = intent.acting_agent.as_deref().and_then(|agent| {
            self.owned
                .provider_store
                .get_run_for_agent(&intent.session_id, agent)
        }) {
            run.add_agent_cli_credential(&mut environment);
        }
        environment
    }
}

#[cfg(test)]
impl KernelRuntimeState {
    pub(crate) fn room_execs(&self) -> &crate::room_exec::RoomExecService {
        &self.owned.room_execs
    }
}
