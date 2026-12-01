//! Each provider's supervisor owns all account helper children. Request threads
//! send commands and await bounded replies without retaining a shared guard.
use std::collections::{BTreeMap, VecDeque};
use std::process::Child;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};

use crate::error::DaemonError;
use crate::runtime::{child_shutdown, stall_watchdog};

pub(super) struct ManagedAccountEndpoint {
    pub endpoint: String,
    pub child: Child,
    credential_revision: Option<String>,
    pending_login: std::sync::Weak<()>,
    pub opencode_startup: Option<super::opencode::OpenCodeCatalogStartup>,
    #[cfg(target_os = "linux")]
    processes: crate::runtime::owned_process_signals::OwnedProcessHandles,
    #[cfg(target_os = "linux")]
    witnesses: Option<crate::runtime::owned_process_signals::OwnedProcessSignals>,
    #[cfg(target_os = "linux")]
    pin_failed: bool,
    /// The supervisor's own stop never runs when the stop deadline exits the
    /// kernel. Kept current with `witnesses`: the helpers can outlive the launcher.
    #[cfg(target_os = "linux")]
    exit_group: Option<crate::runtime::provider_exit_groups::ProviderExitGroup>,
}

impl ManagedAccountEndpoint {
    pub fn new(endpoint: String, child: Child) -> Self {
        #[cfg(target_os = "linux")]
        let witnesses =
            match crate::runtime::owned_process_signals::OwnedProcessSignals::for_child(&child) {
                Ok(witnesses) => Some(witnesses),
                Err(error) => {
                    report(
                        "account_endpoint",
                        "observe_startup_tree",
                        &error.to_string(),
                    );
                    None
                }
            };
        // Every account server is launched by setsid, so it leads its own session.
        #[cfg(target_os = "linux")]
        let exit_group = witnesses
            .as_ref()
            .map(|witnesses| crate::runtime::provider_exit_groups::record(witnesses.witness()));
        Self {
            endpoint,
            child,
            credential_revision: None,
            pending_login: Default::default(),
            opencode_startup: None,
            #[cfg(target_os = "linux")]
            processes: Default::default(),
            #[cfg(target_os = "linux")]
            witnesses,
            #[cfg(target_os = "linux")]
            pin_failed: true,
            #[cfg(target_os = "linux")]
            exit_group,
        }
    }

    /// Starts an account server; `command` launches it in a session of its own.
    /// Refused once the kernel has begun to stop: the supervisor's stop and the
    /// deadline exit end only the servers started before.
    pub fn spawn(
        endpoint: String,
        command: std::process::Command,
        failed: impl FnOnce(std::io::Error) -> DaemonError,
    ) -> Result<Self, DaemonError> {
        let admission = crate::runtime::provider_exit_groups::admit()?;
        let child = crate::process_spawn::spawn_command(command).map_err(failed)?;
        let recording = admission.spawned();
        let endpoint = Self::new(endpoint, child);
        drop(recording);
        Ok(endpoint)
    }

    fn pin_processes(&mut self) -> Result<(), DaemonError> {
        #[cfg(target_os = "linux")]
        {
            // Keep birth witnesses and the previous pidfds if a later snapshot
            // or pin fails. Missing pidfds never imply that descendants exited.
            self.pin_failed = true;
            let pinned = (|| {
                if self.witnesses.is_none() {
                    self.witnesses = Some(
                        crate::runtime::owned_process_signals::OwnedProcessSignals::for_child(
                            &self.child,
                        )?,
                    );
                }
                self.witnesses
                    .as_mut()
                    .expect("captured startup ownership")
                    .pin_owned_processes_into(&mut self.processes)
            })();
            // A failed pin still witnessed what it found.
            if let Some(witnesses) = &self.witnesses {
                let exit_group = self.exit_group.get_or_insert_with(|| {
                    crate::runtime::provider_exit_groups::record(witnesses.witness())
                });
                exit_group.update(witnesses.witness(), &self.processes);
            }
            pinned.map_err(|error: std::io::Error| DaemonError::LocalTransport {
                operation: "pin_account_helper",
                message: format!("cannot retain account helper process ownership: {error}"),
            })?;
            self.pin_failed = false;
        }
        Ok(())
    }

    #[cfg(target_os = "linux")]
    fn tree_exited(&self) -> bool {
        self.processes.all_exited()
            && (!self.pin_failed
                || self
                    .witnesses
                    .as_ref()
                    .is_some_and(|witnesses| witnesses.all_exited().unwrap_or(false)))
    }

    fn all_exited(&mut self) -> bool {
        let reaped = matches!(self.child.try_wait(), Ok(Some(_)));
        #[cfg(target_os = "linux")]
        return reaped && self.tree_exited();
        #[cfg(not(target_os = "linux"))]
        reaped
    }
}

type Reply<T> = SyncSender<Result<T, DaemonError>>;
type Launch = Box<dyn FnOnce() -> Result<ManagedAccountEndpoint, DaemonError> + Send>;

enum Command {
    RetainLogin {
        key: String,
        reply: Reply<std::sync::Arc<()>>,
    },
    Ensure {
        key: String,
        scope: String,
        credential_revision: Option<String>,
        healthy: fn(&str) -> bool,
        launch: Launch,
        timeout: Duration,
        reply: Reply<String>,
    },
    Invalidate {
        key: String,
        reply: Reply<()>,
    },
    Shutdown {
        reply: Reply<()>,
    },
    #[cfg(test)]
    Install {
        key: String,
        endpoint: ManagedAccountEndpoint,
        reply: Reply<()>,
    },
}

pub(super) struct AccountEndpoints {
    sender: SyncSender<Command>,
    name: &'static str,
}

const REPLY_LIMIT: Duration = Duration::from_secs(30);

impl AccountEndpoints {
    pub fn retain_login(&self, key: String) -> Result<std::sync::Arc<()>, DaemonError> {
        self.request(|reply| Command::RetainLogin { key, reply })
    }
    pub fn new(name: &'static str) -> Self {
        let (sender, receiver) = mpsc::sync_channel(64);
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || supervise(name, receiver))
            .expect("account endpoint supervisor must start");
        Self { sender, name }
    }

    fn request<T>(&self, make: impl FnOnce(Reply<T>) -> Command) -> Result<T, DaemonError> {
        let _watch = stall_watchdog::watch(self.name, "supervisor_reply");
        let (reply, receiver) = mpsc::sync_channel(1);
        self.sender
            .try_send(make(reply))
            .map_err(|error| DaemonError::LocalTransport {
                operation: "account_endpoint_supervisor",
                message: format!("{} command was not accepted: {error}", self.name),
            })?;
        receiver
            .recv_timeout(REPLY_LIMIT)
            .map_err(|error| DaemonError::LocalTransport {
                operation: "account_endpoint_supervisor",
                message: format!("{} reply deadline failed: {error}; retry", self.name),
            })?
    }

    pub fn ensure(
        &self,
        key: String,
        healthy: fn(&str) -> bool,
        timeout: Duration,
        launch: impl FnOnce() -> Result<ManagedAccountEndpoint, DaemonError> + Send + 'static,
    ) -> Result<String, DaemonError> {
        self.ensure_scoped(key.clone(), key, None, healthy, timeout, launch)
    }

    pub fn ensure_scoped(
        &self,
        key: String,
        scope: String,
        credential_revision: Option<String>,
        healthy: fn(&str) -> bool,
        timeout: Duration,
        launch: impl FnOnce() -> Result<ManagedAccountEndpoint, DaemonError> + Send + 'static,
    ) -> Result<String, DaemonError> {
        self.request(|reply| Command::Ensure {
            key,
            scope,
            credential_revision,
            healthy,
            timeout,
            launch: Box::new(launch),
            reply,
        })
    }

    pub fn invalidate(&self, key: String) {
        if let Err(error) = self.request(|reply| Command::Invalidate { key, reply }) {
            report(self.name, "invalidate", &error.to_string());
        }
    }

    pub fn shutdown(&self) {
        if let Err(error) = self.request(|reply| Command::Shutdown { reply }) {
            report(self.name, "shutdown", &error.to_string());
        }
    }

    #[cfg(test)]
    pub fn install(&self, key: String, endpoint: ManagedAccountEndpoint) {
        self.request(|reply| Command::Install {
            key,
            endpoint,
            reply,
        })
        .unwrap();
    }
}

fn supervise(name: &'static str, receiver: Receiver<Command>) {
    let mut endpoints = BTreeMap::<String, ManagedAccountEndpoint>::new();
    let mut aliases = BTreeMap::<String, String>::new();
    let mut unreaped = VecDeque::<ManagedAccountEndpoint>::new();
    loop {
        // Retry one retained tree per iteration, so transient inspection or FD
        // failures recover without an unbounded sweep ahead of new commands.
        if let Some(mut endpoint) = unreaped.pop_front() {
            if !endpoint.all_exited() {
                if let Err(error) = endpoint.pin_processes() {
                    report(name, "retry_helper_ownership", &error.to_string());
                }
                let _ = stop(name, endpoint, &mut unreaped);
            }
        }
        match receiver.recv_timeout(Duration::from_millis(250)) {
            Ok(Command::RetainLogin { key, reply }) => {
                let scope = aliases.get(&key).cloned().unwrap_or(key);
                let result = endpoints
                    .get_mut(&scope)
                    .map(|endpoint| {
                        let lease = std::sync::Arc::new(());
                        endpoint.pending_login = std::sync::Arc::downgrade(&lease);
                        lease
                    })
                    .ok_or_else(|| DaemonError::LocalTransport {
                        operation: "retain_account_login",
                        message: "The account helper stopped; start sign-in again".into(),
                    });
                let _ = reply.send(result);
            }
            Ok(Command::Ensure {
                key,
                scope,
                credential_revision,
                healthy,
                launch,
                timeout,
                reply,
            }) => {
                let previous = aliases.insert(key, scope.clone());
                let result = (|| {
                    if let Some(previous) = previous.filter(|previous| {
                        previous != &scope && !aliases.values().any(|value| value == previous)
                    }) {
                        if let Some(endpoint) = endpoints.remove(&previous) {
                            stop(name, endpoint, &mut unreaped)?;
                        }
                    }
                    ensure(
                        name,
                        &mut endpoints,
                        &mut unreaped,
                        (scope, credential_revision),
                        healthy,
                        timeout,
                        launch,
                    )
                })();
                let _ = reply.send(result);
            }
            Ok(Command::Invalidate { key, reply }) => {
                let scope = aliases.get(&key).cloned().unwrap_or(key);
                aliases.retain(|_, value| value != &scope);
                let result = match endpoints.remove(&scope) {
                    Some(endpoint) => stop(name, endpoint, &mut unreaped),
                    None => Ok(()),
                };
                let _ = reply.send(result);
            }
            Ok(Command::Shutdown { reply }) => {
                aliases.clear();
                let mut result = Ok(());
                for (_, endpoint) in std::mem::take(&mut endpoints) {
                    if let Err(error) = stop(name, endpoint, &mut unreaped) {
                        result = Err(error);
                    }
                }
                let _ = reply.send(result);
            }
            #[cfg(test)]
            Ok(Command::Install {
                key,
                mut endpoint,
                reply,
            }) => {
                let pinned = endpoint.pin_processes();
                if let Some(old) = endpoints.insert(key, endpoint) {
                    let _ = stop(name, old, &mut unreaped);
                }
                let _ = reply.send(pinned);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                for (_, endpoint) in std::mem::take(&mut endpoints) {
                    let _ = stop(name, endpoint, &mut unreaped);
                }
                if unreaped.is_empty() {
                    return;
                }
            }
        }
    }
}

fn ensure(
    name: &'static str,
    endpoints: &mut BTreeMap<String, ManagedAccountEndpoint>,
    unreaped: &mut VecDeque<ManagedAccountEndpoint>,
    identity: (String, Option<String>),
    healthy: fn(&str) -> bool,
    timeout: Duration,
    launch: Launch,
) -> Result<String, DaemonError> {
    let (key, credential_revision) = identity;
    let _watch = stall_watchdog::watch(name, "ensure");
    if let Some(endpoint) = endpoints.remove(&key) {
        // A device challenge belongs to this helper. Let it finish before a
        // file revision retires the helper; its completion is the login proof.
        if (endpoint.credential_revision == credential_revision
            || endpoint.pending_login.strong_count() > 0)
            && healthy(&endpoint.endpoint)
        {
            let address = endpoint.endpoint.clone();
            endpoints.insert(key, endpoint);
            return Ok(address);
        }
        stop(name, endpoint, unreaped)?;
    }
    let mut endpoint = launch()?;
    endpoint.credential_revision = credential_revision;
    let diagnostic = super::startup_diagnostic::ProviderStartupDiagnostic::capture(
        &mut endpoint.child,
        endpoint.opencode_startup.is_some(),
    );
    let mut startup_exit = None;
    let deadline = Instant::now() + timeout;
    let failure = loop {
        if let Err(error) = endpoint.pin_processes() {
            let _ = stop(name, endpoint, unreaped);
            return Err(error);
        }
        if healthy(&endpoint.endpoint) {
            let address = endpoint.endpoint.clone();
            endpoints.insert(key, endpoint);
            return Ok(address);
        }
        match endpoint.child.try_wait() {
            Ok(Some(status)) => {
                startup_exit = Some(status);
                break format!(
                    "helper exited during startup: {status}; {}",
                    diagnostic.summary()
                );
            }
            Err(error) => break format!("helper startup poll failed: {error}"),
            Ok(None) => {}
        }
        if Instant::now() >= deadline {
            break format!("helper startup deadline exceeded; {}", diagnostic.summary());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    // A failed health check may have outlived a fork by the wrapper. Observe
    // that last startup interval before stopping or reaping its direct child.
    if let Err(error) = endpoint.pin_processes() {
        report(name, "observe_failed_startup", &error.to_string());
    }
    let opencode_startup = endpoint.opencode_startup.take();
    if let Err(error) = stop(name, endpoint, unreaped) {
        report(name, "startup_cleanup", &error.to_string());
    }
    if let Some(opencode_startup) = opencode_startup {
        return Err(opencode_startup.failure(startup_exit, &diagnostic));
    }
    Err(DaemonError::LocalTransport {
        operation: "ensure_account_endpoint",
        message: format!("{name}: {failure}"),
    })
}

fn stop(
    name: &'static str,
    mut endpoint: ManagedAccountEndpoint,
    unreaped: &mut VecDeque<ManagedAccountEndpoint>,
) -> Result<(), DaemonError> {
    #[cfg(target_os = "linux")]
    {
        // Ready launchers may fork more helpers between requests. Retain their
        // identities before signalling the launcher that still proves ownership.
        if let Err(error) = endpoint.pin_processes() {
            report(name, "refresh_helper_tree", &error.to_string());
        }
        if let Err(error) = endpoint.processes.signal(libc::SIGTERM) {
            report(name, "signal_helper_tree", &error.to_string());
        }
        if endpoint.pin_failed {
            if let Some(witnesses) = endpoint.witnesses.as_mut() {
                if let Err(error) = witnesses.signal_owned_processes(libc::SIGTERM) {
                    report(name, "signal_unpinned_helper_tree", &error.to_string());
                }
            }
        }
        let deadline = Instant::now() + Duration::from_millis(250);
        while !endpoint.tree_exited() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Err(error) = endpoint.processes.signal(libc::SIGKILL) {
            report(name, "kill_helper_tree", &error.to_string());
        }
    }
    #[cfg(target_os = "linux")]
    if endpoint.pin_failed {
        if let Some(witnesses) = endpoint.witnesses.as_mut() {
            // Pinning can fail after observing descendants (for example under
            // descriptor pressure). Recheck each retained birth before KILL.
            if let Err(error) = witnesses.kill_owned_processes() {
                report(name, "kill_unpinned_helper_tree", &error.to_string());
            }
        }
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    let mut descendants =
        crate::runtime::owned_process_signals::OwnedProcessSignals::for_child(&endpoint.child).ok();
    let result = child_shutdown::stop(&mut endpoint.child, "stop_account_endpoint");
    #[cfg(all(unix, not(target_os = "linux")))]
    if let Some(signals) = descendants.as_mut() {
        if let Err(error) = signals.kill_owned_processes() {
            report(name, "kill_helper_tree", &error.to_string());
        }
    }
    if result.is_ok() {
        let deadline = Instant::now() + Duration::from_secs(1);
        while !endpoint.all_exited() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    match result {
        Ok(()) if endpoint.all_exited() => Ok(()),
        result => {
            let error = result.err().unwrap_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "account helper descendants have not exited",
                )
            });
            report(
                name,
                "stop_account_endpoint",
                &format!(
                    "child {}: {error}; supervisor retains reap ownership",
                    endpoint.child.id()
                ),
            );
            unreaped.push_back(endpoint);
            Err(DaemonError::LocalTransport {
                operation: "stop_account_endpoint",
                message: format!("{name}: {error}"),
            })
        }
    }
}

fn report(name: &'static str, operation: &'static str, error: &str) {
    crate::logging::error_with_fields(
        name,
        "account endpoint supervision failed",
        serde_json::json!({"operation": operation, "error": error}),
    );
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    fn startup_fixture() -> (
        crate::test_support::TestWorktree,
        Child,
        u32,
        crate::runtime::owned_process_signals::OwnedProcessSignals,
    ) {
        let root = crate::test_support::TestWorktree::new("failed-account-startup");
        let descendant_path = root.path().join("descendant");
        let descendant = format!(
            "import os,signal,time,pathlib; signal.signal(signal.SIGTERM,signal.SIG_IGN); pathlib.Path({:?}).write_text(str(os.getpid())); time.sleep(30)",
            descendant_path.to_string_lossy()
        );
        let script = format!(
            "import signal,time,subprocess,sys,pathlib; signal.signal(signal.SIGTERM,signal.SIG_IGN); subprocess.Popen([sys.executable,'-c',{:?}]); p=pathlib.Path({:?});\nwhile not p.exists(): time.sleep(.01)\nprint('ready',flush=True); time.sleep(30)",
            descendant, descendant_path.to_string_lossy()
        );
        let mut command = crate::process_spawn::command("python3");
        command
            .args(["-c", &script])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
        let mut child = command.spawn().unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "ready");
        let pid: u32 = std::fs::read_to_string(descendant_path)
            .unwrap()
            .parse()
            .unwrap();
        let cleanup =
            crate::runtime::owned_process_signals::OwnedProcessSignals::for_child(&child).unwrap();
        (root, child, pid, cleanup)
    }

    #[test]
    fn invalidation_settles_descendant_created_after_readiness() {
        let root = crate::test_support::TestWorktree::new("ready-account-late-child");
        let gate = root.path().join("fork");
        let pid_path = root.path().join("descendant");
        let descendant = format!(
            "import os,signal,time,pathlib; signal.signal(signal.SIGTERM,signal.SIG_IGN); pathlib.Path({:?}).write_text(str(os.getpid())); time.sleep(30)",
            pid_path.to_string_lossy()
        );
        let script = format!(
            "import pathlib,time,subprocess,sys; print('ready',flush=True); p=pathlib.Path({:?});\nwhile not p.exists(): time.sleep(.01)\nsubprocess.Popen([sys.executable,'-c',{:?}]); time.sleep(30)",
            gate.to_string_lossy(), descendant
        );
        let mut command = crate::process_spawn::command("python3");
        command
            .args(["-c", &script])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let launcher = child.id();
        let mut ready = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready.trim(), "ready");
        let owner = AccountEndpoints::new("late-descendant-fixture");
        owner
            .ensure(
                "ready".into(),
                |_| true,
                Duration::from_secs(2),
                move || Ok(ManagedAccountEndpoint::new("unused".into(), child)),
            )
            .unwrap();
        std::fs::write(gate, "fork").unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !pid_path.exists() {
            assert!(Instant::now() < deadline, "late descendant did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut cleanup =
            crate::runtime::owned_process_signals::OwnedProcessSignals::for_pid(launcher).unwrap();
        owner.invalidate("ready".into());
        let descendant_survived = !cleanup.all_exited().unwrap();
        cleanup.kill_owned_processes().unwrap();
        assert!(
            !descendant_survived,
            "invalidation abandoned a descendant created after readiness"
        );
    }

    #[test]
    fn failed_readiness_settles_term_ignoring_descendant() {
        let (_root, child, _pid, mut cleanup) = startup_fixture();
        let owner = AccountEndpoints::new("failed-startup-fixture");
        let result = owner.ensure(
            "failed-readiness".into(),
            |_| false,
            Duration::from_millis(150),
            move || Ok(ManagedAccountEndpoint::new("unused".into(), child)),
        );
        let descendant_survived = !cleanup.all_exited().unwrap();
        // The fail-first run must clean its exact observed tree as well.
        cleanup.kill_owned_processes().unwrap();
        assert!(result.is_err(), "readiness must fail");
        assert!(
            !descendant_survived,
            "failed startup abandoned its server descendant"
        );
    }

    #[test]
    fn failed_pidfd_pin_keeps_startup_cleanup_ownership() {
        use crate::runtime::bounded_process::BoundedCommandExt as _;
        let helper = format!(
            "{}::pidfd_failure_helper",
            module_path!().split_once("::").unwrap().1
        );
        let output = crate::process_spawn::command(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                &helper,
                "--test-threads=1",
                "--nocapture",
            ])
            .output_with_deadline(Duration::from_secs(10))
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed"),
            "the descriptor failure helper must actually run"
        );
    }

    #[test]
    #[ignore = "subprocess-only: changes its own descriptor limit"]
    fn pidfd_failure_helper() {
        let (_root, child, _pid, mut cleanup) = startup_fixture();
        let mut endpoint = ManagedAccountEndpoint::new("unused".into(), child);
        let mut original = std::mem::MaybeUninit::<libc::rlimit>::uninit();
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, original.as_mut_ptr()) },
            0
        );
        let original = unsafe { original.assume_init() };
        let limited = libc::rlimit {
            rlim_cur: 0,
            rlim_max: original.rlim_max,
        };
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limited) }, 0);
        let failed_pin = endpoint.pin_processes();
        assert_eq!(
            unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &original) },
            0
        );
        let mut unreaped = VecDeque::new();
        let stopped = stop("pin-failure-fixture", endpoint, &mut unreaped);
        let descendant_survived = !cleanup.all_exited().unwrap();
        cleanup.kill_owned_processes().unwrap();
        assert!(
            failed_pin.is_err(),
            "pin must fail under descriptor exhaustion"
        );
        assert!(
            stopped.is_ok(),
            "owned startup cleanup must recover after a failed pin"
        );
        assert!(unreaped.is_empty());
        assert!(
            !descendant_survived,
            "failed pin lost its startup descendant"
        );
    }

    /// Codex and OpenCode account servers run in sessions of their own; their
    /// supervisor's stop never runs when the stop deadline exits the kernel.
    #[test]
    fn the_deadline_exit_ends_a_running_account_server() {
        const NAME: &str =
            "provider::account_endpoints::tests::the_deadline_exit_ends_a_running_account_server";
        if let Some(pid_file) = crate::shutdown::deadline_exit_test::pid_file() {
            let mut command = std::process::Command::new("/bin/sh");
            command
                .args(["-c", crate::shutdown::deadline_exit_test::LEADER])
                .arg(&pid_file)
                // As a real account server: no descriptor shared with the test.
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() < 0 {
                        Err(std::io::Error::last_os_error())
                    } else {
                        Ok(())
                    }
                });
            }
            let child = crate::process_spawn::spawn_command(command).unwrap();
            let _endpoint = ManagedAccountEndpoint::new("unused".into(), child);
            crate::shutdown::deadline_exit_test::exit_at_the_deadline(&pid_file, 1);
        }
        let (survivors, diagnostic) = crate::shutdown::deadline_exit_test::run(NAME, 1);
        assert!(
            survivors.is_empty(),
            "{survivors:?} outlived the deadline exit: {diagnostic}"
        );
        assert!(
            diagnostic.contains("ended 1 provider sessions"),
            "{diagnostic}"
        );
    }

    /// A launcher can start a helper in a session of its own and exit; the
    /// supervisor keeps the helper's witnessed birth after reaping the launcher.
    #[test]
    fn the_deadline_exit_ends_a_witnessed_helper_after_its_launcher_was_reaped() {
        const NAME: &str = "provider::account_endpoints::tests::the_deadline_exit_ends_a_witnessed_helper_after_its_launcher_was_reaped";
        if let Some(pid_file) = crate::shutdown::deadline_exit_test::pid_file() {
            let mut command = std::process::Command::new("/bin/sh");
            command
                .args([
                    "-c",
                    crate::shutdown::deadline_exit_test::LAUNCHER_OF_A_HELPER,
                ])
                .arg(&pid_file)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() < 0 {
                        Err(std::io::Error::last_os_error())
                    } else {
                        Ok(())
                    }
                });
            }
            let mut child = crate::process_spawn::spawn_command(command).unwrap();
            let mut exit_launcher = child.stdin.take().unwrap();
            // Its record at spawn names the launcher alone.
            let mut endpoint = ManagedAccountEndpoint::new("unused".into(), child);
            std::io::Write::write_all(&mut exit_launcher, b"start\n").unwrap();
            crate::shutdown::deadline_exit_test::wait_for_providers(&pid_file, 1);
            endpoint.pin_processes().unwrap();
            drop(exit_launcher);
            endpoint.child.wait().unwrap();
            crate::shutdown::deadline_exit_test::exit_at_the_deadline(&pid_file, 1);
        }
        let (survivors, diagnostic) = crate::shutdown::deadline_exit_test::run(NAME, 1);
        assert!(
            survivors.is_empty(),
            "{survivors:?} outlived the deadline exit: {diagnostic}"
        );
        assert!(
            diagnostic.contains("ended 1 provider sessions"),
            "{diagnostic}"
        );
    }

    /// The deadline exit can come when the kernel is short of descriptors: it
    /// still ends a wide provider session with a helper in another session, and
    /// an account server's witnessed helper whose launcher was reaped.
    #[test]
    fn the_deadline_exit_short_of_descriptors_ends_helpers_in_other_sessions() {
        const NAME: &str = "provider::account_endpoints::tests::the_deadline_exit_short_of_descriptors_ends_helpers_in_other_sessions";
        // The wide session's leader, its helper and its children.
        const WIDE: usize = 32;
        let Some(pid_file) = crate::shutdown::deadline_exit_test::pid_file() else {
            let (survivors, diagnostic) = crate::shutdown::deadline_exit_test::run(NAME, WIDE + 1);
            assert!(
                survivors.is_empty(),
                "{survivors:?} outlived the deadline exit: {diagnostic}"
            );
            assert!(
                diagnostic.contains("ended 2 provider sessions"),
                "{diagnostic}"
            );
            return;
        };
        let in_own_session = |command: &mut std::process::Command| unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        };
        let mut wide = std::process::Command::new("/bin/sh");
        wide.args([
            "-c",
            "echo $$ >> \"$0\"; python3 -c 'import os, sys, time; os.setsid(); open(sys.argv[1], \"a\").write(str(os.getpid()) + \"\\n\"); time.sleep(301)' \"$0\" & for i in $(seq 30); do sh -c 'echo $$ >> \"$0\"; exec sleep 301' \"$0\" & done; exec sleep 301",
        ])
        .arg(&pid_file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        in_own_session(&mut wide);
        let wide = crate::process_spawn::spawn_command(wide).unwrap();
        // As a Claude process is recorded at spawn: the leader alone.
        let _wide_record = crate::runtime::provider_exit_groups::record(
            crate::runtime::owned_process_signals::OwnedProcessSignals::for_session_child(&wide)
                .unwrap()
                .witness(),
        );
        crate::shutdown::deadline_exit_test::wait_for_providers(&pid_file, WIDE);
        let mut launcher = std::process::Command::new("/bin/sh");
        launcher
            .args([
                "-c",
                crate::shutdown::deadline_exit_test::LAUNCHER_OF_A_HELPER,
            ])
            .arg(&pid_file)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        in_own_session(&mut launcher);
        let mut child = crate::process_spawn::spawn_command(launcher).unwrap();
        let mut exit_launcher = child.stdin.take().unwrap();
        let mut endpoint = ManagedAccountEndpoint::new("unused".into(), child);
        std::io::Write::write_all(&mut exit_launcher, b"start\n").unwrap();
        crate::shutdown::deadline_exit_test::wait_for_providers(&pid_file, WIDE + 1);
        endpoint.pin_processes().unwrap();
        drop(exit_launcher);
        endpoint.child.wait().unwrap();
        // Leave the kernel a few descriptors only.
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        assert_eq!(
            unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) },
            0
        );
        limit.rlim_cur = limit.rlim_cur.min(256);
        assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) }, 0);
        let mut files = Vec::new();
        while let Ok(file) = std::fs::File::open("/dev/null") {
            files.push(file);
        }
        files.truncate(files.len() - 4);
        crate::shutdown::deadline_exit_test::exit_at_the_deadline(&pid_file, WIDE + 1);
    }

    /// An account request queued behind another one reaches its launch only
    /// after the stop began; the supervisor runs launches one at a time.
    #[test]
    fn an_account_server_start_queued_when_the_stop_begins_starts_no_process() {
        const NAME: &str = "provider::account_endpoints::tests::an_account_server_start_queued_when_the_stop_begins_starts_no_process";
        let Some(pid_file) = crate::shutdown::deadline_exit_test::pid_file() else {
            let (survivors, diagnostic) = crate::shutdown::deadline_exit_test::run(NAME, 0);
            assert!(survivors.is_empty(), "{diagnostic}");
            return;
        };
        let endpoints = std::sync::Arc::new(AccountEndpoints::new("queued-start-fixture"));
        let (entered, launching) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        let busy = std::thread::spawn({
            let endpoints = endpoints.clone();
            move || {
                endpoints.ensure(
                    "busy".into(),
                    |_| true,
                    Duration::from_secs(5),
                    move || {
                        entered.send(()).unwrap();
                        let _ = released.recv();
                        Err(DaemonError::LocalTransport {
                            operation: "busy_account_fixture",
                            message: "released".into(),
                        })
                    },
                )
            }
        });
        launching.recv().unwrap();
        let queued = std::thread::spawn({
            let endpoints = endpoints.clone();
            let pid_file = pid_file.clone();
            move || {
                endpoints.ensure(
                    "queued".into(),
                    |_| true,
                    Duration::from_secs(5),
                    move || {
                        let mut command = std::process::Command::new("/bin/sh");
                        command
                            .args(["-c", crate::shutdown::deadline_exit_test::LEADER])
                            .arg(&pid_file)
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null());
                        unsafe {
                            command.pre_exec(|| {
                                if libc::setsid() < 0 {
                                    Err(std::io::Error::last_os_error())
                                } else {
                                    Ok(())
                                }
                            });
                        }
                        ManagedAccountEndpoint::spawn("unused".into(), command, |error| {
                            DaemonError::LocalTransport {
                                operation: "queued_account_fixture",
                                message: error.to_string(),
                            }
                        })
                    },
                )
            }
        });
        // Let the request reach the supervisor's queue first.
        std::thread::sleep(Duration::from_millis(200));
        let _watchdog = crate::shutdown::ShutdownWatchdog::install().unwrap();
        crate::shutdown::begin();
        release.send(()).unwrap();
        assert!(busy.join().unwrap().is_err());
        let started = queued.join().unwrap();
        if started.is_ok() {
            // The server the stop let through is this test's own: end it first.
            crate::shutdown::deadline_exit_test::wait_for_providers(&pid_file, 1);
            for pid in std::fs::read_to_string(&pid_file).unwrap().lines() {
                unsafe { libc::kill(pid.trim().parse().unwrap(), libc::SIGKILL) };
            }
        }
        let error = started.expect_err("an account server started after the stop began");
        assert!(
            error.to_string().contains("the kernel is stopping"),
            "{error}"
        );
    }

    /// A provider start waits on the shared spawn owner, which is stalled in
    /// another spawn, when the stop begins: the stop still reaches its deadline,
    /// and the deadline exit waits for no spawn.
    #[test]
    fn a_stop_while_a_provider_start_waits_on_a_stalled_spawn_exits_at_the_deadline() {
        const NAME: &str = "provider::account_endpoints::tests::a_stop_while_a_provider_start_waits_on_a_stalled_spawn_exits_at_the_deadline";
        let Some(pid_file) = crate::shutdown::deadline_exit_test::pid_file() else {
            let (survivors, diagnostic) = crate::shutdown::deadline_exit_test::run(NAME, 0);
            assert!(survivors.is_empty(), "{diagnostic}");
            assert!(
                diagnostic.contains("ended 0 provider sessions; exiting 0"),
                "{diagnostic}"
            );
            return;
        };
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(40));
            eprintln!("the stop never reached its deadline");
            std::process::exit(1);
        });
        // The stalled spawn's child waits in pre_exec until this process exits
        // and closes `release`, then runs `true`.
        let (mut stalled, mut ready, mut release) = ([0u8; 1], [0; 2], [0; 2]);
        for pipe in [&mut ready, &mut release] {
            assert_eq!(
                unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_CLOEXEC) },
                0
            );
        }
        let mut stall = std::process::Command::new("/bin/true");
        stall
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            stall.pre_exec(move || {
                let mut byte = 0u8;
                libc::close(release[1]);
                libc::write(ready[1], [1u8].as_ptr().cast(), 1);
                libc::read(release[0], (&mut byte as *mut u8).cast(), 1);
                Ok(())
            });
        }
        std::thread::spawn(move || crate::process_spawn::spawn_command(stall));
        assert_eq!(
            unsafe { libc::read(ready[0], stalled.as_mut_ptr().cast(), 1) },
            1
        );
        std::thread::spawn(move || {
            let mut command = std::process::Command::new("/bin/sh");
            command
                .args(["-c", crate::shutdown::deadline_exit_test::LEADER])
                .arg(&pid_file)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            unsafe {
                command.pre_exec(|| {
                    if libc::setsid() < 0 {
                        Err(std::io::Error::last_os_error())
                    } else {
                        Ok(())
                    }
                });
            }
            ManagedAccountEndpoint::spawn("unused".into(), command, |error| {
                crate::error::DaemonError::LocalTransport {
                    operation: "stalled_spawn_fixture",
                    message: error.to_string(),
                }
            })
        });
        // Let the start pass its admission and queue on the stalled owner.
        std::thread::sleep(Duration::from_millis(200));
        let _watchdog = crate::shutdown::ShutdownWatchdog::install().unwrap();
        crate::shutdown::begin();
        std::thread::sleep(Duration::from_secs(60));
        panic!("the watchdog did not exit");
    }
}
