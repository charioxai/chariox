use crate::runtime::bounded_process::BoundedChildExt as _;
use std::collections::BTreeMap;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::Value;

use super::handover::{wake_pair, LineReader};
use crate::error::DaemonError;

pub struct ClaudeOwnedChild {
    child: ClaudeChild,
    /// Holds the child and everything it started, in any session or group.
    /// None only for a child the previous program started outside a run.
    run: Option<crate::runtime::process_resources::Run>,
}

impl ClaudeOwnedChild {
    pub fn new(
        child: ClaudeChild,
        run: Option<crate::runtime::process_resources::Run>,
    ) -> Self {
        Self { child, run }
    }

    /// `whole_run`: a Stop ends the run with every job the agent detached. A
    /// restart ends Claude and what still descends from it; the jobs it
    /// detached stay in the run, which the released watch holds. The run's
    /// record chooses the members once and waits for exactly those, and says
    /// when Claude may be reaped: a retry never starts from Claude's PID.
    fn poll_stop(&mut self, whole_run: bool) -> std::io::Result<bool> {
        use crate::runtime::process_resources::{EndKind, EndPoll};
        let Some(run) = &self.run else {
            if self.child.try_wait()?.is_none() {
                self.child.kill_and_wait();
            }
            return Ok(self.child.try_wait()?.is_some());
        };
        run.request_end(match whole_run {
            true => EndKind::Whole,
            false => EndKind::Selective {
                leader: self.child.id(),
            },
        });
        let ended = run.poll_end() == EndPoll::Ended;
        if !run.may_reap() {
            return Ok(false);
        }
        if ended && self.child.try_wait()?.is_none() {
            // Its run's end is over, so Claude itself was outside it: still
            // this program's unreaped child, it is ended by its PID.
            self.child.kill_and_wait();
        }
        let reaped = self.child.try_wait()?.is_some();
        if ended && reaped && !whole_run {
            // A selective stop kept detached jobs alive in the released watch;
            // later retirement on drop must not end that whole run.
            self.run = None;
        }
        Ok(ended && reaped)
    }
}

impl ClaudeOwnedChild {
    /// Claude's exit, reaped only once its run's record allows
    /// (`Run::may_reap`): until then the unreaped process is the witness for
    /// its group and session (macOS), whose members are noted first.
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        let Some(run) = &self.run else {
            return self.child.try_wait();
        };
        let observed = self.child.observe()?;
        #[cfg(test)]
        tests::after_observation(self.child.id());
        match observed {
            ChildExit::Reaped(status) => Ok(Some(status)),
            // Running when observed: one exiting since then is reaped only
            // by a later call, which asks the record first.
            ChildExit::Running => Ok(None),
            ChildExit::Exited if run.may_reap() => self.child.try_wait(),
            ChildExit::Exited => Ok(None),
        }
    }
}

/// Claude's process as observed without reaping it.
enum ChildExit {
    Running,
    /// Exited and still unreaped.
    Exited,
    /// Reaped already, with the status kept then.
    Reaped(ExitStatus),
}

/// Whether this program's unreaped child `pid` exited, observed without
/// reaping it. A child that is not this program's to wait for (ECHILD) is an
/// error, never an exit.
fn exited_unreaped(pid: u32) -> std::io::Result<bool> {
    // SAFETY: siginfo_t is plain data the kernel fills.
    let mut info = unsafe { std::mem::zeroed::<libc::siginfo_t>() };
    // SAFETY: one child by its PID, observed with WNOWAIT so it stays unreaped.
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            pid as libc::id_t,
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if result == 0 {
        return Ok(info.si_signo != 0);
    }
    Err(std::io::Error::last_os_error())
}

struct ClaudeProcessOwnership {
    current: Arc<Mutex<ClaudeOwnedChild>>,
    abort_child: Option<Arc<Mutex<ClaudeOwnedChild>>>,
    prompt_abort_context: Option<String>,
    retiring: bool,
    #[cfg(any(test, feature = "test-support"))]
    cleanup_pending: Arc<std::sync::atomic::AtomicBool>,
    #[cfg(any(test, feature = "test-support"))]
    poll_lease_gate: Option<Arc<ClaudePollLeaseGate>>,
}

/// Physical ownership remains reachable while an actor leases its I/O state.
#[derive(Clone)]
pub struct ClaudeRuntimeProcess(Arc<Mutex<ClaudeProcessOwnership>>);

#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub struct ClaudePollLeaseGate {
    pub entered: std::sync::atomic::AtomicBool,
    pub released: std::sync::atomic::AtomicBool,
}

impl ClaudeRuntimeProcess {
    pub fn new(child: ClaudeOwnedChild) -> Self {
        Self(Arc::new(Mutex::new(ClaudeProcessOwnership {
            current: Arc::new(Mutex::new(child)),
            abort_child: None,
            prompt_abort_context: None,
            retiring: false,
            #[cfg(any(test, feature = "test-support"))]
            cleanup_pending: Arc::default(),
            #[cfg(any(test, feature = "test-support"))]
            poll_lease_gate: None,
        })))
    }

    fn current(&self) -> Arc<Mutex<ClaudeOwnedChild>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .current
            .clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn defer_cleanup_for_test(&self) -> Arc<std::sync::atomic::AtomicBool> {
        let flag = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cleanup_pending
            .clone();
        flag.store(true, std::sync::atomic::Ordering::Release);
        flag
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_poll_lease_for_test(&self) -> Arc<ClaudePollLeaseGate> {
        let gate = Arc::new(ClaudePollLeaseGate::default());
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .poll_lease_gate = Some(gate.clone());
        gate
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn poll_lease_gate_for_test(&self) -> Option<Arc<ClaudePollLeaseGate>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .poll_lease_gate
            .clone()
    }

    /// The current child's run fails its next `times` freezes.
    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub fn freezes_fail_for_test(&self, times: usize) {
        if let Some(run) = &self
            .current()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .run
        {
            run.freezes_fail_for_test(times);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn retiring_for_test(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retiring
    }

    pub fn id(&self) -> u32 {
        self.current()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .child
            .id()
    }

    pub fn try_wait(&self) -> std::io::Result<Option<std::process::ExitStatus>> {
        let child = self.current();
        let mut child = child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        child.try_wait()
    }

    pub fn capture_prompt_abort(&self) -> std::io::Result<()> {
        let mut ownership = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if ownership.abort_child.is_none() {
            ownership.abort_child = Some(ownership.current.clone());
        }
        Ok(())
    }

    pub fn set_prompt_abort_context(&self, prompt_id: Option<&str>) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .prompt_abort_context = prompt_id.map(str::to_string);
    }

    /// A capture for this already-admitted prompt must survive its late write.
    pub fn clear_previous_prompt_abort_context(&self, prompt_id: &str) -> bool {
        let mut ownership = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if ownership.prompt_abort_context.as_deref() == Some(prompt_id) {
            return false;
        }
        ownership.prompt_abort_context = None;
        true
    }

    pub fn prompt_abort_context(&self) -> Option<String> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .prompt_abort_context
            .clone()
    }

    /// A successful restart already settled its old child. A forced retirement
    /// also closes the current child and prevents a late actor from replacing it.
    pub fn settle_prompt_abort(&self, force_retirement: bool) -> std::io::Result<bool> {
        let mut ownership = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let child = ownership
            .abort_child
            .clone()
            .unwrap_or_else(|| ownership.current.clone());
        ownership.abort_child = Some(child.clone());
        ownership.retiring |= force_retirement || Arc::ptr_eq(&child, &ownership.current);
        #[cfg(any(test, feature = "test-support"))]
        if ownership
            .cleanup_pending
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "owned child cleanup held by test",
            ));
        }
        let mut stopped = child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .poll_stop(true)?;
        if ownership.retiring && !Arc::ptr_eq(&child, &ownership.current) {
            stopped &= ownership
                .current
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .poll_stop(true)?;
        }
        if !stopped {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "the owned Claude child or its descendants have not exited; ownership retained for retry",
            ));
        }
        ownership.abort_child = None;
        Ok(ownership.retiring)
    }

    pub fn replace_with<T>(
        &self,
        spawn: impl FnOnce() -> Result<(ClaudeOwnedChild, T), DaemonError>,
    ) -> Result<T, DaemonError> {
        // Admission and retirement share this lock: a cancelled leased actor
        // cannot start another child after cancellation releases the turn.
        let mut ownership = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if ownership.retiring {
            return Err(DaemonError::LocalTransport {
                operation: "claude_replace_retired_process",
                message: "the Claude provider process was retired".into(),
            });
        }
        let (child, result) = spawn()?;
        ownership.current = Arc::new(Mutex::new(child));
        Ok(result)
    }

    fn stop_until_exited(&self, retire: bool) {
        let mut reported = false;
        loop {
            let result = if retire {
                self.settle_prompt_abort(true).map(|_| true)
            } else {
                self.current()
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .poll_stop(false)
            };
            match result {
                Ok(true) => return,
                Err(error) if !reported => {
                    crate::logging::warn_with_fields(
                        "daemon.provider",
                        "Claude process cleanup is pending",
                        serde_json::json!({"pid": self.id(), "error": error.to_string()}),
                    );
                    reported = true;
                }
                _ => {}
            }
            thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    pub fn stop(&self) {
        self.stop_until_exited(false);
    }

    pub fn begin_retirement(&self) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retiring = true;
    }

    pub fn retire(&self) {
        self.stop_until_exited(true);
    }
}

pub enum ClaudeRuntimeMessage {
    Stdout(Value),
    StdoutParseError(String),
    Stderr(String),
}

#[cfg(any(test, feature = "test-support"))]
type SpawnPause = (mpsc::Sender<()>, Receiver<()>);
#[cfg(any(test, feature = "test-support"))]
static PAUSE_AFTER_SPAWN: Mutex<Option<SpawnPause>> = Mutex::new(None);

/// The next Claude child stops right after its OS spawn and record, before its
/// setup, says so, and goes on when released. Only for a test run in a process
/// of its own: every spawn of the process consults it.
#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
pub fn pause_next_spawn_after_start_for_test() -> (Receiver<()>, mpsc::Sender<()>) {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    *PAUSE_AFTER_SPAWN.lock().unwrap() = Some((entered_tx, release_rx));
    (entered_rx, release_tx)
}

#[cfg(any(test, feature = "test-support"))]
fn pause_after_spawn_for_test() {
    let pause = PAUSE_AFTER_SPAWN.lock().unwrap().take();
    if let Some((entered, release)) = pause {
        let _ = entered.send(());
        let _ = release.recv();
    }
}

#[cfg(target_os = "linux")]
const CLAUDE_MIMALLOC_PURGE_DELAY_ENV: &str = "MIMALLOC_PURGE_DELAY";
#[cfg(target_os = "linux")]
const CLAUDE_IDLE_MIMALLOC_PURGE_DELAY: &str = "-1";

/// Disables mimalloc's 10 Hz background `mi-scavenger` purge thread in idle
/// Claude CLI processes on Linux unless the owner explicitly configured or
/// cleared `MIMALLOC_PURGE_DELAY`.
#[cfg(target_os = "linux")]
fn apply_claude_idle_allocator_env(
    command: &mut std::process::Command,
    inherited_purge_delay: Option<&std::ffi::OsStr>,
    env_remove: &[String],
) {
    let explicitly_configured = command
        .get_envs()
        .any(|(name, value)| name == CLAUDE_MIMALLOC_PURGE_DELAY_ENV && value.is_some());
    let explicitly_removed = env_remove
        .iter()
        .any(|name| name == CLAUDE_MIMALLOC_PURGE_DELAY_ENV);
    let inherited_non_empty = inherited_purge_delay.is_some_and(|value| !value.is_empty());
    if !explicitly_configured && !explicitly_removed && !inherited_non_empty {
        command.env(
            CLAUDE_MIMALLOC_PURGE_DELAY_ENV,
            CLAUDE_IDLE_MIMALLOC_PURGE_DELAY,
        );
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "Preserve the existing spawn_claude_child operation signature and explicit context arguments"
)]
pub fn spawn_claude_child(
    provider_run_id: &str,
    resource_unit: &str,
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    provider_credential_env: &crate::provider::ProviderCredentialEnvironment,
    env_remove: &[String],
    working_directory: Option<&PathBuf>,
    operation: &'static str,
    output_notifier: &crate::provider::output_ready::ProviderEventNotifier,
) -> Result<
    (
        ClaudeOwnedChild,
        ChildStdin,
        ClaudeOutput,
        crate::runtime::process_resources::ProcessDomain,
    ),
    DaemonError,
> {
    let prepared =
        crate::runtime::process_resources::PreparedDomain::new(resource_unit).map_err(|error| {
            DaemonError::LocalTransport {
                operation,
                message: error.to_string(),
            }
        })?;
    let run = prepared
        .run()
        .map_err(|error| DaemonError::LocalTransport {
            operation,
            message: error.to_string(),
        })?;
    #[cfg(unix)]
    let inner_program = program;
    let (program, args) = prepared.command(program.to_string(), args.to_vec());
    let mut command = crate::process_spawn::command(program);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, _) in std::env::vars() {
        if crate::secret::secret_like_env_name(&name) {
            command.env_remove(name);
        }
    }
    for name in env_remove {
        command.env_remove(name);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    for (name, value) in provider_credential_env.iter() {
        command.env(name, value);
    }
    #[cfg(target_os = "linux")]
    apply_claude_idle_allocator_env(
        &mut command,
        std::env::var_os(CLAUDE_MIMALLOC_PURGE_DELAY_ENV).as_deref(),
        env_remove,
    );
    crate::provider::process_owner::stamp(&mut command);
    // Row 554: what the agent's tools leave running is attributable to this run, wherever it is
    // reparented to. Run ids repeat from kernel to kernel: the owner marker above tells them apart.
    command.env("CHARIOX_PROVIDER_RUN_ID", provider_run_id);
    if let Some(working_directory) = working_directory {
        command.current_dir(working_directory);
    }

    #[cfg(unix)]
    {
        let path = match command.get_envs().find(|(name, _)| *name == "PATH") {
            Some((_, value)) => value.map(std::ffi::OsStr::to_os_string),
            None => std::env::var_os("PATH"),
        };
        crate::runtime::process_resources::validate_executable(inner_program, command.get_current_dir(), path.as_deref())
            .map_err(|_| DaemonError::LocalTransport {
                operation,
                message: "Claude Code executable is missing or not executable; reinstall Claude Code and retry".into(),
            })?;
    }

    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // The child joins its run before it execs: whatever it starts is inside.
    let mut child = crate::process_spawn::spawn_command(command, &run).map_err(|error| {
        DaemonError::LocalTransport {
            operation,
            message: format!("failed to start Claude Code for `{provider_run_id}`: {error}"),
        }
    })?;
    crate::logging::info_with_fields(
        "daemon.provider.claude_process",
        "Claude process spawned",
        serde_json::json!({
            "provider_run_id": provider_run_id,
            "claude_pid": child.id(),
            "operation": operation,
        }),
    );
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let mut child = ClaudeOwnedChild::new(ClaudeChild::started(child), Some(run));
    #[cfg(any(test, feature = "test-support"))]
    pause_after_spawn_for_test();
    let resources = match prepared.start(child.child.id()) {
        Ok(resources) => resources,
        Err(error) => {
            child.child.kill_and_wait();
            return Err(DaemonError::LocalTransport {
                operation,
                message: error.to_string(),
            });
        }
    };
    resources.bind_key(provider_run_id);
    let stdin = stdin.ok_or_else(|| DaemonError::LocalTransport {
        operation,
        message: "Claude Code did not expose stdin".to_string(),
    })?;
    let stdout = stdout.ok_or_else(|| DaemonError::LocalTransport {
        operation,
        message: "Claude Code did not expose stdout".to_string(),
    })?;
    let stderr = stderr.ok_or_else(|| DaemonError::LocalTransport {
        operation,
        message: "Claude Code did not expose stderr".to_string(),
    })?;
    let output = child
        .child
        .start_output(
            stdout.into(),
            Vec::new(),
            stderr.into(),
            Vec::new(),
            false,
            output_notifier,
        )
        .map_err(|error| DaemonError::LocalTransport {
            operation,
            message: format!(
                "failed to set up Claude Code output for `{provider_run_id}`: {error}"
            ),
        })?;

    Ok((child, stdin, output, resources))
}

/// The Claude Code process: started by this kernel program, or started by the
/// previous one and inherited across a hot reload (still this process's child).
pub enum ClaudeChild {
    Started {
        child: Child,
        /// Kept once reaped: the PID may name another process after that.
        status: Option<ExitStatus>,
    },
    Adopted {
        pid: u32,
        status: Option<ExitStatus>,
    },
}

impl ClaudeChild {
    pub fn started(child: Child) -> Self {
        Self::Started {
            child,
            status: None,
        }
    }

    pub fn id(&self) -> u32 {
        match self {
            Self::Started { child, .. } => child.id(),
            Self::Adopted { pid, .. } => *pid,
        }
    }

    pub fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        match self {
            Self::Started { child, status } => {
                if status.is_none() {
                    *status = child.try_wait()?;
                }
                Ok(*status)
            }
            Self::Adopted { pid, status } => {
                if status.is_none() {
                    *status = reap(*pid, libc::WNOHANG)?;
                }
                Ok(*status)
            }
        }
    }

    /// The child's state, never reaping it.
    fn observe(&self) -> std::io::Result<ChildExit> {
        let (Self::Started { status, .. } | Self::Adopted { status, .. }) = self;
        if let Some(status) = status {
            return Ok(ChildExit::Reaped(*status));
        }
        Ok(match exited_unreaped(self.id())? {
            true => ChildExit::Exited,
            false => ChildExit::Running,
        })
    }

    pub fn start_output(
        &mut self,
        stdout: OwnedFd,
        stdout_unread: Vec<u8>,
        stderr: OwnedFd,
        stderr_unread: Vec<u8>,
        held: bool,
        output_notifier: &crate::provider::output_ready::ProviderEventNotifier,
    ) -> std::io::Result<ClaudeOutput> {
        ClaudeOutput::start(
            stdout,
            stdout_unread,
            stderr,
            stderr_unread,
            held,
            output_notifier,
        )
        .inspect_err(|_| stop_child(self))
    }

    fn kill_and_wait(&mut self) {
        match self {
            Self::Started { child, status } => {
                let _ = child.kill();
                *status = child.bounded_wait().ok();
            }
            Self::Adopted { pid, status } => {
                unsafe { libc::kill(*pid as libc::pid_t, libc::SIGKILL) };
                *status = reap(*pid, 0).ok().flatten();
            }
        }
    }
}

fn reap(pid: u32, options: libc::c_int) -> std::io::Result<Option<ExitStatus>> {
    use std::os::unix::process::ExitStatusExt;
    let mut raw = 0;
    loop {
        match unsafe { libc::waitpid(pid as libc::pid_t, &mut raw, options) } {
            0 => return Ok(None),
            reaped if reaped > 0 => return Ok(Some(ExitStatus::from_raw(raw))),
            _ => {
                let error = std::io::Error::last_os_error();
                if error.kind() != std::io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
        }
    }
}

/// Claude Code's stdout and stderr, read line by line into one channel.
pub struct ClaudeOutput {
    pub receiver: Receiver<ClaudeRuntimeMessage>,
    pub stdout: LineReader,
    pub stderr: LineReader,
}

impl ClaudeOutput {
    #[cfg(any(test, feature = "test-support"))]
    pub fn detached() -> Self {
        let null = || OwnedFd::from(std::fs::File::open("/dev/null").expect("open /dev/null"));
        Self::start(
            null(),
            Vec::new(),
            null(),
            Vec::new(),
            false,
            &Default::default(),
        )
        .expect("detached Claude output")
    }

    pub fn start(
        stdout: OwnedFd,
        stdout_unread: Vec<u8>,
        stderr: OwnedFd,
        stderr_unread: Vec<u8>,
        held: bool,
        output_notifier: &crate::provider::output_ready::ProviderEventNotifier,
    ) -> std::io::Result<Self> {
        // Reserve both pairs before either thread can read bytes or outlive
        // a failed setup. Partial reservations close automatically on error.
        let stdout_wake = wake_pair()?;
        let stderr_wake = wake_pair()?;
        let (tx, receiver) = mpsc::channel();
        let stdout = {
            let tx = tx.clone();
            let output_notifier = output_notifier.clone();
            LineReader::start(stdout, stdout_unread, held, stdout_wake, move |line| {
                let message = match serde_json::from_str::<Value>(&line) {
                    Ok(value) => ClaudeRuntimeMessage::Stdout(value),
                    Err(error) => {
                        ClaudeRuntimeMessage::StdoutParseError(format!("{error}: {line}"))
                    }
                };
                let _ = output_notifier.send(&tx, message);
            })
        };
        let output_notifier = output_notifier.clone();
        let stderr = LineReader::start(stderr, stderr_unread, held, stderr_wake, move |line| {
            let _ = output_notifier.send(&tx, ClaudeRuntimeMessage::Stderr(line));
        });
        Ok(Self {
            receiver,
            stdout,
            stderr,
        })
    }

    pub fn release(&self) {
        self.stdout.release();
        self.stderr.release();
    }
}

pub fn stop_child(child: &mut ClaudeChild) {
    // Signal only the exact child created by this runtime.
    if child.id() <= 1 {
        return;
    }
    if let Ok(None) = child.try_wait() {
        child.kill_and_wait();
    }
}

pub fn write_json_line(stdin: &mut ChildStdin, value: &Value) -> Result<(), DaemonError> {
    serde_json::to_writer(&mut *stdin, value).map_err(|error| DaemonError::LocalTransport {
        operation: "claude_write_stdin",
        message: error.to_string(),
    })?;
    stdin
        .write_all(b"\n")
        .and_then(|_| stdin.flush())
        .map_err(|error| DaemonError::LocalTransport {
            operation: "claude_write_stdin",
            message: error.to_string(),
        })
}

#[cfg(test)]
pub mod tests {
    use super::{ClaudeChild, ClaudeOwnedChild};
    use crate::runtime::process_resources::{EndKind, Run};
    use std::cell::RefCell;

    /// What a test runs right after Claude was observed, with its PID.
    type Hook = Box<dyn FnOnce(u32)>;

    thread_local! {
        static AFTER_OBSERVATION: RefCell<Option<Hook>> = RefCell::new(None);
    }

    /// Runs the hook a test set for the moment after Claude was observed.
    pub fn after_observation(pid: u32) {
        if let Some(hook) = AFTER_OBSERVATION.with(|hook| hook.borrow_mut().take()) {
            hook(pid);
        }
    }

    /// Whether `pid` exited and is still unreaped.
    fn unreaped_exit(pid: u32) -> bool {
        super::exited_unreaped(pid).unwrap_or(false)
    }

    /// Claude observed running and exiting right after is not reaped by that
    /// poll: its run's record has not allowed the reap, and the unreaped
    /// process stays the witness of its group and session.
    #[test]
    fn a_claude_exiting_between_its_observation_and_the_reap_stays_unreaped_until_its_record_allows(
    ) {
        let run = Run::new("claude-observed-running").unwrap();
        let mut command = std::process::Command::new("/bin/sleep");
        command
            .arg("300")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let child = crate::process_spawn::spawn_command(command, &run).unwrap();
        let pid = child.id();
        let mut owned = ClaudeOwnedChild::new(ClaudeChild::started(child), Some(run.clone()));
        // An end asked for and not yet over: the record does not allow the reap.
        run.request_end(EndKind::Whole);
        assert!(
            !run.may_reap(),
            "the record allowed the reap before the end"
        );
        AFTER_OBSERVATION.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(|pid: u32| {
                // SAFETY: the test's own child, unreaped.
                unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while !unreaped_exit(pid) && std::time::Instant::now() < deadline {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            }))
        });
        let polled = owned.try_wait().unwrap();
        let still_unreaped = unreaped_exit(pid);
        let next = owned.try_wait().unwrap();
        run.end();
        let reaped = owned.try_wait().unwrap();
        assert!(
            polled.is_none(),
            "Claude was reaped before its record allowed it"
        );
        assert!(
            still_unreaped,
            "Claude exited between the observation and the reap and was reaped"
        );
        assert!(
            next.is_none(),
            "Claude was reaped while its run's end was still pending"
        );
        assert!(
            reaped.is_some(),
            "Claude was not reaped once its end was over"
        );
    }

    #[cfg(target_os = "linux")]
    fn command_env_value<'a>(
        command: &'a std::process::Command,
        key: &str,
    ) -> Option<Option<&'a std::ffi::OsStr>> {
        command
            .get_envs()
            .find(|(name, _)| *name == key)
            .map(|(_, value)| value)
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn claude_idle_allocator_env_sets_purge_delay_minus_one_by_default() {
        let mut command = std::process::Command::new("/bin/true");
        super::apply_claude_idle_allocator_env(&mut command, None, &[]);
        assert_eq!(
            command_env_value(&command, super::CLAUDE_MIMALLOC_PURGE_DELAY_ENV),
            Some(Some(std::ffi::OsStr::new("-1")))
        );

        // An empty inherited value is ignored by mimalloc (falls back to 100 ms),
        // so Chariox still applies `-1`.
        let mut empty_inherited = std::process::Command::new("/bin/true");
        super::apply_claude_idle_allocator_env(
            &mut empty_inherited,
            Some(std::ffi::OsStr::new("")),
            &[],
        );
        assert_eq!(
            command_env_value(&empty_inherited, super::CLAUDE_MIMALLOC_PURGE_DELAY_ENV),
            Some(Some(std::ffi::OsStr::new("-1")))
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn claude_idle_allocator_env_preserves_explicit_owner_and_inherited_settings() {
        // Explicit Room/provider environment value wins.
        let mut explicit_room = std::process::Command::new("/bin/true");
        explicit_room.env(super::CLAUDE_MIMALLOC_PURGE_DELAY_ENV, "250");
        super::apply_claude_idle_allocator_env(&mut explicit_room, None, &[]);
        assert_eq!(
            command_env_value(&explicit_room, super::CLAUDE_MIMALLOC_PURGE_DELAY_ENV),
            Some(Some(std::ffi::OsStr::new("250")))
        );

        // Explicit non-empty inherited kernel environment value is preserved.
        let mut inherited = std::process::Command::new("/bin/true");
        super::apply_claude_idle_allocator_env(
            &mut inherited,
            Some(std::ffi::OsStr::new("500")),
            &[],
        );
        assert_eq!(
            command_env_value(&inherited, super::CLAUDE_MIMALLOC_PURGE_DELAY_ENV),
            None
        );

        // Explicit env_remove keeps the variable unset rather than re-injecting `-1`.
        let mut removed = std::process::Command::new("/bin/true");
        removed.env_remove(super::CLAUDE_MIMALLOC_PURGE_DELAY_ENV);
        super::apply_claude_idle_allocator_env(
            &mut removed,
            None,
            &[super::CLAUDE_MIMALLOC_PURGE_DELAY_ENV.to_string()],
        );
        assert_eq!(
            command_env_value(&removed, super::CLAUDE_MIMALLOC_PURGE_DELAY_ENV),
            Some(None)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn spawn_claude_child_passes_mimalloc_purge_delay_without_overriding_owner_env() {
        use super::{ClaudeRuntimeMessage, ClaudeRuntimeProcess};
        use std::collections::BTreeMap;
        use std::time::Duration;

        let read_purge_delay =
            |run_id: &str, env: &BTreeMap<String, String>, env_remove: &[String]| -> String {
                let args = vec![
                    "-c".to_string(),
                    r#"printf '{"purge_delay":"%s"}\n' "${MIMALLOC_PURGE_DELAY:-unset}""#
                        .to_string(),
                ];
                let (child, _stdin, output, _resources) = super::spawn_claude_child(
                    run_id,
                    run_id,
                    "/bin/sh",
                    &args,
                    env,
                    &crate::provider::ProviderCredentialEnvironment::default(),
                    env_remove,
                    None,
                    "test_claude_mimalloc_env",
                    &crate::provider::output_ready::ProviderEventNotifier::default(),
                )
                .expect("spawn /bin/sh through spawn_claude_child");

                let message = output
                    .receiver
                    .recv_timeout(Duration::from_secs(5))
                    .expect("expected JSON stdout line from spawned child");
                let value = match message {
                    ClaudeRuntimeMessage::Stdout(json) => json["purge_delay"]
                        .as_str()
                        .expect("purge_delay string")
                        .to_string(),
                    ClaudeRuntimeMessage::StdoutParseError(err) => {
                        panic!("unexpected stdout parse error: {err}")
                    }
                    ClaudeRuntimeMessage::Stderr(line) => {
                        panic!("unexpected stderr line: {line}")
                    }
                };
                ClaudeRuntimeProcess::new(child).retire();
                value
            };

        let expected_default = std::env::var(super::CLAUDE_MIMALLOC_PURGE_DELAY_ENV)
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| "-1".to_string());
        assert_eq!(
            read_purge_delay("claude-mimalloc-default", &BTreeMap::new(), &[]),
            expected_default
        );

        let mut owner_env = BTreeMap::new();
        owner_env.insert(
            super::CLAUDE_MIMALLOC_PURGE_DELAY_ENV.to_string(),
            "250".to_string(),
        );
        assert_eq!(
            read_purge_delay("claude-mimalloc-override", &owner_env, &[]),
            "250"
        );

        assert_eq!(
            read_purge_delay(
                "claude-mimalloc-removed",
                &BTreeMap::new(),
                &[super::CLAUDE_MIMALLOC_PURGE_DELAY_ENV.to_string()],
            ),
            "unset"
        );
    }
}
