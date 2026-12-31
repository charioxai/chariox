// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::local::{ExportDebugBundleRequest, LocalDaemonResponse};
use crate::runtime::state::room_secret_observation::RoomSecretObservations;

const DEFAULT_DEBUG_BUNDLE_LIMIT: usize = 1000;
const MAX_DEBUG_BUNDLE_LIMIT: usize = 10_000;

/// One export at a time: a second one waits here, so two never hold their lines at once.
static EXPORT_TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Runs an export on a blocking thread, after any export already running, so that the
/// kernel goes on answering others while the logs are read.
pub async fn in_export_turn<T: Send + 'static>(
    export: impl FnOnce() -> Result<T, DaemonError> + Send + 'static,
) -> Result<T, DaemonError> {
    let turn = EXPORT_TURN.lock().await;
    tokio::task::spawn_blocking(move || {
        // Held by the reading thread: a caller that goes away frees no second export.
        let _turn = turn;
        export()
    })
    .await
    .map_err(|error| DaemonError::LocalTransport {
        operation: "debug bundle export",
        message: format!("debug bundle export worker failed: {error}"),
    })?
}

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
    let (records, omitted_record_count) = newest_log_lines(log_root, &request.session_id, limit)?;
    let record_count = records.len();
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

    let mut manifest = json!({
        "schema": "chariox.debug_bundle.v1",
        "created_at_ms": unix_epoch_ms(),
        "log_root": log_root.display().to_string(),
        "filters": {
            "session_id": request.session_id,
            "limit": limit,
        },
        "record_count": record_count,
        "omitted_record_count": omitted_record_count,
        "files": ["logs.ndjson"],
    });
    if omitted_record_count > 0 {
        manifest["note"] = json!(format!(
            "Only the newest {record_count} log lines of this Room are in this bundle; {omitted_record_count} older ones were left out."
        ));
    }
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
    write_scrubbed_lines(
        &logs_path,
        &request.session_id,
        records,
        scrubbers,
        withhold_all,
    )?;

    crate::logging::info_with_fields(
        "daemon.debug_bundle",
        "exported debug bundle",
        json!({
            "session_id": manifest["filters"]["session_id"].as_str(),
            "bundle_dir": bundle_dir.display().to_string(),
            "record_count": record_count,
            "limit": limit,
        }),
    );

    Ok(DebugBundleExport {
        bundle_dir,
        manifest_path,
        logs_path,
        record_count,
        limit,
    })
}

/// A log line as it stands in its file. Ordered by time, then by the order of reading.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
struct LogLine {
    timestamp_ms: u64,
    sequence: usize,
    line: String,
}

/// The newest `limit` lines of the Room, oldest first, and how many older ones were left
/// out. No other line stays in memory, however long the logs are.
fn newest_log_lines(
    log_root: &Path,
    session_id: &str,
    limit: usize,
) -> Result<(Vec<LogLine>, usize), DaemonError> {
    let entries = match fs::read_dir(log_root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
        Err(error) => {
            return Err(DaemonError::LocalTransport {
                operation: "debug bundle export",
                message: format!("failed to read log root `{}`: {error}", log_root.display()),
            });
        }
    };

    // The oldest kept line is on top, ready to make room for a newer one.
    let mut newest = BinaryHeap::new();
    let mut omitted = 0usize;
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
            limit,
            &mut sequence,
            &mut newest,
            &mut omitted,
        )?;
    }

    let mut records: Vec<_> = newest.into_iter().map(|Reverse(record)| record).collect();
    records.sort_unstable();
    Ok((records, omitted))
}

fn read_matching_log_file(
    path: &Path,
    session_id: &str,
    limit: usize,
    sequence: &mut usize,
    newest: &mut BinaryHeap<Reverse<LogLine>>,
    omitted: &mut usize,
) -> Result<(), DaemonError> {
    let file = File::open(path).map_err(|error| DaemonError::LocalTransport {
        operation: "debug bundle export",
        message: format!("failed to open log file `{}`: {error}", path.display()),
    })?;
    for line in BufReader::new(file).lines() {
        let mut line = line.map_err(|error| DaemonError::LocalTransport {
            operation: "debug bundle export",
            message: format!("failed to read log file `{}`: {error}", path.display()),
        })?;
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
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
        line.shrink_to_fit();
        newest.push(Reverse(LogLine {
            timestamp_ms,
            sequence: *sequence,
            line,
        }));
        if newest.len() > limit {
            newest.pop();
            *omitted += 1;
        }
        *sequence += 1;
    }
    Ok(())
}

/// Writes the kept lines, scrubbing one at a time.
fn write_scrubbed_lines(
    path: &Path,
    session_id: &str,
    records: Vec<LogLine>,
    scrubbers: &[(&RoomSecretObservations, &str)],
    withhold_all: bool,
) -> Result<(), DaemonError> {
    let write_error = |error: std::io::Error| DaemonError::LocalTransport {
        operation: "debug bundle export",
        message: format!("failed to write `{}`: {error}", path.display()),
    };
    let file = File::create(path).map_err(|error| DaemonError::LocalTransport {
        operation: "debug bundle export",
        message: format!("failed to create `{}`: {error}", path.display()),
    })?;
    let mut file = BufWriter::new(file);
    for record in records {
        // It parsed when it was read.
        let mut value = serde_json::from_str::<Value>(&record.line).unwrap_or_default();
        let line = redact_debug_bundle_log_value(
            session_id,
            record.timestamp_ms,
            &mut value,
            scrubbers,
            withhold_all,
        );
        writeln!(file, "{line}").map_err(write_error)?;
    }
    file.flush().map_err(write_error)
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

    /// The export as it was: every matching line scrubbed and held, sorted, then cut.
    fn every_line_then_cut(log_root: &Path, session_id: &str, limit: usize) -> String {
        let mut records = Vec::new();
        let mut sequence = 0usize;
        for entry in fs::read_dir(log_root).expect("log root should be readable") {
            let text = fs::read_to_string(entry.expect("entry").path()).expect("log");
            for line in text.lines() {
                sequence += 1;
                let Ok(mut value) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                if value["session_id"].as_str() != Some(session_id) {
                    continue;
                }
                let timestamp_ms = value["timestamp_ms"].as_u64().unwrap_or(0);
                let line =
                    redact_debug_bundle_log_value(session_id, timestamp_ms, &mut value, &[], false);
                records.push((timestamp_ms, sequence, line));
            }
        }
        records.sort();
        records.drain(0..records.len().saturating_sub(limit));
        records
            .into_iter()
            .map(|(_, _, line)| format!("{line}\n"))
            .collect()
    }

    #[test]
    fn debug_bundle_keeps_the_same_lines_in_the_same_order_as_cutting_at_the_end() {
        let root = test_root("debug-bundle-newest");
        let log_root = root.join("logs");
        fs::create_dir_all(&log_root).expect("log root should be created");
        // Times out of order inside and across the files, and many equal ones.
        for file in 0..4u64 {
            let lines = (0..200u64)
                .map(|line| match line % 17 {
                    3 => "not a log line".to_string(),
                    5 => String::new(),
                    7 => json!({"timestamp_ms": 9999, "session_id": "session-2"}).to_string(),
                    11 => json!({"session_id": "session-1", "message": format!("untimed {file}-{line}")})
                        .to_string(),
                    _ => json!({
                        "timestamp_ms": (line * 7919 + file * 31) % 97,
                        "session_id": "session-1",
                        "message": format!("line {file}-{line}"),
                    })
                    .to_string(),
                })
                .collect::<Vec<_>>()
                .join("\n");
            write_text_file(&log_root.join(format!("{}.ndjson", 3 - file)), &lines)
                .expect("log should be written");
        }

        for limit in [1, 2, 37, 500, MAX_DEBUG_BUNDLE_LIMIT] {
            let export = export_debug_bundle_from_log_root(
                &log_root,
                ExportDebugBundleRequest {
                    session_id: "session-1".to_string(),
                    bundle_label: Some(format!("limit-{limit}")),
                    limit: Some(limit),
                },
                &[],
                false,
            )
            .expect("debug bundle should export");
            let logs = fs::read_to_string(export.logs_path).expect("logs should be readable");
            assert_eq!(
                logs,
                every_line_then_cut(&log_root, "session-1", limit),
                "limit {limit}"
            );
            assert_eq!(export.record_count, logs.lines().count(), "limit {limit}");
        }

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn debug_bundle_manifest_says_how_many_older_lines_were_left_out() {
        let root = test_root("debug-bundle-omitted");
        let log_root = root.join("logs");
        fs::create_dir_all(&log_root).expect("log root should be created");
        for file in ["daemon", "worker"] {
            let lines = (0..3)
                .flat_map(|at| {
                    ["session-1", "session-2"].map(|session| {
                        json!({"timestamp_ms": at, "session_id": session}).to_string()
                    })
                })
                .collect::<Vec<_>>()
                .join("\n");
            write_text_file(&log_root.join(format!("{file}.ndjson")), &lines)
                .expect("log should be written");
        }
        let manifest = |limit: usize| -> Value {
            let export = export_debug_bundle_from_log_root(
                &log_root,
                ExportDebugBundleRequest {
                    session_id: "session-1".to_string(),
                    bundle_label: Some(format!("limit-{limit}")),
                    limit: Some(limit),
                },
                &[],
                false,
            )
            .expect("debug bundle should export");
            serde_json::from_str(&fs::read_to_string(export.manifest_path).expect("manifest"))
                .expect("manifest should be JSON")
        };

        let some_left_out = manifest(2);
        assert_eq!(some_left_out["record_count"], 2);
        assert_eq!(some_left_out["omitted_record_count"], 4);
        assert_eq!(
            some_left_out["note"],
            "Only the newest 2 log lines of this Room are in this bundle; 4 older ones were left out."
        );
        // Exactly as many as the limit: nothing is left out.
        let none_left_out = manifest(6);
        assert_eq!(none_left_out["record_count"], 6);
        assert_eq!(none_left_out["omitted_record_count"], 0);
        assert!(none_left_out.get("note").is_none());

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn debug_bundle_scrubs_a_very_long_line_whole() {
        let root = test_root("debug-bundle-long-line");
        let log_root = root.join("logs");
        fs::create_dir_all(&log_root).expect("log root should be created");
        let vault_secret = "chariox-vault-passphrase-at-the-far-end-4417";
        let bearer = "ghp_1234567890abcdef1234567890abcdef1234";
        let filler = "word ".repeat(1_000_000);
        write_text_file(
            &log_root.join("daemon.ndjson"),
            &json!({
                "timestamp_ms": 1,
                "session_id": "session-1",
                "message": format!("{filler}auth=Bearer {bearer} {filler}vault={vault_secret} end"),
            })
            .to_string(),
        )
        .expect("log should be written");
        let room_obs =
            RoomSecretObservations::new(root.join("obs"), std::collections::BTreeSet::new());
        room_obs
            .register("session-1", vault_secret)
            .expect("register room vault value");

        let export = export_debug_bundle_from_log_root(
            &log_root,
            ExportDebugBundleRequest {
                session_id: "session-1".to_string(),
                bundle_label: Some("long".to_string()),
                limit: Some(1),
            },
            &[(&room_obs, "session-1")],
            false,
        )
        .expect("debug bundle should export");

        let logs = fs::read_to_string(export.logs_path).expect("logs should be readable");
        assert!(
            logs.len() > 10_000_000,
            "the line stays whole: {}",
            logs.len()
        );
        assert!(!logs.contains(bearer), "bearer token leaked in a long line");
        assert!(
            !logs.contains(vault_secret),
            "Vault value leaked in a long line"
        );

        let _ = fs::remove_dir_all(root);
    }

    // One runtime thread: an export that ran on it would stop everything below.
    #[tokio::test]
    async fn debug_bundle_exports_take_turns_off_the_runtime_threads() {
        let (running, mut first_runs) = tokio::sync::mpsc::unbounded_channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let first = tokio::spawn(in_export_turn(move || {
            running.send(()).expect("test waits");
            Ok(released
                .recv_timeout(std::time::Duration::from_secs(20))
                .is_ok())
        }));
        first_runs
            .recv()
            .await
            .expect("the first export should run");

        let (second_running, mut second_runs) = tokio::sync::mpsc::unbounded_channel();
        let second = tokio::spawn(in_export_turn(move || {
            second_running.send(()).expect("test waits");
            Ok(())
        }));
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(second_runs.try_recv().is_err(), "the second export waits");

        release.send(()).expect("the first export waits");
        assert!(
            first.await.expect("join").expect("export"),
            "the runtime went on while the first export ran"
        );
        second.await.expect("join").expect("export");
        assert!(second_runs.try_recv().is_ok());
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
