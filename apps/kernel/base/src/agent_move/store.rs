//! Move journals are private kernel state, independent of periodic Room snapshots.
use super::*;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::error::DaemonError;
use sha2::{Digest, Sha256};

mod recovery;
use recovery::Affected;

#[derive(Default)]
pub struct MoveRecords {
    pub homes: BTreeMap<String, HomeMoveOperation>,
    pub sources: BTreeMap<String, MoveSource>,
    pub targets: BTreeMap<String, MoveTarget>,
}

#[derive(Default)]
enum PreBootRemoteAgents {
    #[default]
    NotNeeded,
    Known(HashSet<(String, String, String)>),
    Unavailable,
}

#[derive(Clone)]
pub struct AgentMoveStore {
    root: PathBuf,
    affected: Arc<Affected>,
    // Only the ID allocator can prove an agent did not exist before this boot.
    fresh_agents: Option<Arc<Mutex<HashSet<String>>>>,
    // Pre-boot remote home-agent identities recorded on this worker before an
    // unidentified damaged move record; prevents lease refresh from treating a
    // moved/existing remote agent as fresh.
    pre_boot_remote_agents: Arc<Mutex<PreBootRemoteAgents>>,
    pause_notices_shown: Arc<Mutex<BTreeMap<String, String>>>,
    records: Arc<Mutex<MoveRecords>>,
    operations: Arc<Mutex<BTreeMap<String, std::sync::Weak<tokio::sync::Mutex<()>>>>>,
    status_generations: Arc<Mutex<BTreeMap<String, u64>>>,
    next_status_generation: Arc<std::sync::atomic::AtomicU64>,
    pub waiting: super::waiting::WaitingMoves,
    #[cfg(any(test, feature = "test-support"))]
    activation_pause: Arc<ActivationPauseForTest>,
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct ActivationPauseForTest {
    armed: std::sync::atomic::AtomicBool,
    entered: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}

impl AgentMoveStore {
    pub fn open(root: PathBuf) -> Self {
        let (records, affected, fresh_agents) = match Self::read_records(&root) {
            Ok((records, affected)) => {
                if !affected.is_empty() {
                    Self::report_startup_problem(Self::PAUSED, &error("Damaged local move record"));
                }
                (records, affected, None)
            }
            Err(cause) => {
                Self::report_startup_problem(Self::REPAIR, &cause);
                (
                    MoveRecords::default(),
                    Affected::default(),
                    Some(Arc::default()),
                )
            }
        };
        let store = Self {
            root,
            affected: Arc::new(affected),
            fresh_agents,
            pre_boot_remote_agents: Arc::new(Mutex::new(PreBootRemoteAgents::NotNeeded)),
            pause_notices_shown: Default::default(),
            records: Arc::new(Mutex::new(records)),
            operations: Default::default(),
            status_generations: Default::default(),
            next_status_generation: Arc::new(std::sync::atomic::AtomicU64::new(1)),
            waiting: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            activation_pause: Arc::new(ActivationPauseForTest::default()),
        };
        if !store.affected.is_empty() || store.fresh_agents.is_some() {
            return store;
        }
        if let Err(cause) = store.clean_finished_archives() {
            Self::report_startup_problem(
                "A finished move archive could not be removed and will be checked again at the next start.",
                &cause,
            );
        }
        store
    }

    const REPAIR: &'static str =
        "Only new agents can work until you restore the unreadable move record and restart the kernel.";
    const PAUSED: &'static str =
        "Restore the unreadable move record and restart the kernel to resume the affected agents.";
    const REPAIR_HELD_NOTICE: &'static str =
        "This agent is paused because of an unreadable move record on this machine. Your message is kept and will run once it is fixed. Only new agents can work until you restore the unreadable move record and restart the kernel.";
    const PAUSED_HELD_NOTICE: &'static str =
        "This agent is paused because of an unreadable move record on this machine. Your message is kept and will run once you restore the unreadable move record and restart the kernel to resume the affected agents.";

    pub fn has_unidentified_damage(&self) -> bool {
        self.fresh_agents.is_some()
    }

    pub(crate) fn note_pre_boot_remote_agents(
        &self,
        agents: Result<HashSet<(String, String, String)>, ()>,
    ) {
        if self.fresh_agents.is_none() {
            return;
        }
        *self
            .pre_boot_remote_agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = match agents {
            Ok(known) => PreBootRemoteAgents::Known(known),
            Err(()) => PreBootRemoteAgents::Unavailable,
        };
    }

    pub fn remote_agent_paused(
        &self,
        home_kernel_id: &str,
        home_session_id: &str,
        home_agent_id: &str,
    ) -> bool {
        if self.affected.contains_agent(home_agent_id) {
            return true;
        }
        if self.fresh_agents.is_none() {
            return false;
        }
        match &*self
            .pre_boot_remote_agents
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            PreBootRemoteAgents::NotNeeded => false,
            PreBootRemoteAgents::Unavailable => true,
            PreBootRemoteAgents::Known(known) => known.contains(&(
                home_kernel_id.to_owned(),
                home_session_id.to_owned(),
                home_agent_id.to_owned(),
            )),
        }
    }

    pub fn require_remote_lease_admission(
        &self,
        home_kernel_id: &str,
        home_session_id: &str,
        home_agent_id: &str,
    ) -> Result<(), DaemonError> {
        if self.remote_agent_paused(home_kernel_id, home_session_id, home_agent_id) {
            return Err(error(if self.fresh_agents.is_some() {
                Self::REPAIR
            } else {
                Self::PAUSED
            }));
        }
        Ok(())
    }

    pub fn agent_pause_notice(&self, agent: &str) -> Option<&'static str> {
        if !self.agent_paused(agent) {
            return None;
        }
        Some(if self.fresh_agents.is_some() {
            Self::REPAIR_HELD_NOTICE
        } else {
            Self::PAUSED_HELD_NOTICE
        })
    }

    pub fn remote_pause_notice(machine: Option<&str>) -> String {
        let target = machine
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("the other machine");
        format!(
            "This agent is paused because of an unreadable move record on {target}. Your message is kept and will run once you restore the unreadable move record and restart the kernel there."
        )
    }

    pub fn is_move_recovery_wait(reason: &str) -> bool {
        reason.contains("unreadable move record")
    }

    pub fn note_pause_notice_shown(&self, prompt_id: &str, reason: &str) -> bool {
        let mut shown = self
            .pause_notices_shown
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if shown.get(prompt_id).map(String::as_str) == Some(reason) {
            return false;
        }
        if shown.len() >= 1024 {
            shown.clear();
        }
        shown.insert(prompt_id.to_owned(), reason.to_owned());
        true
    }

    fn report_startup_problem(message: &str, cause: &DaemonError) {
        crate::logging::warn_with_fields(
            "agent_move.open",
            message,
            serde_json::json!({"reason": cause.to_string()}),
        );
        // A closed diagnostic stream must not turn a warning into a failed start.
        let _ = writeln!(std::io::stderr().lock(), "{message}");
    }

    pub(crate) fn fresh_agent_ids(&self) -> Option<Arc<Mutex<HashSet<String>>>> {
        self.fresh_agents.clone()
    }

    pub(crate) fn note_fresh_leased_agent(&self, leased_agent_id: &str) {
        if let Some(fresh) = &self.fresh_agents {
            fresh
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(leased_agent_id.to_owned());
        }
    }

    fn is_fresh_agent(&self, id: &str) -> bool {
        self.fresh_agents.as_ref().is_some_and(|fresh| {
            fresh
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(id)
        })
    }

    pub fn agent_paused(&self, agent: &str) -> bool {
        self.affected.contains_agent(agent)
            || self.fresh_agents.as_ref().is_some_and(|ids| {
                !ids.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains(agent)
            })
    }

    pub fn require_move_agent(&self, agent: &str) -> Result<(), DaemonError> {
        self.require_move_journal()?;
        if self.affected.contains_agent(agent) {
            return Err(error(Self::PAUSED));
        }
        Ok(())
    }

    pub fn require_move_identity(&self, identity: &AgentMoveIdentity) -> Result<(), DaemonError> {
        self.require_move_agent(&identity.home_agent_id)?;
        self.require_operation(&identity.operation_id)
    }

    pub(super) fn require_operation(&self, operation: &str) -> Result<(), DaemonError> {
        self.require_move_journal()?;
        if self.affected.contains_operation(operation) {
            return Err(error(Self::PAUSED));
        }
        Ok(())
    }

    fn require_move_journal(&self) -> Result<(), DaemonError> {
        if self.fresh_agents.is_some() {
            return Err(error(
                "Restore the unreadable move record and restart the kernel before moving agents.",
            ));
        }
        Ok(())
    }

    fn clean_finished_archives(&self) -> Result<(), DaemonError> {
        let records = self.lock();
        // A crash can leave the archive after its terminal record was synced.
        let sources = records
            .sources
            .values()
            .filter(|source| source.retired || source.released)
            .map(|source| &source.identity.operation_id);
        let targets = records
            .targets
            .values()
            .filter(|target| target.active || target.retired)
            .map(|target| &target.capture.identity.operation_id);
        let mut failure = None;
        for operation in sources.chain(targets) {
            if let Err(cause) = self.remove_workspace_archive(operation) {
                failure.get_or_insert(cause);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    pub fn lock(&self) -> MutexGuard<'_, MoveRecords> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn record_path(&self, operation: &str, role: &str) -> PathBuf {
        Self::journal_path(&self.root, operation, role)
    }

    fn journal_path(root: &Path, operation: &str, role: &str) -> PathBuf {
        root.join(format!(
            "{:x}.{role}.json",
            Sha256::digest(operation.as_bytes())
        ))
    }

    pub fn artifact_root(&self, operation: &str) -> PathBuf {
        self.root
            .join(format!("{:x}", Sha256::digest(operation.as_bytes())))
    }

    pub fn home(&self, operation: &str) -> Option<HomeMoveOperation> {
        self.lock().homes.get(operation).cloned()
    }

    pub fn pending(&self) -> Vec<HomeMoveOperation> {
        self.lock()
            .homes
            .values()
            .filter(|operation| operation.phase.is_pending())
            .cloned()
            .collect()
    }

    pub fn cancelled(&self) -> Vec<HomeMoveOperation> {
        self.lock()
            .homes
            .values()
            .filter(|operation| matches!(operation.phase, HomeMovePhase::RolledBack { .. }))
            .cloned()
            .collect()
    }

    pub fn settled(&self) -> Vec<HomeMoveOperation> {
        let records = self.lock();
        let mut latest: BTreeMap<(&str, &str), &HomeMoveOperation> = BTreeMap::new();
        for operation in records.homes.values() {
            let key = (
                operation.identity.home_session_id.as_str(),
                operation.identity.home_agent_id.as_str(),
            );
            if latest
                .get(&key)
                .is_none_or(|previous| previous.identity.generation < operation.identity.generation)
            {
                latest.insert(key, operation);
            }
        }
        latest
            .into_values()
            .filter(|operation| !operation.phase.is_pending())
            .cloned()
            .collect()
    }

    pub fn for_agent(&self, session: &str, agent: &str) -> Option<HomeMoveOperation> {
        self.lock()
            .homes
            .values()
            .filter(|operation| {
                operation.identity.home_session_id == session
                    && operation.identity.home_agent_id == agent
            })
            .max_by_key(|operation| operation.identity.generation)
            .cloned()
    }

    pub fn save_home(
        &self,
        mut operation: HomeMoveOperation,
    ) -> Result<HomeMoveOperation, DaemonError> {
        self.require_move_identity(&operation.identity)?;
        let mut records = self.lock();
        if let Some(previous) = records.homes.get(&operation.identity.operation_id) {
            if previous.identity != operation.identity || previous.revision != operation.revision {
                return Err(error(
                    "Move generation changed; query the current operation before retrying",
                ));
            }
        } else if operation.revision != 0 {
            return Err(error(
                "Move journal is missing; repair kernel state before retrying",
            ));
        }
        operation.revision = operation
            .revision
            .checked_add(1)
            .ok_or_else(|| error("Move revision exhausted"))?;
        atomic_save(
            &self.record_path(&operation.identity.operation_id, "home"),
            &operation,
        )?;
        records
            .homes
            .insert(operation.identity.operation_id.clone(), operation.clone());
        drop(records);
        #[cfg(any(test, feature = "test-support"))]
        self.crash_at_boundary_for_test(&operation.phase);
        Ok(operation)
    }

    pub fn source(&self, operation: &str) -> Option<MoveSource> {
        self.lock().sources.get(operation).cloned()
    }

    pub fn save_source(&self, source: MoveSource) -> Result<(), DaemonError> {
        self.require_move_identity(&source.identity)?;
        self.require_move_agent(&source.agent_id)?;
        let mut records = self.lock();
        if records
            .sources
            .get(&source.identity.operation_id)
            .is_some_and(|old| {
                old.identity != source.identity
                    || old.session_id != source.session_id
                    || old.agent_id != source.agent_id
                    || (old.released && !source.released)
                    || (old.retired && !source.retired)
            })
        {
            return Err(error(
                "Move source identity changed; query the original operation",
            ));
        }
        atomic_save(
            &self.record_path(&source.identity.operation_id, "source"),
            &source,
        )?;
        #[cfg(any(test, feature = "test-support"))]
        let phase = if source.retired {
            "source:retired"
        } else if source.released {
            "source:released"
        } else if source.capture.is_some() {
            "source:captured"
        } else if source.stopped {
            "source:stopped"
        } else {
            "source:prepared"
        };
        let cleanup_operation =
            (source.retired || source.released).then(|| source.identity.operation_id.clone());
        records
            .sources
            .insert(source.identity.operation_id.clone(), source);
        drop(records);
        #[cfg(any(test, feature = "test-support"))]
        self.crash_at_named_boundary_for_test(phase);
        if let Some(operation) = cleanup_operation {
            self.remove_workspace_archive(&operation)?;
        }
        Ok(())
    }

    pub fn target(&self, operation: &str) -> Option<MoveTarget> {
        self.lock().targets.get(operation).cloned()
    }

    pub fn save_target(&self, target: MoveTarget) -> Result<(), DaemonError> {
        self.require_move_identity(&target.capture.identity)?;
        if let Some(agent) = &target.backing_agent_id {
            self.require_move_agent(agent)?;
        }
        let mut records = self.lock();
        if records
            .targets
            .get(&target.capture.identity.operation_id)
            .is_some_and(|old| {
                old.capture != target.capture
                    || old.destination_root != target.destination_root
                    || (old.retired && !target.retired)
                    || (old.active && !target.active)
                    || (old.composition.commit.is_some() && target.composition.commit.is_none())
            })
        {
            return Err(error(
                "Move target identity changed; query the original operation",
            ));
        }
        atomic_save(
            &self.record_path(&target.capture.identity.operation_id, "target"),
            &target,
        )?;
        #[cfg(any(test, feature = "test-support"))]
        let phase = if target.retired {
            "target:retired"
        } else if target.active {
            "target:active"
        } else if target.ready {
            "target:ready"
        } else if target.backing_agent_id.is_some() {
            "target:attached"
        } else if target.receipt.is_some() {
            "target:materialized"
        } else {
            "target:reserved"
        };
        let cleanup_operation =
            (target.active || target.retired).then(|| target.capture.identity.operation_id.clone());
        records
            .targets
            .insert(target.capture.identity.operation_id.clone(), target);
        drop(records);
        #[cfg(any(test, feature = "test-support"))]
        self.crash_at_named_boundary_for_test(phase);
        if let Some(operation) = cleanup_operation {
            self.remove_workspace_archive(&operation)?;
        }
        Ok(())
    }

    /// A Move that waits for the agent's turn already reserves the queue behind that turn.
    pub fn dispatch_fenced(&self, session: &str, agent: &str) -> bool {
        if self.agent_paused(agent) {
            return true;
        }
        if self
            .waiting
            .contains(&super::waiting::wait_key(session, agent))
        {
            return true;
        }
        let records = self.lock();
        records.homes.values().any(|operation| {
            operation.identity.home_session_id == session
                && operation.identity.home_agent_id == agent
                && operation.phase.is_pending()
        }) || records.sources.values().any(|source| {
            source.session_id == session
                && source.agent_id == agent
                && !source.retired
                && !source.released
        }) || records.targets.values().any(|target| {
            target.backing_session_id.as_deref() == Some(session)
                && target.backing_agent_id.as_deref() == Some(agent)
                && !target.active
                && !target.retired
        })
    }
}

pub fn atomic_save(path: &Path, value: &impl Serialize) -> Result<(), DaemonError> {
    let parent = path
        .parent()
        .ok_or_else(|| error("Move journal has no parent"))?;
    let temporary = parent.join(format!(".move-{:016x}.tmp", rand::random::<u64>()));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&temporary).map_err(|_| {
            error("Cannot create move journal; check free space and kernel state permissions")
        })?;
        serde_json::to_writer(&mut file, value).map_err(|_| error("Cannot encode move journal"))?;
        file.write_all(b"\n")
            .and_then(|_| file.sync_all())
            .map_err(|_| error("Cannot sync move journal; check free space"))?;
        fs::rename(&temporary, path)
            .map_err(|_| error("Cannot publish move journal; check kernel state permissions"))?;
        File::open(parent)
            .and_then(|file| file.sync_all())
            .map_err(|_| error("Cannot sync move journal directory"))
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

impl std::fmt::Debug for AgentMoveStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AgentMoveStore")
            .field("root", &self.root)
            .finish_non_exhaustive()
    }
}

impl AgentMoveStore {
    pub fn target_for_agent(&self, session: &str, agent: &str) -> Option<MoveTarget> {
        self.lock()
            .targets
            .values()
            .filter(|target| {
                !target.retired
                    && target.backing_session_id.as_deref() == Some(session)
                    && target.backing_agent_id.as_deref() == Some(agent)
            })
            .max_by_key(|target| target.capture.identity.generation)
            .cloned()
    }

    /// Looks up the Move target for a Return-to-local source preflight/capture, allowing a
    /// validated committed backing whose execution lease expired (`ready && active && lease_expired`)
    /// so retained native checkpoints stay reachable for Return without re-enabling execution admission.
    pub fn target_for_return_source(&self, session: &str, agent: &str) -> Option<MoveTarget> {
        self.lock()
            .targets
            .values()
            .filter(|target| {
                (!target.retired || (target.ready && target.active && target.lease_expired))
                    && target.backing_session_id.as_deref() == Some(session)
                    && target.backing_agent_id.as_deref() == Some(agent)
            })
            .max_by_key(|target| target.capture.identity.generation)
            .cloned()
    }

    pub fn prepares_return(
        &self,
        request: &crate::provider::LaunchProviderRequest,
        source: &crate::agent::RemoteAgentBinding,
        kernel: &str,
    ) -> bool {
        let (Some(operation), Some(agent)) = (
            request.agent_move_preparation.as_deref(),
            request.agent_id.as_deref(),
        ) else {
            return false;
        };
        let records = self.lock();
        let (Some(home), Some(target)) =
            (records.homes.get(operation), records.targets.get(operation))
        else {
            return false;
        };
        let HomeMovePhase::Bound {
            receipt,
            remote: None,
            ..
        } = &home.phase
        else {
            return false;
        };
        home.target_ref.is_none()
            && home.identity.home_kernel_id == kernel
            && home.identity.target_kernel_id == kernel
            && home.identity.source_kernel_id == source.worker_kernel_id
            && home.identity.home_session_id == request.session_id
            && home.identity.home_agent_id == agent
            && home.identity.owner_user_id == request.owner_user_id
            && home.source_remote.as_ref().is_some_and(|binding| {
                binding.worker_kernel_id == source.worker_kernel_id
                    && binding.execution_lease_id == source.execution_lease_id
                    && binding.leased_agent_id == source.leased_agent_id
            })
            && target.capture.identity == home.identity
            && !target.active
            && !target.retired
            && target.backing_session_id.as_deref() == Some(request.session_id.as_str())
            && target.backing_agent_id.as_deref() == Some(agent)
            && target.receipt.as_ref() == Some(receipt)
            && receipt.primary_path().ok() == request.working_directory.as_deref()
    }

    pub fn checkpoint_for_launch(
        &self,
        request: &crate::provider::LaunchProviderRequest,
    ) -> Result<Option<crate::provider::ProviderNativeCheckpoint>, DaemonError> {
        let Some(agent) = request.agent_id.as_deref() else {
            return Ok(None);
        };
        let Some(target) = self.target_for_agent(&request.session_id, agent) else {
            return Ok(None);
        };
        if request
            .resume_state
            .as_ref()
            .and_then(|state| state.required_native_session())
            .is_none()
        {
            return Ok(None);
        }
        self.native_checkpoint(&target.capture)
    }
}

impl AgentMoveStore {
    pub fn with_admission<T>(
        &self,
        session: &str,
        agent: Option<&str>,
        preparation: Option<&str>,
        action: impl FnOnce() -> Result<T, DaemonError>,
    ) -> Result<T, DaemonError> {
        if agent.is_some_and(|id| self.agent_paused(id)) {
            return Err(error(if self.fresh_agents.is_some() {
                Self::REPAIR
            } else {
                Self::PAUSED
            }));
        }
        let records = self.lock();
        if let Some(agent) = agent {
            let preparing_target = preparation.is_some_and(|operation| {
                records.targets.get(operation).is_some_and(|target| {
                    target.receipt.is_some()
                        && target.backing_session_id.as_deref() == Some(session)
                        && target.backing_agent_id.as_deref() == Some(agent)
                })
            });
            let fenced = records.homes.values().any(|operation| {
                operation.identity.home_session_id == session
                    && operation.identity.home_agent_id == agent
                    && operation.phase.is_pending()
            }) || records.sources.values().any(|source| {
                source.session_id == session
                    && source.agent_id == agent
                    && !source.released
                    && (!source.retired
                        || !records.targets.values().any(|target| {
                            !target.retired
                                && target.active
                                && target.capture.identity.generation > source.identity.generation
                                && target.backing_session_id.as_deref() == Some(session)
                                && target.backing_agent_id.as_deref() == Some(agent)
                        }))
            }) || records.targets.values().any(|target| {
                target.backing_session_id.as_deref() == Some(session)
                    && target.backing_agent_id.as_deref() == Some(agent)
                    && !target.active
                    && !target.retired
            });
            if fenced && !preparing_target {
                return Err(error("Agent move holds provider admission. Finish or roll back the durable move before retrying"));
            }
        }
        let result = action();
        drop(records);
        result
    }
}

impl AgentMoveStore {
    pub fn execution_session(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.execution_session_with_target(session, self.target_for_agent(session.id(), agent))
    }

    pub fn execution_session_for_return_source(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &str,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        self.execution_session_with_target(
            session,
            self.target_for_return_source(session.id(), agent),
        )
    }

    fn execution_session_with_target(
        &self,
        session: &crate::session::RuntimeSession,
        target: Option<MoveTarget>,
    ) -> Result<crate::session::RuntimeSession, DaemonError> {
        let Some(target) = target else {
            return Ok(session.clone());
        };
        let receipt = target.receipt.ok_or_else(|| {
            error("Move target receipt is missing; finish or repair the move before launching")
        })?;
        let path = receipt.primary_path()?;
        let project_id = crate::session::ProjectId::new(&receipt.target_project_id)
            .map_err(|source| error(source.to_string()))?;
        Ok(session.for_execution_project(
            project_id,
            &path.display().to_string(),
            &path.display().to_string(),
        ))
    }
}

impl AgentMoveStore {
    pub async fn operation(&self, key: String) -> tokio::sync::OwnedMutexGuard<()> {
        self.operation_lock(key).lock_owned().await
    }

    /// None while another task holds the operation.
    pub fn try_operation(&self, key: String) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        self.operation_lock(key).try_lock_owned().ok()
    }

    fn operation_lock(&self, key: String) -> Arc<tokio::sync::Mutex<()>> {
        let mut operations = self
            .operations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        operations.retain(|_, operation| operation.strong_count() > 0);
        match operations.get(&key).and_then(std::sync::Weak::upgrade) {
            Some(operation) => operation,
            None => {
                let operation = Arc::new(tokio::sync::Mutex::new(()));
                operations.insert(key, Arc::downgrade(&operation));
                operation
            }
        }
    }
}

impl AgentMoveStore {
    pub fn targets(&self) -> Vec<MoveTarget> {
        self.lock().targets.values().cloned().collect()
    }

    pub fn commit_target_activation(
        &self,
        identity: &AgentMoveIdentity,
        readiness: &AgentMoveReadiness,
        committed_at_ms: u64,
    ) -> Result<AgentMoveCommitReceipt, DaemonError> {
        self.require_move_identity(identity)?;
        let operation_id = identity.operation_id.clone();
        let (commit, newly_activated) = {
            let mut records = self.lock();
            let target = records
                .targets
                .get(&operation_id)
                .ok_or_else(|| error("Move target is not prepared"))?;
            if target.capture.identity != *identity {
                return Err(error("Move target generation changed"));
            }
            if target.composition.readiness.as_ref() != Some(readiness)
                || &readiness.identity != identity
            {
                return Err(error(
                    "Move activation requires its exact verified readiness receipt",
                ));
            }
            if target.retired {
                if target.active && target.lease_expired {
                    if let Some(receipt) = target.composition.commit.clone() {
                        // Replay the exact durable commit receipt for an activated target whose
                        // lease later expired so Home can finish settling and allow Return-to-local
                        // without reopening execution admission.
                        return Ok(receipt);
                    }
                }
                if !target.active && target.composition.commit.is_none() {
                    return Err(error(
                        "Move target lease expired before activation and was retired",
                    ));
                }
                return Err(error(
                    "This Move target was cancelled; start a new generation",
                ));
            }
            if let Some(receipt) = target.composition.commit.clone() {
                return Ok(receipt);
            }
            if !target.ready
                || (identity.home_kernel_id != identity.target_kernel_id
                    && target.backing.is_none())
            {
                return Err(error(
                    "Move target is not attached; finish resource preparation before committing",
                ));
            }
            let commit = AgentMoveCommitReceipt {
                readiness: readiness.clone(),
                committed_at_ms,
            };
            let mut updated = target.clone();
            updated.active = true;
            updated.composition.commit = Some(commit.clone());
            atomic_save(&self.record_path(&operation_id, "target"), &updated)?;
            records.targets.insert(operation_id.clone(), updated);
            (commit, true)
        };
        if newly_activated {
            #[cfg(any(test, feature = "test-support"))]
            self.crash_at_named_boundary_for_test("target:active");
            self.remove_workspace_archive(&operation_id)?;
        }
        Ok(commit)
    }

    pub fn retire_backing(&self, leased_agent_id: &str) -> Result<(), DaemonError> {
        if self.is_fresh_agent(leased_agent_id) {
            return Ok(());
        }
        self.require_move_journal()?;
        let mut cleanup = Vec::new();
        {
            let mut records = self.lock();
            let ids: Vec<String> = records
                .targets
                .iter()
                .filter(|(_, target)| {
                    target
                        .backing
                        .as_ref()
                        .is_some_and(|backing| backing.leased_agent.id == leased_agent_id)
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in ids {
                if let Some(mut updated) = records.targets.get(&id).cloned() {
                    updated.retired = true;
                    updated.lease_expired = false;
                    atomic_save(&self.record_path(&id, "target"), &updated)?;
                    records.targets.insert(id.clone(), updated);
                    cleanup.push(id);
                }
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        if !cleanup.is_empty() {
            self.crash_at_named_boundary_for_test("target:retired");
        }
        for id in cleanup {
            self.remove_workspace_archive(&id)?;
        }
        Ok(())
    }

    pub fn allocate_status_generation(&self) -> u64 {
        self.next_status_generation
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }

    pub fn record_status_generation(&self, agent_id: &str, generation: u64) {
        self.status_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(agent_id.to_owned(), generation);
    }

    pub fn current_status_generation(&self, agent_id: &str) -> Option<u64> {
        self.status_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(agent_id)
            .copied()
    }

    pub fn status_generation_matches(&self, agent_id: &str, expected: u64) -> bool {
        self.current_status_generation(agent_id) == Some(expected)
    }

    pub fn clear_status_generation_if_matches(&self, agent_id: &str, expected: Option<u64>) {
        let mut generations = self
            .status_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if expected.is_none_or(|gen| generations.get(agent_id).copied() == Some(gen)) {
            generations.remove(agent_id);
        }
    }

    pub fn expire_backing(&self, leased_agent_id: &str) -> Result<(), DaemonError> {
        if self.is_fresh_agent(leased_agent_id) {
            return Ok(());
        }
        self.require_move_journal()?;
        let mut cleanup = Vec::new();
        {
            let mut records = self.lock();
            let ids: Vec<String> = records
                .targets
                .iter()
                .filter(|(_, target)| {
                    !target.retired
                        && target
                            .backing
                            .as_ref()
                            .is_some_and(|backing| backing.leased_agent.id == leased_agent_id)
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in ids {
                if let Some(mut updated) = records.targets.get(&id).cloned() {
                    updated.retired = true;
                    // Only committed (ready && active) targets may be reconciled through
                    // Return-to-local. Unactivated prepared targets stay permanently retired so
                    // worker restart never reinstates an expired execution lease or its caller
                    // bindings. Evaluated against the live record under the store mutex so
                    // expiry can never overwrite a concurrent activation with a stale clone.
                    updated.lease_expired = updated.ready && updated.active;
                    atomic_save(&self.record_path(&id, "target"), &updated)?;
                    records.targets.insert(id.clone(), updated);
                    cleanup.push(id);
                }
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        if !cleanup.is_empty() {
            self.crash_at_named_boundary_for_test("target:retired");
        }
        for id in cleanup {
            self.remove_workspace_archive(&id)?;
        }
        Ok(())
    }

    pub fn retire_backing_for_agent(
        &self,
        backing_session_id: &str,
        backing_agent_id: &str,
    ) -> Result<(), DaemonError> {
        if self.is_fresh_agent(backing_agent_id) {
            return Ok(());
        }
        self.require_move_agent(backing_agent_id)?;
        let mut cleanup = Vec::new();
        {
            let mut records = self.lock();
            let ids: Vec<String> = records
                .targets
                .iter()
                .filter(|(_, target)| {
                    target.backing_session_id.as_deref() == Some(backing_session_id)
                        && target.backing_agent_id.as_deref() == Some(backing_agent_id)
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in ids {
                if let Some(mut updated) = records.targets.get(&id).cloned() {
                    updated.retired = true;
                    updated.lease_expired = false;
                    atomic_save(&self.record_path(&id, "target"), &updated)?;
                    records.targets.insert(id.clone(), updated);
                    cleanup.push(id);
                }
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        if !cleanup.is_empty() {
            self.crash_at_named_boundary_for_test("target:retired");
        }
        for id in cleanup {
            self.remove_workspace_archive(&id)?;
        }
        Ok(())
    }

    /// Public caller identity from a reconcilable Move backing whose live lease
    /// was lost or expired. Proves who may reconcile a Return-to-local; never
    /// resurrects prompt execution authority.
    pub fn reconcilable_backing_caller(
        &self,
        leased_agent_id: &str,
    ) -> Option<crate::app::LeaseCallerBinding> {
        self.targets().into_iter().find_map(|target| {
            if !target.ready || !target.active || (target.retired && !target.lease_expired) {
                return None;
            }
            let backing = target.backing?;
            (backing.leased_agent.id == leased_agent_id)
                .then_some(backing.agent_caller)
                .flatten()
        })
    }
}

#[cfg(any(test, feature = "test-support"))]
impl AgentMoveStore {
    pub fn arm_activation_pause_for_test(&self) {
        self.activation_pause
            .armed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub async fn wait_activation_entered_for_test(&self) {
        self.activation_pause.entered.notified().await;
    }

    pub fn resume_activation_for_test(&self) {
        self.activation_pause.resume.notify_one();
    }

    pub async fn maybe_pause_activation_for_test(&self) {
        if self
            .activation_pause
            .armed
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            self.activation_pause.entered.notify_one();
            self.activation_pause.resume.notified().await;
        }
    }

    pub fn replace_target_for_test(&self, target: MoveTarget) -> Result<(), DaemonError> {
        let mut records = self.lock();
        atomic_save(
            &self.record_path(&target.capture.identity.operation_id, "target"),
            &target,
        )?;
        records
            .targets
            .insert(target.capture.identity.operation_id.clone(), target);
        Ok(())
    }

    fn crash_at_boundary_for_test(&self, phase: &HomeMovePhase) {
        let name = match phase {
            HomeMovePhase::Fenced => "fenced",
            HomeMovePhase::Cancelling => "cancelling",
            HomeMovePhase::SourceStopped => "source_stopped",
            HomeMovePhase::Captured { .. } => "captured",
            HomeMovePhase::Materialized { .. } => "materialized",
            HomeMovePhase::Bound { .. } => "bound",
            HomeMovePhase::Committed { .. } => "committed",
            HomeMovePhase::Complete { .. } => "complete",
            HomeMovePhase::RolledBack { .. } => "rolled_back",
        };
        self.crash_at_named_boundary_for_test(name);
    }

    fn crash_at_named_boundary_for_test(&self, name: &str) {
        let marker = self.root.join("crash-after-phase-for-test");
        let crash = fs::read_to_string(&marker).is_ok_and(|requested| requested.trim() == name);
        if crash {
            fs::remove_file(marker).expect("consume private test crash marker");
            panic!("simulated kernel crash after durable Move boundary: {name}");
        }
    }
}

#[cfg(test)]
mod recovery_tests;
