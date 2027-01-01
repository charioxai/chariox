// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! MP-08 / MP-09 / MP-10 / MP-11 A03: kernel-owned watched processes.
//! The kernel starts argv (no shell) in the agent's workspace, owns the
//! isolated process session, drains bounded sanitized output and reports exit or one
//! output match. It never attaches to an arbitrary PID.
use super::agent_process_group::{signal_session, Leader};
use super::agent_process_output::{room_protector, Output, OutputSnapshot, Signal};
use super::*;
use crate::durable_state::agent_lifecycle::{AgentWake, Operation};
use crate::runtime::bounded_process::BoundedChildExt as _;
use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, Stdio};

pub mod disposable;
pub mod handover;
pub mod run;
pub use disposable::{parse_disposable_home, resolve_timeout_ms};
use handover::Origin;
pub use handover::{WatchedHandover, WatchedProcessTransfer};
#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
pub use run::before_spawn_hook;
pub use run::{KernelCommand, KernelCommandExit, KernelCommandOutput, KernelLaunch};

pub const ENV_ALLOW: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TZ",
    "TMPDIR",
    "TERM",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    "SSH_AUTH_SOCK",
    "GH_CONFIG_DIR",
];

pub use chariox_kernel_base::boundary_types::ProcessConfinement;

pub struct OwnedChild {
    pub child: Leader,
    pub birth: u64,
    pub wake: String,
    /// Set once the leader is reaped after every session member settled.
    pub status: Option<std::process::ExitStatus>,
    pub leader_status: Option<std::process::ExitStatus>,
    pub settle_failures: u8,
    pub lost: bool,
    /// Counted under the agent's share of the memory ceiling and listed in Health.
    pub resources: Option<crate::runtime::process_resources::ProcessDomain>,
    /// What the next program needs to supervise it again after a hot reload.
    pub origin: Origin,
    /// Copies of the output pipes' read ends: they cross a hot reload.
    pub pipes: Vec<OwnedFd>,
    /// Set when a hot reload asks supervision to stop without an outcome.
    pub handing_over: bool,
    /// What the output showed when supervision stopped for a hot reload.
    pub handed_over: Option<OutputSnapshot>,
    /// The run of a command no resource watch holds (a privileged one).
    pub run: Option<crate::runtime::process_resources::Run>,
    /// True when Vault credentials were injected into this watched process.
    pub vault_masked: bool,
    /// Shared output buffer so shutdown/handover can read any drained tail.
    pub output: Option<Arc<Output>>,
    /// Filled by `supervise` once pipes finish draining after a confirmed exit:
    /// `(exit_code, timed_out, output_tail)`.
    pub settled_exit: Option<(i32, bool, String)>,
}

/// Outcome of one watched process when the kernel shuts down or hands over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShutdownWatchedProcess {
    pub wake_id: String,
    /// `Some((code, timed_out))` when the command exited on its own before shutdown stopped it.
    pub exited_before_stop: Option<(i32, bool)>,
    /// True when the process is confirmed stopped (either exited before stop or stopped by shutdown).
    pub confirmed_stopped: bool,
    pub output_tail: String,
}

pub(crate) fn exit_code_of(status: &std::process::ExitStatus) -> i32 {
    status
        .code()
        .or_else(|| status.signal().map(|s| 128 + s))
        .unwrap_or(-1)
}

impl OwnedChild {
    pub fn new(mut child: Child, wake: &str) -> std::io::Result<Self> {
        match super::agent_process_group::birth(child.id()) {
            Ok(birth) => Ok(Self::of(
                Leader::Spawned(child),
                birth,
                wake,
                Origin::default(),
                Vec::new(),
            )),
            Err(error) => {
                // The freshly spawned positive child handle is owned even
                // when group inspection failed. Do not signal a group.
                if child.id() > 1 {
                    let _ = child.kill();
                    let _ = child.bounded_wait();
                }
                Err(error)
            }
        }
    }
    /// The child of the previous program, which a hot reload handed over.
    pub fn adopted(pid: u32, birth: u64, wake: &str, origin: Origin, pipes: Vec<OwnedFd>) -> Self {
        Self::of(Leader::Adopted(pid), birth, wake, origin, pipes)
    }
    /// Keeps `run` for as long as the command is supervised.
    pub fn holding(mut self, run: crate::runtime::process_resources::Run) -> Self {
        self.run = Some(run);
        self
    }

    pub fn of(child: Leader, birth: u64, wake: &str, origin: Origin, pipes: Vec<OwnedFd>) -> Self {
        Self {
            child,
            birth,
            wake: wake.into(),
            status: None,
            leader_status: None,
            settle_failures: 0,
            lost: false,
            resources: None,
            origin,
            pipes,
            handing_over: false,
            handed_over: None,
            run: None,
            vault_masked: false,
            output: None,
            settled_exit: None,
        }
    }
    pub fn fail_settlement(&mut self) {
        self.settle_failures = self.settle_failures.saturating_add(1);
        self.lost = self.settle_failures >= 50;
    }
    pub fn poll(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        if self.lost {
            return Err(std::io::Error::other(
                "process_lost: physical settlement remains unconfirmed after bounded retries",
            ));
        }
        if self.status.is_none() {
            if self.leader_status.is_none() {
                self.leader_status =
                    match super::agent_process_group::poll_exit(&mut self.child, self.birth) {
                        Ok(status) => status,
                        Err(error) => {
                            self.fail_settlement();
                            return Err(error);
                        }
                    };
            }
            if self.leader_status.is_some() {
                // Reaping the leader makes escaped descendants orphans, but a
                // signal request is not proof that their entire subtree exited.
                let cleanup = super::agent_process_group::start_time_ms(self.birth)
                    .ok_or_else(|| std::io::Error::other("process launch clock unavailable"))
                    .and_then(|launch| {
                        super::agent_process_group::reap_orphans(
                            &[(self.wake.clone(), launch)].into(),
                        )
                    });
                if let Err(error) = cleanup {
                    self.fail_settlement();
                    return Err(error);
                }
                self.status = self.leader_status;
            }
        }
        Ok(self.status)
    }
}

pub type Owned = Arc<std::sync::Mutex<OwnedChild>>;

#[derive(Default)]
pub struct WatchedProcesses {
    pub live: std::sync::Mutex<HashMap<String, Owned>>,
    /// Kernel shutdown: outcomes are left to restart recovery so no provider
    /// delivery starts while the kernel is going away.
    pub stopping: std::sync::atomic::AtomicBool,
}

impl WatchedProcesses {
    pub fn count(&self) -> usize {
        self.live.lock().map(|l| l.len()).unwrap_or(0)
    }
    pub fn contains(&self, id: &str) -> bool {
        self.live.lock().is_ok_and(|l| l.contains_key(id))
    }
    /// Signals the owned session only while its leader is unreaped, so the
    /// group id cannot have been reused; SIGKILL follows after a grace period.
    /// A transient ownership-check failure is retried rather than dropped.
    pub fn terminate(&self, id: &str) -> bool {
        let Some(child) = self.live.lock().ok().and_then(|l| l.get(id).cloned()) else {
            return false;
        };
        if settled(&child) {
            return false;
        }
        std::thread::spawn(move || {
            let grace = Instant::now() + Duration::from_secs(3);
            let mut asked = false;
            while Instant::now() < grace && !settled(&child) {
                asked = asked || signal_owned_session(&child, libc::SIGTERM);
                std::thread::sleep(Duration::from_millis(200));
            }
            for _ in 0..50 {
                if settled(&child) || signal_owned_session(&child, libc::SIGKILL) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        });
        true
    }
    /// Kernel shutdown: no watched session outlives its supervisor.
    pub fn stopping(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn live_clear_for_test(&self) {
        self.live.lock().unwrap().clear();
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn clear_stopping_for_test(&self) {
        self.stopping.store(false, Ordering::Release);
    }
    pub fn shutdown(&self) {
        let _ = self.shutdown_and_collect();
    }

    /// Stops every live watched process for a clean kernel shutdown, distinguishing processes
    /// that had already exited before shutdown from those killed by the kernel stop.
    pub fn shutdown_and_collect(&self) -> Vec<ShutdownWatchedProcess> {
        self.stopping.store(true, Ordering::Release);
        let owned: Vec<(String, Owned)> = match self.live.lock() {
            Ok(live) => live.iter().map(|(id, c)| (id.clone(), c.clone())).collect(),
            Err(_) => return Vec::new(),
        };
        let mut already_exited: HashMap<String, i32> = HashMap::new();
        for (id, child) in &owned {
            let exited = child.lock().ok().and_then(|mut c| match c.poll() {
                Ok(Some(status)) => Some(exit_code_of(&status)),
                _ => None,
            });
            if let Some(code) = exited {
                already_exited.insert(id.clone(), code);
            } else {
                self.terminate(id);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline
            && owned.iter().any(|(id, child)| {
                if already_exited.contains_key(id) {
                    false
                } else {
                    !settled_now(child)
                }
            })
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        if !already_exited.is_empty() {
            let drain_deadline = deadline.min(Instant::now() + Duration::from_millis(500));
            while Instant::now() < drain_deadline
                && owned.iter().any(|(id, child)| {
                    already_exited.contains_key(id)
                        && child
                            .lock()
                            .is_ok_and(|c| c.settled_exit.is_none() && !c.lost)
                })
            {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let mut results = Vec::with_capacity(owned.len());
        for (id, child) in &owned {
            if let Ok(mut child) = child.lock() {
                if child.status.is_some() || child.lost {
                    if let Some(root) = child.origin.disposable_home_root.take() {
                        disposable::cleanup_dir(&root);
                    }
                }
                if let Some(&code) = already_exited.get(id) {
                    let (final_code, timed_out, tail) =
                        if let Some((c, timed_out, tail)) = child.settled_exit.clone() {
                            (c, timed_out, tail)
                        } else {
                            let tail = child.output.as_ref().map(|o| o.text()).unwrap_or_default();
                            (code, false, tail)
                        };
                    results.push(ShutdownWatchedProcess {
                        wake_id: child.wake.clone(),
                        exited_before_stop: Some((final_code, timed_out)),
                        confirmed_stopped: true,
                        output_tail: tail,
                    });
                } else {
                    results.push(ShutdownWatchedProcess {
                        wake_id: child.wake.clone(),
                        exited_before_stop: None,
                        confirmed_stopped: child.status.is_some() && !child.lost,
                        output_tail: String::new(),
                    });
                }
            }
        }
        results
    }
}

pub fn settled(child: &Owned) -> bool {
    child.lock().map_or(true, |c| c.status.is_some() || c.lost)
}

/// Reaps a settled session so shutdown does not wait on the supervisor thread.
pub fn settled_now(child: &Owned) -> bool {
    child
        .lock()
        .map_or(true, |mut c| matches!(c.poll(), Ok(Some(_))))
}

pub fn signal_owned_session(child: &Owned, signal: libc::c_int) -> bool {
    let Ok(mut child) = child.lock() else {
        return false;
    };
    if child.status.is_some() || child.leader_status.is_some() || child.lost {
        return false;
    }
    let signalled = signal_session(child.child.id(), child.birth, signal);
    if !signalled {
        child.fail_settlement();
    }
    signalled
}

pub fn allowed_process_env(
    wake: &str,
    env: &BTreeMap<String, String>,
    removed: &[String],
) -> BTreeMap<String, String> {
    let mut environment = BTreeMap::new();
    for key in ENV_ALLOW {
        if removed.iter().any(|r| r == key) {
            continue;
        }
        if let Some(value) = env.get(*key).cloned().or_else(|| std::env::var(key).ok()) {
            environment.insert(key.to_string(), value);
        }
    }
    environment.insert(
        super::agent_process_group::WAKE_MARKER_ENV.into(),
        wake.into(),
    );
    environment
}

/// Builds the managed isolated utility launch before creating a per-command
/// cgroup directory, so isolation setup never widens the empty-cgroup window.
pub fn isolated_launch(
    wake: &str,
    argv: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    removed: &[String],
) -> std::io::Result<crate::provider::ProviderLaunchResult> {
    let environment = allowed_process_env(wake, env, removed);
    crate::provider::managed_isolated_utility_launch(
        argv[0].clone(),
        argv[1..].to_vec(),
        environment,
        Some(cwd.to_path_buf()),
        "agent-watched-process",
    )
    .map_err(std::io::Error::other)
}

/// Wraps a prepared isolated launch with the agent's resource domain.
pub fn wrap_isolated_launch(
    launch: crate::provider::ProviderLaunchResult,
    resources: &crate::runtime::process_resources::PreparedDomain,
) -> std::io::Result<Command> {
    let program = launch
        .pty_program
        .ok_or_else(|| std::io::Error::other("watched process launch has no executable"))?;
    let (program, args) = resources.command(program, launch.pty_args);
    let mut command = crate::process_spawn::command(program);
    command
        .args(args)
        .env_clear()
        // Isolation already scrubbed pty_env; its remove list names only
        // inherited variables, which env_clear drops.
        .envs(launch.pty_env)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(directory) = launch.working_directory {
        command.current_dir(directory);
    }
    Ok(command)
}

/// Builds the launch through the same managed isolation every other
/// agent-launched command uses, then adds kernel session ownership and the
/// agent's resource domain.
pub fn command(
    wake: &str,
    argv: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    removed: &[String],
    resources: &crate::runtime::process_resources::PreparedDomain,
) -> std::io::Result<Command> {
    wrap_isolated_launch(isolated_launch(wake, argv, cwd, env, removed)?, resources)
}

/// Builds an explicitly owner-authorized unconfined launch outside the
/// Bubblewrap/Seatbelt sandbox so namespace-using programs (such as confined
/// provider tests or drill kernels) can create their own namespaces, while
/// still keeping scrubbed environment variables, kernel session ownership,
/// wake-marker orphan reaping, output redaction, and the agent's resource
/// domain.
pub fn unconfined_command(
    wake: &str,
    argv: &[String],
    cwd: &Path,
    run: &crate::provider::RuntimeProviderRun,
    resources: &crate::runtime::process_resources::PreparedDomain,
    disposable_home: Option<&disposable::DisposableHome>,
) -> std::io::Result<Command> {
    let (env, removed) = (run.pty_env(), run.pty_env_remove());
    let mut environment = allowed_process_env(wake, env, removed);
    for key in disposable::UNCONFINED_DISPLAY_ENV {
        if removed.iter().any(|r| r == key) {
            continue;
        }
        if let Some(value) = env.get(*key).cloned().or_else(|| std::env::var(key).ok()) {
            environment.insert((*key).to_string(), value);
        }
    }
    for name in crate::provider::managed_provider_control_env_remove() {
        environment.remove(&name);
    }
    for name in crate::room_terminal::KERNEL_SECRET_ENVIRONMENT {
        environment.remove(*name);
    }
    environment.retain(|name, _| !crate::secret::secret_like_env_name(name));
    if let Some(home) = disposable_home {
        home.apply_env(&mut environment);
    } else {
        run.add_agent_cli_credential(&mut environment);
    }
    environment.insert(
        super::agent_process_group::WAKE_MARKER_ENV.into(),
        wake.into(),
    );
    let (program, args) = resources.command(argv[0].clone(), argv[1..].to_vec());
    let mut command = crate::process_spawn::command(program);
    command
        .args(args)
        .env_clear()
        .envs(environment)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    Ok(command)
}

/// The launch of a privileged run: `sudo` as the kernel's own user, outside the
/// agent's sandbox (whose no-new-privileges flag stops setuid programs). The
/// password arrives on stdin only: `-S` reads it there, `-p ''` keeps sudo's
/// prompt out of the output, `-k` asks for it on every use, and `--` keeps the
/// agent's words from ever being read as a sudo option. The environment is
/// empty but for a fixed PATH and English messages, so nothing inherited from
/// the kernel reaches the program.
pub fn privileged_command(wake: &str, sudo: &Path, argv: &[String], cwd: &Path) -> Command {
    let mut command = crate::process_spawn::command(sudo);
    command
        .args(["-S", "-k", "-p", "", "--"])
        .args(argv)
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LC_ALL", "C")
        .env("LANGUAGE", "C")
        .env(super::agent_process_group::WAKE_MARKER_ENV, wake)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: setrlimit is async-signal-safe. A crash of sudo or of the
        // program it starts must not leave a core file holding the password.
        unsafe {
            command.pre_exec(|| {
                let none = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                if libc::setrlimit(libc::RLIMIT_CORE, &none) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    command
}

#[cfg(any(test, feature = "test-support"))]
pub fn spawn(
    wake: &str,
    argv: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    removed: &[String],
    resources: &crate::runtime::process_resources::PreparedDomain,
) -> std::io::Result<Child> {
    spawn_owned_session(
        command(wake, argv, cwd, env, removed, resources)?,
        &resources.run()?,
    )
}

/// The child leads its own session, so the kernel owns its whole group, and
/// joins `run`, which the caller keeps (on macOS joining is the `setsid`).
pub fn spawn_owned_session(
    command: Command,
    run: &crate::runtime::process_resources::Run,
) -> std::io::Result<Child> {
    #[cfg(target_os = "linux")]
    let mut command = command;
    #[cfg(target_os = "linux")]
    // SAFETY: prctl is async-signal-safe; the child dies with the kernel.
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            if libc::setsid() < 0 || libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    crate::process_spawn::spawn_command(command, run)
}

/// Counts the process under its agent's share of the memory ceiling and lists
/// it in Health. Without monitoring it still runs: the loss is logged.
pub fn watch_resources(
    resources: crate::runtime::process_resources::PreparedDomain,
    pid: u32,
    wake: &str,
    origin: &Origin,
) -> Option<crate::runtime::process_resources::ProcessDomain> {
    match resources.start(pid) {
        Ok(domain) => {
            domain.bind_key(wake);
            if let Some(agent) = &origin.agent {
                domain.list_as(
                    &origin.session_id,
                    crate::runtime::process_resources::SessionProcessOwner::Agent(agent.clone()),
                );
            }
            Some(domain)
        }
        Err(error) => {
            crate::logging::error_with_fields(
                "agent_process_watch.resources",
                "watched process resource monitoring could not start",
                serde_json::json!({"error": error.to_string()}),
            );
            None
        }
    }
}

/// Supervises one owned session on its own thread until it settles: reaps
/// the leader, drains the output and sends the outcome. A hot reload stops
/// it early, without an outcome, for the next program to take over.
pub fn supervise(
    owned: Owned,
    readers: Vec<std::thread::JoinHandle<()>>,
    output: Arc<Output>,
    sender: tokio::sync::mpsc::UnboundedSender<Signal>,
) {
    std::thread::spawn(move || {
        let mut alerted = false;
        let mut signalled = None;
        let mut timeout = disposable::TimeoutSupervision::new(
            owned.lock().ok().and_then(|c| c.origin.deadline_ms),
        );
        let code = loop {
            if owned.lock().is_ok_and(|c| c.handing_over) {
                // The pipes stay open in the copies the next program reads.
                output.stop();
                for reader in readers {
                    let _ = reader.join();
                }
                if let Ok(mut child) = owned.lock() {
                    child.handed_over = Some(output.snapshot());
                }
                return;
            }
            // Poll before checking the deadline so a process that already exited
            // cleanly before timeout enforcement is never misreported as timed out.
            match owned.lock().map(|mut c| {
                let confined = c.origin.confinement == ProcessConfinement::Confined;
                (c.poll(), confined)
            }) {
                Ok((Ok(Some(status)), confined)) => {
                    // Confined watched processes run under Bubblewrap, which
                    // turns a child signal into exit 128 + sig. Unconfined
                    // processes report their signal directly on `status`.
                    signalled = if confined {
                        crate::provider::state_confinement::confined_program_signal(&status)
                    } else {
                        status.signal()
                    };
                    break Some(
                        status
                            .code()
                            .or_else(|| status.signal().map(|s| 128 + s))
                            .unwrap_or(-1),
                    );
                }
                Ok((Ok(None), _)) => {
                    timeout.step(crate::session::unix_epoch_ms(), Instant::now(), |sig| {
                        signal_owned_session(&owned, sig)
                    });
                    std::thread::sleep(Duration::from_millis(200));
                }
                // A failed ownership check cannot establish physical
                // settlement. Keep supervision and the obligation live.
                _ => {
                    if owned.lock().map_or(true, |mut c| {
                        if c.lost {
                            let _ = c.child.try_wait();
                            true
                        } else {
                            false
                        }
                    }) {
                        break None;
                    }
                    if timeout.triggered() {
                        timeout.step(crate::session::unix_epoch_ms(), Instant::now(), |sig| {
                            signal_owned_session(&owned, sig)
                        });
                    }
                    if !alerted {
                        let _ = sender.send(Signal::SupervisionFailed);
                        alerted = true;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        };
        // A detached grandchild may keep a pipe open; bound the drain.
        let deadline = Instant::now() + Duration::from_secs(1);
        for reader in &readers {
            while !reader.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        output.stop();
        for reader in readers {
            let _ = reader.join();
        }
        // The stopped command may have been the root itself, which the
        // controller cannot tell through its own stream.
        let mut disposable_root = None;
        let mut resources = owned.lock().ok();
        if let Some(child) = resources.as_mut() {
            disposable_root = child.origin.disposable_home_root.take();
        }
        let domain = resources
            .as_ref()
            .and_then(|child| child.resources.as_ref());
        if timeout.triggered() {
            output.push("watched process timed out and was terminated".to_owned());
        } else if let Some(notice) = domain.and_then(|domain| domain.memory_stop_notice()) {
            output.push(notice.trim_end().to_owned());
        } else if let Some(kill) = domain.and_then(|domain| domain.oom_kill()) {
            output.push(kill.notice());
        } else if let Some(signal) = signalled {
            output.push(crate::runtime::process_resources::signal_notice(signal));
        }
        let tail = output.text();
        if let Some(child) = resources.as_mut() {
            child.settled_exit = code.map(|c| (c, timeout.triggered(), tail.clone()));
        }
        drop(resources);
        if let Some(root) = disposable_root {
            disposable::cleanup_dir(&root);
        }
        let _ = sender.send(match code {
                Some(code) if timeout.triggered() => Signal::TimedOut(code, tail),
                Some(code) => Signal::Exited(code, tail),
                None => Signal::Lost("process_lost: physical settlement could not be confirmed after bounded retries; survivors may still be running and require operator cleanup".into()),
            });
    });
}

/// Bounded argv passed directly to the executable.
pub fn command_argv(
    value: &serde_json::Value,
    multiline_arguments: bool,
) -> Result<Vec<String>, DaemonError> {
    serde_json::from_value(value.clone())
        .ok()
        .filter(|a: &Vec<String>| {
            !a.is_empty()
                && a.len() <= 64
                && !a[0].is_empty()
                && a.iter().enumerate().all(|(index, arg)| {
                    arg.len() <= 4_096
                        && !arg.chars().any(|ch| {
                            ch.is_control()
                                && !(multiline_arguments
                                    && index != 0
                                    && matches!(ch, '\n' | '\r' | '\t'))
                        })
                })
        })
        .ok_or_else(|| {
            crate::durable_state::agent_lifecycle::error(
                "provide 1–64 argv strings, each at most 4096 bytes, with a nonempty executable and no unsupported control characters",
            )
        })
}

/// The run's workspace, or a directory inside it named relative to it.
pub fn workspace_cwd(
    run: &crate::provider::RuntimeProviderRun,
    relative: Option<&str>,
) -> Result<PathBuf, DaemonError> {
    let error = crate::durable_state::agent_lifecycle::error;
    let root = run
        .working_directory()
        .and_then(|p| p.canonicalize().ok())
        .ok_or_else(|| error("agent workspace unavailable"))?;
    match relative.filter(|c| !c.is_empty()) {
        None => Ok(root),
        Some(relative) => root
            .join(relative)
            .canonicalize()
            .ok()
            .filter(|p| p.starts_with(&root) && p.is_dir())
            .ok_or_else(|| error("cwd must be a directory inside the agent workspace")),
    }
}

/// The run's workspace, a directory inside it, or a directory inside an authorized
/// sibling Git worktree of the same repository.
pub fn watched_process_cwd(
    run: &crate::provider::RuntimeProviderRun,
    requested: Option<&str>,
) -> Result<PathBuf, DaemonError> {
    resolve_watched_process_cwd(run, requested, false)
}

/// Same workspace and sibling-worktree rule for a leased worker's watched process.
pub fn leased_process_cwd(
    run: &crate::provider::RuntimeProviderRun,
    requested: Option<&str>,
) -> Result<PathBuf, DaemonError> {
    resolve_watched_process_cwd(run, requested, true)
}

pub fn resolve_watched_process_cwd(
    run: &crate::provider::RuntimeProviderRun,
    requested: Option<&str>,
    leased: bool,
) -> Result<PathBuf, DaemonError> {
    let unavailable = if leased {
        "worker workspace unavailable"
    } else {
        "agent workspace unavailable"
    };
    let root = run
        .working_directory()
        .and_then(|p| p.canonicalize().ok())
        .ok_or_else(|| crate::durable_state::agent_lifecycle::error(unavailable))?;
    let Some(requested) = requested.filter(|c| !c.is_empty()) else {
        return Ok(root);
    };
    let has_git_repo = crate::runtime::workspace_git_common::git_common_directory(&root).is_some();
    let Some(candidate) = root
        .join(requested)
        .canonicalize()
        .ok()
        .filter(|p| p.is_dir())
    else {
        return Err(crate::durable_state::agent_lifecycle::error(
            refuse_watched_process_cwd(requested, &root, leased, has_git_repo, false),
        ));
    };
    if candidate.starts_with(&root) || is_authorized_sibling_worktree(&root, &candidate) {
        return Ok(candidate);
    }
    Err(crate::durable_state::agent_lifecycle::error(
        refuse_watched_process_cwd(requested, &root, leased, has_git_repo, true),
    ))
}

pub fn refuse_watched_process_cwd(
    requested: &str,
    root: &Path,
    leased: bool,
    has_git_repo: bool,
    exists_as_dir: bool,
) -> String {
    let workspace = root.display();
    if leased {
        if has_git_repo {
            return format!(
                "cwd must be inside the leased workspace `{workspace}` or a sibling Git worktree of the same repository; `{requested}` is not. Run `git worktree list` in `{workspace}` and retry with a directory inside the workspace or another listed worktree."
            );
        }
        return format!(
            "cwd must be inside the leased workspace `{workspace}`; `{requested}` is not. Retry with an existing directory inside `{workspace}`."
        );
    }
    if !exists_as_dir {
        if has_git_repo {
            return format!(
                "`{requested}` is not an existing directory. Pass an existing directory inside `{workspace}` or inside a sibling Git worktree of the same repository."
            );
        }
        return format!(
            "`{requested}` is not an existing directory. Pass an existing directory inside `{workspace}`."
        );
    }
    if has_git_repo {
        return format!(
            "`{requested}` is outside the agent workspace `{workspace}` and is not a sibling Git worktree of the same repository. Run `git worktree list` in `{workspace}` and retry with a directory inside the workspace or another listed worktree."
        );
    }
    format!(
        "`{requested}` is outside the agent workspace `{workspace}`. Retry with a directory inside `{workspace}`."
    )
}

pub fn is_authorized_sibling_worktree(root: &Path, candidate: &Path) -> bool {
    let (Some(root_str), Some(candidate_str)) = (root.to_str(), candidate.to_str()) else {
        return false;
    };
    let Some(root_worktree) = crate::runtime::workspace_git_common::find_repo_root(root_str)
        .ok()
        .flatten()
    else {
        return false;
    };
    let Some(candidate_worktree) =
        crate::runtime::workspace_git_common::find_repo_root(candidate_str)
            .ok()
            .flatten()
    else {
        return false;
    };
    let Some(candidate_worktree_str) = candidate_worktree.to_str() else {
        return false;
    };
    // A directory in the same checkout as `root` but outside `root` (such as `..` from a
    // subfolder workspace) is not a sibling worktree.
    if crate::runtime::workspace_git_common::same_fs_path(
        &root_worktree.to_string_lossy(),
        candidate_worktree_str,
    ) {
        return false;
    }
    let Some(registered) = crate::runtime::workspace_worktrees::registered_workspace_worktree(
        root_str,
        candidate_worktree_str,
    )
    .ok()
    .flatten() else {
        return false;
    };
    registered
        .canonicalize()
        .is_ok_and(|registered| candidate.starts_with(registered))
}

pub fn inactive_build_turn_refusal(action: &str) -> String {
    format!(
        "This Room cannot run {action} because the agent is not in an active Build turn. Start a Build turn with unrestricted Build access and try again."
    )
}

/// Parameters for starting a watched process with optional Vault credentials.
pub struct WatchedProcessStart<'a> {
    pub argv: Vec<String>,
    pub cwd: PathBuf,
    pub task: &'a str,
    pub prompt: &'a str,
    pub vault: super::vault_command::VaultCommandInjection,
}

impl KernelRuntimeState {
    /// Sudo replaces command permission, never execution or filesystem mode.
    /// Fetch again after consent: an owner can change modes while it is pending.
    pub fn watched_process_run(
        &self,
        run_id: &str,
    ) -> Result<crate::provider::RuntimeProviderRun, DaemonError> {
        self.command_execution_run(run_id, "this command")
    }

    pub fn command_execution_run(
        &self,
        run_id: &str,
        action: &str,
    ) -> Result<crate::provider::RuntimeProviderRun, DaemonError> {
        use crate::provider::{AgentExecutionMode, ProviderRunState, ProviderWriteAccessMode};
        let run = self.owned.provider_store.get_run(run_id)?;
        let reason = match (run.state(), run.execution_mode(), run.write_access_mode()) {
            (
                ProviderRunState::Running,
                AgentExecutionMode::Build,
                ProviderWriteAccessMode::Unrestricted,
            ) => return Ok(run),
            (state, _, _) if state != ProviderRunState::Running => {
                inactive_build_turn_refusal(action)
            }
            (_, mode, _) if mode != AgentExecutionMode::Build => {
                format!(
                    "This Room cannot run {action} while this agent is in Plan mode. Switch this agent to Build mode with unrestricted Build access and start a new turn, then try again."
                )
            }
            (_, _, ProviderWriteAccessMode::WorkspaceLiveSyncTracked) => {
                format!(
                    "This Room cannot run {action} while Workspace Live Sync is in tracked mode. Switch to unrestricted Build access (run /config set providers.workspace_live_sync off or start a Room with unrestricted Build access) and try again."
                )
            }
            (_, _, ProviderWriteAccessMode::WorkspaceLiveSyncManaged) => {
                format!(
                    "This Room cannot run {action} while Workspace Live Sync is in managed mode. Switch to unrestricted Build access (run /config set providers.workspace_live_sync off or start a Room with unrestricted Build access) and try again."
                )
            }
            (_, _, ProviderWriteAccessMode::Unrestricted) => unreachable!(),
        };
        tracing::warn!(
            run_id = %run.id(),
            session_id = %run.session_id(),
            run_state = ?run.state(),
            execution_mode = ?run.execution_mode(),
            write_access_mode = ?run.write_access_mode(),
            action,
            "refused watched_process_run: watched processes require a current unrestricted build run"
        );
        Err(crate::durable_state::agent_lifecycle::error(reason))
    }

    /// Explicit unconfined mode runs outside Bubblewrap/Seatbelt so namespace-
    /// using tests and tools work, so it is strictly gated to kernel-owner
    /// agents running with Chariox Full-access unrestricted build authority on
    /// a non-managed local host kernel.
    pub fn authorize_unconfined_watched_process(
        &self,
        room_id: &str,
        agent_id: &str,
        task_owner_user_id: &str,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let err = crate::durable_state::agent_lifecycle::error;
        if crate::provider::managed_provider_isolation_required() {
            return Err(err(
                "unconfined watched processes are disabled when managed provider isolation is enforced on this kernel",
            ));
        }
        let session = self.owned.session_store.get_session(room_id)?;
        let agent = self.owned.agent_store.get_agent(agent_id)?;
        if agent.remote_execution().is_some() {
            return Err(err(
                "unconfined watched processes are not supported on leased workers; run on the owner's local host kernel or use default confined mode",
            ));
        }
        if self.drives_as_room_guest(&session, &agent)
            || !self.acts_for_kernel_owner(agent.owner_user_id())
            || !self.acts_for_kernel_owner(session.owner_user_id())
            || !self.acts_for_kernel_owner(task_owner_user_id)
        {
            return Err(err(
                "unconfined watched processes require kernel-owner authority; guest and non-owner agents must run confined",
            ));
        }
        if run.state() != crate::provider::ProviderRunState::Running
            || run.execution_mode() != crate::provider::AgentExecutionMode::Build
            || run.write_access_mode() != crate::provider::ProviderWriteAccessMode::Unrestricted
            || run.permission_level() != crate::provider::AgentPermissionLevel::Yolo
            || !run.client_interface().is_chariox()
        {
            return Err(err(
                "unconfined watched processes require an active Chariox Full-access unrestricted build run with owner authority",
            ));
        }
        Ok(())
    }

    /// Launch intent is durable before the process starts; a failed or
    /// uncertain launch is reported, never retried automatically.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn start_agent_process(
        &self,
        wake: AgentWake,
        argv: Vec<String>,
        cwd: PathBuf,
        task: &str,
        prompt: &str,
        run: &crate::provider::RuntimeProviderRun,
    ) -> Result<AgentWake, DaemonError> {
        self.start_agent_process_with_vault(
            wake,
            run,
            WatchedProcessStart {
                argv,
                cwd,
                task,
                prompt,
                vault: super::vault_command::VaultCommandInjection::default(),
            },
        )
        .await
    }

    pub async fn start_agent_process_with_vault(
        &self,
        mut wake: AgentWake,
        run: &crate::provider::RuntimeProviderRun,
        start: WatchedProcessStart<'_>,
    ) -> Result<AgentWake, DaemonError> {
        let WatchedProcessStart {
            argv,
            cwd,
            task,
            prompt,
            vault,
        } = start;
        // One immutable argv is approved and launched. A caller changing it
        // must return through admission and obtain a new approval.
        if argv != wake.command {
            return Err(crate::durable_state::agent_lifecycle::error(
                "watched process argv differs from its approved command",
            ));
        }
        let confinement = ProcessConfinement::from_wake_detail(&wake.detail);
        let deadline_ms = wake.detail["deadline_ms"].as_u64();
        let wants_disposable = wake.detail["disposable_home"].as_bool().unwrap_or(false);
        let store = &self.owned.durable_state_store;
        if confinement == ProcessConfinement::Unconfined {
            if store.leased_process_receipt(&wake.id)?.is_some() {
                return Err(crate::durable_state::agent_lifecycle::error(
                    "unconfined watched processes are not supported on leased workers",
                ));
            }
            let task_owner = store
                .agent_task(task)?
                .map(|entry| entry.owner_user_id)
                .ok_or_else(|| {
                    crate::durable_state::agent_lifecycle::error(
                        "unconfined watched process task unavailable",
                    )
                })?;
            self.authorize_unconfined_watched_process(
                &wake.room_id,
                &wake.agent_id,
                &task_owner,
                run,
            )?;
        } else if wants_disposable {
            return Err(crate::durable_state::agent_lifecycle::error(
                "disposable_home requires confinement=\"unconfined\"",
            ));
        }
        let disposable_home = if wants_disposable {
            let home = disposable::DisposableHome::prepare(&wake.id).map_err(|error| {
                crate::durable_state::agent_lifecycle::error(format!(
                    "disposable home setup failed: {error}"
                ))
            })?;
            wake.detail["disposable_home_path"] =
                serde_json::Value::String(home.chariox_home.to_string_lossy().into_owned());
            wake.detail["tmp_dir"] =
                serde_json::Value::String(home.tmp_dir.to_string_lossy().into_owned());
            Some(home)
        } else {
            None
        };
        let cleanup_disposable = |home: &Option<disposable::DisposableHome>| {
            if let Some(home) = home {
                disposable::cleanup_dir(&home.root);
            }
        };
        let _admission = match self.owned.begin_managed_activity_admission() {
            Ok(admission) => admission,
            Err(error) => {
                cleanup_disposable(&disposable_home);
                return Err(error);
            }
        };
        if store.leased_process_receipt(&wake.id)?.is_none() {
            if let Err(error) = store.agent_lifecycle(Operation::CreateWake {
                task: task.into(),
                prompt: prompt.into(),
                wake: wake.clone(),
            }) {
                cleanup_disposable(&disposable_home);
                return Err(error);
            }
        }
        if let Err(error) = self.authorize_current_external_command() {
            cleanup_disposable(&disposable_home);
            self.settle_failed_process_launch(
                &wake,
                "process launch authority ended before execution".into(),
            );
            return Err(error);
        }
        let prepared_isolated = if confinement == ProcessConfinement::Confined {
            // Like a Room job, the command speaks only for the run that started it.
            let mut env = allowed_process_env(&wake.id, run.pty_env(), run.pty_env_remove());
            run.add_agent_cli_credential(&mut env);
            let socket = env
                .contains_key("CHARIOX_AGENT_CLI_TOKEN")
                .then(|| self.owned.config_projection.snapshot().local_socket_path);
            match crate::provider::managed_isolated_job_launch(
                argv[0].clone(),
                argv[1..].to_vec(),
                env,
                cwd.clone(),
                socket,
                run.session_id(),
                run.agent_instance_id(),
            ) {
                Ok(launch) => Some(launch),
                Err(e) => {
                    cleanup_disposable(&disposable_home);
                    self.settle_failed_process_launch(&wake, format!("launch failed: {e}"));
                    return Err(crate::durable_state::agent_lifecycle::error(format!(
                        "process launch failed: {e}"
                    )));
                }
            }
        } else {
            None
        };
        let resources = match crate::runtime::process_resources::PreparedDomain::new(
            run.agent_instance_id().unwrap_or(run.id()),
        ) {
            Ok(resources) => resources,
            Err(e) => {
                cleanup_disposable(&disposable_home);
                self.settle_failed_process_launch(&wake, format!("launch failed: {e}"));
                return Err(crate::durable_state::agent_lifecycle::error(format!(
                    "process launch failed: {e}"
                )));
            }
        };
        let vault_masked = !vault.masks.is_empty();
        let vault_masks: Arc<[(String, zeroize::Zeroizing<String>)]> =
            Arc::from(super::vault_command::line_masks(&vault.masks));
        let command = match prepared_isolated {
            Some(launch) => wrap_isolated_launch(launch, &resources),
            None => unconfined_command(
                &wake.id,
                &argv,
                &cwd,
                run,
                &resources,
                disposable_home.as_ref(),
            ),
        };
        let spawned = command.and_then(|mut cmd| {
            for (name, value) in &vault.env {
                cmd.env(name, value.as_str());
            }
            if vault.stdin.is_some() {
                cmd.stdin(Stdio::piped());
            }
            spawn_owned_session(cmd, &resources.run()?)
        });
        let mut child = match spawned {
            Ok(child) => child,
            Err(e) => {
                cleanup_disposable(&disposable_home);
                self.settle_failed_process_launch(&wake, format!("launch failed: {e}"));
                return Err(crate::durable_state::agent_lifecycle::error(format!(
                    "process launch failed: {e}"
                )));
            }
        };
        if let (Some(mut pipe), Some(input)) = (child.stdin.take(), vault.stdin) {
            // A command that never reads stdin must not stall the kernel; dropping
            // the pipe closes stdin with EOF as soon as the value is written.
            std::thread::spawn(move || {
                use std::io::Write as _;
                let _ = pipe.write_all(input.as_bytes());
            });
        }
        // Nonblocking pipes let bounded supervision loss stop its readers too.
        use std::os::fd::AsRawFd;
        for fd in [
            child.stdout.as_ref().map(AsRawFd::as_raw_fd),
            child.stderr.as_ref().map(AsRawFd::as_raw_fd),
        ]
        .into_iter()
        .flatten()
        {
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
            if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0
            {
                // Only the direct child just spawned by this call is eligible.
                if child.id() > 1 {
                    let _ = child.kill();
                    let _ = child.bounded_wait();
                }
                cleanup_disposable(&disposable_home);
                self.settle_failed_process_launch(
                    &wake,
                    "nonblocking output setup failed; launch stopped".into(),
                );
                return Err(crate::durable_state::agent_lifecycle::error(
                    "watched process output setup failed",
                ));
            }
        }
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let output = Arc::new(Output::default());
        let origin = Origin {
            unit: run.agent_instance_id().unwrap_or(run.id()).to_string(),
            session_id: run.session_id().to_string(),
            agent: run.agent_instance_id().map(str::to_string),
            protect_room: if store.leased_process_receipt(&wake.id)?.is_some() {
                run.session_id().to_string()
            } else {
                wake.room_id.clone()
            },
            confinement,
            vault_output_withheld: false,
            deadline_ms,
            disposable_home_root: disposable_home.as_ref().map(|home| home.root.clone()),
        };
        let streams: Vec<OwnedFd> = [
            child.stdout.take().map(OwnedFd::from),
            child.stderr.take().map(OwnedFd::from),
        ]
        .into_iter()
        .flatten()
        .collect();
        // A hot reload hands these over: the readers' own descriptors close
        // with them.
        let Ok(kept) = streams
            .iter()
            .map(OwnedFd::try_clone)
            .collect::<std::io::Result<Vec<_>>>()
        else {
            if child.id() > 1 {
                let _ = child.kill();
                let _ = child.bounded_wait();
            }
            cleanup_disposable(&disposable_home);
            self.settle_failed_process_launch(&wake, "output setup failed; launch stopped".into());
            return Err(crate::durable_state::agent_lifecycle::error(
                "watched process output setup failed",
            ));
        };
        let readers = self.drain_streams(
            streams,
            &origin,
            wake.match_text.clone(),
            &output,
            &sender,
            vault_masks,
        );
        let pid = child.id();
        let owned: Owned = Arc::new(std::sync::Mutex::new(
            match OwnedChild::new(child, &wake.id) {
                Ok(mut child) => {
                    child.origin = origin.clone();
                    child.pipes = kept;
                    child.resources = watch_resources(resources, pid, &wake.id, &origin);
                    child.vault_masked = vault_masked;
                    child.output = Some(output.clone());
                    child
                }
                Err(_) => {
                    cleanup_disposable(&disposable_home);
                    self.settle_failed_process_launch(
                        &wake,
                        "process ownership could not be verified; the new child was stopped".into(),
                    );
                    return Err(crate::durable_state::agent_lifecycle::error(
                        "new process ownership could not be verified",
                    ));
                }
            },
        ));
        let started = self.apply_agent_process_receipt(Operation::ProcessStarted {
            id: wake.id.clone(),
            pid,
            now: crate::session::unix_epoch_ms(),
        });
        let activity = self.owned.begin_managed_activity_mutation();
        if let Ok(mut live) = self.owned.agent_wakes.processes.live.lock() {
            live.insert(wake.id.clone(), owned.clone());
        }
        activity.record();
        if started.is_err() {
            self.owned.agent_wakes.processes.terminate(&wake.id);
        }
        supervise(owned.clone(), readers, output, sender);
        self.deliver_process_signals(
            wake.id.clone(),
            wake.room_id.clone(),
            wake.agent_id.clone(),
            receiver,
        );
        started?;
        let started = self
            .owned
            .durable_state_store
            .agent_wakes(Some(&wake.room_id), Some(&wake.agent_id))?
            .into_iter()
            .find(|w| w.id == wake.id)
            .unwrap_or(wake);
        Ok(started)
    }
    /// One reader thread per output pipe, scrubbed by Vault masks and the room's secrets.
    pub fn drain_streams(
        &self,
        streams: Vec<OwnedFd>,
        origin: &Origin,
        pattern: Option<String>,
        output: &Arc<Output>,
        sender: &tokio::sync::mpsc::UnboundedSender<Signal>,
        vault_masks: Arc<[(String, zeroize::Zeroizing<String>)]>,
    ) -> Vec<std::thread::JoinHandle<()>> {
        let protect = room_protector(
            self.owned.room_secret_observations.clone(),
            origin.protect_room.clone(),
        );
        let withheld = origin.vault_output_withheld;
        streams
            .into_iter()
            .map(|stream| {
                let (output, pattern, sender) = (output.clone(), pattern.clone(), sender.clone());
                let (protect, vault_masks) = (protect.clone(), vault_masks.clone());
                std::thread::spawn(move || {
                    super::agent_process_output::drain_with_masks(
                        std::fs::File::from(stream),
                        output,
                        pattern,
                        sender,
                        protect,
                        vault_masks,
                        withheld,
                    )
                })
            })
            .collect()
    }

    /// Turns one watched process's signals into durable outcomes and wakes,
    /// until it exits.
    pub fn deliver_process_signals(
        &self,
        id: String,
        notice_room: String,
        notice_agent: String,
        mut receiver: tokio::sync::mpsc::UnboundedReceiver<Signal>,
    ) {
        let state = self.clone();
        tokio::spawn(async move {
            while let Some(signal) = receiver.recv().await {
                if state.owned.agent_wakes.processes.stopping() {
                    break;
                }
                if matches!(signal, Signal::SupervisionFailed) {
                    state.owned.record_internal_notice_for_agent(&notice_room,None,Some(&notice_agent),
                        state.owned.attachment_store.list_session_attachment_ids(&notice_room),
                        "Wake alert: process ownership could not be verified; physical settlement is unconfirmed, supervision is retrying");
                    continue;
                }
                if matches!(signal, Signal::Lost(_)) {
                    // Physical loss must be visible even if durable delivery
                    // is backpressured by the recipient (#914 admission seam).
                    state.owned.record_internal_notice_for_agent(&notice_room, None, Some(&notice_agent),
                        state.owned.attachment_store.list_session_attachment_ids(&notice_room),
                        "Wake alert: watched process is lost/unsettled after bounded retries; survivors may still be running and require operator cleanup");
                }
                let now = crate::session::unix_epoch_ms();
                let (op, exited) = match signal {
                    Signal::Matched(line) => (
                        Operation::ProcessMatched {
                            id: id.clone(),
                            line,
                            now,
                        },
                        false,
                    ),
                    Signal::Exited(code, tail) => (
                        Operation::ProcessExited {
                            id: id.clone(),
                            exit_code: Some(code),
                            tail,
                            now,
                        },
                        true,
                    ),
                    Signal::TimedOut(code, tail) => (
                        Operation::ProcessTimedOut {
                            id: id.clone(),
                            exit_code: Some(code),
                            tail,
                            now,
                        },
                        true,
                    ),
                    Signal::Lost(tail) => (
                        Operation::ProcessExited {
                            id: id.clone(),
                            exit_code: None,
                            tail,
                            now,
                        },
                        true,
                    ),
                    Signal::SupervisionFailed => unreachable!(),
                };
                if exited {
                    let activity = state.owned.begin_managed_activity_mutation();
                    if let Ok(mut live) = state.owned.agent_wakes.processes.live.lock() {
                        live.remove(&id);
                    }
                    activity.record_prompt_finish_at(None);
                }
                let outcome = state
                    .retain_process_outcome(op, &notice_room, &notice_agent)
                    .await;
                if let crate::durable_state::agent_lifecycle::Outcome::Wakes(wakes) = outcome {
                    for wake in wakes {
                        state.record_owner_cancelled_wait_if_closed(&wake);
                        let text = match (exited, wake.exit_code) {
                            (true, Some(code)) => format!(
                                "Watched process '{}' exited with code {code}",
                                wake.label
                            ),
                            (true, None) => format!("Wake alert: watched process '{}' is lost/unsettled; survivors may still be running and require operator cleanup", wake.label),
                            _ => format!("Watched process '{}' printed its match", wake.label),
                        };
                        state.wake_notice(&wake, text);
                        state.schedule_wake_delivery(&wake);
                    }
                }
                if exited {
                    break;
                }
            }
        });
    }
    pub fn settle_failed_process_launch(&self, wake: &AgentWake, tail: String) {
        let state = self.clone();
        let wake = wake.clone();
        tokio::spawn(async move {
            state
                .retain_process_outcome(
                    Operation::ProcessExited {
                        id: wake.id.clone(),
                        exit_code: None,
                        tail,
                        now: crate::session::unix_epoch_ms(),
                    },
                    &wake.room_id,
                    &wake.agent_id,
                )
                .await;
            state.wake_notice(&wake,format!("Wake alert: watched process '{}' could not be launched or supervised; it is not relaunched",wake.label));
            state.schedule_wake_delivery(&wake);
        });
    }

    /// Stops all live watched processes for a clean kernel shutdown and commits each confirmed
    /// outcome once (either its real exit code if it had already exited, or a plain notice that
    /// it died because the kernel stopped).
    pub async fn shutdown_watched_processes(&self) {
        let wakes = self.owned.agent_wakes.clone();
        let stopped = tokio::task::spawn_blocking(move || wakes.processes.shutdown_and_collect())
            .await
            .unwrap_or_default();
        self.settle_shutdown_watched_processes(stopped, crate::session::unix_epoch_ms());
    }

    /// Commits outcomes collected during a clean shutdown or hot-reload handover.
    /// Does not schedule immediate delivery because the kernel is shutting down or exec'ing;
    /// the next boot delivers the single pending inbox event once.
    pub fn settle_shutdown_watched_processes(
        &self,
        stopped: Vec<ShutdownWatchedProcess>,
        now: u64,
    ) {
        for entry in stopped {
            let Ok(Some(wake)) = self.supervised_wake(&entry.wake_id) else {
                continue;
            };
            let (op, notice) = match entry.exited_before_stop {
                Some((code, true)) => (
                    Operation::ProcessTimedOut {
                        id: wake.id.clone(),
                        exit_code: Some(code),
                        tail: entry.output_tail,
                        now,
                    },
                    format!("Watched process '{}' exited with code {code}", wake.label),
                ),
                Some((code, false)) => (
                    Operation::ProcessExited {
                        id: wake.id.clone(),
                        exit_code: Some(code),
                        tail: entry.output_tail,
                        now,
                    },
                    format!("Watched process '{}' exited with code {code}", wake.label),
                ),
                None if entry.confirmed_stopped => {
                    let message = format!(
                        "'{}' died because the kernel stopped; it is not relaunched; {}",
                        wake.label,
                        super::agent_wake_scheduler::LOST_NEXT_STEP
                    );
                    (
                        Operation::ProcessExited {
                            id: wake.id.clone(),
                            exit_code: None,
                            tail: format!("process_lost: {message}"),
                            now,
                        },
                        format!("Wake alert: {message}"),
                    )
                }
                None => continue,
            };
            match self.apply_agent_process_receipt(op) {
                Ok(crate::durable_state::agent_lifecycle::Outcome::Wakes(wakes)) => {
                    for wake in wakes {
                        self.wake_notice(&wake, notice.clone());
                    }
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::warn!(
                        %error,
                        wake_id = %wake.id,
                        "could not commit watched process shutdown outcome; next boot will reconcile"
                    );
                }
            }
        }
    }

    pub async fn retain_process_outcome(
        &self,
        op: Operation,
        room: &str,
        agent: &str,
    ) -> crate::durable_state::agent_lifecycle::Outcome {
        let mut alerted = false;
        loop {
            match self.apply_agent_process_receipt(op.clone()) {
                Ok(outcome) => return outcome,
                Err(_) => {
                    if !alerted {
                        self.owned.record_internal_notice_for_agent(room,None,Some(agent),self.owned.attachment_store.list_session_attachment_ids(room),"Wake alert: watched process outcome could not be committed; retaining it and retrying");
                        alerted = true;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    }
}
