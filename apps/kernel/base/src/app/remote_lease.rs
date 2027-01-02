// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
};

use crate::agent::CreateAgentRequest;
use crate::agent::GitWorktreePlacement;
use crate::app::DaemonApp;
use crate::attachment::{AttachRequest, ClientCapabilityLevel};
use crate::error::DaemonError;
use crate::execution_lease::{ExecutionLease, LeasedAgent};
use crate::provider::ProviderRunState;
use crate::session::CreateSessionRequest;

mod agent_move_capabilities;
mod caller_binding;
mod file_copy;
pub mod finished_turn_recovery;
pub(crate) use finished_turn_recovery::load_pre_boot_remote_agent_keys;
pub mod git_observation;
mod held_run_stop;
mod leased_process;
mod mcp_availability;
mod native_provider;
mod profile_update;
mod projection;
mod projection_delivery;
mod prompt_attachments;
mod prompt_lifecycle;
mod provider_account;
mod provider_capacity;
pub mod provider_run;
mod queued_prompt_stop;
mod relay_context;
mod skill_sync;
mod turn_capacity;

pub use projection::RemoteCompletionHarvest;
pub use projection_delivery::{DrainedLeasedProjection, LeasedProjectionDelivery};
pub use prompt_lifecycle::PreparedLeasedProviderRun;
pub use turn_capacity::{HeldTurnRecovery, LeasedTurnWaitingForCapacity};

/// Begins the id of a turn that is sent again because the provider stopped answering; the id of that
/// turn follows. The worker of a leased turn recognizes its home's repeat by it.
pub const TURN_REPEAT_PREFIX: &str = "repeat:";

// Keep only small worker-generated IDs, not completed agents or prompt history.
// Unknown IDs still return not-found; the home may reconcile only an authenticated
// absence reply from the worker bound to its own retained execution lease.
const COMPLETED_WORKER_CLEANUP_LIMIT: usize = 256;
// Worker heartbeats intentionally do not renew this absolute safety ceiling.
pub const REMOTE_EXECUTION_LEASE_MAX_LIFETIME_MS: u64 = 60 * 60 * 1_000;

fn remember_completed_cleanup(completed: &mut VecDeque<String>, id: &str) -> Option<String> {
    let mut evicted = None;
    if completed.len() == COMPLETED_WORKER_CLEANUP_LIMIT {
        evicted = completed.pop_front();
    }
    completed.push_back(id.to_string());
    evicted
}

fn decrement_authorization(
    authorizations: &mut std::collections::BTreeMap<(String, LeaseCallerBinding), usize>,
    key: &(String, LeaseCallerBinding),
) {
    if let Some(count) = authorizations.get_mut(key) {
        *count -= 1;
        if *count == 0 {
            authorizations.remove(key);
        }
    }
}

fn leased_agent_cleanup_error(agent_id: &str, source: DaemonError) -> DaemonError {
    DaemonError::AgentWorkerCleanup {
        agent_id: agent_id.to_string(),
        source: Box::new(source),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct LeaseCallerBinding {
    pub home_kernel_id: String,
    pub authenticated_machine_id: String,
    pub owner_user_id: String,
    pub realm_id: String,
    pub public_key_thumbprint: String,
}

/// Worker-local execution coordinates for a home-owned environment setup.
/// Home identifiers are retained for status correlation; backing identifiers
/// are the only identifiers permitted for provider utility execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeasedProjectEnvironmentSetupTarget {
    pub owner_user_id: String,
    pub home_session_id: String,
    pub home_agent_id: String,
    pub backing_session_id: String,
    pub backing_agent_id: String,
    pub workspace_id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeasedAgentCleanupPhase {
    Provider,
    Attachment,
    Agent,
    BackingSessionEnd,
    BackingTerminals,
    BackingSessionDelete,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderCleanupFailurePoint {
    ActivePointer,
    ProcessRemoval,
}

impl LeasedAgentCleanupPhase {
    fn next(self) -> Option<Self> {
        match self {
            Self::Provider => Some(Self::Attachment),
            Self::Attachment => Some(Self::Agent),
            Self::Agent => Some(Self::BackingSessionEnd),
            Self::BackingSessionEnd => Some(Self::BackingTerminals),
            Self::BackingTerminals => Some(Self::BackingSessionDelete),
            Self::BackingSessionDelete => None,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn operation(self) -> &'static str {
        match self {
            Self::Provider => "leased_agent.cleanup.provider",
            Self::Attachment => "leased_agent.cleanup.attachment",
            Self::Agent => "leased_agent.cleanup.agent",
            Self::BackingSessionEnd => "leased_agent.cleanup.session_end",
            Self::BackingTerminals => "leased_agent.cleanup.terminals",
            Self::BackingSessionDelete => "leased_agent.cleanup.session_delete",
        }
    }
}

pub struct RemoteLeaseRuntime<'a> {
    app: &'a mut DaemonApp,
}

impl<'a> RemoteLeaseRuntime<'a> {
    /// MP-08/MP-11: the transport has already checked the exact home lease caller.
    pub fn leased_computer_agent(
        &self,
        leased_agent_id: &str,
        grant: Option<&crate::transport::relay_peer::LeasedComputerGrant>,
    ) -> Result<crate::agent::AgentInstance, DaemonError> {
        let leased = self.app.leased_agents.get(leased_agent_id).ok_or_else(|| {
            DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.into(),
            }
        })?;
        let lease = self
            .app
            .execution_leases
            .get(&leased.lease_id)
            .ok_or_else(|| DaemonError::ExecutionLeaseNotFound {
                lease_id: leased.lease_id.clone(),
            })?;
        if let Some(grant) = grant {
            if grant.leased_agent_id != leased_agent_id
                || grant.home_kernel_id != lease.home_kernel_id
                || grant.home_session_id != lease.home_session_id
                || grant.home_agent_id != lease.home_agent_id
                || grant.home_agent_id != leased.home_agent_id
                || grant.desktop_kernel_id != lease.worker_kernel_id
                || grant.desktop_kernel_id != self.app.config.daemon_id
                || lease.machine_id != self.app.config.host_machine_id
            {
                return Err(DaemonError::LocalTransport {
                    operation: "leased Computer grant",
                    message: "MP-11: grant does not match the owned lease".into(),
                });
            }
        }
        let agent = self.app.agents.get_agent(&leased.backing_agent_id)?;
        let session = self.app.sessions.get_session(&leased.backing_session_id)?;
        if agent.session_id() != session.id()
            || agent.owner_user_id() != lease.owner_user_id
            || session.owner_user_id() != lease.owner_user_id
            || !session.has_member(agent.owner_user_id())
            || session.status() == crate::session::SessionStatus::Ended
        {
            return Err(DaemonError::LocalTransport {
                operation: "leased Computer grant",
                message: "MP-11: lease agent authority ended".into(),
            });
        }
        Ok(agent)
    }
    pub fn new(app: &'a mut DaemonApp) -> Self {
        Self { app }
    }

    pub fn create_execution_lease(
        &mut self,
        home_kernel_id: &str,
        home_session_id: &str,
        home_agent_id: &str,
        home_agent_metaagent: bool,
        owner_user_id: &str,
    ) -> Result<ExecutionLease, DaemonError> {
        if !self.app.config.accept_remote_leases {
            return Err(DaemonError::RemoteLeasesDisabled {
                machine_id: self.app.config.host_machine_id.clone(),
            });
        }
        self.app.agent_moves.require_remote_lease_admission(
            home_kernel_id,
            home_session_id,
            home_agent_id,
        )?;
        let lease_id = loop {
            self.app.next_execution_lease_number =
                self.app.next_execution_lease_number.wrapping_add(1);
            let candidate = format!(
                "lease-{:016x}",
                crate::session::unix_epoch_ms()
                    ^ self.app.next_execution_lease_number.rotate_left(11)
            );
            if !self.app.execution_leases.contains_key(&candidate)
                && !self
                    .app
                    .completed_execution_lease_deletions
                    .iter()
                    .any(|id| id == &candidate)
            {
                break candidate;
            }
        };
        let lease = ExecutionLease::new(
            lease_id.clone(),
            home_kernel_id.to_string(),
            home_session_id.to_string(),
            home_agent_id.to_string(),
            home_agent_metaagent,
            owner_user_id.to_string(),
            self.app.config.daemon_id.clone(),
            self.app.config.host_machine_id.clone(),
        );
        self.app.execution_leases.insert(lease_id, lease.clone());
        Ok(lease)
    }

    pub fn create_bound_execution_lease(
        &mut self,
        home_kernel_id: &str,
        home_session_id: &str,
        home_agent_id: &str,
        home_agent_metaagent: bool,
        owner_user_id: &str,
        caller: LeaseCallerBinding,
    ) -> Result<ExecutionLease, DaemonError> {
        let lease = self.create_execution_lease(
            home_kernel_id,
            home_session_id,
            home_agent_id,
            home_agent_metaagent,
            owner_user_id,
        )?;
        self.bind_execution_lease_caller(&lease.id, caller)?;
        Ok(lease)
    }

    pub fn bind_execution_lease_caller(
        &mut self,
        lease_id: &str,
        caller: LeaseCallerBinding,
    ) -> Result<(), DaemonError> {
        if !self.app.execution_leases.contains_key(lease_id) {
            return Err(DaemonError::ExecutionLeaseNotFound {
                lease_id: lease_id.to_string(),
            });
        }
        self.app
            .execution_lease_callers
            .insert(lease_id.to_string(), caller);
        Ok(())
    }

    pub fn authorize_execution_lease_caller(
        &self,
        lease_id: &str,
        caller: &LeaseCallerBinding,
    ) -> Result<(), DaemonError> {
        let owner = self
            .app
            .execution_lease_callers
            .get(lease_id)
            .or_else(|| self.app.completed_execution_lease_callers.get(lease_id));
        if owner == Some(caller) {
            Ok(())
        } else if owner.is_none() && !self.app.execution_leases.contains_key(lease_id) {
            Err(DaemonError::ExecutionLeaseNotFound {
                lease_id: lease_id.to_string(),
            })
        } else {
            Err(DaemonError::LeaseCallerUnauthorized {
                resource_id: lease_id.to_string(),
            })
        }
    }

    pub fn authorize_leased_agent_caller(
        &self,
        leased_agent_id: &str,
        caller: &LeaseCallerBinding,
    ) -> Result<(), DaemonError> {
        let owner = self
            .app
            .leased_agent_callers
            .get(leased_agent_id)
            .or_else(|| self.app.completed_leased_agent_callers.get(leased_agent_id))
            .cloned();
        // A newly created idle lease has no prompt receipt yet. After boot,
        // its retained caller can prove absence, never execution authority.
        // Current owners take precedence; malformed retained state fails closed.
        let owner = if owner.is_none() && !self.app.leased_agents.contains_key(leased_agent_id) {
            self.retained_leased_agent_caller(leased_agent_id)?
                .map(|retained| retained.caller)
        } else {
            owner
        };
        let owner = owner
            .or_else(|| {
                (!self.app.leased_agents.contains_key(leased_agent_id))
                    .then(|| {
                        self.app
                            .agent_moves
                            .reconcilable_backing_caller(leased_agent_id)
                    })
                    .flatten()
            })
            .or_else(|| {
                self.app
                    .worker_steer_receipts
                    .caller_for_leased_agent(leased_agent_id)
            })
            .or_else(|| {
                self.app
                    .worker_prompt_receipts
                    .caller_for_leased_agent(leased_agent_id)
            });
        if owner.as_ref() == Some(caller) {
            Ok(())
        } else if owner.is_none() && !self.app.leased_agents.contains_key(leased_agent_id) {
            Err(DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })
        } else {
            Err(DaemonError::LeaseCallerUnauthorized {
                resource_id: leased_agent_id.to_string(),
            })
        }
    }

    pub fn stage_execution_lease_caller(
        &mut self,
        lease_id: &str,
        caller: LeaseCallerBinding,
    ) -> Result<(), DaemonError> {
        self.authorize_execution_lease_caller(lease_id, &caller)?;
        *self
            .app
            .pending_execution_lease_authorizations
            .entry((lease_id.to_string(), caller))
            .or_default() += 1;
        Ok(())
    }

    pub fn stage_leased_agent_caller(
        &mut self,
        leased_agent_id: &str,
        caller: LeaseCallerBinding,
    ) -> Result<(), DaemonError> {
        self.authorize_leased_agent_caller(leased_agent_id, &caller)?;
        *self
            .app
            .pending_leased_agent_authorizations
            .entry((leased_agent_id.to_string(), caller))
            .or_default() += 1;
        Ok(())
    }

    pub fn execution_lease_owner(&self, lease_id: &str) -> Result<String, DaemonError> {
        self.app
            .execution_leases
            .get(lease_id)
            .map(|lease| lease.owner_user_id.clone())
            .ok_or_else(|| DaemonError::ExecutionLeaseNotFound {
                lease_id: lease_id.to_string(),
            })
    }

    pub fn consume_execution_lease_authorization(
        &mut self,
        lease_id: &str,
    ) -> Result<(), DaemonError> {
        if self.app.config.kernel_runtime_role
            != crate::config::KernelRuntimeRole::RemoteLeaseWorker
        {
            return Ok(());
        }
        let key = self
            .app
            .pending_execution_lease_authorizations
            .keys()
            .find(|(resource_id, _)| resource_id == lease_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeaseCallerUnauthorized {
                resource_id: lease_id.to_string(),
            })?;
        self.authorize_execution_lease_caller(lease_id, &key.1)?;
        decrement_authorization(&mut self.app.pending_execution_lease_authorizations, &key);
        Ok(())
    }

    pub fn consume_leased_agent_authorization(
        &mut self,
        leased_agent_id: &str,
    ) -> Result<(), DaemonError> {
        if self.app.config.kernel_runtime_role
            != crate::config::KernelRuntimeRole::RemoteLeaseWorker
        {
            return Ok(());
        }
        let key = self
            .app
            .pending_leased_agent_authorizations
            .keys()
            .find(|(resource_id, _)| resource_id == leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeaseCallerUnauthorized {
                resource_id: leased_agent_id.to_string(),
            })?;
        self.authorize_leased_agent_caller(leased_agent_id, &key.1)?;
        decrement_authorization(&mut self.app.pending_leased_agent_authorizations, &key);
        Ok(())
    }

    pub fn destroy_execution_lease(&mut self, lease_id: &str) -> Result<(), DaemonError> {
        self.destroy_execution_lease_inner(lease_id, false)
    }

    fn destroy_execution_lease_inner(
        &mut self,
        lease_id: &str,
        expired: bool,
    ) -> Result<(), DaemonError> {
        if !self.app.execution_leases.contains_key(lease_id) {
            return if self
                .app
                .completed_execution_lease_deletions
                .iter()
                .any(|id| id == lease_id)
            {
                Ok(())
            } else {
                Err(DaemonError::ExecutionLeaseNotFound {
                    lease_id: lease_id.to_string(),
                })
            };
        }
        let agent_ids = self
            .app
            .leased_agents
            .values()
            .filter(|agent| agent.lease_id == lease_id)
            .map(|agent| agent.id.clone())
            .collect::<Vec<_>>();
        for agent_id in agent_ids {
            self.destroy_leased_agent_inner(&agent_id, expired)?;
        }
        self.app.execution_leases.remove(lease_id);
        if let Some(caller) = self.app.execution_lease_callers.remove(lease_id) {
            self.app
                .completed_execution_lease_callers
                .insert(lease_id.to_string(), caller);
        }
        if let Some(evicted) =
            remember_completed_cleanup(&mut self.app.completed_execution_lease_deletions, lease_id)
        {
            self.app.completed_execution_lease_callers.remove(&evicted);
        }
        Ok(())
    }

    pub fn reconcile_expired_execution_leases(
        &mut self,
        now_ms: u64,
    ) -> Result<Vec<String>, DaemonError> {
        if self.app.config.kernel_runtime_role
            != crate::config::KernelRuntimeRole::RemoteLeaseWorker
        {
            return Ok(Vec::new());
        }
        let expired_lease_ids = self
            .app
            .execution_leases
            .values()
            .filter(|lease| {
                now_ms.saturating_sub(lease.created_at_ms) >= REMOTE_EXECUTION_LEASE_MAX_LIFETIME_MS
            })
            .map(|lease| lease.id.clone())
            .collect::<Vec<_>>();
        for lease_id in &expired_lease_ids {
            self.destroy_execution_lease_inner(lease_id, true)?;
        }
        Ok(expired_lease_ids)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn destroy_execution_lease_for_caller(
        &mut self,
        lease_id: &str,
        caller: &LeaseCallerBinding,
    ) -> Result<(), DaemonError> {
        self.authorize_execution_lease_caller(lease_id, caller)?;
        self.destroy_execution_lease(lease_id)
    }

    /// The folder of a leased agent spawned without one: its own, under the machine's repository root
    /// (the worker's home when none is recorded). The
    /// worker's working directory is a service directory (`/` under a service manager), never a
    /// place for an agent to work. Nothing is created here, so a refusal leaves the lease's
    /// authorization for the retry; a folder that exists belongs to an earlier leased agent of the
    /// same home agent and is never shared.
    pub fn resolve_fresh_leased_agent_folder(
        &self,
        lease_id: &str,
    ) -> Result<PathBuf, DaemonError> {
        let lease = self.app.execution_leases.get(lease_id).ok_or_else(|| {
            DaemonError::ExecutionLeaseNotFound {
                lease_id: lease_id.to_string(),
            }
        })?;
        let name = lease.home_agent_id.as_str();
        let name_is_safe = !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'));
        // A managed machine records its repository root when it is acquired (the default root is the
        // worker's home); the folder lives under that root, never beside it.
        let base =
            if std::env::var_os(crate::managed_bootstrap::MANAGED_REPOSITORY_ROOT_ENV).is_some() {
                Some(crate::managed_bootstrap::managed_repository_root_from_env()?)
            } else {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|home| home.is_absolute() && home != Path::new("/"))
            };
        let (true, Some(base)) = (name_is_safe, base) else {
            return Err(DaemonError::LocalTransport {
                operation: "resolve leased agent working directory",
                message: "no folder was given and this worker has no home folder to create one in; pass --dir <folder on the worker>".to_string(),
            });
        };
        let folder = base.join("chariox-workspaces").join(name);
        if folder.exists() {
            return Err(DaemonError::LocalTransport {
                operation: "resolve leased agent working directory",
                message: format!(
                    "the agent folder `{}` already exists: an earlier leased agent of this home agent works there; pass --dir <folder on the worker>",
                    folder.display()
                ),
            });
        }
        Ok(folder)
    }

    /// Makes the folder `resolve_fresh_leased_agent_folder` named; it must still not exist.
    pub fn create_fresh_leased_agent_folder(&self, folder: &Path) -> Result<(), DaemonError> {
        let refused = |error: std::io::Error| DaemonError::LocalTransport {
            operation: "resolve leased agent working directory",
            message: format!(
                "cannot create the agent folder `{}`: {error}; pass --dir <folder on the worker>",
                folder.display()
            ),
        };
        if let Some(parent) = folder.parent() {
            std::fs::create_dir_all(parent).map_err(refused)?;
        }
        std::fs::create_dir(folder).map_err(refused)
    }

    /// The fresh folder belongs to the agent: the home keeps it in the binding and names it when it
    /// renews the lease, so the agent works on there after this worker restarted.
    pub fn record_created_folder(&mut self, mut agent: LeasedAgent, folder: &Path) -> LeasedAgent {
        let folder = folder.display().to_string();
        if let Some(stored) = self.app.leased_agents.get_mut(&agent.id) {
            stored.created_worktree_id = Some(folder.clone());
        }
        agent.created_worktree_id = Some(folder);
        agent
    }

    /// A refused leased spawn removes the fresh folder it made, unless a backing agent was already
    /// registered in it. A folder that stays is named in the refusal.
    pub fn remove_unused_fresh_folder(&self, folder: &Path, error: DaemonError) -> DaemonError {
        let used = self
            .app
            .agents
            .list_agents()
            .iter()
            .any(|agent| agent.worktree_id() == Some(folder.to_string_lossy().as_ref()));
        if used {
            return error;
        }
        let leftover = std::fs::remove_dir(folder).err().map(|remove| {
            format!(
                "the failed spawn left its agent folder `{}` behind ({remove})",
                folder.display()
            )
        });
        crate::git_worktree_placement::with_leftover(error, leftover.into_iter().collect())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing create_leased_agent operation signature and explicit context arguments"
    )]
    #[cfg(any(test, feature = "test-support"))]
    pub fn create_leased_agent(
        &mut self,
        lease_id: &str,
        provider: &str,
        account_profile: &str,
        model: Option<String>,
        effort: Option<String>,
        execution_mode: Option<crate::provider::AgentExecutionMode>,
        permission_level: Option<crate::provider::AgentPermissionLevel>,
        workspace_live_sync_mode: Option<crate::config::WorkspaceLiveSyncMode>,
        worktree_id: Option<String>,
        worktree_placement: Option<GitWorktreePlacement>,
    ) -> Result<LeasedAgent, DaemonError> {
        let base_directory =
            std::env::current_dir().map_err(|error| DaemonError::LocalTransport {
                operation: "resolve leased agent working directory",
                message: error.to_string(),
            })?;
        self.create_leased_agent_from_base_directory_with_service_tier(
            &base_directory,
            lease_id,
            provider,
            account_profile,
            model,
            effort,
            None,
            execution_mode,
            permission_level,
            workspace_live_sync_mode,
            worktree_id,
            worktree_placement,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn create_leased_agent_with_service_tier(
        &mut self,
        lease_id: &str,
        provider: &str,
        account_profile: &str,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
        execution_mode: Option<crate::provider::AgentExecutionMode>,
        permission_level: Option<crate::provider::AgentPermissionLevel>,
        workspace_live_sync_mode: Option<crate::config::WorkspaceLiveSyncMode>,
        worktree_id: Option<String>,
        worktree_placement: Option<GitWorktreePlacement>,
    ) -> Result<LeasedAgent, DaemonError> {
        let base_directory =
            std::env::current_dir().map_err(|error| DaemonError::LocalTransport {
                operation: "resolve leased agent working directory",
                message: error.to_string(),
            })?;
        self.create_leased_agent_from_base_directory_with_service_tier(
            &base_directory,
            lease_id,
            provider,
            account_profile,
            model,
            effort,
            service_tier,
            execution_mode,
            permission_level,
            workspace_live_sync_mode,
            worktree_id,
            worktree_placement,
        )
    }

    #[allow(clippy::too_many_arguments)]
    #[cfg(any(test, feature = "test-support"))]
    pub fn create_leased_agent_for_caller(
        &mut self,
        lease_id: &str,
        caller: &LeaseCallerBinding,
        provider: &str,
        account_profile: &str,
        model: Option<String>,
        effort: Option<String>,
        execution_mode: Option<crate::provider::AgentExecutionMode>,
        permission_level: Option<crate::provider::AgentPermissionLevel>,
        workspace_live_sync_mode: Option<crate::config::WorkspaceLiveSyncMode>,
        worktree_id: Option<String>,
        worktree_placement: Option<GitWorktreePlacement>,
    ) -> Result<LeasedAgent, DaemonError> {
        self.authorize_execution_lease_caller(lease_id, caller)?;
        self.create_leased_agent(
            lease_id,
            provider,
            account_profile,
            model,
            effort,
            execution_mode,
            permission_level,
            workspace_live_sync_mode,
            worktree_id,
            worktree_placement,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing create_leased_agent_from_base_directory operation signature and explicit context arguments"
    )]
    #[cfg(any(test, feature = "test-support"))]
    pub fn create_leased_agent_from_base_directory(
        &mut self,
        base_directory: &Path,
        lease_id: &str,
        provider: &str,
        account_profile: &str,
        model: Option<String>,
        effort: Option<String>,
        execution_mode: Option<crate::provider::AgentExecutionMode>,
        permission_level: Option<crate::provider::AgentPermissionLevel>,
        workspace_live_sync_mode: Option<crate::config::WorkspaceLiveSyncMode>,
        worktree_id: Option<String>,
        worktree_placement: Option<GitWorktreePlacement>,
    ) -> Result<LeasedAgent, DaemonError> {
        self.create_leased_agent_from_base_directory_with_service_tier(
            base_directory,
            lease_id,
            provider,
            account_profile,
            model,
            effort,
            None,
            execution_mode,
            permission_level,
            workspace_live_sync_mode,
            worktree_id,
            worktree_placement,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing create_leased_agent_from_base_directory operation signature and explicit context arguments"
    )]
    fn create_leased_agent_from_base_directory_with_service_tier(
        &mut self,
        base_directory: &Path,
        lease_id: &str,
        provider: &str,
        account_profile: &str,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
        execution_mode: Option<crate::provider::AgentExecutionMode>,
        permission_level: Option<crate::provider::AgentPermissionLevel>,
        workspace_live_sync_mode: Option<crate::config::WorkspaceLiveSyncMode>,
        worktree_id: Option<String>,
        worktree_placement: Option<GitWorktreePlacement>,
    ) -> Result<LeasedAgent, DaemonError> {
        let lease = self
            .app
            .execution_leases
            .get(lease_id)
            .cloned()
            .ok_or_else(|| DaemonError::ExecutionLeaseNotFound {
                lease_id: lease_id.to_string(),
            })?;
        let adapter_key = crate::provider::adapter_key_for_provider(provider);
        if self.app.providers.registry().resolve(adapter_key).is_none() {
            return Err(DaemonError::ProviderAdapterNotFound {
                adapter_key: adapter_key.to_string(),
            });
        }
        self.ensure_leased_provider_capacity(provider, None)?;
        // Resolve the source before Git adds the new checkout to every sibling's worktree list.
        let source_checkout = if worktree_placement.is_some() {
            base_directory.to_string_lossy().into_owned()
        } else {
            worktree_id
                .clone()
                .unwrap_or_else(|| base_directory.display().to_string())
        };
        let source_project = self
            .app
            .sessions
            .environment_project_for_checkout(&lease.owner_user_id, &source_checkout)?;
        let mut checkout = None;
        let worktree = if let Some(placement) = worktree_placement {
            let prepared = crate::git_worktree_placement::prepare_git_worktree_checked(
                &placement,
                base_directory,
                worktree_id.as_deref(),
                "create remote git worktree",
                |_| Ok(()),
            )?;
            let worktree = prepared.path.clone();
            checkout = Some(prepared);
            let copied = crate::project_environment::ProjectEnvironmentStore::new(
                &self.app.config().private_runtime_state_root(),
            )
            .copy_files_into_worktree(
                &self.app.sessions,
                base_directory,
                Path::new(&worktree),
            );
            if let Err(error) = copied {
                return Err(self.discard_refused_checkout(checkout.as_ref(), error));
            }
            worktree
        } else {
            match worktree_id {
                Some(worktree) => worktree,
                None => base_directory.display().to_string(),
            }
        };
        let created_worktree_id = checkout.as_ref().map(|checkout| checkout.path.clone());
        let created = self.register_leased_agent(
            &lease,
            lease_id,
            &worktree,
            created_worktree_id,
            source_project.as_ref(),
            provider,
            account_profile,
            model,
            effort,
            service_tier,
            execution_mode,
            permission_level,
            workspace_live_sync_mode,
        );
        created.map_err(|error| self.discard_refused_checkout(checkout.as_ref(), error))
    }

    /// A refused leased spawn removes the checkout it made on this worker, unless a backing agent
    /// was already registered in it. A checkout that stays is named in the refusal.
    fn discard_refused_checkout(
        &self,
        checkout: Option<&crate::git_worktree_placement::PreparedWorktree>,
        error: DaemonError,
    ) -> DaemonError {
        let leftover = checkout
            .and_then(|checkout| {
                checkout.discard_unless_used(
                    &self.app.agents.list_agents(),
                    "create remote git worktree",
                )
            })
            .into_iter()
            .collect();
        crate::git_worktree_placement::with_leftover(error, leftover)
    }

    /// When this worker booted with an unidentified unreadable move record, a missing leased
    /// agent that existed here before boot may belong to that damaged move target. Tell home to
    /// keep the message waiting rather than reporting `LeasedAgentNotFound` and triggering a
    /// binding refresh.
    pub fn move_recovery_wait_for_missing_leased_agent(
        &self,
        leased_agent_id: &str,
    ) -> Option<String> {
        if self.app.leased_agents.contains_key(leased_agent_id)
            || !self.app.agent_moves.has_unidentified_damage()
        {
            return None;
        }
        match self.retained_leased_agent_binding(leased_agent_id) {
            Ok(Some(_)) | Err(_) => Some(crate::agent_move::AgentMoveStore::remote_pause_notice(
                self.app.config.machine_name().as_deref(),
            )),
            Ok(None) => None,
        }
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "The leased agent is built from the lease, its folder and the requested profile"
    )]
    fn register_leased_agent(
        &mut self,
        lease: &ExecutionLease,
        lease_id: &str,
        worktree: &str,
        created_worktree_id: Option<String>,
        source_project: Option<&crate::session::RuntimeProject>,
        provider: &str,
        account_profile: &str,
        model: Option<String>,
        effort: Option<String>,
        service_tier: Option<String>,
        execution_mode: Option<crate::provider::AgentExecutionMode>,
        permission_level: Option<crate::provider::AgentPermissionLevel>,
        workspace_live_sync_mode: Option<crate::config::WorkspaceLiveSyncMode>,
    ) -> Result<LeasedAgent, DaemonError> {
        self.app.agent_moves.require_remote_lease_admission(
            &lease.home_kernel_id,
            &lease.home_session_id,
            &lease.home_agent_id,
        )?;
        let worktree_path = Path::new(worktree);
        if !worktree_path.exists() {
            return Err(DaemonError::LocalTransport {
                operation: "resolve leased agent working directory",
                message: format!("remote working directory `{worktree}` does not exist"),
            });
        }
        if !worktree_path.is_dir() {
            return Err(DaemonError::LocalTransport {
                operation: "resolve leased agent working directory",
                message: format!("remote working directory `{worktree}` is not a directory"),
            });
        }
        let workspace_id = format!("remote-lease:{}", lease.home_session_id);
        let existing_session = self
            .app
            .leased_agents
            .values()
            .filter(|agent| {
                self.app
                    .execution_leases
                    .get(&agent.lease_id)
                    .is_some_and(|existing_lease| {
                        existing_lease.home_session_id == lease.home_session_id
                    })
            })
            .filter_map(|agent| {
                self.app
                    .sessions
                    .get_session(&agent.backing_session_id)
                    .ok()
            })
            .find(|session| {
                session.workspace_id() == workspace_id
                    && session.worktree_id() == worktree
                    && session.owner_user_id() == lease.owner_user_id
                    && match source_project {
                        Some(project) => session.project_id() == project.id(),
                        None => session.project().is_hidden_scope(),
                    }
            });
        let session = match existing_session {
            Some(session) => {
                if let Some(mode) = workspace_live_sync_mode {
                    if session.workspace_live_sync_mode() != Some(mode) {
                        self.app
                            .sessions
                            .write()
                            .set_workspace_live_sync_mode(session.id(), mode)?
                    } else {
                        session
                    }
                } else {
                    session
                }
            }
            None => {
                let mut request = CreateSessionRequest::new(workspace_id.clone(), worktree)
                    .with_hidden(true)
                    .with_owner_user_id(lease.owner_user_id.clone());
                if let Some(project) = source_project {
                    request = request.with_project_selection(
                        crate::session::SessionProjectSelection::Existing {
                            project_id: project.id().to_string(),
                        },
                    );
                }
                if let Some(mode) = workspace_live_sync_mode {
                    request = request.with_workspace_live_sync_mode(mode);
                }
                self.app.sessions.create_ephemeral_session(request)?
            }
        };
        let session_store = self.app.session_state_store();
        let attachment = {
            let mut sessions = session_store.write();
            self.app.attachments.attach(
                &mut sessions,
                AttachRequest::for_user(
                    session.id(),
                    format!("leased-agent:{}", lease.home_agent_id),
                    ClientCapabilityLevel::MessageTransport,
                    lease.owner_user_id.clone(),
                ),
            )?
        };
        let mut backing_agent = {
            let mut sessions = session_store.write();
            let mut request = CreateAgentRequest::new(session.id(), provider)
                .with_owner_user_id(lease.owner_user_id.clone())
                .with_account_profile(account_profile.to_string())
                .with_worktree(session.worktree_id());
            request.model = model.clone();
            request.effort = effort.clone();
            request.service_tier = service_tier.clone();
            if let Some(execution_mode) = execution_mode {
                request = request.with_execution_mode_override(execution_mode);
            }
            if let Some(permission_level) = permission_level {
                request = request.with_permission_level_override(permission_level);
            }
            self.app.agents.create_agent(request, &mut sessions)?
        };
        if lease.home_agent_metaagent {
            backing_agent = self
                .app
                .agents_mut()
                .activate_agent_meta_mode(backing_agent.id(), None)?;
        }
        let agent_id = loop {
            self.app.next_leased_agent_number = self.app.next_leased_agent_number.wrapping_add(1);
            let candidate = format!(
                "leased-agent-{:016x}",
                crate::session::unix_epoch_ms() ^ self.app.next_leased_agent_number.rotate_left(13)
            );
            if !self.app.leased_agents.contains_key(&candidate)
                && !self
                    .app
                    .completed_leased_agent_deletions
                    .iter()
                    .any(|id| id == &candidate)
            {
                break candidate;
            }
        };
        let mut agent = LeasedAgent::new(
            agent_id.clone(),
            lease_id.to_string(),
            lease.home_agent_id.clone(),
            provider.to_string(),
            account_profile.to_string(),
            model,
            effort,
            execution_mode,
            permission_level,
            session.id().to_string(),
            backing_agent.id().to_string(),
            attachment.id().to_string(),
        );
        agent.service_tier = service_tier;
        agent.created_worktree_id = created_worktree_id;
        let caller = self.app.execution_lease_callers.get(lease_id).cloned();
        if let Some(caller) = caller.as_ref() {
            self.app
                .leased_agent_callers
                .insert(agent.id.clone(), caller.clone());
        }
        self.app.agent_moves.note_fresh_leased_agent(&agent.id);
        self.app.leased_agents.insert(agent_id, agent.clone());
        self.retain_leased_agent_binding(
            &agent.id,
            &finished_turn_recovery::RetainedLeasedAgentBinding {
                execution_lease_id: lease_id.to_string(),
                home_kernel_id: lease.home_kernel_id.clone(),
                home_session_id: lease.home_session_id.clone(),
                home_agent_id: lease.home_agent_id.clone(),
                backing_session_id: agent.backing_session_id.clone(),
                backing_agent_id: agent.backing_agent_id.clone(),
                provider: agent.provider.clone(),
            },
        )?;
        let notice_floor = self
            .app
            .operational_history_store()
            .latest_session_committed_sequence(&agent.backing_session_id)?;
        if notice_floor > 0 {
            self.projection_delivery(&agent.id)
                .set_notice_floor_committed_sequence(notice_floor);
            self.persist_projection_delivery(&agent.id);
        }
        if let Some(caller) = caller {
            self.retain_leased_agent_caller(
                &agent.id,
                &caller_binding::RetainedLeasedAgentCaller {
                    execution_lease_id: lease_id.to_string(),
                    caller,
                },
            )?;
        }
        // The hidden backing session stays out of lists but is a real session: health checks
        // the backing agent against the session projection.
        crate::app::KernelSessionReadService::new(&*self.app).session_snapshot(session.id())?;
        Ok(agent)
    }

    /// The backing agent's id while its turn runs.
    pub fn backing_agent_running_turn(
        &mut self,
        leased_agent_id: &str,
    ) -> Result<Option<String>, DaemonError> {
        let leased = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        Ok(self
            .app
            .prompt_owner_active_prompt_for_agent(
                &leased.backing_session_id,
                &leased.backing_agent_id,
            )?
            .map(|_| leased.backing_agent_id))
    }

    pub fn destroy_leased_agent(&mut self, leased_agent_id: &str) -> Result<(), DaemonError> {
        self.destroy_leased_agent_inner(leased_agent_id, false)
    }

    fn destroy_leased_agent_inner(
        &mut self,
        leased_agent_id: &str,
        expired: bool,
    ) -> Result<(), DaemonError> {
        let Some(agent) = self.app.leased_agents.get(leased_agent_id).cloned() else {
            return if self
                .app
                .completed_leased_agent_deletions
                .iter()
                .any(|id| id == leased_agent_id)
            {
                Ok(())
            } else {
                Err(DaemonError::LeasedAgentNotFound {
                    leased_agent_id: leased_agent_id.to_string(),
                })
            };
        };
        let backing_session_still_used = self.app.leased_agents.values().any(|candidate| {
            candidate.id != leased_agent_id
                && candidate.backing_session_id == agent.backing_session_id
        });
        if expired {
            self.app.agent_moves.expire_backing(leased_agent_id)?;
        } else {
            self.app.agent_moves.retire_backing(leased_agent_id)?;
        }
        let mut phase = self
            .app
            .leased_agent_cleanup_phases
            .get(leased_agent_id)
            .copied()
            .unwrap_or(LeasedAgentCleanupPhase::Provider);
        loop {
            #[cfg(any(test, feature = "test-support"))]
            if self.app.leased_agent_cleanup_failures.get(leased_agent_id) == Some(&phase) {
                self.app
                    .leased_agent_cleanup_failures
                    .remove(leased_agent_id);
                return Err(leased_agent_cleanup_error(
                    leased_agent_id,
                    DaemonError::LocalTransport {
                        operation: phase.operation(),
                        message: "injected cleanup failure".to_string(),
                    },
                ));
            }
            let result = match phase {
                LeasedAgentCleanupPhase::Provider => (|| {
                    let provider_runs = self
                        .app
                        .providers
                        .list_runs()
                        .into_iter()
                        .filter(|run| {
                            run.session_id() == agent.backing_session_id
                                && run.agent_instance_id() == Some(agent.backing_agent_id.as_str())
                        })
                        .collect::<Vec<_>>();
                    for provider_run in provider_runs {
                        let run_id = provider_run.id().to_string();
                        let outcome = self.app.providers.terminate_run_provider_only(
                            provider_run.session_id(),
                            provider_run.id(),
                        )?;
                        self.app
                            .update_provider_run_projection(outcome.run().clone());
                        #[cfg(any(test, feature = "test-support"))]
                        if self
                            .app
                            .leased_agent_provider_cleanup_failures
                            .get(leased_agent_id)
                            == Some(&ProviderCleanupFailurePoint::ActivePointer)
                        {
                            self.app
                                .leased_agent_provider_cleanup_failures
                                .remove(leased_agent_id);
                            return Err(DaemonError::LocalTransport {
                                operation: "leased_agent.cleanup.provider.active_pointer",
                                message: "injected provider cleanup failure".to_string(),
                            });
                        }
                        crate::app::provider_liveness::clear_active_provider_run_session_pointer(
                            self.app,
                            outcome.run().session_id(),
                            outcome.run().id(),
                        )?;
                        #[cfg(any(test, feature = "test-support"))]
                        if self
                            .app
                            .leased_agent_provider_cleanup_failures
                            .get(leased_agent_id)
                            == Some(&ProviderCleanupFailurePoint::ProcessRemoval)
                        {
                            self.app
                                .leased_agent_provider_cleanup_failures
                                .remove(leased_agent_id);
                            return Err(DaemonError::LocalTransport {
                                operation: "leased_agent.cleanup.provider.process_removal",
                                message: "injected provider cleanup failure".to_string(),
                            });
                        }
                        crate::app::provider_runtime::ProviderProcessTracker::new(self.app)
                            .remove_run(&run_id)?;
                    }
                    // The run a hot reload handed over to the lease goes with it, and the process
                    // the lease held ends by the pid the handover recorded. A stop that fails keeps
                    // the cleanup in this phase: the home's retry stops it again.
                    #[cfg(unix)]
                    crate::hot_reload::release_leased_run(
                        &agent.backing_session_id,
                        &agent.backing_agent_id,
                    )
                    .map_err(|error| DaemonError::LocalTransport {
                        operation: "leased_agent.cleanup.provider.handed_over_stop",
                        message: error.to_string(),
                    })?;
                    Ok::<_, DaemonError>(())
                })(),
                LeasedAgentCleanupPhase::Attachment => {
                    let session_store = self.app.session_state_store();
                    let mut sessions = session_store.write();
                    self.app
                        .attachments
                        .detach(&mut sessions, &agent.backing_attachment_id)
                        .map(|_| ())
                }
                LeasedAgentCleanupPhase::Agent => {
                    let session_store = self.app.session_state_store();
                    let mut sessions = session_store.write();
                    let result = self
                        .app
                        .agents
                        .destroy_agent(&agent.backing_agent_id, &mut sessions);
                    drop(sessions);
                    result.map(|_| ())
                }
                LeasedAgentCleanupPhase::BackingSessionEnd => {
                    if backing_session_still_used {
                        Ok(())
                    } else {
                        self.app
                            .sessions
                            .end_session(&agent.backing_session_id)
                            .map(|_| ())
                    }
                }
                LeasedAgentCleanupPhase::BackingTerminals => {
                    // Terminals live beside the session, not in it. They are
                    // swept only once the Room has ended: an open that raced
                    // the cleanup then sees the end and removes its own shell.
                    if !backing_session_still_used {
                        self.app.room_terminals.end_scope(&agent.backing_session_id);
                    }
                    Ok(())
                }
                LeasedAgentCleanupPhase::BackingSessionDelete => (|| {
                    self.app
                        .operational_history_store()
                        .delete_leased_projection_state(
                            &agent.backing_session_id,
                            &agent.backing_agent_id,
                        )?;
                    if backing_session_still_used {
                        Ok(())
                    } else {
                        self.app
                            .sessions
                            .delete_session(&agent.backing_session_id)
                            .map(|_| ())
                    }
                })(),
            };
            result.map_err(|error| leased_agent_cleanup_error(leased_agent_id, error))?;
            let Some(next) = phase.next() else {
                break;
            };
            phase = next;
            self.app
                .leased_agent_cleanup_phases
                .insert(leased_agent_id.to_string(), phase);
        }
        let _ = self.reject_queued_leased_prompt_steers_for_agent(leased_agent_id);
        self.app.leased_agent_cleanup_phases.remove(leased_agent_id);
        self.app.leased_agents.remove(leased_agent_id);
        self.app
            .leased_projection_deliveries
            .remove(leased_agent_id);
        let _ = self
            .app
            .operational_history_store()
            .delete_leased_projection_delivery(leased_agent_id);
        let _ = self.retire_leased_agent_binding(leased_agent_id);
        self.app
            .leased_workflow_turns
            .retain(|_, binding| binding.leased_agent_id != leased_agent_id);
        if let Some(caller) = self.app.leased_agent_callers.remove(leased_agent_id) {
            self.app
                .completed_leased_agent_callers
                .insert(leased_agent_id.to_string(), caller);
        }
        if let Some(evicted) = remember_completed_cleanup(
            &mut self.app.completed_leased_agent_deletions,
            leased_agent_id,
        ) {
            self.app.completed_leased_agent_callers.remove(&evicted);
        }
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn inject_next_leased_agent_cleanup_failure(
        &mut self,
        leased_agent_id: &str,
        phase: LeasedAgentCleanupPhase,
    ) {
        self.app
            .leased_agent_cleanup_failures
            .insert(leased_agent_id.to_string(), phase);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn inject_next_leased_agent_provider_cleanup_failure(
        &mut self,
        leased_agent_id: &str,
        point: ProviderCleanupFailurePoint,
    ) {
        self.app
            .leased_agent_provider_cleanup_failures
            .insert(leased_agent_id.to_string(), point);
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn destroy_leased_agent_for_caller(
        &mut self,
        leased_agent_id: &str,
        caller: &LeaseCallerBinding,
    ) -> Result<(), DaemonError> {
        self.authorize_leased_agent_caller(leased_agent_id, caller)?;
        self.destroy_leased_agent(leased_agent_id)
    }

    pub fn leased_project_target(
        &self,
        leased_agent_id: &str,
        home_session_id: &str,
        home_agent_id: &str,
        workspace_id: Option<&str>,
    ) -> Result<LeasedProjectEnvironmentSetupTarget, DaemonError> {
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        let lease = self
            .app
            .execution_leases
            .get(&leased_agent.lease_id)
            .cloned()
            .ok_or_else(|| DaemonError::ExecutionLeaseNotFound {
                lease_id: leased_agent.lease_id.clone(),
            })?;
        if lease.home_session_id != home_session_id
            || lease.home_agent_id != home_agent_id
            || leased_agent.home_agent_id != home_agent_id
        {
            return Err(DaemonError::LocalTransport {
                operation: "prepare leased project environment setup",
                message: "home setup identity does not match the leased agent binding".to_string(),
            });
        }
        if lease.worker_kernel_id != self.app.config.daemon_id
            || lease.machine_id != self.app.config.host_machine_id
        {
            return Err(DaemonError::LocalTransport {
                operation: "prepare leased project environment setup",
                message: "leased agent worker identity does not match this kernel".to_string(),
            });
        }
        let backing_session = self
            .app
            .sessions
            .get_session(&leased_agent.backing_session_id)?;
        if backing_session.owner_user_id() != lease.owner_user_id {
            return Err(DaemonError::LocalTransport {
                operation: "prepare leased project environment setup",
                message: "leased backing session owner does not match the lease owner".to_string(),
            });
        }
        let backing_agent = self.app.agents.get_agent(&leased_agent.backing_agent_id)?;
        if backing_agent.session_id() != backing_session.id()
            || backing_agent.owner_user_id() != lease.owner_user_id
        {
            return Err(DaemonError::LocalTransport {
                operation: "prepare leased project environment setup",
                message: "leased backing agent identity does not match its worker session"
                    .to_string(),
            });
        }
        let actual_workspace = backing_agent
            .worktree_id()
            .unwrap_or_else(|| backing_session.worktree_id())
            .to_string();
        if let Some(workspace_id) = workspace_id {
            if workspace_id != actual_workspace {
                return Err(DaemonError::LocalTransport {
                    operation: "prepare leased project environment setup",
                    message: "home setup workspace does not match the worker backing worktree"
                        .to_string(),
                });
            }
        }
        Ok(LeasedProjectEnvironmentSetupTarget {
            owner_user_id: lease.owner_user_id,
            home_session_id: home_session_id.to_string(),
            home_agent_id: home_agent_id.to_string(),
            backing_session_id: leased_agent.backing_session_id,
            backing_agent_id: leased_agent.backing_agent_id,
            workspace_id: actual_workspace,
        })
    }

    pub fn is_leased_workflow_backing_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        backing_prompt_id: &str,
    ) -> bool {
        self.app.leased_workflow_turns.values().any(|binding| {
            binding.backing_prompt_id == backing_prompt_id
                && self
                    .app
                    .leased_agents
                    .get(&binding.leased_agent_id)
                    .is_some_and(|agent| {
                        agent.backing_session_id == session_id && agent.backing_agent_id == agent_id
                    })
        })
    }

    /// `backing_prompt_created_at_ms` names the turn that now works: stopping and completing it
    /// compare the same time of the active prompt, which keeps the time it was queued.
    pub fn activate_leased_workflow_prompt(
        &mut self,
        backing_prompt_id: &str,
        backing_prompt_created_at_ms: u64,
        provider_run_id: &str,
    ) {
        // The backing queue is keyed by the worker prompt id, and the binding
        // registry uses that same id as its collision-free identity. Resolve by
        // the value as a defensive measure so persisted/older state remains
        // promotable if its map key was generated by an earlier version.
        let Some(binding_key) = self
            .app
            .leased_workflow_turns
            .iter()
            .find(|(_, binding)| binding.backing_prompt_id == backing_prompt_id)
            .map(|(key, _)| key.clone())
        else {
            return;
        };
        let Some(binding) = self.app.leased_workflow_turns.get(&binding_key).cloned() else {
            return;
        };
        if let Some(agent) = self.app.leased_agents.get_mut(&binding.leased_agent_id) {
            if agent.active_home_prompt_id.as_deref() != Some(binding.home_prompt_id.as_str()) {
                agent.applied_home_steer_ids.clear();
                agent.replayable_completion = None;
            }
            agent.active_home_prompt_id = Some(binding.home_prompt_id.clone());
            agent.active_home_prompt_started_at_ms = Some(backing_prompt_created_at_ms);
            agent.active_home_prompt_promoted_at_ms = Some(crate::session::unix_epoch_ms());
        }
        if let Some(binding) = self.app.leased_workflow_turns.get_mut(&binding_key) {
            binding.provider_run_id = provider_run_id.to_string();
        }
    }

    pub fn update_leased_agent_config(
        &mut self,
        leased_agent_id: &str,
        execution_mode: crate::provider::AgentExecutionMode,
        permission_level: crate::provider::AgentPermissionLevel,
    ) -> Result<LeasedAgent, DaemonError> {
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        let active_turn = self
            .app
            .prompt_owner_active_prompt_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )?
            .is_some();

        let config_changed = leased_agent.execution_mode != Some(execution_mode)
            || leased_agent.permission_level != Some(permission_level);
        if config_changed {
            if let Some(run) = self.app.providers.get_run_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            ) {
                match run.state() {
                    // A running turn keeps its process: the limit moves in place, or the
                    // step-boundary swap or the next dispatch replaces the process.
                    ProviderRunState::Starting
                    | ProviderRunState::Running
                    | ProviderRunState::Parked
                        if active_turn =>
                    {
                        if self
                            .app
                            .providers
                            .adapter_supports_turn_scoped_execution_config(run.adapter_key())
                        {
                            let updated = self.app.providers.update_run_execution_config(
                                run.id(),
                                execution_mode,
                                permission_level,
                            )?;
                            self.app.update_provider_run_projection(updated);
                        }
                    }
                    ProviderRunState::Starting
                    | ProviderRunState::Running
                    | ProviderRunState::Parked => {
                        let run_id = run.id().to_string();
                        let _ = crate::app::provider_runtime::ProviderProcessTracker::new(self.app)
                            .remove_run(&run_id);
                        if let Ok(outcome) = self
                            .app
                            .providers
                            .terminate_run_provider_only(run.session_id(), run.id())
                        {
                            let _ = self
                                .app
                                .sessions
                                .set_active_provider_run(outcome.run().session_id(), None);
                            self.app.update_provider_run_projection(outcome.into_run());
                        }
                    }
                    ProviderRunState::Ended => {
                        self.app.providers.clear_runtime(run.id());
                    }
                }
            }
        }

        let _ = self.app.agents.update_agent_config(
            &leased_agent.backing_agent_id,
            Some(Some(execution_mode)),
            Some(Some(permission_level)),
            None,
            None,
        )?;
        let updated = self
            .app
            .leased_agents
            .get_mut(leased_agent_id)
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        updated.execution_mode = Some(execution_mode);
        updated.permission_level = Some(permission_level);
        Ok(updated.clone())
    }

    pub fn update_leased_agent_meta_mode(
        &mut self,
        leased_agent_id: &str,
        active: bool,
    ) -> Result<LeasedAgent, DaemonError> {
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        let backing_agent = self.app.agents.get_agent(&leased_agent.backing_agent_id)?;
        if self
            .app
            .prompt_owner_active_prompt_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )?
            .is_some()
        {
            return Err(DaemonError::LocalTransport {
                operation: "update leased agent meta mode",
                message: format!(
                    "leased agent `{leased_agent_id}` has an active turn; update meta mode after it finishes"
                ),
            });
        }

        let changed = backing_agent.is_metaagent() != active;
        if changed {
            if active {
                self.app
                    .agents_mut()
                    .activate_agent_meta_mode(&leased_agent.backing_agent_id, None)?;
            } else {
                self.app
                    .agents_mut()
                    .deactivate_agent_meta_mode(&leased_agent.backing_agent_id)?;
            }
            self.terminate_backing_provider_runtime(&leased_agent);
        }

        Ok(leased_agent)
    }

    pub fn update_leased_agent_remote_extension_manifest(
        &mut self,
        leased_agent_id: &str,
        remote_extension_manifest: crate::extension::RemoteExtensionManifest,
    ) -> Result<(), DaemonError> {
        let leased_agent = self
            .app
            .leased_agents
            .get(leased_agent_id)
            .cloned()
            .ok_or_else(|| DaemonError::LeasedAgentNotFound {
                leased_agent_id: leased_agent_id.to_string(),
            })?;
        if let Some(run) = self.app.providers.get_run_for_agent(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        ) {
            let updated = self
                .app
                .providers
                .update_run_remote_extension_manifest(run.id(), remote_extension_manifest)?;
            self.app.update_provider_run_projection(updated);
        }
        Ok(())
    }

    fn terminate_backing_provider_runtime(&mut self, leased_agent: &LeasedAgent) {
        let Some(run) = self.app.providers.get_run_for_agent(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
        ) else {
            return;
        };
        match run.state() {
            ProviderRunState::Starting | ProviderRunState::Running | ProviderRunState::Parked => {
                let run_id = run.id().to_string();
                let _ = crate::app::provider_runtime::ProviderProcessTracker::new(self.app)
                    .remove_run(&run_id);
                if let Ok(outcome) = self
                    .app
                    .providers
                    .terminate_run_provider_only(run.session_id(), run.id())
                {
                    let _ = self
                        .app
                        .sessions
                        .set_active_provider_run(outcome.run().session_id(), None);
                    self.app.update_provider_run_projection(outcome.into_run());
                }
            }
            ProviderRunState::Ended => {
                self.app.providers.clear_runtime(run.id());
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn forget_live_leases_for_test(&mut self) {
        // Simulate loss of volatile leases while durable caller receipts survive.
        self.app.execution_leases.clear();
        self.app.leased_agents.clear();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn execution_lease_count(&self) -> usize {
        self.app.execution_leases.len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn leased_agent_count(&self) -> usize {
        self.app.leased_agents.len()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn leased_agent_working_directories(&self) -> Vec<String> {
        self.app
            .leased_agents
            .values()
            .filter_map(|agent| {
                self.app
                    .sessions
                    .get_session(&agent.backing_session_id)
                    .ok()
            })
            .map(|session| session.worktree_id().to_string())
            .collect()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn leased_agent_snapshot_for_test(&self, leased_agent_id: &str) -> Option<LeasedAgent> {
        self.app.leased_agents.get(leased_agent_id).cloned()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn leased_workflow_turn_binding_for_test(
        &self,
        home_prompt_id: &str,
    ) -> Option<(String, String)> {
        self.app
            .leased_workflow_turns
            .values()
            .find(|binding| binding.home_prompt_id == home_prompt_id)
            .map(|binding| {
                (
                    binding.backing_prompt_id.clone(),
                    binding.provider_run_id.clone(),
                )
            })
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn has_leased_workflow_turn_binding_for_test(&self, home_prompt_id: &str) -> bool {
        self.app
            .leased_workflow_turns
            .values()
            .any(|binding| binding.home_prompt_id == home_prompt_id)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn leased_workflow_turn_binding_count_for_test(&self, home_prompt_id: &str) -> usize {
        self.app
            .leased_workflow_turns
            .values()
            .filter(|binding| binding.home_prompt_id == home_prompt_id)
            .count()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_execution_lease_home_kernel_for_test(
        &mut self,
        lease_id: &str,
        home_kernel_id: &str,
    ) {
        self.app
            .execution_leases
            .get_mut(lease_id)
            .expect("fixture lease should exist")
            .home_kernel_id = home_kernel_id.to_string();
        self.app
            .execution_lease_callers
            .get_mut(lease_id)
            .expect("fixture lease caller should exist")
            .home_kernel_id = home_kernel_id.to_string();
        for (id, agent) in self.app.leased_agents.iter() {
            if agent.lease_id == lease_id {
                self.app
                    .leased_agent_callers
                    .get_mut(id)
                    .expect("fixture leased caller should exist")
                    .home_kernel_id = home_kernel_id.to_string();
            }
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn clear_active_home_prompt_projection_for_test(&mut self, leased_agent_id: &str) {
        if let Some(agent) = self.app.leased_agents.get_mut(leased_agent_id) {
            agent.active_home_prompt_id = None;
            agent.active_home_prompt_started_at_ms = None;
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_leased_agent_provider_for_test(&mut self, leased_agent_id: &str, provider: &str) {
        if let Some(agent) = self.app.leased_agents.get_mut(leased_agent_id) {
            agent.provider = provider.to_string();
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn push_projected_output_history_key_for_test(
        &mut self,
        leased_agent_id: &str,
        key: String,
    ) {
        if let Some(agent) = self.app.leased_agents.get_mut(leased_agent_id) {
            agent.projected_output_history_keys.push(key);
        }
    }
}
