//! Brokered coding harness supervisor (`capabilities.harnesses`).
//!
//! Supports two Stage 1 execution scopes:
//! - **Mode A (`app_data`):** strictly isolated from host folders (refuses any `grant_id`
//!   with `FORBIDDEN_SCOPE`).
//! - **Mode B (`approved_folders`):** bound to an active owner-approved `folder_grants`
//!   directory object `(st_dev, st_ino, stable_identity)` with OS containment (Linux
//!   Landlock inode binding; macOS Seatbelt-confined private workspace synchronized
//!   exclusively through the `folder_grants` broker's verified publication boundary).
//!
//! Revocation serializes with harness launch under a per-grant lock and a kernel-held
//! pre-`exec` barrier so any launch losing the race exits before `execve` with zero
//! workspace side effects, and every active harness and its entire execution domain
//! (descendant subprocess tree) is terminated and reaped before revocation is acknowledged.

mod containment;
mod process;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::folder_grants::{FolderAccessMode, FolderGrantError, FolderGrantStore};

use containment::{PreparedWorkspace, WorkspaceSyncOutcome};
use process::{ExecutionDomainHandle, ManagedHarnessProcess, ParkedHarness};

/// Execution scope declared by an App's `capabilities.harnesses` capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HarnessScope {
    AppData,
    ApprovedFolders,
}

/// Typed errors returned by the brokered harness supervisor.
#[derive(Debug, thiserror::Error)]
pub enum HarnessError {
    #[error("FORBIDDEN_SCOPE: {0}")]
    ForbiddenScope(String),
    #[error("GRANT_NOT_FOUND: folder grant does not exist")]
    GrantNotFound,
    #[error("GRANT_REVOKED: folder grant has been revoked")]
    GrantRevoked,
    #[error("GRANT_IDENTITY_MISMATCH: granted folder moved, disappeared, or was replaced")]
    GrantIdentityMismatch,
    #[error("READ_ONLY_GRANT: folder grant is read-only")]
    ReadOnlyGrant,
    #[error("SYNC_BACK_CONFLICT: concurrent host edits detected on {conflicted_paths:?}; staging preserved at {}", preserved_staging_dir.display())]
    SyncBackConflict {
        conflicted_paths: Vec<String>,
        preserved_staging_dir: PathBuf,
    },
    #[error("MACOS_CONTAINMENT_UNAVAILABLE: {0}")]
    MacosContainmentUnavailable(String),
    #[error("LINUX_CONTAINMENT_UNAVAILABLE: {0}")]
    LinuxContainmentUnavailable(String),
    #[error("RUN_NOT_FOUND: harness run does not exist")]
    RunNotFound,
    #[error("INVALID_REQUEST: {0}")]
    InvalidRequest(String),
    #[error(transparent)]
    FolderGrant(#[from] FolderGrantError),
    #[error("IO_ERROR: {0}")]
    Io(#[from] std::io::Error),
}

impl HarnessError {
    /// Stable machine-readable refusal code for broker/SDK callers.
    pub fn code(&self) -> &'static str {
        match self {
            Self::ForbiddenScope(_) => "FORBIDDEN_SCOPE",
            Self::GrantNotFound => "GRANT_NOT_FOUND",
            Self::GrantRevoked => "GRANT_REVOKED",
            Self::GrantIdentityMismatch => "GRANT_IDENTITY_MISMATCH",
            Self::ReadOnlyGrant => "READ_ONLY_GRANT",
            Self::SyncBackConflict { .. } => "SYNC_BACK_CONFLICT",
            Self::MacosContainmentUnavailable(_) => "MACOS_CONTAINMENT_UNAVAILABLE",
            Self::LinuxContainmentUnavailable(_) => "LINUX_CONTAINMENT_UNAVAILABLE",
            Self::RunNotFound => "RUN_NOT_FOUND",
            Self::InvalidRequest(_) => "INVALID_REQUEST",
            Self::FolderGrant(err) => err.code(),
            Self::Io(_) => "IO_ERROR",
        }
    }
}

pub type Result<T> = std::result::Result<T, HarnessError>;

/// Launch parameters for one brokered harness run.
#[derive(Debug, Clone)]
pub struct HarnessRunRequest {
    pub owner_id: String,
    pub installation_id: String,
    pub scope: HarnessScope,
    pub grant_id: Option<String>,
    pub requires_write: bool,
    pub app_data_dir: Option<PathBuf>,
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Handle returned once a harness passes the pre-`exec` barrier and starts executing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessRunHandle {
    pub run_id: String,
    pub pid: u32,
    pub scope: HarnessScope,
    pub grant_id: Option<String>,
}

/// Terminal execution output collected when a harness exits or is terminated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessRunOutput {
    pub run_id: String,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub terminated_by_revocation: bool,
    pub workspace_synced: bool,
}

/// Receipt returned after `revoke_grant` completes full pre-`exec` abort and active teardown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevocationReceipt {
    pub grant_id: String,
    pub terminated_runs: usize,
    pub aborted_launches: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GrantLifecycle {
    Active,
    Revoking,
    Revoked,
}

struct GrantBarrierState {
    lifecycle: GrantLifecycle,
    pending_launches: usize,
    aborted_launches: usize,
    active_run_ids: Vec<String>,
}

struct GrantSlot {
    state: Mutex<GrantBarrierState>,
    changed: Condvar,
}

impl GrantSlot {
    fn new() -> Self {
        Self {
            state: Mutex::new(GrantBarrierState {
                lifecycle: GrantLifecycle::Active,
                pending_launches: 0,
                aborted_launches: 0,
                active_run_ids: Vec::new(),
            }),
            changed: Condvar::new(),
        }
    }
}

struct PendingLaunchGuard {
    slot: Arc<GrantSlot>,
    committed: bool,
    counted_abort: bool,
}

impl PendingLaunchGuard {
    fn mark_committed(&mut self) {
        self.committed = true;
    }

    fn mark_aborted(&mut self) {
        self.counted_abort = true;
    }
}

impl Drop for PendingLaunchGuard {
    fn drop(&mut self) {
        if !self.committed {
            let mut guard = self.slot.state.lock().expect("grant slot poisoned");
            guard.pending_launches = guard.pending_launches.saturating_sub(1);
            if self.counted_abort {
                guard.aborted_launches = guard.aborted_launches.saturating_add(1);
            }
            self.slot.changed.notify_all();
        }
    }
}

enum RunLifecycle {
    /// Registered under the grant slot with direct ownership of the parked child handle
    /// BEFORE the pre-`exec` barrier is released, so revocation can deterministically
    /// abort it before `execve` without any gap or timeout.
    Parked {
        parked: ParkedHarness,
        workspace: PreparedWorkspace,
    },
    /// Released past `execve` and running; `ManagedHarnessProcess` is still available to be
    /// taken by `wait_run`, `cancel_run`, or `revoke_grant`.
    Running {
        process: ManagedHarnessProcess,
        workspace: PreparedWorkspace,
    },
    /// `wait_run` owns `ManagedHarnessProcess` and is waiting for exit/reap; revocation
    /// signals the entire execution domain via `domain` and waits on `lifecycle_cv` for `Reaped`.
    WaitingForReap { domain: ExecutionDomainHandle },
    /// A teardown owner is currently aborting or terminating this run; other threads wait for `Reaped`.
    Terminating,
    /// Process and its entire execution domain are terminated, direct child is reaped, and
    /// staging has been cleaned up (or intentionally preserved on `SyncBackConflict`).
    Reaped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TeardownOutcome {
    AlreadyReaped,
    AbortedBeforeExec,
    TerminatedRunning,
}

struct ActiveRunState {
    run_id: String,
    owner_id: String,
    installation_id: String,
    grant_id: Option<String>,
    slot: Option<Arc<GrantSlot>>,
    terminated_by_revocation: AtomicBool,
    cancelled: AtomicBool,
    lifecycle: Mutex<RunLifecycle>,
    lifecycle_cv: Condvar,
}

impl ActiveRunState {
    fn new_parked(
        run_id: String,
        owner_id: String,
        installation_id: String,
        grant_id: Option<String>,
        slot: Option<Arc<GrantSlot>>,
        parked: ParkedHarness,
        workspace: PreparedWorkspace,
    ) -> Self {
        Self {
            run_id,
            owner_id,
            installation_id,
            grant_id,
            slot,
            terminated_by_revocation: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            lifecycle: Mutex::new(RunLifecycle::Parked { parked, workspace }),
            lifecycle_cv: Condvar::new(),
        }
    }

    fn new_running(
        run_id: String,
        owner_id: String,
        installation_id: String,
        grant_id: Option<String>,
        slot: Option<Arc<GrantSlot>>,
        process: ManagedHarnessProcess,
        workspace: PreparedWorkspace,
    ) -> Self {
        Self {
            run_id,
            owner_id,
            installation_id,
            grant_id,
            slot,
            terminated_by_revocation: AtomicBool::new(false),
            cancelled: AtomicBool::new(false),
            lifecycle: Mutex::new(RunLifecycle::Running { process, workspace }),
            lifecycle_cv: Condvar::new(),
        }
    }

    fn mark_reaped(&self) {
        let mut lc = self.lifecycle.lock().expect("lifecycle lock poisoned");
        *lc = RunLifecycle::Reaped;
        self.lifecycle_cv.notify_all();
    }

    /// Transitions a registered `Parked` run to `Running` serialized under BOTH the grant
    /// slot lock (`slot.state`) and `self.lifecycle` so a parked harness can NEVER enter
    /// `execve` after durable revocation commits (even while revocation is draining another
    /// pending launch). Lock order is strictly `slot.state` -> `self.lifecycle`.
    fn release_parked_exec(&self) -> Result<u32> {
        loop {
            let mut slot_guard = self
                .slot
                .as_ref()
                .map(|s| s.state.lock().expect("grant slot poisoned"));
            let mut lc = self.lifecycle.lock().expect("lifecycle lock poisoned");
            match std::mem::replace(&mut *lc, RunLifecycle::Terminating) {
                RunLifecycle::Parked { parked, workspace } => {
                    let slot_not_active = slot_guard
                        .as_ref()
                        .is_some_and(|g| g.lifecycle != GrantLifecycle::Active);
                    let revoked =
                        slot_not_active || self.terminated_by_revocation.load(Ordering::SeqCst);
                    let cancelled = self.cancelled.load(Ordering::SeqCst);
                    if revoked || cancelled {
                        if revoked {
                            self.terminated_by_revocation.store(true, Ordering::SeqCst);
                            if let Some(g) = slot_guard.as_deref_mut() {
                                g.aborted_launches = g.aborted_launches.saturating_add(1);
                            }
                        }
                        drop(lc);
                        drop(slot_guard);
                        parked.abort_before_exec();
                        workspace.cleanup();
                        self.mark_reaped();
                        return Err(if revoked {
                            HarnessError::GrantRevoked
                        } else {
                            HarnessError::RunNotFound
                        });
                    }
                    // Hold both `slot.state` and `self.lifecycle` across barrier release so
                    // durable revocation cannot commit until the process is `Running` and
                    // immediately terminable by revocation.
                    match parked.release_exec() {
                        Ok(managed) => {
                            let pid = managed.pid();
                            *lc = RunLifecycle::Running {
                                process: managed,
                                workspace,
                            };
                            self.lifecycle_cv.notify_all();
                            return Ok(pid);
                        }
                        Err(err) => {
                            drop(lc);
                            drop(slot_guard);
                            workspace.cleanup();
                            self.mark_reaped();
                            return Err(err);
                        }
                    }
                }
                RunLifecycle::Terminating => {
                    *lc = RunLifecycle::Terminating;
                    // Drop `slot.state` before sleeping on `lifecycle_cv` to avoid holding
                    // the grant slot lock across teardown waits.
                    drop(slot_guard);
                    lc = self.lifecycle_cv.wait(lc).expect("lifecycle lock poisoned");
                    drop(lc);
                }
                RunLifecycle::Reaped => {
                    *lc = RunLifecycle::Reaped;
                    return Err(HarnessError::GrantRevoked);
                }
                other => {
                    *lc = other;
                    return Err(HarnessError::InvalidRequest(
                        "harness run was already released".to_string(),
                    ));
                }
            }
        }
    }

    /// Deterministically aborts a parked launch before `execve` OR terminates a running
    /// harness and its entire descendant tree, waiting until completely reaped.
    fn force_terminate_and_await_reap(&self, by_revocation: bool) -> TeardownOutcome {
        let mut lc = self.lifecycle.lock().expect("lifecycle lock poisoned");
        if by_revocation {
            self.terminated_by_revocation.store(true, Ordering::SeqCst);
        } else {
            self.cancelled.store(true, Ordering::SeqCst);
        }

        loop {
            match std::mem::replace(&mut *lc, RunLifecycle::Terminating) {
                RunLifecycle::Parked { parked, workspace } => {
                    drop(lc);
                    parked.abort_before_exec();
                    workspace.cleanup();
                    self.mark_reaped();
                    return TeardownOutcome::AbortedBeforeExec;
                }
                RunLifecycle::Running {
                    mut process,
                    workspace,
                } => {
                    drop(lc);
                    let _ = process.terminate_and_wait();
                    workspace.cleanup();
                    self.mark_reaped();
                    return TeardownOutcome::TerminatedRunning;
                }
                RunLifecycle::WaitingForReap { domain } => {
                    *lc = RunLifecycle::WaitingForReap {
                        domain: domain.clone(),
                    };
                    drop(lc);
                    // Terminate the entire execution domain (root + all descendants) while
                    // `wait_run` holds the unreaped Child, then wait until `wait_run` reaps it.
                    domain.terminate_all();
                    let mut lc_wait = self.lifecycle.lock().expect("lifecycle lock poisoned");
                    while !matches!(*lc_wait, RunLifecycle::Reaped) {
                        lc_wait = self
                            .lifecycle_cv
                            .wait(lc_wait)
                            .expect("lifecycle lock poisoned");
                    }
                    return TeardownOutcome::TerminatedRunning;
                }
                RunLifecycle::Terminating => {
                    *lc = RunLifecycle::Terminating;
                    lc = self.lifecycle_cv.wait(lc).expect("lifecycle lock poisoned");
                }
                RunLifecycle::Reaped => {
                    *lc = RunLifecycle::Reaped;
                    return TeardownOutcome::AlreadyReaped;
                }
            }
        }
    }
}

/// Kernel-side supervisor for brokered App coding harnesses.
#[derive(Clone)]
pub struct HarnessSupervisor {
    grants: FolderGrantStore,
    staging_root: PathBuf,
    grant_slots: Arc<Mutex<HashMap<String, Arc<GrantSlot>>>>,
    runs: Arc<Mutex<HashMap<String, Arc<ActiveRunState>>>>,
}

impl HarnessSupervisor {
    pub fn new(grants: FolderGrantStore, staging_root: PathBuf) -> Result<Self> {
        std::fs::create_dir_all(&staging_root)?;
        Ok(Self {
            grants,
            staging_root,
            grant_slots: Arc::new(Mutex::new(HashMap::new())),
            runs: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn grants(&self) -> &FolderGrantStore {
        &self.grants
    }

    /// Launches a contained harness process under the requested scope.
    pub fn launch(&self, req: HarnessRunRequest) -> Result<HarnessRunHandle> {
        self.launch_with_hooks(req, || {}, || {})
    }

    /// Launches a contained harness, invoking `pre_exec_hook` AFTER grant verification
    /// and child fork while the child is stopped at the kernel-held pre-`exec` barrier
    /// (before `execve`), right before re-acquiring the per-grant lock.
    pub fn launch_with_pre_exec_hook<F>(
        &self,
        req: HarnessRunRequest,
        pre_exec_hook: F,
    ) -> Result<HarnessRunHandle>
    where
        F: FnOnce(),
    {
        self.launch_with_hooks(req, pre_exec_hook, || {})
    }

    /// Testable launch variant exposing BOTH:
    /// - `pre_exec_hook`: runs while child is parked BEFORE registering under the grant slot.
    /// - `post_register_hook`: runs AFTER registering the parked child under the grant slot
    ///   and releasing the grant lock, right BEFORE releasing the pre-`exec` barrier.
    pub fn launch_with_hooks<FPre, FPost>(
        &self,
        req: HarnessRunRequest,
        pre_exec_hook: FPre,
        post_register_hook: FPost,
    ) -> Result<HarnessRunHandle>
    where
        FPre: FnOnce(),
        FPost: FnOnce(),
    {
        if req.owner_id.is_empty() || req.installation_id.is_empty() {
            return Err(HarnessError::InvalidRequest(
                "owner_id and installation_id are required".to_string(),
            ));
        }
        if !req.program.is_absolute() {
            return Err(HarnessError::InvalidRequest(
                "harness program must be an absolute path".to_string(),
            ));
        }

        let run_id = generate_run_id();
        match req.scope {
            HarnessScope::AppData => {
                if req.grant_id.is_some() {
                    return Err(HarnessError::ForbiddenScope(
                        "app_data harness scope cannot accept a folder grant_id".to_string(),
                    ));
                }
                let data_dir = req.app_data_dir.as_ref().ok_or_else(|| {
                    HarnessError::InvalidRequest("app_data scope requires app_data_dir".to_string())
                })?;
                let workspace = containment::prepare_app_data_workspace(data_dir)?;
                let parked = process::spawn_parked_at_barrier(
                    &req.program,
                    &req.args,
                    &req.env,
                    &workspace,
                )?;
                pre_exec_hook();
                let managed = parked.release_exec()?;
                let pid = managed.pid();
                let run_state = Arc::new(ActiveRunState::new_running(
                    run_id.clone(),
                    req.owner_id,
                    req.installation_id,
                    None,
                    None,
                    managed,
                    workspace,
                ));
                self.runs
                    .lock()
                    .expect("runs lock poisoned")
                    .insert(run_id.clone(), run_state);
                post_register_hook();
                Ok(HarnessRunHandle {
                    run_id,
                    pid,
                    scope: HarnessScope::AppData,
                    grant_id: None,
                })
            }
            HarnessScope::ApprovedFolders => {
                let grant_id = req.grant_id.clone().ok_or(HarnessError::GrantNotFound)?;
                let slot = self.slot_for(&grant_id);

                // Step 1: Register pending launch slot under the per-grant lock BEFORE
                // resolving/binding the directory object.
                let mut pending_guard = {
                    let mut guard = slot.state.lock().expect("grant slot poisoned");
                    if guard.lifecycle != GrantLifecycle::Active {
                        return Err(HarnessError::GrantRevoked);
                    }
                    guard.pending_launches += 1;
                    PendingLaunchGuard {
                        slot: Arc::clone(&slot),
                        committed: false,
                        counted_abort: false,
                    }
                };

                // Step 2: Verify grant in SQLite, check access mode, and open object-bound
                // directory descriptor `(st_dev, st_ino, stable_identity)`.
                let record = self
                    .grants
                    .require_active(&req.owner_id, &req.installation_id, &grant_id)
                    .map_err(map_folder_error)?;
                if req.requires_write && record.access_mode != FolderAccessMode::ReadWrite {
                    return Err(HarnessError::ReadOnlyGrant);
                }
                let pinned = self
                    .grants
                    .open_pinned_root(&req.owner_id, &req.installation_id, &grant_id)
                    .map_err(map_folder_error)?;
                let workspace = containment::prepare_approved_folder_workspace(
                    pinned,
                    &self.staging_root,
                    &run_id,
                    self.grants.quotas(),
                )?;

                // Step 3: Fork child stopped at the kernel-held pre-`exec` barrier (BEFORE execve).
                let parked = process::spawn_parked_at_barrier(
                    &req.program,
                    &req.args,
                    &req.env,
                    &workspace,
                )?;

                // Allow deterministic testing of revocation racing right before registration.
                pre_exec_hook();

                // Step 4: Re-acquire per-grant lock. Hand ownership of the parked child handle
                // directly into `ActiveRunState` while holding the grant lock so any subsequent
                // revocation can abort it deterministically BEFORE `execve`.
                let _parked_pid = parked.pid();
                let run_state = {
                    let mut guard = slot.state.lock().expect("grant slot poisoned");
                    let identity_check = self.grants.open_pinned_root(
                        &req.owner_id,
                        &req.installation_id,
                        &grant_id,
                    );
                    if guard.lifecycle != GrantLifecycle::Active || identity_check.is_err() {
                        let abort_err = if guard.lifecycle != GrantLifecycle::Active {
                            HarnessError::GrantRevoked
                        } else {
                            map_folder_error(identity_check.err().expect("error branch"))
                        };
                        drop(guard);
                        parked.abort_before_exec();
                        workspace.cleanup();
                        pending_guard.mark_aborted();
                        return Err(abort_err);
                    }

                    let run_state = Arc::new(ActiveRunState::new_parked(
                        run_id.clone(),
                        req.owner_id.clone(),
                        req.installation_id.clone(),
                        Some(grant_id.clone()),
                        Some(Arc::clone(&slot)),
                        parked,
                        workspace,
                    ));
                    guard.active_run_ids.push(run_id.clone());
                    guard.pending_launches = guard.pending_launches.saturating_sub(1);
                    pending_guard.mark_committed();
                    self.runs
                        .lock()
                        .expect("runs lock poisoned")
                        .insert(run_id.clone(), Arc::clone(&run_state));
                    slot.changed.notify_all();
                    run_state
                };

                // Allow deterministic testing of revocation racing AFTER registration and BEFORE
                // barrier release (revocation owns `ParkedHarness` and aborts it cleanly).
                post_register_hook();

                // Step 5: Release pre-`exec` barrier serialized under BOTH `slot.state` and
                // `run_state.lifecycle` so revocation can never commit before `execve` completes.
                let pid = match run_state.release_parked_exec() {
                    Ok(pid) => pid,
                    Err(err) => {
                        self.remove_run_registration(&run_id, Some(&grant_id));
                        return Err(err);
                    }
                };

                Ok(HarnessRunHandle {
                    run_id,
                    pid,
                    scope: HarnessScope::ApprovedFolders,
                    grant_id: Some(grant_id),
                })
            }
        }
    }

    /// Waits for a running harness to finish, syncs macOS staging workspace changes back
    /// through the verified `FolderGrantStore` broker (if `ReadWrite` and neither revoked
    /// nor cancelled), and cleans up staging (preserving staging for recovery if
    /// `SyncBackConflict` is detected).
    pub fn wait_run(&self, run_id: &str) -> Result<HarnessRunOutput> {
        let run_state = self
            .runs
            .lock()
            .expect("runs lock poisoned")
            .get(run_id)
            .cloned()
            .ok_or(HarnessError::RunNotFound)?;

        let (mut process, workspace) = {
            let mut lc = run_state.lifecycle.lock().expect("lifecycle lock poisoned");
            match std::mem::replace(&mut *lc, RunLifecycle::Terminating) {
                RunLifecycle::Running { process, workspace } => {
                    *lc = RunLifecycle::WaitingForReap {
                        domain: process.domain(),
                    };
                    (process, workspace)
                }
                other => {
                    *lc = other;
                    return Err(HarnessError::RunNotFound);
                }
            }
        };

        let proc_out = process.wait_output()?;
        // Fence cancellation and revocation under `run_state.lifecycle` before deciding
        // whether to publish macOS staging changes back to the host folder.
        let (revoked, cancelled) = {
            let _lc = run_state.lifecycle.lock().expect("lifecycle lock poisoned");
            (
                run_state.terminated_by_revocation.load(Ordering::SeqCst),
                run_state.cancelled.load(Ordering::SeqCst),
            )
        };
        let sync_result = if !revoked && !cancelled {
            if let Some(grant_id) = &run_state.grant_id {
                workspace.sync_back_if_needed(
                    &self.grants,
                    &run_state.owner_id,
                    &run_state.installation_id,
                    grant_id,
                )
            } else {
                Ok(WorkspaceSyncOutcome::NotNeeded)
            }
        } else {
            Ok(WorkspaceSyncOutcome::NotNeeded)
        };

        // Preserve the staging directory when a concurrent host edit caused a sync-back
        // conflict so the caller/user can recover the harness's work.
        let preserve_staging = matches!(sync_result, Err(HarnessError::SyncBackConflict { .. }));
        if !preserve_staging {
            workspace.cleanup();
        }
        run_state.mark_reaped();
        self.remove_run_registration(&run_state.run_id, run_state.grant_id.as_deref());
        let synced = matches!(sync_result?, WorkspaceSyncOutcome::Synced);

        Ok(HarnessRunOutput {
            run_id: run_state.run_id.clone(),
            exit_code: proc_out.exit_code,
            signal: proc_out.signal,
            stdout: proc_out.stdout,
            stderr: proc_out.stderr,
            terminated_by_revocation: revoked,
            workspace_synced: synced,
        })
    }

    /// Terminates a single running harness and its entire descendant tree (`SIGTERM` -> `SIGKILL`
    /// and `waitpid`), fences against sync-back publication even when `wait_run` already owns
    /// the child, discards any unsynced staging changes, and cleans up staging.
    pub fn cancel_run(&self, run_id: &str) -> Result<HarnessRunOutput> {
        let run_state = self
            .runs
            .lock()
            .expect("runs lock poisoned")
            .get(run_id)
            .cloned()
            .ok_or(HarnessError::RunNotFound)?;

        let owned = {
            let mut lc = run_state.lifecycle.lock().expect("lifecycle lock poisoned");
            // Record cancellation under `run_state.lifecycle` BEFORE terminating so a
            // concurrent `wait_run` waiter is guaranteed to observe `cancelled == true`
            // and never sync staged edits back to the host folder.
            run_state.cancelled.store(true, Ordering::SeqCst);
            match std::mem::replace(&mut *lc, RunLifecycle::Terminating) {
                RunLifecycle::Running { process, workspace } => Some((process, workspace)),
                other => {
                    *lc = other;
                    None
                }
            }
        };

        if let Some((mut process, workspace)) = owned {
            let proc_out = process.terminate_and_wait()?;
            workspace.cleanup();
            run_state.mark_reaped();
            self.remove_run_registration(&run_state.run_id, run_state.grant_id.as_deref());
            return Ok(HarnessRunOutput {
                run_id: run_state.run_id.clone(),
                exit_code: proc_out.exit_code,
                signal: proc_out.signal,
                stdout: proc_out.stdout,
                stderr: proc_out.stderr,
                terminated_by_revocation: false,
                workspace_synced: false,
            });
        }

        run_state.force_terminate_and_await_reap(false);
        self.remove_run_registration(&run_state.run_id, run_state.grant_id.as_deref());
        Ok(HarnessRunOutput {
            run_id: run_state.run_id.clone(),
            exit_code: None,
            signal: Some(libc::SIGTERM),
            stdout: Vec::new(),
            stderr: Vec::new(),
            terminated_by_revocation: false,
            workspace_synced: false,
        })
    }

    /// Revokes a folder grant under the per-grant lock:
    /// 1. Validates owner authorization and persists revocation in SQLite BEFORE mutating
    ///    the in-memory slot lifecycle (so unauthorized/failed revocations never disable an active grant).
    /// 2. If another authorized revocation is already in progress (`Revoking`), waits until
    ///    teardown completes (`Revoked`) before acknowledging.
    /// 3. Transitions to `Revoking` and immediately marks every already-registered run as
    ///    revoked BEFORE waiting for pending launches to drain (so parked runs cannot enter `exec`).
    /// 4. Aborts and waits for every pending launch at the pre-`exec` barrier (`pending_launches == 0`).
    /// 5. Aborts any registered-but-parked launch before `execve` AND terminates (`SIGTERM` -> `SIGKILL`)
    ///    and reaps every active harness and its entire execution domain (all descendants).
    /// 6. Transitions the grant to `Revoked` and only then acknowledges revocation.
    pub fn revoke_grant(&self, owner_id: &str, grant_id: &str) -> Result<RevocationReceipt> {
        let slot = self.slot_for(grant_id);
        let run_ids_to_kill: Vec<String>;
        let mut aborted_launches: usize;
        {
            let mut guard = slot.state.lock().expect("grant slot poisoned");

            // Validate owner authorization and persist revocation in SQLite BEFORE mutating
            // the in-memory lifecycle so a wrong-owner or DB failure leaves Active intact.
            self.grants
                .revoke(owner_id, grant_id)
                .map_err(map_folder_error)?;

            // Concurrent authorized revokers must wait until the teardown owner reaches Revoked.
            if guard.lifecycle == GrantLifecycle::Revoking {
                while guard.lifecycle != GrantLifecycle::Revoked {
                    guard = slot.changed.wait(guard).expect("grant slot poisoned");
                }
                return Ok(RevocationReceipt {
                    grant_id: grant_id.to_string(),
                    terminated_runs: 0,
                    aborted_launches: 0,
                });
            }
            if guard.lifecycle == GrantLifecycle::Revoked {
                return Ok(RevocationReceipt {
                    grant_id: grant_id.to_string(),
                    terminated_runs: 0,
                    aborted_launches: 0,
                });
            }

            guard.lifecycle = GrantLifecycle::Revoking;
            // Immediately flag every already-registered run BEFORE dropping `slot.state`
            // to wait on `pending_launches`, preventing any parked run from entering `execve`.
            {
                let runs = self.runs.lock().expect("runs lock poisoned");
                for run_id in &guard.active_run_ids {
                    if let Some(run_state) = runs.get(run_id) {
                        run_state
                            .terminated_by_revocation
                            .store(true, Ordering::SeqCst);
                    }
                }
            }
            slot.changed.notify_all();

            // Wait for every in-flight pre-`exec` launch slot to observe `Revoking`, abort before
            // `execve`, and decrement `pending_launches` to 0.
            while guard.pending_launches > 0 {
                guard = slot.changed.wait(guard).expect("grant slot poisoned");
            }
            run_ids_to_kill = std::mem::take(&mut guard.active_run_ids);
            aborted_launches = guard.aborted_launches;
        }

        let mut terminated_runs = 0;
        for run_id in run_ids_to_kill {
            let run_state = self
                .runs
                .lock()
                .expect("runs lock poisoned")
                .get(&run_id)
                .cloned();
            if let Some(run_state) = run_state {
                match run_state.force_terminate_and_await_reap(true) {
                    TeardownOutcome::AbortedBeforeExec => {
                        aborted_launches += 1;
                    }
                    TeardownOutcome::TerminatedRunning => {
                        terminated_runs += 1;
                    }
                    TeardownOutcome::AlreadyReaped => {}
                }
                self.runs
                    .lock()
                    .expect("runs lock poisoned")
                    .remove(&run_id);
            }
        }

        {
            let mut guard = slot.state.lock().expect("grant slot poisoned");
            guard.lifecycle = GrantLifecycle::Revoked;
            slot.changed.notify_all();
        }

        Ok(RevocationReceipt {
            grant_id: grant_id.to_string(),
            terminated_runs,
            aborted_launches,
        })
    }

    /// Terminates and reaps all active harnesses belonging to an installation (e.g. on
    /// App close, uninstall, or generation swap).
    pub fn terminate_installation(&self, owner_id: &str, installation_id: &str) -> Result<usize> {
        let matching: Vec<Arc<ActiveRunState>> = {
            let runs = self.runs.lock().expect("runs lock poisoned");
            runs.values()
                .filter(|r| r.owner_id == owner_id && r.installation_id == installation_id)
                .cloned()
                .collect()
        };
        let mut terminated = 0;
        for run_state in matching {
            if !matches!(
                run_state.force_terminate_and_await_reap(false),
                TeardownOutcome::AlreadyReaped
            ) {
                terminated += 1;
            }
            self.remove_run_registration(&run_state.run_id, run_state.grant_id.as_deref());
        }
        Ok(terminated)
    }

    fn slot_for(&self, grant_id: &str) -> Arc<GrantSlot> {
        let mut slots = self.grant_slots.lock().expect("grant slots lock poisoned");
        slots
            .entry(grant_id.to_string())
            .or_insert_with(|| Arc::new(GrantSlot::new()))
            .clone()
    }

    fn remove_run_registration(&self, run_id: &str, grant_id: Option<&str>) {
        self.runs.lock().expect("runs lock poisoned").remove(run_id);
        if let Some(gid) = grant_id {
            let slot = {
                let slots = self.grant_slots.lock().expect("grant slots lock poisoned");
                slots.get(gid).cloned()
            };
            if let Some(slot) = slot {
                let mut guard = slot.state.lock().expect("grant slot poisoned");
                guard.active_run_ids.retain(|id| id != run_id);
            }
        }
    }
}

fn map_folder_error(err: FolderGrantError) -> HarnessError {
    match err {
        FolderGrantError::GrantNotFound => HarnessError::GrantNotFound,
        FolderGrantError::GrantRevoked => HarnessError::GrantRevoked,
        FolderGrantError::GrantIdentityMismatch => HarnessError::GrantIdentityMismatch,
        FolderGrantError::ReadOnlyGrant => HarnessError::ReadOnlyGrant,
        other => HarnessError::FolderGrant(other),
    }
}

fn generate_run_id() -> String {
    let mut bytes = [0u8; 12];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(4 + bytes.len() * 2);
    out.push_str("hrn_");
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}
