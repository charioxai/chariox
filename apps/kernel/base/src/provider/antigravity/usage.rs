//! Official Antigravity CLI account quota reader (`agy usage --json`).
//! Never reads credential files directly and never calls provider HTTP APIs.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;
use wait_timeout::ChildExt;

use crate::account_profile::{
    ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
    ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState, ProviderAccountUsageSnapshot,
};
use crate::error::DaemonError;
use crate::runtime::bounded_process::BoundedChildExt;
use crate::runtime::process_health::terminate_process_tree;
use crate::session::unix_epoch_ms;

use super::{
    antigravity_acp_profile_env, antigravity_provider_env_remove, resolve_antigravity_executable,
    ANTIGRAVITY_APP_DATA_DIR_NAME, ANTIGRAVITY_GEMINI_DIR_ENV,
};

pub const ANTIGRAVITY_USAGE_MANAGEMENT_URL: &str = "https://antigravity.google/";

const ANTIGRAVITY_USAGE_TIMEOUT: Duration = Duration::from_secs(20);
const ANTIGRAVITY_CLI_DATA_DIR_NAME: &str = "antigravity-cli";
const ANTIGRAVITY_USAGE_SOURCE: &str = "antigravity.cli_usage";

/// Read account quota meters for one Antigravity profile through the official
/// `agy usage --json` subcommand.
pub fn read_antigravity_account_usage(
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> Result<ProviderAccountUsageSnapshot, DaemonError> {
    let executable = resolve_antigravity_executable()?;
    read_antigravity_account_usage_with_executable(&executable, account_profile, environment)
}

fn read_antigravity_account_usage_with_executable(
    executable: &Path,
    account_profile: &str,
    environment: &BTreeMap<String, String>,
) -> Result<ProviderAccountUsageSnapshot, DaemonError> {
    let profile_env = antigravity_acp_profile_env(environment);
    let temp_home = prepare_cli_usage_home(environment)?;

    let mut command = Command::new(executable);
    command
        .args(["usage", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for name in antigravity_provider_env_remove(None) {
        command.env_remove(name);
    }
    for name in crate::account_profile::provider_auth_env_vars("antigravity") {
        if !environment.contains_key(*name) {
            command.env_remove(name);
        }
    }
    for (name, value) in &profile_env {
        command.env(name, value);
    }
    if let Some(home) = temp_home.as_ref() {
        command.env("HOME", home.path());
    }

    let mut child = command
        .spawn()
        .map_err(|error| DaemonError::LocalTransport {
            operation: "antigravity_account_usage",
            message: format!("failed to start `agy usage --json`: {error}"),
        })?;

    let mut stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "antigravity_account_usage",
            message: "`agy usage --json` did not expose stdout".to_string(),
        })?;
    let mut stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "antigravity_account_usage",
            message: "`agy usage --json` did not expose stderr".to_string(),
        })?;

    let stdout_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout_pipe.read_to_end(&mut buf);
        buf
    });
    let stderr_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stderr_pipe.read_to_end(&mut buf);
        buf
    });

    let status = match child.wait_timeout(ANTIGRAVITY_USAGE_TIMEOUT) {
        Ok(Some(status)) => status,
        Ok(None) => {
            let _ = terminate_process_tree(child.id());
            let _ = child.kill();
            let _ = child.bounded_wait();
            let _ = stdout_reader.join();
            let _ = stderr_reader.join();
            return Err(DaemonError::LocalTransport {
                operation: "antigravity_account_usage",
                message:
                    "Antigravity took too long to report account usage. Try again in a moment."
                        .to_string(),
            });
        }
        Err(error) => {
            let _ = terminate_process_tree(child.id());
            let _ = child.kill();
            let _ = child.bounded_wait();
            let _ = stdout_reader.join();
            let _ = stderr_reader.join();
            return Err(DaemonError::LocalTransport {
                operation: "antigravity_account_usage",
                message: format!("failed waiting for `agy usage --json`: {error}"),
            });
        }
    };

    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();

    if !status.success() {
        let detail = String::from_utf8_lossy(&stderr);
        let detail = detail.trim();
        let message = if detail.is_empty() {
            format!("`agy usage --json` exited with status {status}")
        } else {
            format!("`agy usage --json` failed: {detail}")
        };
        return Err(DaemonError::LocalTransport {
            operation: "antigravity_account_usage",
            message,
        });
    }

    let payload = parse_stdout_json(&stdout).ok_or_else(|| DaemonError::LocalTransport {
        operation: "antigravity_account_usage",
        message: "`agy usage --json` returned no valid JSON payload".to_string(),
    })?;
    parse_antigravity_usage_json(account_profile, &payload, unix_epoch_ms())
}

/// `agy usage` reads `$HOME/.gemini/antigravity-cli`, whereas Chariox stores
/// Antigravity ACP logins in `<gemini_dir>/antigravity-acp`. Mount the
/// profile's own `antigravity-acp` directory via a temporary symlinked HOME
/// without copying or reading any credential files.
fn prepare_cli_usage_home(
    environment: &BTreeMap<String, String>,
) -> Result<Option<tempfile::TempDir>, DaemonError> {
    let gemini_dir = resolve_profile_gemini_dir(environment);
    let Some(gemini_dir) = gemini_dir else {
        return Ok(None);
    };
    let acp_dir = gemini_dir.join(ANTIGRAVITY_APP_DATA_DIR_NAME);
    let cli_dir = gemini_dir.join(ANTIGRAVITY_CLI_DATA_DIR_NAME);
    let target = if acp_dir.is_dir() {
        acp_dir
    } else if cli_dir.is_dir() {
        cli_dir
    } else {
        return Ok(None);
    };

    #[cfg(unix)]
    {
        let temp_home = tempfile::Builder::new()
            .prefix("chariox-agy-usage-")
            .tempdir()
            .map_err(|error| DaemonError::LocalTransport {
                operation: "antigravity_account_usage",
                message: format!("failed to prepare Antigravity usage home: {error}"),
            })?;
        let dot_gemini = temp_home.path().join(".gemini");
        std::fs::create_dir_all(&dot_gemini).map_err(|error| DaemonError::LocalTransport {
            operation: "antigravity_account_usage",
            message: format!("failed to prepare Antigravity usage .gemini dir: {error}"),
        })?;
        std::os::unix::fs::symlink(&target, dot_gemini.join(ANTIGRAVITY_CLI_DATA_DIR_NAME))
            .map_err(|error| DaemonError::LocalTransport {
                operation: "antigravity_account_usage",
                message: format!("failed to link Antigravity profile for usage read: {error}"),
            })?;
        Ok(Some(temp_home))
    }

    #[cfg(not(unix))]
    {
        let _ = target;
        Ok(None)
    }
}

fn resolve_profile_gemini_dir(environment: &BTreeMap<String, String>) -> Option<PathBuf> {
    if let Some(dir) = environment
        .get(ANTIGRAVITY_GEMINI_DIR_ENV)
        .or_else(|| environment.get("GEMINI_HOME"))
        .map(String::as_str)
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
    {
        return Some(PathBuf::from(dir));
    }
    let home = environment
        .get("HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))?;
    Some(home.join(".gemini"))
}

fn parse_stdout_json(stdout: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(stdout).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(value) = serde_json::from_str::<Value>(text) {
        return Some(value);
    }
    text.lines()
        .rev()
        .map(str::trim)
        .filter(|line| line.starts_with('{'))
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
}

pub fn parse_antigravity_usage_json(
    account_profile: &str,
    payload: &Value,
    observed_at_ms: u64,
) -> Result<ProviderAccountUsageSnapshot, DaemonError> {
    let groups = payload
        .get("command")
        .and_then(|command| command.get("data"))
        .and_then(|data| data.get("groups"))
        .and_then(Value::as_array)
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "antigravity_account_usage",
            message: "`agy usage --json` response did not contain quota groups".to_string(),
        })?;

    let mut meters = Vec::new();
    for group in groups {
        let group_name = group
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let Some(buckets) = group.get("buckets").and_then(Value::as_array) else {
            continue;
        };
        for bucket in buckets {
            if bucket.get("disabled").and_then(Value::as_bool) == Some(true) {
                continue;
            }
            let Some(remaining_fraction) = bucket
                .get("remaining_fraction")
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite() && (0.0..=1.0).contains(value))
            else {
                continue;
            };
            let bucket_id = bucket
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .unwrap_or_default();
            let window = bucket
                .get("window")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            let window_duration_minutes = window_duration_minutes(window, bucket_id);
            let family = quota_family(bucket_id, group_name);
            let meter_id = match window_duration_minutes {
                Some(minutes) => format!("rolling/{minutes}/{family}"),
                None if !bucket_id.is_empty() => format!("rolling/{bucket_id}"),
                None => format!("rolling/{family}"),
            };
            let label = meter_label(family, group_name, window_duration_minutes, bucket);
            let used_percent = ((1.0 - remaining_fraction) * 100.0).clamp(0.0, 100.0);
            let state = if used_percent >= 100.0 {
                ProviderAccountUsageMeterState::Exhausted
            } else if used_percent >= 80.0 {
                ProviderAccountUsageMeterState::Warning
            } else {
                ProviderAccountUsageMeterState::Healthy
            };
            let resets_at_ms = bucket
                .get("reset_time")
                .and_then(Value::as_str)
                .and_then(parse_rfc3339_ms);

            meters.push(ProviderAccountUsageMeter {
                meter_id,
                label,
                service_id: None,
                kind: ProviderAccountUsageMeterKind::RollingLimit,
                scope: ProviderAccountUsageMeterScope::Model,
                used_percent: Some(used_percent),
                used: None,
                remaining: None,
                total: None,
                unit: Some("percent".to_string()),
                window_duration_minutes,
                resets_at_ms,
                state,
                source: ANTIGRAVITY_USAGE_SOURCE.to_string(),
                observed_at_ms,
            });
        }
    }

    if meters.is_empty() {
        return Err(DaemonError::LocalTransport {
            operation: "antigravity_account_usage",
            message: "`agy usage --json` reported no active quota meters".to_string(),
        });
    }

    meters.sort_by(|left, right| {
        left.window_duration_minutes
            .unwrap_or(u64::MAX)
            .cmp(&right.window_duration_minutes.unwrap_or(u64::MAX))
            .then_with(|| left.meter_id.cmp(&right.meter_id))
    });

    Ok(ProviderAccountUsageSnapshot {
        profile_id: account_profile.to_string(),
        provider: "antigravity".to_string(),
        availability: ProviderAccountUsageAvailability::Available,
        meters,
        observed_at_ms: Some(observed_at_ms),
        source: ANTIGRAVITY_USAGE_SOURCE.to_string(),
        management_url: Some(ANTIGRAVITY_USAGE_MANAGEMENT_URL.to_string()),
    })
}

fn window_duration_minutes(window: &str, bucket_id: &str) -> Option<u64> {
    let lower_window = window.to_ascii_lowercase();
    if lower_window == "5h" || bucket_id.ends_with("-5h") {
        return Some(5 * 60);
    }
    if lower_window == "weekly" || lower_window == "7d" || bucket_id.ends_with("-weekly") {
        return Some(7 * 24 * 60);
    }
    if lower_window == "daily" || lower_window == "24h" || bucket_id.ends_with("-daily") {
        return Some(24 * 60);
    }
    None
}

fn quota_family(bucket_id: &str, group_name: &str) -> &'static str {
    let lower_id = bucket_id.to_ascii_lowercase();
    let lower_group = group_name.to_ascii_lowercase();
    if lower_id.starts_with("gemini") || lower_group.contains("gemini") {
        "gemini"
    } else if lower_id.starts_with("3p")
        || lower_group.contains("claude")
        || lower_group.contains("gpt")
    {
        "3p"
    } else {
        "antigravity"
    }
}

fn meter_label(
    family: &str,
    group_name: &str,
    window_minutes: Option<u64>,
    bucket: &Value,
) -> String {
    let prefix = match family {
        "gemini" => "Gemini",
        "3p" => "Claude/GPT",
        _ if !group_name.is_empty() => group_name,
        _ => "Antigravity",
    };
    let window_label = match window_minutes {
        Some(300) => "5-hour",
        Some(10_080) => "weekly",
        Some(1_440) => "daily",
        _ => bucket
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or("quota"),
    };
    format!("{prefix} {window_label}")
}

fn parse_rfc3339_ms(text: &str) -> Option<u64> {
    let parsed = chrono::DateTime::parse_from_rfc3339(text.trim()).ok()?;
    u64::try_from(parsed.timestamp_millis()).ok()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        parse_antigravity_usage_json, read_antigravity_account_usage_with_executable,
        ANTIGRAVITY_USAGE_MANAGEMENT_URL,
    };
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterState,
    };
    use crate::provider::ANTIGRAVITY_GEMINI_DIR_ENV;

    #[test]
    fn parses_real_agy_usage_json_and_skips_disabled_buckets() {
        let payload = json!({
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.574283242225647,
                                    "reset_time": "2026-12-13T12:07:35Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.8800069689750671,
                                    "reset_time": "2026-12-09T21:10:02Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {
                                    "id": "3p-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0,
                                    "reset_time": "2026-12-14T10:04:28Z"
                                },
                                {
                                    "id": "3p-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "disabled": true,
                                    "remaining_fraction": 1
                                }
                            ]
                        }
                    ]
                }
            }
        });

        let snapshot = parse_antigravity_usage_json("default", &payload, 1_796_836_000_000)
            .expect("valid agy usage JSON should parse");
        assert_eq!(snapshot.provider, "antigravity");
        assert_eq!(
            snapshot.availability,
            ProviderAccountUsageAvailability::Available
        );
        assert_eq!(
            snapshot.management_url.as_deref(),
            Some(ANTIGRAVITY_USAGE_MANAGEMENT_URL)
        );
        // Disabled 3p-5h bucket must be omitted rather than emitted as 0% used.
        assert_eq!(snapshot.meters.len(), 3);

        let gemini_5h = snapshot
            .meters
            .iter()
            .find(|meter| meter.meter_id == "rolling/300/gemini")
            .expect("gemini 5h meter");
        assert_eq!(gemini_5h.label, "Gemini 5-hour");
        assert_eq!(gemini_5h.kind, ProviderAccountUsageMeterKind::RollingLimit);
        assert_eq!(gemini_5h.state, ProviderAccountUsageMeterState::Healthy);
        assert!((gemini_5h.used_percent.unwrap() - 11.99930310249329).abs() < 1e-6);
        assert!(gemini_5h.resets_at_ms.is_some());

        let gemini_weekly = snapshot
            .meters
            .iter()
            .find(|meter| meter.meter_id == "rolling/10080/gemini")
            .expect("gemini weekly meter");
        assert_eq!(gemini_weekly.label, "Gemini weekly");
        assert_eq!(gemini_weekly.state, ProviderAccountUsageMeterState::Healthy);
        assert!((gemini_weekly.used_percent.unwrap() - 42.5716757774353).abs() < 1e-6);

        let third_party_weekly = snapshot
            .meters
            .iter()
            .find(|meter| meter.meter_id == "rolling/10080/3p")
            .expect("3p weekly meter");
        assert_eq!(third_party_weekly.label, "Claude/GPT weekly");
        assert_eq!(
            third_party_weekly.state,
            ProviderAccountUsageMeterState::Exhausted
        );
        assert_eq!(third_party_weekly.used_percent, Some(100.0));
    }

    #[cfg(unix)]
    #[test]
    fn reads_profile_usage_via_temporary_cli_symlink_home() {
        use std::os::unix::fs::PermissionsExt;

        let root = crate::test_support::TestTempDir::new("agy-usage-cli-symlink");
        let gemini_dir = root.path().join("profile-gemini");
        let acp_dir = gemini_dir.join("antigravity-acp");
        std::fs::create_dir_all(&acp_dir).unwrap();
        std::fs::write(acp_dir.join("marker.txt"), "profile-marker").unwrap();

        let script = root.path().join("fake-agy.sh");
        std::fs::write(
            &script,
            "#!/bin/sh\n\
             set -eu\n\
             if [ \"$1\" != \"usage\" ] || [ \"$2\" != \"--json\" ]; then exit 2; fi\n\
             test -f \"$HOME/.gemini/antigravity-cli/marker.txt\"\n\
             printf '%s\\n' '{\"status\":\"SUCCESS\",\"command\":{\"name\":\"usage\",\"data\":{\"groups\":[{\"name\":\"Gemini Models\",\"buckets\":[{\"id\":\"gemini-5h\",\"window\":\"5h\",\"remaining_fraction\":0.75,\"reset_time\":\"2026-12-09T21:10:02Z\"}]}]}}}'\n",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let env = std::collections::BTreeMap::from([(
            ANTIGRAVITY_GEMINI_DIR_ENV.to_string(),
            gemini_dir.display().to_string(),
        )]);
        let snapshot =
            read_antigravity_account_usage_with_executable(&script, "work", &env).unwrap();
        assert_eq!(snapshot.profile_id, "work");
        assert_eq!(snapshot.meters.len(), 1);
        assert_eq!(snapshot.meters[0].meter_id, "rolling/300/gemini");
        assert_eq!(snapshot.meters[0].used_percent, Some(25.0));
    }
}
