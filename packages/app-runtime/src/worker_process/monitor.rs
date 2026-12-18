use super::record::{CONTINUE, UNCONTAINED};
use super::{PreparedWorker, WorkerError, WorkerExit, WorkerLimits};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    mem::MaybeUninit,
    os::{fd::AsRawFd, unix::net::UnixStream},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::SyncSender,
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

pub(super) const RESOURCE_CHECK_INTERVAL: Duration = Duration::from_millis(100);
/// How long a cancelled running worker may take to finish exiting on its own.
const EXIT_GRACE: Duration = Duration::from_millis(250);
/// Fallback poll timeout when neither periodic checks nor a Linux pidfd apply.
const IDLE_FALLBACK_POLL_MS: libc::c_int = 1_000;

#[cfg(target_os = "linux")]
fn open_pidfd(pid: libc::pid_t) -> Option<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    if pid <= 1 {
        return None;
    }
    // SAFETY: `pidfd_open(pid, 0)` returns a close-on-exec fd (Linux >= 5.3) or -1.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0 as libc::c_uint) };
    if fd < 0 {
        return None;
    }
    // SAFETY: `fd` is a newly created descriptor owned exclusively by this caller.
    Some(unsafe { std::os::fd::OwnedFd::from_raw_fd(fd as libc::c_int) })
}

/// Owns both waitpid authority and reservations, including while unwinding.
pub(super) struct Child {
    pid: libc::pid_t,
    prepared: Arc<Mutex<PreparedWorker>>,
    reaped: bool,
    lost_wait_authority: bool,
    #[cfg(target_os = "linux")]
    exit_fd: Option<std::os::fd::OwnedFd>,
    #[cfg(target_os = "macos")]
    resources: Option<super::worker_platform::MacResourceMonitor>,
}
impl Child {
    pub fn new(pid: libc::pid_t, prepared: Arc<Mutex<PreparedWorker>>) -> Self {
        Self {
            pid,
            prepared,
            reaped: false,
            lost_wait_authority: false,
            #[cfg(target_os = "linux")]
            exit_fd: open_pidfd(pid),
            #[cfg(target_os = "macos")]
            resources: None,
        }
    }
    fn exit_fd(&self) -> Option<libc::c_int> {
        #[cfg(target_os = "linux")]
        {
            self.exit_fd.as_ref().map(AsRawFd::as_raw_fd)
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }
    fn needs_periodic_check(&self) -> bool {
        #[cfg(target_os = "macos")]
        if self.resources.is_some() {
            return true;
        }
        self.prepared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .domain
            .needs_periodic_check()
    }
    fn verify_resources(&mut self) -> Result<(), WorkerError> {
        self.prepared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .domain
            .verify_before_continue(self.pid)?;
        #[cfg(target_os = "macos")]
        {
            self.resources = Some(super::worker_platform::MacResourceMonitor::attach(
                self.pid,
                Instant::now(),
            )?);
        }
        Ok(())
    }
    fn check_resources(&mut self, now: Instant) -> Result<(), WorkerError> {
        self.prepared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .domain
            .check_running(self.pid, now)?;
        #[cfg(target_os = "macos")]
        self.resources
            .as_mut()
            .ok_or(WorkerError::ResourceTelemetry)?
            .check_running(self.pid, Instant::now())?;
        Ok(())
    }
    fn resource_failure(&mut self, error: WorkerError, running: bool) -> Option<WorkerError> {
        if error != WorkerError::ResourceTelemetry {
            return Some(error);
        }
        // A child can finish between waitid and the bounded sampling syscalls.
        // Preserve ordinary exit, and never signal a PID reaped by another owner.
        match self.exited() {
            Ok(true) => (!running).then_some(WorkerError::EarlyExit),
            Ok(false) => Some(error),
            Err(wait_error) if wait_error.kind() == io::ErrorKind::Interrupted => Some(error),
            Err(wait_error) => {
                if wait_error.raw_os_error() == Some(libc::ECHILD) {
                    self.lost_wait_authority = true;
                }
                Some(WorkerError::Io)
            }
        }
    }
    fn exit_failure(&mut self) -> Option<WorkerError> {
        self.prepared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .domain
            .exit_failure()
    }
    /// A hard limit the domain recorded, for a worker that ended between
    /// checks. A kernel-enforced limit (a Linux cgroup OOM kill) makes the
    /// exit look ordinary; only these two limits are named.
    fn limit_failure(&mut self) -> Option<WorkerError> {
        let result = self
            .prepared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .domain
            .check_running(self.pid, Instant::now());
        match result {
            Err(error @ (WorkerError::MemoryLimit | WorkerError::ThreadLimit)) => Some(error),
            _ => None,
        }
    }
    fn exited(&self) -> io::Result<bool> {
        let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                self.pid as libc::id_t,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result == 0 {
            Ok(unsafe { info.assume_init().si_pid() } != 0)
        } else {
            Err(io::Error::last_os_error())
        }
    }
    fn reap(&mut self) -> io::Result<i32> {
        // The unreaped direct child still owns this PID/PGID, avoiding PID reuse
        // races. Domain termination also reaches bubblewrap's nested session.
        // A panicking check may poison the preparation. Cleanup still owns the
        // child and must run; domain cleanup methods are required nonpanicking.
        let mut prepared = self
            .prepared
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        prepared.domain.terminate(self.pid);
        if !self.lost_wait_authority {
            unsafe {
                libc::kill(-self.pid, libc::SIGKILL);
                libc::kill(self.pid, libc::SIGKILL);
            }
        }
        let mut status = 0;
        let result = loop {
            let result = unsafe { libc::waitpid(self.pid, &mut status, 0) };
            if result == self.pid {
                break Ok(status);
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::Interrupted {
                break Err(error);
            }
        };
        // The platform implementation cannot release the aggregate reservation
        // until all owned descendants are gone, even if direct wait failed.
        prepared.domain.reap_domain_blocking();
        self.reaped = true;
        result
    }
}
impl Drop for Child {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.reap();
        }
    }
}

struct Logs {
    tails: [VecDeque<u8>; 2],
    closed: [bool; 2],
    second: Instant,
    bytes: usize,
}
impl Logs {
    fn drain(
        &mut self,
        stream: &mut UnixStream,
        index: usize,
        limits: WorkerLimits,
    ) -> Result<(), WorkerError> {
        if self.second.elapsed() >= Duration::from_secs(1) {
            self.second = Instant::now();
            self.bytes = 0;
        }
        let mut buffer = [0; 8192];
        // Bound work per poll so a continuously writable log never starves
        // startup deadlines/cancellation, even below its rate allowance.
        for _ in 0..4 {
            match stream.read(&mut buffer) {
                Ok(0) => {
                    self.closed[index] = true;
                    break;
                }
                Ok(count) => {
                    self.bytes += count;
                    for byte in &buffer[..count] {
                        if self.tails[index].len() == limits.log_tail_bytes {
                            self.tails[index].pop_front();
                        }
                        self.tails[index].push_back(*byte);
                    }
                    if self.bytes > limits.log_bytes_per_second {
                        return Err(WorkerError::LogLimit);
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(WorkerError::Io),
            }
        }
        Ok(())
    }
}

/// A worker that exits before ready may have refused containment first; its
/// refusal can still be unread when the exit is observed.
fn early_exit(control: &mut UnixStream, reply: &mut Vec<u8>) -> WorkerError {
    let mut buffer = [0; UNCONTAINED.len()];
    while reply.len() < UNCONTAINED.len() && UNCONTAINED.starts_with(reply) {
        match control.read(&mut buffer[..UNCONTAINED.len() - reply.len()]) {
            Ok(0) => break,
            Ok(count) => reply.extend_from_slice(&buffer[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    if reply.as_slice() == UNCONTAINED {
        WorkerError::Containment
    } else {
        WorkerError::EarlyExit
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn run(
    mut child: Child,
    mut control: UnixStream,
    mut stdout: UnixStream,
    mut stderr: UnixStream,
    wake: UnixStream,
    cancelled: Arc<AtomicBool>,
    record: Vec<u8>,
    ready: Vec<u8>,
    limits: WorkerLimits,
    deadline: Instant,
    started: SyncSender<Result<(), WorkerError>>,
    ending: tokio::sync::watch::Sender<Option<Option<WorkerError>>>,
) -> WorkerExit {
    let mut logs = Logs {
        tails: Default::default(),
        closed: [false; 2],
        second: Instant::now(),
        bytes: 0,
    };
    let mut record_sent = 0;
    let mut reply = Vec::with_capacity(ready.len() + 1);
    let mut verified = false;
    let mut continued = 0;
    let mut running = false;
    let mut next_resource_check = Instant::now();
    let failure = loop {
        if cancelled.load(Ordering::Acquire) {
            // A worker exiting on its own closes its connection first, which
            // cancels it here: give it a moment to finish that exit.
            let grace = Instant::now() + EXIT_GRACE;
            let mut exited = false;
            while running && Instant::now() < grace {
                if matches!(child.exited(), Ok(true)) {
                    exited = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            // A domain kill (Linux: at the memory limit) also closes the
            // connection and so cancels the worker here: keep its cause.
            break exited
                .then(|| child.exit_failure())
                .flatten()
                .or(Some(WorkerError::Cancelled));
        }
        if !running && Instant::now() >= deadline {
            break Some(WorkerError::StartupTimeout);
        }
        if let Err(error) = logs
            .drain(&mut stdout, 0, limits)
            .and_then(|_| logs.drain(&mut stderr, 1, limits))
        {
            break Some(error);
        }
        match child.exited() {
            Ok(true) => {
                break if running {
                    child.exit_failure()
                } else {
                    Some(early_exit(&mut control, &mut reply))
                }
            }
            Ok(false) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                // Another kernel component must never reap this owner's PID.
                // If that contract is violated, do not signal a recycled PID;
                // the separately owned resource domain still cleans its tree.
                if error.raw_os_error() == Some(libc::ECHILD) {
                    child.lost_wait_authority = true;
                }
                break Some(WorkerError::Io);
            }
        }
        let periodic_check = running && child.needs_periodic_check();
        if periodic_check && Instant::now() >= next_resource_check {
            if let Err(error) = child.check_resources(Instant::now()) {
                break child.resource_failure(error, true);
            }
            next_resource_check = Instant::now() + RESOURCE_CHECK_INTERVAL;
        }
        if !running {
            if let Err(error) = write_some(&mut control, &record, &mut record_sent) {
                break Some(match error {
                    WorkerError::EarlyExit => early_exit(&mut control, &mut reply),
                    error => error,
                });
            }
            if record_sent == record.len() && reply.len() < ready.len() {
                let mut buffer = [0; 512];
                let capacity = (ready.len() + 1 - reply.len()).min(buffer.len());
                match control.read(&mut buffer[..capacity]) {
                    Ok(0) => break Some(WorkerError::EarlyExit),
                    Ok(count) => {
                        reply.extend_from_slice(&buffer[..count]);
                        if reply.as_slice() == UNCONTAINED {
                            break Some(WorkerError::Containment);
                        }
                        if !ready.starts_with(&reply) && !UNCONTAINED.starts_with(&reply) {
                            break Some(WorkerError::Identity);
                        }
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                        ) => {}
                    Err(error)
                        if matches!(
                            error.kind(),
                            io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
                        ) =>
                    {
                        break Some(WorkerError::EarlyExit)
                    }
                    Err(_) => break Some(WorkerError::Io),
                }
            }
            if reply == ready {
                if !verified {
                    if let Err(error) = child.verify_resources() {
                        break child.resource_failure(error, false);
                    }
                    verified = true;
                }
                if cancelled.load(Ordering::Acquire) {
                    break Some(WorkerError::Cancelled);
                }
                if Instant::now() >= deadline {
                    break Some(WorkerError::StartupTimeout);
                }
                if let Err(error) = write_some(&mut control, CONTINUE, &mut continued) {
                    break Some(error);
                }
                if continued == CONTINUE.len() {
                    running = true;
                    next_resource_check = Instant::now() + RESOURCE_CHECK_INTERVAL;
                    let _ = control.shutdown(std::net::Shutdown::Both);
                    if started.send(Ok(())).is_err() {
                        break Some(WorkerError::Cancelled);
                    }
                }
            }
        }
        let control_events = if running {
            0
        } else if record_sent < record.len() || verified {
            libc::POLLOUT
        } else {
            libc::POLLIN
        };
        let periodic_check = running && child.needs_periodic_check();
        let exit_fd = if running {
            child.exit_fd().unwrap_or(-1)
        } else {
            -1
        };
        let mut poll = [
            libc::pollfd {
                fd: wake.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if logs.closed[0] {
                    -1
                } else {
                    stdout.as_raw_fd()
                },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if logs.closed[1] {
                    -1
                } else {
                    stderr.as_raw_fd()
                },
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: if running { -1 } else { control.as_raw_fd() },
                events: control_events,
                revents: 0,
            },
            libc::pollfd {
                fd: exit_fd,
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        let timeout_ms: libc::c_int = if !running {
            25
        } else if periodic_check {
            next_resource_check
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, RESOURCE_CHECK_INTERVAL.as_millis()) as libc::c_int
        } else if exit_fd >= 0 {
            -1
        } else {
            IDLE_FALLBACK_POLL_MS
        };
        let result =
            unsafe { libc::poll(poll.as_mut_ptr(), poll.len() as libc::nfds_t, timeout_ms) };
        if result < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            break Some(WorkerError::Io);
        }
    };
    if !running {
        let _ = started.send(Err(failure.unwrap_or(WorkerError::EarlyExit)));
    }
    // A running worker that ended on its own (or whose exit closed its
    // connection first) may have been killed by a limit the OS enforces
    // between checks; ask the domain before its reap.
    let failure = match failure {
        None | Some(WorkerError::Cancelled) if running => child.limit_failure().or(failure),
        other => other,
    };
    // Before the kill closes the SDK channel, so a call that loses it can
    // name this cause.
    ending.send_replace(Some(failure));
    let status = child.reap();
    // One bounded final drain retains termination diagnostics without waiting
    // on a descendant that holds stdout open.
    let _ = logs.drain(&mut stdout, 0, limits);
    let _ = logs.drain(&mut stderr, 1, limits);
    let (code, signal) = status
        .as_ref()
        .map(|status| {
            (
                libc::WIFEXITED(*status).then(|| libc::WEXITSTATUS(*status)),
                libc::WIFSIGNALED(*status).then(|| libc::WTERMSIG(*status)),
            )
        })
        .unwrap_or_default();
    // Termination is by signal. A running worker that exited with a status
    // before the cancellation reached it (an uncaught exception, say) exited
    // on its own; it was not cancelled.
    let failure = match failure {
        Some(WorkerError::Cancelled) if running && code.is_some() => None,
        other => other,
    };
    WorkerExit {
        code,
        signal,
        failure: failure.or_else(|| status.err().map(|_| WorkerError::Io)),
        stdout_tail: logs.tails[0].iter().copied().collect(),
        stderr_tail: logs.tails[1].iter().copied().collect(),
    }
}

fn write_some(
    stream: &mut UnixStream,
    bytes: &[u8],
    offset: &mut usize,
) -> Result<(), WorkerError> {
    if *offset == bytes.len() {
        return Ok(());
    }
    match stream.write(&bytes[*offset..]) {
        Ok(0) => Err(WorkerError::Io),
        Ok(count) => {
            *offset += count;
            Ok(())
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(())
        }
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
            ) =>
        {
            Err(WorkerError::EarlyExit)
        }
        Err(_) => Err(WorkerError::Io),
    }
}
