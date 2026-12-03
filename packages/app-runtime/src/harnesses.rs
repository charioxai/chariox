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
//! workspace side effects, and every active harness is terminated and reaped before
//! revocation is acknowledged.

mod containment;
mod process;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::folder_grants::{FolderAccessMode, FolderGrantError, FolderGrantStore};

use containment::{PreparedWorkspace, WorkspaceSyncOutcome};
use process::ManagedHarnessProcess;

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

struct RunParts {
    process: ManagedHarnessProcess,
    workspace: PreparedWorkspace,
}

struct ActiveRunState {
    run_id: String,
    owner_id: String,
    installation_id: String,
    grant_id: Option<String>,
    pid: Mutex<Option<u32>>,
    parts: Mutex<Option<RunParts>>,
    terminated_by_revocation: AtomicBool,
    reaped: Mutex<bool>,
    reaped_cv: Condvar,
}

impl ActiveRunState {
    fn new(
        run_id: String,
        owner_id: String,
        installation_id: String,
        grant_id: Option<String>,
    ) -> Self {
        Self {
            run_id,
            owner_id,
            installation_id,
            grant_id,
            pid: Mutex::new(None),
            parts: Mutex::new(None),
            terminated_by_revocation: AtomicBool::new(false),
            reaped: Mutex::new(false),
            reaped_cv: Condvar::new(),
        }
    }

    fn populate(&self, process: ManagedHarnessProcess, workspace: PreparedWorkspace) {
        *self.pid.lock().expect("pid lock poisoned") = Some(process.pid());
        *self.parts.lock().expect("parts lock poisoned") = Some(RunParts { process, workspace });
        self.reaped_cv.notify_all();
    }

    fn mark_reaped(&self) {
        *self.reaped.lock().expect("reaped lock poisoned") = true;
        self.reaped_cv.notify_all();
    }

    fn is_reaped(&self) -> bool {
        *self.reaped.lock().expect("reaped lock poisoned")
    }

    /// Terminates this run (whether `wait_run` is concurrently blocked on `child.wait()` or not)
    /// and blocks until the process is completely reaped and staging is cleaned up.
    fn force_terminate_and_await_reap(&self, by_revocation: bool) -> bool {
        if by_revocation {
            self.terminated_by_revocation.store(true, Ordering::SeqCst);
        }
        // Wait briefly if the launcher is between barrier release and `populate(...)`.
        {
            let mut reaped = self.reaped.lock().expect("reaped lock poisoned");
            while !*reaped && self.pid.lock().expect("pid lock poisoned").is_none() {
                let (next, timed_out) = self
                    .reaped_cv
                    .wait_timeout(reaped, Duration::from_millis(50))
                    .expect("reaped lock poisoned");
                reaped = next;
                if timed_out.timed_out() && self.pid.lock().expect("pid lock poisoned").is_none() {
                    break;
                }
            }
            if *reaped {
                return false;
            }
        }

        // Case 1: Nobody has taken `parts` yet — we own the Child and reap it directly.
        if let Some(mut parts) = self.parts.lock().expect("parts lock poisoned").take() {
            let _ = parts.process.terminate_and_wait();
            parts.workspace.cleanup();
            self.mark_reaped();
            return true;
        }

        // Case 2: Another thread (`wait_run`) already holds `Child` and is blocked in `waitpid`.
        // Signal the exact positive PID (`SIGTERM` -> grace -> `SIGKILL`) and wait until reaped.
        if let Some(pid) = *self.pid.lock().expect("pid lock poisoned") {
            let raw_pid = pid as libc::pid_t;
            if raw_pid > 1 {
                unsafe {
                    libc::kill(raw_pid, libc::SIGTERM);
                }
                let deadline = Instant::now() + Duration::from_millis(500);
                let mut reaped = self.reaped.lock().expect("reaped lock poisoned");
                while !*reaped && Instant::now() < deadline {
                    let (next, _) = self
                        .reaped_cv
                        .wait_timeout(reaped, Duration::from_millis(20))
                        .expect("reaped lock poisoned");
                    reaped = next;
                }
                if !*reaped {
                    unsafe {
                        libc::kill(raw_pid, libc::SIGKILL);
                    }
                    while !*reaped {
                        reaped = self.reaped_cv.wait(reaped).expect("reaped lock poisoned");
                    }
                }
                return true;
            }
        }
        false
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
        self.launch_with_pre_exec_hook(req, || {})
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
                let run_state = Arc::new(ActiveRunState::new(
                    run_id.clone(),
                    req.owner_id,
                    req.installation_id,
                    None,
                ));
                run_state.populate(managed, workspace);
                self.runs
                    .lock()
                    .expect("runs lock poisoned")
                    .insert(run_id.clone(), run_state);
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

                // Allow deterministic testing of revocation racing right before barrier release.
                pre_exec_hook();

                // Step 4: Re-acquire per-grant lock. Only if grant is still Active and identity
                // still matches do we register the run as active and release the pre-`exec` barrier.
                let run_state = Arc::new(ActiveRunState::new(
                    run_id.clone(),
                    req.owner_id.clone(),
                    req.installation_id.clone(),
                    Some(grant_id.clone()),
                ));
                {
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

                    // Register active run BEFORE releasing barrier so any concurrent revocation
                    // sees this run and tears it down before acknowledging.
                    guard.active_run_ids.push(run_id.clone());
                    guard.pending_launches = guard.pending_launches.saturating_sub(1);
                    pending_guard.mark_committed();
                    self.runs
                        .lock()
                        .expect("runs lock poisoned")
                        .insert(run_id.clone(), Arc::clone(&run_state));
                    slot.changed.notify_all();
                }

                // Release pre-`exec` barrier -> child proceeds to `execve`.
                let managed = match parked.release_exec() {
                    Ok(proc) => proc,
                    Err(err) => {
                        run_state.mark_reaped();
                        self.remove_run_registration(&run_id, Some(&grant_id));
                        workspace.cleanup();
                        return Err(err);
                    }
                };
                let pid = managed.pid();
                run_state.populate(managed, workspace);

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
    /// through the verified `FolderGrantStore` broker (if `ReadWrite`), and cleans up staging.
    pub fn wait_run(&self, run_id: &str) -> Result<HarnessRunOutput> {
        let run_state = self
            .runs
            .lock()
            .expect("runs lock poisoned")
            .get(run_id)
            .cloned()
            .ok_or(HarnessError::RunNotFound)?;
        let Some(mut parts) = run_state.parts.lock().expect("parts lock poisoned").take() else {
            return Err(HarnessError::RunNotFound);
        };
        let proc_out = parts.process.wait_output()?;
        let revoked = run_state.terminated_by_revocation.load(Ordering::SeqCst);
        let sync_result = if !revoked {
            if let Some(grant_id) = &run_state.grant_id {
                parts.workspace.sync_back_if_needed(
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
        parts.workspace.cleanup();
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

    /// Terminates a single running harness (`SIGTERM` -> `SIGKILL` + `waitpid`), discards
    /// any unsynced staging changes, and cleans up staging.
    pub fn cancel_run(&self, run_id: &str) -> Result<HarnessRunOutput> {
        let run_state = self
            .runs
            .lock()
            .expect("runs lock poisoned")
            .get(run_id)
            .cloned()
            .ok_or(HarnessError::RunNotFound)?;
        if let Some(mut parts) = run_state.parts.lock().expect("parts lock poisoned").take() {
            let proc_out = parts.process.terminate_and_wait()?;
            parts.workspace.cleanup();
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
    /// 1. Transitions the grant to `Revoking` and marks it revoked in SQLite immediately.
    /// 2. Aborts and waits for every pending launch at the pre-`exec` barrier (`pending_launches == 0`).
    /// 3. Terminates (`SIGTERM` -> `SIGKILL`) and fully reaps every active harness holding that grant.
    /// 4. Transitions the grant to `Revoked` and only then acknowledges revocation.
    pub fn revoke_grant(&self, owner_id: &str, grant_id: &str) -> Result<RevocationReceipt> {
        let slot = self.slot_for(grant_id);
        let run_ids_to_kill: Vec<String>;
        let aborted_launches: usize;
        {
            let mut guard = slot.state.lock().expect("grant slot poisoned");
            if guard.lifecycle == GrantLifecycle::Active {
                guard.lifecycle = GrantLifecycle::Revoking;
            }
            // Persist revocation in SQLite immediately so all broker calls & new opens fail closed.
            self.grants
                .revoke(owner_id, grant_id)
                .map_err(map_folder_error)?;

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
                if !run_state.is_reaped() && run_state.force_terminate_and_await_reap(true) {
                    terminated_runs += 1;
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
            if !run_state.is_reaped() && run_state.force_terminate_and_await_reap(false) {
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
