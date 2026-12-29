// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::local::{ExportDebugBundleRequest, LocalDaemonResponse};
use crate::runtime::state::room_secret_observation::RoomSecretObservations;

const DEFAULT_DEBUG_BUNDLE_LIMIT: usize = 1000;
const MAX_DEBUG_BUNDLE_LIMIT: usize = 10_000;

pub fn execute_export_debug_bundle_request(
    request: ExportDebugBundleRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    execute_export_debug_bundle_request_with_scrubbers(request, &[], false)
}

pub fn execute_export_debug_bundle_request_with_scrubbers(
    request: ExportDebugBundleRequest,
    scrubbers: &[(&RoomSecretObservations, &str)],
    withhold_all: bool,
) -> Result<LocalDaemonResponse, DaemonError> {
    let log_root = crate::logging::default_log_root();
    let export = export_debug_bundle_from_log_root(&log_root, request, scrubbers, withhold_all)?;
    Ok(LocalDaemonResponse::DebugBundleExported {
        bundle_dir: export.bundle_dir.display().to_string(),
        manifest_path: export.manifest_path.display().to_string(),
        logs_path: export.logs_path.display().to_string(),
        log_root: log_root.display().to_string(),
        record_count: export.record_count,
        limit: export.limit,
    })
}

struct DebugBundleExport {
    bundle_dir: PathBuf,
    manifest_path: PathBuf,
    logs_path: PathBuf,
    record_count: usize,
    limit: usize,
}

fn export_debug_bundle_from_log_root(
    log_root: &Path,
    request: ExportDebugBundleRequest,
    scrubbers: &[(&RoomSecretObservations, &str)],
    withhold_all: bool,
) -> Result<DebugBundleExport, DaemonError> {
    let limit = request
        .limit
        .unwrap_or(DEFAULT_DEBUG_BUNDLE_LIMIT)
        .clamp(1, MAX_DEBUG_BUNDLE_LIMIT);
    let records = matching_log_records(
        log_root,
        &request.session_id,
        limit,
        scrubbers,
        withhold_all,
    )?;
    let bundle_dir = default_debug_bundle_dir(
        log_root,
        &request.session_id,
        request.bundle_label.as_deref(),
    );
    fs::create_dir_all(&bundle_dir).map_err(|error| DaemonError::LocalTransport {
        operation: "debug bundle export",
        message: format!(
            "failed to create debug bundle directory `{}`: {error}",
            bundle_dir.display()
        ),
    })?;
    let manifest_path = bundle_dir.join("manifest.json");
    let logs_path = bundle_dir.join("logs.ndjson");

    let manifest = json!({
        "schema": "chariox.debug_bundle.v1",
        "created_at_ms": unix_epoch_ms(),
        "log_root": log_root.display().to_string(),
        "filters": {
            "session_id": request.session_id,
            "limit": limit,
        },
        "record_count": records.len(),
        "files": ["logs.ndjson"],
    });
    write_text_file(
        &manifest_path,
        &format!(
            "{}\n",
            serde_json::to_string_pretty(&manifest).map_err(|error| {
                DaemonError::LocalTransport {
                    operation: "debug bundle export",
                    message: format!("failed to serialize debug bundle manifest: {error}"),
                }
            })?
        ),
    )?;
    let log_body = if records.is_empty() {
        String::new()
    } else {
        format!(
            "{}\n",
            records
                .iter()
                .map(|record| record.line.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    write_text_file(&logs_path, &log_body)?;

    crate::logging::info_with_fields(
        "daemon.debug_bundle",
        "exported debug bundle",
        json!({
            "session_id": manifest["filters"]["session_id"].as_str(),
            "bundle_dir": bundle_dir.display().to_string(),
            "record_count": records.len(),
            "limit": limit,
        }),
    );

    Ok(DebugBundleExport {
        bundle_dir,
        manifest_path,
        logs_path,
        record_count: records.len(),
        limit,
    })
}

#[derive(Debug)]
struct LogLine {
    timestamp_ms: u64,
    sequence: usize,
    line: String,
}

fn matching_log_records(
    log_root: &Path,
    session_id: &str,
    limit: usize,
    scrubbers: &[(&RoomSecretObservations, &str)],
    withhold_all: bool,
) -> Result<Vec<LogLine>, DaemonError> {
    let mut records = Vec::new();
    let entries = match fs::read_dir(log_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(records),
        Err(error) => {
            return Err(DaemonError::LocalTransport {
                operation: "debug bundle export",
                message: format!("failed to read log root `{}`: {error}", log_root.display()),
            });
        }
    };

    let mut sequence = 0usize;
    for entry in entries {
        let entry = entry.map_err(|error| DaemonError::LocalTransport {
            operation: "debug bundle export",
            message: format!("failed to read log root entry: {error}"),
        })?;
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("ndjson") {
            continue;
        }
        read_matching_log_file(
            &path,
            session_id,
            scrubbers,
            withhold_all,
            &mut sequence,
            &mut records,
        )?;
    }

    records.sort_by_key(|record| (record.timestamp_ms, record.sequence));
    if records.len() > limit {
        records.drain(0..records.len() - limit);
    }
    Ok(records)
}

fn read_matching_log_file(
    path: &Path,
    session_id: &str,
    scrubbers: &[(&RoomSecretObservations, &str)],
    withhold_all: bool,
    sequence: &mut usize,
    records: &mut Vec<LogLine>,
) -> Result<(), DaemonError> {
    let file = File::open(path).map_err(|error| DaemonError::LocalTransport {
        operation: "debug bundle export",
        message: format!("failed to open log file `{}`: {error}", path.display()),
    })?;
    for line in BufReader::new(file).lines() {
        let line = line.map_err(|error| DaemonError::LocalTransport {
            operation: "debug bundle export",
            message: format!("failed to read log file `{}`: {error}", path.display()),
        })?;
        let Ok(mut value) = serde_json::from_str::<Value>(&line) else {
            *sequence += 1;
            continue;
        };
        if value.get("session_id").and_then(Value::as_str) != Some(session_id) {
            *sequence += 1;
            continue;
        }
        let timestamp_ms = value
            .get("timestamp_ms")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let redacted_line = redact_debug_bundle_log_value(
            session_id,
            timestamp_ms,
            &mut value,
            scrubbers,
            withhold_all,
        );
        records.push(LogLine {
            timestamp_ms,
            sequence: *sequence,
            line: redacted_line,
        });
        *sequence += 1;
    }
    Ok(())
}

/// Scrubs keys, tokens, secret-named fields, and any Vault values registered for the Room or
/// kernel browser profile scopes, and withholds historical lines at or before a reset cutoff so a
/// debug bundle never echoes credentials back to a caller or model.
fn redact_debug_bundle_log_value(
    session_id: &str,
    timestamp_ms: u64,
    value: &mut Value,
    scrubbers: &[(&RoomSecretObservations, &str)],
    withhold_all: bool,
) -> String {
    let withheld = || {
        serde_json::to_string(&json!({
            "session_id": session_id,
            "message": "[sensitive Room observation withheld]",
        }))
        .unwrap_or_default()
    };
    if withhold_all {
        return withheld();
    }
    crate::secret_redaction::redact_json_secrets(value);
    for (scrubber, scope) in scrubbers {
        if scrubber.withholds_history(scope, timestamp_ms) {
            return withheld();
        }
        match scrubber.scrub(scope, value.clone()) {
            Ok(scrubbed) => *value = scrubbed,
            Err(_) => return withheld(),
        }
    }
    serde_json::to_string(value).unwrap_or_default()
}

fn default_debug_bundle_dir(log_root: &Path, session_id: &str, label: Option<&str>) -> PathBuf {
    let root = log_root
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| log_root.to_path_buf())
        .join("debug-bundles");
    let safe_session = safe_path_segment(session_id);
    let safe_label = label
        .map(safe_path_segment)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| unix_epoch_ms().to_string());
    root.join(format!("{safe_session}-{safe_label}"))
}

fn safe_path_segment(value: &str) -> String {
    value
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches('_')
        .to_string()
}

fn write_text_file(path: &Path, content: &str) -> Result<(), DaemonError> {
    let mut file = File::create(path).map_err(|error| DaemonError::LocalTransport {
        operation: "debug bundle export",
        message: format!("failed to create `{}`: {error}", path.display()),
    })?;
    file.write_all(content.as_bytes())
        .map_err(|error| DaemonError::LocalTransport {
            operation: "debug bundle export",
            message: format!("failed to write `{}`: {error}", path.display()),
        })
}

fn unix_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_bundle_exports_session_filtered_logs_under_kernel_root() {
        let root = test_root("debug-bundle-session-filter");
        let log_root = root.join("logs");
        fs::create_dir_all(&log_root).expect("log root should be created");
        write_text_file(
            &log_root.join("daemon.ndjson"),
            r#"{"timestamp_ms":1,"session_id":"session-1","message":"old"}"#
                .to_string()
                .as_str(),
        )
        .expect("log should be written");
        write_text_file(
            &log_root.join("worker.ndjson"),
            [
                r#"{"timestamp_ms":3,"session_id":"session-2","message":"other"}"#,
                r#"{"timestamp_ms":2,"session_id":"session-1","message":"new"}"#,
            ]
            .join("\n")
            .as_str(),
        )
        .expect("log should be written");

        let export = export_debug_bundle_from_log_root(
            &log_root,
            ExportDebugBundleRequest {
                session_id: "session-1".to_string(),
                bundle_label: Some("../../support bundle".to_string()),
                limit: Some(10),
            },
            &[],
            false,
        )
        .expect("debug bundle should export");

        assert_eq!(export.record_count, 2);
        assert!(export.bundle_dir.starts_with(root.join("debug-bundles")));
        assert!(export.bundle_dir.ends_with("session-1-support_bundle"));
        let logs = fs::read_to_string(export.logs_path).expect("logs should be readable");
        assert!(logs.contains(r#""message":"old""#));
        assert!(logs.contains(r#""message":"new""#));
        assert!(!logs.contains("other"));
        let manifest =
            fs::read_to_string(export.manifest_path).expect("manifest should be readable");
        assert!(manifest.contains(r#""schema": "chariox.debug_bundle.v1""#));
        assert!(manifest.contains(r#""session_id": "session-1""#));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn debug_bundle_applies_limit_after_timestamp_sort() {
        let root = test_root("debug-bundle-limit");
        let log_root = root.join("logs");
        fs::create_dir_all(&log_root).expect("log root should be created");
        write_text_file(
            &log_root.join("daemon.ndjson"),
            [
                r#"{"timestamp_ms":1,"session_id":"session-1","message":"first"}"#,
                r#"{"timestamp_ms":2,"session_id":"session-1","message":"second"}"#,
            ]
            .join("\n")
            .as_str(),
        )
        .expect("log should be written");

        let export = export_debug_bundle_from_log_root(
            &log_root,
            ExportDebugBundleRequest {
                session_id: "session-1".to_string(),
                bundle_label: Some("limit".to_string()),
                limit: Some(1),
            },
            &[],
            false,
        )
        .expect("debug bundle should export");

        assert_eq!(export.record_count, 1);
        let logs = fs::read_to_string(export.logs_path).expect("logs should be readable");
        assert!(!logs.contains("first"));
        assert!(logs.contains("second"));

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn debug_bundle_redacts_keys_tokens_and_vault_values() {
        let root = test_root("debug-bundle-redaction");
        let log_root = root.join("logs");
        fs::create_dir_all(&log_root).expect("log root should be created");
        let vault_secret = "chariox-vault-passphrase-9941-secret";
        let browser_secret = "plainbrowserpassphrase7731";
        let api_key = "sk-ant-api03-1234567890abcdef1234567890abcdef";
        let bearer = "ghp_1234567890abcdef1234567890abcdef1234";
        let field_token = "opaque-session-token-value-8832";
        write_text_file(
            &log_root.join("daemon.ndjson"),
            &json!({
                "timestamp_ms": 1,
                "session_id": "session-1",
                "message": format!(
                    "key={api_key} auth=Bearer {bearer} vault={vault_secret} browser={browser_secret}"
                ),
                "access_token": field_token,
            })
            .to_string(),
        )
        .expect("log should be written");

        let room_obs =
            RoomSecretObservations::new(root.join("obs"), std::collections::BTreeSet::new());
        room_obs
            .register("session-1", vault_secret)
            .expect("register room vault value");
        let browser_obs = RoomSecretObservations::new(
            root.join("browser-obs"),
            std::collections::BTreeSet::new(),
        );
        browser_obs
            .register("browser-profile-hex-scope", browser_secret)
            .expect("register browser vault value");

        let export = export_debug_bundle_from_log_root(
            &log_root,
            ExportDebugBundleRequest {
                session_id: "session-1".to_string(),
                bundle_label: Some("redacted".to_string()),
                limit: Some(10),
            },
            &[
                (&room_obs, "session-1"),
                (&browser_obs, "browser-profile-hex-scope"),
            ],
            false,
        )
        .expect("debug bundle should export");

        assert_eq!(export.record_count, 1);
        let logs = fs::read_to_string(export.logs_path).expect("logs should be readable");
        assert!(!logs.contains(api_key), "API key leaked in bundle: {logs}");
        assert!(
            !logs.contains(bearer),
            "bearer token leaked in bundle: {logs}"
        );
        assert!(
            !logs.contains(field_token),
            "access_token field leaked in bundle: {logs}"
        );
        assert!(
            !logs.contains(vault_secret),
            "Room Vault value leaked in bundle: {logs}"
        );
        assert!(
            !logs.contains(browser_secret),
            "Browser Vault value leaked in bundle: {logs}"
        );

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn debug_bundle_withholds_pre_cutoff_history_and_fail_closed_when_scopes_unreadable() {
        let root = test_root("debug-bundle-history-cutoff");
        let log_root = root.join("logs");
        fs::create_dir_all(&log_root).expect("log root should be created");
        let pre_reset_secret = "pre-reset-plain-value-5511";
        let post_reset_marker = "post-reset-safe-line";
        let room_obs =
            RoomSecretObservations::new(root.join("obs"), std::collections::BTreeSet::new());
        room_obs
            .register("session-1", pre_reset_secret)
            .expect("register pre-reset secret");
        room_obs
            .reset_environment("session-1")
            .expect("reset environment sets historical cutoff");

        let future_ts = unix_epoch_ms().saturating_add(60_000);
        write_text_file(
            &log_root.join("daemon.ndjson"),
            &[
                json!({
                    "timestamp_ms": 1,
                    "session_id": "session-1",
                    "message": format!("before reset {pre_reset_secret}"),
                })
                .to_string(),
                json!({
                    "timestamp_ms": future_ts,
                    "session_id": "session-1",
                    "message": post_reset_marker,
                })
                .to_string(),
            ]
            .join("\n"),
        )
        .expect("logs should be written");

        let export = export_debug_bundle_from_log_root(
            &log_root,
            ExportDebugBundleRequest {
                session_id: "session-1".to_string(),
                bundle_label: Some("cutoff".to_string()),
                limit: Some(10),
            },
            &[(&room_obs, "session-1")],
            false,
        )
        .expect("debug bundle should export");
        let logs = fs::read_to_string(export.logs_path).expect("logs should be readable");
        assert!(
            !logs.contains(pre_reset_secret),
            "pre-reset log line must be withheld: {logs}"
        );
        assert!(
            logs.contains("[sensitive Room observation withheld]"),
            "pre-reset log line must emit withheld marker: {logs}"
        );
        assert!(
            logs.contains(post_reset_marker),
            "post-reset log line should remain: {logs}"
        );

        let withheld_export = export_debug_bundle_from_log_root(
            &log_root,
            ExportDebugBundleRequest {
                session_id: "session-1".to_string(),
                bundle_label: Some("fail-closed".to_string()),
                limit: Some(10),
            },
            &[(&room_obs, "session-1")],
            true,
        )
        .expect("fail-closed debug bundle should export");
        let withheld_logs =
            fs::read_to_string(withheld_export.logs_path).expect("logs should be readable");
        assert!(
            !withheld_logs.contains(post_reset_marker),
            "withhold_all must fail closed for every line: {withheld_logs}"
        );

        let _ = fs::remove_dir_all(root);
    }

    fn test_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "chariox-{name}-{}-{}",
            std::process::id(),
            unix_epoch_ms()
        ));
        let _ = fs::remove_dir_all(&root);
        root
    }
}
