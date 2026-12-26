// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rand::RngCore;

use super::containment::PreparedWorkspace;
use super::{HarnessError, Result};

const TERM_GRACE_PERIOD: Duration = Duration::from_millis(500);
const KILL_POLL_INTERVAL: Duration = Duration::from_millis(15);
const MAX_KILL_ROUNDS: usize = 200;
const PIPE_DRAIN_TIMEOUT: Duration = Duration::from_millis(250);
const PIPE_POLL_SLICE_MS: libc::c_int = 25;
const PIPE_POLL_BATCH_CHUNKS: usize = 16;
const FINAL_DRAIN_MAX_BYTES: usize = 64 * 1024;
const FINAL_DRAIN_MAX_TIME: Duration = Duration::from_millis(25);
const MAX_CAPTURED_PIPE_BYTES: usize = 16 * 1024 * 1024;
const DOMAIN_ENV_KEY: &str = "CHARIOX_HARNESS_DOMAIN";

pub(super) struct ProcessOutput {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug, Clone)]
struct ProcInfo {
    ppid: u32,
    #[cfg(not(target_os = "linux"))]
    pgid: u32,
    #[cfg(target_os = "macos")]
    uid: u32,
    started: String,
    is_zombie: bool,
}

#[cfg(target_os = "linux")]
struct LinuxCgroup {
    dir: std::path::PathBuf,
}

#[cfg(target_os = "linux")]
impl LinuxCgroup {
    /// Best-effort per-run cgroup v2 directory creation when the current cgroup hierarchy
    /// is writable. Created before `fork()` so the subreaper can hold a `cgroup.kill` FD
    /// while ONLY `harness_pid` (NOT the subreaper) is attached via `attach_pid`.
    fn try_create_dir(token: &str) -> Option<Self> {
        let content = std::fs::read_to_string("/proc/self/cgroup").ok()?;
        let rel = content.lines().find_map(|line| line.strip_prefix("0::"))?;
        let base = Path::new("/sys/fs/cgroup");
        let parent = if rel == "/" || rel.is_empty() {
            base.to_path_buf()
        } else {
            base.join(rel.trim_start_matches('/'))
        };
        let dir = parent.join(format!("chariox-harness-{}-{token}", std::process::id()));
        if std::fs::create_dir(&dir).is_err() {
            return None;
        }
        Some(Self { dir })
    }

    /// Attaches ONLY `harness_pid` (NOT the per-run subreaper) so `cgroup.kill` terminates
    /// the entire harness subtree atomically while leaving the subreaper alive to reap it.
    fn attach_pid(&self, harness_pid: u32) -> bool {
        std::fs::write(self.dir.join("cgroup.procs"), format!("{harness_pid}\n")).is_ok()
    }

    /// Opens `cgroup.kill` (`O_WRONLY | O_CLOEXEC`, lifted above stdio) so the subreaper
    /// can trigger atomic kernel-side cgroup termination on keepalive EOF without allocating.
    fn open_kill_fd(&self) -> Option<OwnedFd> {
        use std::os::unix::ffi::OsStrExt;
        let path = self.dir.join("cgroup.kill");
        let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
        let raw = unsafe { libc::open(c_path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
        if raw < 0 {
            return None;
        }
        let owned = unsafe { OwnedFd::from_raw_fd(raw) };
        lift_fd_above_stdio(owned).ok()
    }

    fn read_pids(&self) -> Vec<u32> {
        let Ok(text) = std::fs::read_to_string(self.dir.join("cgroup.procs")) else {
            return Vec::new();
        };
        text.lines()
            .filter_map(|line| line.trim().parse::<u32>().ok())
            .collect()
    }

    fn try_cgroup_kill(&self) {
        let _ = std::fs::write(self.dir.join("cgroup.kill"), "1\n");
    }
}

#[cfg(target_os = "linux")]
impl Drop for LinuxCgroup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.dir);
    }
}

struct ExecutionDomainState {
    /// Active numeric PID anchor for the root harness; retired to `None` as soon as the
    /// root is reaped so retries can never match a reused PID.
    root_pid: Option<u32>,
    /// Active PGID anchor (`pgid == root_pid`) on non-Linux targets; retired to `None` as
    /// soon as the root is reaped. Linux derives membership strictly from the verified
    /// per-run subreaper + cgroup + start-time-verified `known_members`.
    #[cfg(not(target_os = "linux"))]
    root_pgid: Option<u32>,
    #[cfg(target_os = "linux")]
    /// Active numeric PID anchor for the per-run subreaper; retired to `None` as soon as
    /// the subreaper is reaped so retries can never match a reused PID.
    subreaper_pid: Option<u32>,
    #[cfg(target_os = "linux")]
    subreaper_started: Option<String>,
    #[cfg(target_os = "linux")]
    /// Set to `true` once `record_reaped_subreaper` verifies the per-run subreaper
    /// exited cleanly (status 0 after `ECHILD`), so concurrent revokers still inside
    /// `terminate_all()` observe kernel-proven quiescence even after `subreaper_pid` is retired.
    subreaper_reaped_clean: bool,
    #[cfg(target_os = "linux")]
    cgroup: Option<Arc<LinuxCgroup>>,
    #[cfg(target_os = "macos")]
    domain_mach_marker: std::ffi::CString,
    root_started: Option<String>,
    /// Verified `(pid -> start_time)` member identities; always start-time verified on
    /// lookup, independent of retired numeric PID/PGID anchors.
    known_members: HashMap<u32, String>,
    #[cfg(test)]
    fail_teardown_for_test: bool,
    #[cfg(all(test, target_os = "linux"))]
    false_empty_scan_for_test: bool,
}

struct DomainScan {
    members: Vec<(u32, String)>,
    unstable: bool,
    unverified_reason: Option<String>,
}

struct ProcessSnapshot {
    processes: BTreeMap<u32, ProcInfo>,
    unstable: bool,
    disappeared_pids: HashSet<u32>,
}

impl DomainScan {
    fn is_clean_and_stable(&self) -> bool {
        self.members.is_empty() && !self.unstable && self.unverified_reason.is_none()
    }
}

/// Tracks a harness process and its entire OS-enforced execution domain:
/// - **Linux:** optional per-run cgroup v2 (`cgroup.procs` + `cgroup.kill`) layered with an
///   always-on per-run `PR_SET_CHILD_SUBREAPER` parent process so even double-forked /
///   `setsid()` descendants are kernel-enforced to reparent under `subreaper_pid` (never PID 1).
/// - **macOS:** kernel-enforced per-run Seatbelt MACF domain marker queried via `sandbox_check`
///   (inherited across `fork()`, `setsid()`, double-fork, FD close, `chdir("/")`, and `execve()`
///   with cleared env), layered with dedicated process group (`pgid == root_pid`), transitive
///   PPID closure, inherited per-run pipe handles, and per-run `CHARIOX_HARNESS_DOMAIN` env.
///   Never matches unrelated processes by working directory, and fails loudly if membership
///   verification cannot prove quiescence.
///
/// Signals individual verified positive PIDs only (zero group-kill or PID-reuse hazards).
#[derive(Clone)]
pub(super) struct ExecutionDomainHandle {
    state: Arc<Mutex<ExecutionDomainState>>,
}

impl ExecutionDomainHandle {
    #[cfg(target_os = "linux")]
    fn new_linux(root_pid: u32, subreaper_pid: u32, cgroup: Option<Arc<LinuxCgroup>>) -> Self {
        let mut known_members = HashMap::new();
        let mut root_started = None;
        let mut subreaper_started = None;
        let mut ignored_zombies = HashSet::new();
        if let Some(snapshot) = snapshot_processes(&mut ignored_zombies) {
            if let Some(root) = snapshot.processes.get(&root_pid) {
                root_started = Some(root.started.clone());
                known_members.insert(root_pid, root.started.clone());
            }
            if let Some(sr) = snapshot.processes.get(&subreaper_pid) {
                subreaper_started = Some(sr.started.clone());
            }
        }
        Self {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid: Some(root_pid),
                subreaper_pid: Some(subreaper_pid),
                subreaper_started,
                subreaper_reaped_clean: false,
                cgroup,
                root_started,
                known_members,
                #[cfg(test)]
                fail_teardown_for_test: false,
                #[cfg(all(test, target_os = "linux"))]
                false_empty_scan_for_test: false,
            })),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn new_unix(root_pid: u32, #[cfg(target_os = "macos")] domain_token: String) -> Self {
        let mut known_members = HashMap::new();
        let mut root_started = None;
        let mut ignored_zombies = HashSet::new();
        if let Some(snapshot) = snapshot_processes(&mut ignored_zombies) {
            if let Some(root) = snapshot.processes.get(&root_pid) {
                root_started = Some(root.started.clone());
                known_members.insert(root_pid, root.started.clone());
            }
        }
        #[cfg(target_os = "macos")]
        let domain_mach_marker = std::ffi::CString::new(format!(
            "{}{domain_token}",
            crate::harnesses::containment::MACOS_DOMAIN_MACH_PREFIX
        ))
        .expect("hex domain token contains no NUL");
        Self {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid: Some(root_pid),
                root_pgid: Some(root_pid),
                #[cfg(target_os = "macos")]
                domain_mach_marker,
                root_started,
                known_members,
                #[cfg(test)]
                fail_teardown_for_test: false,
                #[cfg(all(test, target_os = "linux"))]
                false_empty_scan_for_test: false,
            })),
        }
    }

    /// Retires the numeric root PID and PGID anchors once the root has been reaped so
    /// subsequent retry scans can never seed a reused PID/PGID while verified surviving
    /// `known_members` (keyed by start identity) remain tracked.
    pub(super) fn retire_root_anchor(&self) {
        let mut state = self.state.lock().expect("domain lock poisoned");
        state.root_pid = None;
        #[cfg(not(target_os = "linux"))]
        {
            state.root_pgid = None;
        }
        state.root_started = None;
    }

    /// Retires the Linux subreaper PID anchor once the subreaper has been reaped so
    /// subsequent retry scans can never seed a reused subreaper PID.
    #[cfg(target_os = "linux")]
    pub(super) fn retire_subreaper_anchor(&self) {
        let mut state = self.state.lock().expect("domain lock poisoned");
        state.subreaper_pid = None;
        state.subreaper_started = None;
    }

    #[cfg(test)]
    pub(super) fn set_fail_teardown_for_test(&self, fail: bool) {
        self.state
            .lock()
            .expect("domain lock poisoned")
            .fail_teardown_for_test = fail;
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn set_false_empty_scan_for_test(&self, empty: bool) {
        self.state
            .lock()
            .expect("domain lock poisoned")
            .false_empty_scan_for_test = empty;
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn subreaper_pid_for_test(&self) -> Option<u32> {
        self.state
            .lock()
            .expect("domain lock poisoned")
            .subreaper_pid
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(super) fn clear_cgroup_for_test(&self) {
        self.state.lock().expect("domain lock poisoned").cgroup = None;
    }

    /// Independently verifies that a per-run Linux cgroup v2 exists, has been killed, and
    /// reports zero live processes in `cgroup.procs`. Returns `false` if no cgroup is
    /// attached or `cgroup.procs` cannot be read cleanly.
    #[cfg(target_os = "linux")]
    pub(super) fn has_verified_empty_cgroup(&self) -> bool {
        let cg = self
            .state
            .lock()
            .expect("domain lock poisoned")
            .cgroup
            .clone();
        let Some(cg) = cg else {
            return false;
        };
        cg.try_cgroup_kill();
        std::fs::read_to_string(cg.dir.join("cgroup.procs"))
            .is_ok_and(|text| text.lines().all(|line| line.trim().is_empty()))
    }

    #[cfg(target_os = "linux")]
    pub(super) fn mark_subreaper_reaped_clean(&self) {
        let mut state = self.state.lock().expect("domain lock poisoned");
        state.subreaper_reaped_clean = true;
        state.subreaper_pid = None;
        state.subreaper_started = None;
    }

    /// Non-destructively peeks (`WNOWAIT`) at the per-run Linux subreaper child.
    /// Returns `true` only when the kernel itself reports `CLD_EXITED` with status `0`
    /// (which happens strictly after `waitpid(-1)` returns `ECHILD`, proving zero direct
    /// children or reparented descendants remain) and any attached cgroup is empty.
    #[cfg(target_os = "linux")]
    fn linux_subreaper_exited_cleanly(&self) -> bool {
        let (reaped_clean, sr_pid, cg) = {
            let state = self.state.lock().expect("domain lock poisoned");
            #[cfg(test)]
            if state.false_empty_scan_for_test {
                return false;
            }
            (
                state.subreaper_reaped_clean,
                state.subreaper_pid,
                state.cgroup.clone(),
            )
        };
        if let Some(ref cg) = cg {
            if !std::fs::read_to_string(cg.dir.join("cgroup.procs"))
                .is_ok_and(|text| text.lines().all(|line| line.trim().is_empty()))
            {
                return false;
            }
        }
        if reaped_clean {
            return true;
        }
        let Some(sr) = sr_pid.filter(|&pid| pid > 1 && pid != std::process::id()) else {
            return false;
        };
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        let rc = unsafe {
            libc::waitid(
                libc::P_PID,
                sr as libc::id_t,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if rc < 0 {
            return false;
        }
        // SAFETY: waitid filled `info`, or left `si_pid == 0` when the child is still running.
        let info = unsafe { info.assume_init() };
        let exited_pid = unsafe { info.si_pid() };
        let exited_status = unsafe { info.si_status() };
        exited_pid == sr as libc::pid_t && info.si_code == libc::CLD_EXITED && exited_status == 0
    }

    /// Terminates every live process in the execution domain (root + all descendants,
    /// including `setsid()` / double-forked grandchildren) using `SIGTERM` -> grace ->
    /// `SIGKILL` (and Linux `cgroup.kill` when available) until zero live members remain.
    /// Fails loudly if domain membership cannot be verified or live processes survive.
    pub(super) fn terminate_all(&self) -> Result<()> {
        self.terminate_matching(true, false)
    }

    /// Terminates any lingering non-root descendants after the direct child exits,
    /// preventing orphaned/detached subprocesses or inherited pipes from outliving the run.
    /// Fails loudly if domain membership cannot be verified or live descendants survive.
    pub(super) fn terminate_non_root_descendants(&self) -> Result<()> {
        self.terminate_matching(false, false)
    }

    fn terminate_matching(&self, include_root: bool, root_reaped: bool) -> Result<()> {
        #[cfg(test)]
        {
            if self
                .state
                .lock()
                .expect("domain lock poisoned")
                .fail_teardown_for_test
            {
                return Err(HarnessError::Io(io::Error::other(
                    "injected harness teardown failure",
                )));
            }
        }
        #[cfg(target_os = "linux")]
        if self.linux_subreaper_exited_cleanly() {
            return Ok(());
        }
        let mut known_dead_zombies: HashSet<(u32, String)> = HashSet::new();
        let initial = self.collect_live_members(include_root, root_reaped, &mut known_dead_zombies);
        if initial.is_clean_and_stable() {
            // Require two consecutive stable empty scans so a member that spawned a child
            // right as it exited during the first scan cannot escape undetected.
            let confirm =
                self.collect_live_members(include_root, root_reaped, &mut known_dead_zombies);
            if confirm.is_clean_and_stable() {
                return Ok(());
            }
        }
        for (pid, started) in &initial.members {
            signal_verified_member(*pid, started, libc::SIGTERM);
        }
        let deadline = Instant::now() + TERM_GRACE_PERIOD;
        let mut grace_stable_empty = 0usize;
        while Instant::now() < deadline {
            #[cfg(target_os = "linux")]
            if self.linux_subreaper_exited_cleanly() {
                return Ok(());
            }
            let scan =
                self.collect_live_members(include_root, root_reaped, &mut known_dead_zombies);
            if scan.is_clean_and_stable() {
                grace_stable_empty += 1;
                if grace_stable_empty >= 2 {
                    return Ok(());
                }
                continue;
            }
            grace_stable_empty = 0;
            if scan.members.is_empty() && !scan.unstable {
                break;
            }
            if !scan.members.is_empty() {
                for (pid, started) in &scan.members {
                    signal_verified_member(*pid, started, libc::SIGTERM);
                }
            }
            std::thread::sleep(KILL_POLL_INTERVAL);
        }
        let mut last_unverified: Option<String> = None;
        let mut last_unstable = false;
        let mut stable_empty_scans = 0usize;
        for _ in 0..MAX_KILL_ROUNDS {
            #[cfg(target_os = "linux")]
            if self.linux_subreaper_exited_cleanly() {
                return Ok(());
            }
            #[cfg(target_os = "linux")]
            {
                let cg = self
                    .state
                    .lock()
                    .expect("domain lock poisoned")
                    .cgroup
                    .clone();
                if let Some(cg) = cg {
                    // When terminating all or after root already exited, cgroup.kill atomically
                    // kills every remaining harness descendant without killing the subreaper.
                    cg.try_cgroup_kill();
                }
            }
            let scan =
                self.collect_live_members(include_root, root_reaped, &mut known_dead_zombies);
            if scan.is_clean_and_stable() {
                stable_empty_scans += 1;
                if stable_empty_scans >= 2 {
                    return Ok(());
                }
                continue;
            }
            stable_empty_scans = 0;
            last_unstable = scan.unstable;
            if scan.unverified_reason.is_some() {
                last_unverified = scan.unverified_reason;
            }
            for (pid, started) in &scan.members {
                signal_verified_member(*pid, started, libc::SIGKILL);
            }
            std::thread::sleep(KILL_POLL_INTERVAL);
        }
        #[cfg(target_os = "linux")]
        if self.linux_subreaper_exited_cleanly() {
            return Ok(());
        }
        let final_scan =
            self.collect_live_members(include_root, root_reaped, &mut known_dead_zombies);
        if final_scan.is_clean_and_stable() {
            let confirm =
                self.collect_live_members(include_root, root_reaped, &mut known_dead_zombies);
            if confirm.is_clean_and_stable() {
                return Ok(());
            }
        }
        if let Some(reason) = final_scan.unverified_reason.or(last_unverified) {
            return Err(HarnessError::Io(io::Error::other(format!(
                "harness domain teardown could not verify quiescence: {reason}"
            ))));
        }
        if final_scan.unstable || last_unstable {
            return Err(HarnessError::Io(io::Error::other(
                "harness domain teardown could not achieve a stable quiescent scan (disappearing candidates)",
            )));
        }
        Err(HarnessError::Io(io::Error::other(format!(
            "harness execution domain still has {} live process(es) after SIGKILL",
            final_scan.members.len()
        ))))
    }

    fn collect_live_members(
        &self,
        include_root: bool,
        root_reaped: bool,
        known_dead_zombies: &mut HashSet<(u32, String)>,
    ) -> DomainScan {
        #[cfg(all(test, target_os = "linux"))]
        {
            if self
                .state
                .lock()
                .expect("domain lock poisoned")
                .false_empty_scan_for_test
            {
                return DomainScan {
                    members: Vec::new(),
                    unstable: false,
                    unverified_reason: None,
                };
            }
        }
        let Some(snapshot) = snapshot_processes(known_dead_zombies) else {
            let mut fallback = Vec::new();
            if include_root && !root_reaped {
                let state = self.state.lock().expect("domain lock poisoned");
                if let Some(root_pid) = state.root_pid {
                    if root_pid > 1 && root_pid != std::process::id() {
                        fallback.push((root_pid, state.root_started.clone().unwrap_or_default()));
                    }
                }
            }
            return DomainScan {
                members: fallback,
                unstable: true,
                unverified_reason: Some(
                    "unable to inspect live process table during harness teardown".to_string(),
                ),
            };
        };

        // Revalidate root and Linux subreaper start identities AFTER reading the entire
        // process table so a PID/PGID that exited and was reused mid-scan can never be used
        // as a parent/PGID seed for later-read unrelated candidates.
        let (post_scan_root_valid, post_scan_subreaper_valid) = {
            let state = self.state.lock().expect("domain lock poisoned");
            let root_valid = if !root_reaped {
                match (state.root_pid, state.root_started.as_deref()) {
                    (Some(rpid), Some(expected)) => pid_still_matches_started(rpid, expected),
                    _ => false,
                }
            } else {
                false
            };
            #[cfg(target_os = "linux")]
            let sr_valid = match (state.subreaper_pid, state.subreaper_started.as_deref()) {
                (Some(sr), Some(expected)) => linux_pid_matches_started(sr, expected),
                _ => false,
            };
            #[cfg(not(target_os = "linux"))]
            let sr_valid = false;
            (root_valid, sr_valid)
        };

        self.collect_live_members_from_snapshot(
            include_root,
            root_reaped,
            &snapshot.processes,
            snapshot.unstable,
            &snapshot.disappeared_pids,
            post_scan_root_valid,
            post_scan_subreaper_valid,
            pid_still_matches_started,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_live_members_from_snapshot<F>(
        &self,
        include_root: bool,
        root_reaped: bool,
        processes: &BTreeMap<u32, ProcInfo>,
        mut unstable: bool,
        disappeared_pids: &HashSet<u32>,
        post_scan_root_valid: bool,
        post_scan_subreaper_valid: bool,
        mut validate_parent: F,
    ) -> DomainScan
    where
        F: FnMut(u32, &str) -> bool,
    {
        #[cfg(not(target_os = "linux"))]
        let _ = (post_scan_subreaper_valid, disappeared_pids);

        let self_pid = std::process::id();
        let mut state = self.state.lock().expect("domain lock poisoned");
        let root_pid = state.root_pid.filter(|&pid| pid > 1 && pid != self_pid);
        #[cfg(not(target_os = "linux"))]
        let root_pgid = state.root_pgid.filter(|&pgid| pgid > 1 && pgid != self_pid);

        let mut domain_pids = BTreeSet::new();
        let mut parent_validation_cache: HashMap<u32, bool> = HashMap::new();
        if let Some(rpid) = root_pid {
            parent_validation_cache.insert(rpid, post_scan_root_valid);
        }
        #[cfg(target_os = "linux")]
        if let Some(sr) = state.subreaper_pid.filter(|&sr| sr > 1 && sr != self_pid) {
            parent_validation_cache.insert(sr, post_scan_subreaper_valid);
        }
        #[cfg(target_os = "macos")]
        let mut unverified_reason: Option<String> = None;
        #[cfg(not(target_os = "macos"))]
        let unverified_reason: Option<String> = None;
        #[cfg(target_os = "linux")]
        let subreaper_pid = state.subreaper_pid.filter(|&sr| sr > 1 && sr != self_pid);

        // 1. Seed with active (unretired) root PID ONLY when we have positive proof it
        //    matched `root_started` both in the snapshot AND on post-scan revalidation.
        //    If the root exited/changed mid-scan, mark `unstable = true` and do NOT expand
        //    children or PGID from the stale root PID in this scan.
        #[cfg(not(target_os = "linux"))]
        let mut root_owns_pgid = false;
        if !root_reaped {
            if let Some(rpid) = root_pid {
                #[cfg(target_os = "linux")]
                if disappeared_pids.contains(&rpid) {
                    unstable = true;
                }
                if let Some(root_info) = processes.get(&rpid) {
                    let matches_live_root = !root_info.is_zombie
                        && state
                            .root_started
                            .as_deref()
                            .is_some_and(|expected| expected == root_info.started);
                    if matches_live_root {
                        if post_scan_root_valid {
                            domain_pids.insert(rpid);
                            #[cfg(not(target_os = "linux"))]
                            if root_info.pgid == rpid {
                                root_owns_pgid = true;
                            }
                        } else {
                            // Root exited or changed identity mid-scan; rescan instead of
                            // risking a mid-scan PID/PGID reuse match against later records.
                            unstable = true;
                        }
                    }
                }
            }
        }

        // 2. Linux: derive domain membership strictly from the verified per-run subreaper
        //    (revalidated after the snapshot) + per-run cgroup v2 + verified `known_members`
        //    (NEVER seeding by numeric `root_pgid`).
        #[cfg(target_os = "linux")]
        {
            if let Some(sr) = subreaper_pid {
                if disappeared_pids.contains(&sr) {
                    unstable = true;
                }
                if let Some(sr_info) = processes.get(&sr) {
                    let matches_live_sr = !sr_info.is_zombie
                        && state
                            .subreaper_started
                            .as_deref()
                            .is_some_and(|expected| expected == sr_info.started);
                    if matches_live_sr {
                        if post_scan_subreaper_valid {
                            domain_pids.insert(sr);
                        } else {
                            unstable = true;
                        }
                    }
                }
            }
            if let Some(cg) = &state.cgroup {
                for pid in cg.read_pids() {
                    if pid > 1 && pid != self_pid && Some(pid) != subreaper_pid {
                        if disappeared_pids.contains(&pid) {
                            unstable = true;
                        }
                        domain_pids.insert(pid);
                    }
                }
            }
        }

        // 3. Non-Linux (macOS): seed `root_pgid` ONLY when we have positive proof (both in
        //    the snapshot and post-scan revalidation) that the live original root still owns
        //    that process group.
        #[cfg(not(target_os = "linux"))]
        if root_owns_pgid {
            if let Some(pgid) = root_pgid {
                for (&pid, info) in processes {
                    if pid > 1 && pid != self_pid && info.pgid == pgid {
                        domain_pids.insert(pid);
                    }
                }
            }
        }

        // 4. Retain any previously observed domain member whose start identity still matches
        //    (completely independent of retired numeric root/subreaper PID/PGID anchors).
        for (&pid, expected_started) in &state.known_members {
            if pid > 1 && pid != self_pid {
                #[cfg(target_os = "linux")]
                if disappeared_pids.contains(&pid) {
                    unstable = true;
                }
                if let Some(info) = processes.get(&pid) {
                    if info.started == *expected_started {
                        domain_pids.insert(pid);
                    }
                }
            }
        }

        // 5. macOS: catch detached/reparented (`setsid()` + double-fork) same-UID descendants
        //    strictly via kernel-enforced Seatbelt MACF per-run `mach-register` token queried
        //    through `sandbox_check`. Any candidate that disappears or changes start identity
        //    before `sandbox_check` completes marks the scan `unstable = true` so teardown
        //    rescans instead of mistaking a departed spawner for quiescence.
        #[cfg(target_os = "macos")]
        {
            let self_uid = unsafe { libc::getuid() };
            for (&pid, info) in processes {
                if pid <= 1
                    || pid == self_pid
                    || info.is_zombie
                    || info.uid != self_uid
                    || domain_pids.contains(&pid)
                {
                    continue;
                }
                match macos_pid_in_seatbelt_domain(pid, &info.started, &state.domain_mach_marker) {
                    MacosDomainCheck::Member => {
                        domain_pids.insert(pid);
                    }
                    MacosDomainCheck::NotMember => {}
                    MacosDomainCheck::Disappeared => {
                        unstable = true;
                    }
                    MacosDomainCheck::Error(err) => {
                        if unix_pid_alive(pid) && unverified_reason.is_none() {
                            unverified_reason = Some(format!(
                                "macOS sandbox_check could not verify PID {pid}: {err}"
                            ));
                        } else {
                            unstable = true;
                        }
                    }
                }
            }
        }

        // 6. Transitive PPID closure (on Linux this includes all children reparented to
        //    `subreaper_pid` by the kernel's `PR_SET_CHILD_SUBREAPER`!).
        //    Validate EVERY parent->child edge temporally (`child.started >= parent.started`)
        //    AND revalidate each intermediate parent's `(pid, start_time)` AFTER the snapshot
        //    so a mid-scan PID reuse of an intermediate descendant can never classify, store,
        //    or signal an unrelated child of the replacement process.
        loop {
            let mut added = false;
            for (&pid, info) in processes {
                if pid <= 1 || pid == self_pid || domain_pids.contains(&pid) {
                    continue;
                }
                if !domain_pids.contains(&info.ppid) {
                    continue;
                }
                let Some(parent_info) = processes.get(&info.ppid) else {
                    continue;
                };
                if parent_info.is_zombie {
                    unstable = true;
                    continue;
                }
                if !started_not_earlier(&info.started, &parent_info.started) {
                    continue;
                }
                let parent_valid = *parent_validation_cache
                    .entry(info.ppid)
                    .or_insert_with(|| validate_parent(info.ppid, &parent_info.started));
                if !parent_valid {
                    // Intermediate parent vanished or changed start identity mid-scan;
                    // do not trust edges from it in this snapshot and force a rescan.
                    unstable = true;
                    continue;
                }
                domain_pids.insert(pid);
                added = true;
            }
            if !added {
                break;
            }
        }

        // Exclude the Linux subreaper itself from kill/known_members: it exits automatically
        // once `waitpid(-1)` returns `ECHILD` (proving every descendant is dead and reaped).
        #[cfg(target_os = "linux")]
        if let Some(sr) = subreaper_pid {
            domain_pids.remove(&sr);
        }

        // Remember every discovered member's start identity for subsequent rounds.
        for &pid in &domain_pids {
            if let Some(info) = processes.get(&pid) {
                if !info.started.is_empty() {
                    state.known_members.insert(pid, info.started.clone());
                }
            }
        }

        let mut live: Vec<(u32, String)> = domain_pids
            .into_iter()
            .filter(|&pid| include_root || Some(pid) != root_pid)
            .filter_map(|pid| {
                let info = processes.get(&pid)?;
                if info.is_zombie {
                    return None;
                }
                Some((pid, info.started.clone()))
            })
            .collect();
        // Signal descendants before the root leader (higher PIDs first, root last).
        live.sort_by(|(a, _), (b, _)| {
            let a_is_root = Some(*a) == root_pid;
            let b_is_root = Some(*b) == root_pid;
            a_is_root.cmp(&b_is_root).then_with(|| b.cmp(a))
        });
        DomainScan {
            members: live,
            unstable,
            unverified_reason,
        }
    }
}

/// Bounded asynchronous pipe reader backed by `poll()` + stop flag so inherited stdout/stderr
/// write FDs can never hang harness teardown indefinitely and zero reader threads leak.
struct BoundedPipeReader {
    stop: Arc<AtomicBool>,
    done_rx: mpsc::Receiver<()>,
    handle: Option<JoinHandle<Vec<u8>>>,
}

impl BoundedPipeReader {
    fn spawn(fd: OwnedFd) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let (done_tx, done_rx) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let out = read_fd_until_eof_or_stop(fd, &stop_bg);
            let _ = done_tx.send(());
            out
        });
        Self {
            stop,
            done_rx,
            handle: Some(handle),
        }
    }

    fn collect_bounded(mut self, timeout: Duration) -> Vec<u8> {
        let _ = self.done_rx.recv_timeout(timeout);
        self.stop.store(true, Ordering::Release);
        self.handle
            .take()
            .and_then(|h| h.join().ok())
            .unwrap_or_default()
    }
}

impl Drop for BoundedPipeReader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn read_fd_until_eof_or_stop(fd: OwnedFd, stop: &AtomicBool) -> Vec<u8> {
    let raw = fd.as_raw_fd();
    set_fd_nonblocking(raw);
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];

    loop {
        if stop.load(Ordering::Acquire) {
            break;
        }
        let mut pfd = libc::pollfd {
            fd: raw,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, PIPE_POLL_SLICE_MS) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if rc > 0 {
            let mut hit_eof = false;
            // Read at most `PIPE_POLL_BATCH_CHUNKS` per poll slice and check `stop` before every
            // `read()` so a continuous writer can never starve `stop` or stall teardown/Drop.
            for _ in 0..PIPE_POLL_BATCH_CHUNKS {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let n = unsafe { libc::read(raw, chunk.as_mut_ptr().cast(), chunk.len()) };
                if n > 0 {
                    let take = (n as usize).min(MAX_CAPTURED_PIPE_BYTES.saturating_sub(out.len()));
                    if take > 0 {
                        out.extend_from_slice(&chunk[..take]);
                    }
                } else if n == 0 {
                    hit_eof = true;
                    break;
                } else {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    if err.kind() == io::ErrorKind::WouldBlock {
                        break;
                    }
                    hit_eof = true;
                    break;
                }
            }
            if hit_eof {
                drop(fd);
                return out;
            }
        }
    }

    // Strictly bounded final non-blocking drain (capped in BOTH bytes and wall-clock time)
    // so a continuously writing descendant can never stall teardown or Drop.
    let drain_deadline = Instant::now() + FINAL_DRAIN_MAX_TIME;
    let mut drained_bytes = 0usize;
    while drained_bytes < FINAL_DRAIN_MAX_BYTES && Instant::now() < drain_deadline {
        let n = unsafe { libc::read(raw, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n > 0 {
            let count = n as usize;
            drained_bytes = drained_bytes.saturating_add(count);
            let take = count.min(MAX_CAPTURED_PIPE_BYTES.saturating_sub(out.len()));
            if take > 0 {
                out.extend_from_slice(&chunk[..take]);
            }
        } else {
            break;
        }
    }

    drop(fd);
    out
}

fn drain_fd_nonblocking(fd: OwnedFd) -> Vec<u8> {
    let raw = fd.as_raw_fd();
    set_fd_nonblocking(raw);
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    let deadline = Instant::now() + PIPE_DRAIN_TIMEOUT;
    while Instant::now() < deadline {
        let n = unsafe { libc::read(raw, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n > 0 {
            let take = (n as usize).min(MAX_CAPTURED_PIPE_BYTES.saturating_sub(out.len()));
            if take > 0 {
                out.extend_from_slice(&chunk[..take]);
            }
            if out.len() >= MAX_CAPTURED_PIPE_BYTES {
                break;
            }
        } else if n == 0 {
            break;
        } else {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
    }
    drop(fd);
    out
}

fn set_fd_nonblocking(fd: RawFd) {
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
}

// ============================================================================
// Linux implementation: per-run PR_SET_CHILD_SUBREAPER + optional cgroup v2
// ============================================================================

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;
    use std::sync::Condvar;

    /// Harness child parked right before `execve` under a dedicated `PR_SET_CHILD_SUBREAPER`
    /// parent process (`subreaper_pid`) and optional cgroup v2.
    pub(in super::super) struct ParkedHarness {
        harness_pid: u32,
        subreaper_pid: libc::pid_t,
        barrier_w: Option<OwnedFd>,
        exec_err_r: Option<OwnedFd>,
        status_r: Option<OwnedFd>,
        stdout_r: Option<OwnedFd>,
        stderr_r: Option<OwnedFd>,
        keepalive_w: Option<OwnedFd>,
        cgroup: Option<Arc<LinuxCgroup>>,
        reaped: bool,
    }

    impl ParkedHarness {
        pub(in super::super) fn pid(&self) -> u32 {
            self.harness_pid
        }

        pub(in super::super) fn release_exec(mut self) -> Result<ManagedHarnessProcess> {
            // Capture `root_started` and `subreaper_started` while BOTH `H` and `S` are
            // guaranteed alive (parked on `barrier_r`), before `H` can exec and exit.
            let domain = ExecutionDomainHandle::new_linux(
                self.harness_pid,
                self.subreaper_pid as u32,
                self.cgroup.clone(),
            );
            if let Some(w) = self.barrier_w.take() {
                let _ = write_all_fd(w.as_raw_fd(), b"G");
                drop(w);
            }
            if let Some(err_r) = self.exec_err_r.take() {
                let mut err_buf = [0u8; 4];
                let got = read_exact_fd(err_r.as_raw_fd(), &mut err_buf)?;
                drop(err_r);
                if got == 4 {
                    let errno = i32::from_ne_bytes(err_buf);
                    let _ = waitpid_reap_status(self.subreaper_pid);
                    self.keepalive_w.take();
                    self.reaped = true;
                    domain.retire_subreaper_anchor();
                    domain.retire_root_anchor();
                    return Err(HarnessError::Io(io::Error::from_raw_os_error(errno)));
                }
            }
            let managed = ManagedHarnessProcess {
                pid: self.harness_pid,
                subreaper_pid: self.subreaper_pid,
                status_r: self.status_r.take(),
                stdout_r: self.stdout_r.take(),
                stderr_r: self.stderr_r.take(),
                keepalive_w: self.keepalive_w.take(),
                saved_root_status: None,
                saved_stdout: Vec::new(),
                saved_stderr: Vec::new(),
                subreaper_state: SubreaperState::Running,
                domain,
            };
            self.reaped = true;
            Ok(managed)
        }

        pub(in super::super) fn abort_before_exec(mut self) {
            self.abort_inner();
        }

        fn abort_inner(&mut self) {
            if self.reaped {
                return;
            }
            if let Some(w) = self.barrier_w.take() {
                let _ = write_all_fd(w.as_raw_fd(), b"A");
                drop(w);
            }
            let _ = waitpid_reap_status(self.subreaper_pid);
            self.reaped = true;
            self.exec_err_r.take();
            self.status_r.take();
            self.stdout_r.take();
            self.stderr_r.take();
            self.keepalive_w.take();
            self.cgroup.take();
        }
    }

    impl Drop for ParkedHarness {
        fn drop(&mut self) {
            self.abort_inner();
        }
    }

    enum SubreaperState {
        /// Subreaper `S` has not been reaped yet.
        Running,
        /// Subreaper `S` exited normally (`status.success()`, i.e. kernel `ECHILD` proof that
        /// every direct child and reparented descendant exited and was reaped), OR an
        /// independent per-run cgroup v2 verified zero remaining processes.
        ReapedClean,
        /// Subreaper `S` died abnormally (signalled/non-zero exit) or its exit status was
        /// unavailable (`ECHILD`) without independent cgroup proof: adopted descendants may
        /// have reparented to PID 1 unobserved. Teardown MUST fail closed across retries.
        ReapedAbnormal { reason: String },
    }

    pub(in super::super) struct ManagedHarnessProcess {
        pid: u32,
        subreaper_pid: libc::pid_t,
        status_r: Option<OwnedFd>,
        stdout_r: Option<OwnedFd>,
        stderr_r: Option<OwnedFd>,
        keepalive_w: Option<OwnedFd>,
        saved_root_status: Option<i32>,
        saved_stdout: Vec<u8>,
        saved_stderr: Vec<u8>,
        subreaper_state: SubreaperState,
        domain: ExecutionDomainHandle,
    }

    impl Drop for ManagedHarnessProcess {
        fn drop(&mut self) {
            if matches!(self.subreaper_state, SubreaperState::Running) {
                let _ = self.domain.terminate_all();
                self.keepalive_w.take();
                if waitpid_reap_bounded(self.subreaper_pid, SUBREAPER_REAP_TIMEOUT).is_none() {
                    // Subreaper is still draining a slow child past the bounded Drop window:
                    // hand its PID to the single process-wide background reaper so it is
                    // always reaped once it exits (zero leaked zombies, zero per-drop threads).
                    enqueue_background_subreaper_reap(self.subreaper_pid);
                }
                self.subreaper_state = SubreaperState::ReapedClean;
                self.domain.retire_subreaper_anchor();
                self.domain.retire_root_anchor();
            }
        }
    }

    impl ManagedHarnessProcess {
        pub(in super::super) fn pid(&self) -> u32 {
            self.pid
        }

        pub(in super::super) fn domain(&self) -> ExecutionDomainHandle {
            self.domain.clone()
        }

        #[cfg(test)]
        pub(super) fn subreaper_pid_for_test(&self) -> libc::pid_t {
            self.subreaper_pid
        }

        #[cfg(test)]
        pub(super) fn new_for_drop_reaper_test(
            pid: u32,
            subreaper_pid: libc::pid_t,
            domain: ExecutionDomainHandle,
        ) -> Self {
            Self {
                pid,
                subreaper_pid,
                status_r: None,
                stdout_r: None,
                stderr_r: None,
                keepalive_w: None,
                saved_root_status: None,
                saved_stdout: Vec::new(),
                saved_stderr: Vec::new(),
                subreaper_state: SubreaperState::Running,
                domain,
            }
        }

        fn build_saved_output(&mut self) -> ProcessOutput {
            let (exit_code, signal) = self
                .saved_root_status
                .map(|raw| {
                    let st = ExitStatus::from_raw(raw);
                    (st.code(), st.signal())
                })
                .unwrap_or((None, None));
            ProcessOutput {
                exit_code,
                signal,
                stdout: std::mem::take(&mut self.saved_stdout),
                stderr: std::mem::take(&mut self.saved_stderr),
            }
        }

        fn record_reaped_subreaper(&mut self, status: Option<ExitStatus>) -> Result<()> {
            self.keepalive_w.take();
            match status {
                Some(sr_status) if sr_status.success() => {
                    self.domain.mark_subreaper_reaped_clean();
                    self.domain.retire_root_anchor();
                    self.subreaper_state = SubreaperState::ReapedClean;
                    Ok(())
                }
                Some(sr_status) => {
                    self.domain.retire_subreaper_anchor();
                    self.domain.retire_root_anchor();
                    let reason = format!(
                        "harness subreaper exited abnormally (code={:?}, signal={:?}); unobserved adopted descendants may remain",
                        sr_status.code(),
                        sr_status.signal()
                    );
                    if self.domain.has_verified_empty_cgroup() {
                        self.subreaper_state = SubreaperState::ReapedClean;
                        Ok(())
                    } else {
                        self.subreaper_state = SubreaperState::ReapedAbnormal {
                            reason: reason.clone(),
                        };
                        Err(HarnessError::Io(io::Error::other(reason)))
                    }
                }
                None => {
                    self.domain.retire_subreaper_anchor();
                    self.domain.retire_root_anchor();
                    let reason = "harness subreaper exit status unavailable (ECHILD); cannot verify adopted descendants exited".to_string();
                    if self.domain.has_verified_empty_cgroup() {
                        self.subreaper_state = SubreaperState::ReapedClean;
                        Ok(())
                    } else {
                        self.subreaper_state = SubreaperState::ReapedAbnormal {
                            reason: reason.clone(),
                        };
                        Err(HarnessError::Io(io::Error::other(reason)))
                    }
                }
            }
        }

        /// Waits for `H` to exit (`status_r` written by subreaper `S`), terminates any
        /// lingering/reparented descendants under `S`, reaps `S` (proving `ECHILD`, i.e.
        /// zero descendants remain), and collects stdout/stderr with a bounded drain timeout.
        /// Fails loudly if `status_r` hits EOF without an explicit 4-byte child exit status,
        /// if descendant teardown fails (returning promptly without blocking on `waitpid(S)`),
        /// or if `S` itself exits abnormally.
        pub(in super::super) fn wait_output(&mut self) -> Result<ProcessOutput> {
            match &self.subreaper_state {
                SubreaperState::ReapedClean => return Ok(self.build_saved_output()),
                SubreaperState::ReapedAbnormal { reason } => {
                    let reason = reason.clone();
                    self.domain.retire_subreaper_anchor();
                    self.domain.retire_root_anchor();
                    let _ = self.domain.terminate_all();
                    if self.domain.has_verified_empty_cgroup() {
                        self.subreaper_state = SubreaperState::ReapedClean;
                        return Ok(self.build_saved_output());
                    }
                    return Err(HarnessError::Io(io::Error::other(reason)));
                }
                SubreaperState::Running => {}
            }
            let stdout_reader = self.stdout_r.take().map(BoundedPipeReader::spawn);
            let stderr_reader = self.stderr_r.take().map(BoundedPipeReader::spawn);

            let mut wstatus_opt = self.saved_root_status;
            if wstatus_opt.is_none() {
                if let Some(status_r) = self.status_r.take() {
                    let mut buf = [0u8; 4];
                    if read_exact_fd(status_r.as_raw_fd(), &mut buf)? == 4 {
                        let raw = i32::from_ne_bytes(buf);
                        self.saved_root_status = Some(raw);
                        wstatus_opt = Some(raw);
                    }
                }
            }

            if wstatus_opt.is_none() {
                // Subreaper exited unexpectedly without reporting child status — terminate the
                // entire execution domain (including root), record abnormal subreaper death so
                // retries cannot falsely acknowledge, and return error.
                let _ = self.domain.terminate_all();
                let sr_reap = waitpid_reap_bounded(self.subreaper_pid, SUBREAPER_REAP_TIMEOUT);
                let _ = stdout_reader.map(|r| r.collect_bounded(PIPE_DRAIN_TIMEOUT));
                let _ = stderr_reader.map(|r| r.collect_bounded(PIPE_DRAIN_TIMEOUT));
                if let Some(sr_status) = sr_reap {
                    let _ = self.record_reaped_subreaper(sr_status);
                }
                let reason =
                    "harness subreaper exited unexpectedly before reporting child exit status"
                        .to_string();
                if matches!(self.subreaper_state, SubreaperState::ReapedClean)
                    && !self.domain.has_verified_empty_cgroup()
                {
                    self.subreaper_state = SubreaperState::ReapedAbnormal {
                        reason: reason.clone(),
                    };
                }
                return Err(HarnessError::Io(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    reason,
                )));
            }

            // Root `H` has exited and been reaped by `S`: immediately retire the root PID
            // anchor so no retry scan can ever seed a reused root PID.
            self.domain.retire_root_anchor();

            // Terminate any lingering or reparented (`setsid()` / double-fork) descendants
            // still attached to our per-run subreaper before waiting for `S` to exit.
            if let Err(err) = self.domain.terminate_non_root_descendants() {
                // If `S` has ALREADY exited normally (`status.success()`, i.e. kernel `ECHILD`
                // proof that every adopted child exited and was reaped), quiescence is
                // established even if `/proc` had unrelated noise during scanning.
                // If `S` died abnormally, record `ReapedAbnormal` and fail closed.
                // If `S` is still running, do NOT block on `waitpid(S)`: return promptly so
                // `wait_run` transitions to `TeardownFailed` and unblocks callers.
                if let Some(sr_status) = waitpid_try_reap_status(self.subreaper_pid) {
                    if let Some(r) = stdout_reader {
                        self.saved_stdout
                            .extend_from_slice(&r.collect_bounded(PIPE_DRAIN_TIMEOUT));
                    }
                    if let Some(r) = stderr_reader {
                        self.saved_stderr
                            .extend_from_slice(&r.collect_bounded(PIPE_DRAIN_TIMEOUT));
                    }
                    self.record_reaped_subreaper(Some(sr_status))?;
                    return Ok(self.build_saved_output());
                }
                if let Some(r) = stdout_reader {
                    self.saved_stdout
                        .extend_from_slice(&r.collect_bounded(Duration::from_millis(50)));
                }
                if let Some(r) = stderr_reader {
                    self.saved_stderr
                        .extend_from_slice(&r.collect_bounded(Duration::from_millis(50)));
                }
                return Err(err);
            }

            // Bound subreaper reap (non-blocking `WNOHANG` polling) instead of blocking
            // indefinitely while `keepalive_w` is still open: if a false-empty scan missed a
            // live adopted child, the subreaper stays alive and we fail promptly, retaining
            // ownership so `wait_run` transitions to `TeardownFailed`.
            let Some(subreaper_status) =
                waitpid_reap_bounded(self.subreaper_pid, SUBREAPER_REAP_TIMEOUT)
            else {
                if let Some(r) = stdout_reader {
                    self.saved_stdout
                        .extend_from_slice(&r.collect_bounded(Duration::from_millis(50)));
                }
                if let Some(r) = stderr_reader {
                    self.saved_stderr
                        .extend_from_slice(&r.collect_bounded(Duration::from_millis(50)));
                }
                return Err(HarnessError::Io(io::Error::other(
                    "harness subreaper did not exit within reap bound after descendant teardown (live adopted child may remain)",
                )));
            };

            if let Some(r) = stdout_reader {
                self.saved_stdout
                    .extend_from_slice(&r.collect_bounded(PIPE_DRAIN_TIMEOUT));
            }
            if let Some(r) = stderr_reader {
                self.saved_stderr
                    .extend_from_slice(&r.collect_bounded(PIPE_DRAIN_TIMEOUT));
            }

            self.record_reaped_subreaper(subreaper_status)?;
            Ok(self.build_saved_output())
        }

        /// Terminates the entire execution domain (`H` + all reparented/cgroup descendants),
        /// reaps the per-run subreaper `S` (requiring verified normal exit status or an
        /// independently verified empty cgroup), and drains any buffered output non-blockingly.
        pub(in super::super) fn terminate_and_wait(&mut self) -> Result<ProcessOutput> {
            match &self.subreaper_state {
                SubreaperState::ReapedClean => {
                    self.domain.retire_subreaper_anchor();
                    self.domain.retire_root_anchor();
                    self.domain.terminate_all()?;
                    return Ok(self.build_saved_output());
                }
                SubreaperState::ReapedAbnormal { reason } => {
                    let reason = reason.clone();
                    self.domain.retire_subreaper_anchor();
                    self.domain.retire_root_anchor();
                    let _ = self.domain.terminate_all();
                    if self.domain.has_verified_empty_cgroup() {
                        self.subreaper_state = SubreaperState::ReapedClean;
                        return Ok(self.build_saved_output());
                    }
                    // Retain the abnormal subreaper failure across retries so cancellation
                    // and revocation NEVER drop the run while an unobserved descendant may
                    // still hold folder access.
                    return Err(HarnessError::Io(io::Error::other(reason)));
                }
                SubreaperState::Running => {}
            }

            if let Err(err) = self.domain.terminate_all() {
                if let Some(sr_status) = waitpid_try_reap_status(self.subreaper_pid) {
                    self.record_reaped_subreaper(Some(sr_status))?;
                } else {
                    return Err(err);
                }
            } else {
                // Bound subreaper reap BEFORE dropping `keepalive_w`: if `terminate_all()`
                // truly cleared the domain, `S` gets `ECHILD` and exits normally; if a
                // false-empty scan missed a live adopted child, `S` stays alive and we fail
                // promptly; if `S` died abnormally or status is unavailable (`ECHILD`),
                // `record_reaped_subreaper` fails closed and retains the failure across retries.
                let Some(sr_status) =
                    waitpid_reap_bounded(self.subreaper_pid, SUBREAPER_REAP_TIMEOUT)
                else {
                    return Err(HarnessError::Io(io::Error::other(
                        "harness subreaper did not exit within reap bound during cancellation teardown (live adopted child may remain)",
                    )));
                };
                self.record_reaped_subreaper(sr_status)?;
            }

            let mut wstatus_opt = self.saved_root_status;
            if wstatus_opt.is_none() {
                if let Some(status_r) = self.status_r.take() {
                    let bytes = drain_fd_nonblocking(status_r);
                    if bytes.len() >= 4 {
                        wstatus_opt =
                            Some(i32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
                    }
                }
            }
            let mut stdout = std::mem::take(&mut self.saved_stdout);
            if let Some(r) = self.stdout_r.take() {
                stdout.extend_from_slice(&drain_fd_nonblocking(r));
            }
            let mut stderr = std::mem::take(&mut self.saved_stderr);
            if let Some(r) = self.stderr_r.take() {
                stderr.extend_from_slice(&drain_fd_nonblocking(r));
            }

            let (exit_code, signal) = wstatus_opt
                .map(|raw| {
                    let st = ExitStatus::from_raw(raw);
                    (st.code(), st.signal())
                })
                .unwrap_or((None, None));

            Ok(ProcessOutput {
                exit_code,
                signal,
                stdout,
                stderr,
            })
        }
    }

    const SUBREAPER_REAP_TIMEOUT: Duration = Duration::from_millis(500);

    pub(super) struct BackgroundReaperState {
        pub(super) pending: Vec<libc::pid_t>,
        pub(super) worker_running: bool,
        pub(super) shutdown: bool,
    }

    pub(super) struct BackgroundReaper {
        pub(super) state: Mutex<BackgroundReaperState>,
        cv: Condvar,
    }

    impl BackgroundReaper {
        pub(super) fn new() -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new(BackgroundReaperState {
                    pending: Vec::new(),
                    worker_running: false,
                    shutdown: false,
                }),
                cv: Condvar::new(),
            })
        }

        #[cfg(test)]
        pub(super) fn shutdown(&self) {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            g.shutdown = true;
            self.cv.notify_all();
        }
    }

    pub(super) fn try_reap_pid_nonblocking(pid: libc::pid_t) -> bool {
        let mut status: libc::c_int = 0;
        let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if rc > 0 {
            return true;
        }
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ECHILD) {
                return true;
            }
        }
        false
    }

    fn build_background_reaper_worker<R>(
        reaper: Arc<BackgroundReaper>,
        try_reap: Arc<R>,
    ) -> Box<dyn FnOnce() + Send + 'static>
    where
        R: Fn(libc::pid_t) -> bool + Send + Sync + 'static,
    {
        Box::new(move || {
            struct WorkerReset<'a> {
                reaper: &'a Arc<BackgroundReaper>,
                armed: bool,
            }
            impl Drop for WorkerReset<'_> {
                fn drop(&mut self) {
                    if self.armed {
                        let mut g = self.reaper.state.lock().unwrap_or_else(|e| e.into_inner());
                        g.worker_running = false;
                    }
                }
            }
            let mut reset = WorkerReset {
                reaper: &reaper,
                armed: true,
            };
            loop {
                let mut g = reaper.state.lock().unwrap_or_else(|e| e.into_inner());
                while g.pending.is_empty() && !g.shutdown {
                    g = reaper.cv.wait(g).unwrap_or_else(|e| e.into_inner());
                }
                g.pending.retain(|&p| !try_reap(p));
                if g.pending.is_empty() && g.shutdown {
                    g.worker_running = false;
                    reset.armed = false;
                    return;
                }
                if !g.pending.is_empty() {
                    let (g2, _) = reaper
                        .cv
                        .wait_timeout(g, Duration::from_millis(25))
                        .unwrap_or_else(|e| e.into_inner());
                    drop(g2);
                }
            }
        })
    }

    /// Eagerly starts the single shared background reaper thread before launching a Linux
    /// harness so `Drop` never needs to spawn a thread (it only pushes + notifies `Condvar`).
    /// Propagates thread-creation errors cleanly so launch fails closed if startup fails.
    pub(super) fn ensure_started_with<R, S>(
        reaper: &Arc<BackgroundReaper>,
        try_reap: Arc<R>,
        spawn_worker: S,
    ) -> io::Result<()>
    where
        R: Fn(libc::pid_t) -> bool + Send + Sync + 'static,
        S: FnOnce(Box<dyn FnOnce() + Send + 'static>) -> io::Result<()>,
    {
        let mut guard = reaper.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.worker_running {
            return Ok(());
        }
        let worker = build_background_reaper_worker(Arc::clone(reaper), try_reap);
        spawn_worker(worker)?;
        guard.worker_running = true;
        Ok(())
    }

    /// Opportunistically reaps any already-exited pending PIDs, enqueues `pid` if still
    /// unreaped, and wakes the eagerly-started shared background reaper via `Condvar`
    /// without spawning a thread in `Drop`. If the worker was not started yet, attempts a
    /// recoverable spawn and retains `pending` on failure.
    pub(super) fn enqueue_reap_with<R, S>(
        reaper: &Arc<BackgroundReaper>,
        pid: libc::pid_t,
        try_reap: Arc<R>,
        spawn_worker: S,
    ) where
        R: Fn(libc::pid_t) -> bool + Send + Sync + 'static,
        S: FnOnce(Box<dyn FnOnce() + Send + 'static>) -> io::Result<()>,
    {
        if pid <= 1 {
            return;
        }
        let mut guard = reaper.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.pending.retain(|&p| !try_reap(p));
        if !guard.pending.contains(&pid) && !try_reap(pid) {
            guard.pending.push(pid);
        }
        if guard.pending.is_empty() {
            return;
        }
        if guard.worker_running {
            reaper.cv.notify_one();
            return;
        }

        let worker = build_background_reaper_worker(Arc::clone(reaper), try_reap);
        if spawn_worker(worker).is_ok() {
            guard.worker_running = true;
            reaper.cv.notify_one();
        }
    }

    fn global_background_reaper() -> &'static Arc<BackgroundReaper> {
        static REAPER: std::sync::OnceLock<Arc<BackgroundReaper>> = std::sync::OnceLock::new();
        REAPER.get_or_init(BackgroundReaper::new)
    }

    fn ensure_background_reaper_started() -> Result<()> {
        ensure_started_with(
            global_background_reaper(),
            Arc::new(try_reap_pid_nonblocking),
            |worker| {
                std::thread::Builder::new()
                    .name("chariox-subreaper-reaper".to_string())
                    .spawn(worker)
                    .map(|_| ())
            },
        )
        .map_err(HarnessError::Io)
    }

    /// Hands off a timed-out subreaper PID to the eagerly-started process-wide shared
    /// background reaper thread via infallible `Mutex` push + `Condvar` wakeup so `Drop`
    /// stays bounded without leaking an unreaped zombie or spawning a thread during `Drop`.
    fn enqueue_background_subreaper_reap(pid: libc::pid_t) {
        enqueue_reap_with(
            global_background_reaper(),
            pid,
            Arc::new(try_reap_pid_nonblocking),
            |worker| {
                std::thread::Builder::new()
                    .name("chariox-subreaper-reaper".to_string())
                    .spawn(worker)
                    .map(|_| ())
            },
        );
    }

    /// Verifies that the running Linux kernel permits `pidfd_open` + `pidfd_send_signal`
    /// so teardown and keepalive-EOF cleanup never need to fall back to bare numeric `kill`.
    fn ensure_linux_pidfd_supported() -> Result<()> {
        let self_pid = unsafe { libc::getpid() };
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, self_pid, 0) };
        if fd < 0 {
            let err = io::Error::last_os_error();
            return Err(HarnessError::Io(io::Error::other(format!(
                "Linux pidfd_open required for PID-reuse-safe harness teardown is unavailable: {err}"
            ))));
        }
        let rc = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                fd as RawFd,
                0 as libc::c_int,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        let send_err = if rc < 0 {
            Some(io::Error::last_os_error())
        } else {
            None
        };
        unsafe { libc::close(fd as RawFd) };
        if let Some(err) = send_err {
            return Err(HarnessError::Io(io::Error::other(format!(
                "Linux pidfd_send_signal required for PID-reuse-safe harness teardown is unavailable: {err}"
            ))));
        }
        Ok(())
    }

    /// Polls `waitpid(pid, WNOHANG)` up to `timeout`.
    /// Returns:
    /// - `Some(Some(status))` if `pid` exited and was reaped,
    /// - `Some(None)` if `pid` was already reaped (`ECHILD`),
    /// - `None` if `pid` is still alive after `timeout`.
    fn waitpid_reap_bounded(pid: libc::pid_t, timeout: Duration) -> Option<Option<ExitStatus>> {
        if pid <= 1 {
            return Some(None);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let mut status: libc::c_int = 0;
            let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            if rc > 0 {
                return Some(Some(ExitStatus::from_raw(status)));
            }
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if err.raw_os_error() == Some(libc::ECHILD) {
                    return Some(None);
                }
                return None;
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn waitpid_try_reap_status(pid: libc::pid_t) -> Option<ExitStatus> {
        if pid <= 1 {
            return None;
        }
        loop {
            let mut status: libc::c_int = 0;
            let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
            if rc > 0 {
                return Some(ExitStatus::from_raw(status));
            }
            if rc == 0 {
                return None;
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return None;
        }
    }

    pub(in super::super) fn spawn_parked_at_barrier(
        program: &Path,
        args: &[String],
        env: &[(String, String)],
        workspace: &PreparedWorkspace,
    ) -> Result<ParkedHarness> {
        ensure_linux_pidfd_supported()?;
        ensure_background_reaper_started()?;
        let domain_token = generate_domain_token();
        let linux_plan = super::super::containment::build_linux_landlock_plan(workspace, program)?;

        // Pre-allocate all C-strings and pointer tables BEFORE `fork()` so child code is
        // 100% async-signal-safe (zero heap allocations after `fork()`).
        let program_c = CString::new(program.as_os_str().as_bytes()).map_err(|_| {
            HarnessError::InvalidRequest("harness program path contains NUL".to_string())
        })?;
        let mut argv_c = Vec::with_capacity(args.len() + 1);
        argv_c.push(program_c.clone());
        for arg in args {
            argv_c.push(CString::new(arg.as_bytes()).map_err(|_| {
                HarnessError::InvalidRequest("harness arg contains NUL".to_string())
            })?);
        }
        let mut argv_ptrs: Vec<*const libc::c_char> = argv_c.iter().map(|s| s.as_ptr()).collect();
        argv_ptrs.push(std::ptr::null());

        let mut env_map = BTreeMap::new();
        env_map.insert(
            "PATH".to_string(),
            "/usr/bin:/bin:/usr/sbin:/sbin".to_string(),
        );
        for (k, v) in env {
            env_map.insert(k.clone(), v.clone());
        }
        env_map.insert(DOMAIN_ENV_KEY.to_string(), domain_token.clone());
        let mut envp_c = Vec::with_capacity(env_map.len());
        for (k, v) in &env_map {
            envp_c.push(CString::new(format!("{k}={v}")).map_err(|_| {
                HarnessError::InvalidRequest("harness env contains NUL".to_string())
            })?);
        }
        let mut envp_ptrs: Vec<*const libc::c_char> = envp_c.iter().map(|s| s.as_ptr()).collect();
        envp_ptrs.push(std::ptr::null());

        let (stdout_r, stdout_w) = create_cloexec_pipe()?;
        let (stderr_r, stderr_w) = create_cloexec_pipe()?;
        let (ready_r, ready_w) = create_cloexec_pipe()?;
        let (barrier_r, barrier_w) = create_cloexec_pipe()?;
        let (status_r, status_w) = create_cloexec_pipe()?;
        let (exec_err_r, exec_err_w) = create_cloexec_pipe()?;
        let (keepalive_r, keepalive_w) = create_cloexec_pipe()?;
        let ws_fd = dup_cloexec(workspace.workspace_fd())?;
        let dev_null_raw =
            unsafe { libc::open(c"/dev/null".as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
        if dev_null_raw < 0 {
            return Err(HarnessError::Io(io::Error::last_os_error()));
        }
        let dev_null = lift_fd_above_stdio(unsafe { OwnedFd::from_raw_fd(dev_null_raw) })?;
        let cgroup_pre = LinuxCgroup::try_create_dir(&domain_token);
        let cgroup_kill_fd = cgroup_pre.as_ref().and_then(|cg| cg.open_kill_fd());
        let cgroup_kill_raw: RawFd = cgroup_kill_fd.as_ref().map_or(-1, |fd| fd.as_raw_fd());
        #[cfg(test)]
        let force_signal_errno: Option<i32> =
            std::env::var_os("CHARIOX_TEST_SUBREAPER_FORCE_SIGNAL_ERRNO").map(|_| libc::EPERM);

        let stdout_w_raw = stdout_w.as_raw_fd();
        let stderr_w_raw = stderr_w.as_raw_fd();
        let ready_w_raw = ready_w.as_raw_fd();
        let barrier_r_raw = barrier_r.as_raw_fd();
        let status_w_raw = status_w.as_raw_fd();
        let exec_err_w_raw = exec_err_w.as_raw_fd();
        let keepalive_r_raw = keepalive_r.as_raw_fd();
        let ws_fd_raw = ws_fd.as_raw_fd();
        let dev_null_fd = dev_null.as_raw_fd();

        let sr_pid = unsafe { libc::fork() };
        if sr_pid < 0 {
            return Err(HarnessError::Io(io::Error::last_os_error()));
        }

        if sr_pid == 0 {
            // === Inside per-run subreaper process S ===
            // NOTE: Never set `PR_SET_PDEATHSIG` here because Linux binds PDEATHSIG to the
            // spawning OS thread (not the process), which would kill S as soon as a short-lived
            // launcher thread exits. Instead, S monitors the parent-owned `keepalive_r` pipe
            // (which delivers POLLHUP if the parent process dies or drops the run handle).
            unsafe {
                let _ = libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0);
                let _ = libc::setpgid(0, 0);

                // Close EVERY inherited FD outside this launch's explicit allowlist (including
                // concurrent launches' CLOEXEC pipes, DB handles, sockets, etc.) because S does
                // not call execve(). Fail closed (refuse to launch) if the allowlist cannot be
                // enforced.
                if let Err(errno) = close_all_fds_except(&[
                    dev_null_fd,
                    stdout_w_raw,
                    stderr_w_raw,
                    ready_w_raw,
                    barrier_r_raw,
                    status_w_raw,
                    exec_err_w_raw,
                    keepalive_r_raw,
                    ws_fd_raw,
                    cgroup_kill_raw,
                ]) {
                    let _ = write_all_fd(exec_err_w_raw, &errno.to_ne_bytes());
                    libc::_exit(126);
                }

                // Block SIGCHLD and create a signalfd so S can poll both child exits and
                // parent keepalive EOF without busy-waiting.
                let mut mask: libc::sigset_t = std::mem::zeroed();
                let mut old_mask: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut mask);
                libc::sigaddset(&mut mask, libc::SIGCHLD);
                let _ = libc::sigprocmask(libc::SIG_BLOCK, &mask, &mut old_mask);
                let sigfd_raw = libc::signalfd(-1, &mask, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC);

                let h_pid = libc::fork();
                if h_pid < 0 {
                    let errno = io::Error::last_os_error()
                        .raw_os_error()
                        .unwrap_or(libc::EAGAIN);
                    let _ = write_all_fd(exec_err_w_raw, &errno.to_ne_bytes());
                    libc::_exit(127);
                }

                if h_pid == 0 {
                    // === Inside harness child H ===
                    let _ = libc::sigprocmask(libc::SIG_SETMASK, &old_mask, std::ptr::null_mut());
                    if sigfd_raw >= 0 {
                        libc::close(sigfd_raw);
                    }
                    if cgroup_kill_raw >= 0 {
                        libc::close(cgroup_kill_raw);
                    }
                    libc::close(status_w_raw);
                    libc::close(keepalive_r_raw);

                    if libc::setpgid(0, 0) != 0 {
                        report_errno_and_exit(exec_err_w_raw, 126);
                    }
                    if libc::dup2(dev_null_fd, 0) < 0
                        || libc::dup2(stdout_w_raw, 1) < 0
                        || libc::dup2(stderr_w_raw, 2) < 0
                    {
                        report_errno_and_exit(exec_err_w_raw, 126);
                    }
                    if libc::fchdir(ws_fd_raw) != 0 {
                        report_errno_and_exit(exec_err_w_raw, 126);
                    }
                    if let Err(err) = super::super::containment::apply_linux_landlock_in_pre_exec(
                        &linux_plan,
                        ws_fd_raw,
                    ) {
                        let errno = err.raw_os_error().unwrap_or(libc::EPERM);
                        let _ = write_all_fd(exec_err_w_raw, &errno.to_ne_bytes());
                        libc::_exit(126);
                    }

                    // Signal parent that containment is active and H is parked before execve.
                    let my_pid = libc::getpid().to_ne_bytes();
                    if write_all_fd(ready_w_raw, &my_pid).is_err() {
                        libc::_exit(126);
                    }
                    libc::close(ready_w_raw);

                    // Wait at kernel-held pre-exec barrier for 'G' (go) or 'A' (abort).
                    let mut cmd_byte = [0u8; 1];
                    match read_one_fd(barrier_r_raw, &mut cmd_byte) {
                        Ok(1) if cmd_byte[0] == b'G' => {
                            libc::close(barrier_r_raw);
                        }
                        _ => {
                            libc::close(barrier_r_raw);
                            let _ = write_all_fd(exec_err_w_raw, &libc::ECANCELED.to_ne_bytes());
                            libc::_exit(126);
                        }
                    }

                    // All non-stdio FDs have FD_CLOEXEC and close atomically on execve.
                    libc::execve(program_c.as_ptr(), argv_ptrs.as_ptr(), envp_ptrs.as_ptr());
                    report_errno_and_exit(exec_err_w_raw, 127);
                }

                // === Back inside subreaper S ===
                // Close EVERY FD except S's own status pipe, keepalive pipe, signalfd, and
                // optional `cgroup.kill` FD so S holds ZERO folder, stdio, barrier, or
                // concurrent-launch FDs. Fail closed if descriptor scrubbing cannot be enforced.
                let scrub_res = close_all_fds_except(&[
                    status_w_raw,
                    keepalive_r_raw,
                    sigfd_raw,
                    cgroup_kill_raw,
                ]);
                if let Err(errno) = scrub_res {
                    let _ = write_all_fd(exec_err_w_raw, &errno.to_ne_bytes());
                    if h_pid > 1 {
                        libc::kill(h_pid, libc::SIGKILL);
                        let _ = waitpid_reap_status(h_pid);
                    }
                    libc::_exit(126);
                }

                let my_pid = libc::getpid();
                let mut init_path_buf = [0u8; 64];
                let mut init_stat_buf = [0u8; 1024];
                let my_started =
                    read_linux_stat_noalloc_pid(my_pid, &mut init_path_buf, &mut init_stat_buf)
                        .map(|(_, started, _)| started)
                        .unwrap_or(0);
                let root_started =
                    read_linux_stat_noalloc_pid(h_pid, &mut init_path_buf, &mut init_stat_buf)
                        .map(|(_, started, _)| started);
                let mut reported_root = false;
                let mut parent_gone = false;
                let mut consecutive_signal_failures: u32 = 0;
                let mut keepalive_poll_ms: libc::c_int = 25;
                loop {
                    loop {
                        let mut wstatus: libc::c_int = 0;
                        let reaped = libc::waitpid(-1, &mut wstatus, libc::WNOHANG);
                        if reaped > 0 {
                            if reaped == h_pid && !reported_root {
                                let _ = write_all_fd(status_w_raw, &wstatus.to_ne_bytes());
                                libc::close(status_w_raw);
                                reported_root = true;
                            }
                            continue;
                        }
                        if reaped == 0 {
                            break;
                        }
                        let err = io::Error::last_os_error();
                        if err.kind() == io::ErrorKind::Interrupted {
                            continue;
                        }
                        // ECHILD: zero direct children or reparented descendants remain.
                        // Subreaper NEVER exits before ECHILD so live adopted descendants
                        // are never orphaned to PID 1.
                        if !reported_root {
                            libc::close(status_w_raw);
                        }
                        libc::_exit(0);
                    }

                    if parent_gone {
                        // Terminate every surviving process in this subreaper's entire domain
                        // (cgroup.kill when available + verified pidfd scan) and back off
                        // cleanly on persistent signal errors without ever exiting early while
                        // live children remain (signalfd still wakes immediately on SIGCHLD).
                        let sweep_err = {
                            #[cfg(test)]
                            let injected = force_signal_errno;
                            #[cfg(not(test))]
                            let injected: Option<i32> = None;
                            if let Some(errno) = injected {
                                Some(errno)
                            } else {
                                let _ = write_cgroup_kill_fd(cgroup_kill_raw);
                                kill_linux_subreaper_domain(
                                    my_pid,
                                    my_started,
                                    h_pid,
                                    root_started,
                                    reported_root,
                                )
                            }
                        };
                        keepalive_poll_ms = keepalive_backoff_timeout_ms(
                            sweep_err,
                            &mut consecutive_signal_failures,
                        );
                    }

                    if sigfd_raw >= 0 {
                        let mut pfds = [
                            libc::pollfd {
                                fd: sigfd_raw,
                                events: libc::POLLIN,
                                revents: 0,
                            },
                            libc::pollfd {
                                fd: keepalive_r_raw,
                                events: libc::POLLIN,
                                revents: 0,
                            },
                        ];
                        let nfds: libc::nfds_t = if parent_gone { 1 } else { 2 };
                        let timeout_ms = if parent_gone { keepalive_poll_ms } else { -1 };
                        let rc = libc::poll(pfds.as_mut_ptr(), nfds, timeout_ms);
                        if rc > 0 {
                            if (pfds[0].revents & libc::POLLIN) != 0 {
                                let mut ssi = [0u8; 128];
                                while libc::read(sigfd_raw, ssi.as_mut_ptr().cast(), ssi.len()) > 0
                                {
                                }
                            }
                            if !parent_gone
                                && (pfds[1].revents
                                    & (libc::POLLIN | libc::POLLHUP | libc::POLLERR))
                                    != 0
                            {
                                parent_gone = true;
                                libc::close(keepalive_r_raw);
                                let sweep_err = {
                                    #[cfg(test)]
                                    let injected = force_signal_errno;
                                    #[cfg(not(test))]
                                    let injected: Option<i32> = None;
                                    if let Some(errno) = injected {
                                        Some(errno)
                                    } else {
                                        let _ = write_cgroup_kill_fd(cgroup_kill_raw);
                                        kill_linux_subreaper_domain(
                                            my_pid,
                                            my_started,
                                            h_pid,
                                            root_started,
                                            reported_root,
                                        )
                                    }
                                };
                                keepalive_poll_ms = keepalive_backoff_timeout_ms(
                                    sweep_err,
                                    &mut consecutive_signal_failures,
                                );
                            }
                        }
                    } else {
                        let mut pfd = libc::pollfd {
                            fd: keepalive_r_raw,
                            events: libc::POLLIN,
                            revents: 0,
                        };
                        let rc = if parent_gone {
                            libc::poll(std::ptr::null_mut(), 0, keepalive_poll_ms)
                        } else {
                            libc::poll(&mut pfd, 1, 25)
                        };
                        if !parent_gone
                            && rc > 0
                            && (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0
                        {
                            parent_gone = true;
                            libc::close(keepalive_r_raw);
                            let sweep_err = {
                                #[cfg(test)]
                                let injected = force_signal_errno;
                                #[cfg(not(test))]
                                let injected: Option<i32> = None;
                                if let Some(errno) = injected {
                                    Some(errno)
                                } else {
                                    let _ = write_cgroup_kill_fd(cgroup_kill_raw);
                                    kill_linux_subreaper_domain(
                                        my_pid,
                                        my_started,
                                        h_pid,
                                        root_started,
                                        reported_root,
                                    )
                                }
                            };
                            keepalive_poll_ms = keepalive_backoff_timeout_ms(
                                sweep_err,
                                &mut consecutive_signal_failures,
                            );
                        }
                    }
                }
            }
        }

        // === Parent process ===
        // Drop child-owned ends immediately so EOF propagation works accurately.
        drop(ws_fd);
        drop(dev_null);
        drop(cgroup_kill_fd);
        drop(stdout_w);
        drop(stderr_w);
        drop(ready_w);
        drop(barrier_r);
        drop(status_w);
        drop(exec_err_w);
        drop(keepalive_r);

        let mut pid_buf = [0u8; 4];
        let got = read_exact_fd(ready_r.as_raw_fd(), &mut pid_buf)?;
        drop(ready_r);
        if got != 4 {
            drop(barrier_w);
            let mut err_buf = [0u8; 4];
            let err_got = read_exact_fd(exec_err_r.as_raw_fd(), &mut err_buf).unwrap_or(0);
            let _ = waitpid_reap_status(sr_pid);
            drop(keepalive_w);
            if err_got == 4 {
                let errno = i32::from_ne_bytes(err_buf);
                return Err(HarnessError::Io(io::Error::from_raw_os_error(errno)));
            }
            return Err(HarnessError::Io(io::Error::other(
                "harness failed before pre-exec barrier",
            )));
        }

        let raw_pid = libc::pid_t::from_ne_bytes(pid_buf);
        if raw_pid <= 1 {
            drop(barrier_w);
            let _ = waitpid_reap_status(sr_pid);
            drop(keepalive_w);
            return Err(HarnessError::Io(io::Error::other(
                "harness reported invalid child PID at barrier",
            )));
        }
        let harness_pid = raw_pid as u32;
        let cgroup = cgroup_pre.and_then(|cg| {
            if cg.attach_pid(harness_pid) {
                Some(Arc::new(cg))
            } else {
                None
            }
        });

        Ok(ParkedHarness {
            harness_pid,
            subreaper_pid: sr_pid,
            barrier_w: Some(barrier_w),
            exec_err_r: Some(exec_err_r),
            status_r: Some(status_r),
            stdout_r: Some(stdout_r),
            stderr_r: Some(stderr_r),
            keepalive_w: Some(keepalive_w),
            cgroup,
            reaped: false,
        })
    }

    const MAX_SUBREAPER_TRACKED_PROCS: usize = 2048;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(super) enum SubreaperSignalOutcome {
        /// Delivered via `pidfd_send_signal`, target already exited (`ESRCH`), or live start
        /// identity no longer matched (PID reused; refused to signal).
        Done,
        /// `pidfd_open` or `pidfd_send_signal` failed with a non-`ESRCH` OS error (e.g.
        /// `EPERM`, `EMFILE`, `ENOSYS`); never falls back to bare numeric `libc::kill`.
        Failed(i32),
    }

    /// Writes `"1\n"` to the subreaper's pre-opened `cgroup.kill` FD (zero heap allocation)
    /// to trigger atomic kernel-side termination of the harness cgroup subtree.
    pub(super) unsafe fn write_cgroup_kill_fd(fd: RawFd) -> bool {
        if fd < 0 {
            return false;
        }
        libc::write(fd, b"1\n".as_ptr().cast(), 2) == 2
    }

    /// Computes the keepalive-EOF retry poll interval (ms) with bounded backoff so the
    /// subreaper NEVER exits early while live adopted children remain and NEVER busy-spins
    /// on persistent signal errors (while `signalfd` still wakes immediately on `SIGCHLD`).
    pub(super) fn keepalive_backoff_timeout_ms(
        sweep_err: Option<i32>,
        consecutive_failures: &mut u32,
    ) -> libc::c_int {
        if sweep_err.is_some() {
            *consecutive_failures = consecutive_failures.saturating_add(1);
            match *consecutive_failures {
                1..=5 => 100,
                6..=15 => 250,
                _ => 1000,
            }
        } else {
            *consecutive_failures = 0;
            25
        }
    }

    #[derive(Clone, Copy)]
    pub(super) struct SubreaperProcRecord {
        pub(super) pid: libc::pid_t,
        pub(super) ppid: libc::pid_t,
        pub(super) started: u64,
        pub(super) is_zombie: bool,
    }

    /// Pure stack-based (zero heap allocation) transitive domain selection and verified
    /// signalling for the Linux subreaper keepalive-EOF fallback.
    ///
    /// Enforces the exact same temporal + post-scan intermediate-parent start-identity
    /// checks as `collect_live_members_from_snapshot`:
    /// - Direct/adopted children of `my_pid` require `!is_zombie && started >= my_started`.
    /// - `root_pid` (when `!reported_root`) requires matching `root_started` + post-scan validation.
    /// - Every transitive `parent -> child` edge requires `!parent.is_zombie`,
    ///   `child.started >= parent.started`, and post-scan `validate_parent(parent.pid, parent.started)`.
    /// - Every selected target is handed to `signal_verified(pid, started)` (`pidfd_open` +
    ///   `pidfd_send_signal` only, returning `SubreaperSignalOutcome`).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn kill_subreaper_domain_from_records<V, S>(
        my_pid: libc::pid_t,
        my_started: u64,
        root_pid: libc::pid_t,
        root_started: Option<u64>,
        reported_root: bool,
        procs: &[SubreaperProcRecord],
        out_in_domain: &mut [bool],
        mut validate_parent: V,
        mut signal_verified: S,
    ) -> Option<i32>
    where
        V: FnMut(libc::pid_t, u64) -> bool,
        S: FnMut(libc::pid_t, u64) -> SubreaperSignalOutcome,
    {
        let len = procs
            .len()
            .min(out_in_domain.len())
            .min(MAX_SUBREAPER_TRACKED_PROCS);
        out_in_domain[..len].fill(false);
        // 0 = unchecked, 1 = validated alive with matching start time, 2 = invalid/reused.
        let mut parent_checked = [0u8; MAX_SUBREAPER_TRACKED_PROCS];

        // 1. Seed direct/adopted children of `my_pid` (the currently-executing subreaper itself)
        //    and verified `root_pid` (only when not yet reaped and start identity matches).
        for i in 0..len {
            let rec = procs[i];
            if rec.pid <= 1 || rec.pid == my_pid || rec.is_zombie {
                continue;
            }
            if rec.ppid == my_pid && rec.started >= my_started {
                out_in_domain[i] = true;
            } else if !reported_root
                && root_pid > 1
                && root_pid != my_pid
                && rec.pid == root_pid
                && root_started.is_some_and(|rs| rs == rec.started)
                && validate_parent(root_pid, rec.started)
            {
                out_in_domain[i] = true;
                parent_checked[i] = 1;
            }
        }

        // 2. Transitive PPID closure with temporal ordering (`child.started >= parent.started`)
        //    and post-scan intermediate-parent `(pid, started)` revalidation.
        loop {
            let mut added = false;
            for i in 0..len {
                if out_in_domain[i] {
                    continue;
                }
                let child = procs[i];
                if child.pid <= 1 || child.pid == my_pid || child.is_zombie {
                    continue;
                }
                for j in 0..len {
                    if !out_in_domain[j] || procs[j].pid != child.ppid {
                        continue;
                    }
                    let parent = procs[j];
                    if parent.is_zombie || child.started < parent.started {
                        continue;
                    }
                    if parent_checked[j] == 0 {
                        parent_checked[j] = if validate_parent(parent.pid, parent.started) {
                            1
                        } else {
                            2
                        };
                    }
                    if parent_checked[j] == 1 {
                        out_in_domain[i] = true;
                        added = true;
                        break;
                    }
                }
            }
            if !added {
                break;
            }
        }

        // 3. Signal every verified live target via identity-checked pidfd sender.
        let mut first_error: Option<i32> = None;
        for i in 0..len {
            if out_in_domain[i] && parent_checked[i] != 2 {
                let rec = procs[i];
                if rec.pid > 1 && rec.pid != my_pid && !rec.is_zombie {
                    if let SubreaperSignalOutcome::Failed(errno) =
                        signal_verified(rec.pid, rec.started)
                    {
                        if first_error.is_none() {
                            first_error = Some(errno);
                        }
                    }
                }
            }
        }
        first_error
    }

    /// Async-signal-safe (zero heap allocation) full-domain termination inside Linux
    /// `PR_SET_CHILD_SUBREAPER` process `S` on parent keepalive EOF. Scans `/proc` using
    /// `getdents64` + `/proc/<pid>/stat`, validates parent/child temporal ordering and
    /// post-scan intermediate-parent start identities, and signals targets strictly through
    /// `pidfd_open` + start-time recheck + `pidfd_send_signal` (never bare numeric `kill`).
    /// Returns `Some(errno)` if any non-`ESRCH` signal failure occurred during the sweep.
    unsafe fn kill_linux_subreaper_domain(
        my_pid: libc::pid_t,
        my_started: u64,
        root_pid: libc::pid_t,
        root_started: Option<u64>,
        reported_root: bool,
    ) -> Option<i32> {
        let mut first_error: Option<i32> = None;
        let dir_fd = libc::open(
            c"/proc".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        );
        if dir_fd < 0 {
            if !reported_root && root_pid > 1 && root_pid != my_pid {
                if let Some(rs) = root_started {
                    if let SubreaperSignalOutcome::Failed(errno) =
                        signal_linux_verified_noalloc(my_pid, root_pid, rs, libc::SIGKILL)
                    {
                        first_error = Some(errno);
                    }
                }
            }
            return first_error;
        }
        let mut procs = [SubreaperProcRecord {
            pid: 0,
            ppid: 0,
            started: 0,
            is_zombie: false,
        }; MAX_SUBREAPER_TRACKED_PROCS];
        let mut proc_count = 0usize;
        let mut saw_root = false;
        let mut buf = [0u8; 4096];
        let mut stat_buf = [0u8; 1024];
        let mut path_buf = [0u8; 64];

        loop {
            let nread = libc::syscall(libc::SYS_getdents64, dir_fd, buf.as_mut_ptr(), buf.len());
            if nread <= 0 {
                break;
            }
            let total = nread as usize;
            let mut pos = 0usize;
            while pos + 19 < total {
                let reclen = u16::from_ne_bytes([buf[pos + 16], buf[pos + 17]]) as usize;
                if reclen == 0 || pos + reclen > total {
                    break;
                }
                let name_start = pos + 19;
                let mut name_end = name_start;
                while name_end < pos + reclen && buf[name_end] != 0 {
                    name_end += 1;
                }
                let name = &buf[name_start..name_end];
                if let Some(pid_raw) = parse_ascii_fd(name) {
                    let pid = pid_raw as libc::pid_t;
                    if pid > 1 && pid != my_pid {
                        if let Some((ppid, started, is_zombie)) =
                            read_linux_stat_noalloc_digits(name, &mut path_buf, &mut stat_buf)
                        {
                            if proc_count < MAX_SUBREAPER_TRACKED_PROCS {
                                if pid == root_pid {
                                    saw_root = true;
                                }
                                procs[proc_count] = SubreaperProcRecord {
                                    pid,
                                    ppid,
                                    started,
                                    is_zombie,
                                };
                                proc_count += 1;
                            } else if ppid == my_pid && !is_zombie && started >= my_started {
                                // Overflow fallback when host process count exceeds stack
                                // table: still verify direct/adopted child via pidfd + stat.
                                if let SubreaperSignalOutcome::Failed(errno) =
                                    signal_linux_verified_noalloc(
                                        my_pid,
                                        pid,
                                        started,
                                        libc::SIGKILL,
                                    )
                                {
                                    if first_error.is_none() {
                                        first_error = Some(errno);
                                    }
                                }
                            }
                        }
                    }
                }
                pos += reclen;
            }
        }
        libc::close(dir_fd);

        let mut in_domain = [false; MAX_SUBREAPER_TRACKED_PROCS];
        if let Some(errno) = kill_subreaper_domain_from_records(
            my_pid,
            my_started,
            root_pid,
            root_started,
            reported_root,
            &procs[..proc_count],
            &mut in_domain[..proc_count],
            |parent_pid, expected_started| {
                read_linux_stat_noalloc_pid(parent_pid, &mut path_buf, &mut stat_buf).is_some_and(
                    |(_, started, is_zombie)| !is_zombie && started == expected_started,
                )
            },
            |target_pid, expected_started| {
                signal_linux_verified_noalloc(my_pid, target_pid, expected_started, libc::SIGKILL)
            },
        ) {
            if first_error.is_none() {
                first_error = Some(errno);
            }
        }

        // If the table overflowed before seeing `root_pid`, still send a verified signal to it.
        if !reported_root && !saw_root && root_pid > 1 && root_pid != my_pid {
            if let Some(rs) = root_started {
                if let SubreaperSignalOutcome::Failed(errno) =
                    signal_linux_verified_noalloc(my_pid, root_pid, rs, libc::SIGKILL)
                {
                    if first_error.is_none() {
                        first_error = Some(errno);
                    }
                }
            }
        }
        first_error
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn signal_linux_verified_noalloc_with<O, M, S, C>(
        my_pid: libc::pid_t,
        pid: libc::pid_t,
        expected_started: u64,
        sig: libc::c_int,
        mut open_pidfd: O,
        mut matches_started: M,
        mut send_pidfd_signal: S,
        mut close_pidfd: C,
    ) -> SubreaperSignalOutcome
    where
        O: FnMut(libc::pid_t) -> std::result::Result<RawFd, i32>,
        M: FnMut(libc::pid_t, u64) -> bool,
        S: FnMut(RawFd, libc::c_int) -> std::result::Result<(), i32>,
        C: FnMut(RawFd),
    {
        if pid <= 1 || pid == my_pid {
            return SubreaperSignalOutcome::Done;
        }
        let pidfd = match open_pidfd(pid) {
            Ok(fd) => fd,
            Err(libc::ESRCH) => return SubreaperSignalOutcome::Done,
            // Never fall back to bare numeric `libc::kill` when `pidfd_open` fails.
            Err(errno) => return SubreaperSignalOutcome::Failed(errno),
        };
        let outcome = if matches_started(pid, expected_started) {
            match send_pidfd_signal(pidfd, sig) {
                Ok(()) | Err(libc::ESRCH) => SubreaperSignalOutcome::Done,
                Err(errno) => SubreaperSignalOutcome::Failed(errno),
            }
        } else {
            SubreaperSignalOutcome::Done
        };
        close_pidfd(pidfd);
        outcome
    }

    /// Zero-allocation, PID-reuse-safe Linux signal helper for the subreaper process.
    /// Pins the target with `pidfd_open`, re-verifies live `/proc/<pid>/stat` start time
    /// while the pidfd is open, and signals strictly via `pidfd_send_signal`. Never falls
    /// back to bare numeric `libc::kill`, and reports non-`ESRCH` failures cleanly.
    pub(super) unsafe fn signal_linux_verified_noalloc(
        my_pid: libc::pid_t,
        pid: libc::pid_t,
        expected_started: u64,
        sig: libc::c_int,
    ) -> SubreaperSignalOutcome {
        let mut path_buf = [0u8; 64];
        let mut stat_buf = [0u8; 1024];
        signal_linux_verified_noalloc_with(
            my_pid,
            pid,
            expected_started,
            sig,
            |target_pid| {
                let fd = libc::syscall(libc::SYS_pidfd_open, target_pid, 0);
                if fd >= 0 {
                    Ok(fd as RawFd)
                } else {
                    Err(io::Error::last_os_error()
                        .raw_os_error()
                        .unwrap_or(libc::EINVAL))
                }
            },
            |target_pid, expected| {
                read_linux_stat_noalloc_pid(target_pid, &mut path_buf, &mut stat_buf)
                    .is_some_and(|(_, started, is_zombie)| !is_zombie && started == expected)
            },
            |pidfd, signal| {
                let rc = libc::syscall(
                    libc::SYS_pidfd_send_signal,
                    pidfd,
                    signal,
                    std::ptr::null::<libc::siginfo_t>(),
                    0,
                );
                if rc == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error()
                        .raw_os_error()
                        .unwrap_or(libc::EINVAL))
                }
            },
            |pidfd| {
                libc::close(pidfd);
            },
        )
    }

    fn format_pid_digits(pid: libc::pid_t, buf: &mut [u8; 20]) -> Option<&[u8]> {
        if pid <= 0 {
            return None;
        }
        let mut n = pid as u64;
        let mut pos = buf.len();
        while n > 0 {
            pos -= 1;
            buf[pos] = b'0' + (n % 10) as u8;
            n /= 10;
        }
        Some(&buf[pos..])
    }

    pub(super) unsafe fn read_linux_stat_noalloc_pid(
        pid: libc::pid_t,
        path_buf: &mut [u8; 64],
        stat_buf: &mut [u8; 1024],
    ) -> Option<(libc::pid_t, u64, bool)> {
        let mut digits_buf = [0u8; 20];
        let digits = format_pid_digits(pid, &mut digits_buf)?;
        read_linux_stat_noalloc_digits(digits, path_buf, stat_buf)
    }

    unsafe fn read_linux_stat_noalloc_digits(
        pid_digits: &[u8],
        path_buf: &mut [u8; 64],
        stat_buf: &mut [u8; 1024],
    ) -> Option<(libc::pid_t, u64, bool)> {
        // Build "/proc/<pid>/stat\0" on the stack.
        let prefix = b"/proc/";
        let suffix = b"/stat\0";
        let needed = prefix.len() + pid_digits.len() + suffix.len();
        if needed > path_buf.len() {
            return None;
        }
        path_buf[..prefix.len()].copy_from_slice(prefix);
        path_buf[prefix.len()..prefix.len() + pid_digits.len()].copy_from_slice(pid_digits);
        path_buf[prefix.len() + pid_digits.len()..needed].copy_from_slice(suffix);

        let fd = libc::open(path_buf.as_ptr().cast(), libc::O_RDONLY | libc::O_CLOEXEC);
        if fd < 0 {
            return None;
        }
        let n = libc::read(fd, stat_buf.as_mut_ptr().cast(), stat_buf.len());
        libc::close(fd);
        if n <= 0 {
            return None;
        }
        parse_linux_stat_record_bytes(&stat_buf[..n as usize])
    }

    fn parse_ascii_u64(bytes: &[u8]) -> Option<u64> {
        if bytes.is_empty() {
            return None;
        }
        let mut val: u64 = 0;
        for &b in bytes {
            if !b.is_ascii_digit() {
                return None;
            }
            val = val.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
        }
        Some(val)
    }

    pub(super) fn parse_linux_stat_record_bytes(stat: &[u8]) -> Option<(libc::pid_t, u64, bool)> {
        // In `/proc/<pid>/stat`, fields after the last ')' are:
        // 0: state, 1: ppid, ..., 19: starttime (monotonic boot jiffies).
        let close_paren = stat.iter().rposition(|&b| b == b')')?;
        let mut idx = close_paren + 1;
        let mut field_idx = 0usize;
        let mut is_zombie = false;
        let mut ppid: Option<libc::pid_t> = None;
        let mut started: Option<u64> = None;

        while idx < stat.len() {
            while idx < stat.len() && stat[idx].is_ascii_whitespace() {
                idx += 1;
            }
            if idx >= stat.len() {
                break;
            }
            let start = idx;
            while idx < stat.len() && !stat[idx].is_ascii_whitespace() {
                idx += 1;
            }
            let token = &stat[start..idx];
            match field_idx {
                0 => {
                    let first = *token.first()?;
                    is_zombie = matches!(first, b'Z' | b'X' | b'x');
                }
                1 => {
                    ppid = Some(i32::try_from(parse_ascii_u64(token)?).ok()? as libc::pid_t);
                }
                19 => {
                    started = Some(parse_ascii_u64(token)?);
                    break;
                }
                _ => {}
            }
            field_idx += 1;
        }
        Some((ppid?, started?, is_zombie))
    }

    pub(super) unsafe fn close_all_fds_except(keep: &[RawFd]) -> std::result::Result<(), i32> {
        close_all_fds_except_with(
            keep,
            |lo, hi| {
                let rc = libc::syscall(
                    libc::SYS_close_range,
                    lo as libc::c_uint,
                    hi as libc::c_uint,
                    0 as libc::c_uint,
                );
                if rc == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error()
                        .raw_os_error()
                        .unwrap_or(libc::EPERM))
                }
            },
            c"/proc/self/fd",
        )
    }

    pub(super) unsafe fn close_all_fds_except_with<F>(
        keep: &[RawFd],
        mut try_close_range: F,
        proc_fd_path: &std::ffi::CStr,
    ) -> std::result::Result<(), i32>
    where
        F: FnMut(u32, u32) -> std::result::Result<(), i32>,
    {
        let mut sorted = [0 as RawFd; 16];
        let mut count = 0usize;
        for &fd in keep {
            if fd >= 0 {
                if count >= sorted.len() {
                    return Err(libc::E2BIG);
                }
                sorted[count] = fd;
                count += 1;
            }
        }
        for i in 1..count {
            let key = sorted[i];
            let mut j = i;
            while j > 0 && sorted[j - 1] > key {
                sorted[j] = sorted[j - 1];
                j -= 1;
            }
            sorted[j] = key;
        }
        let mut uniq = 0usize;
        for i in 0..count {
            if uniq == 0 || sorted[i] != sorted[uniq - 1] {
                sorted[uniq] = sorted[i];
                uniq += 1;
            }
        }

        let mut close_range_err: Option<i32> = None;
        let mut next_lo: u32 = 0;
        for &kept in &sorted[..uniq] {
            let kept_u = kept as u32;
            if next_lo < kept_u {
                if let Err(errno) = try_close_range(next_lo, kept_u - 1) {
                    close_range_err = Some(errno);
                    break;
                }
            }
            next_lo = kept_u.saturating_add(1);
        }
        if close_range_err.is_none() {
            match try_close_range(next_lo, u32::MAX) {
                Ok(()) => return Ok(()),
                Err(errno) => {
                    close_range_err = Some(errno);
                }
            }
        }

        // Fallback on ANY `close_range` failure (ENOSYS, EPERM, EACCES, EINVAL, etc.):
        // enumerate open descriptors in `/proc/self/fd` using async-signal-safe `getdents64`.
        let dir_fd = libc::open(
            proc_fd_path.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        );
        let mut proc_err: Option<i32> = None;
        if dir_fd >= 0 {
            let mut buf = [0u8; 4096];
            loop {
                let nread =
                    libc::syscall(libc::SYS_getdents64, dir_fd, buf.as_mut_ptr(), buf.len());
                if nread == 0 {
                    break;
                }
                if nread < 0 {
                    let errno = io::Error::last_os_error()
                        .raw_os_error()
                        .unwrap_or(libc::EIO);
                    if errno == libc::EINTR {
                        continue;
                    }
                    proc_err = Some(errno);
                    break;
                }
                let total = nread as usize;
                let mut pos = 0usize;
                while pos + 19 < total {
                    let reclen = u16::from_ne_bytes([buf[pos + 16], buf[pos + 17]]) as usize;
                    if reclen == 0 || pos + reclen > total {
                        break;
                    }
                    let name_start = pos + 19;
                    let mut name_end = name_start;
                    while name_end < pos + reclen && buf[name_end] != 0 {
                        name_end += 1;
                    }
                    if let Some(fd) = parse_ascii_fd(&buf[name_start..name_end]) {
                        if fd != dir_fd && !sorted[..uniq].contains(&fd) {
                            libc::close(fd);
                        }
                    }
                    pos += reclen;
                }
            }
            libc::close(dir_fd);
            if proc_err.is_none() {
                return Ok(());
            }
        } else {
            proc_err = Some(
                io::Error::last_os_error()
                    .raw_os_error()
                    .unwrap_or(libc::ENOENT),
            );
        }

        // Fail closed if neither `close_range` nor `/proc/self/fd` enumeration succeeded.
        // Never fall back to `0..RLIMIT_NOFILE`: lowering soft `RLIMIT_NOFILE` only restricts
        // new FD allocations and leaves already-open higher-numbered descriptors unclosed.
        Err(close_range_err.or(proc_err).unwrap_or(libc::EPERM))
    }

    fn parse_ascii_fd(bytes: &[u8]) -> Option<RawFd> {
        if bytes.is_empty() {
            return None;
        }
        let mut val: i32 = 0;
        for &b in bytes {
            if !b.is_ascii_digit() {
                return None;
            }
            val = val.checked_mul(10)?.checked_add((b - b'0') as i32)?;
        }
        Some(val)
    }

    unsafe fn report_errno_and_exit(err_w: RawFd, code: libc::c_int) -> ! {
        let errno = io::Error::last_os_error()
            .raw_os_error()
            .unwrap_or(libc::EIO);
        let _ = write_all_fd(err_w, &errno.to_ne_bytes());
        libc::_exit(code);
    }

    fn waitpid_reap_status(pid: libc::pid_t) -> Option<ExitStatus> {
        if pid <= 1 {
            return None;
        }
        loop {
            let mut status: libc::c_int = 0;
            let rc = unsafe { libc::waitpid(pid, &mut status, 0) };
            if rc >= 0 {
                return Some(ExitStatus::from_raw(status));
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return None;
        }
    }
}

// ============================================================================
// macOS / other Unix implementation
// ============================================================================

#[cfg(not(target_os = "linux"))]
mod platform {
    use super::*;
    use std::mem::MaybeUninit;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Child, Command, Stdio};

    /// Child process forked, contained (Seatbelt on macOS), placed in its own process group,
    /// and parked inside `pre_exec` right BEFORE `execve`.
    pub(in super::super) struct ParkedHarness {
        pid: u32,
        #[cfg(target_os = "macos")]
        domain_token: String,
        barrier_w: Option<OwnedFd>,
        spawn_thread: Option<JoinHandle<io::Result<Child>>>,
    }

    impl ParkedHarness {
        pub(in super::super) fn pid(&self) -> u32 {
            self.pid
        }

        pub(in super::super) fn release_exec(mut self) -> Result<ManagedHarnessProcess> {
            if let Some(w) = self.barrier_w.take() {
                let _ = write_all_fd(w.as_raw_fd(), b"G");
                drop(w);
            }
            let child = self
                .spawn_thread
                .take()
                .expect("spawn thread present")
                .join()
                .map_err(|_| {
                    HarnessError::Io(io::Error::other("harness launcher thread panicked"))
                })??;
            let pid = child.id();
            let domain = ExecutionDomainHandle::new_unix(
                pid,
                #[cfg(target_os = "macos")]
                std::mem::take(&mut self.domain_token),
            );
            Ok(ManagedHarnessProcess {
                pid,
                child: Some(child),
                domain,
            })
        }

        pub(in super::super) fn abort_before_exec(mut self) {
            if let Some(w) = self.barrier_w.take() {
                let _ = write_all_fd(w.as_raw_fd(), b"A");
                drop(w);
            }
            if let Some(handle) = self.spawn_thread.take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for ParkedHarness {
        fn drop(&mut self) {
            if let Some(w) = self.barrier_w.take() {
                let _ = write_all_fd(w.as_raw_fd(), b"A");
                drop(w);
            }
            if let Some(handle) = self.spawn_thread.take() {
                let _ = handle.join();
            }
        }
    }

    pub(in super::super) struct ManagedHarnessProcess {
        pid: u32,
        child: Option<Child>,
        domain: ExecutionDomainHandle,
    }

    impl ManagedHarnessProcess {
        pub(in super::super) fn pid(&self) -> u32 {
            self.pid
        }

        pub(in super::super) fn domain(&self) -> ExecutionDomainHandle {
            self.domain.clone()
        }

        /// Waits for the harness process to exit without letting orphaned/detached descendants
        /// retaining stdout/stderr pipes hang teardown, terminates all lingering descendants
        /// while the direct child is still unreaped (`WNOWAIT`), collects bounded output, and
        /// reaps the direct child.
        pub(in super::super) fn wait_output(&mut self) -> Result<ProcessOutput> {
            let Some(mut child) = self.child.take() else {
                return Ok(ProcessOutput {
                    exit_code: None,
                    signal: None,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                });
            };
            let stdout_reader = child
                .stdout
                .take()
                .map(|s| BoundedPipeReader::spawn(OwnedFd::from(s)));
            let stderr_reader = child
                .stderr
                .take()
                .map(|s| BoundedPipeReader::spawn(OwnedFd::from(s)));

            wait_for_root_exit_nowait(child.id() as libc::pid_t)?;

            let teardown_res = self.domain.terminate_non_root_descendants();

            let stdout = stdout_reader
                .map(|r| r.collect_bounded(PIPE_DRAIN_TIMEOUT))
                .unwrap_or_default();
            let stderr = stderr_reader
                .map(|r| r.collect_bounded(PIPE_DRAIN_TIMEOUT))
                .unwrap_or_default();
            let status = child.wait()?;
            self.domain.retire_root_anchor();
            teardown_res?;
            Ok(ProcessOutput {
                exit_code: status.code(),
                signal: status.signal(),
                stdout,
                stderr,
            })
        }

        pub(in super::super) fn terminate_and_wait(&mut self) -> Result<ProcessOutput> {
            if self.child.is_none() {
                self.domain.retire_root_anchor();
            }
            if let Err(err) = self.domain.terminate_all() {
                if let Some(mut child) = self.child.take() {
                    if child.try_wait().ok().flatten().is_none() {
                        // Keep unreaped live child so subsequent retry can kill & reap it
                        // without blocking indefinitely here.
                        self.child = Some(child);
                    } else {
                        self.domain.retire_root_anchor();
                    }
                }
                return Err(err);
            }
            let Some(mut child) = self.child.take() else {
                return Ok(ProcessOutput {
                    exit_code: None,
                    signal: None,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                });
            };
            let stdout_fd = child.stdout.take().map(OwnedFd::from);
            let stderr_fd = child.stderr.take().map(OwnedFd::from);

            let status = child.wait()?;
            self.domain.retire_root_anchor();
            let stdout = stdout_fd.map(drain_fd_nonblocking).unwrap_or_default();
            let stderr = stderr_fd.map(drain_fd_nonblocking).unwrap_or_default();

            Ok(ProcessOutput {
                exit_code: status.code(),
                signal: status.signal(),
                stdout,
                stderr,
            })
        }
    }

    pub(in super::super) fn spawn_parked_at_barrier(
        program: &Path,
        args: &[String],
        env: &[(String, String)],
        workspace: &PreparedWorkspace,
    ) -> Result<ParkedHarness> {
        let domain_token = generate_domain_token();

        let (ready_r, ready_w) = create_cloexec_pipe()?;
        let (barrier_r, barrier_w) = create_cloexec_pipe()?;
        let ws_fd = dup_cloexec(workspace.workspace_fd())?;

        #[cfg(target_os = "macos")]
        let mut cmd = {
            let domain_mach_marker = format!(
                "{}{domain_token}",
                super::super::containment::MACOS_DOMAIN_MACH_PREFIX
            );
            let profile = super::super::containment::build_macos_seatbelt_profile(
                workspace,
                program,
                &domain_mach_marker,
            )?;
            let mut c = Command::new(super::super::containment::SANDBOX_EXEC_PATH);
            c.arg("-p").arg(profile).arg("--").arg(program).args(args);
            c
        };

        #[cfg(not(target_os = "macos"))]
        let mut cmd = {
            let mut c = Command::new(program);
            c.args(args);
            c
        };

        cmd.env_clear();
        cmd.env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
        for (k, v) in env {
            cmd.env(k, v);
        }
        cmd.env(DOMAIN_ENV_KEY, &domain_token);
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::piped());
        cmd.stderr(Stdio::piped());

        let ready_w_raw = ready_w.as_raw_fd();
        let barrier_r_raw = barrier_r.as_raw_fd();
        let ws_fd_raw = ws_fd.as_raw_fd();

        let spawn_thread = std::thread::spawn(move || -> io::Result<Child> {
            let _keep_ready_w = ready_w;
            let _keep_barrier_r = barrier_r;
            let _keep_ws_fd = ws_fd;

            unsafe {
                cmd.pre_exec(move || {
                    if libc::setpgid(0, 0) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::fchdir(ws_fd_raw) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    let pid_bytes = libc::getpid().to_ne_bytes();
                    write_all_fd(ready_w_raw, &pid_bytes)?;
                    libc::close(ready_w_raw);

                    let mut cmd_byte = [0u8; 1];
                    let n = read_one_fd(barrier_r_raw, &mut cmd_byte)?;
                    libc::close(barrier_r_raw);
                    if n == 1 && cmd_byte[0] == b'G' {
                        Ok(())
                    } else {
                        Err(io::Error::from_raw_os_error(libc::ECANCELED))
                    }
                });
            }

            cmd.spawn()
        });

        let mut pid_buf = [0u8; 4];
        let got = read_exact_fd(ready_r.as_raw_fd(), &mut pid_buf)?;
        drop(ready_r);
        if got != 4 {
            drop(barrier_w);
            let spawn_res = spawn_thread.join().map_err(|_| {
                HarnessError::Io(io::Error::other("harness launcher thread panicked"))
            })?;
            return match spawn_res {
                Err(err) => Err(HarnessError::Io(err)),
                Ok(mut child) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    Err(HarnessError::Io(io::Error::other(
                        "harness failed before pre-exec barrier",
                    )))
                }
            };
        }

        let raw_pid = libc::pid_t::from_ne_bytes(pid_buf);
        if raw_pid <= 1 {
            drop(barrier_w);
            let _ = spawn_thread.join();
            return Err(HarnessError::Io(io::Error::other(
                "harness reported invalid child PID at barrier",
            )));
        }

        Ok(ParkedHarness {
            pid: raw_pid as u32,
            #[cfg(target_os = "macos")]
            domain_token,
            barrier_w: Some(barrier_w),
            spawn_thread: Some(spawn_thread),
        })
    }

    fn wait_for_root_exit_nowait(pid: libc::pid_t) -> io::Result<()> {
        if pid <= 1 {
            return Ok(());
        }
        loop {
            let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
            let rc = unsafe {
                libc::waitid(
                    libc::P_PID,
                    pid as libc::id_t,
                    info.as_mut_ptr(),
                    libc::WEXITED | libc::WNOWAIT,
                )
            };
            if rc == 0 {
                return Ok(());
            }
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if err.raw_os_error() == Some(libc::ECHILD) {
                return Ok(());
            }
            return Err(err);
        }
    }
}

pub(super) use platform::{spawn_parked_at_barrier, ManagedHarnessProcess, ParkedHarness};

// ============================================================================
// Verified per-PID signalling & OS process inspection
// ============================================================================

/// Signals a single verified positive PID after confirming its start identity still matches.
/// Uses `pidfd_open` + `pidfd_send_signal` on Linux to eliminate PID-reuse races.
fn signal_verified_member(pid: u32, expected_started: &str, sig: libc::c_int) {
    let Ok(raw) = libc::pid_t::try_from(pid) else {
        return;
    };
    if raw <= 1 || pid == std::process::id() {
        return;
    }

    #[cfg(target_os = "linux")]
    {
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, raw, 0) };
        if fd >= 0 {
            let pinned = unsafe { OwnedFd::from_raw_fd(fd as RawFd) };
            if expected_started.is_empty() || linux_pid_matches_started(pid, expected_started) {
                let _ = unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        pinned.as_raw_fd(),
                        sig,
                        std::ptr::null::<libc::siginfo_t>(),
                        0,
                    )
                };
            }
        }
        // Never fall back to bare numeric `libc::kill` on Linux: if `pidfd_open` fails,
        // teardown's bounded quiescence verification detects any surviving member and fails
        // closed without risking signalling a reused PID.
    }

    #[cfg(not(target_os = "linux"))]
    {
        if expected_started.is_empty() || unix_pid_matches_started(pid, expected_started) {
            unsafe {
                libc::kill(raw, sig);
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn linux_pid_matches_started(pid: u32, expected_started: &str) -> bool {
    std::fs::read(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| parse_linux_stat(&stat))
        .is_some_and(|info| !info.is_zombie && info.started == expected_started)
}

fn pid_still_matches_started(pid: u32, expected_started: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        linux_pid_matches_started(pid, expected_started)
    }
    #[cfg(not(target_os = "linux"))]
    {
        unix_pid_matches_started(pid, expected_started)
    }
}

/// Returns `true` iff `child_started` is at or after `parent_started` in the OS start-time
/// representation (Linux monotonic boot jiffies `u64`; macOS `"{tv_sec}:{tv_usec}"`).
fn started_not_earlier(child_started: &str, parent_started: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        match (child_started.parse::<u64>(), parent_started.parse::<u64>()) {
            (Ok(c), Ok(p)) => c >= p,
            _ => false,
        }
    }
    #[cfg(target_os = "macos")]
    {
        fn parse_tv(s: &str) -> Option<(i64, i32)> {
            let (sec, usec) = s.split_once(':')?;
            Some((sec.parse::<i64>().ok()?, usec.parse::<i32>().ok()?))
        }
        match (parse_tv(child_started), parse_tv(parent_started)) {
            (Some(c), Some(p)) => c >= p,
            _ => false,
        }
    }
    #[cfg(all(not(target_os = "linux"), not(target_os = "macos")))]
    {
        !child_started.is_empty() && !parent_started.is_empty()
    }
}

#[cfg(target_os = "macos")]
const MACOS_PROC_UID_ONLY: u32 = 4;
#[cfg(target_os = "macos")]
const MACOS_SZOMB: u32 = 5;

#[cfg(target_os = "macos")]
fn macos_proc_bsd_info(pid: u32) -> Option<libc::proc_bsdinfo> {
    let raw_pid = libc::pid_t::try_from(pid).ok()?;
    if raw_pid <= 0 {
        return None;
    }
    let mut bsd: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::proc_pidinfo(
            raw_pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut bsd as *mut libc::proc_bsdinfo).cast(),
            std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int,
        )
    };
    if rc as usize >= std::mem::size_of::<libc::proc_bsdinfo>() {
        Some(bsd)
    } else {
        None
    }
}

/// Queries `sysctl(CTL_KERN, KERN_PROC, KERN_PROC_PID, pid)` for an unreaped zombie's
/// start identity (`"{tv_sec}:{tv_usec}"`). Returns `Some(started)` iff `pid` is currently
/// an unreaped zombie (`p_stat == SZOMB`), and `None` if it is live, disappeared, or
/// unreadable. Used to distinguish newly-transitioned zombies (which MUST mark a scan
/// `unstable = true` so a departing spawner cannot hide its successor) from zombies that
/// were already known-dead in a prior scan iteration.
#[cfg(target_os = "macos")]
fn macos_zombie_identity(pid: u32) -> Option<String> {
    const KINFO_PROC_SIZE: usize = 648;
    const KP_PROC_P_STAT_OFFSET: usize = 36;
    let raw_pid = libc::pid_t::try_from(pid).ok()?;
    if raw_pid <= 0 {
        return None;
    }
    let mut mib = [
        libc::CTL_KERN,
        libc::KERN_PROC,
        libc::KERN_PROC_PID,
        raw_pid,
    ];
    let mut buf = [0u8; KINFO_PROC_SIZE];
    let mut len = buf.len();
    let rc = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 && len == KINFO_PROC_SIZE && u32::from(buf[KP_PROC_P_STAT_OFFSET]) == MACOS_SZOMB {
        let tv_sec = i64::from_ne_bytes(buf[0..8].try_into().ok()?);
        let tv_usec = i32::from_ne_bytes(buf[8..12].try_into().ok()?);
        Some(format!("{tv_sec}:{tv_usec}"))
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn macos_format_started(bsd: &libc::proc_bsdinfo) -> String {
    format!("{}:{}", bsd.pbi_start_tvsec, bsd.pbi_start_tvusec)
}

#[cfg(target_os = "macos")]
fn unix_pid_matches_started(pid: u32, expected_started: &str) -> bool {
    let Some(bsd) = macos_proc_bsd_info(pid) else {
        return false;
    };
    bsd.pbi_status != MACOS_SZOMB && macos_format_started(&bsd) == expected_started
}

#[cfg(all(not(target_os = "linux"), not(target_os = "macos")))]
fn unix_pid_matches_started(pid: u32, expected_started: &str) -> bool {
    let Ok(out) = std::process::Command::new("/bin/ps")
        .args(["-o", "state=,lstart=", "-p", &pid.to_string()])
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let Ok(text) = String::from_utf8(out.stdout) else {
        return false;
    };
    let Some(line) = text.lines().find(|l| !l.trim().is_empty()) else {
        return false;
    };
    let mut parts = line.split_whitespace();
    let Some(state) = parts.next() else {
        return false;
    };
    if state.starts_with('Z') {
        return false;
    }
    let started = parts.collect::<Vec<_>>().join(" ");
    started == expected_started
}

#[cfg(target_os = "macos")]
fn unix_pid_alive(pid: u32) -> bool {
    let Ok(raw) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if raw <= 1 {
        return false;
    }
    if unsafe { libc::kill(raw, 0) } == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(target_os = "macos")]
#[derive(Debug)]
enum MacosDomainCheck {
    Member,
    NotMember,
    Disappeared,
    Error(io::Error),
}

/// Queries the macOS XNU Seatbelt MACF kernel policy to verify whether `pid` runs inside
/// this harness run's exact Seatbelt sandbox profile.
///
/// A process belongs to this run's Seatbelt domain iff:
/// 1. `sandbox_check(pid, NULL, SANDBOX_FILTER_NONE) == 1` (process is sandboxed), AND
/// 2. `sandbox_check(pid, "mach-register", GLOBAL_NAME | NO_REPORT, domain_mach_marker) == 0`
///    (this run's unguessable 128-bit token is allowed), AND
/// 3. `sandbox_check(pid, "mach-register", GLOBAL_NAME | NO_REPORT, deny_probe) == 1`
///    (unrelated `(allow default)` sandboxes are excluded because our profile denies default).
///
/// If `pid` disappears (`ESRCH`) OR its exact microsecond start time changes before or during
/// the policy check (e.g. a detached domain member spawned a helper and exited right after
/// enumeration), returns `MacosDomainCheck::Disappeared` so teardown treats the scan as
/// unstable and rescans instead of mistaking a departed spawner for quiescence.
#[cfg(target_os = "macos")]
fn macos_pid_in_seatbelt_domain(
    pid: u32,
    expected_started: &str,
    domain_mach_marker: &std::ffi::CStr,
) -> MacosDomainCheck {
    extern "C" {
        fn sandbox_check(
            pid: libc::pid_t,
            operation: *const libc::c_char,
            filter: libc::c_int,
            ...
        ) -> libc::c_int;
    }
    const SANDBOX_FILTER_NONE: libc::c_int = 0;
    const SANDBOX_FILTER_GLOBAL_NAME: libc::c_int = 2;
    const SANDBOX_CHECK_NO_REPORT: libc::c_int = 0x4000_0000;

    let Ok(raw_pid) = libc::pid_t::try_from(pid) else {
        return MacosDomainCheck::NotMember;
    };
    let is_sb = unsafe { sandbox_check(raw_pid, std::ptr::null(), SANDBOX_FILTER_NONE) };
    if is_sb == 0 {
        return if unix_pid_matches_started(pid, expected_started) {
            MacosDomainCheck::NotMember
        } else {
            MacosDomainCheck::Disappeared
        };
    }
    if is_sb < 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return MacosDomainCheck::Disappeared;
        }
        return MacosDomainCheck::Error(err);
    }

    let op = c"mach-register";
    let flags = SANDBOX_FILTER_GLOBAL_NAME | SANDBOX_CHECK_NO_REPORT;
    let allow_rc =
        unsafe { sandbox_check(raw_pid, op.as_ptr(), flags, domain_mach_marker.as_ptr()) };
    if allow_rc < 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return MacosDomainCheck::Disappeared;
        }
        return MacosDomainCheck::Error(err);
    }
    if allow_rc != 0 {
        // On macOS, `sandbox_check` for a just-exited PID can return `1` (denied) with
        // errno=0 instead of `ESRCH`. Re-check exact microsecond start identity so a
        // departing spawner is NEVER mistaken for a live non-member!
        return if unix_pid_matches_started(pid, expected_started) {
            MacosDomainCheck::NotMember
        } else {
            MacosDomainCheck::Disappeared
        };
    }

    let deny_probe = std::ffi::CString::new(super::containment::MACOS_DOMAIN_MACH_DENY_PROBE)
        .expect("static deny probe has no NUL");
    let deny_rc = unsafe { sandbox_check(raw_pid, op.as_ptr(), flags, deny_probe.as_ptr()) };
    if deny_rc < 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return MacosDomainCheck::Disappeared;
        }
        return MacosDomainCheck::Error(err);
    }
    if deny_rc == 1 {
        MacosDomainCheck::Member
    } else if unix_pid_matches_started(pid, expected_started) {
        MacosDomainCheck::NotMember
    } else {
        MacosDomainCheck::Disappeared
    }
}

/// Snapshots live processes, returning `ProcessSnapshot` where `unstable == true`
/// indicates an unreadable/malformed process record or (on macOS) a disappeared or newly
/// transitioned zombie candidate. On Linux, PIDs that vanish cleanly (`ENOENT`/`ESRCH`)
/// between `/proc` enumeration and reading `/proc/<pid>/stat` are reported in
/// `disappeared_pids` so unrelated host process churn does not poison quiescence while
/// disappearing tracked domain anchors/members still force a rescan.
fn snapshot_processes(known_dead_zombies: &mut HashSet<(u32, String)>) -> Option<ProcessSnapshot> {
    #[cfg(not(target_os = "macos"))]
    let _ = known_dead_zombies;

    #[cfg(target_os = "linux")]
    {
        snapshot_linux_proc_root(Path::new("/proc"))
    }

    #[cfg(target_os = "macos")]
    {
        let uid = unsafe { libc::getuid() };
        let nbytes =
            unsafe { libc::proc_listpids(MACOS_PROC_UID_ONLY, uid, std::ptr::null_mut(), 0) };
        if nbytes <= 0 {
            return None;
        }
        let cap = (nbytes as usize / std::mem::size_of::<libc::pid_t>()) + 64;
        let mut pids = vec![0 as libc::pid_t; cap];
        let actual_bytes = unsafe {
            libc::proc_listpids(
                MACOS_PROC_UID_ONLY,
                uid,
                pids.as_mut_ptr().cast(),
                (pids.len() * std::mem::size_of::<libc::pid_t>()) as libc::c_int,
            )
        };
        if actual_bytes <= 0 {
            return None;
        }
        let count = actual_bytes as usize / std::mem::size_of::<libc::pid_t>();
        let mut out = BTreeMap::new();
        let mut unstable = false;
        for &raw_pid in &pids[..count] {
            if raw_pid <= 0 {
                continue;
            }
            let pid = raw_pid as u32;
            let Some(bsd) = macos_proc_bsd_info(pid) else {
                // On macOS XNU, `proc_listpids` includes unreaped zombies while
                // `proc_pidinfo(PROC_PIDTBSDINFO)` returns 0 for them. If this PID is a
                // NEWLY observed zombie (not already known-dead in an earlier scan), mark
                // `unstable = true` so a member that spawned a successor and exited right
                // after enumeration cannot hide behind a clean confirmation scan!
                if let Some(zombie_started) = macos_zombie_identity(pid) {
                    if known_dead_zombies.insert((pid, zombie_started)) {
                        unstable = true;
                    }
                } else {
                    unstable = true;
                }
                continue;
            };
            let started = macos_format_started(&bsd);
            let is_zombie = bsd.pbi_status == MACOS_SZOMB;
            if is_zombie && known_dead_zombies.insert((pid, started.clone())) {
                unstable = true;
            }
            out.insert(
                pid,
                ProcInfo {
                    ppid: bsd.pbi_ppid,
                    pgid: bsd.pbi_pgid,
                    uid: bsd.pbi_uid,
                    started,
                    is_zombie,
                },
            );
        }
        Some(ProcessSnapshot {
            processes: out,
            unstable,
            disappeared_pids: HashSet::new(),
        })
    }

    #[cfg(all(not(target_os = "linux"), not(target_os = "macos")))]
    {
        let output = std::process::Command::new("/bin/ps")
            .args(["-axo", "pid=,ppid=,pgid=,uid=,state=,lstart="])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8(output.stdout).ok()?;
        let mut out = BTreeMap::new();
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            let (Some(pid_s), Some(ppid_s), Some(pgid_s), Some(uid_s), Some(state_s)) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                continue;
            };
            let (Ok(pid), Ok(ppid), Ok(pgid), Ok(uid)) = (
                pid_s.parse::<u32>(),
                ppid_s.parse::<u32>(),
                pgid_s.parse::<u32>(),
                uid_s.parse::<u32>(),
            ) else {
                continue;
            };
            let _ = uid;
            let started = fields.collect::<Vec<_>>().join(" ");
            if started.is_empty() {
                continue;
            }
            out.insert(
                pid,
                ProcInfo {
                    ppid,
                    pgid,
                    started,
                    is_zombie: state_s.starts_with('Z'),
                },
            );
        }
        Some(ProcessSnapshot {
            processes: out,
            unstable: false,
            disappeared_pids: HashSet::new(),
        })
    }
}

#[cfg(target_os = "linux")]
fn snapshot_linux_proc_root(proc_root: &Path) -> Option<ProcessSnapshot> {
    let mut out = BTreeMap::new();
    let mut unstable = false;
    let mut disappeared_pids = HashSet::new();
    for entry in std::fs::read_dir(proc_root).ok()? {
        let Ok(entry) = entry else {
            unstable = true;
            continue;
        };
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        let stat_bytes = match std::fs::read(proc_root.join(pid.to_string()).join("stat")) {
            Ok(bytes) => bytes,
            Err(err)
                if err.kind() == io::ErrorKind::NotFound
                    || err.raw_os_error() == Some(libc::ESRCH) =>
            {
                // Process exited and vanished between `/proc` directory enumeration and
                // reading `stat`. Track its PID so disappearing members of THIS execution
                // domain still mark the scan unstable, without letting unrelated short-lived
                // host processes prevent quiescence.
                disappeared_pids.insert(pid);
                continue;
            }
            Err(_) => {
                // Non-vanished read error (e.g. EACCES, EPERM, EMFILE, EIO): fail closed so
                // an unreadable live process is never mistaken for quiescence.
                unstable = true;
                continue;
            }
        };
        if let Some(info) = parse_linux_stat(&stat_bytes) {
            out.insert(pid, info);
        } else {
            unstable = true;
        }
    }
    Some(ProcessSnapshot {
        processes: out,
        unstable,
        disappeared_pids,
    })
}

#[cfg(target_os = "linux")]
fn parse_linux_stat(stat: &[u8]) -> Option<ProcInfo> {
    // Task names inside `(...)` may contain arbitrary non-UTF-8 bytes and literal `)`
    // characters; locate the LAST `b')'` byte and parse only the ASCII fields after it.
    let rparen = stat.iter().rposition(|&b| b == b')')?;
    let tail = std::str::from_utf8(stat.get(rparen + 1..)?).ok()?;
    let fields: Vec<&str> = tail.split_whitespace().collect();
    let state = *fields.first()?;
    let is_zombie = state.starts_with(['Z', 'X', 'x']);
    let ppid = fields.get(1)?.parse::<u32>().ok()?;
    let started = fields.get(19)?.to_string();
    Some(ProcInfo {
        ppid,
        started,
        is_zombie,
    })
}

fn generate_domain_token() -> String {
    let mut rnd = [0u8; 16];
    rand::rngs::OsRng.fill_bytes(&mut rnd);
    let mut out = String::with_capacity(32);
    for b in rnd {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn create_cloexec_pipe() -> Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
    #[cfg(target_os = "linux")]
    {
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return Err(HarnessError::Io(io::Error::last_os_error()));
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(HarnessError::Io(io::Error::last_os_error()));
        }
        for fd in fds {
            if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
                let err = io::Error::last_os_error();
                unsafe {
                    libc::close(fds[0]);
                    libc::close(fds[1]);
                }
                return Err(HarnessError::Io(err));
            }
        }
    }
    let r = lift_fd_above_stdio(unsafe { OwnedFd::from_raw_fd(fds[0]) })?;
    let w = lift_fd_above_stdio(unsafe { OwnedFd::from_raw_fd(fds[1]) })?;
    Ok((r, w))
}

fn lift_fd_above_stdio(fd: OwnedFd) -> Result<OwnedFd> {
    if fd.as_raw_fd() >= 3 {
        return Ok(fd);
    }
    let moved = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 3) };
    if moved < 0 {
        return Err(HarnessError::Io(io::Error::last_os_error()));
    }
    drop(fd);
    Ok(unsafe { OwnedFd::from_raw_fd(moved) })
}

fn dup_cloexec(fd: RawFd) -> Result<OwnedFd> {
    let raw = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
    if raw < 0 {
        return Err(HarnessError::Io(io::Error::last_os_error()));
    }
    Ok(unsafe { OwnedFd::from_raw_fd(raw) })
}

fn write_all_fd(fd: RawFd, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        let n = unsafe { libc::write(fd, buf.as_ptr().cast(), buf.len()) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        buf = &buf[n as usize..];
    }
    Ok(())
}

fn read_one_fd(fd: RawFd, buf: &mut [u8; 1]) -> io::Result<usize> {
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), 1) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        return Ok(n as usize);
    }
}

fn read_exact_fd(fd: RawFd, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = unsafe { libc::read(fd, buf[total..].as_mut_ptr().cast(), buf.len() - total) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if n == 0 {
            break;
        }
        total += n as usize;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_pipe_reader_stops_promptly_against_continuous_writer() {
        let (r_fd, w_fd) = create_cloexec_pipe().expect("pipe");
        let writer_stop = Arc::new(AtomicBool::new(false));
        let writer_stop_bg = Arc::clone(&writer_stop);
        let writer = std::thread::spawn(move || {
            let payload = [b'A'; 4096];
            while !writer_stop_bg.load(Ordering::Relaxed) {
                let n = unsafe {
                    libc::write(w_fd.as_raw_fd(), payload.as_ptr().cast(), payload.len())
                };
                if n < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
            }
        });

        let reader = BoundedPipeReader::spawn(r_fd);
        let started = Instant::now();
        let captured = reader.collect_bounded(Duration::from_millis(80));
        let elapsed = started.elapsed();

        writer_stop.store(true, Ordering::Relaxed);
        let _ = writer.join();

        assert!(
            !captured.is_empty(),
            "reader should capture bytes from continuous writer before stopping"
        );
        assert!(
            elapsed < Duration::from_millis(800),
            "BoundedPipeReader stalled on continuous writer ({elapsed:?})"
        );
    }

    #[test]
    fn bounded_pipe_reader_drop_does_not_hang_against_continuous_writer() {
        let (r_fd, w_fd) = create_cloexec_pipe().expect("pipe");
        let writer_stop = Arc::new(AtomicBool::new(false));
        let writer_stop_bg = Arc::clone(&writer_stop);
        let writer = std::thread::spawn(move || {
            let payload = [b'B'; 4096];
            while !writer_stop_bg.load(Ordering::Relaxed) {
                let n = unsafe {
                    libc::write(w_fd.as_raw_fd(), payload.as_ptr().cast(), payload.len())
                };
                if n < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
            }
        });

        let reader = BoundedPipeReader::spawn(r_fd);
        std::thread::sleep(Duration::from_millis(20));
        let started = Instant::now();
        drop(reader);
        let elapsed = started.elapsed();

        writer_stop.store(true, Ordering::Relaxed);
        let _ = writer.join();

        assert!(
            elapsed < Duration::from_millis(800),
            "BoundedPipeReader::drop stalled on continuous writer ({elapsed:?})"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_close_all_fds_except_falls_back_on_eperm_and_fails_closed_when_unenforceable() {
        // Part 1: When `close_range` returns `EPERM`, fallback to `/proc/self/fd` MUST close
        // extra open descriptors while preserving allowlisted descriptors.
        let (probe_r, probe_w) = create_cloexec_pipe().expect("probe pipe");
        let (ack_r, ack_w) = create_cloexec_pipe().expect("ack pipe");
        let probe_w_raw = probe_w.as_raw_fd();
        let ack_w_raw = ack_w.as_raw_fd();

        let child = unsafe { libc::fork() };
        assert!(child >= 0, "fork failed");
        if child == 0 {
            unsafe {
                let res = platform::close_all_fds_except_with(
                    &[ack_w_raw],
                    |_, _| Err(libc::EPERM),
                    c"/proc/self/fd",
                );
                let byte = match res {
                    Ok(()) => {
                        // Confirm `probe_w_raw` was actually closed (EBADF on fcntl F_GETFD).
                        if libc::fcntl(probe_w_raw, libc::F_GETFD) < 0 {
                            b'K'
                        } else {
                            b'L'
                        }
                    }
                    Err(_) => b'E',
                };
                let _ = write_all_fd(ack_w_raw, &[byte]);
                libc::_exit(0);
            }
        }
        drop(probe_w);
        drop(ack_w);

        let mut ack = [0u8; 1];
        assert_eq!(read_one_fd(ack_r.as_raw_fd(), &mut ack).unwrap(), 1);
        assert_eq!(
            ack[0], b'K',
            "EPERM from close_range must fall back to /proc/self/fd and close non-allowlisted FDs"
        );
        // Probe pipe reader must immediately observe EOF since child closed probe_w.
        let mut probe_buf = [0u8; 1];
        assert_eq!(read_one_fd(probe_r.as_raw_fd(), &mut probe_buf).unwrap(), 0);
        let mut st: libc::c_int = 0;
        unsafe {
            libc::waitpid(child, &mut st, 0);
        }

        // Part 2: When BOTH `close_range` and `/proc/self/fd` fail — even when soft
        // `RLIMIT_NOFILE` was lowered below an already-open high FD (200 > 64) — scrubbing
        // MUST fail closed with `Err(EPERM)` instead of looping `0..rlim_cur` and silently
        // succeeding while FD 200 stays open!
        let (high_ack_r, high_ack_w) = create_cloexec_pipe().expect("high ack pipe");
        let high_ack_w_raw = high_ack_w.as_raw_fd();
        let child2 = unsafe { libc::fork() };
        assert!(child2 >= 0, "fork failed");
        if child2 == 0 {
            unsafe {
                let mut fds = [0 as libc::c_int; 2];
                if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
                    let _ = write_all_fd(high_ack_w_raw, b"P");
                    libc::_exit(1);
                }
                let high_fd = libc::fcntl(fds[1], libc::F_DUPFD_CLOEXEC, 200);
                libc::close(fds[0]);
                libc::close(fds[1]);
                if high_fd < 200 {
                    let _ = write_all_fd(high_ack_w_raw, b"D");
                    libc::_exit(1);
                }
                let mut lim = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                if libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) != 0 {
                    let _ = write_all_fd(high_ack_w_raw, b"G");
                    libc::_exit(1);
                }
                lim.rlim_cur = 64.min(lim.rlim_max);
                let _ = libc::setrlimit(libc::RLIMIT_NOFILE, &lim);
                let res = platform::close_all_fds_except_with(
                    &[high_ack_w_raw],
                    |_, _| Err(libc::EPERM),
                    c"/nonexistent-proc-self-fd",
                );
                let byte = if res == Err(libc::EPERM) { b'F' } else { b'S' };
                let _ = write_all_fd(high_ack_w_raw, &[byte]);
                libc::_exit(0);
            }
        }
        drop(high_ack_w);
        let mut ack2 = [0u8; 1];
        assert_eq!(read_one_fd(high_ack_r.as_raw_fd(), &mut ack2).unwrap(), 1);
        let mut st2: libc::c_int = 0;
        unsafe {
            libc::waitpid(child2, &mut st2, 0);
        }
        assert_eq!(
            ack2[0], b'F',
            "close_all_fds_except must fail closed with EPERM when both close_range and /proc/self/fd fail (even with lowered soft RLIMIT_NOFILE < open high FD)"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_disappearing_candidate_during_scan_is_detected_as_disappeared() {
        let marker = std::ffi::CString::new(format!(
            "{}deadbeefdeadbeefdeadbeefdeadbeef",
            crate::harnesses::containment::MACOS_DOMAIN_MACH_PREFIX
        ))
        .unwrap();

        // Spawn a short-lived child, record its exact start time from PROC_PIDTBSDINFO, let
        // it exit & get reaped, then check `macos_pid_in_seatbelt_domain`: MUST return
        // `Disappeared` (never `NotMember`) so teardown treats the scan as unstable and rescans!
        let mut child = std::process::Command::new("/bin/sleep")
            .arg("0.05")
            .spawn()
            .expect("spawn short-lived child");
        let pid = child.id();
        let bsd = macos_proc_bsd_info(pid).expect("bsd info while child is live");
        let started = macos_format_started(&bsd);
        // While live, unsandboxed child is cleanly `NotMember`.
        assert!(matches!(
            macos_pid_in_seatbelt_domain(pid, &started, &marker),
            MacosDomainCheck::NotMember
        ));
        // Wrong start identity on a live PID (simulating PID reuse) MUST be `Disappeared`.
        assert!(matches!(
            macos_pid_in_seatbelt_domain(pid, "0:0", &marker),
            MacosDomainCheck::Disappeared
        ));
        let _ = child.wait();
        // After child exits, even if `sandbox_check` returns 1 (denied) with errno=0 instead
        // of ESRCH, `macos_pid_in_seatbelt_domain` MUST return `Disappeared`!
        assert!(matches!(
            macos_pid_in_seatbelt_domain(pid, &started, &marker),
            MacosDomainCheck::Disappeared
        ));
    }

    #[cfg(target_os = "linux")]
    fn read_line_bounded_fd(fd: RawFd, timeout: Duration) -> Option<String> {
        let deadline = Instant::now() + timeout;
        let mut buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let remaining_ms = (deadline - now).as_millis().min(i32::MAX as u128) as libc::c_int;
            let mut pfd = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let rc = unsafe { libc::poll(&mut pfd, 1, remaining_ms) };
            if rc < 0 {
                if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return None;
            }
            if rc == 0 {
                return None;
            }
            let n = unsafe { libc::read(fd, byte.as_mut_ptr().cast(), 1) };
            if n <= 0 {
                if buf.is_empty() {
                    return None;
                }
                return Some(String::from_utf8_lossy(&buf).into_owned());
            }
            if byte[0] == b'\n' {
                return Some(String::from_utf8_lossy(&buf).into_owned());
            }
            buf.push(byte[0]);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_kernel_exit_sim_helper() {
        // Invoked in a clean, fresh subprocess by the simulated-kernel exit tests so the
        // child never inherits multithreaded test-runner locks via `fork()`.
        let Some(dir_os) = std::env::var_os("CHARIOX_SIM_KERNEL_DIR") else {
            return;
        };
        let dir = std::path::PathBuf::from(dir_os);
        let sleep_secs =
            std::env::var("CHARIOX_SIM_KERNEL_SLEEP_SECS").unwrap_or_else(|_| "30".to_string());
        let desc_pid_file = dir.join("descendant.pid");
        let root_done_file = dir.join("root.done");

        let ws =
            crate::harnesses::containment::prepare_app_data_workspace(&dir).expect("workspace");
        let script = format!(
            "setsid /bin/sh -c 'echo $$ > \"{}\" ; exec /bin/sleep {}' </dev/null >/dev/null 2>&1 & \
             while [ ! -s \"{}\" ]; do /bin/sleep 0.01; done; \
             echo done > \"{}\"; exit 0",
            desc_pid_file.display(),
            sleep_secs,
            desc_pid_file.display(),
            root_done_file.display(),
        );
        let parked =
            spawn_parked_at_barrier(Path::new("/bin/sh"), &["-c".to_string(), script], &[], &ws)
                .expect("spawn parked");
        let managed = parked.release_exec().expect("release exec");
        let sr_pid = managed.subreaper_pid_for_test();

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if desc_pid_file.exists() && root_done_file.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }

        use std::io::Write;
        let mut stdout = io::stdout().lock();
        // Leading newline isolates `READY` from libtest's inline `test ... ` prefix under
        // `RUST_TEST_THREADS=1`.
        let _ = writeln!(stdout, "\nREADY {sr_pid}");
        let _ = stdout.flush();

        // Wait boundedly for parent's trigger byte (or EOF) on stdin, then exit abruptly
        // via `_exit(0)` (skipping Drop so only OS closes `keepalive_w`).
        let _ = read_line_bounded_fd(libc::STDIN_FILENO, Duration::from_secs(10));
        unsafe { libc::_exit(0) };
    }

    #[cfg(target_os = "linux")]
    fn run_sim_kernel_helper(
        dir: &Path,
        sleep_secs: &str,
        force_signal_errno: bool,
    ) -> (std::process::Child, libc::pid_t) {
        let exe = std::env::current_exe().expect("current_exe");
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--exact")
            .arg("harnesses::process::tests::linux_kernel_exit_sim_helper")
            .arg("--nocapture")
            .env("CHARIOX_SIM_KERNEL_DIR", dir)
            .env("CHARIOX_SIM_KERNEL_SLEEP_SECS", sleep_secs)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::inherit());
        if force_signal_errno {
            cmd.env("CHARIOX_TEST_SUBREAPER_FORCE_SIGNAL_ERRNO", "1");
        } else {
            cmd.env_remove("CHARIOX_TEST_SUBREAPER_FORCE_SIGNAL_ERRNO");
        }
        let mut child = cmd.spawn().expect("spawn simulated kernel helper");
        let stdout_fd = child.stdout.as_ref().expect("helper stdout").as_raw_fd();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut sr_pid: Option<libc::pid_t> = None;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Some(line) = read_line_bounded_fd(stdout_fd, remaining) else {
                break;
            };
            if let Some((_, rest)) = line.trim().rsplit_once("READY ") {
                sr_pid = rest.parse::<libc::pid_t>().ok();
                if sr_pid.is_some() {
                    break;
                }
            }
        }
        let Some(sr_pid) = sr_pid else {
            let _ = child.kill();
            let _ = child.wait();
            panic!("simulated kernel helper failed to report READY within 10s");
        };
        (child, sr_pid)
    }

    #[cfg(target_os = "linux")]
    fn trigger_sim_kernel_exit(mut child: std::process::Child) {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = stdin.write_all(b"X\n");
            let _ = stdin.flush();
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_kernel_process_exit_kills_and_reaps_adopted_descendant_via_keepalive_eof() {
        // Case 1: Normal keepalive EOF — subreaper terminates & reaps adopted descendant.
        let dir = std::env::temp_dir().join(format!(
            "chariox-linux-kernel-exit-{}-{}",
            std::process::id(),
            generate_domain_token()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let desc_pid_file = dir.join("descendant.pid");

        let (sim_kernel, _sr_pid) = run_sim_kernel_helper(&dir, "30", false);

        let desc_pid: u32 = std::fs::read_to_string(&desc_pid_file)
            .expect("descendant pid file")
            .trim()
            .parse()
            .expect("valid descendant pid");
        // Confirm the adopted descendant is genuinely alive before simulated kernel exit.
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(
            unsafe { libc::kill(desc_pid as libc::pid_t, 0) },
            0,
            "adopted descendant PID {desc_pid} must be alive before kernel exit"
        );

        trigger_sim_kernel_exit(sim_kernel);

        // Subreaper S MUST observe keepalive EOF and kill+reap the adopted descendant promptly.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut gone = false;
        while Instant::now() < deadline {
            if unsafe { libc::kill(desc_pid as libc::pid_t, 0) } != 0
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            gone,
            "adopted descendant PID {desc_pid} survived simulated kernel exit!"
        );

        // Case 2: Persistent signal failure with a live adopted descendant — subreaper S MUST
        // stay alive as the descendant's parent/reaper (NEVER exiting early or orphaning it to
        // PID 1!) until the descendant exits and is reaped to `ECHILD`.
        let dir2 = std::env::temp_dir().join(format!(
            "chariox-linux-kernel-exit-persist-{}-{}",
            std::process::id(),
            generate_domain_token()
        ));
        std::fs::create_dir_all(&dir2).unwrap();
        let desc_pid_file2 = dir2.join("descendant.pid");

        let (sim_kernel2, sr_pid2) = run_sim_kernel_helper(&dir2, "3", true);
        let desc_pid2: libc::pid_t = std::fs::read_to_string(&desc_pid_file2)
            .expect("descendant pid file 2")
            .trim()
            .parse()
            .expect("valid descendant pid 2");

        trigger_sim_kernel_exit(sim_kernel2);

        // Wait 650ms (past 20 x 25ms sweeps!) and verify S is STILL alive and STILL owns
        // `desc_pid2` (never orphaned to PID 1!).
        std::thread::sleep(Duration::from_millis(650));
        let mut path_buf = [0u8; 64];
        let mut stat_buf = [0u8; 1024];
        let desc_stat = unsafe {
            platform::read_linux_stat_noalloc_pid(desc_pid2, &mut path_buf, &mut stat_buf)
        };
        assert!(
            desc_stat.is_some_and(|(ppid, _, is_zombie)| !is_zombie && ppid == sr_pid2),
            "subreaper {sr_pid2} must remain parent of live adopted descendant {desc_pid2} under persistent signal errors (got {desc_stat:?})"
        );
        assert_eq!(
            unsafe { libc::kill(sr_pid2, 0) },
            0,
            "subreaper {sr_pid2} must NOT exit while live adopted descendant {desc_pid2} remains"
        );

        // Once `desc_pid2` finishes its 3s sleep and exits, S must reap it to `ECHILD`
        // and then exit cleanly itself.
        let deadline2 = Instant::now() + Duration::from_secs(10);
        let mut both_gone = false;
        while Instant::now() < deadline2 {
            let desc_esrch = unsafe { libc::kill(desc_pid2, 0) } != 0
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
            let sr_esrch = unsafe { libc::kill(sr_pid2, 0) } != 0
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH);
            if desc_esrch && sr_esrch {
                both_gone = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let _ = std::fs::remove_dir_all(&dir2);
        assert!(
            both_gone,
            "subreaper {sr_pid2} must reap adopted descendant {desc_pid2} to ECHILD and exit cleanly once it finishes"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_newly_observed_zombie_marks_scan_unstable_until_known_dead() {
        // Spawn a short-lived child and let it exit WITHOUT reaping so it sits as a real
        // macOS zombie (`p_stat == SZOMB`) in `proc_listpids(PROC_UID_ONLY)`.
        let mut child = std::process::Command::new("/usr/bin/true")
            .spawn()
            .expect("spawn short-lived child");
        let zpid = child.id();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut zombie_id = None;
        while Instant::now() < deadline {
            if let Some(id) = macos_zombie_identity(zpid) {
                zombie_id = Some(id);
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let zombie_id = zombie_id.expect("unreaped child must become a macOS zombie");

        let mut known_dead_zombies = HashSet::new();
        let unstable_first = snapshot_processes(&mut known_dead_zombies)
            .expect("first macOS process snapshot")
            .unstable;
        assert!(
            unstable_first,
            "first scan observing a newly-transitioned zombie PID {zpid} must mark unstable = true"
        );
        assert!(
            known_dead_zombies.contains(&(zpid, zombie_id.clone())),
            "observed zombie (pid, start_time) must be recorded as known-dead for subsequent scans"
        );

        // Subsequent scans with the SAME pre-existing zombie still unreaped must be able to
        // settle (`unstable == false`) rather than looping forever (allow a couple retries in
        // case an unrelated background process happens to exit at the same millisecond).
        let mut settled = false;
        for _ in 0..5 {
            let unstable_next = snapshot_processes(&mut known_dead_zombies)
                .expect("follow-up snapshot")
                .unstable;
            if !unstable_next {
                settled = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = child.wait();
        assert!(
            settled,
            "already-known-dead zombie PID {zpid} must not keep follow-up scans permanently unstable"
        );
    }

    #[test]
    fn retired_root_and_subreaper_anchors_are_not_reseeded_while_known_members_persist() {
        // Spawn an unrelated "reused" child whose PID we pretend was previously our root_pid
        // (and on Linux, subreaper_pid), plus a second verified known member. After retiring
        // the numeric anchors, `collect_live_members` MUST NOT seed the retired PID/PGID
        // while STILL surfacing the start-time-verified known member.
        let mut unrelated = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .expect("spawn unrelated process");
        let mut survivor = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .expect("spawn survivor process");
        let unrelated_pid = unrelated.id();
        let survivor_pid = survivor.id();

        let mut zombies = HashSet::new();
        let snap = snapshot_processes(&mut zombies)
            .expect("snapshot")
            .processes;
        let survivor_started = snap
            .get(&survivor_pid)
            .expect("survivor in snapshot")
            .started
            .clone();

        let mut known = HashMap::new();
        known.insert(survivor_pid, survivor_started);
        let domain = ExecutionDomainHandle {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid: Some(unrelated_pid),
                #[cfg(not(target_os = "linux"))]
                root_pgid: Some(unrelated_pid),
                #[cfg(target_os = "linux")]
                subreaper_pid: Some(unrelated_pid),
                #[cfg(target_os = "linux")]
                subreaper_started: None,
                #[cfg(target_os = "linux")]
                subreaper_reaped_clean: false,
                #[cfg(target_os = "linux")]
                cgroup: None,
                #[cfg(target_os = "macos")]
                domain_mach_marker: std::ffi::CString::new(format!(
                    "{}00000000000000000000000000000000",
                    crate::harnesses::containment::MACOS_DOMAIN_MACH_PREFIX
                ))
                .unwrap(),
                root_started: None,
                known_members: known,
                fail_teardown_for_test: false,
                #[cfg(target_os = "linux")]
                false_empty_scan_for_test: false,
            })),
        };

        domain.retire_root_anchor();
        #[cfg(target_os = "linux")]
        domain.retire_subreaper_anchor();

        let scan = domain.collect_live_members(true, false, &mut zombies);
        let found_pids: Vec<u32> = scan.members.iter().map(|(pid, _)| *pid).collect();
        let _ = unrelated.kill();
        let _ = unrelated.wait();
        let _ = survivor.kill();
        let _ = survivor.wait();

        assert!(
            !found_pids.contains(&unrelated_pid),
            "retired root/subreaper PID {unrelated_pid} must never be re-seeded on retry: {found_pids:?}"
        );
        assert!(
            found_pids.contains(&survivor_pid),
            "verified known_members entry {survivor_pid} must remain tracked after anchor retirement: {found_pids:?}"
        );
    }

    #[test]
    fn pgid_anchor_not_seeded_after_root_exit_with_reused_pgid_and_unread_status() {
        use std::os::unix::process::CommandExt;

        // Spawn an unrelated process in its own process group (`pgid == unrelated_pid`),
        // simulating PID/PGID reuse after our original root exited & was reaped by the
        // subreaper while `wait_output` has NOT yet read the status pipe (so `root_reaped == false`
        // and `root_pgid` is still `Some(unrelated_pid)`!).
        let mut cmd = std::process::Command::new("/bin/sleep");
        cmd.arg("30");
        unsafe {
            cmd.pre_exec(|| {
                if libc::setpgid(0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut unrelated = cmd.spawn().expect("spawn unrelated process group leader");
        let unrelated_pid = unrelated.id();

        let mut zombies = HashSet::new();
        // Case A: `root_pid` matches `unrelated_pid`, `root_pgid == unrelated_pid`,
        // `root_reaped == false` (unread status), but `root_started` belongs to our
        // original exited root (`"0:1"` != `unrelated`'s real start time).
        let domain_reused = ExecutionDomainHandle {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid: Some(unrelated_pid),
                #[cfg(not(target_os = "linux"))]
                root_pgid: Some(unrelated_pid),
                #[cfg(target_os = "linux")]
                subreaper_pid: None,
                #[cfg(target_os = "linux")]
                subreaper_started: None,
                #[cfg(target_os = "linux")]
                subreaper_reaped_clean: false,
                #[cfg(target_os = "linux")]
                cgroup: None,
                #[cfg(target_os = "macos")]
                domain_mach_marker: std::ffi::CString::new(format!(
                    "{}11111111111111111111111111111111",
                    crate::harnesses::containment::MACOS_DOMAIN_MACH_PREFIX
                ))
                .unwrap(),
                root_started: Some("0:1".to_string()),
                known_members: HashMap::new(),
                fail_teardown_for_test: false,
                #[cfg(target_os = "linux")]
                false_empty_scan_for_test: false,
            })),
        };

        let scan_reused = domain_reused.collect_live_members(true, false, &mut zombies);
        let found_reused: Vec<u32> = scan_reused.members.iter().map(|(pid, _)| *pid).collect();

        // Case B: `root_pid` is absent (already exited) while an unrelated process sits in
        // `pgid == unrelated_pid` (`root_pgid == Some(unrelated_pid)`).
        let domain_absent = ExecutionDomainHandle {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid: Some(u32::MAX - 1),
                #[cfg(not(target_os = "linux"))]
                root_pgid: Some(unrelated_pid),
                #[cfg(target_os = "linux")]
                subreaper_pid: None,
                #[cfg(target_os = "linux")]
                subreaper_started: None,
                #[cfg(target_os = "linux")]
                subreaper_reaped_clean: false,
                #[cfg(target_os = "linux")]
                cgroup: None,
                #[cfg(target_os = "macos")]
                domain_mach_marker: std::ffi::CString::new(format!(
                    "{}22222222222222222222222222222222",
                    crate::harnesses::containment::MACOS_DOMAIN_MACH_PREFIX
                ))
                .unwrap(),
                root_started: Some("0:1".to_string()),
                known_members: HashMap::new(),
                fail_teardown_for_test: false,
                #[cfg(target_os = "linux")]
                false_empty_scan_for_test: false,
            })),
        };

        let scan_absent = domain_absent.collect_live_members(true, false, &mut zombies);
        let found_absent: Vec<u32> = scan_absent.members.iter().map(|(pid, _)| *pid).collect();

        let _ = unrelated.kill();
        let _ = unrelated.wait();

        assert!(
            !found_reused.contains(&unrelated_pid),
            "reused PGID/PID {unrelated_pid} must never be seeded when root_started mismatches: {found_reused:?}"
        );
        assert!(
            !found_absent.contains(&unrelated_pid),
            "reused PGID {unrelated_pid} must never be seeded when original root is no longer alive: {found_absent:?}"
        );
    }

    fn test_started_ts(ticks: u64) -> String {
        #[cfg(target_os = "macos")]
        {
            format!("{ticks}:0")
        }
        #[cfg(not(target_os = "macos"))]
        {
            ticks.to_string()
        }
    }

    #[test]
    fn mid_scan_root_exit_and_pgid_pid_reuse_never_seeds_unrelated_candidate() {
        let root_pid = 42_001u32;
        let unrelated_pid = 42_099u32;
        let mut processes = BTreeMap::new();
        // Simulated snapshot where `root_pid` was read early while still our original root
        // (`started == 1000`), then exited and had its PID/PGID reused BEFORE
        // `unrelated_pid` was read (so `unrelated_pid` carries `ppid = root_pid, pgid = root_pid`).
        // Use a non-self UID on macOS so Step 5 (`sandbox_check`) does not probe fake PIDs.
        #[cfg(target_os = "macos")]
        let synthetic_uid = unsafe { libc::getuid() }.wrapping_add(1);
        processes.insert(
            root_pid,
            ProcInfo {
                ppid: 1,
                #[cfg(not(target_os = "linux"))]
                pgid: root_pid,
                #[cfg(target_os = "macos")]
                uid: synthetic_uid,
                started: test_started_ts(1000),
                is_zombie: false,
            },
        );
        processes.insert(
            unrelated_pid,
            ProcInfo {
                ppid: root_pid,
                #[cfg(not(target_os = "linux"))]
                pgid: root_pid,
                #[cfg(target_os = "macos")]
                uid: synthetic_uid,
                started: test_started_ts(2000),
                is_zombie: false,
            },
        );

        let domain = ExecutionDomainHandle {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid: Some(root_pid),
                #[cfg(not(target_os = "linux"))]
                root_pgid: Some(root_pid),
                #[cfg(target_os = "linux")]
                subreaper_pid: None,
                #[cfg(target_os = "linux")]
                subreaper_started: None,
                #[cfg(target_os = "linux")]
                subreaper_reaped_clean: false,
                #[cfg(target_os = "linux")]
                cgroup: None,
                #[cfg(target_os = "macos")]
                domain_mach_marker: std::ffi::CString::new(format!(
                    "{}33333333333333333333333333333333",
                    crate::harnesses::containment::MACOS_DOMAIN_MACH_PREFIX
                ))
                .unwrap(),
                root_started: Some(test_started_ts(1000)),
                known_members: HashMap::new(),
                fail_teardown_for_test: false,
                #[cfg(target_os = "linux")]
                false_empty_scan_for_test: false,
            })),
        };

        // Post-scan revalidation detects `root_pid` no longer matches `root_started`
        // (`post_scan_root_valid == false`): MUST NOT seed `unrelated_pid` AND MUST mark
        // `unstable == true` so teardown rescans instead of declaring quiescence.
        let no_disappeared = HashSet::new();
        let scan = domain.collect_live_members_from_snapshot(
            true,
            false,
            &processes,
            false,
            &no_disappeared,
            false,
            false,
            |_, _| false,
        );
        let found: Vec<u32> = scan.members.iter().map(|(pid, _)| *pid).collect();
        assert!(
            !found.contains(&unrelated_pid),
            "mid-scan root exit + PID/PGID reuse must never seed unrelated candidate {unrelated_pid}: {found:?}"
        );
        assert!(
            scan.unstable,
            "mid-scan root identity change must mark scan unstable = true"
        );

        // On Linux, `ProcInfo` carries no numeric `pgid` field and membership is derived
        // strictly from verified subreaper + cgroup + `known_members`. Confirm an unrelated
        // process with `ppid == 1` is never seeded even when `post_scan_root_valid == true`.
        #[cfg(target_os = "linux")]
        {
            let pgid_only_pid = 42_100u32;
            processes.insert(
                pgid_only_pid,
                ProcInfo {
                    ppid: 1,
                    started: test_started_ts(2001),
                    is_zombie: false,
                },
            );
            let linux_scan = domain.collect_live_members_from_snapshot(
                true,
                false,
                &processes,
                false,
                &no_disappeared,
                true,
                false,
                |pid, started| pid == root_pid && started == test_started_ts(1000),
            );
            let linux_found: Vec<u32> = linux_scan.members.iter().map(|(pid, _)| *pid).collect();
            assert!(
                !linux_found.contains(&pgid_only_pid),
                "Linux must never seed unrelated processes outside verified subreaper/cgroup/known_members: {linux_found:?}"
            );
        }
    }

    #[test]
    fn mid_scan_intermediate_parent_pid_reuse_never_classifies_unrelated_child() {
        let root_pid = 43_001u32;
        let mid_pid = 43_050u32;
        let unrelated_child_pid = 43_099u32;
        let earlier_child_pid = 43_098u32;
        let valid_child_pid = 43_060u32;

        // Snapshot:
        // - `root_pid` (ts 1000) is still alive and verified post-scan.
        // - `mid_pid` (ts 1500) was a real child of `root_pid` when read early in the scan,
        //   then exited and its PID was reused BEFORE `unrelated_child_pid` (ts 2000,
        //   `ppid = mid_pid`) was read.
        // - `earlier_child_pid` (ts 900, `ppid = root_pid`) has a start timestamp earlier
        //   than `root_pid` (impossible for a genuine child).
        // Use a non-self UID on macOS so Step 5 (`sandbox_check`) does not probe synthetic PIDs.
        #[cfg(target_os = "macos")]
        let synthetic_uid = unsafe { libc::getuid() }.wrapping_add(1);
        let mut processes = BTreeMap::new();
        processes.insert(
            root_pid,
            ProcInfo {
                ppid: 1,
                #[cfg(not(target_os = "linux"))]
                pgid: root_pid,
                #[cfg(target_os = "macos")]
                uid: synthetic_uid,
                started: test_started_ts(1000),
                is_zombie: false,
            },
        );
        processes.insert(
            mid_pid,
            ProcInfo {
                ppid: root_pid,
                #[cfg(not(target_os = "linux"))]
                pgid: root_pid + 10,
                #[cfg(target_os = "macos")]
                uid: synthetic_uid,
                started: test_started_ts(1500),
                is_zombie: false,
            },
        );
        processes.insert(
            unrelated_child_pid,
            ProcInfo {
                ppid: mid_pid,
                #[cfg(not(target_os = "linux"))]
                pgid: unrelated_child_pid,
                #[cfg(target_os = "macos")]
                uid: synthetic_uid,
                started: test_started_ts(2000),
                is_zombie: false,
            },
        );
        processes.insert(
            earlier_child_pid,
            ProcInfo {
                ppid: root_pid,
                #[cfg(not(target_os = "linux"))]
                pgid: earlier_child_pid,
                #[cfg(target_os = "macos")]
                uid: synthetic_uid,
                started: test_started_ts(900),
                is_zombie: false,
            },
        );

        let mut known_members = HashMap::new();
        known_members.insert(mid_pid, test_started_ts(1500));

        let domain = ExecutionDomainHandle {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid: Some(root_pid),
                #[cfg(not(target_os = "linux"))]
                root_pgid: Some(root_pid),
                #[cfg(target_os = "linux")]
                subreaper_pid: None,
                #[cfg(target_os = "linux")]
                subreaper_started: None,
                #[cfg(target_os = "linux")]
                subreaper_reaped_clean: false,
                #[cfg(target_os = "linux")]
                cgroup: None,
                #[cfg(target_os = "macos")]
                domain_mach_marker: std::ffi::CString::new(format!(
                    "{}44444444444444444444444444444444",
                    crate::harnesses::containment::MACOS_DOMAIN_MACH_PREFIX
                ))
                .unwrap(),
                root_started: Some(test_started_ts(1000)),
                known_members,
                fail_teardown_for_test: false,
                #[cfg(target_os = "linux")]
                false_empty_scan_for_test: false,
            })),
        };

        // Post-scan validation: `root_pid` still matches ts 1000, while `mid_pid` no longer
        // matches ts 1500 (exited & PID reused mid-scan!).
        let no_disappeared = HashSet::new();
        let scan = domain.collect_live_members_from_snapshot(
            true,
            false,
            &processes,
            false,
            &no_disappeared,
            true,
            false,
            |pid, started| pid == root_pid && started == test_started_ts(1000),
        );
        let found: Vec<u32> = scan.members.iter().map(|(pid, _)| *pid).collect();
        let stored_members = domain.state.lock().unwrap().known_members.clone();
        assert!(
            !found.contains(&unrelated_child_pid),
            "mid-scan intermediate parent PID reuse must never classify unrelated child {unrelated_child_pid}: {found:?}"
        );
        assert!(
            !stored_members.contains_key(&unrelated_child_pid),
            "unrelated child {unrelated_child_pid} must never be persisted into known_members: {stored_members:?}"
        );
        assert!(
            !found.contains(&earlier_child_pid),
            "temporally earlier child {earlier_child_pid} (900 < 1000) must never be classified: {found:?}"
        );
        assert!(
            !stored_members.contains_key(&earlier_child_pid),
            "temporally earlier child {earlier_child_pid} must never be persisted into known_members"
        );
        assert!(
            scan.unstable,
            "mid-scan intermediate parent disappearance/reuse must mark scan unstable = true"
        );

        // Positive case: when `mid_pid` still matches its start identity post-scan, a genuine
        // child started at or after `mid_pid` (`1600 >= 1500`) IS transitively classified.
        processes.remove(&unrelated_child_pid);
        processes.remove(&earlier_child_pid);
        processes.insert(
            valid_child_pid,
            ProcInfo {
                ppid: mid_pid,
                #[cfg(not(target_os = "linux"))]
                pgid: valid_child_pid,
                #[cfg(target_os = "macos")]
                uid: synthetic_uid,
                started: test_started_ts(1600),
                is_zombie: false,
            },
        );
        let valid_scan = domain.collect_live_members_from_snapshot(
            true,
            false,
            &processes,
            false,
            &no_disappeared,
            true,
            false,
            |pid, started| {
                (pid == root_pid && started == test_started_ts(1000))
                    || (pid == mid_pid && started == test_started_ts(1500))
            },
        );
        let valid_found: Vec<u32> = valid_scan.members.iter().map(|(pid, _)| *pid).collect();
        assert!(
            valid_found.contains(&valid_child_pid),
            "verified intermediate parent must transitively classify valid child {valid_child_pid}: {valid_found:?}"
        );
        assert!(
            !valid_scan.unstable,
            "verified intermediate parent expansion should remain stable"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_dropped_run_with_timed_out_subreaper_is_reaped_by_background_reaper() {
        // Spawn a real direct child simulating a Linux subreaper that takes ~800ms to exit
        // (longer than `SUBREAPER_REAP_TIMEOUT` = 500ms) after `ManagedHarnessProcess` is dropped.
        let fake_sr = unsafe { libc::fork() };
        assert!(fake_sr >= 0, "fork failed");
        if fake_sr == 0 {
            std::thread::sleep(Duration::from_millis(800));
            unsafe { libc::_exit(0) };
        }

        let domain = ExecutionDomainHandle {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid: None,
                subreaper_pid: Some(fake_sr as u32),
                subreaper_started: None,
                subreaper_reaped_clean: false,
                cgroup: None,
                root_started: None,
                known_members: HashMap::new(),
                fail_teardown_for_test: false,
                false_empty_scan_for_test: true,
            })),
        };
        let managed = platform::ManagedHarnessProcess::new_for_drop_reaper_test(
            fake_sr as u32,
            fake_sr,
            domain,
        );

        let drop_start = Instant::now();
        drop(managed);
        let drop_elapsed = drop_start.elapsed();
        assert!(
            drop_elapsed < Duration::from_millis(1200),
            "Drop must remain bounded (~500ms), took {drop_elapsed:?}"
        );
        // Right after bounded Drop returns, `fake_sr` should still be alive (proving Drop
        // actually hit the timeout handoff path rather than reaping synchronously).
        assert_eq!(
            unsafe { libc::kill(fake_sr, 0) },
            0,
            "simulated slow subreaper should still be alive right after bounded Drop timeout"
        );

        // Once `fake_sr` finishes its 800ms sleep and exits, the shared background reaper
        // must reap it promptly so it never remains as a zombie (kill(pid, 0) -> ESRCH).
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut reaped_away = false;
        while Instant::now() < deadline {
            if unsafe { libc::kill(fake_sr, 0) } != 0
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                reaped_away = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if !reaped_away {
            unsafe {
                libc::kill(fake_sr, libc::SIGKILL);
                let mut st: libc::c_int = 0;
                libc::waitpid(fake_sr, &mut st, 0);
            }
        }
        assert!(
            reaped_away,
            "timed-out Linux subreaper PID {fake_sr} must be reaped by shared background reaper (zero leaked zombie)"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_non_utf8_proc_stat_comm_parses_cleanly_without_breaking_teardown() {
        // Part 1: Direct fake `/proc/<pid>/stat` with invalid UTF-8 bytes AND a literal `)`
        // inside `(comm)` must parse cleanly with `unstable == false`.
        let fake_proc =
            std::env::temp_dir().join(format!("chariox-non-utf8-stat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&fake_proc);
        let pid_dir = fake_proc.join("55555");
        std::fs::create_dir_all(&pid_dir).unwrap();
        let mut raw_stat =
            b"55555 (bad\xff\xfe)comm) S 123 456 0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0 987654321 0 0\n"
                .to_vec();
        std::fs::write(pid_dir.join("stat"), &raw_stat).unwrap();
        let snapshot = snapshot_linux_proc_root(&fake_proc).expect("snapshot fake proc root");
        let _ = std::fs::remove_dir_all(&fake_proc);
        assert!(
            !snapshot.unstable,
            "non-UTF-8 comm bytes in /proc/<pid>/stat must NOT mark scan unstable"
        );
        let info = snapshot
            .processes
            .get(&55555)
            .expect("parsed non-UTF-8 stat entry");
        assert_eq!(info.ppid, 123);
        assert_eq!(info.started, "987654321");
        assert!(!info.is_zombie);
        raw_stat.clear();

        // Part 2: Spawn a real unrelated child process whose kernel task name (`PR_SET_NAME`)
        // contains non-UTF-8 bytes (`b"bad\xff\xfe)x\0"`), then run a real harness through
        // `spawn_parked_at_barrier` -> `release_exec` -> `wait_output` and verify clean exit!
        let (ready_r, ready_w) = create_cloexec_pipe().expect("ready pipe");
        let child = unsafe { libc::fork() };
        assert!(child >= 0, "fork failed");
        if child == 0 {
            drop(ready_r);
            let bad_name: [u8; 9] = *b"bad\xff\xfe)x\0\0";
            unsafe {
                libc::prctl(
                    libc::PR_SET_NAME,
                    bad_name.as_ptr() as libc::c_ulong,
                    0,
                    0,
                    0,
                );
            }
            let _ = write_all_fd(ready_w.as_raw_fd(), b"R");
            drop(ready_w);
            std::thread::sleep(Duration::from_secs(30));
            unsafe { libc::_exit(0) };
        }
        drop(ready_w);
        let mut b = [0u8; 1];
        assert_eq!(read_one_fd(ready_r.as_raw_fd(), &mut b).unwrap(), 1);

        let dir =
            std::env::temp_dir().join(format!("chariox-non-utf8-harness-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let ws =
            crate::harnesses::containment::prepare_app_data_workspace(&dir).expect("workspace");
        let parked = spawn_parked_at_barrier(
            Path::new("/bin/sh"),
            &["-c".to_string(), "printf 'ok-non-utf8'".to_string()],
            &[],
            &ws,
        )
        .expect("spawn parked");
        let mut managed = parked.release_exec().expect("release exec");
        let out = managed.wait_output();

        unsafe {
            libc::kill(child, libc::SIGKILL);
            let mut st: libc::c_int = 0;
            libc::waitpid(child, &mut st, 0);
        }
        let _ = std::fs::remove_dir_all(&dir);

        let out = out.expect("clean harness exit must succeed despite unrelated non-UTF-8 comm");
        assert_eq!(out.exit_code, Some(0));
        assert_eq!(out.stdout, b"ok-non-utf8");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_subreaper_keepalive_eof_validates_intermediate_parents_and_target_identities() {
        // Part 1: Zero-allocation `/proc/<pid>/stat` parser extracts `(ppid, started, is_zombie)`
        // cleanly even with non-UTF-8 task names and embedded `)` bytes.
        let raw_stat =
            b"55555 (bad\xff\xfe)comm) S 123 456 0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0 987654321 0 0\n";
        assert_eq!(
            platform::parse_linux_stat_record_bytes(raw_stat),
            Some((123, 987_654_321, false))
        );

        // Part 2: Mixed-time process records simulating mid-scan exit + PID reuse of an
        // intermediate descendant (`mid_reused_pid`): its unrelated replacement child MUST
        // never be classified or signalled, temporally earlier children MUST be rejected,
        // and verified descendants MUST be classified and signalled with their exact start time.
        let my_pid = 1000 as libc::pid_t;
        let my_started = 500u64;
        let root_pid = 2000 as libc::pid_t;
        let mid_reused_pid = 2010 as libc::pid_t;
        let unrelated_replacement_child = 2099 as libc::pid_t;
        let earlier_child = 2098 as libc::pid_t;
        let stale_pre_subreaper = 2097 as libc::pid_t;
        let valid_mid_pid = 2020 as libc::pid_t;
        let valid_grandchild = 2030 as libc::pid_t;
        let adopted_child = 2040 as libc::pid_t;

        let procs = [
            platform::SubreaperProcRecord {
                pid: root_pid,
                ppid: my_pid,
                started: 1000,
                is_zombie: false,
            },
            platform::SubreaperProcRecord {
                pid: mid_reused_pid,
                ppid: root_pid,
                started: 1500,
                is_zombie: false,
            },
            platform::SubreaperProcRecord {
                pid: unrelated_replacement_child,
                ppid: mid_reused_pid,
                started: 2000,
                is_zombie: false,
            },
            platform::SubreaperProcRecord {
                pid: earlier_child,
                ppid: root_pid,
                started: 900,
                is_zombie: false,
            },
            platform::SubreaperProcRecord {
                pid: stale_pre_subreaper,
                ppid: my_pid,
                started: 400,
                is_zombie: false,
            },
            platform::SubreaperProcRecord {
                pid: valid_mid_pid,
                ppid: root_pid,
                started: 1200,
                is_zombie: false,
            },
            platform::SubreaperProcRecord {
                pid: valid_grandchild,
                ppid: valid_mid_pid,
                started: 1300,
                is_zombie: false,
            },
            platform::SubreaperProcRecord {
                pid: adopted_child,
                ppid: my_pid,
                started: 1100,
                is_zombie: false,
            },
        ];

        let mut in_domain = [false; 8];
        let mut signalled: Vec<(libc::pid_t, u64)> = Vec::new();
        let sweep_err = platform::kill_subreaper_domain_from_records(
            my_pid,
            my_started,
            root_pid,
            Some(1000),
            false,
            &procs,
            &mut in_domain,
            |parent_pid, expected_started| {
                // `mid_reused_pid` exited & was reused mid-scan (`false`); `root_pid` and
                // `valid_mid_pid` still match their original start identities (`true`).
                (parent_pid == root_pid && expected_started == 1000)
                    || (parent_pid == valid_mid_pid && expected_started == 1200)
            },
            |pid, started| {
                signalled.push((pid, started));
                platform::SubreaperSignalOutcome::Done
            },
        );
        assert_eq!(sweep_err, None);

        assert!(
            !in_domain[2],
            "unrelated replacement child {unrelated_replacement_child} must never be classified"
        );
        assert!(
            !in_domain[3],
            "temporally earlier child {earlier_child} (900 < 1000) must never be classified"
        );
        assert!(
            !in_domain[4],
            "pre-subreaper process {stale_pre_subreaper} (400 < 500) must never be classified"
        );
        assert!(
            !signalled
                .iter()
                .any(|&(p, _)| p == unrelated_replacement_child),
            "unrelated replacement child must never be signalled: {signalled:?}"
        );
        assert!(
            !signalled.iter().any(|&(p, _)| p == earlier_child),
            "temporally earlier child must never be signalled: {signalled:?}"
        );
        assert!(
            !signalled.iter().any(|&(p, _)| p == stale_pre_subreaper),
            "pre-subreaper process must never be signalled: {signalled:?}"
        );
        assert!(
            !signalled.iter().any(|&(p, _)| p == mid_reused_pid),
            "reused intermediate parent {mid_reused_pid} must never be signalled after failed post-scan check: {signalled:?}"
        );
        assert!(
            signalled.contains(&(root_pid, 1000))
                && signalled.contains(&(valid_mid_pid, 1200))
                && signalled.contains(&(valid_grandchild, 1300))
                && signalled.contains(&(adopted_child, 1100)),
            "all verified descendants must be signalled with exact start identities: {signalled:?}"
        );

        // Part 3: Live `signal_linux_verified_noalloc` check against a real child process:
        // a mismatched `expected_started` MUST leave the process alive, while the real
        // `expected_started` terminates it via `pidfd_open` + `pidfd_send_signal`.
        let child = unsafe { libc::fork() };
        assert!(child >= 0, "fork failed");
        if child == 0 {
            std::thread::sleep(Duration::from_secs(30));
            unsafe { libc::_exit(0) };
        }
        let mut path_buf = [0u8; 64];
        let mut stat_buf = [0u8; 1024];
        let (_, actual_started, is_zombie) =
            unsafe { platform::read_linux_stat_noalloc_pid(child, &mut path_buf, &mut stat_buf) }
                .expect("read live child stat");
        assert!(!is_zombie);

        let self_pid = std::process::id() as libc::pid_t;
        unsafe {
            platform::signal_linux_verified_noalloc(
                self_pid,
                child,
                actual_started.wrapping_add(999),
                libc::SIGKILL,
            );
        }
        std::thread::sleep(Duration::from_millis(50));
        let mut wstatus: libc::c_int = 0;
        let still_alive = unsafe { libc::waitpid(child, &mut wstatus, libc::WNOHANG) };
        assert_eq!(
            still_alive, 0,
            "mismatched start identity must NEVER kill a live process"
        );

        unsafe {
            platform::signal_linux_verified_noalloc(self_pid, child, actual_started, libc::SIGKILL);
            let reaped = libc::waitpid(child, &mut wstatus, 0);
            assert_eq!(reaped, child);
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_subreaper_signal_never_falls_back_to_numeric_kill_and_backs_off_persistent_errors() {
        let my_pid = 1000 as libc::pid_t;
        let target_pid = 2000 as libc::pid_t;

        // 1. `pidfd_open` failure (e.g. `EMFILE`, `ENOSYS`, `EPERM`) MUST return `Failed(errno)`
        //    without ever calling `matches_started`, `send_pidfd_signal`, or any numeric `kill`.
        for &err_code in &[libc::EMFILE, libc::ENOSYS, libc::EPERM] {
            let mut stat_called = false;
            let mut send_called = false;
            let mut close_called = false;
            let outcome = platform::signal_linux_verified_noalloc_with(
                my_pid,
                target_pid,
                1234,
                libc::SIGKILL,
                |_| Err(err_code),
                |_, _| {
                    stat_called = true;
                    true
                },
                |_, _| {
                    send_called = true;
                    Ok(())
                },
                |_| {
                    close_called = true;
                },
            );
            assert_eq!(outcome, platform::SubreaperSignalOutcome::Failed(err_code));
            assert!(
                !stat_called && !send_called && !close_called,
                "pidfd_open failure ({err_code}) must fail closed without stat/signal/kill fallback"
            );
        }

        // 2. `pidfd_open` returning `ESRCH` means already exited -> `Done` (not a failure).
        assert_eq!(
            platform::signal_linux_verified_noalloc_with(
                my_pid,
                target_pid,
                1234,
                libc::SIGKILL,
                |_| Err(libc::ESRCH),
                |_, _| true,
                |_, _| Ok(()),
                |_| {},
            ),
            platform::SubreaperSignalOutcome::Done
        );

        // 3. `pidfd_send_signal` returning `ESRCH` -> `Done`, while `EPERM` -> `Failed(EPERM)`
        //    AND closes the pidfd cleanly.
        let mut closed_fd = None;
        assert_eq!(
            platform::signal_linux_verified_noalloc_with(
                my_pid,
                target_pid,
                1234,
                libc::SIGKILL,
                |_| Ok(42),
                |_, _| true,
                |_, _| Err(libc::ESRCH),
                |fd| closed_fd = Some(fd),
            ),
            platform::SubreaperSignalOutcome::Done
        );
        assert_eq!(closed_fd, Some(42));

        closed_fd = None;
        assert_eq!(
            platform::signal_linux_verified_noalloc_with(
                my_pid,
                target_pid,
                1234,
                libc::SIGKILL,
                |_| Ok(43),
                |_, _| true,
                |_, _| Err(libc::EPERM),
                |fd| closed_fd = Some(fd),
            ),
            platform::SubreaperSignalOutcome::Failed(libc::EPERM)
        );
        assert_eq!(closed_fd, Some(43));

        // 4. Persistent `pidfd_send_signal` `EPERM` propagates out of
        //    `kill_subreaper_domain_from_records` and backs off cleanly (25ms -> 100ms ->
        //    250ms -> 1000ms) instead of busy-spinning or exiting while live children remain.
        let procs = [platform::SubreaperProcRecord {
            pid: target_pid,
            ppid: my_pid,
            started: 1234,
            is_zombie: false,
        }];
        let mut in_domain = [false; 1];
        let mut consecutive_failures = 0u32;
        let mut observed_timeouts = Vec::new();
        for _ in 0..20 {
            let sweep_err = platform::kill_subreaper_domain_from_records(
                my_pid,
                500,
                target_pid,
                Some(1234),
                false,
                &procs,
                &mut in_domain,
                |_, _| true,
                |_, _| platform::SubreaperSignalOutcome::Failed(libc::EPERM),
            );
            assert_eq!(sweep_err, Some(libc::EPERM));
            observed_timeouts.push(platform::keepalive_backoff_timeout_ms(
                sweep_err,
                &mut consecutive_failures,
            ));
        }
        assert_eq!(observed_timeouts[0], 100);
        assert_eq!(observed_timeouts[5], 250);
        assert_eq!(observed_timeouts[15], 1000);
        assert_eq!(observed_timeouts[19], 1000);

        // A clean sweep resets backoff back to 25ms and `consecutive_failures` to 0.
        assert_eq!(
            platform::keepalive_backoff_timeout_ms(None, &mut consecutive_failures),
            25
        );
        assert_eq!(consecutive_failures, 0);

        // 5. `write_cgroup_kill_fd` writes `"1\n"` cleanly without heap allocation.
        let (r_fd, w_fd) = create_cloexec_pipe().expect("cgroup.kill test pipe");
        assert!(unsafe { platform::write_cgroup_kill_fd(w_fd.as_raw_fd()) });
        drop(w_fd);
        let mut out = [0u8; 4];
        let got = read_exact_fd(r_fd.as_raw_fd(), &mut out[..2]).expect("read cgroup.kill bytes");
        assert_eq!(got, 2);
        assert_eq!(&out[..2], b"1\n");
        assert!(!unsafe { platform::write_cgroup_kill_fd(-1) });
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_eager_background_reaper_reaps_single_final_drop_even_if_drop_spawn_fails() {
        // Eagerly start the shared background reaper (mirroring Linux harness launch).
        let reaper = platform::BackgroundReaper::new();
        platform::ensure_started_with(
            &reaper,
            Arc::new(platform::try_reap_pid_nonblocking),
            |worker| {
                std::thread::Builder::new()
                    .name("chariox-subreaper-reaper-eager-test".to_string())
                    .spawn(worker)
                    .map(|_| ())
            },
        )
        .expect("eager reaper startup must succeed");

        // Fork a SINGLE slow direct child simulating a single final timed-out subreaper.
        let fake_sr = unsafe { libc::fork() };
        assert!(fake_sr >= 0, "fork failed");
        if fake_sr == 0 {
            std::thread::sleep(Duration::from_millis(250));
            unsafe { libc::_exit(0) };
        }

        // Handoff during `Drop` with a failing `spawn_worker` closure: because the worker
        // was eagerly started at launch, `Drop` MUST NOT invoke `spawn_worker` at all and
        // MUST still reap this single child to `ESRCH` with zero second drop!
        let mut drop_spawn_attempted = false;
        platform::enqueue_reap_with(
            &reaper,
            fake_sr,
            Arc::new(platform::try_reap_pid_nonblocking),
            |_| {
                drop_spawn_attempted = true;
                Err(io::Error::from_raw_os_error(libc::EAGAIN))
            },
        );
        assert!(
            !drop_spawn_attempted,
            "Drop handoff must never spawn a thread when eager reaper is already running"
        );

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut reaped_away = false;
        while Instant::now() < deadline {
            if unsafe { libc::kill(fake_sr, 0) } != 0
                && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
            {
                reaped_away = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        if !reaped_away {
            unsafe {
                libc::kill(fake_sr, libc::SIGKILL);
                let mut st: libc::c_int = 0;
                libc::waitpid(fake_sr, &mut st, 0);
            }
        }
        reaper.shutdown();
        assert!(
            reaped_away,
            "single final timed-out subreaper {fake_sr} must be reaped to ESRCH without a second drop"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_background_subreaper_reaper_recovers_after_thread_spawn_failure() {
        use std::collections::HashSet;

        let reaper = platform::BackgroundReaper::new();
        let exited: Arc<Mutex<HashSet<libc::pid_t>>> = Arc::new(Mutex::new(HashSet::new()));
        let reaped: Arc<Mutex<Vec<libc::pid_t>>> = Arc::new(Mutex::new(Vec::new()));

        let exited_fn = Arc::clone(&exited);
        let reaped_fn = Arc::clone(&reaped);
        let try_reap = Arc::new(move |pid: libc::pid_t| {
            let is_exited = exited_fn.lock().unwrap().contains(&pid);
            if is_exited {
                reaped_fn.lock().unwrap().push(pid);
            }
            is_exited
        });

        // 0. Eager startup failure propagates cleanly so launch fails closed.
        let eager_err = platform::ensure_started_with(&reaper, Arc::clone(&try_reap), |_| {
            Err(io::Error::from_raw_os_error(libc::EAGAIN))
        })
        .expect_err("failed eager reaper startup must return Err");
        assert_eq!(eager_err.raw_os_error(), Some(libc::EAGAIN));
        assert!(!reaper.state.lock().unwrap().worker_running);

        // 1. Thread spawn fails on first handoff: PID 5001 MUST remain pending with
        //    `worker_running == false` so recovery stays possible.
        platform::enqueue_reap_with(&reaper, 5001, Arc::clone(&try_reap), |_| {
            Err(io::Error::from_raw_os_error(libc::EAGAIN))
        });
        {
            let g = reaper.state.lock().unwrap();
            assert_eq!(g.pending, vec![5001]);
            assert!(!g.worker_running);
        }

        // 2. PID 5001 exits; second handoff (PID 5002) ALSO fails to spawn a worker, yet
        //    opportunistically reaps 5001 and retains 5002 with `worker_running == false`.
        exited.lock().unwrap().insert(5001);
        platform::enqueue_reap_with(&reaper, 5002, Arc::clone(&try_reap), |_| {
            Err(io::Error::from_raw_os_error(libc::EAGAIN))
        });
        {
            let g = reaper.state.lock().unwrap();
            assert_eq!(g.pending, vec![5002]);
            assert!(!g.worker_running);
        }
        assert!(reaped.lock().unwrap().contains(&5001));

        // 3. Third handoff (PID 5003) succeeds in spawning the shared worker thread:
        //    worker starts (`worker_running == true`) and retains [5002, 5003] until exit.
        platform::enqueue_reap_with(&reaper, 5003, Arc::clone(&try_reap), |worker| {
            std::thread::Builder::new()
                .name("chariox-subreaper-reaper-test".to_string())
                .spawn(worker)
                .map(|_| ())
        });
        {
            let g = reaper.state.lock().unwrap();
            assert!(g.worker_running);
            assert_eq!(g.pending, vec![5002, 5003]);
        }

        // 4. Mark 5002 and 5003 exited and request shutdown: worker must drain both and
        //    clear `worker_running`.
        {
            let mut ex = exited.lock().unwrap();
            ex.insert(5002);
            ex.insert(5003);
        }
        reaper.shutdown();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut drained = false;
        while Instant::now() < deadline {
            let g = reaper.state.lock().unwrap();
            if g.pending.is_empty() && !g.worker_running {
                drained = true;
                break;
            }
            drop(g);
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(
            drained,
            "recovered background reaper worker must drain pending PIDs and exit cleanly"
        );
        let final_reaped = reaped.lock().unwrap().clone();
        assert!(
            final_reaped.contains(&5001)
                && final_reaped.contains(&5002)
                && final_reaped.contains(&5003),
            "all handed-off PIDs must be reaped: {final_reaped:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn row_2456_linux_domain_terminate_all_succeeds_under_unrelated_process_churn() {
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

        let _churn = ProcessChurnGuard::start(6);

        // A Linux execution domain whose anchors are retired and that has zero live members
        // (e.g., retry after teardown failure or non-subreaper scan) MUST achieve a stable
        // quiescent scan under heavy unrelated host process churn instead of failing with
        // `(disappearing candidates)`.
        let domain = ExecutionDomainHandle {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid: None,
                subreaper_pid: None,
                subreaper_started: None,
                subreaper_reaped_clean: false,
                cgroup: None,
                root_started: None,
                known_members: HashMap::new(),
                fail_teardown_for_test: false,
                false_empty_scan_for_test: false,
            })),
        };
        domain
            .terminate_all()
            .expect("empty Linux domain teardown must succeed under unrelated host process churn");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn row_2456_linux_proc_disappearance_classification_and_unreadable_stat_fail_closed() {
        let fake_proc =
            std::env::temp_dir().join(format!("chariox-row2456-fake-proc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&fake_proc);

        // 1. Live PID 55555 + disappeared PID 66666 (directory present, `stat` missing -> ENOENT):
        //    `snapshot_linux_proc_root` must NOT mark global `unstable = true`, and must record
        //    66666 in `disappeared_pids`.
        std::fs::create_dir_all(fake_proc.join("55555")).unwrap();
        std::fs::create_dir_all(fake_proc.join("66666")).unwrap();
        std::fs::write(
            fake_proc.join("55555").join("stat"),
            b"55555 (live) S 1 55555 0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0 1000 0 0\n",
        )
        .unwrap();

        let snap = snapshot_linux_proc_root(&fake_proc).expect("snapshot fake proc");
        assert!(
            !snap.unstable,
            "ENOENT on an enumerated /proc/<pid>/stat must not mark global snapshot unstable"
        );
        assert!(
            snap.disappeared_pids.contains(&66666),
            "disappeared PID 66666 must be tracked in disappeared_pids"
        );
        assert!(snap.processes.contains_key(&55555));

        // 2. When 66666 is unrelated to the domain, `collect_live_members_from_snapshot` stays
        //    stable (`unstable == false`); when 66666 is a tracked domain anchor/member, the
        //    scan MUST still be marked `unstable == true`.
        let unrelated_domain = ExecutionDomainHandle {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid: None,
                subreaper_pid: None,
                subreaper_started: None,
                subreaper_reaped_clean: false,
                cgroup: None,
                root_started: None,
                known_members: HashMap::new(),
                fail_teardown_for_test: false,
                false_empty_scan_for_test: false,
            })),
        };
        let unrelated_scan = unrelated_domain.collect_live_members_from_snapshot(
            true,
            false,
            &snap.processes,
            snap.unstable,
            &snap.disappeared_pids,
            false,
            false,
            |_, _| false,
        );
        assert!(
            !unrelated_scan.unstable,
            "unrelated disappeared PID 66666 must not mark domain scan unstable"
        );

        let mut known_members = HashMap::new();
        known_members.insert(66666, "900".to_string());
        let tracked_member_domain = ExecutionDomainHandle {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid: None,
                subreaper_pid: None,
                subreaper_started: None,
                subreaper_reaped_clean: false,
                cgroup: None,
                root_started: None,
                known_members,
                fail_teardown_for_test: false,
                false_empty_scan_for_test: false,
            })),
        };
        let tracked_scan = tracked_member_domain.collect_live_members_from_snapshot(
            true,
            false,
            &snap.processes,
            snap.unstable,
            &snap.disappeared_pids,
            false,
            false,
            |_, _| false,
        );
        assert!(
            tracked_scan.unstable,
            "disappearing tracked known_member PID 66666 must mark domain scan unstable"
        );

        let root_domain = ExecutionDomainHandle {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid: Some(66666),
                subreaper_pid: None,
                subreaper_started: None,
                subreaper_reaped_clean: false,
                cgroup: None,
                root_started: Some("900".to_string()),
                known_members: HashMap::new(),
                fail_teardown_for_test: false,
                false_empty_scan_for_test: false,
            })),
        };
        let root_scan = root_domain.collect_live_members_from_snapshot(
            true,
            false,
            &snap.processes,
            snap.unstable,
            &snap.disappeared_pids,
            false,
            false,
            |_, _| false,
        );
        assert!(
            root_scan.unstable,
            "disappearing root anchor PID 66666 must mark domain scan unstable"
        );

        let subreaper_domain = ExecutionDomainHandle {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid: None,
                subreaper_pid: Some(66666),
                subreaper_started: Some("900".to_string()),
                subreaper_reaped_clean: false,
                cgroup: None,
                root_started: None,
                known_members: HashMap::new(),
                fail_teardown_for_test: false,
                false_empty_scan_for_test: false,
            })),
        };
        let sr_scan = subreaper_domain.collect_live_members_from_snapshot(
            true,
            false,
            &snap.processes,
            snap.unstable,
            &snap.disappeared_pids,
            false,
            false,
            |_, _| false,
        );
        assert!(
            sr_scan.unstable,
            "disappearing subreaper anchor PID 66666 must mark domain scan unstable"
        );

        // 3. Non-ENOENT/non-ESRCH read failure (EISDIR when `stat` is a directory, working
        //    deterministically even as root) MUST still mark global snapshot `unstable = true`.
        std::fs::create_dir_all(fake_proc.join("77777").join("stat")).unwrap();
        let unreadable_snap =
            snapshot_linux_proc_root(&fake_proc).expect("snapshot unreadable fake proc");
        assert!(
            unreadable_snap.unstable,
            "non-ENOENT/ESRCH error reading /proc/<pid>/stat must still mark scan unstable"
        );

        // 4. Malformed `/proc/<pid>/stat` MUST still mark global snapshot `unstable = true`.
        let _ = std::fs::remove_dir_all(fake_proc.join("77777"));
        std::fs::create_dir_all(fake_proc.join("77777")).unwrap();
        std::fs::write(fake_proc.join("77777").join("stat"), b"corrupt-stat").unwrap();
        let malformed_snap =
            snapshot_linux_proc_root(&fake_proc).expect("snapshot malformed fake proc");
        let _ = std::fs::remove_dir_all(&fake_proc);
        assert!(
            malformed_snap.unstable,
            "malformed /proc/<pid>/stat must still mark scan unstable"
        );
    }
}
