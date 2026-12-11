use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::error::DaemonError;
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
        Child,
        ChildStdin,
        Receiver<AntigravityRuntimeMessage>,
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

    let mut child = crate::process_spawn::spawn_command(command, &domain_run).map_err(|error| {
        DaemonError::LocalTransport {
            operation,
            message: format!("failed to start Antigravity ACP for `{provider_run_id}`: {error}"),
        }
    })?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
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
    let (tx, receiver) = mpsc::channel();
    {
        let tx = tx.clone();
        let notifier = output_notifier.clone();
        thread::spawn(move || {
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
        thread::spawn(move || {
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

    Ok((child, stdin, receiver, domain_run, resources))
}

pub(super) fn stop_child(child: &mut Child, domain_run: Option<&Run>, whole_run: bool) {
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
            let _ = crate::runtime::process_health::terminate_process_tree(child.id());
            let _ = child.kill();
            let _ = child.bounded_wait();
        }
        Err(_) => {}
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
