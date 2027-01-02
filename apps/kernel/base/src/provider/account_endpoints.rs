// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Each provider's supervisor owns all account helper children. Request threads
//! send commands and await bounded replies without retaining a shared guard.
use std::collections::{BTreeMap, VecDeque};
use std::process::Child;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::time::{Duration, Instant};

use crate::error::DaemonError;
use crate::runtime::{child_shutdown, stall_watchdog};

pub struct ManagedAccountEndpoint {
    pub endpoint: String,
    pub child: Child,
    /// Holds the server and every helper it starts, in any session: they end
    /// with it, and with the kernel's stop or its deadline.
    run: crate::runtime::process_resources::Run,
    #[cfg(target_os = "linux")]
    witnesses: Option<crate::runtime::owned_process_signals::OwnedProcessSignals>,
    credential_revision: Option<String>,
    pending_login: std::sync::Weak<()>,
    last_used: Instant,
    pub opencode_startup: Option<super::opencode::OpenCodeCatalogStartup>,
    pub announced_endpoint: Option<std::sync::Arc<std::sync::Mutex<Option<String>>>>,
}

impl ManagedAccountEndpoint {
    /// Starts an account server in a run of its own; `command` launches it in
    /// a session of its own. Refused once the kernel has begun to stop.
    pub fn spawn(
        endpoint: String,
        command: std::process::Command,
        failed: impl FnOnce(std::io::Error) -> DaemonError,
    ) -> Result<Self, DaemonError> {
        let run = match crate::runtime::process_resources::Run::new("account-server") {
            Ok(run) => run,
            Err(error) => return Err(failed(error)),
        };
        let child = crate::process_spawn::spawn_command(command, &run).map_err(failed)?;
        #[cfg(target_os = "linux")]
        let witnesses =
            crate::runtime::owned_process_signals::OwnedProcessSignals::for_child(&child).ok();
        Ok(Self {
            endpoint,
            child,
            run,
            #[cfg(target_os = "linux")]
            witnesses,
            credential_revision: None,
            pending_login: Default::default(),
            last_used: Instant::now(),
            opencode_startup: None,
            announced_endpoint: None,
        })
    }

    fn refresh_announced_endpoint(&mut self) {
        if !self.endpoint.is_empty() {
            return;
        }
        let Some(announced) = self.announced_endpoint.as_ref() else {
            return;
        };
        if let Ok(guard) = announced.lock() {
            if let Some(url) = guard.as_ref() {
                self.endpoint = url.clone();
                if let Some(startup) = self.opencode_startup.as_mut() {
                    if let Some(port) = url
                        .rsplit_once(':')
                        .and_then(|(_, port)| port.parse::<u16>().ok())
                    {
                        startup.set_port(port);
                    }
                }
            }
        }
    }

    fn tree_rss_bytes(&mut self) -> u64 {
        #[cfg(target_os = "linux")]
        {
            if let Some(witnesses) = self.witnesses.as_mut() {
                if let Ok(total) = witnesses.live_tree_rss_bytes() {
                    if total > 0 {
                        return total;
                    }
                }
            }
        }
        crate::runtime::process_health::resident_set_bytes_for_pid(self.child.id()).unwrap_or(0)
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

pub struct AccountEndpoints {
    sender: SyncSender<Command>,
    name: &'static str,
}

const REPLY_LIMIT: Duration = Duration::from_secs(30);
fn rss_poll_interval() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if crate::is_test_harness() {
        return Duration::from_millis(200);
    }
    Duration::from_secs(5)
}

impl AccountEndpoints {
    pub fn retain_login(&self, key: String) -> Result<std::sync::Arc<()>, DaemonError> {
        self.request(|reply| Command::RetainLogin { key, reply })
    }
    pub fn new(name: &'static str) -> Self {
        Self::with_limits(name, None, None)
    }

    pub fn with_limits(
        name: &'static str,
        idle_timeout: Option<Duration>,
        max_rss_bytes: Option<u64>,
    ) -> Self {
        let (sender, receiver) = mpsc::sync_channel(64);
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || supervise(name, receiver, idle_timeout, max_rss_bytes))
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
                message: match self.name {
                    "codex.catalog" => "Codex took too long to answer while preparing your account. Send the request again.".to_string(),
                    "opencode.catalog" => "OpenCode took too long to answer while preparing your account. Send the request again.".to_string(),
                    _ => format!("{} reply deadline failed: {error}; retry", self.name),
                },
            })?
    }

    #[cfg(test)]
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

fn supervise(
    name: &'static str,
    receiver: Receiver<Command>,
    idle_timeout: Option<Duration>,
    max_rss_bytes: Option<u64>,
) {
    let mut endpoints = BTreeMap::<String, ManagedAccountEndpoint>::new();
    let mut aliases = BTreeMap::<String, String>::new();
    let mut unreaped = VecDeque::<ManagedAccountEndpoint>::new();
    let mut last_rss_check = Instant::now();
    loop {
        // Retry one retained run per iteration, so a transient failure
        // recovers without an unbounded sweep ahead of new commands.
        if let Some(endpoint) = unreaped.pop_front() {
            let _ = stop(name, endpoint, &mut unreaped);
        }
        retire_idle_or_oversized(
            name,
            &mut endpoints,
            &mut aliases,
            &mut unreaped,
            idle_timeout,
            max_rss_bytes,
            &mut last_rss_check,
        );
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
                endpoint,
                reply,
            }) => {
                if let Some(old) = endpoints.insert(key, endpoint) {
                    let _ = stop(name, old, &mut unreaped);
                }
                let _ = reply.send(Ok(()));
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
    if let Some(mut endpoint) = endpoints.remove(&key) {
        // A device challenge belongs to this helper. Let it finish before a
        // file revision retires the helper; its completion is the login proof.
        if (endpoint.credential_revision == credential_revision
            || endpoint.pending_login.strong_count() > 0)
            && healthy(&endpoint.endpoint)
        {
            endpoint.last_used = Instant::now();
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
    let mut startup_timed_out = false;
    let deadline = Instant::now() + timeout;
    let failure = loop {
        endpoint.refresh_announced_endpoint();
        if !endpoint.endpoint.is_empty() && healthy(&endpoint.endpoint) {
            endpoint.last_used = Instant::now();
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
        if crate::shutdown::in_progress() {
            break "kernel shutdown started".to_string();
        }
        if Instant::now() >= deadline {
            startup_timed_out = true;
            break format!("helper startup deadline exceeded; {}", diagnostic.summary());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let opencode_startup = endpoint.opencode_startup.take();
    if let Err(error) = stop(name, endpoint, unreaped) {
        report(name, "startup_cleanup", &error.to_string());
    }
    if let Some(opencode_startup) = opencode_startup {
        return Err(opencode_startup.failure(startup_exit, &diagnostic));
    }
    if startup_timed_out && name == "codex.catalog" {
        report(name, "startup_timeout", &failure);
        let message = match diagnostic
            .read()
            .and_then(|output| output.recognized_summary())
        {
            Some(summary) => format!("Codex could not start in time; {summary}"),
            None => "Codex took too long to start. Send the request again.".to_string(),
        };
        return Err(DaemonError::LocalTransport {
            operation: "ensure_account_endpoint",
            message,
        });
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
    let result = child_shutdown::stop(&mut endpoint.child, "stop_account_endpoint");
    // Its helpers end with its run, in whatever session or group they are.
    let ended = endpoint.run.end();
    match result {
        Ok(()) if ended => Ok(()),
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

fn retire_idle_or_oversized(
    name: &'static str,
    endpoints: &mut BTreeMap<String, ManagedAccountEndpoint>,
    aliases: &mut BTreeMap<String, String>,
    unreaped: &mut VecDeque<ManagedAccountEndpoint>,
    idle_timeout: Option<Duration>,
    max_rss_bytes: Option<u64>,
    last_rss_check: &mut Instant,
) {
    if let Some(limit) = idle_timeout {
        let idle_keys: Vec<String> = endpoints
            .iter()
            .filter(|(_, endpoint)| {
                endpoint.pending_login.strong_count() == 0 && endpoint.last_used.elapsed() >= limit
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in idle_keys {
            aliases.retain(|_, scope| scope != &key);
            if let Some(endpoint) = endpoints.remove(&key) {
                crate::logging::info_with_fields(
                    name,
                    "retired idle account endpoint",
                    serde_json::json!({ "idle_timeout_ms": limit.as_millis() as u64 }),
                );
                let _ = stop(name, endpoint, unreaped);
            }
        }
    }
    if let Some(limit_bytes) = max_rss_bytes {
        if last_rss_check.elapsed() >= rss_poll_interval() {
            *last_rss_check = Instant::now();
            let oversized: Vec<(String, u64)> = endpoints
                .iter_mut()
                .filter_map(|(key, endpoint)| {
                    if endpoint.pending_login.strong_count() > 0 {
                        return None;
                    }
                    let rss = endpoint.tree_rss_bytes();
                    (rss > limit_bytes).then(|| (key.clone(), rss))
                })
                .collect();
            for (key, rss_bytes) in oversized {
                aliases.retain(|_, scope| scope != &key);
                if let Some(endpoint) = endpoints.remove(&key) {
                    crate::logging::warn_with_fields(
                        name,
                        "retired account endpoint exceeding memory ceiling",
                        serde_json::json!({
                            "rss_bytes": rss_bytes,
                            "limit_bytes": limit_bytes,
                        }),
                    );
                    let _ = stop(name, endpoint, unreaped);
                }
            }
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
    use crate::shutdown::deadline_exit_test;
    use std::io::BufRead;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    fn in_own_session(command: &mut std::process::Command) {
        unsafe {
            command.pre_exec(|| {
                if libc::setsid() < 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            });
        }
    }

    fn spawned(command: std::process::Command) -> ManagedAccountEndpoint {
        ManagedAccountEndpoint::spawn("unused".into(), command, |error| {
            DaemonError::LocalTransport {
                operation: "account_endpoint_fixture",
                message: error.to_string(),
            }
        })
        .unwrap()
    }

    /// Running, not a zombie its new parent has yet to reap.
    fn running(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rsplit_once(") ")
                .is_some_and(|(_, rest)| !rest.starts_with(['Z', 'X']))
        })
    }

    fn ends_soon(pid: u32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while running(pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let survived = running(pid);
        if survived {
            // Only this test's own helper, still running a moment ago.
            unsafe { libc::kill(pid as i32, libc::SIGKILL) };
        }
        !survived
    }

    /// A server whose helper ignores SIGTERM and leaves for a session of its
    /// own, as soon as `gate` exists (at once when it is `None`).
    fn server_with_a_helper_in_another_session(
        root: &crate::test_support::TestWorktree,
        gate: Option<&std::path::Path>,
    ) -> (ManagedAccountEndpoint, std::path::PathBuf) {
        let helper_pid = root.path().join("helper");
        let helper = format!(
            "import os,signal,time,pathlib; signal.signal(signal.SIGTERM,signal.SIG_IGN); os.setsid(); pathlib.Path({:?}).write_text(str(os.getpid())); time.sleep(30)",
            helper_pid.to_string_lossy()
        );
        let gate = gate.map_or_else(String::new, |gate| {
            format!(
                "g=pathlib.Path({:?})\nwhile not g.exists(): time.sleep(.01)\n",
                gate.to_string_lossy()
            )
        });
        let script = format!(
            "import signal,time,subprocess,sys,pathlib; signal.signal(signal.SIGTERM,signal.SIG_IGN); print('ready',flush=True)\n{gate}subprocess.Popen([sys.executable,'-c',{helper:?}]); time.sleep(30)",
        );
        let mut command = crate::process_spawn::command("python3");
        command
            .args(["-c", &script])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        in_own_session(&mut command);
        let mut endpoint = spawned(command);
        let mut ready = String::new();
        std::io::BufReader::new(endpoint.child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready.trim(), "ready");
        (endpoint, helper_pid)
    }

    fn started(pid_file: &std::path::Path) -> u32 {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Some(pid) = std::fs::read_to_string(pid_file)
                .ok()
                .and_then(|pid| pid.trim().parse().ok())
            {
                return pid;
            }
            assert!(Instant::now() < deadline, "the helper did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn invalidation_ends_a_helper_started_in_another_session_after_readiness() {
        let root = crate::test_support::TestWorktree::new("ready-account-late-child");
        let gate = root.path().join("fork");
        let (endpoint, helper_pid) = server_with_a_helper_in_another_session(&root, Some(&gate));
        let owner = AccountEndpoints::new("late-descendant-fixture");
        owner
            .ensure(
                "ready".into(),
                |_| true,
                Duration::from_secs(2),
                move || Ok(endpoint),
            )
            .unwrap();
        std::fs::write(gate, "fork").unwrap();
        let helper = started(&helper_pid);
        owner.invalidate("ready".into());
        assert!(
            ends_soon(helper),
            "invalidation left a helper in another session running"
        );
    }

    #[test]
    fn failed_readiness_ends_a_term_ignoring_helper_in_another_session() {
        let root = crate::test_support::TestWorktree::new("failed-account-startup");
        let (endpoint, helper_pid) = server_with_a_helper_in_another_session(&root, None);
        let helper = started(&helper_pid);
        let owner = AccountEndpoints::new("failed-startup-fixture");
        let result = owner.ensure(
            "failed-readiness".into(),
            |_| false,
            Duration::from_millis(150),
            move || Ok(endpoint),
        );
        assert!(result.is_err(), "readiness must fail");
        assert!(
            ends_soon(helper),
            "failed startup left its server's helper running"
        );
    }

    #[test]
    fn codex_catalog_startup_timeout_uses_plain_words() {
        let root = crate::test_support::TestWorktree::new("codex-catalog-timeout-plain");
        let (endpoint, helper_pid) = server_with_a_helper_in_another_session(&root, None);
        let helper = started(&helper_pid);
        let owner = AccountEndpoints::new("codex.catalog");
        let error = owner
            .ensure(
                "codex-timeout".into(),
                |_| false,
                Duration::from_millis(150),
                move || Ok(endpoint),
            )
            .expect_err("unhealthy codex catalog helper must time out");
        let text = error.to_string();
        assert!(
            text.contains("Codex took too long to start"),
            "Codex catalog timeout must use plain words: {text}"
        );
        assert!(
            !text.contains("codex.catalog") && !text.contains("helper startup deadline"),
            "Codex catalog timeout must not expose internal helper terms: {text}"
        );
        assert!(
            ends_soon(helper),
            "timed-out codex helper must still be cleaned up"
        );
    }

    /// Codex and OpenCode account servers run in sessions of their own; their
    /// supervisor's stop never runs when the stop deadline exits the kernel.
    #[test]
    fn the_deadline_exit_ends_a_running_account_server() {
        const NAME: &str =
            "provider::account_endpoints::tests::the_deadline_exit_ends_a_running_account_server";
        if let Some(pid_file) = deadline_exit_test::pid_file() {
            let mut command = std::process::Command::new("/bin/sh");
            command
                .args(["-c", deadline_exit_test::LEADER])
                .arg(&pid_file)
                // As a real account server: no descriptor shared with the test.
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            in_own_session(&mut command);
            let _endpoint = spawned(command);
            deadline_exit_test::exit_at_the_deadline(&pid_file, 1);
        }
        let (survivors, diagnostic) = deadline_exit_test::run(NAME, 1);
        assert!(
            survivors.is_empty(),
            "{survivors:?} outlived the deadline exit: {diagnostic}"
        );
    }

    /// A launcher can start a helper in a session of its own and exit, and
    /// its supervisor reaps it: the helper is still in the launcher's run.
    #[test]
    fn the_deadline_exit_ends_a_helper_whose_launcher_was_reaped() {
        const NAME: &str = "provider::account_endpoints::tests::the_deadline_exit_ends_a_helper_whose_launcher_was_reaped";
        if let Some(pid_file) = deadline_exit_test::pid_file() {
            let mut command = std::process::Command::new("/bin/sh");
            command
                .args(["-c", deadline_exit_test::LAUNCHER_OF_A_HELPER])
                .arg(&pid_file)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            in_own_session(&mut command);
            let mut endpoint = spawned(command);
            let mut exit_launcher = endpoint.child.stdin.take().unwrap();
            std::io::Write::write_all(&mut exit_launcher, b"start\n").unwrap();
            deadline_exit_test::wait_for_providers(&pid_file, 1);
            drop(exit_launcher);
            endpoint.child.wait().unwrap();
            deadline_exit_test::exit_at_the_deadline(&pid_file, 1);
        }
        let (survivors, diagnostic) = deadline_exit_test::run(NAME, 1);
        assert!(
            survivors.is_empty(),
            "{survivors:?} outlived the deadline exit: {diagnostic}"
        );
    }

    /// The deadline exit can come when the kernel has `free` descriptors left:
    /// it still ends a wide provider session with a helper in another
    /// session, and an account server's helper whose launcher was reaped.
    fn short_of_descriptors(name: &str, free: usize) {
        // The wide session's leader, its helper and its children.
        const WIDE: usize = 32;
        let Some(pid_file) = deadline_exit_test::pid_file() else {
            let (survivors, diagnostic) = deadline_exit_test::run(name, WIDE + 1);
            assert!(
                survivors.is_empty(),
                "{survivors:?} outlived the deadline exit: {diagnostic}"
            );
            return;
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
        // As a Claude process runs: in a run of its own.
        let run = crate::runtime::process_resources::Run::new("wide-session").unwrap();
        #[allow(
            clippy::zombie_processes,
            reason = "the deadline exit ends this test kernel and the session together"
        )]
        let _wide = crate::process_spawn::spawn_command(wide, &run).unwrap();
        deadline_exit_test::wait_for_providers(&pid_file, WIDE);
        let mut launcher = std::process::Command::new("/bin/sh");
        launcher
            .args(["-c", deadline_exit_test::LAUNCHER_OF_A_HELPER])
            .arg(&pid_file)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        in_own_session(&mut launcher);
        let mut endpoint = spawned(launcher);
        let mut exit_launcher = endpoint.child.stdin.take().unwrap();
        std::io::Write::write_all(&mut exit_launcher, b"start\n").unwrap();
        deadline_exit_test::wait_for_providers(&pid_file, WIDE + 1);
        drop(exit_launcher);
        endpoint.child.wait().unwrap();
        deadline_exit_test::exit_at_the_deadline_with_free_descriptors(&pid_file, WIDE + 1, free);
    }

    #[test]
    fn the_deadline_exit_with_no_free_descriptor_ends_helpers_in_other_sessions() {
        short_of_descriptors("provider::account_endpoints::tests::the_deadline_exit_with_no_free_descriptor_ends_helpers_in_other_sessions", 0);
    }

    #[test]
    fn the_deadline_exit_with_one_free_descriptor_ends_helpers_in_other_sessions() {
        short_of_descriptors("provider::account_endpoints::tests::the_deadline_exit_with_one_free_descriptor_ends_helpers_in_other_sessions", 1);
    }

    /// An account request queued behind another one reaches its launch only
    /// after the stop began; the supervisor runs launches one at a time.
    #[test]
    fn an_account_server_start_queued_when_the_stop_begins_starts_no_process() {
        const NAME: &str = "provider::account_endpoints::tests::an_account_server_start_queued_when_the_stop_begins_starts_no_process";
        let Some(pid_file) = deadline_exit_test::pid_file() else {
            deadline_exit_test::run_to_completion(NAME);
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
                            .args(["-c", deadline_exit_test::LEADER])
                            .arg(&pid_file)
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null());
                        in_own_session(&mut command);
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
        let error = queued
            .join()
            .unwrap()
            .expect_err("an account server started after the stop began");
        assert!(
            error.to_string().contains("the kernel is stopping"),
            "{error}"
        );
    }

    /// A child whose spawn stalls between fork and exec, before it joins its
    /// run, is in the kernel's own cgroup: the deadline ends it too.
    #[test]
    fn the_deadline_exit_ends_a_child_stalled_before_it_joins_its_run() {
        const NAME: &str = "provider::account_endpoints::tests::the_deadline_exit_ends_a_child_stalled_before_it_joins_its_run";
        let Some(pid_file) = deadline_exit_test::pid_file() else {
            let (survivors, diagnostic) = deadline_exit_test::run(NAME, 1);
            assert!(
                survivors.is_empty(),
                "{survivors:?} outlived the deadline exit: {diagnostic}"
            );
            return;
        };
        let (_stalled, _release) = stall_the_spawn_owner(&pid_file);
        deadline_exit_test::exit_at_the_deadline(&pid_file, 1);
    }

    /// Stalls the spawn owner in a spawn whose child waits in its pre-exec
    /// hook, before it joins its run, until the returned descriptor closes.
    /// The child's PID goes to `pid_file`.
    fn stall_the_spawn_owner(
        pid_file: &std::path::Path,
    ) -> (std::thread::JoinHandle<()>, std::os::fd::OwnedFd) {
        use std::os::fd::FromRawFd;
        let (mut ready, mut release) = ([0; 2], [0; 2]);
        for pipe in [&mut ready, &mut release] {
            assert_eq!(
                unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_CLOEXEC) },
                0
            );
        }
        // Once released (or when this kernel ends and the pipe closes), it
        // runs as long as a provider would.
        let mut stall = std::process::Command::new("sleep");
        stall
            .arg("301")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        unsafe {
            stall.pre_exec(move || {
                let mut byte = 0u8;
                libc::close(release[1]);
                let pid = libc::getpid().to_ne_bytes();
                libc::write(ready[1], pid.as_ptr().cast(), pid.len());
                libc::read(release[0], (&mut byte as *mut u8).cast(), 1);
                Ok(())
            });
        }
        let run = crate::runtime::process_resources::Run::new("stalled-spawn").unwrap();
        let stalled = std::thread::spawn(move || {
            let _ = crate::process_spawn::spawn_command(stall, &run);
        });
        let mut pid = [0u8; 4];
        assert_eq!(
            unsafe { libc::read(ready[0], pid.as_mut_ptr().cast(), pid.len()) },
            4
        );
        std::fs::write(pid_file, format!("{}\n", i32::from_ne_bytes(pid))).unwrap();
        unsafe { libc::close(release[0]) };
        (stalled, unsafe {
            std::os::fd::OwnedFd::from_raw_fd(release[1])
        })
    }

    /// A provider start handed to the spawn owner before the stop began is
    /// refused when the owner takes it after the stop's close, so it starts
    /// nothing; the deadline ends what the stalled spawn started.
    #[test]
    fn a_start_queued_on_the_spawn_owner_before_the_stop_never_survives_it() {
        const NAME: &str = "provider::account_endpoints::tests::a_start_queued_on_the_spawn_owner_before_the_stop_never_survives_it";
        let Some(pid_file) = deadline_exit_test::pid_file() else {
            let (survivors, diagnostic) = deadline_exit_test::run(NAME, 1);
            assert!(
                survivors.is_empty(),
                "{survivors:?} outlived the deadline exit: {diagnostic}"
            );
            return;
        };
        let (stalled, release) = stall_the_spawn_owner(&pid_file);
        let queued = std::thread::spawn({
            let pid_file = pid_file.clone();
            move || {
                let mut command = std::process::Command::new("/bin/sh");
                command
                    .args(["-c", deadline_exit_test::LEADER])
                    .arg(&pid_file)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                in_own_session(&mut command);
                ManagedAccountEndpoint::spawn("unused".into(), command, |error| {
                    DaemonError::LocalTransport {
                        operation: "account_endpoint_fixture",
                        message: error.to_string(),
                    }
                })
            }
        });
        // Let the start pass the owner's close check and queue behind the stall.
        std::thread::sleep(Duration::from_millis(200));
        crate::process_spawn::close();
        drop(release);
        stalled.join().unwrap();
        let refused = queued.join().unwrap().err().map(|error| error.to_string());
        assert!(
            refused
                .as_deref()
                .is_some_and(|message| message.contains("the kernel is stopping")),
            "a start queued before the stop ran after it: {refused:?}"
        );
        deadline_exit_test::exit_at_the_deadline(&pid_file, 1);
    }

    #[test]
    fn idle_timeout_retires_unused_endpoint_and_its_descendant() {
        let root = crate::test_support::TestWorktree::new("idle-timeout-fixture");
        let (endpoint, helper_pid) = server_with_a_helper_in_another_session(&root, None);
        let helper = started(&helper_pid);
        let owner = AccountEndpoints::with_limits(
            "idle-timeout-fixture",
            Some(Duration::from_millis(200)),
            None,
        );
        owner
            .ensure(
                "idle".into(),
                |_| true,
                Duration::from_secs(2),
                move || Ok(endpoint),
            )
            .unwrap();
        assert!(
            ends_soon(helper),
            "idle endpoint and its descendant must be retired after idle_timeout"
        );
    }

    #[test]
    fn idle_timeout_respects_pending_login_lease() {
        let root = crate::test_support::TestWorktree::new("idle-lease-fixture");
        let (endpoint, helper_pid) = server_with_a_helper_in_another_session(&root, None);
        let helper = started(&helper_pid);
        let owner = AccountEndpoints::with_limits(
            "idle-lease-fixture",
            Some(Duration::from_millis(150)),
            None,
        );
        owner
            .ensure(
                "leased".into(),
                |_| true,
                Duration::from_secs(2),
                move || Ok(endpoint),
            )
            .unwrap();
        let lease = owner.retain_login("leased".into()).unwrap();
        std::thread::sleep(Duration::from_millis(450));
        assert!(
            running(helper),
            "endpoint with active login lease must not retire while leased"
        );
        drop(lease);
        assert!(
            ends_soon(helper),
            "endpoint must retire once its pending login lease is released"
        );
    }

    #[test]
    fn rss_limit_retires_endpoint_exceeding_memory_ceiling() {
        let mut command = crate::process_spawn::command("python3");
        command
            .args([
                "-c",
                "buf = bytearray(24 * 1024 * 1024)\nfor i in range(0, len(buf), 4096): buf[i] = 1\nprint('ready', flush=True)\nimport time; time.sleep(30)",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        in_own_session(&mut command);
        let mut endpoint = spawned(command);
        let mut line = String::new();
        std::io::BufReader::new(endpoint.child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "ready");
        let mut cleanup =
            crate::runtime::owned_process_signals::OwnedProcessSignals::for_child(&endpoint.child)
                .unwrap();
        let owner = AccountEndpoints::with_limits("rss-limit-fixture", None, Some(8 * 1024 * 1024));
        owner
            .ensure(
                "heavy".into(),
                |_| true,
                Duration::from_secs(2),
                move || Ok(endpoint),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cleanup.all_exited().unwrap() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        let survived = !cleanup.all_exited().unwrap();
        cleanup.kill_owned_processes().unwrap();
        assert!(
            !survived,
            "endpoint exceeding max_rss_bytes must be retired by supervisor"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn rss_limit_retires_endpoint_when_descendant_exceeds_memory_ceiling() {
        // Direct child is a lightweight `/bin/sh` (~2 MiB) well below the 8 MiB ceiling;
        // its Python descendant allocates 24 MiB, proving Linux descendant-tree RSS summing.
        let mut command = crate::process_spawn::command("/bin/sh");
        command
            .args([
                "-c",
                "python3 -c \"buf = bytearray(24 * 1024 * 1024)\nfor i in range(0, len(buf), 4096): buf[i] = 1\nprint('ready', flush=True)\nimport time; time.sleep(30)\" & wait",
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        in_own_session(&mut command);
        let mut endpoint = spawned(command);
        let mut line = String::new();
        std::io::BufReader::new(endpoint.child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        assert_eq!(line.trim(), "ready");
        let leader_rss =
            crate::runtime::process_health::resident_set_bytes_for_pid(endpoint.child.id())
                .unwrap_or(0);
        assert!(
            leader_rss < 8 * 1024 * 1024,
            "direct shell leader ({leader_rss} bytes) must stay below 8 MiB so retirement requires descendant RSS"
        );
        let mut cleanup =
            crate::runtime::owned_process_signals::OwnedProcessSignals::for_child(&endpoint.child)
                .unwrap();
        let owner = AccountEndpoints::with_limits(
            "rss-descendant-limit-fixture",
            None,
            Some(8 * 1024 * 1024),
        );
        owner
            .ensure(
                "heavy-descendant".into(),
                |_| true,
                Duration::from_secs(2),
                move || Ok(endpoint),
            )
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !cleanup.all_exited().unwrap() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(25));
        }
        let survived = !cleanup.all_exited().unwrap();
        cleanup.kill_owned_processes().unwrap();
        assert!(
            !survived,
            "endpoint whose descendant exceeds max_rss_bytes must be retired by supervisor"
        );
    }
}
