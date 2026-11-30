//! Row 582: the kernel's hold on the install of its owner's logins on a machine it acquired.
use super::*;
use crate::runtime::agent_machine_install::{
    AgentInstallContext, AgentInstallContexts, AgentInstallDriver, InstallAttempts, InstallWatchers,
};

impl KernelRuntimeState {
    pub(crate) fn agent_install_attempts(&self) -> &InstallAttempts {
        &self.owned.agent_install_attempts
    }

    pub(crate) fn agent_install_watchers(&self) -> &InstallWatchers {
        &self.owned.agent_install_watchers
    }

    pub(crate) fn agent_install_contexts(&self) -> &AgentInstallContexts {
        &self.owned.agent_install_contexts
    }

    pub(crate) fn record_agent_install_context(
        &self,
        allocation_ref: &str,
        context: AgentInstallContext,
    ) {
        self.owned
            .agent_install_contexts
            .record(allocation_ref, context);
    }

    pub(crate) fn agent_install_driver(&self) -> Option<AgentInstallDriver> {
        self.owned.agent_install_driver.get().cloned()
    }

    /// Set once when the kernel starts serving; a later call changes nothing.
    pub(crate) fn set_agent_install_driver(&self, driver: AgentInstallDriver) {
        let _ = self.owned.agent_install_driver.set(driver);
    }
}
