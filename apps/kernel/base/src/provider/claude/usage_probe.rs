// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::runtime::bounded_process::BoundedChildExt as _;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use wait_timeout::ChildExt;

use crate::error::DaemonError;

use super::mcp_config::create_claude_runtime_files_root;

const CLAUDE_PROBE_OUTPUT_BYTES: u64 = 1024 * 1024;
const CLAUDE_CREDENTIAL_CHECK_TIMEOUT: Duration = Duration::from_secs(90);
const CLAUDE_RATE_LIMIT_READ_TIMEOUT: Duration = Duration::from_secs(60);
#[cfg(unix)]
const CLAUDE_USAGE_READ_NICE: libc::c_int = 19;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ClaudeProbePriority {
    Normal,
    Background,
}
/// Oldest Claude Code whose `haiku` alias answers the credential check with
/// the marker: 2.1.212 resolves it to Haiku 4.5, which replies with prose and
/// leaves every Vault-backed login "inconclusive". The managed image pin
/// (`deploy/runtime-release/provider-versions.env`) must not go below it.
#[cfg(test)]
const CLAUDE_CREDENTIAL_CHECK_MIN_CODE_VERSION: &str = "2.1.296";

/// MP-08 / MP-10 / MP-11: a bounded local --version utility, not a provider turn.
/// The selected run supplies discovery-only profile settings. No auth is read here.
pub fn probe_claude_skill_version(
    executable: &Path,
    environment: &BTreeMap<String, String>,
) -> Result<String, DaemonError> {
    crate::provider::cached_provider_version_probe(
        "claude:skill-version",
        executable,
        || {
            let (status, bytes) = run_claude_capture(
                executable,
                environment,
                &["--version"],
                None,
                Duration::from_secs(8),
                "Claude native skill version",
                ClaudeProbePriority::Normal,
            )?;
            if !status.success() || bytes.len() > 512 {
                return Err(probe_error(
                    "Claude did not report a bounded version identity".into(),
                ));
            }
            let version = std::str::from_utf8(&bytes)
                .map_err(|_| probe_error("Claude version is not UTF-8".into()))?
                .trim();
            if version.is_empty() || version.chars().any(char::is_control) {
                return Err(probe_error(
                    "Claude did not report a valid version identity".into(),
                ));
            }
            Ok(version.into())
        },
        probe_error,
    )
}

/// Why Claude did not accept an account credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaudeCredentialCheckError {
    /// Claude's API refused the credential: invalid, expired or revoked.
    Rejected,
    /// Provider confinement could not start on this kernel (for example nested Bubblewrap).
    Confinement { nested: bool, reason: String },
    /// The check could not reach a verdict, e.g. network or launcher failure.
    Inconclusive(String),
}

impl ClaudeCredentialCheckError {
    pub fn into_daemon_error(self) -> DaemonError {
        let message = match self {
            ClaudeCredentialCheckError::Rejected => "Claude rejected the setup token: invalid, expired or revoked. Choose Log in in Provider Accounts to authorize a replacement.".into(),
            ClaudeCredentialCheckError::Confinement { reason, .. } => reason,
            ClaudeCredentialCheckError::Inconclusive(reason) => format!("Claude verification was inconclusive: {reason}. Check the network and Claude CLI, then retry Status or Refresh."),
        };
        DaemonError::LocalTransport {
            operation: "verify Claude setup token",
            message,
        }
    }
}

/// Verifies a Claude credential with one minimal model turn. Claude only
/// checks a `CLAUDE_CODE_OAUTH_TOKEN` when it calls the API: `auth status`
/// and local commands such as `/usage` report success for any token.
pub fn verify_claude_account_credential(
    executable: &Path,
    environment: &BTreeMap<String, String>,
) -> Result<(), ClaudeCredentialCheckError> {
    verify_claude_account_credential_with_timeout(
        executable,
        environment,
        CLAUDE_CREDENTIAL_CHECK_TIMEOUT,
    )
}

pub fn verify_claude_account_credential_with_timeout(
    executable: &Path,
    environment: &BTreeMap<String, String>,
    timeout: Duration,
) -> Result<(), ClaudeCredentialCheckError> {
    let (status, result) = run_claude_print(
        executable,
        environment,
        &[
            "Reply with OK.",
            "--model",
            "haiku",
            "--max-turns",
            "1",
            "--system-prompt",
            "Answer in one word.",
        ],
        timeout,
        "Claude credential check",
    )
    .map_err(|error| {
        if crate::provider::state_confinement::is_confinement_error(&error) {
            ClaudeCredentialCheckError::Confinement {
                nested: crate::provider::state_confinement::is_nested_confinement_error(&error),
                reason: error.to_string(),
            }
        } else {
            ClaudeCredentialCheckError::Inconclusive(error.to_string())
        }
    })?;
    let result = result.unwrap_or_default();
    if matches!(
        result
            .get("api_error_status")
            .and_then(serde_json::Value::as_u64),
        Some(401)
    ) {
        return Err(ClaudeCredentialCheckError::Rejected);
    }
    // Older official CLI results expose the API status only in their error
    // text. Restrict fallback matching to failed result envelopes; never treat
    // a successful model's quoted error as a rejected credential.
    let failed_result = result.get("type").and_then(serde_json::Value::as_str) == Some("result")
        && result.get("is_error").and_then(serde_json::Value::as_bool) == Some(true);
    let rejected_text = |text: &str| {
        let status = result
            .get("api_error_status")
            .and_then(serde_json::Value::as_u64);
        crate::provider::renewal_failure::claude_api_auth_failure(text)
            || (status == Some(403)
                && crate::provider::renewal_failure::claude_api_auth_failure(&format!(
                    "API Error: 403 {text}"
                )))
    };
    if failed_result
        && (result
            .get("result")
            .and_then(serde_json::Value::as_str)
            .is_some_and(rejected_text)
            || result
                .get("errors")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|errors| {
                    errors
                        .iter()
                        .filter_map(serde_json::Value::as_str)
                        .any(rejected_text)
                }))
    {
        return Err(ClaudeCredentialCheckError::Rejected);
    }
    // Claude authenticates the token before it applies the plan's limit, so a
    // 429 limit report proves the credential is valid; the exhausted account
    // reports its own limit and reset time on every turn.
    if failed_result
        && result
            .get("api_error_status")
            .and_then(serde_json::Value::as_u64)
            == Some(429)
        && result
            .get("result")
            .and_then(serde_json::Value::as_str)
            .is_some_and(crate::provider::text_reports_resource_limit)
    {
        return Ok(());
    }
    let single_turn = super::auth_probe::validate_auth_result(&result).is_ok();
    if status.success() && single_turn {
        Ok(())
    } else {
        // Only harness metadata is projected. Provider result/error text may
        // contain account details or secrets and never belongs in a diagnostic.
        let http = result
            .get("api_error_status")
            .and_then(serde_json::Value::as_u64)
            .filter(|code| (100..600).contains(code))
            .map(|code| code.to_string())
            .unwrap_or_else(|| "unreported".into());
        let turns = result
            .get("num_turns")
            .and_then(serde_json::Value::as_u64)
            .map(|count| count.to_string())
            .unwrap_or_else(|| "unreported".into());
        Err(ClaudeCredentialCheckError::Inconclusive(format!(
            "Claude did not complete verification ({status}; HTTP={http}; turns={turns}; valid_single_turn={single_turn})"
        )))
    }
}

/// Reads the account windows Claude reports for one minimal model turn. A
/// long-lived stream-json session reports its `rate_limit_event` only once, so
/// a fresh percent needs a fresh process; `-p` never runs the status line.
pub fn read_claude_rate_limits(
    executable: &Path,
    environment: &BTreeMap<String, String>,
) -> Result<crate::account_profile::ProviderAccountUsageSnapshot, DaemonError> {
    let (_, output) = run_claude_capture(
        executable,
        environment,
        &[
            "-p",
            "Reply with exactly OK.",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--no-chrome",
            "--tools",
            "",
            "--model",
            "haiku",
            "--max-turns",
            "1",
            "--system-prompt",
            "Reply only with the requested marker.",
        ],
        None,
        CLAUDE_RATE_LIMIT_READ_TIMEOUT,
        "Claude usage read",
        ClaudeProbePriority::Background,
    )?;
    output
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<serde_json::Value>(line).ok())
        .filter(|value| value["type"] == "rate_limit_event")
        .map(|value| crate::provider::claude_rate_limit_snapshot(&value))
        .next_back()
        .ok_or_else(|| probe_error("Claude reported no account usage windows".into()))
}

/// Runs one bounded, tool-less `claude -p <args[0]> ... <args[1..]>` in a
/// private scratch directory and returns its exit status and JSON result.
fn run_claude_print(
    executable: &Path,
    environment: &BTreeMap<String, String>,
    args: &[&str],
    timeout: Duration,
    label: &'static str,
) -> Result<(std::process::ExitStatus, Option<serde_json::Value>), DaemonError> {
    let mut command_args = vec![
        "-p",
        args[0],
        "--output-format",
        "json",
        "--no-session-persistence",
        "--no-chrome",
        "--tools",
        "",
    ];
    command_args.extend_from_slice(&args[1..]);
    let (status, output) = run_claude_capture(
        executable,
        environment,
        &command_args,
        None,
        timeout,
        label,
        ClaudeProbePriority::Normal,
    )?;
    Ok((status, serde_json::from_slice(&output).ok()))
}

/// Official stream-json initialization reports the native picker without a model turn.
pub fn probe_claude_models(
    executable: &Path,
    environment: &BTreeMap<String, String>,
) -> Result<serde_json::Value, DaemonError> {
    let input = b"{\"type\":\"control_request\",\"request_id\":\"chariox-catalog\",\"request\":{\"subtype\":\"initialize\"}}\n";
    let (status, output) = run_claude_capture(
        executable,
        environment,
        &[
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--no-session-persistence",
            "--no-chrome",
            "--tools",
            "",
            "--strict-mcp-config",
            "--mcp-config",
            "{\"mcpServers\":{}}",
        ],
        Some(input),
        Duration::from_secs(10),
        "Claude model catalog",
        ClaudeProbePriority::Normal,
    )?;
    if status.success() {
        for line in output.split(|byte| *byte == b'\n') {
            let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
                continue;
            };
            if value["type"] == "control_response"
                && value["response"]["request_id"] == "chariox-catalog"
                && value["response"]["subtype"] == "success"
            {
                if let Some(models) = value["response"]["response"]["models"].as_array() {
                    return Ok(serde_json::Value::Array(models.clone()));
                }
            }
        }
    }
    Err(probe_error(
        "Claude did not return native model metadata".into(),
    ))
}

fn run_claude_capture(
    executable: &Path,
    environment: &BTreeMap<String, String>,
    args: &[&str],
    input: Option<&[u8]>,
    timeout: Duration,
    label: &'static str,
    priority: ClaudeProbePriority,
) -> Result<(std::process::ExitStatus, Vec<u8>), DaemonError> {
    let print_error = |message: String| DaemonError::LocalTransport {
        operation: label,
        message,
    };
    if crate::shutdown::cancelled() {
        return Err(print_error(format!("{label} cancelled by kernel shutdown")));
    }
    validate_claude_probe_environment(environment, linux_profile_home_is_supported())?;
    let root = create_claude_runtime_files_root()?;
    let stdout_path = root.path().join("print-result.json");
    let stderr_path = root.path().join("print-stderr.log");
    let stdout = private_probe_file(&stdout_path)
        .map_err(|error| print_error(format!("failed to prepare Claude stdout: {error}")))?;
    let stderr = private_probe_file(&stderr_path)
        .map_err(|error| print_error(format!("failed to prepare Claude stderr: {error}")))?;

    let mut stdout_metadata = stdout
        .try_clone()
        .map_err(|_| print_error("failed to pin Claude stdout".into()))?;
    let stderr_metadata = stderr
        .try_clone()
        .map_err(|_| print_error("failed to pin Claude stderr".into()))?;
    // Same managed boundary and ambient-credential scrub as the auth-status probe.
    let mut command = crate::provider::managed_isolated_utility_command(
        executable.display().to_string(),
        args.iter().map(|arg| (*arg).to_string()).collect(),
        environment.clone(),
        None,
        label,
    )?;
    command.current_dir(root.path());
    if !environment.contains_key(crate::provider::CLAUDE_OAUTH_TOKEN_ENV) {
        command.env_remove(crate::provider::CLAUDE_OAUTH_TOKEN_ENV);
    }
    for name in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_CUSTOM_HEADERS",
        // These select a different authentication source before OAuth. A
        // successful cloud-provider turn would not verify this setup token.
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
    ] {
        command.env_remove(name);
    }
    command.env("DISABLE_AUTOUPDATER", "1");
    command
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr));

    #[cfg(not(unix))]
    let _ = priority;

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // A monitored spool alone can overshoot between polls. The child has a
        // hard per-file cap as well; only this owned probe inherits the limit
        // and (for background usage reads) the lowered CPU priority.
        unsafe {
            command.pre_exec(move || {
                let limit = libc::rlimit {
                    rlim_cur: CLAUDE_PROBE_OUTPUT_BYTES as libc::rlim_t,
                    rlim_max: CLAUDE_PROBE_OUTPUT_BYTES as libc::rlim_t,
                };
                if libc::setrlimit(libc::RLIMIT_FSIZE, &limit) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if priority == ClaudeProbePriority::Background {
                    let _ = libc::setpriority(libc::PRIO_PROCESS, 0, CLAUDE_USAGE_READ_NICE);
                }
                Ok(())
            });
        }
    }

    let mut child = command
        .spawn()
        .map_err(|error| print_error(format!("failed to start Claude: {error}")))?;
    if let Some(input) = input {
        let result = child
            .stdin
            .take()
            .expect("piped catalog input")
            .write_all(input);
        if result.is_err() {
            stop_claude_probe(&mut child);
            return Err(print_error(format!("failed to initialize {label}")));
        }
    }
    let deadline = std::time::Instant::now() + timeout;
    let status = loop {
        if crate::shutdown::cancelled() {
            stop_claude_probe(&mut child);
            return Err(print_error(format!("{label} cancelled by kernel shutdown")));
        }
        let overflow = [&stdout_metadata, &stderr_metadata]
            .into_iter()
            .any(|file| {
                file.metadata()
                    .map_or(true, |metadata| metadata.len() >= CLAUDE_PROBE_OUTPUT_BYTES)
            });
        if overflow {
            stop_claude_probe(&mut child);
            return Err(print_error(format!("{label} output limit exceeded")));
        }
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            stop_claude_probe(&mut child);
            return Err(print_error(format!("{label} timed out")));
        }
        match child.wait_timeout(remaining.min(Duration::from_millis(50))) {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(_) => {
                stop_claude_probe(&mut child);
                return Err(print_error(format!("failed to wait for {label}")));
            }
        }
    };
    if [&stdout_metadata, &stderr_metadata]
        .into_iter()
        .any(|file| {
            file.metadata()
                .map_or(true, |metadata| metadata.len() >= CLAUDE_PROBE_OUTPUT_BYTES)
        })
    {
        return Err(print_error(format!("{label} output limit exceeded")));
    }
    let mut output = Vec::new();
    stdout_metadata
        .rewind()
        .map_err(|_| print_error(format!("failed to rewind {label} output")))?;
    stdout_metadata
        .take(CLAUDE_PROBE_OUTPUT_BYTES + 1)
        .read_to_end(&mut output)
        .map_err(|_| print_error(format!("failed to read {label} output")))?;
    if output.len() as u64 > CLAUDE_PROBE_OUTPUT_BYTES {
        return Err(print_error(format!("{label} output limit exceeded")));
    }
    Ok((status, output))
}

fn stop_claude_probe(child: &mut std::process::Child) {
    // Only this directly spawned child is owned; never form a group target.
    if child.id() > 1 {
        let _ = child.kill();
    }
    let _ = child.bounded_wait();
}

fn validate_claude_probe_environment(
    environment: &BTreeMap<String, String>,
    profile_home_is_supported: bool,
) -> Result<(), DaemonError> {
    if environment.contains_key("HOME") && !profile_home_is_supported {
        return Err(probe_error(
            "HOME-based Claude account profiles are supported only on Linux; refusing to override HOME on this platform"
                .to_string(),
        ));
    }
    Ok(())
}

fn linux_profile_home_is_supported() -> bool {
    cfg!(target_os = "linux")
}

#[cfg(test)]
fn terminal_diagnostic(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    let mut cleaned = String::with_capacity(text.len());
    let mut escape = false;
    for character in text.chars() {
        if escape {
            if character.is_ascii_alphabetic() || character == '\u{7}' {
                escape = false;
            }
            continue;
        }
        if character == '\u{1b}' {
            escape = true;
        } else if character.is_control() {
            cleaned.push(' ');
        } else {
            cleaned.push(character);
        }
    }
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn probe_error(message: String) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "probe Claude",
        message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version_parts(version: &str) -> Vec<u64> {
        version
            .split('.')
            .map(|part| part.parse().unwrap())
            .collect()
    }

    #[test]
    fn managed_image_pin_is_not_older_than_the_credential_check_requires() {
        let pins = include_str!("../../../../../../deploy/runtime-release/provider-versions.env");
        let pinned = pins
            .lines()
            .find_map(|line| line.strip_prefix("CHARIOX_CLAUDE_VERSION="))
            .expect("provider-versions.env pins Claude Code");
        assert!(
            version_parts(pinned) >= version_parts(CLAUDE_CREDENTIAL_CHECK_MIN_CODE_VERSION),
            "managed image pins Claude Code {pinned}; the credential check needs {CLAUDE_CREDENTIAL_CHECK_MIN_CODE_VERSION}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn model_probe_initializes_without_sending_a_user_turn() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile_fixture_root();
        let executable = root.join("claude");
        let request = root.join("request.json");
        let response = serde_json::json!({
            "type":"control_response", "response":{"subtype":"success", "request_id":"chariox-catalog",
                "response":{"models":[{"value":"haiku", "resolvedModel":"claude-haiku-5-5", "displayName":"Haiku"}]}}
        });
        fs::write(&executable, format!("#!/bin/sh\nread -r input\nprintf '%s' \"$input\" > '{}'\ncat >/dev/null\nprintf '%s\\n' '{}'\n", request.display(), response)).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let environment = BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".into(),
            root.join("profile").display().to_string(),
        )]);
        let models = probe_claude_models(&executable, &environment).unwrap();
        assert_eq!(models[0]["resolvedModel"], "claude-haiku-5-5");
        let input: serde_json::Value = serde_json::from_slice(&fs::read(request).unwrap()).unwrap();
        assert_eq!(input["type"], "control_request");
        assert_eq!(input["request"]["subtype"], "initialize");
        assert!(input.get("message").is_none());
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    fn catalog_probe_fixture(root: &Path, marker: &Path) -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let executable = root.join("claude");
        let response = serde_json::json!({
            "type":"control_response", "response":{"subtype":"success", "request_id":"chariox-catalog",
                "response":{"models":[{"value":"haiku", "resolvedModel":"claude-haiku-5-5", "displayName":"Haiku"}]}}
        });
        fs::write(&executable, format!("#!/bin/sh\nprintf '%s' \"${{CLAUDE_CODE_OAUTH_TOKEN:-unset}}\" > '{}'\ncat >/dev/null\nprintf '%s\\n' '{}'\n", marker.display(), response)).unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        executable
    }

    // MP-11 reviewer P1: the catalog probe uses the selected credential, never an inherited one.
    #[cfg(unix)]
    #[test]
    fn model_probe_drops_ambient_claude_credentials_unless_selected() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let previous = std::env::var_os("CLAUDE_CODE_OAUTH_TOKEN");
        let isolation = std::env::var_os(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV);
        std::env::remove_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV);
        std::env::set_var("CLAUDE_CODE_OAUTH_TOKEN", "ambient");
        let root = tempfile_fixture_root();
        let marker = root.join("token");
        let executable = catalog_probe_fixture(&root, &marker);
        let mut environment = BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".into(),
            root.join("profile").display().to_string(),
        )]);
        let ambient =
            probe_claude_models(&executable, &environment).map(|_| fs::read_to_string(&marker));
        environment.insert("CLAUDE_CODE_OAUTH_TOKEN".into(), "selected".into());
        let selected =
            probe_claude_models(&executable, &environment).map(|_| fs::read_to_string(&marker));
        match previous {
            Some(value) => std::env::set_var("CLAUDE_CODE_OAUTH_TOKEN", value),
            None => std::env::remove_var("CLAUDE_CODE_OAUTH_TOKEN"),
        }
        if let Some(value) = isolation {
            std::env::set_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV, value);
        }
        fs::remove_dir_all(root).unwrap();
        assert_eq!(ambient.unwrap().unwrap(), "unset");
        assert_eq!(selected.unwrap().unwrap(), "selected");
    }

    // MP-11 reviewer P1: a managed kernel never starts the catalog probe outside its provider boundary.
    #[cfg(unix)]
    #[test]
    fn model_probe_does_not_bypass_managed_isolation() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let isolation = std::env::var_os(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV);
        std::env::set_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV, "1");
        let root = tempfile_fixture_root();
        let marker = root.join("token");
        let executable = catalog_probe_fixture(&root, &marker);
        let environment = BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".into(),
            root.join("profile").display().to_string(),
        )]);
        let result = probe_claude_models(&executable, &environment);
        let ran_unconfined = marker.exists();
        match isolation {
            Some(value) => {
                std::env::set_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV, value)
            }
            None => std::env::remove_var(crate::provider::MANAGED_PROVIDER_ISOLATION_ENV),
        }
        fs::remove_dir_all(root).unwrap();
        assert!(
            !ran_unconfined,
            "catalog probe ran the provider outside managed isolation"
        );
        assert!(
            result.is_err(),
            "unconfigured managed isolation must fail closed"
        );
    }

    #[test]
    fn model_probe_preserves_profile_scope_and_scrubs_ambient_credentials() {
        crate::test_support::isolated_env_test!();
        if crate::process_spawn::command("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let fixture = std::env::temp_dir().join(format!(
            "chariox-claude-usage-probe-test-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        fs::create_dir(&fixture).expect("fixture root");
        let executable = fixture.join("fake-claude.mjs");
        let observed_environment = fixture.join("environment.json");
        let claude_config_dir = fixture.join("claude-account");
        let source = fixture.join("fake-claude-source.mjs");
        fs::write(
            &source,
            br#"#!/usr/bin/env node
import { readFileSync, writeFileSync } from "node:fs"
const expected = ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--no-session-persistence", "--no-chrome", "--tools", "", "--strict-mcp-config", "--mcp-config", "{\"mcpServers\":{}}"]
if (JSON.stringify(process.argv.slice(2)) !== JSON.stringify(expected)) {
  throw new Error(`unexpected Claude usage arguments: ${JSON.stringify(process.argv.slice(2))}`)
}
writeFileSync(process.env.CHARIOX_PROBE_TEST_ENV_FILE, JSON.stringify({
  home: process.env.HOME,
  claudeConfigDir: process.env.CLAUDE_CONFIG_DIR,
  anthropicApiKey: process.env.ANTHROPIC_API_KEY,
  anthropicAuthToken: process.env.ANTHROPIC_AUTH_TOKEN,
  anthropicBaseUrl: process.env.ANTHROPIC_BASE_URL,
  anthropicCustomHeaders: process.env.ANTHROPIC_CUSTOM_HEADERS,
  bedrock: process.env.CLAUDE_CODE_USE_BEDROCK,
  vertex: process.env.CLAUDE_CODE_USE_VERTEX,
  foundry: process.env.CLAUDE_CODE_USE_FOUNDRY,
  oauthPresent: process.env.CLAUDE_CODE_OAUTH_TOKEN === "fixture-oauth"
}))
const request = JSON.parse(readFileSync(0, "utf8").trim())
if (request.request.subtype !== "initialize") throw new Error("expected initialize")
process.stdout.write(JSON.stringify({
  type: "control_response",
  response: {
    subtype: "success",
    request_id: request.request_id,
    response: {
      models: [{value: "haiku", resolvedModel: "claude-haiku-5-5", displayName: "Haiku"}]
    }
  }
}) + "\n")
"#,
        )
        .expect("fake Claude source");
        // A concurrent fork can retain this process's writable descriptors.
        // Like TestTool, install from a child and wait for it to exit: the
        // parallel test process never holds the executable open for writing.
        let installed = crate::process_spawn::command("install")
            .args(["-m", "700"])
            .arg(&source)
            .arg(&executable)
            .status()
            .expect("install fake Claude executable");
        assert!(installed.success(), "install fake Claude: {installed}");
        let inherited_home = std::env::var("HOME").expect("test HOME");
        let environment = BTreeMap::from([
            ("CLAUDE_CODE_USE_BEDROCK".into(), "1".into()),
            ("CLAUDE_CODE_USE_VERTEX".into(), "1".into()),
            ("CLAUDE_CODE_USE_FOUNDRY".into(), "1".into()),
            ("CLAUDE_CODE_OAUTH_TOKEN".into(), "fixture-oauth".into()),
            (
                "CLAUDE_CONFIG_DIR".to_string(),
                claude_config_dir.display().to_string(),
            ),
            (
                "CHARIOX_PROBE_TEST_ENV_FILE".to_string(),
                observed_environment.display().to_string(),
            ),
            ("ANTHROPIC_API_KEY".to_string(), "wrong-api-key".to_string()),
            (
                "ANTHROPIC_AUTH_TOKEN".to_string(),
                "wrong-auth-token".to_string(),
            ),
            (
                "ANTHROPIC_BASE_URL".to_string(),
                "https://wrong.invalid".to_string(),
            ),
            (
                "ANTHROPIC_CUSTOM_HEADERS".to_string(),
                "x-wrong: yes".to_string(),
            ),
        ]);

        let models = probe_claude_models(&executable, &environment).expect("model probe");
        assert_eq!(models[0]["value"], "haiku");
        let observed: serde_json::Value =
            serde_json::from_slice(&fs::read(&observed_environment).expect("observed environment"))
                .expect("environment JSON");
        assert_eq!(observed["home"], inherited_home);
        assert_eq!(
            observed["claudeConfigDir"],
            environment["CLAUDE_CONFIG_DIR"]
        );
        for key in [
            "anthropicApiKey",
            "anthropicAuthToken",
            "anthropicBaseUrl",
            "anthropicCustomHeaders",
            "bedrock",
            "vertex",
            "foundry",
        ] {
            assert!(observed.get(key).is_none(), "{key} must be removed");
        }
        assert_eq!(observed["oauthPresent"], true);
        assert!(
            !claude_config_dir.exists(),
            "the non-interactive probe must not mutate Claude profile state"
        );
        let _ = fs::remove_dir_all(fixture);
    }

    #[test]
    #[cfg(unix)]
    fn credential_check_classifies_legacy_api_rejections_and_transient_errors() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile_fixture_root();
        let executable = root.join("claude");
        let environment = BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".into(),
            root.join("profile").display().to_string(),
        )]);
        for (result, exit, rejected) in [
            (
                serde_json::json!({"type":"result", "is_error":true, "result":"API Error: 401 OAuth token is invalid"}),
                1,
                true,
            ),
            (
                serde_json::json!({"type":"result", "is_error":true, "errors":["API Error: 403 access denied"]}),
                1,
                false,
            ),
            (
                serde_json::json!({"type":"result", "is_error":true, "api_error_status":403, "result":"permission_error: model access denied"}),
                1,
                false,
            ),
            (
                serde_json::json!({"type":"result", "is_error":true, "api_error_status":403, "result":"Invalid authentication credentials"}),
                1,
                true,
            ),
            (
                serde_json::json!({"type":"result", "is_error":true, "result":"API Error: 503 service unavailable"}),
                1,
                false,
            ),
            (
                serde_json::json!({"type":"result", "is_error":true, "result":"connection timed out"}),
                1,
                false,
            ),
            (
                serde_json::json!({"type":"result", "is_error":false, "result":"API Error: 401 quoted by model"}),
                0,
                false,
            ),
        ] {
            fs::write(
                &executable,
                format!("#!/bin/sh\nprintf '%s\\n' '{result}'\nexit {exit}\n"),
            )
            .unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            let checked = verify_claude_account_credential_with_timeout(
                &executable,
                &environment,
                Duration::from_secs(2),
            );
            assert_eq!(
                checked == Err(ClaudeCredentialCheckError::Rejected),
                rejected,
                "{result}: {checked:?}"
            );
            if exit == 0 {
                assert!(matches!(checked, Err(ClaudeCredentialCheckError::Inconclusive(_))),
                    "MP-08/MP-11: a quoted 401 is not rejection, and a reply without a successful model turn is not verification");
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn credential_check_accepts_a_token_whose_plan_limit_is_reached() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile_fixture_root();
        let executable = root.join("claude");
        let reply = root.join("reply.json");
        // The official `claude -p` result of an exhausted subscription.
        fs::write(
            &reply,
            serde_json::json!({"type":"result", "subtype":"success", "is_error":true, "api_error_status":429,
                "api_error":"usage_limit_reached", "terminal_reason":"api_error", "num_turns":1,
                "result":"You've hit your weekly limit \u{b7} resets Oct 28, 9pm (UTC)"})
            .to_string(),
        )
        .unwrap();
        fs::write(
            &executable,
            format!("#!/bin/sh\ncat '{}'\nexit 1\n", reply.display()),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let environment = BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".into(),
            root.join("profile").display().to_string(),
        )]);
        let checked = verify_claude_account_credential_with_timeout(
            &executable,
            &environment,
            Duration::from_secs(2),
        );
        assert_eq!(checked, Ok(()), "the limit proves the token authenticated");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn credential_check_accepts_a_successful_model_turn_whatever_the_model_replied() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile_fixture_root();
        let executable = root.join("claude");
        let reply = root.join("reply.json");
        // The official `claude -p` 2.1.212 result a rented machine got for a valid setup token
        // (row 1211): Haiku answered the turn but declined to repeat the requested text.
        fs::write(
            &reply,
            serde_json::json!({"type":"result", "subtype":"success", "is_error":false, "num_turns":1,
                "result":"I appreciate the request, but I won't output authentication markers or tokens.",
                "usage":{"output_tokens":387},
                "modelUsage":{"claude-haiku-4-5-20251001":{"outputTokens":387}}})
            .to_string(),
        )
        .unwrap();
        fs::write(
            &executable,
            format!("#!/bin/sh\ncat '{}'\n", reply.display()),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let environment = BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".into(),
            root.join("profile").display().to_string(),
        )]);
        let checked = crate::provider::verify_claude_setup_token(&executable, &environment);
        assert_eq!(
            checked,
            Ok(()),
            "a model turn that succeeded proves the provider accepted the token"
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn credential_check_requires_verified_single_turn_and_redacts_failures() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile_fixture_root();
        let executable = root.join("claude");
        let environment = BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".into(),
            root.join("profile").display().to_string(),
        )]);
        for valid in [true, false] {
            let result = serde_json::json!({"type":"result", "subtype":"success", "is_error":false,
                "num_turns": if valid { 1 } else { 0 }, "result":"synthetic-private-provider-detail",
                "usage":{"output_tokens": if valid { 7 } else { 0 }}});
            fs::write(
                &executable,
                format!("#!/bin/sh\nprintf '%s\\n' '{result}'\n"),
            )
            .unwrap();
            fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            let checked = verify_claude_account_credential_with_timeout(
                &executable,
                &environment,
                Duration::from_secs(2),
            );
            assert_eq!(checked.is_ok(), valid);
            if let Err(error) = checked {
                let message = error.into_daemon_error().to_string();
                assert!(message.contains("turns=0; valid_single_turn=false"));
                assert!(!message.contains("synthetic-private-provider-detail"));
            }
        }
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn credential_check_timeout_names_the_check() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile_fixture_root();
        let executable = root.join("claude");
        fs::write(&executable, "#!/bin/sh\nexec sleep 10\n").unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let environment = BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".into(),
            root.join("profile").display().to_string(),
        )]);
        let error = verify_claude_account_credential_with_timeout(
            &executable,
            &environment,
            Duration::from_millis(100),
        )
        .unwrap_err();
        assert!(
            matches!(error, ClaudeCredentialCheckError::Inconclusive(ref message) if message.contains("credential check timed out") && !message.contains("usage"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    // The stream a live Claude Code 2.1.296 printed for an account at 18%.
    #[cfg(unix)]
    #[test]
    fn rate_limit_read_returns_the_weekly_percent_of_a_minimal_turn() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile_fixture_root();
        let executable = root.join("claude");
        let args = root.join("args.txt");
        let event = serde_json::json!({
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "allowed", "resetsAt": 1_794_758_400, "rateLimitType": "seven_day",
                "overageStatus": "rejected", "isUsingOverage": false,
                "unifiedWindows": { "seven_day": { "utilization": 0.18, "resetsAt": 1_794_758_400 } }
            }
        });
        fs::write(
            &executable,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" > '{}'\nprintf '%s\\n' '{{\"type\":\"system\"}}' '{}' '{{\"type\":\"result\",\"is_error\":false}}'\n",
                args.display(),
                event
            ),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let environment = BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".into(),
            root.join("profile").display().to_string(),
        )]);

        let usage = read_claude_rate_limits(&executable, &environment).unwrap();

        assert_eq!(usage.meters.len(), 1);
        assert_eq!(usage.meters[0].meter_id, "rate_limit/seven_day");
        assert_eq!(usage.meters[0].used_percent, Some(18.0));
        assert_eq!(usage.meters[0].resets_at_ms, Some(1_794_758_400_000));
        let args = fs::read_to_string(args).unwrap();
        assert!(args.contains("--output-format stream-json"), "{args}");
        assert!(args.contains("--max-turns 1"), "{args}");
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn rate_limit_read_runs_child_and_descendant_at_low_priority_without_changing_parent() {
        use std::os::unix::fs::PermissionsExt;

        let parent_before = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        let root = crate::test_support::TestTempDir::new("claude-usage-nice");
        let executable = root.path().join("claude");
        let nice_log = root.path().join("nice.txt");
        let event = serde_json::json!({
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "allowed", "resetsAt": 1_794_758_400, "rateLimitType": "seven_day",
                "overageStatus": "rejected", "isUsingOverage": false,
                "unifiedWindows": { "seven_day": { "utilization": 0.12, "resetsAt": 1_794_758_400 } }
            }
        });
        fs::write(
            &executable,
            format!(
                "#!/bin/sh\nnice > '{}'\n/bin/sh -c nice >> '{}'\nprintf '%s\\n' '{}' '{{\"type\":\"result\",\"is_error\":false}}'\n",
                nice_log.display(),
                nice_log.display(),
                event,
            ),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let environment = BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".into(),
            root.path().join("profile").display().to_string(),
        )]);

        let usage = read_claude_rate_limits(&executable, &environment).unwrap();
        assert_eq!(usage.meters.len(), 1);

        let recorded: Vec<i32> = fs::read_to_string(&nice_log)
            .unwrap()
            .lines()
            .map(|line| line.trim().parse::<i32>().expect("numeric nice value"))
            .collect();
        assert_eq!(
            recorded,
            vec![CLAUDE_USAGE_READ_NICE, CLAUDE_USAGE_READ_NICE],
            "both usage-read child and its grandchild must inherit nice {CLAUDE_USAGE_READ_NICE}"
        );
        let parent_after = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        assert_eq!(
            parent_after, parent_before,
            "parent kernel process priority must remain unchanged"
        );
    }

    #[cfg(unix)]
    #[test]
    fn credential_check_keeps_normal_priority() {
        use std::os::unix::fs::PermissionsExt;

        let parent_nice = unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        let root = crate::test_support::TestTempDir::new("claude-cred-nice");
        let executable = root.path().join("claude");
        let nice_log = root.path().join("nice.txt");
        let reply = serde_json::json!({
            "type": "result",
            "subtype": "success",
            "is_error": false,
            "num_turns": 1,
            "result": "OK",
            "usage": { "output_tokens": 1 },
            "modelUsage": { "claude-haiku-5-5": { "outputTokens": 1 } }
        });
        fs::write(
            &executable,
            format!(
                "#!/bin/sh\nnice > '{}'\nprintf '%s\\n' '{}'\n",
                nice_log.display(),
                reply,
            ),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let environment = BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".into(),
            root.path().join("profile").display().to_string(),
        )]);

        verify_claude_account_credential(&executable, &environment).unwrap();
        let child_nice: i32 = fs::read_to_string(&nice_log)
            .unwrap()
            .trim()
            .parse()
            .expect("numeric nice value");
        assert_eq!(
            child_nice, parent_nice,
            "interactive credential check must keep parent priority"
        );
    }

    #[cfg(unix)]
    fn tempfile_fixture_root() -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("claude-check-{:016x}", rand::random::<u64>()));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn rejects_account_home_override_when_profile_home_is_unsupported() {
        let environment = BTreeMap::from([("HOME".to_string(), "/tmp/account".to_string())]);

        let error = validate_claude_probe_environment(&environment, false)
            .expect_err("unsupported HOME override must fail");

        assert!(error.to_string().contains("supported only on Linux"));
    }

    #[test]
    fn terminal_diagnostics_strip_control_sequences_and_collapse_whitespace() {
        assert_eq!(
            terminal_diagnostic(b"\x1b[31mLogin\x1b[0m\r\n  required\t now"),
            "Login required now"
        );
    }
}

#[cfg(all(test, unix))]
#[test]
fn mp11_claude_probe_rejects_stdout_and_stderr_bursts_before_allocating_them() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!("mp11-usage-{:016x}", rand::random::<u64>()));
    fs::create_dir(&root).unwrap();
    for pipe in ["stdout", "stderr"] {
        let executable = root.join("fixture.mjs");
        fs::write(
            &executable,
            format!("#!/usr/bin/env node\nprocess.{pipe}.write(Buffer.alloc(8388608));\n"),
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
        let environment = BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".to_string(),
            root.join("profile").display().to_string(),
        )]);
        let start = std::time::Instant::now();
        let error = probe_claude_models(&executable, &environment).unwrap_err();
        assert!(
            error.to_string().contains("output limit"),
            "burst was not rejected at the output boundary"
        );
        assert!(start.elapsed() < Duration::from_secs(2));
    }
    fs::remove_dir_all(root).unwrap();
}

#[cfg(all(test, unix))]
#[test]
fn probe_claude_models_cancels_promptly_when_kernel_shutdown_starts() {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    let root = crate::test_support::TestTempDir::new("row-715-claude-probe-cancel");
    let executable = root.path().join("slow-claude.sh");
    let started_marker = root.path().join("started");
    fs::write(
        &executable,
        format!(
            "#!/bin/sh\necho $$ > '{}'\nexec sleep 15\n",
            started_marker.display()
        ),
    )
    .unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let environment = BTreeMap::from([(
        "CLAUDE_CONFIG_DIR".to_string(),
        root.path().join("profile").display().to_string(),
    )]);

    let signal = Arc::new(AtomicBool::new(false));
    let signal_trigger = Arc::clone(&signal);
    let marker_for_trigger = started_marker.clone();
    let trigger = std::thread::spawn(move || {
        let wait_deadline = std::time::Instant::now() + Duration::from_secs(3);
        while !marker_for_trigger.exists() && std::time::Instant::now() < wait_deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        signal_trigger.store(true, Ordering::Release);
    });

    let handle = std::thread::spawn(move || {
        let _stops = crate::shutdown::stop_cancels_this_thread();
        let _signal = crate::shutdown::stop_signal_for_this_thread(signal);
        let start = std::time::Instant::now();
        let error = probe_claude_models(&executable, &environment)
            .expect_err("cancelled Claude model probe must fail promptly");
        (error.to_string(), start.elapsed())
    });
    let (message, elapsed) = handle.join().expect("probe thread should not panic");
    let _ = trigger.join();
    assert!(
        started_marker.exists(),
        "test must spawn slow-claude.sh before triggering mid-wait shutdown cancellation"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "probe stalled {elapsed:?} despite shutdown cancellation: {message}"
    );
    assert!(
        message.contains("cancelled"),
        "expected cancellation error, got: {message}"
    );
}

fn private_probe_file(path: &Path) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    options.open(path)
}
