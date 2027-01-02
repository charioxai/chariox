// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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
    #[error("SYNC_BACK_CONFLICT: concurrent host edits detected on {conflicted_paths:?}; published={published}, host_recovery_path={host_recovery_path:?}, staging preserved at {}", preserved_staging_dir.display())]
    SyncBackConflict {
        conflicted_paths: Vec<String>,
        preserved_staging_dir: PathBuf,
        host_recovery_path: Option<String>,
        published: bool,
    },
    #[error("SYNC_BACK_PARTIAL_FAILURE: failed syncing {failed_path} after earlier changes were published ({reason}); staging preserved at {}", preserved_staging_dir.display())]
    SyncBackPartialFailure {
        failed_path: String,
        preserved_staging_dir: PathBuf,
        reason: String,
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
            Self::SyncBackPartialFailure { .. } => "SYNC_BACK_PARTIAL_FAILURE",
            Self::MacosContainmentUnavailable(_) => "MACOS_CONTAINMENT_UNAVAILABLE",
            Self::LinuxContainmentUnavailable(_) => "LINUX_CONTAINMENT_UNAVAILABLE",
            Self::RunNotFound => "RUN_NOT_FOUND",
            Self::InvalidRequest(_) => "INVALID_REQUEST",
            Self::FolderGrant(err) => err.code(),
            Self::Io(_) => "IO_ERROR",
        }
    }

    /// Returns true when a sync-back or folder mutation may have already published
    /// effects on the host (e.g. a displaced host edit preserved at a recovery path
    /// or a partial sync-back failure after earlier writes/removals published).
    pub fn is_post_publish_uncertain(&self) -> bool {
        match self {
            Self::SyncBackConflict { published, .. } => *published,
            Self::SyncBackPartialFailure { .. } => true,
            Self::FolderGrant(err) => err.is_post_publish_uncertain(),
            _ => false,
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
    /// Revocation attempted teardown, but at least one run failed verified cleanup;
    /// surviving runs stay registered and subsequent `revoke_grant` calls retry teardown.
    RevokeFailed,
    Revoked,
}

struct GrantBarrierState {
    lifecycle: GrantLifecycle,
    pending_launches: usize,
    aborted_launches: usize,
    active_run_ids: Vec<String>,
    teardown_error: Option<String>,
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
                teardown_error: None,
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

#[derive(Debug, Clone)]
enum TerminalOutcome {
    Output(HarnessRunOutput),
    SyncConflict {
        conflicted_paths: Vec<String>,
        preserved_staging_dir: PathBuf,
        host_recovery_path: Option<String>,
        published: bool,
    },
    SyncPartialFailure {
        failed_path: String,
        preserved_staging_dir: PathBuf,
        reason: String,
    },
    GrantRevoked,
    Failed(String),
}

impl TerminalOutcome {
    fn to_result(&self) -> Result<HarnessRunOutput> {
        match self {
            Self::Output(out) => Ok(out.clone()),
            Self::SyncConflict {
                conflicted_paths,
                preserved_staging_dir,
                host_recovery_path,
                published,
            } => Err(HarnessError::SyncBackConflict {
                conflicted_paths: conflicted_paths.clone(),
                preserved_staging_dir: preserved_staging_dir.clone(),
                host_recovery_path: host_recovery_path.clone(),
                published: *published,
            }),
            Self::SyncPartialFailure {
                failed_path,
                preserved_staging_dir,
                reason,
            } => Err(HarnessError::SyncBackPartialFailure {
                failed_path: failed_path.clone(),
                preserved_staging_dir: preserved_staging_dir.clone(),
                reason: reason.clone(),
            }),
            Self::GrantRevoked => Err(HarnessError::GrantRevoked),
            Self::Failed(msg) => Err(HarnessError::Io(std::io::Error::other(msg.clone()))),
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
    /// `wait_run` owns `ManagedHarnessProcess` and is waiting for exit/reap; cancellation or
    /// revocation signals the entire execution domain via `domain` and waits on `lifecycle_cv`
    /// for `Reaped` (or returns promptly if teardown fails before stopping the root).
    WaitingForReap { domain: ExecutionDomainHandle },
    /// `wait_run` reaped the child and crossed the publication fence before any cancellation
    /// or revocation won. Any concurrent `cancel_run` or `revoke_grant` waits for `Reaped`
    /// and observes the true publication outcome.
    Publishing,
    /// A teardown owner is currently aborting or terminating this run; other threads wait for
    /// it to finish (`Reaped` or `TeardownFailed`).
    Terminating,
    /// Teardown failed before the execution domain could be verified clean. The run stays
    /// registered (with its process/domain/workspace retained) so subsequent `cancel_run`,
    /// `revoke_grant`, or `terminate_installation` calls retry teardown and refuse to
    /// acknowledge until cleanup succeeds.
    TeardownFailed {
        process: Option<ManagedHarnessProcess>,
        domain: ExecutionDomainHandle,
        workspace: Option<PreparedWorkspace>,
        error: String,
    },
    /// Process and its entire execution domain are terminated, direct child is reaped, and
    /// staging has been cleaned up (or intentionally preserved on `SyncBackConflict` /
    /// `SyncBackPartialFailure`).
    Reaped { outcome: Option<TerminalOutcome> },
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

    fn mark_reaped(&self, outcome: Option<TerminalOutcome>) {
        let mut lc = self.lifecycle.lock().expect("lifecycle lock poisoned");
        *lc = RunLifecycle::Reaped { outcome };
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
                        self.mark_reaped(Some(if revoked {
                            TerminalOutcome::GrantRevoked
                        } else {
                            TerminalOutcome::Output(HarnessRunOutput {
                                run_id: self.run_id.clone(),
                                exit_code: None,
                                signal: Some(libc::SIGTERM),
                                stdout: Vec::new(),
                                stderr: Vec::new(),
                                terminated_by_revocation: false,
                                workspace_synced: false,
                            })
                        }));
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
                            self.mark_reaped(Some(TerminalOutcome::Failed(err.to_string())));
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
                RunLifecycle::Reaped { outcome } => {
                    *lc = RunLifecycle::Reaped { outcome };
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
    /// Propagates any teardown failure instead of acknowledging that the run stopped.
    fn force_terminate_and_await_reap(&self, by_revocation: bool) -> Result<TeardownOutcome> {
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
                    self.mark_reaped(Some(if by_revocation {
                        TerminalOutcome::GrantRevoked
                    } else {
                        TerminalOutcome::Output(HarnessRunOutput {
                            run_id: self.run_id.clone(),
                            exit_code: None,
                            signal: Some(libc::SIGTERM),
                            stdout: Vec::new(),
                            stderr: Vec::new(),
                            terminated_by_revocation: false,
                            workspace_synced: false,
                        })
                    }));
                    return Ok(TeardownOutcome::AbortedBeforeExec);
                }
                RunLifecycle::Running {
                    mut process,
                    workspace,
                } => {
                    drop(lc);
                    match process.terminate_and_wait() {
                        Ok(proc_out) => {
                            workspace.cleanup();
                            self.mark_reaped(Some(if by_revocation {
                                TerminalOutcome::GrantRevoked
                            } else {
                                TerminalOutcome::Output(HarnessRunOutput {
                                    run_id: self.run_id.clone(),
                                    exit_code: proc_out.exit_code,
                                    signal: proc_out.signal.or(Some(libc::SIGTERM)),
                                    stdout: proc_out.stdout,
                                    stderr: proc_out.stderr,
                                    terminated_by_revocation: false,
                                    workspace_synced: false,
                                })
                            }));
                            return Ok(TeardownOutcome::TerminatedRunning);
                        }
                        Err(err) => {
                            let domain = process.domain();
                            let mut lc_fail =
                                self.lifecycle.lock().expect("lifecycle lock poisoned");
                            *lc_fail = RunLifecycle::TeardownFailed {
                                process: Some(process),
                                domain,
                                workspace: Some(workspace),
                                error: err.to_string(),
                            };
                            self.lifecycle_cv.notify_all();
                            return Err(err);
                        }
                    }
                }
                RunLifecycle::TeardownFailed {
                    mut process,
                    domain,
                    workspace,
                    ..
                } => {
                    drop(lc);
                    let retry_res = if let Some(ref mut proc_handle) = process {
                        proc_handle.terminate_and_wait().map(Some)
                    } else {
                        domain.terminate_all().map(|()| None)
                    };
                    match retry_res {
                        Ok(maybe_out) => {
                            if let Some(ws) = workspace {
                                ws.cleanup();
                            }
                            let (exit_code, signal, stdout, stderr) = match maybe_out {
                                Some(proc_out) => (
                                    proc_out.exit_code,
                                    proc_out.signal.or(Some(libc::SIGTERM)),
                                    proc_out.stdout,
                                    proc_out.stderr,
                                ),
                                None => (None, Some(libc::SIGTERM), Vec::new(), Vec::new()),
                            };
                            self.mark_reaped(Some(if by_revocation {
                                TerminalOutcome::GrantRevoked
                            } else {
                                TerminalOutcome::Output(HarnessRunOutput {
                                    run_id: self.run_id.clone(),
                                    exit_code,
                                    signal,
                                    stdout,
                                    stderr,
                                    terminated_by_revocation: false,
                                    workspace_synced: false,
                                })
                            }));
                            return Ok(TeardownOutcome::TerminatedRunning);
                        }
                        Err(err) => {
                            let mut lc_fail =
                                self.lifecycle.lock().expect("lifecycle lock poisoned");
                            *lc_fail = RunLifecycle::TeardownFailed {
                                process,
                                domain,
                                workspace,
                                error: err.to_string(),
                            };
                            self.lifecycle_cv.notify_all();
                            return Err(err);
                        }
                    }
                }
                RunLifecycle::WaitingForReap { domain } => {
                    *lc = RunLifecycle::WaitingForReap {
                        domain: domain.clone(),
                    };
                    drop(lc);
                    // Terminate the entire execution domain (root + all descendants) while
                    // `wait_run` holds the unreaped Child.
                    if let Err(err) = domain.terminate_all() {
                        // Do NOT block indefinitely waiting for `Reaped` when teardown failed
                        // before stopping the root; use a short bounded check then return the
                        // teardown error promptly while keeping the run registered for retry.
                        let mut lc_wait = self.lifecycle.lock().expect("lifecycle lock poisoned");
                        let deadline =
                            std::time::Instant::now() + std::time::Duration::from_millis(50);
                        while matches!(*lc_wait, RunLifecycle::WaitingForReap { .. }) {
                            let Some(rem) =
                                deadline.checked_duration_since(std::time::Instant::now())
                            else {
                                break;
                            };
                            let (guard, timeout) = self
                                .lifecycle_cv
                                .wait_timeout(lc_wait, rem)
                                .expect("lifecycle lock poisoned");
                            lc_wait = guard;
                            if timeout.timed_out() {
                                break;
                            }
                        }
                        return Err(err);
                    }
                    let mut lc_wait = self.lifecycle.lock().expect("lifecycle lock poisoned");
                    while matches!(
                        *lc_wait,
                        RunLifecycle::WaitingForReap { .. }
                            | RunLifecycle::Publishing
                            | RunLifecycle::Terminating
                    ) {
                        lc_wait = self
                            .lifecycle_cv
                            .wait(lc_wait)
                            .expect("lifecycle lock poisoned");
                    }
                    match &*lc_wait {
                        RunLifecycle::TeardownFailed { error, .. } => {
                            return Err(HarnessError::Io(std::io::Error::other(error.clone())));
                        }
                        RunLifecycle::Reaped {
                            outcome: Some(TerminalOutcome::Failed(msg)),
                        } => {
                            return Err(HarnessError::Io(std::io::Error::other(msg.clone())));
                        }
                        _ => return Ok(TeardownOutcome::TerminatedRunning),
                    }
                }
                RunLifecycle::Publishing => {
                    *lc = RunLifecycle::Publishing;
                    lc = self.lifecycle_cv.wait(lc).expect("lifecycle lock poisoned");
                }
                RunLifecycle::Terminating => {
                    *lc = RunLifecycle::Terminating;
                    while matches!(*lc, RunLifecycle::Terminating) {
                        lc = self.lifecycle_cv.wait(lc).expect("lifecycle lock poisoned");
                    }
                    if let RunLifecycle::TeardownFailed { error, .. } = &*lc {
                        return Err(HarnessError::Io(std::io::Error::other(error.clone())));
                    }
                }
                RunLifecycle::Reaped { outcome } => {
                    let failed_msg = match &outcome {
                        Some(TerminalOutcome::Failed(msg)) => Some(msg.clone()),
                        _ => None,
                    };
                    *lc = RunLifecycle::Reaped { outcome };
                    if let Some(msg) = failed_msg {
                        return Err(HarnessError::Io(std::io::Error::other(msg)));
                    }
                    return Ok(TeardownOutcome::AlreadyReaped);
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
        self.wait_run_with_publish_hook(run_id, || {})
    }

    /// Testable variant of `wait_run` exposing a hook immediately AFTER transitioning the run
    /// into `Publishing` (past the cancellation fence) and right BEFORE calling
    /// `workspace.sync_back_if_needed`, to deterministically test `cancel_run` racing with
    /// publication.
    pub fn wait_run_with_publish_hook<F>(
        &self,
        run_id: &str,
        before_sync_back: F,
    ) -> Result<HarnessRunOutput>
    where
        F: FnOnce(),
    {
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

        let proc_out = match process.wait_output() {
            Ok(out) => out,
            Err(err) => {
                // Retain the run in `TeardownFailed` (do NOT drop its registration or
                // workspace yet) so subsequent `cancel_run`, `revoke_grant`, or
                // `terminate_installation` calls retry teardown until the domain is
                // verified clean.
                let domain = process.domain();
                {
                    let mut lc = run_state.lifecycle.lock().expect("lifecycle lock poisoned");
                    *lc = RunLifecycle::TeardownFailed {
                        process: Some(process),
                        domain,
                        workspace: Some(workspace),
                        error: err.to_string(),
                    };
                    run_state.lifecycle_cv.notify_all();
                }
                return Err(err);
            }
        };

        // Atomically order cancellation/revocation against sync-back publication inside
        // `run_state.lifecycle`:
        // - If neither revoked nor cancelled yet, transition `WaitingForReap -> Publishing`
        //   so any subsequent `cancel_run` waits for publication to finish and observes the
        //   true `workspace_synced` result instead of reporting `workspace_synced: false`.
        // - If revoked or cancelled won first, transition to `Terminating` and skip sync-back.
        let (revoked, should_publish) = {
            let mut lc = run_state.lifecycle.lock().expect("lifecycle lock poisoned");
            let revoked = run_state.terminated_by_revocation.load(Ordering::SeqCst);
            let cancelled = run_state.cancelled.load(Ordering::SeqCst);
            if !revoked && !cancelled {
                *lc = RunLifecycle::Publishing;
                run_state.lifecycle_cv.notify_all();
                (false, true)
            } else {
                *lc = RunLifecycle::Terminating;
                (revoked, false)
            }
        };

        let sync_result = if should_publish {
            before_sync_back();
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

        // Preserve the staging directory when a concurrent host edit, partial sync-back
        // failure after earlier publications, recovery-preserved CAS conflict, or
        // unsupported-atomic-CAS error occurred so no work is ever lost.
        let preserve_staging = matches!(
            sync_result,
            Err(HarnessError::SyncBackConflict { .. })
                | Err(HarnessError::SyncBackPartialFailure { .. })
                | Err(HarnessError::FolderGrant(
                    FolderGrantError::UnsupportedAtomicCas(_)
                        | FolderGrantError::PublishedRecoveryPreserved { .. }
                        | FolderGrantError::PublishedSyncUncertain(_)
                ))
        );
        if !preserve_staging {
            workspace.cleanup();
        }

        let recorded_outcome = match &sync_result {
            Ok(outcome) => TerminalOutcome::Output(HarnessRunOutput {
                run_id: run_state.run_id.clone(),
                exit_code: proc_out.exit_code,
                signal: proc_out.signal,
                stdout: proc_out.stdout.clone(),
                stderr: proc_out.stderr.clone(),
                terminated_by_revocation: revoked,
                workspace_synced: matches!(outcome, WorkspaceSyncOutcome::Synced),
            }),
            Err(HarnessError::SyncBackConflict {
                conflicted_paths,
                preserved_staging_dir,
                host_recovery_path,
                published,
            }) => TerminalOutcome::SyncConflict {
                conflicted_paths: conflicted_paths.clone(),
                preserved_staging_dir: preserved_staging_dir.clone(),
                host_recovery_path: host_recovery_path.clone(),
                published: *published,
            },
            Err(HarnessError::SyncBackPartialFailure {
                failed_path,
                preserved_staging_dir,
                reason,
            }) => TerminalOutcome::SyncPartialFailure {
                failed_path: failed_path.clone(),
                preserved_staging_dir: preserved_staging_dir.clone(),
                reason: reason.clone(),
            },
            Err(HarnessError::GrantRevoked) => TerminalOutcome::GrantRevoked,
            Err(err) => TerminalOutcome::Failed(err.to_string()),
        };

        run_state.mark_reaped(Some(recorded_outcome));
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
    /// and `waitpid`), strictly ordered with sync-back publication under `run_state.lifecycle`:
    /// - If cancellation wins before `Publishing`, staged edits are never synced back and
    ///   `workspace_synced: false` is reported.
    /// - If `wait_run` already transitioned into `Publishing`, `cancel_run` waits for
    ///   publication to complete and reports the actual terminal outcome (`workspace_synced`).
    pub fn cancel_run(&self, run_id: &str) -> Result<HarnessRunOutput> {
        let run_state = self
            .runs
            .lock()
            .expect("runs lock poisoned")
            .get(run_id)
            .cloned()
            .ok_or(HarnessError::RunNotFound)?;

        enum CancelAction {
            AbortParked(ParkedHarness, PreparedWorkspace),
            TerminateRunning(ManagedHarnessProcess, PreparedWorkspace),
            RetryTeardown(
                Option<ManagedHarnessProcess>,
                ExecutionDomainHandle,
                Option<PreparedWorkspace>,
            ),
            SignalWaitingAndAwait(ExecutionDomainHandle),
            AwaitTerminal,
            AlreadyTerminal(Option<TerminalOutcome>),
        }

        let action = {
            let mut lc = run_state.lifecycle.lock().expect("lifecycle lock poisoned");
            match std::mem::replace(&mut *lc, RunLifecycle::Terminating) {
                RunLifecycle::Parked { parked, workspace } => {
                    run_state.cancelled.store(true, Ordering::SeqCst);
                    CancelAction::AbortParked(parked, workspace)
                }
                RunLifecycle::Running { process, workspace } => {
                    run_state.cancelled.store(true, Ordering::SeqCst);
                    CancelAction::TerminateRunning(process, workspace)
                }
                RunLifecycle::TeardownFailed {
                    process,
                    domain,
                    workspace,
                    ..
                } => {
                    run_state.cancelled.store(true, Ordering::SeqCst);
                    CancelAction::RetryTeardown(process, domain, workspace)
                }
                RunLifecycle::WaitingForReap { domain } => {
                    // Record cancellation BEFORE releasing `lifecycle` so `wait_run` is
                    // guaranteed to observe `cancelled == true` and skip `Publishing`.
                    run_state.cancelled.store(true, Ordering::SeqCst);
                    *lc = RunLifecycle::WaitingForReap {
                        domain: domain.clone(),
                    };
                    CancelAction::SignalWaitingAndAwait(domain)
                }
                RunLifecycle::Publishing => {
                    // Publication already won the fence; wait for its true outcome.
                    *lc = RunLifecycle::Publishing;
                    CancelAction::AwaitTerminal
                }
                RunLifecycle::Terminating => {
                    *lc = RunLifecycle::Terminating;
                    CancelAction::AwaitTerminal
                }
                RunLifecycle::Reaped { outcome } => {
                    *lc = RunLifecycle::Reaped {
                        outcome: outcome.clone(),
                    };
                    CancelAction::AlreadyTerminal(outcome)
                }
            }
        };

        let (result, verified_clean) = match action {
            CancelAction::AbortParked(parked, workspace) => {
                parked.abort_before_exec();
                workspace.cleanup();
                let out = HarnessRunOutput {
                    run_id: run_state.run_id.clone(),
                    exit_code: None,
                    signal: Some(libc::SIGTERM),
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                    terminated_by_revocation: false,
                    workspace_synced: false,
                };
                run_state.mark_reaped(Some(TerminalOutcome::Output(out.clone())));
                (Ok(out), true)
            }
            CancelAction::TerminateRunning(mut process, workspace) => {
                match process.terminate_and_wait() {
                    Ok(proc_out) => {
                        workspace.cleanup();
                        let out = HarnessRunOutput {
                            run_id: run_state.run_id.clone(),
                            exit_code: proc_out.exit_code,
                            signal: proc_out.signal,
                            stdout: proc_out.stdout,
                            stderr: proc_out.stderr,
                            terminated_by_revocation: false,
                            workspace_synced: false,
                        };
                        run_state.mark_reaped(Some(TerminalOutcome::Output(out.clone())));
                        (Ok(out), true)
                    }
                    Err(err) => {
                        // NEVER leave the run stranded in `Terminating` and NEVER drop its
                        // registration: retain it in `TeardownFailed` so subsequent
                        // `cancel_run`, `revoke_grant`, or `terminate_installation` calls
                        // retry teardown and refuse to acknowledge until verified clean.
                        let domain = process.domain();
                        {
                            let mut lc =
                                run_state.lifecycle.lock().expect("lifecycle lock poisoned");
                            *lc = RunLifecycle::TeardownFailed {
                                process: Some(process),
                                domain,
                                workspace: Some(workspace),
                                error: err.to_string(),
                            };
                            run_state.lifecycle_cv.notify_all();
                        }
                        (Err(err), false)
                    }
                }
            }
            CancelAction::RetryTeardown(mut process, domain, workspace) => {
                let retry_res = if let Some(ref mut proc_handle) = process {
                    proc_handle.terminate_and_wait().map(Some)
                } else {
                    domain.terminate_all().map(|()| None)
                };
                match retry_res {
                    Ok(maybe_out) => {
                        if let Some(ws) = workspace {
                            ws.cleanup();
                        }
                        let (exit_code, signal, stdout, stderr) = match maybe_out {
                            Some(proc_out) => (
                                proc_out.exit_code,
                                proc_out.signal,
                                proc_out.stdout,
                                proc_out.stderr,
                            ),
                            None => (None, Some(libc::SIGTERM), Vec::new(), Vec::new()),
                        };
                        let out = HarnessRunOutput {
                            run_id: run_state.run_id.clone(),
                            exit_code,
                            signal,
                            stdout,
                            stderr,
                            terminated_by_revocation: false,
                            workspace_synced: false,
                        };
                        run_state.mark_reaped(Some(TerminalOutcome::Output(out.clone())));
                        (Ok(out), true)
                    }
                    Err(err) => {
                        {
                            let mut lc =
                                run_state.lifecycle.lock().expect("lifecycle lock poisoned");
                            *lc = RunLifecycle::TeardownFailed {
                                process,
                                domain,
                                workspace,
                                error: err.to_string(),
                            };
                            run_state.lifecycle_cv.notify_all();
                        }
                        (Err(err), false)
                    }
                }
            }
            CancelAction::SignalWaitingAndAwait(domain) => {
                if let Err(err) = domain.terminate_all() {
                    // Do NOT block indefinitely waiting for `Reaped` when teardown failed
                    // before stopping the root; check briefly if `wait_run` already exited,
                    // then return the teardown failure promptly and keep the run registered.
                    let mut lc = run_state.lifecycle.lock().expect("lifecycle lock poisoned");
                    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(50);
                    while matches!(*lc, RunLifecycle::WaitingForReap { .. }) {
                        let Some(rem) = deadline.checked_duration_since(std::time::Instant::now())
                        else {
                            break;
                        };
                        let (guard, timeout) = run_state
                            .lifecycle_cv
                            .wait_timeout(lc, rem)
                            .expect("lifecycle lock poisoned");
                        lc = guard;
                        if timeout.timed_out() {
                            break;
                        }
                    }
                    (Err(err), false)
                } else {
                    let mut lc = run_state.lifecycle.lock().expect("lifecycle lock poisoned");
                    loop {
                        match &*lc {
                            RunLifecycle::Reaped { outcome } => {
                                let res = match outcome {
                                    Some(t) => t.to_result(),
                                    None => Ok(HarnessRunOutput {
                                        run_id: run_state.run_id.clone(),
                                        exit_code: None,
                                        signal: Some(libc::SIGTERM),
                                        stdout: Vec::new(),
                                        stderr: Vec::new(),
                                        terminated_by_revocation: false,
                                        workspace_synced: false,
                                    }),
                                };
                                break (res, true);
                            }
                            RunLifecycle::TeardownFailed { error, .. } => {
                                break (
                                    Err(HarnessError::Io(std::io::Error::other(error.clone()))),
                                    false,
                                );
                            }
                            _ => {
                                lc = run_state
                                    .lifecycle_cv
                                    .wait(lc)
                                    .expect("lifecycle lock poisoned");
                            }
                        }
                    }
                }
            }
            CancelAction::AwaitTerminal => {
                let mut lc = run_state.lifecycle.lock().expect("lifecycle lock poisoned");
                loop {
                    match &*lc {
                        RunLifecycle::Reaped { outcome } => {
                            let res = match outcome {
                                Some(t) => t.to_result(),
                                None => Ok(HarnessRunOutput {
                                    run_id: run_state.run_id.clone(),
                                    exit_code: None,
                                    signal: Some(libc::SIGTERM),
                                    stdout: Vec::new(),
                                    stderr: Vec::new(),
                                    terminated_by_revocation: false,
                                    workspace_synced: false,
                                }),
                            };
                            break (res, true);
                        }
                        RunLifecycle::TeardownFailed { error, .. } => {
                            break (
                                Err(HarnessError::Io(std::io::Error::other(error.clone()))),
                                false,
                            );
                        }
                        _ => {
                            lc = run_state
                                .lifecycle_cv
                                .wait(lc)
                                .expect("lifecycle lock poisoned");
                        }
                    }
                }
            }
            CancelAction::AlreadyTerminal(outcome) => {
                let res = match outcome {
                    Some(t) => t.to_result(),
                    None => Ok(HarnessRunOutput {
                        run_id: run_state.run_id.clone(),
                        exit_code: None,
                        signal: Some(libc::SIGTERM),
                        stdout: Vec::new(),
                        stderr: Vec::new(),
                        terminated_by_revocation: false,
                        workspace_synced: false,
                    }),
                };
                (res, true)
            }
        };

        if verified_clean {
            self.remove_run_registration(&run_state.run_id, run_state.grant_id.as_deref());
        }
        result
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

            // Concurrent authorized revokers must wait until the current teardown attempt
            // finishes (`Revoked` or `RevokeFailed`).
            if guard.lifecycle == GrantLifecycle::Revoking {
                while guard.lifecycle == GrantLifecycle::Revoking {
                    guard = slot.changed.wait(guard).expect("grant slot poisoned");
                }
                if guard.lifecycle == GrantLifecycle::RevokeFailed {
                    let msg = guard
                        .teardown_error
                        .clone()
                        .unwrap_or_else(|| "harness teardown failed".to_string());
                    return Err(HarnessError::Io(std::io::Error::other(msg)));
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

            // Both `Active` and `RevokeFailed` transition to `Revoking` so a follow-up
            // `revoke_grant` actively retries any surviving runs whose prior teardown failed.
            guard.lifecycle = GrantLifecycle::Revoking;
            guard.teardown_error = None;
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
        let mut first_teardown_error: Option<HarnessError> = None;
        let mut surviving_run_ids: Vec<String> = Vec::new();
        for run_id in run_ids_to_kill {
            let run_state = self
                .runs
                .lock()
                .expect("runs lock poisoned")
                .get(&run_id)
                .cloned();
            if let Some(run_state) = run_state {
                match run_state.force_terminate_and_await_reap(true) {
                    Ok(TeardownOutcome::AbortedBeforeExec) => {
                        aborted_launches += 1;
                        self.runs
                            .lock()
                            .expect("runs lock poisoned")
                            .remove(&run_id);
                    }
                    Ok(TeardownOutcome::TerminatedRunning) => {
                        terminated_runs += 1;
                        self.runs
                            .lock()
                            .expect("runs lock poisoned")
                            .remove(&run_id);
                    }
                    Ok(TeardownOutcome::AlreadyReaped) => {
                        self.runs
                            .lock()
                            .expect("runs lock poisoned")
                            .remove(&run_id);
                    }
                    Err(err) => {
                        // Retain the run registration so subsequent revocation or
                        // termination retries teardown and refuses to acknowledge until
                        // cleanup is verified.
                        surviving_run_ids.push(run_id);
                        if first_teardown_error.is_none() {
                            first_teardown_error = Some(err);
                        }
                    }
                }
            }
        }

        {
            let mut guard = slot.state.lock().expect("grant slot poisoned");
            if let Some(err) = &first_teardown_error {
                for run_id in surviving_run_ids {
                    if !guard.active_run_ids.contains(&run_id) {
                        guard.active_run_ids.push(run_id);
                    }
                }
                guard.lifecycle = GrantLifecycle::RevokeFailed;
                guard.teardown_error = Some(err.to_string());
            } else {
                guard.lifecycle = GrantLifecycle::Revoked;
                guard.teardown_error = None;
            }
            slot.changed.notify_all();
        }

        if let Some(err) = first_teardown_error {
            return Err(err);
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
        let mut first_error: Option<HarnessError> = None;
        for run_state in matching {
            match run_state.force_terminate_and_await_reap(false) {
                Ok(TeardownOutcome::AlreadyReaped) => {
                    self.remove_run_registration(&run_state.run_id, run_state.grant_id.as_deref());
                }
                Ok(_) => {
                    terminated += 1;
                    self.remove_run_registration(&run_state.run_id, run_state.grant_id.as_deref());
                }
                Err(err) => {
                    // Retain failed run registration so subsequent terminate_installation /
                    // revoke_grant retries teardown instead of losing track of the live domain.
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
        if let Some(err) = first_error {
            return Err(err);
        }
        Ok(terminated)
    }

    /// Terminates and reaps every active harness tracked by this supervisor before
    /// replacing handles after a storage failure.
    pub fn terminate_all(&self) -> Result<usize> {
        let matching: Vec<Arc<ActiveRunState>> = {
            let runs = self.runs.lock().expect("runs lock poisoned");
            runs.values().cloned().collect()
        };
        let mut terminated = 0;
        let mut first_error: Option<HarnessError> = None;
        for run_state in matching {
            match run_state.force_terminate_and_await_reap(false) {
                Ok(TeardownOutcome::AlreadyReaped) => {
                    self.remove_run_registration(&run_state.run_id, run_state.grant_id.as_deref());
                }
                Ok(_) => {
                    terminated += 1;
                    self.remove_run_registration(&run_state.run_id, run_state.grant_id.as_deref());
                }
                Err(err) => {
                    if first_error.is_none() {
                        first_error = Some(err);
                    }
                }
            }
        }
        if let Some(err) = first_error {
            return Err(err);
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

#[cfg(test)]
mod teardown_failure_tests {
    use super::*;
    use crate::folder_grants::CreateFolderGrant;
    use std::time::{Duration, Instant};

    struct ScopedTmp(PathBuf);
    impl ScopedTmp {
        fn new(label: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "chariox-harness-unit-{label}-{}-{}",
                std::process::id(),
                generate_run_id()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for ScopedTmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn set_teardown_failure(supervisor: &HarnessSupervisor, run_id: &str, fail: bool) {
        let run_state = supervisor
            .runs
            .lock()
            .unwrap()
            .get(run_id)
            .cloned()
            .expect("active run present");
        let lc = run_state.lifecycle.lock().unwrap();
        match &*lc {
            RunLifecycle::Running { process, .. } => {
                process.domain().set_fail_teardown_for_test(fail);
            }
            RunLifecycle::WaitingForReap { domain }
            | RunLifecycle::TeardownFailed { domain, .. } => {
                domain.set_fail_teardown_for_test(fail);
            }
            other => panic!(
                "expected Running/WaitingForReap/TeardownFailed lifecycle, got {}",
                match other {
                    RunLifecycle::Parked { .. } => "Parked",
                    RunLifecycle::Running { .. } => "Running",
                    RunLifecycle::WaitingForReap { .. } => "WaitingForReap",
                    RunLifecycle::Publishing => "Publishing",
                    RunLifecycle::Terminating => "Terminating",
                    RunLifecycle::TeardownFailed { .. } => "TeardownFailed",
                    RunLifecycle::Reaped { .. } => "Reaped",
                }
            ),
        }
    }

    #[test]
    fn direct_cancel_teardown_failure_retains_run_until_retry_verifies_cleanup() {
        let tmp = ScopedTmp::new("cancel-fail");
        let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
        let workspace = tmp.path().join("workspace");
        let staging_root = tmp.path().join("staging");
        std::fs::create_dir_all(&workspace).unwrap();

        let grant = grants
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                label: "Cancel Fail".to_string(),
                root_path: workspace,
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();
        let supervisor = HarnessSupervisor::new(grants, staging_root.clone()).unwrap();
        let handle = supervisor
            .launch(HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(grant.grant_id.clone()),
                requires_write: false,
                app_data_dir: None,
                program: PathBuf::from("/bin/sh"),
                args: vec!["-c".to_string(), "exec sleep 30".to_string()],
                env: vec![],
            })
            .unwrap();

        let run_state = supervisor
            .runs
            .lock()
            .unwrap()
            .get(&handle.run_id)
            .cloned()
            .unwrap();
        set_teardown_failure(&supervisor, &handle.run_id, true);

        let started = Instant::now();
        let err = supervisor.cancel_run(&handle.run_id).unwrap_err();
        assert_eq!(err.code(), "IO_ERROR");
        assert!(
            err.to_string()
                .contains("injected harness teardown failure"),
            "unexpected error: {err}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "failed cancel_run must return promptly"
        );

        // Run MUST NOT be stranded in `Terminating` AND MUST NOT be dropped: it must stay
        // registered in `TeardownFailed` so subsequent `terminate_installation` and
        // `revoke_grant` retry teardown and refuse to acknowledge while cleanup is unverified.
        {
            let lc = run_state.lifecycle.lock().unwrap();
            assert!(
                matches!(&*lc, RunLifecycle::TeardownFailed { .. }),
                "run must transition to TeardownFailed after direct cancel teardown failure"
            );
        }
        assert!(
            supervisor.runs.lock().unwrap().contains_key(&handle.run_id),
            "failed run registration must be retained until teardown succeeds"
        );

        let retry_started = Instant::now();
        assert!(
            supervisor
                .terminate_installation("owner-1", "inst-1")
                .is_err(),
            "terminate_installation must retry and refuse while teardown still fails"
        );
        assert!(
            supervisor.revoke_grant("owner-1", &grant.grant_id).is_err(),
            "revoke_grant must retry and refuse while teardown still fails"
        );
        assert!(
            retry_started.elapsed() < Duration::from_secs(2),
            "retries against TeardownFailed must not hang"
        );
        assert!(
            supervisor.runs.lock().unwrap().contains_key(&handle.run_id),
            "run must stay registered after failed retries"
        );

        // Once the transient teardown failure clears, revoke_grant retries, terminates &
        // reaps the run cleanly, removes registration, cleans staging, and acknowledges.
        set_teardown_failure(&supervisor, &handle.run_id, false);
        let receipt = supervisor.revoke_grant("owner-1", &grant.grant_id).unwrap();
        assert_eq!(receipt.terminated_runs, 1);
        assert!(
            !supervisor.runs.lock().unwrap().contains_key(&handle.run_id),
            "run registration must be removed once teardown succeeds"
        );
        assert!(
            !staging_root.join(&handle.run_id).exists(),
            "staging directory must be cleaned up once teardown succeeds"
        );
    }

    #[test]
    fn failed_cancel_and_revoke_with_active_wait_run_return_promptly_and_retain_run() {
        let tmp = ScopedTmp::new("wait-cancel-fail");
        let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
        let workspace = tmp.path().join("workspace");
        let staging_root = tmp.path().join("staging");
        std::fs::create_dir_all(&workspace).unwrap();

        let grant = grants
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                label: "Wait Cancel Fail".to_string(),
                root_path: workspace,
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();
        let supervisor = HarnessSupervisor::new(grants, staging_root.clone()).unwrap();
        let handle = supervisor
            .launch(HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(grant.grant_id.clone()),
                requires_write: false,
                app_data_dir: None,
                program: PathBuf::from("/bin/sh"),
                args: vec!["-c".to_string(), "exec sleep 30".to_string()],
                env: vec![],
            })
            .unwrap();

        let run_state = supervisor
            .runs
            .lock()
            .unwrap()
            .get(&handle.run_id)
            .cloned()
            .unwrap();

        let sup_wait = supervisor.clone();
        let run_id_wait = handle.run_id.clone();
        let wait_thread = std::thread::spawn(move || sup_wait.wait_run(&run_id_wait));

        // Wait until `wait_run` owns the process (`WaitingForReap`).
        let enter_deadline = Instant::now() + Duration::from_secs(5);
        loop {
            {
                let lc = run_state.lifecycle.lock().unwrap();
                if matches!(*lc, RunLifecycle::WaitingForReap { .. }) {
                    break;
                }
            }
            assert!(
                Instant::now() < enter_deadline,
                "wait_run did not enter WaitingForReap"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        // Inject teardown failure BEFORE stopping the live `sleep 30` root.
        set_teardown_failure(&supervisor, &handle.run_id, true);

        // Neither `cancel_run` nor `revoke_grant` may block indefinitely waiting for `Reaped`,
        // and BOTH must retain the run registration.
        let t0 = Instant::now();
        let cancel_err = supervisor.cancel_run(&handle.run_id).unwrap_err();
        assert!(
            cancel_err
                .to_string()
                .contains("injected harness teardown failure"),
            "unexpected cancel_run error: {cancel_err}"
        );
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "cancel_run must return promptly when teardown fails before stopping root, took {:?}",
            t0.elapsed()
        );
        assert!(
            supervisor.runs.lock().unwrap().contains_key(&handle.run_id),
            "run registration must be retained after failed cancel_run on WaitingForReap"
        );

        let t1 = Instant::now();
        let revoke_err = supervisor
            .revoke_grant("owner-1", &grant.grant_id)
            .unwrap_err();
        assert!(
            revoke_err
                .to_string()
                .contains("injected harness teardown failure"),
            "unexpected revoke_grant error: {revoke_err}"
        );
        assert!(
            t1.elapsed() < Duration::from_secs(2),
            "revoke_grant must return promptly when teardown fails before stopping root, took {:?}",
            t1.elapsed()
        );
        assert!(
            supervisor.runs.lock().unwrap().contains_key(&handle.run_id),
            "run registration must be retained after failed revoke_grant on WaitingForReap"
        );

        // Clear failure and retry revocation: now terminates `sleep 30`, unblocks `wait_run`,
        // cleans up staging, removes registration, and succeeds.
        set_teardown_failure(&supervisor, &handle.run_id, false);
        let receipt = supervisor.revoke_grant("owner-1", &grant.grant_id).unwrap();
        assert_eq!(receipt.terminated_runs, 1);

        let wait_out = wait_thread
            .join()
            .expect("wait_run thread panicked")
            .unwrap();
        assert!(!wait_out.workspace_synced);
        assert!(
            !supervisor.runs.lock().unwrap().contains_key(&handle.run_id),
            "run registration must be removed after verified cleanup"
        );
        assert!(
            !staging_root.join(&handle.run_id).exists(),
            "staging directory must be cleaned up after verified cleanup"
        );
    }

    #[test]
    fn revocation_propagates_teardown_failure_instead_of_acknowledging_success() {
        let tmp = ScopedTmp::new("revoke-fail");
        let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
        let workspace = tmp.path().join("workspace");
        let staging_root = tmp.path().join("staging");
        std::fs::create_dir_all(&workspace).unwrap();

        let grant = grants
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                label: "Revoke Fail".to_string(),
                root_path: workspace,
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();
        let supervisor = HarnessSupervisor::new(grants, staging_root.clone()).unwrap();
        let handle = supervisor
            .launch(HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(grant.grant_id.clone()),
                requires_write: false,
                app_data_dir: None,
                program: PathBuf::from("/bin/sh"),
                args: vec!["-c".to_string(), "exec sleep 30".to_string()],
                env: vec![],
            })
            .unwrap();

        set_teardown_failure(&supervisor, &handle.run_id, true);

        let err = supervisor
            .revoke_grant("owner-1", &grant.grant_id)
            .unwrap_err();
        assert_eq!(err.code(), "IO_ERROR");
        assert!(
            err.to_string()
                .contains("injected harness teardown failure"),
            "revoke_grant must propagate teardown failure instead of returning Ok: {err}"
        );
        assert!(
            supervisor.runs.lock().unwrap().contains_key(&handle.run_id),
            "failed run registration must be retained for retry"
        );

        // A second/follow-up revoke_grant call must retry and still refuse while failure holds.
        let err2 = supervisor
            .revoke_grant("owner-1", &grant.grant_id)
            .unwrap_err();
        assert!(
            err2.to_string()
                .contains("injected harness teardown failure"),
            "subsequent revoke_grant must surface teardown failure while still failing: {err2}"
        );

        // Once failure clears, retry cleans up cleanly so no sleep process or staging leaks.
        set_teardown_failure(&supervisor, &handle.run_id, false);
        let receipt = supervisor.revoke_grant("owner-1", &grant.grant_id).unwrap();
        assert_eq!(receipt.terminated_runs, 1);
        assert!(
            !staging_root.join(&handle.run_id).exists(),
            "staging directory must be cleaned up once revocation teardown succeeds"
        );
    }

    #[test]
    fn post_root_exit_teardown_failure_with_live_descendant_returns_promptly_and_retains_run() {
        let tmp = ScopedTmp::new("post-root-fail");
        let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
        let workspace = tmp.path().join("workspace");
        let staging_root = tmp.path().join("staging");
        std::fs::create_dir_all(&workspace).unwrap();

        let grant = grants
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                label: "Post Root Fail".to_string(),
                root_path: workspace.clone(),
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();
        let supervisor = HarnessSupervisor::new(grants, staging_root.clone()).unwrap();

        // Harness spawns a detached `sleep 30` descendant (writing its PID to `desc.pid`),
        // then exits cleanly once `desc.pid` is written!
        let perl_script = concat!(
            "use POSIX qw(setsid); ",
            "my $p = fork(); die unless defined $p; ",
            "if ($p == 0) { ",
            "  setsid(); ",
            "  my $g = fork(); die unless defined $g; ",
            "  if ($g == 0) { ",
            "    open my $fh, '>', 'desc.pid' or die; ",
            "    print $fh $$; close $fh; ",
            "    exec '/bin/sleep', '30'; ",
            "  } ",
            "  exit 0; ",
            "} ",
            "while (!-s 'desc.pid') { select(undef, undef, undef, 0.01); } ",
            "exit 0;"
        );
        let handle = supervisor
            .launch(HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(grant.grant_id.clone()),
                requires_write: true,
                app_data_dir: None,
                program: PathBuf::from("/usr/bin/perl"),
                args: vec!["-e".to_string(), perl_script.to_string()],
                env: vec![],
            })
            .unwrap();

        #[cfg(target_os = "macos")]
        let pid_file = staging_root.join(&handle.run_id).join("desc.pid");
        #[cfg(not(target_os = "macos"))]
        let pid_file = workspace.join("desc.pid");

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut desc_pid: Option<u32> = None;
        while Instant::now() < deadline {
            if let Ok(raw) = std::fs::read_to_string(&pid_file) {
                if let Ok(pid) = raw.trim().parse::<u32>() {
                    desc_pid = Some(pid);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let desc_pid = desc_pid.expect("detached descendant wrote desc.pid");

        // Inject teardown failure BEFORE `wait_run` collects root exit and attempts descendant
        // teardown. On Linux, `wait_run` MUST NOT block on `waitpid(subreaper)` while the live
        // descendant prevents the subreaper from exiting; it must return promptly and retain
        // the run in `TeardownFailed`.
        set_teardown_failure(&supervisor, &handle.run_id, true);

        let started = Instant::now();
        let err = supervisor.wait_run(&handle.run_id).unwrap_err();
        assert!(
            err.to_string()
                .contains("injected harness teardown failure"),
            "unexpected wait_run error: {err}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "wait_run blocked after failed post-root descendant teardown ({:?})",
            started.elapsed()
        );
        assert!(
            supervisor.runs.lock().unwrap().contains_key(&handle.run_id),
            "run registration must be retained in TeardownFailed after failed post-root teardown"
        );
        assert_eq!(
            unsafe { libc::kill(desc_pid as libc::pid_t, 0) },
            0,
            "detached descendant {desc_pid} should still be alive while teardown failed"
        );

        // Clear teardown failure and retry via `revoke_grant`: must kill & reap the live
        // descendant (and Linux subreaper), remove registration, clean staging, and succeed.
        set_teardown_failure(&supervisor, &handle.run_id, false);
        let receipt = supervisor.revoke_grant("owner-1", &grant.grant_id).unwrap();
        assert_eq!(receipt.terminated_runs, 1);
        assert!(
            !supervisor.runs.lock().unwrap().contains_key(&handle.run_id),
            "run registration must be removed after verified cleanup"
        );
        assert!(
            !staging_root.join(&handle.run_id).exists(),
            "staging directory must be cleaned up after verified cleanup"
        );
        assert_ne!(
            unsafe { libc::kill(desc_pid as libc::pid_t, 0) },
            0,
            "detached descendant {desc_pid} must be dead after retry teardown succeeds"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_false_empty_scan_with_live_adopted_child_returns_error_promptly_instead_of_blocking() {
        fn set_false_empty(supervisor: &HarnessSupervisor, run_id: &str, empty: bool) {
            let run_state = supervisor
                .runs
                .lock()
                .unwrap()
                .get(run_id)
                .cloned()
                .expect("active run present");
            let lc = run_state.lifecycle.lock().unwrap();
            match &*lc {
                RunLifecycle::Running { process, .. } => {
                    process.domain().set_false_empty_scan_for_test(empty);
                }
                RunLifecycle::WaitingForReap { domain }
                | RunLifecycle::TeardownFailed { domain, .. } => {
                    domain.set_false_empty_scan_for_test(empty);
                }
                _ => panic!("unexpected lifecycle for false_empty_scan test"),
            }
        }

        let tmp = ScopedTmp::new("linux-false-empty-scan");
        let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
        let ws1 = tmp.path().join("ws1");
        let ws2 = tmp.path().join("ws2");
        let staging_root = tmp.path().join("staging");
        std::fs::create_dir_all(&ws1).unwrap();
        std::fs::create_dir_all(&ws2).unwrap();

        let grant1 = grants
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                label: "False Empty Wait".to_string(),
                root_path: ws1.clone(),
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();
        let grant2 = grants
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                label: "False Empty Cancel".to_string(),
                root_path: ws2.clone(),
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();
        let supervisor = HarnessSupervisor::new(grants, staging_root).unwrap();

        let perl_script = concat!(
            "use POSIX qw(setsid); ",
            "my $p = fork(); die unless defined $p; ",
            "if ($p == 0) { ",
            "  setsid(); ",
            "  my $g = fork(); die unless defined $g; ",
            "  if ($g == 0) { ",
            "    open my $fh, '>', 'adopted.pid' or die; ",
            "    print $fh $$; close $fh; ",
            "    exec '/bin/sleep', '30'; ",
            "  } ",
            "  exit 0; ",
            "} ",
            "while (!-s 'adopted.pid') { select(undef, undef, undef, 0.01); } ",
            "exit 0;"
        );

        // Case 1 (`wait_run` path): false-empty scan misses live adopted child -> bounded
        // subreaper reap MUST fail promptly (< 2s) and retain run in `TeardownFailed`.
        let h1 = supervisor
            .launch(HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(grant1.grant_id.clone()),
                requires_write: true,
                app_data_dir: None,
                program: PathBuf::from("/usr/bin/perl"),
                args: vec!["-e".to_string(), perl_script.to_string()],
                env: vec![],
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut pid1 = None;
        while Instant::now() < deadline {
            if let Ok(raw) = std::fs::read_to_string(ws1.join("adopted.pid")) {
                if let Ok(p) = raw.trim().parse::<u32>() {
                    pid1 = Some(p);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let pid1 = pid1.expect("adopted child 1 wrote pid");

        set_false_empty(&supervisor, &h1.run_id, true);
        let t0 = Instant::now();
        let err1 = supervisor.wait_run(&h1.run_id).unwrap_err();
        assert!(
            t0.elapsed() < Duration::from_secs(3),
            "wait_run hung on false-empty scan with live adopted child ({:?})",
            t0.elapsed()
        );
        assert!(
            err1.to_string().contains("did not exit within reap bound"),
            "unexpected error on false-empty wait_run: {err1}"
        );
        assert!(supervisor.runs.lock().unwrap().contains_key(&h1.run_id));

        set_false_empty(&supervisor, &h1.run_id, false);
        let r1 = supervisor
            .revoke_grant("owner-1", &grant1.grant_id)
            .unwrap();
        assert_eq!(r1.terminated_runs, 1);
        assert_ne!(unsafe { libc::kill(pid1 as libc::pid_t, 0) }, 0);

        // Case 2 (`cancel_run` / `terminate_and_wait` path): false-empty scan misses live
        // adopted child -> bounded subreaper reap MUST fail promptly (< 2s) and retain run.
        let h2 = supervisor
            .launch(HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(grant2.grant_id.clone()),
                requires_write: true,
                app_data_dir: None,
                program: PathBuf::from("/usr/bin/perl"),
                args: vec!["-e".to_string(), perl_script.to_string()],
                env: vec![],
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut pid2 = None;
        while Instant::now() < deadline {
            if let Ok(raw) = std::fs::read_to_string(ws2.join("adopted.pid")) {
                if let Ok(p) = raw.trim().parse::<u32>() {
                    pid2 = Some(p);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let pid2 = pid2.expect("adopted child 2 wrote pid");

        set_false_empty(&supervisor, &h2.run_id, true);
        let t1 = Instant::now();
        let err2 = supervisor.cancel_run(&h2.run_id).unwrap_err();
        assert!(
            t1.elapsed() < Duration::from_secs(3),
            "cancel_run hung on false-empty scan with live adopted child ({:?})",
            t1.elapsed()
        );
        assert!(
            err2.to_string().contains("did not exit within reap bound"),
            "unexpected error on false-empty cancel_run: {err2}"
        );
        assert!(supervisor.runs.lock().unwrap().contains_key(&h2.run_id));

        set_false_empty(&supervisor, &h2.run_id, false);
        let r2 = supervisor
            .revoke_grant("owner-1", &grant2.grant_id)
            .unwrap();
        assert_eq!(r2.terminated_runs, 1);
        assert_ne!(unsafe { libc::kill(pid2 as libc::pid_t, 0) }, 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_abnormal_subreaper_death_with_adopted_descendant_fails_closed_and_retains_failure_across_retries(
    ) {
        let tmp = ScopedTmp::new("linux-abnormal-subreaper");
        let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
        let workspace = tmp.path().join("workspace");
        let staging_root = tmp.path().join("staging");
        std::fs::create_dir_all(&workspace).unwrap();

        let grant = grants
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                label: "Abnormal Subreaper".to_string(),
                root_path: workspace.clone(),
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();
        let supervisor = HarnessSupervisor::new(grants, staging_root).unwrap();

        // Spawn a harness that creates a detached `setsid()` + double-forked `sleep 30`
        // descendant (writing `orphan.pid`) and then exits cleanly so the descendant is
        // adopted by the per-run subreaper `S`.
        let perl_script = concat!(
            "use POSIX qw(setsid); ",
            "my $p = fork(); die unless defined $p; ",
            "if ($p == 0) { ",
            "  setsid(); ",
            "  my $g = fork(); die unless defined $g; ",
            "  if ($g == 0) { ",
            "    open my $fh, '>', 'orphan.pid' or die; ",
            "    print $fh $$; close $fh; ",
            "    exec '/bin/sleep', '30'; ",
            "  } ",
            "  exit 0; ",
            "} ",
            "while (!-s 'orphan.pid') { select(undef, undef, undef, 0.01); } ",
            "exit 0;"
        );
        let handle = supervisor
            .launch(HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(grant.grant_id.clone()),
                requires_write: true,
                app_data_dir: None,
                program: PathBuf::from("/usr/bin/perl"),
                args: vec!["-e".to_string(), perl_script.to_string()],
                env: vec![],
            })
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut orphan_pid: Option<u32> = None;
        while Instant::now() < deadline {
            if let Ok(raw) = std::fs::read_to_string(workspace.join("orphan.pid")) {
                if let Ok(p) = raw.trim().parse::<u32>() {
                    orphan_pid = Some(p);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let orphan_pid = orphan_pid.expect("detached descendant wrote orphan.pid");
        // Give root a brief moment to finish exiting so `orphan_pid` is adopted by `S`.
        std::thread::sleep(Duration::from_millis(60));

        // Clear any optional cgroup on this domain so we deterministically test the
        // subreaper-only path, then kill the subreaper abnormally with SIGKILL so the
        // adopted descendant reparents to PID 1 unobserved!
        let sr_pid = {
            let run_state = supervisor
                .runs
                .lock()
                .unwrap()
                .get(&handle.run_id)
                .cloned()
                .unwrap();
            let lc = run_state.lifecycle.lock().unwrap();
            let RunLifecycle::Running { process, .. } = &*lc else {
                panic!("expected Running lifecycle");
            };
            let domain = process.domain();
            domain.clear_cgroup_for_test();
            domain
                .subreaper_pid_for_test()
                .expect("subreaper pid present")
        };
        assert_eq!(
            unsafe { libc::kill(sr_pid as libc::pid_t, libc::SIGKILL) },
            0
        );
        std::thread::sleep(Duration::from_millis(50));

        // 1. First `cancel_run` MUST fail closed (never acknowledge `Ok`) and retain the run
        //    in `supervisor.runs` (`TeardownFailed`).
        let err1 = supervisor.cancel_run(&handle.run_id).unwrap_err();
        assert!(
            err1.to_string().contains("subreaper exited abnormally"),
            "cancel_run must fail closed on abnormal subreaper death, got: {err1}"
        );
        assert!(
            supervisor.runs.lock().unwrap().contains_key(&handle.run_id),
            "run registration must be retained after abnormal subreaper death"
        );

        // 2. Follow-up `cancel_run` AND `revoke_grant` retries MUST ALSO fail closed and
        //    retain the failure across retries (never dropping the run on retry).
        let err2 = supervisor.cancel_run(&handle.run_id).unwrap_err();
        assert!(
            err2.to_string().contains("subreaper exited abnormally"),
            "retry cancel_run must retain abnormal subreaper failure, got: {err2}"
        );
        let err3 = supervisor
            .revoke_grant("owner-1", &grant.grant_id)
            .unwrap_err();
        assert!(
            err3.to_string().contains("subreaper exited abnormally"),
            "retry revoke_grant must retain abnormal subreaper failure, got: {err3}"
        );
        assert!(
            supervisor.runs.lock().unwrap().contains_key(&handle.run_id),
            "run registration must remain retained across retries while abnormal subreaper death is unresolved"
        );

        // Clean up the test's detached sleep process so zero processes leak.
        unsafe {
            libc::kill(orphan_pid as libc::pid_t, libc::SIGKILL);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn first_publish_uncertain_sync_failure_preserves_staging_for_wait_and_cancel() {
        struct SyncResetGuard;
        impl Drop for SyncResetGuard {
            fn drop(&mut self) {
                crate::folder_grants::set_inject_post_publish_sync_failure_for_test(false);
            }
        }

        let tmp = ScopedTmp::new("first-publish-uncertain");
        let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
        let workspace = tmp.path().join("workspace");
        let staging_root = tmp.path().join("staging");
        std::fs::create_dir_all(&workspace).unwrap();

        let grant = grants
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                label: "First Publish Uncertain".to_string(),
                root_path: workspace.clone(),
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();
        let supervisor = HarnessSupervisor::new(grants, staging_root).unwrap();

        // Harness creates a SINGLE file (`published_any == false` when it runs!).
        let handle = supervisor
            .launch(HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(grant.grant_id),
                requires_write: true,
                app_data_dir: None,
                program: PathBuf::from("/bin/sh"),
                args: vec![
                    "-c".to_string(),
                    "printf 'first-file-payload' > ./first-only.txt".to_string(),
                ],
                env: vec![],
            })
            .unwrap();

        let entered_publishing = Arc::new((Mutex::new(false), Condvar::new()));
        let release_publishing = Arc::new((Mutex::new(false), Condvar::new()));
        let entered_t = Arc::clone(&entered_publishing);
        let release_t = Arc::clone(&release_publishing);
        let sup_waiter = supervisor.clone();
        let run_id_waiter = handle.run_id.clone();

        let waiter = std::thread::spawn(move || {
            let _reset = SyncResetGuard;
            sup_waiter.wait_run_with_publish_hook(&run_id_waiter, move || {
                {
                    let (lock, cv) = &*entered_t;
                    *lock.lock().unwrap() = true;
                    cv.notify_all();
                }
                let (lock, cv) = &*release_t;
                let mut go = lock.lock().unwrap();
                while !*go {
                    go = cv.wait(go).unwrap();
                }
                // Inject post-rename directory fsync failure (`PublishedSyncUncertain`) on
                // the VERY FIRST mutation while `published_any == false`!
                crate::folder_grants::set_inject_post_publish_sync_failure_for_test(true);
            })
        });

        {
            let (lock, cv) = &*entered_publishing;
            let mut entered = lock.lock().unwrap();
            while !*entered {
                entered = cv.wait(entered).unwrap();
            }
        }

        let sup_canceller = supervisor.clone();
        let run_id_canceller = handle.run_id.clone();
        let canceller = std::thread::spawn(move || sup_canceller.cancel_run(&run_id_canceller));
        std::thread::sleep(Duration::from_millis(60));

        {
            let (lock, cv) = &*release_publishing;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }

        let wait_err = waiter.join().unwrap().unwrap_err();
        let cancel_err = canceller.join().unwrap().unwrap_err();

        // The first file's atomic rename DID publish to host before fsync failed.
        assert_eq!(
            std::fs::read(workspace.join("first-only.txt")).unwrap(),
            b"first-file-payload"
        );

        for (label, err) in [("wait_run", wait_err), ("cancel_run", cancel_err)] {
            assert_eq!(
                err.code(),
                "SYNC_BACK_PARTIAL_FAILURE",
                "{label}: expected SYNC_BACK_PARTIAL_FAILURE on uncertain first publish, got {err:?}"
            );
            assert!(
                err.is_post_publish_uncertain(),
                "{label}: uncertain first publish must set is_post_publish_uncertain() == true"
            );
            match err {
                HarnessError::SyncBackPartialFailure {
                    failed_path,
                    preserved_staging_dir,
                    reason,
                } => {
                    assert_eq!(failed_path, "first-only.txt", "{label}");
                    assert!(
                        reason.contains("PUBLISHED_SYNC_UNCERTAIN"),
                        "{label}: reason must preserve underlying uncertainty: {reason}"
                    );
                    assert!(
                        preserved_staging_dir.exists(),
                        "{label}: staging directory must be preserved on uncertain first publish"
                    );
                    assert_eq!(
                        std::fs::read(preserved_staging_dir.join("first-only.txt")).unwrap(),
                        b"first-file-payload",
                        "{label}: staged file must remain intact inside preserved staging dir"
                    );
                }
                other => panic!("{label}: expected SyncBackPartialFailure, got {other:?}"),
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn row_2456_linux_busy_machine_churn_does_not_fail_teardown_or_shadow_abnormal_subreaper() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct ProcessChurnGuard {
            stop: Arc<AtomicBool>,
            workers: Vec<std::thread::JoinHandle<()>>,
        }

        impl ProcessChurnGuard {
            fn start(worker_count: usize) -> Self {
                let stop = Arc::new(AtomicBool::new(false));
                let mut workers = Vec::with_capacity(worker_count);
                for _ in 0..worker_count {
                    let stop_worker = Arc::clone(&stop);
                    workers.push(std::thread::spawn(move || {
                        while !stop_worker.load(Ordering::Relaxed) {
                            if let Ok(mut child) = std::process::Command::new("/bin/true").spawn() {
                                let _ = child.wait();
                            }
                        }
                    }));
                }
                std::thread::sleep(Duration::from_millis(30));
                Self { stop, workers }
            }
        }

        impl Drop for ProcessChurnGuard {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::Relaxed);
                for worker in self.workers.drain(..) {
                    let _ = worker.join();
                }
            }
        }

        struct PidCleanupGuard(Option<u32>);
        impl Drop for PidCleanupGuard {
            fn drop(&mut self) {
                if let Some(pid) = self.0.take() {
                    unsafe {
                        libc::kill(pid as libc::pid_t, libc::SIGKILL);
                    }
                }
            }
        }

        let _churn = ProcessChurnGuard::start(6);

        let tmp = ScopedTmp::new("row2456-busy-churn");
        let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
        let workspace = tmp.path().join("workspace");
        let staging_root = tmp.path().join("staging");
        std::fs::create_dir_all(&workspace).unwrap();
        let grant = grants
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                label: "Busy Machine Churn".to_string(),
                root_path: workspace.clone(),
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();
        let supervisor = HarnessSupervisor::new(grants, staging_root).unwrap();

        // Part A: Normal harness with a detached `setsid()` helper cancelled under heavy
        // unrelated process churn must still tear down cleanly.
        let normal_script = concat!(
            "use POSIX qw(setsid); ",
            "my $p = fork(); die unless defined $p; ",
            "if ($p == 0) { ",
            "  setsid(); ",
            "  my $g = fork(); die unless defined $g; ",
            "  if ($g == 0) { ",
            "    open my $fh, '>', 'helper.pid' or die; ",
            "    print $fh $$; close $fh; ",
            "    exec '/bin/sleep', '30'; ",
            "  } ",
            "  exit 0; ",
            "} ",
            "exec '/bin/sleep', '30';"
        );
        let normal_handle = supervisor
            .launch(HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(grant.grant_id.clone()),
                requires_write: true,
                app_data_dir: None,
                program: PathBuf::from("/usr/bin/perl"),
                args: vec!["-e".to_string(), normal_script.to_string()],
                env: vec![],
            })
            .unwrap();
        let helper_deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < helper_deadline && !workspace.join("helper.pid").exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            workspace.join("helper.pid").exists(),
            "detached helper should have started before cancellation"
        );
        supervisor
            .cancel_run(&normal_handle.run_id)
            .expect("normal cancel_run under unrelated process churn must succeed");

        // Part B: Exact Row 2456 path — abnormal subreaper death with adopted descendant
        // under active unrelated process churn MUST retain `"subreaper exited abnormally"`
        // across cancel_run and revoke_grant retries (never failing with
        // `"disappearing candidates"`).
        let perl_script = concat!(
            "use POSIX qw(setsid); ",
            "my $p = fork(); die unless defined $p; ",
            "if ($p == 0) { ",
            "  setsid(); ",
            "  my $g = fork(); die unless defined $g; ",
            "  if ($g == 0) { ",
            "    open my $fh, '>', 'orphan.pid' or die; ",
            "    print $fh $$; close $fh; ",
            "    exec '/bin/sleep', '30'; ",
            "  } ",
            "  exit 0; ",
            "} ",
            "while (!-s 'orphan.pid') { select(undef, undef, undef, 0.01); } ",
            "exit 0;"
        );
        let handle = supervisor
            .launch(HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(grant.grant_id.clone()),
                requires_write: true,
                app_data_dir: None,
                program: PathBuf::from("/usr/bin/perl"),
                args: vec!["-e".to_string(), perl_script.to_string()],
                env: vec![],
            })
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut orphan_pid: Option<u32> = None;
        while Instant::now() < deadline {
            if let Ok(raw) = std::fs::read_to_string(workspace.join("orphan.pid")) {
                if let Ok(p) = raw.trim().parse::<u32>() {
                    orphan_pid = Some(p);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _orphan_cleanup = PidCleanupGuard(Some(
            orphan_pid.expect("detached descendant wrote orphan.pid"),
        ));
        std::thread::sleep(Duration::from_millis(60));

        let sr_pid = {
            let run_state = supervisor
                .runs
                .lock()
                .unwrap()
                .get(&handle.run_id)
                .cloned()
                .unwrap();
            let lc = run_state.lifecycle.lock().unwrap();
            let RunLifecycle::Running { process, .. } = &*lc else {
                panic!("expected Running lifecycle");
            };
            let domain = process.domain();
            domain.clear_cgroup_for_test();
            domain
                .subreaper_pid_for_test()
                .expect("subreaper pid present")
        };
        assert_eq!(
            unsafe { libc::kill(sr_pid as libc::pid_t, libc::SIGKILL) },
            0
        );
        std::thread::sleep(Duration::from_millis(50));

        let err1 = supervisor.cancel_run(&handle.run_id).unwrap_err();
        assert!(
            err1.to_string().contains("subreaper exited abnormally"),
            "first cancel_run under churn must fail closed with abnormal subreaper death, got: {err1}"
        );
        let err2 = supervisor.cancel_run(&handle.run_id).unwrap_err();
        assert!(
            err2.to_string().contains("subreaper exited abnormally"),
            "retry cancel_run under churn must retain abnormal subreaper failure, got: {err2}"
        );
        let err3 = supervisor
            .revoke_grant("owner-1", &grant.grant_id)
            .unwrap_err();
        assert!(
            err3.to_string().contains("subreaper exited abnormally"),
            "retry revoke_grant under churn must retain abnormal subreaper failure, got: {err3}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn row_2456_linux_abnormal_subreaper_retry_retains_reason_even_when_domain_scan_fails() {
        struct PidCleanupGuard(Option<u32>);
        impl Drop for PidCleanupGuard {
            fn drop(&mut self) {
                if let Some(pid) = self.0.take() {
                    unsafe {
                        libc::kill(pid as libc::pid_t, libc::SIGKILL);
                    }
                }
            }
        }

        let tmp = ScopedTmp::new("row2456-abnormal-retry-scan-fail");
        let grants = FolderGrantStore::open(&tmp.path().join("grants.sqlite")).unwrap();
        let workspace = tmp.path().join("workspace");
        let staging_root = tmp.path().join("staging");
        std::fs::create_dir_all(&workspace).unwrap();
        let grant = grants
            .create_grant(CreateFolderGrant {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                label: "Abnormal Subreaper Scan Fail".to_string(),
                root_path: workspace.clone(),
                access_mode: FolderAccessMode::ReadWrite,
            })
            .unwrap();
        let supervisor = HarnessSupervisor::new(grants, staging_root).unwrap();

        let perl_script = concat!(
            "use POSIX qw(setsid); ",
            "my $p = fork(); die unless defined $p; ",
            "if ($p == 0) { ",
            "  setsid(); ",
            "  my $g = fork(); die unless defined $g; ",
            "  if ($g == 0) { ",
            "    open my $fh, '>', 'orphan.pid' or die; ",
            "    print $fh $$; close $fh; ",
            "    exec '/bin/sleep', '30'; ",
            "  } ",
            "  exit 0; ",
            "} ",
            "while (!-s 'orphan.pid') { select(undef, undef, undef, 0.01); } ",
            "exit 0;"
        );
        let handle = supervisor
            .launch(HarnessRunRequest {
                owner_id: "owner-1".to_string(),
                installation_id: "inst-1".to_string(),
                scope: HarnessScope::ApprovedFolders,
                grant_id: Some(grant.grant_id.clone()),
                requires_write: true,
                app_data_dir: None,
                program: PathBuf::from("/usr/bin/perl"),
                args: vec!["-e".to_string(), perl_script.to_string()],
                env: vec![],
            })
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut orphan_pid: Option<u32> = None;
        while Instant::now() < deadline {
            if let Ok(raw) = std::fs::read_to_string(workspace.join("orphan.pid")) {
                if let Ok(p) = raw.trim().parse::<u32>() {
                    orphan_pid = Some(p);
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _orphan_cleanup = PidCleanupGuard(Some(
            orphan_pid.expect("detached descendant wrote orphan.pid"),
        ));
        std::thread::sleep(Duration::from_millis(60));

        let sr_pid = {
            let run_state = supervisor
                .runs
                .lock()
                .unwrap()
                .get(&handle.run_id)
                .cloned()
                .unwrap();
            let lc = run_state.lifecycle.lock().unwrap();
            let RunLifecycle::Running { process, .. } = &*lc else {
                panic!("expected Running lifecycle");
            };
            let domain = process.domain();
            domain.clear_cgroup_for_test();
            domain
                .subreaper_pid_for_test()
                .expect("subreaper pid present")
        };
        assert_eq!(
            unsafe { libc::kill(sr_pid as libc::pid_t, libc::SIGKILL) },
            0
        );
        std::thread::sleep(Duration::from_millis(50));

        let err1 = supervisor.cancel_run(&handle.run_id).unwrap_err();
        assert!(
            err1.to_string().contains("subreaper exited abnormally"),
            "first cancel_run must record abnormal subreaper death, got: {err1}"
        );

        // Even if a subsequent domain scan fails (e.g. transient /proc error or surviving
        // process), retries MUST still fail closed and retain the abnormal subreaper reason.
        set_teardown_failure(&supervisor, &handle.run_id, true);
        let err2 = supervisor.cancel_run(&handle.run_id).unwrap_err();
        assert!(
            err2.to_string().contains("subreaper exited abnormally"),
            "retry cancel_run must retain abnormal subreaper failure despite domain scan error, got: {err2}"
        );
        let err3 = supervisor
            .revoke_grant("owner-1", &grant.grant_id)
            .unwrap_err();
        assert!(
            err3.to_string().contains("subreaper exited abnormally"),
            "retry revoke_grant must retain abnormal subreaper failure despite domain scan error, got: {err3}"
        );
    }
}
