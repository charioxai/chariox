//! Runs the installer that owns an install as a kernel-owned process: the exact executable, the
//! install's own environment without credentials, a time limit, and its output in the kernel log
//! only. Whether the update took is read from the install's files afterwards, not from the run.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use super::install::Installer;
use crate::local::ComponentId;
use crate::runtime::bounded_process::capture::{self, CaptureError};

pub(super) const TIME_LIMIT: Duration = Duration::from_secs(10 * 60);
/// The end of each output stream the kernel log keeps.
const LOG_TAIL_BYTES: usize = 4096;
/// What an installer needs from the kernel's environment: the user's tools and directories, the
/// locale and the network setup. Nothing else passes, so no credential reaches it.
const PASSED_ENVIRONMENT: [&str; 23] = [
    "PATH",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TMPDIR",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
    "XDG_STATE_HOME",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
    "ALL_PROXY",
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "all_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "NODE_EXTRA_CA_CERTS",
];

/// How an installer run ended, for the words the person sees if the update did not take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Run {
    Ended,
    NotStarted,
    TimedOut,
}

/// Installs `version` with `installer`, as the user whose `home` the kernel runs in.
pub(super) fn run(
    component: ComponentId,
    installer: &Installer,
    version: &str,
    home: &Path,
) -> Run {
    let mut command = command(installer, version);
    command.env_clear().env("HOME", home).current_dir(home);
    for name in PASSED_ENVIRONMENT {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    let extra_bin_dir = match installer {
        // npm is a node script: the node of the prefix that holds the install runs it.
        Installer::Npm { prefix, .. } => Some(prefix.join("bin")),
        Installer::OpencodeOfficial { bin_dir, .. } => bin_dir.clone(),
        Installer::ClaudeNative { .. } | Installer::CharioxSetup(_) => None,
    };
    if let Some(bin_dir) = extra_bin_dir {
        let path = std::env::var_os("PATH").unwrap_or_default();
        let directories = std::iter::once(bin_dir).chain(std::env::split_paths(&path));
        if let Ok(path) = std::env::join_paths(directories) {
            command.env("PATH", path);
        }
    }
    let fields = |result: serde_json::Value| {
        serde_json::json!({
            "component_id": component,
            "version": version,
            "result": result,
        })
    };
    match capture::capture(command, TIME_LIMIT) {
        Ok(output) => {
            crate::logging::info_with_fields(
                "daemon.provider_updates",
                "provider installer ended",
                fields(serde_json::json!({
                    "exit_status": output.status.to_string(),
                    "stdout_tail": tail(&output.stdout),
                    "stderr_tail": tail(&output.stderr),
                })),
            );
            Run::Ended
        }
        Err(CaptureError::TimedOut) => {
            crate::logging::warn_with_fields(
                "daemon.provider_updates",
                "provider installer stopped at its time limit",
                fields(serde_json::json!({ "time_limit_s": TIME_LIMIT.as_secs() })),
            );
            Run::TimedOut
        }
        Err(CaptureError::OutputLimit) => {
            crate::logging::warn_with_fields(
                "daemon.provider_updates",
                "provider installer stopped for writing more output than the kernel keeps",
                fields(serde_json::Value::Null),
            );
            Run::Ended
        }
        Err(CaptureError::Io(error)) => {
            crate::logging::warn_with_fields(
                "daemon.provider_updates",
                "provider installer did not start",
                fields(serde_json::json!({ "error": error.to_string() })),
            );
            Run::NotStarted
        }
    }
}

fn command(installer: &Installer, version: &str) -> std::process::Command {
    match installer {
        Installer::Npm { prefix, package } => {
            // The npm of the node that installed the package sits beside it; else the user's own.
            let beside = prefix.join("bin/npm");
            let npm: OsString = if beside.is_file() {
                beside.into()
            } else {
                "npm".into()
            };
            let mut command = crate::process_spawn::command(npm);
            command
                .args(["install", "--global", "--prefix"])
                .arg(prefix)
                .arg(format!("{package}@{version}"));
            command
        }
        Installer::ClaudeNative { executable } => {
            // `install <version>` installs the release the person saw; `update` would follow
            // the channel configured in Claude's settings, which may be another release.
            let mut command = crate::process_spawn::command(executable);
            command.args(["install", version]);
            command
        }
        Installer::OpencodeOfficial {
            executable, method, ..
        } => {
            // OpenCode's official updater installs the exact version through the owning manager.
            let mut command = crate::process_spawn::command(executable);
            command.args(["upgrade", version, "--method", method]);
            command
        }
        Installer::CharioxSetup(_) => unreachable!("Chariox Setup updates run in chariox.rs"),
    }
}

/// The installer's own words stay in the kernel log, without any secret they might carry.
fn tail(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(&output[output.len().saturating_sub(LOG_TAIL_BYTES)..]);
    crate::secret_redaction::redact_secrets(&text).into_owned()
}

/// What the person reads when the install does not hold `version` after the update; none when
/// it does. Never a path or the installer's output.
pub(super) fn failure(
    component: ComponentId,
    version: &str,
    run: Run,
    installed: Option<&str>,
) -> Option<String> {
    if installed.is_some_and(|installed| installed == version || super::newer(installed, version)) {
        return None;
    }
    let name = name(component);
    let now = match installed {
        Some(installed) => format!("{name} is on {installed}"),
        None => format!("{name} no longer reports its version"),
    };
    Some(match run {
        Run::NotStarted => format!("The update to {version} could not start its installer: {now}."),
        Run::TimedOut => format!(
            "The update to {version} did not finish within {} minutes: {now}.",
            TIME_LIMIT.as_secs() / 60
        ),
        Run::Ended => format!("The update to {version} did not finish: {now}."),
    })
}

fn name(component: ComponentId) -> &'static str {
    match component {
        ComponentId::Chariox => "Chariox",
        ComponentId::Claude => "Claude Code",
        ComponentId::Codex => "Codex",
        ComponentId::Opencode => "OpenCode",
        ComponentId::Antigravity => "Antigravity",
    }
}
