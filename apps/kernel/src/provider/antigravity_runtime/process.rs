use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;

use serde_json::Value;

use crate::error::DaemonError;
use crate::provider::output_ready::ProviderEventNotifier;
use crate::runtime::bounded_process::BoundedChildExt as _;

pub(super) enum AntigravityRuntimeMessage {
    Stdout(Value),
    StdoutParseError(String),
    StdoutClosed,
    Stderr(String),
}

#[allow(clippy::too_many_arguments)]
pub(super) fn spawn_antigravity_child(
    provider_run_id: &str,
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    env_remove: &[String],
    working_directory: Option<&PathBuf>,
    output_notifier: &ProviderEventNotifier,
    operation: &'static str,
) -> Result<(Child, ChildStdin, Receiver<AntigravityRuntimeMessage>), DaemonError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, _) in std::env::vars() {
        if crate::secret::secret_like_env_name(&name) && !env.contains_key(&name) {
            command.env_remove(name);
        }
    }
    for name in env_remove {
        command.env_remove(name);
    }
    for (name, value) in env {
        command.env(name, value);
    }
    if let Some(working_directory) = working_directory {
        command.current_dir(working_directory);
    }

    let mut child = command
        .spawn()
        .map_err(|error| DaemonError::LocalTransport {
            operation,
            message: format!("failed to start Antigravity ACP for `{provider_run_id}`: {error}"),
        })?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation,
            message: "Antigravity ACP did not expose stdin".to_string(),
        })?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation,
            message: "Antigravity ACP did not expose stdout".to_string(),
        })?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation,
            message: "Antigravity ACP did not expose stderr".to_string(),
        })?;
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

    Ok((child, stdin, receiver))
}

pub(super) fn stop_child(child: &mut Child) {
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
