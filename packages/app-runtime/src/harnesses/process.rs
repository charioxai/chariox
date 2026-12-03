use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{self, Read};
use std::mem::MaybeUninit;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::containment::PreparedWorkspace;
use super::{HarnessError, Result};

const TERM_GRACE_PERIOD: Duration = Duration::from_millis(500);
const KILL_POLL_INTERVAL: Duration = Duration::from_millis(15);
const MAX_KILL_ROUNDS: usize = 200;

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
    started: String,
    is_zombie: bool,
}

struct ExecutionDomainState {
    root_pid: u32,
    root_started: Option<String>,
    known_members: HashMap<u32, String>,
}

/// Tracks a harness process and its entire execution domain (dedicated process group
/// `pgid == root_pid` plus transitive PPID descendants and previously observed members),
/// verifying start identity before signalling individual positive PIDs.
#[derive(Clone)]
pub(super) struct ExecutionDomainHandle {
    state: Arc<Mutex<ExecutionDomainState>>,
}

impl ExecutionDomainHandle {
    pub(super) fn new(root_pid: u32) -> Self {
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
                root_started,
                known_members,
            })),
        }
    }

    /// Terminates every live process in the execution domain (root + all descendants)
    /// using `SIGTERM` -> grace period -> repeated `SIGKILL` until zero live members remain.
    /// Must be invoked while `root_pid` is still unreaped so `pgid == root_pid` cannot be reused.
    pub(super) fn terminate_all(&self) {
        self.terminate_matching(true, false);
    }

    /// Terminates any lingering non-root descendants after the direct child exits,
    /// while `root_pid` is still unreaped (`WNOWAIT`), preventing orphaned subprocesses
    /// or inherited stdout/stderr pipes from outliving the harness.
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
            // Snapshot unavailable: fall back to direct root PID only when requested and unreaped.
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
        // 1. Seed with root if its start identity matches (or before first capture while unreaped).
        if let Some(root_info) = processes.get(&root_pid) {
            let matches_root = state
                .root_started
                .as_deref()
                .is_none_or(|expected| expected == root_info.started);
            if matches_root {
                domain_pids.insert(root_pid);
            }
        }
        // 2. While root_pid is unreaped, its private process group (pgid == root_pid) is
        //    exclusively owned by this harness domain.
        if !root_reaped {
            for (&pid, info) in &processes {
                if pid > 1 && pid != self_pid && info.pgid == root_pid {
                    domain_pids.insert(pid);
                }
            }
        }
        // 3. Retain any previously observed domain member whose start identity still matches
        //    (covers descendants that called setsid() after we observed them).
        for (&pid, expected_started) in &state.known_members {
            if pid > 1 && pid != self_pid {
                if let Some(info) = processes.get(&pid) {
                    if info.started == *expected_started {
                        domain_pids.insert(pid);
                    }
                }
            }
        }
        // 4. Transitive PPID closure so newly forked descendants (even if they switched pgid)
        //    are included in the domain.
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

/// Child process forked, contained, placed in its own process group, and parked inside
/// `pre_exec` right BEFORE `execve`.
pub(super) struct ParkedHarness {
    pid: u32,
    barrier_w: Option<OwnedFd>,
    spawn_thread: Option<JoinHandle<io::Result<Child>>>,
}

impl ParkedHarness {
    pub(super) fn pid(&self) -> u32 {
        self.pid
    }

    /// Releases the pre-`exec` barrier so the child executes `execve` into the harness binary.
    pub(super) fn release_exec(mut self) -> Result<ManagedHarnessProcess> {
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
        let domain = ExecutionDomainHandle::new(pid);
        Ok(ManagedHarnessProcess {
            pid,
            child: Some(child),
            domain,
        })
    }

    /// Aborts the parked child BEFORE `execve` and waits for the launcher thread to reap it.
    pub(super) fn abort_before_exec(mut self) {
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

/// Running harness child process tracked by exact positive PID and execution domain.
pub(super) struct ManagedHarnessProcess {
    pid: u32,
    child: Option<Child>,
    domain: ExecutionDomainHandle,
}

impl ManagedHarnessProcess {
    pub(super) fn pid(&self) -> u32 {
        self.pid
    }

    pub(super) fn domain(&self) -> ExecutionDomainHandle {
        self.domain.clone()
    }

    /// Waits for the harness process to exit without letting orphaned descendants retaining
    /// stdout/stderr pipes hang teardown, terminates any lingering descendants while the
    /// direct child is still unreaped (`WNOWAIT`), collects output, and reaps the child.
    pub(super) fn wait_output(&mut self) -> Result<ProcessOutput> {
        let Some(mut child) = self.child.take() else {
            return Ok(ProcessOutput {
                exit_code: None,
                signal: None,
                stdout: Vec::new(),
                stderr: Vec::new(),
            });
        };
        let stdout_handle = child.stdout.take().map(spawn_pipe_reader);
        let stderr_handle = child.stderr.take().map(spawn_pipe_reader);

        // Wait until the direct child exits WITHOUT reaping it, keeping `root_pid` and its
        // process group pinned so no PID reuse can happen while we clean up descendants.
        wait_for_root_exit_nowait(child.id() as libc::pid_t)?;

        // Terminate any lingering background descendants (which may still hold stdout/stderr
        // write ends open) before joining the pipe reader threads and reaping `root_pid`.
        self.domain.terminate_non_root_descendants();

        let stdout = join_pipe_reader(stdout_handle);
        let stderr = join_pipe_reader(stderr_handle);
        let status = child.wait()?;
        Ok(ProcessOutput {
            exit_code: status.code(),
            signal: status.signal(),
            stdout,
            stderr,
        })
    }

    /// Terminates the entire execution domain (`SIGTERM` -> grace -> `SIGKILL` loop until
    /// zero live members remain), reaps the direct child immediately without blocking on
    /// inherited output pipes, and drains any already-buffered output non-blockingly.
    pub(super) fn terminate_and_wait(&mut self) -> Result<ProcessOutput> {
        let Some(mut child) = self.child.take() else {
            return Ok(ProcessOutput {
                exit_code: None,
                signal: None,
                stdout: Vec::new(),
                stderr: Vec::new(),
            });
        };
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        self.domain.terminate_all();

        let status = child.wait()?;
        let stdout = stdout_pipe.map(drain_pipe_nonblocking).unwrap_or_default();
        let stderr = stderr_pipe.map(drain_pipe_nonblocking).unwrap_or_default();

        Ok(ProcessOutput {
            exit_code: status.code(),
            signal: status.signal(),
            stdout,
            stderr,
        })
    }
}

/// Forks a contained harness child process in its own process group and parks it at the
/// kernel-held pre-`exec` barrier pipe BEFORE `execve`. Returns only once the child confirms
/// it has entered containment and is parked at the barrier.
pub(super) fn spawn_parked_at_barrier(
    program: &Path,
    args: &[String],
    env: &[(String, String)],
    workspace: &PreparedWorkspace,
) -> Result<ParkedHarness> {
    let (ready_r, ready_w) = create_cloexec_pipe()?;
    let (barrier_r, barrier_w) = create_cloexec_pipe()?;
    let ws_fd = dup_cloexec(workspace.workspace_fd())?;

    #[cfg(target_os = "macos")]
    let mut cmd = {
        let profile = super::containment::build_macos_seatbelt_profile(workspace, program)?;
        let mut c = Command::new(super::containment::SANDBOX_EXEC_PATH);
        c.arg("-p").arg(profile).arg("--").arg(program).args(args);
        c
    };

    #[cfg(target_os = "linux")]
    let linux_plan = super::containment::build_linux_landlock_plan(workspace, program)?;

    #[cfg(target_os = "linux")]
    let mut cmd = {
        let mut c = Command::new(program);
        c.args(args);
        c
    };

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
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
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());

    let ready_w_raw = ready_w.as_raw_fd();
    let barrier_r_raw = barrier_r.as_raw_fd();
    let ws_fd_raw = ws_fd.as_raw_fd();

    let spawn_thread = std::thread::spawn(move || -> io::Result<Child> {
        // Keep OwnedFds alive across `cmd.spawn()` so the forked child inherits valid FDs.
        let _keep_ready_w = ready_w;
        let _keep_barrier_r = barrier_r;
        let _keep_ws_fd = ws_fd;

        unsafe {
            cmd.pre_exec(move || {
                // 0. Place the harness in its own dedicated process group (`pgid == pid`)
                //    so teardown can deterministically shut down its entire descendant tree.
                if libc::setpgid(0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }

                // 1. Bind working directory directly to the verified workspace FD.
                if libc::fchdir(ws_fd_raw) != 0 {
                    return Err(io::Error::last_os_error());
                }

                // 2. Apply Linux Landlock inode-bound containment before signalling ready.
                #[cfg(target_os = "linux")]
                super::containment::apply_linux_landlock_in_pre_exec(&linux_plan, ws_fd_raw)?;

                // 3. Signal parent that child is contained and parked right before execve.
                let pid_bytes = libc::getpid().to_ne_bytes();
                write_all_fd(ready_w_raw, &pid_bytes)?;
                libc::close(ready_w_raw);

                // 4. Block at kernel-held pre-exec barrier until parent sends 'G' (go) or 'A' (abort).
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

    // Wait for child to confirm containment and arrival at the pre-exec barrier.
    let mut pid_buf = [0u8; 4];
    let got = read_exact_fd(ready_r.as_raw_fd(), &mut pid_buf)?;
    drop(ready_r);
    if got != 4 {
        // Child exited or failed containment before reaching barrier; surface spawn error.
        drop(barrier_w);
        let spawn_res = spawn_thread
            .join()
            .map_err(|_| HarnessError::Io(io::Error::other("harness launcher thread panicked")))?;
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
        barrier_w: Some(barrier_w),
        spawn_thread: Some(spawn_thread),
    })
}

fn spawn_pipe_reader<R: Read + Send + 'static>(mut reader: R) -> JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = reader.read_to_end(&mut buf);
        buf
    })
}

fn join_pipe_reader(handle: Option<JoinHandle<Vec<u8>>>) -> Vec<u8> {
    handle.and_then(|h| h.join().ok()).unwrap_or_default()
}

fn drain_pipe_nonblocking<R: Read + AsRawFd>(mut reader: R) -> Vec<u8> {
    let fd = reader.as_raw_fd();
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags >= 0 {
            let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                out.extend_from_slice(&chunk[..n]);
                if out.len() >= 1024 * 1024 {
                    break;
                }
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    out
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
        // Fallback for older Linux kernels without pidfd_open.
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
    let Ok(out) = Command::new("/bin/ps")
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
        let output = Command::new("/bin/ps")
            .args(["-axo", "pid=,ppid=,pgid=,state=,lstart="])
            .output()
            .ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8(output.stdout).ok()?;
        let mut out = BTreeMap::new();
        for line in text.lines() {
            let mut fields = line.split_whitespace();
            let (Some(pid_s), Some(ppid_s), Some(pgid_s), Some(state_s)) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let (Ok(pid), Ok(ppid), Ok(pgid)) = (
                pid_s.parse::<u32>(),
                ppid_s.parse::<u32>(),
                pgid_s.parse::<u32>(),
            ) else {
                continue;
            };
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

fn create_cloexec_pipe() -> Result<(OwnedFd, OwnedFd)> {
    let mut fds = [0 as libc::c_int; 2];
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
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

fn dup_cloexec(fd: RawFd) -> Result<OwnedFd> {
    let raw = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 0) };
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
