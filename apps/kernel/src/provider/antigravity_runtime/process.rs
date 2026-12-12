use std::collections::BTreeMap;
use std::io::Write;
#[cfg(unix)]
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::error::DaemonError;
#[cfg(unix)]
use crate::provider::claude_runtime::{wake_pair, LineReader};
use crate::provider::output_ready::ProviderEventNotifier;
use crate::provider::ProviderCredentialEnvironment;
use crate::runtime::bounded_process::BoundedChildExt as _;
use crate::runtime::process_resources::{EndPoll, PreparedDomain, ProcessDomain, Run};

pub(super) enum AntigravityRuntimeMessage {
    Stdout(Value),
    StdoutParseError(String),
    StdoutClosed,
    Stderr(String),
}

/// The Antigravity ACP child process: started by this kernel program, or
/// inherited across a hot reload (still this process's child).
pub(super) enum AntigravityChild {
    Started {
        child: Child,
        status: Option<ExitStatus>,
    },
    #[cfg(unix)]
    Adopted {
        pid: u32,
        status: Option<ExitStatus>,
    },
}

impl AntigravityChild {
    pub(super) fn started(child: Child) -> Self {
        Self::Started {
            child,
            status: None,
        }
    }

    #[cfg(unix)]
    pub(super) fn adopted(pid: u32) -> Self {
        Self::Adopted { pid, status: None }
    }

    pub(super) fn id(&self) -> u32 {
        match self {
            Self::Started { child, .. } => child.id(),
            #[cfg(unix)]
            Self::Adopted { pid, .. } => *pid,
        }
    }

    pub(super) fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        match self {
            Self::Started { child, status } => {
                if status.is_none() {
                    *status = child.try_wait()?;
                }
                Ok(*status)
            }
            #[cfg(unix)]
            Self::Adopted { pid, status } => {
                if status.is_none() {
                    *status = reap(*pid, libc::WNOHANG)?;
                }
                Ok(*status)
            }
        }
    }

    #[cfg(test)]
    pub(super) fn kill(&mut self) -> std::io::Result<()> {
        match self {
            Self::Started { child, .. } => child.kill(),
            #[cfg(unix)]
            Self::Adopted { pid, .. } => {
                let _ = crate::runtime::process_health::terminate_process_tree(*pid);
                Ok(())
            }
        }
    }

    #[cfg(test)]
    pub(super) fn wait(&mut self) -> std::io::Result<ExitStatus> {
        match self {
            Self::Started { child, status } => {
                if let Some(existing) = *status {
                    return Ok(existing);
                }
                let waited = child.wait()?;
                *status = Some(waited);
                Ok(waited)
            }
            #[cfg(unix)]
            Self::Adopted { pid, status } => {
                if let Some(existing) = *status {
                    return Ok(existing);
                }
                let waited = reap(*pid, 0)?.ok_or_else(|| {
                    std::io::Error::other("adopted child wait returned no status")
                })?;
                *status = Some(waited);
                Ok(waited)
            }
        }
    }
}

pub(super) struct AntigravityOutput {
    #[cfg(unix)]
    pub(super) stdout: LineReader,
    #[cfg(unix)]
    pub(super) stderr: LineReader,
    pub(super) receiver: Receiver<AntigravityRuntimeMessage>,
}

impl AntigravityOutput {
    #[cfg(unix)]
    pub(super) fn start(
        stdout: OwnedFd,
        stdout_unread: Vec<u8>,
        stderr: OwnedFd,
        stderr_unread: Vec<u8>,
        held: bool,
        output_notifier: &ProviderEventNotifier,
    ) -> std::io::Result<Self> {
        let (tx, receiver) = mpsc::channel();
        let stdout_wake = wake_pair()?;
        let stderr_wake = wake_pair()?;
        let stdout = {
            let tx = tx.clone();
            let notifier = output_notifier.clone();
            let eof_tx = tx.clone();
            let eof_notifier = output_notifier.clone();
            LineReader::start_with_eof(
                stdout,
                stdout_unread,
                held,
                stdout_wake,
                move |line| {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        return;
                    }
                    match serde_json::from_str::<Value>(trimmed) {
                        Ok(value) => {
                            let _ = notifier.send(&tx, AntigravityRuntimeMessage::Stdout(value));
                        }
                        Err(error) => {
                            let _ = notifier.send(
                                &tx,
                                AntigravityRuntimeMessage::StdoutParseError(format!(
                                    "{error}: {trimmed}"
                                )),
                            );
                        }
                    }
                },
                move || {
                    let _ = eof_notifier.send(&eof_tx, AntigravityRuntimeMessage::StdoutClosed);
                    eof_notifier.notify();
                },
            )
        };
        let stderr = {
            let notifier = output_notifier.clone();
            LineReader::start(stderr, stderr_unread, held, stderr_wake, move |line| {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    let _ = notifier.send(&tx, AntigravityRuntimeMessage::Stderr(trimmed.into()));
                }
            })
        };
        Ok(Self {
            stdout,
            stderr,
            receiver,
        })
    }

    #[cfg(unix)]
    pub(super) fn release(&self) {
        self.stdout.release();
        self.stderr.release();
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_antigravity_child(
    provider_run_id: &str,
    resource_unit: &str,
    bind_resource_key: bool,
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    provider_credential_env: &ProviderCredentialEnvironment,
    env_remove: &[String],
    working_directory: Option<&PathBuf>,
    output_notifier: &ProviderEventNotifier,
    operation: &'static str,
) -> Result<
    (
        AntigravityChild,
        ChildStdin,
        AntigravityOutput,
        Run,
        ProcessDomain,
    ),
    DaemonError,
> {
    let prepared =
        PreparedDomain::new(resource_unit).map_err(|error| DaemonError::LocalTransport {
            operation,
            message: error.to_string(),
        })?;
    let domain_run = prepared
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
    crate::provider::process_owner::stamp(&mut command);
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
        crate::runtime::process_resources::validate_executable(
            inner_program,
            command.get_current_dir(),
            path.as_deref(),
        )
        .map_err(|_| DaemonError::LocalTransport {
            operation,
            message: format!(
                "failed to start Antigravity ACP for `{provider_run_id}`: Antigravity executable is missing or not executable; reinstall Antigravity CLI and retry"
            ),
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

    let mut spawned =
        crate::process_spawn::spawn_command(command, &domain_run).map_err(|error| {
            DaemonError::LocalTransport {
                operation,
                message: format!(
                    "failed to start Antigravity ACP for `{provider_run_id}`: {error}"
                ),
            }
        })?;
    let (stdin, stdout, stderr) = (
        spawned.stdin.take(),
        spawned.stdout.take(),
        spawned.stderr.take(),
    );
    let mut child = AntigravityChild::started(spawned);
    let resources = match prepared.start(child.id()) {
        Ok(resources) => resources,
        Err(error) => {
            stop_child(&mut child, Some(&domain_run), true);
            return Err(DaemonError::LocalTransport {
                operation,
                message: error.to_string(),
            });
        }
    };
    if bind_resource_key {
        resources.bind_key(provider_run_id);
    }
    let Some(stdin) = stdin else {
        stop_child(&mut child, Some(&domain_run), true);
        return Err(DaemonError::LocalTransport {
            operation,
            message: "Antigravity ACP did not expose stdin".to_string(),
        });
    };
    let Some(stdout) = stdout else {
        stop_child(&mut child, Some(&domain_run), true);
        return Err(DaemonError::LocalTransport {
            operation,
            message: "Antigravity ACP did not expose stdout".to_string(),
        });
    };
    let Some(stderr) = stderr else {
        stop_child(&mut child, Some(&domain_run), true);
        return Err(DaemonError::LocalTransport {
            operation,
            message: "Antigravity ACP did not expose stderr".to_string(),
        });
    };
    #[cfg(unix)]
    let output = AntigravityOutput::start(
        stdout.into(),
        Vec::new(),
        stderr.into(),
        Vec::new(),
        false,
        output_notifier,
    )
    .map_err(|error| {
        stop_child(&mut child, Some(&domain_run), true);
        DaemonError::LocalTransport {
            operation,
            message: format!(
                "failed to set up Antigravity ACP output for `{provider_run_id}`: {error}"
            ),
        }
    })?;

    #[cfg(not(unix))]
    let output = {
        use std::io::{BufRead, BufReader};
        let (tx, receiver) = mpsc::channel();
        {
            let tx = tx.clone();
            let notifier = output_notifier.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stdout).lines() {
                    match line {
                        Ok(line) if line.trim().is_empty() => {}
                        Ok(line) => match serde_json::from_str::<Value>(&line) {
                            Ok(value) => {
                                if notifier
                                    .send(&tx, AntigravityRuntimeMessage::Stdout(value))
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            Err(error) => {
                                let _ = notifier.send(
                                    &tx,
                                    AntigravityRuntimeMessage::StdoutParseError(format!(
                                        "{error}: {line}"
                                    )),
                                );
                            }
                        },
                        Err(error) => {
                            let _ = notifier.send(
                                &tx,
                                AntigravityRuntimeMessage::StdoutParseError(error.to_string()),
                            );
                            break;
                        }
                    }
                }
                let _ = notifier.send(&tx, AntigravityRuntimeMessage::StdoutClosed);
                notifier.notify();
            });
        }
        {
            let notifier = output_notifier.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines() {
                    match line {
                        Ok(line) if line.trim().is_empty() => {}
                        Ok(line) => {
                            if notifier
                                .send(&tx, AntigravityRuntimeMessage::Stderr(line))
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = notifier
                                .send(&tx, AntigravityRuntimeMessage::Stderr(error.to_string()));
                            break;
                        }
                    }
                }
            });
        }
        AntigravityOutput { receiver }
    };

    Ok((child, stdin, output, domain_run, resources))
}

pub(super) fn stop_child(child: &mut AntigravityChild, domain_run: Option<&Run>, whole_run: bool) {
    if let Some(domain_run) = domain_run {
        if whole_run {
            let _ = domain_run.end();
        } else {
            let leader = child.id();
            let deadline = Instant::now() + Duration::from_secs(1);
            loop {
                if domain_run.end_tree_of(leader) == EndPoll::Ended {
                    break;
                }
                if Instant::now() >= deadline {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    match child.try_wait() {
        Ok(Some(_)) => {}
        Ok(None) => {
            let pid = child.id();
            let _ = crate::runtime::process_health::terminate_process_tree(pid);
            match child {
                AntigravityChild::Started { child, status } => {
                    let _ = child.kill();
                    *status = child.bounded_wait().ok();
                }
                #[cfg(unix)]
                AntigravityChild::Adopted { pid, status } => {
                    *status = reap(*pid, 0).ok().flatten();
                }
            }
        }
        Err(_) => {}
    }
}

#[cfg(unix)]
fn reap(pid: u32, options: libc::c_int) -> std::io::Result<Option<ExitStatus>> {
    use std::os::unix::process::ExitStatusExt;
    let mut raw = 0;
    loop {
        let found = unsafe { libc::waitpid(pid as libc::pid_t, &mut raw, options) };
        if found == 0 {
            return Ok(None);
        }
        if found > 0 {
            return Ok(Some(ExitStatus::from_raw(raw)));
        }
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        if error.raw_os_error() == Some(libc::ECHILD) {
            return Ok(Some(ExitStatus::from_raw(0)));
        }
        return Err(error);
    }
}

pub(super) fn write_json_line(stdin: &mut ChildStdin, value: &Value) -> Result<(), DaemonError> {
    serde_json::to_writer(&mut *stdin, value).map_err(|error| DaemonError::LocalTransport {
        operation: "antigravity_write_stdin",
        message: error.to_string(),
    })?;
    stdin
        .write_all(b"\n")
        .and_then(|_| stdin.flush())
        .map_err(|error| DaemonError::LocalTransport {
            operation: "antigravity_write_stdin",
            message: error.to_string(),
        })
}
