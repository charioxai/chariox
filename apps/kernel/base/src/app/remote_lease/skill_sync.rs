// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-10 / MP-11: authenticated immutable packages for every worker placement.
use super::RemoteLeaseRuntime;
use crate::{
    error::DaemonError,
    skill::{leased_names::LeasedSkillNames, v2::SkillTransferManifest},
    transport::relay_peer::{RemoteSkillMaterialization, RemoteSkillSyncContext},
};
impl<'a> RemoteLeaseRuntime<'a> {
    pub fn ensure_remote_skill_packages(
        &mut self,
        context: RemoteSkillSyncContext,
        execution_lease_id: String,
        manifest: SkillTransferManifest,
        packages: Vec<crate::skill::CharioxSkillPackage>,
        skill_names: Option<LeasedSkillNames>,
    ) -> Result<Vec<RemoteSkillMaterialization>, DaemonError> {
        let agent = self
            .app
            .leased_agents
            .get(&context.leased_agent_id)
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: context.leased_agent_id.clone(),
            })?;
        let lease = self
            .app
            .execution_leases
            .get(&agent.lease_id)
            .ok_or_else(|| DaemonError::ExecutionLeaseNotFound {
                lease_id: agent.lease_id.clone(),
            })?;
        let expired = self.app.config.kernel_runtime_role
            == crate::config::KernelRuntimeRole::RemoteLeaseWorker
            && crate::session::unix_epoch_ms().saturating_sub(lease.created_at_ms)
                >= super::REMOTE_EXECUTION_LEASE_MAX_LIFETIME_MS;
        if agent.lease_id != execution_lease_id
            || lease.worker_kernel_id != self.app.config.daemon_id
            || lease.home_kernel_id != context.home_kernel_id
            || lease.home_session_id != context.home_session_id
            || lease.home_agent_id != context.home_agent_id
            || agent.home_agent_id != context.home_agent_id
            || expired
        {
            return Err(DaemonError::LocalTransport {
                operation: "ensure remote skill packages",
                message:
                    "skill transfer is bound to an expired, replaced or foreign execution lease"
                        .into(),
            });
        }
        if let Some(names) = &skill_names {
            names.check_transferred(&manifest)?;
        }
        let home = self.skill_home()?;
        let materialized = crate::skill::transfer::materialize_received_packages(
            &home,
            &context,
            &execution_lease_id,
            &manifest,
            &packages,
        )?;
        // The newest catalog's transfer is the home's current view, including "nothing
        // typable". Refreshes run concurrently, so an older one can arrive last: its
        // packages are cached but it never replaces a newer view.
        if let Some(agent) = self.app.leased_agents.get_mut(&context.leased_agent_id) {
            if manifest.catalog_revision >= agent.skill_view_revision {
                agent.skill_view_revision = manifest.catalog_revision;
                agent.skill_names = skill_names;
            }
        }
        Ok(materialized)
    }
}

impl<'a> RemoteLeaseRuntime<'a> {
    fn skill_home(&self) -> Result<std::path::PathBuf, DaemonError> {
        self.app
            .config
            .user_config_path()
            .parent()
            .map(std::path::Path::to_path_buf)
            .ok_or(DaemonError::InvalidConfig {
                field: "CHARIOX_HOME",
                message: "Skills require a resolved Chariox home",
            })
    }

    /// The only skill cache a managed provider of this leased agent may read.
    pub fn leased_skill_cache_root(
        &self,
        leased_agent_id: &str,
    ) -> Result<std::path::PathBuf, DaemonError> {
        let agent = self.app.leased_agents.get(leased_agent_id).ok_or_else(|| {
            DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            }
        })?;
        let lease = self
            .app
            .execution_leases
            .get(&agent.lease_id)
            .ok_or_else(|| DaemonError::ExecutionLeaseNotFound {
                lease_id: agent.lease_id.clone(),
            })?;
        let context = RemoteSkillSyncContext {
            home_kernel_id: lease.home_kernel_id.clone(),
            home_session_id: lease.home_session_id.clone(),
            home_agent_id: lease.home_agent_id.clone(),
            leased_agent_id: leased_agent_id.to_string(),
        };
        crate::skill::transfer::execution_cache_root(&self.skill_home()?, &context, &agent.lease_id)
    }
}

impl<'a> RemoteLeaseRuntime<'a> {
    /// The leased agent whose provider runs in this backing session, if any.
    pub fn leased_agent_id_for_backing(
        &self,
        backing_session_id: &str,
        backing_agent_id: &str,
    ) -> Option<String> {
        self.app
            .leased_agents
            .values()
            .find(|agent| {
                agent.backing_session_id == backing_session_id
                    && agent.backing_agent_id == backing_agent_id
            })
            .map(|agent| agent.id.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::DaemonApp;
    use crate::config::DaemonConfig;

    #[cfg(unix)]
    #[test]
    fn leased_skill_cache_root_uses_kernel_config_home_not_ambient_chariox_home() {
        crate::test_support::isolated_env_test!();
        let mut config = DaemonConfig::for_tests();
        config.accept_remote_leases = true;
        let expected_home = config
            .user_config_path()
            .parent()
            .expect("test config has a home directory")
            .to_path_buf();
        let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap");
        // Point process-global CHARIOX_HOME at a missing path as a concurrent test might.
        let missing = expected_home.join("does-not-exist-ambient-chariox-home");
        std::env::set_var("CHARIOX_HOME", &missing);

        let mut runtime = RemoteLeaseRuntime::new(&mut app);
        let lease = runtime
            .create_execution_lease("home-kernel", "home-room", "home-agent", false, "home-user")
            .expect("execution lease");
        let leased = runtime
            .create_leased_agent(
                &lease.id,
                "managed-dev-stub",
                "default",
                Some("native-tui-idle".into()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .expect("leased agent");
        let root = runtime
            .leased_skill_cache_root(&leased.id)
            .expect("leased skill cache root must use the kernel's own home");
        assert!(
            root.starts_with(std::fs::canonicalize(&expected_home).unwrap()),
            "expected cache root {} under kernel home {}",
            root.display(),
            expected_home.display()
        );
    }
}
