use std::collections::{BTreeMap, BTreeSet, HashMap};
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
    /// Best-effort per-run cgroup v2 creation when the current cgroup hierarchy is writable.
    /// Attaches ONLY `harness_pid` (NOT the per-run subreaper) so `cgroup.kill` terminates
    /// the entire harness subtree atomically while leaving the subreaper alive to reap it.
    fn try_create_for_pid(harness_pid: u32, token: &str) -> Option<Self> {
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
        let procs = dir.join("cgroup.procs");
        if std::fs::write(&procs, format!("{harness_pid}\n")).is_err() {
            let _ = std::fs::remove_dir(&dir);
            return None;
        }
        Some(Self { dir })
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
    root_pid: u32,
    #[cfg(target_os = "linux")]
    subreaper_pid: Option<u32>,
    #[cfg(target_os = "linux")]
    cgroup: Option<Arc<LinuxCgroup>>,
    #[cfg(target_os = "macos")]
    domain_env_marker: Vec<u8>,
    #[cfg(target_os = "macos")]
    domain_pipe_handles: Vec<u64>,
    #[cfg(target_os = "macos")]
    _domain_pipe_r: Option<OwnedFd>,
    root_started: Option<String>,
    known_members: HashMap<u32, String>,
}

/// Tracks a harness process and its entire OS-enforced execution domain:
/// - **Linux:** optional per-run cgroup v2 (`cgroup.procs` + `cgroup.kill`) layered with an
///   always-on per-run `PR_SET_CHILD_SUBREAPER` parent process so even double-forked /
///   `setsid()` descendants are kernel-enforced to reparent under `subreaper_pid` (never PID 1).
/// - **macOS:** supervisor-owned verifiable signals ONLY (never matching unrelated processes by
///   `cwd`): dedicated process group (`pgid == root_pid`), transitive PPID closure, inherited
///   per-run kernel pipe handles (`PROC_PIDFDPIPEINFO`), and same-UID unguessable per-run
///   `CHARIOX_HARNESS_DOMAIN` env marker (`KERN_PROCARGS2`).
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
        if let Some(snapshot) = snapshot_processes() {
            if let Some(root) = snapshot.get(&root_pid) {
                root_started = Some(root.started.clone());
                known_members.insert(root_pid, root.started.clone());
            }
        }
        Self {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid,
                subreaper_pid: Some(subreaper_pid),
                cgroup,
                root_started,
                known_members,
            })),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn new_unix(
        root_pid: u32,
        #[cfg(target_os = "macos")] domain_token: String,
        #[cfg(target_os = "macos")] domain_pipe_handles: Vec<u64>,
        #[cfg(target_os = "macos")] domain_pipe_r: Option<OwnedFd>,
    ) -> Self {
        let mut known_members = HashMap::new();
        let mut root_started = None;
        if let Some(snapshot) = snapshot_processes() {
            if let Some(root) = snapshot.get(&root_pid) {
                root_started = Some(root.started.clone());
                known_members.insert(root_pid, root.started.clone());
            }
        }
        #[cfg(target_os = "macos")]
        let domain_env_marker = format!("{DOMAIN_ENV_KEY}={domain_token}").into_bytes();
        Self {
            state: Arc::new(Mutex::new(ExecutionDomainState {
                root_pid,
                #[cfg(target_os = "macos")]
                domain_env_marker,
                #[cfg(target_os = "macos")]
                domain_pipe_handles,
                #[cfg(target_os = "macos")]
                _domain_pipe_r: domain_pipe_r,
                root_started,
                known_members,
            })),
        }
    }

    /// Terminates every live process in the execution domain (root + all descendants,
    /// including `setsid()` / double-forked grandchildren) using `SIGTERM` -> grace ->
    /// `SIGKILL` (and Linux `cgroup.kill` when available) until zero live members remain.
    pub(super) fn terminate_all(&self) {
        self.terminate_matching(true, false);
    }

    /// Terminates any lingering non-root descendants after the direct child exits,
    /// preventing orphaned/detached subprocesses or inherited pipes from outliving the run.
    pub(super) fn terminate_non_root_descendants(&self) {
        self.terminate_matching(false, false);
    }

    fn terminate_matching(&self, include_root: bool, root_reaped: bool) {
        let initial = self.collect_live_members(include_root, root_reaped);
        if initial.is_empty() {
            return;
        }
        for (pid, started) in &initial {
            signal_verified_member(*pid, started, libc::SIGTERM);
        }
        let deadline = Instant::now() + TERM_GRACE_PERIOD;
        while Instant::now() < deadline {
            if self
                .collect_live_members(include_root, root_reaped)
                .is_empty()
            {
                return;
            }
            std::thread::sleep(KILL_POLL_INTERVAL);
        }
        for _ in 0..MAX_KILL_ROUNDS {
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
            let remaining = self.collect_live_members(include_root, root_reaped);
            if remaining.is_empty() {
                return;
            }
            for (pid, started) in &remaining {
                signal_verified_member(*pid, started, libc::SIGKILL);
            }
            std::thread::sleep(KILL_POLL_INTERVAL);
        }
    }

    fn collect_live_members(&self, include_root: bool, root_reaped: bool) -> Vec<(u32, String)> {
        let Some(processes) = snapshot_processes() else {
            if include_root && !root_reaped {
                let state = self.state.lock().expect("domain lock poisoned");
                if state.root_pid > 1 && state.root_pid != std::process::id() {
                    return vec![(
                        state.root_pid,
                        state.root_started.clone().unwrap_or_default(),
                    )];
                }
            }
            return Vec::new();
        };

        let self_pid = std::process::id();
        let mut state = self.state.lock().expect("domain lock poisoned");
        let root_pid = state.root_pid;
        if root_pid <= 1 || root_pid == self_pid {
            return Vec::new();
        }
        if state.root_started.is_none() && !root_reaped {
            if let Some(root) = processes.get(&root_pid) {
                state.root_started = Some(root.started.clone());
                state.known_members.insert(root_pid, root.started.clone());
            }
        }

        let mut domain_pids = BTreeSet::new();
        #[cfg(target_os = "linux")]
        let subreaper_pid = state.subreaper_pid;

        // 1. Seed with root if its start identity matches.
        if let Some(root_info) = processes.get(&root_pid) {
            let matches_root = state
                .root_started
                .as_deref()
                .is_none_or(|expected| expected == root_info.started);
            if matches_root {
                domain_pids.insert(root_pid);
            }
        }

        // 2. Linux: seed with per-run subreaper (as PPID anchor for all reparented
        //    `setsid()`/double-forked descendants) AND all PIDs in the per-run cgroup v2.
        #[cfg(target_os = "linux")]
        {
            if let Some(sr) = subreaper_pid {
                if sr > 1 && sr != self_pid && processes.contains_key(&sr) {
                    domain_pids.insert(sr);
                }
            }
            if let Some(cg) = &state.cgroup {
                for pid in cg.read_pids() {
                    if pid > 1 && pid != self_pid && Some(pid) != subreaper_pid {
                        domain_pids.insert(pid);
                    }
                }
            }
        }

        // 3. While root_pid (or its subreaper) is unreaped, its private process group
        //    (pgid == root_pid) is exclusively owned by this harness domain.
        if !root_reaped {
            for (&pid, info) in &processes {
                if pid > 1 && pid != self_pid && info.pgid == root_pid {
                    domain_pids.insert(pid);
                }
            }
        }

        // 4. Retain any previously observed domain member whose start identity still matches.
        for (&pid, expected_started) in &state.known_members {
            if pid > 1 && pid != self_pid {
                if let Some(info) = processes.get(&pid) {
                    if info.started == *expected_started {
                        domain_pids.insert(pid);
                    }
                }
            }
        }

        // 5. macOS: catch detached/reparented (`setsid()` + double-fork) same-UID descendants
        //    strictly via supervisor-owned, unforgeable domain signals (NEVER matching
        //    unrelated processes by working directory):
        //    (a) inherited per-run kernel pipe handles (`PROC_PIDFDPIPEINFO`), or
        //    (b) unguessable 128-bit per-run `CHARIOX_HARNESS_DOMAIN` env marker (`KERN_PROCARGS2`).
        #[cfg(target_os = "macos")]
        {
            let self_uid = unsafe { libc::getuid() };
            for (&pid, info) in &processes {
                if pid <= 1
                    || pid == self_pid
                    || info.is_zombie
                    || info.uid != self_uid
                    || domain_pids.contains(&pid)
                {
                    continue;
                }
                if !state.domain_pipe_handles.is_empty()
                    && macos_pid_holds_domain_pipe(pid, &state.domain_pipe_handles)
                {
                    domain_pids.insert(pid);
                    continue;
                }
                if macos_pid_has_env_marker(pid, &state.domain_env_marker) {
                    domain_pids.insert(pid);
                }
            }
        }

        // 6. Transitive PPID closure (on Linux this includes all children reparented to
        //    `subreaper_pid` by the kernel's `PR_SET_CHILD_SUBREAPER`!).
        loop {
            let mut added = false;
            for (&pid, info) in &processes {
                if pid <= 1 || pid == self_pid || domain_pids.contains(&pid) {
                    continue;
                }
                if domain_pids.contains(&info.ppid) {
                    domain_pids.insert(pid);
                    added = true;
                }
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
            .filter(|&pid| include_root || pid != root_pid)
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
            let a_is_root = *a == root_pid;
            let b_is_root = *b == root_pid;
            a_is_root.cmp(&b_is_root).then_with(|| b.cmp(a))
        });
        live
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
                    return Err(HarnessError::Io(io::Error::from_raw_os_error(errno)));
                }
            }
            let domain = ExecutionDomainHandle::new_linux(
                self.harness_pid,
                self.subreaper_pid as u32,
                self.cgroup.clone(),
            );
            let managed = ManagedHarnessProcess {
                pid: self.harness_pid,
                subreaper_pid: self.subreaper_pid,
                status_r: self.status_r.take(),
                stdout_r: self.stdout_r.take(),
                stderr_r: self.stderr_r.take(),
                keepalive_w: self.keepalive_w.take(),
                reaped: false,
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

    pub(in super::super) struct ManagedHarnessProcess {
        pid: u32,
        subreaper_pid: libc::pid_t,
        status_r: Option<OwnedFd>,
        stdout_r: Option<OwnedFd>,
        stderr_r: Option<OwnedFd>,
        keepalive_w: Option<OwnedFd>,
        reaped: bool,
        domain: ExecutionDomainHandle,
    }

    impl Drop for ManagedHarnessProcess {
        fn drop(&mut self) {
            if !self.reaped {
                self.domain.terminate_all();
                self.keepalive_w.take();
                let _ = waitpid_reap_status(self.subreaper_pid);
                self.reaped = true;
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

        /// Waits for `H` to exit (`status_r` written by subreaper `S`), terminates any
        /// lingering/reparented descendants under `S`, reaps `S` (proving `ECHILD`, i.e.
        /// zero descendants remain), and collects stdout/stderr with a bounded drain timeout.
        /// Fails loudly if `status_r` hits EOF without an explicit 4-byte child exit status
        /// or if `S` itself exits abnormally.
        pub(in super::super) fn wait_output(&mut self) -> Result<ProcessOutput> {
            if self.reaped {
                return Ok(ProcessOutput {
                    exit_code: None,
                    signal: None,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                });
            }
            let stdout_reader = self.stdout_r.take().map(BoundedPipeReader::spawn);
            let stderr_reader = self.stderr_r.take().map(BoundedPipeReader::spawn);

            let mut wstatus_opt = None;
            if let Some(status_r) = self.status_r.take() {
                let mut buf = [0u8; 4];
                if read_exact_fd(status_r.as_raw_fd(), &mut buf)? == 4 {
                    wstatus_opt = Some(i32::from_ne_bytes(buf));
                }
            }

            if wstatus_opt.is_none() {
                // Subreaper exited unexpectedly without reporting child status — terminate the
                // entire execution domain (including root) and report teardown failure.
                self.domain.terminate_all();
                let _ = waitpid_reap_status(self.subreaper_pid);
                self.keepalive_w.take();
                self.reaped = true;
                let _ = stdout_reader.map(|r| r.collect_bounded(PIPE_DRAIN_TIMEOUT));
                let _ = stderr_reader.map(|r| r.collect_bounded(PIPE_DRAIN_TIMEOUT));
                return Err(HarnessError::Io(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "harness subreaper exited unexpectedly before reporting child exit status",
                )));
            }

            // Terminate any lingering or reparented (`setsid()` / double-fork) descendants
            // still attached to our per-run subreaper before waiting for `S` to exit.
            self.domain.terminate_non_root_descendants();
            let subreaper_status = waitpid_reap_status(self.subreaper_pid);
            self.keepalive_w.take();
            self.reaped = true;

            let stdout = stdout_reader
                .map(|r| r.collect_bounded(PIPE_DRAIN_TIMEOUT))
                .unwrap_or_default();
            let stderr = stderr_reader
                .map(|r| r.collect_bounded(PIPE_DRAIN_TIMEOUT))
                .unwrap_or_default();

            if let Some(sr_status) = subreaper_status {
                if !sr_status.success() {
                    return Err(HarnessError::Io(io::Error::other(format!(
                        "harness subreaper exited abnormally (code={:?}, signal={:?})",
                        sr_status.code(),
                        sr_status.signal()
                    ))));
                }
            }

            let raw = wstatus_opt.expect("checked above");
            let st = ExitStatus::from_raw(raw);
            let (exit_code, signal) = (st.code(), st.signal());

            Ok(ProcessOutput {
                exit_code,
                signal,
                stdout,
                stderr,
            })
        }

        /// Terminates the entire execution domain (`H` + all reparented/cgroup descendants),
        /// reaps the per-run subreaper `S` (guaranteeing zero surviving processes), and
        /// drains any buffered output non-blockingly.
        pub(in super::super) fn terminate_and_wait(&mut self) -> Result<ProcessOutput> {
            if self.reaped {
                return Ok(ProcessOutput {
                    exit_code: None,
                    signal: None,
                    stdout: Vec::new(),
                    stderr: Vec::new(),
                });
            }
            self.domain.terminate_all();
            let _ = waitpid_reap_status(self.subreaper_pid);
            self.keepalive_w.take();
            self.reaped = true;

            let mut wstatus_opt = None;
            if let Some(status_r) = self.status_r.take() {
                let bytes = drain_fd_nonblocking(status_r);
                if bytes.len() >= 4 {
                    wstatus_opt =
                        Some(i32::from_ne_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
                }
            }
            let stdout = self
                .stdout_r
                .take()
                .map(drain_fd_nonblocking)
                .unwrap_or_default();
            let stderr = self
                .stderr_r
                .take()
                .map(drain_fd_nonblocking)
                .unwrap_or_default();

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

    pub(in super::super) fn spawn_parked_at_barrier(
        program: &Path,
        args: &[String],
        env: &[(String, String)],
        workspace: &PreparedWorkspace,
    ) -> Result<ParkedHarness> {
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
                // not call execve().
                close_all_fds_except(&[
                    dev_null_fd,
                    stdout_w_raw,
                    stderr_w_raw,
                    ready_w_raw,
                    barrier_r_raw,
                    status_w_raw,
                    exec_err_w_raw,
                    keepalive_r_raw,
                    ws_fd_raw,
                ]);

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
                // Close EVERY FD except S's own status pipe, keepalive pipe, and signalfd so S
                // holds ZERO folder, stdio, barrier, or concurrent-launch FDs.
                if sigfd_raw >= 0 {
                    close_all_fds_except(&[status_w_raw, keepalive_r_raw, sigfd_raw]);
                } else {
                    close_all_fds_except(&[status_w_raw, keepalive_r_raw]);
                }

                let mut reported_root = false;
                let mut parent_gone = false;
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
                        if !reported_root {
                            libc::close(status_w_raw);
                        }
                        libc::_exit(0);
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
                        let timeout_ms = if parent_gone { 50 } else { -1 };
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
                                if !reported_root && h_pid > 1 {
                                    libc::kill(h_pid, libc::SIGKILL);
                                }
                            }
                        }
                    } else {
                        let mut pfd = libc::pollfd {
                            fd: keepalive_r_raw,
                            events: libc::POLLIN,
                            revents: 0,
                        };
                        let rc = if parent_gone {
                            libc::poll(std::ptr::null_mut(), 0, 25)
                        } else {
                            libc::poll(&mut pfd, 1, 25)
                        };
                        if !parent_gone
                            && rc > 0
                            && (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0
                        {
                            parent_gone = true;
                            libc::close(keepalive_r_raw);
                            if !reported_root && h_pid > 1 {
                                libc::kill(h_pid, libc::SIGKILL);
                            }
                        }
                    }
                }
            }
        }

        // === Parent process ===
        // Drop child-owned ends immediately so EOF propagation works accurately.
        drop(ws_fd);
        drop(dev_null);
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
        let cgroup = LinuxCgroup::try_create_for_pid(harness_pid, &domain_token).map(Arc::new);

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

    unsafe fn close_all_fds_except(keep: &[RawFd]) {
        let mut sorted = [0 as RawFd; 16];
        let mut count = 0usize;
        for &fd in keep {
            if fd >= 0 && count < sorted.len() {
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

        let mut close_range_supported = true;
        let mut next_lo: u32 = 0;
        for &kept in &sorted[..uniq] {
            let kept_u = kept as u32;
            if next_lo < kept_u {
                let rc = libc::syscall(
                    libc::SYS_close_range,
                    next_lo as libc::c_uint,
                    (kept_u - 1) as libc::c_uint,
                    0 as libc::c_uint,
                );
                if rc != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ENOSYS) {
                    close_range_supported = false;
                    break;
                }
            }
            next_lo = kept_u.saturating_add(1);
        }
        if close_range_supported {
            let rc = libc::syscall(
                libc::SYS_close_range,
                next_lo as libc::c_uint,
                u32::MAX as libc::c_uint,
                0 as libc::c_uint,
            );
            if rc == 0 || io::Error::last_os_error().raw_os_error() != Some(libc::ENOSYS) {
                return;
            }
        }

        // Fallback for Linux < 5.9: scan `/proc/self/fd` using async-signal-safe `getdents64`.
        let dir_fd = libc::open(
            c"/proc/self/fd".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        );
        if dir_fd >= 0 {
            let mut buf = [0u8; 4096];
            loop {
                let nread =
                    libc::syscall(libc::SYS_getdents64, dir_fd, buf.as_mut_ptr(), buf.len());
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
                    if let Some(fd) = parse_ascii_fd(&buf[name_start..name_end]) {
                        if fd != dir_fd && !sorted[..uniq].contains(&fd) {
                            libc::close(fd);
                        }
                    }
                    pos += reclen;
                }
            }
            libc::close(dir_fd);
            return;
        }

        let mut lim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        let max_fd = if libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) == 0 {
            (lim.rlim_cur as usize).min(65536) as RawFd
        } else {
            4096
        };
        for fd in 0..max_fd {
            if !sorted[..uniq].contains(&fd) {
                libc::close(fd);
            }
        }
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
        #[cfg(target_os = "macos")]
        domain_pipe_r: Option<OwnedFd>,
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
            #[cfg(target_os = "macos")]
            let (domain_pipe_handles, domain_pipe_r) = {
                let mut handles = Vec::with_capacity(3);
                let pipe_r = self.domain_pipe_r.take();
                if let Some(ref fd) = pipe_r {
                    if let Some(h) = macos_self_pipe_handle(fd.as_raw_fd()) {
                        handles.push(h);
                    }
                }
                if let Some(ref out) = child.stdout {
                    if let Some(h) = macos_self_pipe_handle(out.as_raw_fd()) {
                        handles.push(h);
                    }
                }
                if let Some(ref err) = child.stderr {
                    if let Some(h) = macos_self_pipe_handle(err.as_raw_fd()) {
                        handles.push(h);
                    }
                }
                (handles, pipe_r)
            };
            let domain = ExecutionDomainHandle::new_unix(
                pid,
                #[cfg(target_os = "macos")]
                std::mem::take(&mut self.domain_token),
                #[cfg(target_os = "macos")]
                domain_pipe_handles,
                #[cfg(target_os = "macos")]
                domain_pipe_r,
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

            self.domain.terminate_non_root_descendants();

            let stdout = stdout_reader
                .map(|r| r.collect_bounded(PIPE_DRAIN_TIMEOUT))
                .unwrap_or_default();
            let stderr = stderr_reader
                .map(|r| r.collect_bounded(PIPE_DRAIN_TIMEOUT))
                .unwrap_or_default();
            let status = child.wait()?;
            Ok(ProcessOutput {
                exit_code: status.code(),
                signal: status.signal(),
                stdout,
                stderr,
            })
        }

        pub(in super::super) fn terminate_and_wait(&mut self) -> Result<ProcessOutput> {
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

            self.domain.terminate_all();

            let status = child.wait()?;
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
        #[cfg(target_os = "macos")]
        let (domain_pipe_r, domain_pipe_w) = create_cloexec_pipe()?;

        let (ready_r, ready_w) = create_cloexec_pipe()?;
        let (barrier_r, barrier_w) = create_cloexec_pipe()?;
        let ws_fd = dup_cloexec(workspace.workspace_fd())?;

        #[cfg(target_os = "macos")]
        let mut cmd = {
            let profile =
                super::super::containment::build_macos_seatbelt_profile(workspace, program)?;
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
        #[cfg(target_os = "macos")]
        let domain_pipe_w_raw = domain_pipe_w.as_raw_fd();

        let spawn_thread = std::thread::spawn(move || -> io::Result<Child> {
            let _keep_ready_w = ready_w;
            let _keep_barrier_r = barrier_r;
            let _keep_ws_fd = ws_fd;
            #[cfg(target_os = "macos")]
            let _keep_domain_pipe_w = domain_pipe_w;

            unsafe {
                cmd.pre_exec(move || {
                    if libc::setpgid(0, 0) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    if libc::fchdir(ws_fd_raw) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    // Clear FD_CLOEXEC on the per-run domain pipe write end inside the forked
                    // child ONLY so it is inherited across `execve`, `setsid()`, double-fork,
                    // `chdir("/")`, and SIP binaries for kernel-backed pipe-handle attribution.
                    #[cfg(target_os = "macos")]
                    {
                        let _ = libc::fcntl(domain_pipe_w_raw, libc::F_SETFD, 0);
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
            #[cfg(target_os = "macos")]
            domain_pipe_r: Some(domain_pipe_r),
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
                unsafe {
                    libc::syscall(
                        libc::SYS_pidfd_send_signal,
                        pinned.as_raw_fd(),
                        sig,
                        std::ptr::null::<libc::siginfo_t>(),
                        0,
                    );
                }
            }
            return;
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return;
        }
        if expected_started.is_empty() || linux_pid_matches_started(pid, expected_started) {
            unsafe {
                libc::kill(raw, sig);
            }
        }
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
    std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| parse_linux_stat(&stat))
        .is_some_and(|info| !info.is_zombie && info.started == expected_started)
}

#[cfg(not(target_os = "linux"))]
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
fn macos_pid_has_env_marker(pid: u32, needle: &[u8]) -> bool {
    let Ok(raw_pid) = libc::c_int::try_from(pid) else {
        return false;
    };
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, raw_pid];
    let mut size: libc::size_t = 0;
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
        || size <= 4
    {
        return false;
    }
    let mut buf = vec![0u8; size.min(512 * 1024)];
    let mut actual_size = buf.len();
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            buf.as_mut_ptr().cast(),
            &mut actual_size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
        || actual_size <= 4
    {
        return false;
    }
    buf.truncate(actual_size);
    // After the 4-byte `argc` prefix, `KERN_PROCARGS2` holds NUL-separated exec path, argv, and envp.
    buf[4..].split(|&b| b == 0).any(|entry| entry == needle)
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct MacosProcFileInfo {
    fi_openflags: u32,
    fi_status: u32,
    fi_offset: libc::off_t,
    fi_type: i32,
    fi_guardflags: u32,
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct MacosPipeInfo {
    pipe_stat: libc::vinfo_stat,
    pipe_handle: u64,
    pipe_peerhandle: u64,
    pipe_status: libc::c_int,
    rfu_1: libc::c_int,
}

#[cfg(target_os = "macos")]
#[repr(C)]
struct MacosPipeFdInfo {
    pfi: MacosProcFileInfo,
    pipeinfo: MacosPipeInfo,
}

#[cfg(target_os = "macos")]
const MACOS_PROC_PIDFDPIPEINFO: libc::c_int = 6;

#[cfg(target_os = "macos")]
fn macos_self_pipe_handle(fd: RawFd) -> Option<u64> {
    let self_pid = std::process::id() as libc::c_int;
    let mut info: MacosPipeFdInfo = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::proc_pidfdinfo(
            self_pid,
            fd,
            MACOS_PROC_PIDFDPIPEINFO,
            (&mut info as *mut MacosPipeFdInfo).cast(),
            std::mem::size_of::<MacosPipeFdInfo>() as libc::c_int,
        )
    };
    if rc > 0 && info.pipeinfo.pipe_handle != 0 {
        Some(info.pipeinfo.pipe_handle)
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn macos_pid_holds_domain_pipe(pid: u32, target_handles: &[u64]) -> bool {
    let Ok(raw_pid) = libc::c_int::try_from(pid) else {
        return false;
    };
    let nbytes =
        unsafe { libc::proc_pidinfo(raw_pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    if nbytes <= 0 {
        return false;
    }
    let entry_size = std::mem::size_of::<libc::proc_fdinfo>();
    let count = ((nbytes as usize) / entry_size).min(4096);
    let mut fds = vec![
        libc::proc_fdinfo {
            proc_fd: 0,
            proc_fdtype: 0,
        };
        count + 8
    ];
    let actual_bytes = unsafe {
        libc::proc_pidinfo(
            raw_pid,
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast(),
            (fds.len() * entry_size) as libc::c_int,
        )
    };
    if actual_bytes <= 0 {
        return false;
    }
    let actual_count = (actual_bytes as usize) / entry_size;
    for fd_info in &fds[..actual_count] {
        if fd_info.proc_fdtype != libc::PROX_FDTYPE_PIPE as u32 {
            continue;
        }
        let mut pinfo: MacosPipeFdInfo = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::proc_pidfdinfo(
                raw_pid,
                fd_info.proc_fd,
                MACOS_PROC_PIDFDPIPEINFO,
                (&mut pinfo as *mut MacosPipeFdInfo).cast(),
                std::mem::size_of::<MacosPipeFdInfo>() as libc::c_int,
            )
        };
        if rc > 0
            && pinfo.pipeinfo.pipe_peerhandle != 0
            && target_handles.contains(&pinfo.pipeinfo.pipe_peerhandle)
        {
            return true;
        }
    }
    false
}

fn snapshot_processes() -> Option<BTreeMap<u32, ProcInfo>> {
    #[cfg(target_os = "linux")]
    {
        let mut out = BTreeMap::new();
        for entry in std::fs::read_dir("/proc").ok()? {
            let Ok(entry) = entry else { continue };
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|name| name.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue;
            };
            if let Some(info) = parse_linux_stat(&stat) {
                out.insert(pid, info);
            }
        }
        Some(out)
    }

    #[cfg(not(target_os = "linux"))]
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
                    #[cfg(target_os = "macos")]
                    uid,
                    started,
                    is_zombie: state_s.starts_with('Z'),
                },
            );
        }
        Some(out)
    }
}

#[cfg(target_os = "linux")]
fn parse_linux_stat(stat: &str) -> Option<ProcInfo> {
    let tail = stat.rsplit_once(')')?.1;
    let fields: Vec<&str> = tail.split_whitespace().collect();
    let state = *fields.first()?;
    let is_zombie = state.starts_with(['Z', 'X', 'x']);
    let ppid = fields.get(1)?.parse::<u32>().ok()?;
    let pgid = fields
        .get(2)?
        .parse::<i64>()
        .ok()
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0);
    let started = fields.get(19)?.to_string();
    Some(ProcInfo {
        ppid,
        pgid,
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
}
