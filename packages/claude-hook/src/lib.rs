// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Native synchronous Claude Code hook handler (`chariox-kernel --claude-native-hook`).
//!
//! Runs directly at the top of `main()` with no Tokio runtime, no threads, no
//! database, and no daemon logging initialization. Preserves the exact event,
//! chunking, Unix-socket handoff, receipt, timeout, and permission contracts.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

/// Maximum UTF-8 bytes delivered per hook chunk (must match `native_tui::CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES`).
pub const CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES: usize = 6_000;
/// Maximum seconds a permission hook waits for a kernel decision (23h hold + 300s timeout + 60s).
pub const CLAUDE_NATIVE_PERMISSION_HOOK_WAIT_SECS: u64 = 23 * 60 * 60 + 300 + 60;
/// Standalone lightweight hook executable shipped alongside `chariox-kernel`.
pub const CLAUDE_NATIVE_HOOK_STANDALONE_NAME: &str = "chariox-claude-hook";

pub const CLAUDE_NATIVE_HOOK_ARG: &str = "--claude-native-hook";
pub const CLAUDE_NATIVE_HOOK_BINARY_NAME: &str = "chariox-hook";

const HOOK_WATCHDOG_TIMEOUT: Duration = Duration::from_millis(7_000);
const STDIN_READ_TIMEOUT: Duration = Duration::from_millis(1_000);
const FRESH_CONTEXT_TIMEOUT: Duration = Duration::from_millis(5_000);
const SOCKET_COORDINATION_TIMEOUT: Duration = Duration::from_millis(6_000);
const PEER_RETRY_INTERVAL: Duration = Duration::from_millis(25);
const PRIMARY_POLL_INTERVAL: Duration = Duration::from_millis(10);
const PEER_RELEASE_SETTLE: Duration = Duration::from_millis(20);
const PROCESS_GONE_POLL: Duration = Duration::from_millis(5);
const PERMISSION_POLL_INTERVAL: Duration = Duration::from_millis(50);
const MAX_PEER_REQUEST_BYTES: usize = 128;
const MAX_PEER_ACK_BYTES: usize = 16;
const MAX_PEER_RESPONSE_BYTES: usize = 12_000;
const FALLBACK_CONTEXT_ERROR: &str =
    "Chariox could not prepare current prompt context. Retry after the kernel is ready.";

pub fn permission_hook_wait_duration() -> Duration {
    Duration::from_secs(CLAUDE_NATIVE_PERMISSION_HOOK_WAIT_SECS)
}

#[derive(Debug)]
pub struct HookConfig {
    watchdog_timeout: Duration,
    permission_wait: Duration,
    stdin_timeout: Duration,
}

impl Default for HookConfig {
    fn default() -> Self {
        Self {
            watchdog_timeout: HOOK_WATCHDOG_TIMEOUT,
            permission_wait: permission_hook_wait_duration(),
            stdin_timeout: STDIN_READ_TIMEOUT,
        }
    }
}

#[derive(Serialize)]
struct WatchdogEvent<'a> {
    at: &'a str,
    reason: &'a str,
}

#[derive(Clone, Serialize)]
struct ContextFailureEvent {
    hook_event_name: String,
    hook_context_request_id: Option<String>,
    session_id: Value,
}

#[derive(Serialize)]
struct ContextDeliveredEvent<'a> {
    at_ms: u64,
    hook_event_name: &'a str,
    hook_context_request_id: Option<&'a str>,
    session_id: &'a Value,
}

#[derive(Serialize)]
struct HookEventRecord<'a> {
    at: String,
    hook_event_name: &'a str,
    session_id: &'a Value,
    hook_context_request_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hook_context_deadline_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    notification_context: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_source: Option<&'a Value>,
    #[serde(rename = "promptSource", skip_serializing_if = "Option::is_none")]
    prompt_source_camel: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn_origin: Option<&'a Value>,
    #[serde(rename = "turnOrigin", skip_serializing_if = "Option::is_none")]
    turn_origin_camel: Option<&'a Value>,
    native_prompt_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_id: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    compact_summary: Option<&'a Value>,
    prompt: &'a Value,
    transcript_path: &'a Value,
    permission_mode: &'a Value,
    tool_name: &'a Value,
    tool_input: &'a Value,
    tool_response: &'a Value,
    error: &'a Value,
    error_details: &'a Value,
    last_assistant_message: &'a Value,
}

#[derive(Serialize)]
struct PromptHookOutput<'a> {
    #[serde(rename = "hookSpecificOutput")]
    hook_specific_output: PromptHookSpecificOutput<'a>,
}

#[derive(Serialize)]
struct PromptHookSpecificOutput<'a> {
    #[serde(rename = "hookEventName")]
    hook_event_name: &'a str,
    #[serde(rename = "additionalContext")]
    additional_context: &'a str,
}

#[derive(Serialize)]
struct RetryNativeOutput<'a> {
    decision: &'a str,
    reason: &'a str,
    #[serde(rename = "hookSpecificOutput")]
    hook_specific_output: RetryNativeSpecificOutput<'a>,
}

#[derive(Serialize)]
struct RetryNativeSpecificOutput<'a> {
    #[serde(rename = "hookEventName")]
    hook_event_name: &'a str,
    #[serde(rename = "suppressOriginalPrompt")]
    suppress_original_prompt: bool,
}

#[derive(Serialize)]
struct PermissionHookOutput<'a> {
    #[serde(rename = "hookSpecificOutput")]
    hook_specific_output: PermissionHookSpecificOutput<'a>,
}

#[derive(Serialize)]
struct PermissionHookSpecificOutput<'a> {
    #[serde(rename = "hookEventName")]
    hook_event_name: &'a str,
    decision: PermissionDecisionOutput<'a>,
}

#[derive(Serialize)]
struct PermissionDecisionOutput<'a> {
    behavior: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interrupt: Option<bool>,
    #[serde(rename = "updatedInput", skip_serializing_if = "Option::is_none")]
    updated_input: Option<&'a Value>,
}

#[derive(Serialize)]
struct PeerPacket<'a> {
    accepted: bool,
    context: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
    #[serde(rename = "retryNative")]
    retry_native: bool,
}

#[derive(Debug)]
struct ContextError {
    message: String,
    context_rejected: bool,
    retry_native: bool,
    watchdog_expired: bool,
}

impl ContextError {
    fn plain(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            context_rejected: false,
            retry_native: false,
            watchdog_expired: false,
        }
    }

    fn watchdog() -> Self {
        Self {
            message: String::new(),
            context_rejected: false,
            retry_native: false,
            watchdog_expired: true,
        }
    }
}

struct Watchdog {
    deadline: Instant,
    armed: bool,
}

impl Watchdog {
    fn new(timeout: Duration) -> Self {
        Self {
            deadline: Instant::now() + timeout,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }

    fn expired(&self) -> bool {
        self.armed && Instant::now() >= self.deadline
    }

    fn remaining(&self) -> Option<Duration> {
        if !self.armed {
            return None;
        }
        Some(self.deadline.saturating_duration_since(Instant::now()))
    }

    fn trigger(
        &self,
        events_file: Option<&str>,
        context_failure: Option<&ContextFailureEvent>,
        has_chunk_env: bool,
    ) -> i32 {
        if let Some(events_path) = events_file.filter(|value| !value.is_empty()) {
            let watchdog_path = format!("{events_path}.watchdog");
            let now_iso = utc_iso_millis_now();
            if let Ok(line) = serde_json::to_string(&WatchdogEvent {
                at: &now_iso,
                reason: "hook_event_not_resolved",
            }) {
                let _ = append_line_best_effort(&watchdog_path, &line);
            }
        }
        report_context_failure(events_file, context_failure);
        if has_chunk_env {
            2
        } else {
            0
        }
    }
}

/// Entrypoint called directly at the top of `chariox-kernel`'s `main()`.
pub fn run_claude_native_hook_from_process() -> i32 {
    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    run_claude_native_hook_inner(&mut stdout, &mut stderr, HookConfig::default())
}

pub fn run_claude_native_hook_inner(
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
    config: HookConfig,
) -> i32 {
    let mut watchdog = Watchdog::new(config.watchdog_timeout);
    let has_chunk_env = env::var_os("CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK").is_some();
    let events_file = env::var("CHARIOX_CLAUDE_NATIVE_EVENTS").ok();
    let context_file = env::var("CHARIOX_CLAUDE_NATIVE_CONTEXT").ok();

    let native_prompt_id = context_file
        .as_deref()
        .filter(|path| !path.is_empty())
        .and_then(|path| fs::read_to_string(format!("{path}.approval-origin")).ok())
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty());

    let raw = match read_hook_input(config.stdin_timeout, &watchdog) {
        Ok(raw) => raw,
        Err(()) => return watchdog.trigger(events_file.as_deref(), None, has_chunk_env),
    };
    if watchdog.expired() {
        return watchdog.trigger(events_file.as_deref(), None, has_chunk_env);
    }

    let input: Value = if raw.trim().is_empty() {
        json!({})
    } else {
        match serde_json::from_str::<Value>(&raw) {
            Ok(value) => value,
            Err(error) => json!({
                "hook_event_name": "parse_error",
                "raw": raw,
                "error": error.to_string(),
            }),
        }
    };

    let event_name = input
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or("unknown");

    // A provider terminal reports the permission mode the person runs Claude in
    // (docs/PROTOCOL.md section 3.3.2.1); every hook input carries it.
    if let (Ok(mode_file), Some(permission_mode)) = (
        env::var("CHARIOX_CLAUDE_TERMINAL_MODE_FILE"),
        input.get("permission_mode").and_then(Value::as_str),
    ) {
        if !mode_file.is_empty() {
            let _ = fs::write(&mode_file, permission_mode);
        }
    }

    let dispatched_context = env::var("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE")
        .ok()
        .as_deref()
        == Some("dispatched");
    let prompt_text = input
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim_start();
    let origin_kind = input
        .get("origin")
        .and_then(|value| value.get("kind"))
        .and_then(Value::as_str);
    let turn_origin = input.get("turn_origin").and_then(Value::as_str);
    let turn_origin_camel = input.get("turnOrigin").and_then(Value::as_str);
    let prompt_source = input.get("prompt_source").and_then(Value::as_str);
    let prompt_source_camel = input.get("promptSource").and_then(Value::as_str);
    let explicit_task_notification_origin = origin_kind == Some("task-notification")
        || matches!(turn_origin, Some("task_notification" | "task-notification"))
        || matches!(
            turn_origin_camel,
            Some("task_notification" | "task-notification")
        );
    let explicit_person_origin = origin_kind == Some("human")
        || matches!(turn_origin, Some("human" | "sdk"))
        || matches!(turn_origin_camel, Some("human" | "sdk"))
        || matches!(prompt_source, Some("typed" | "sdk"))
        || matches!(prompt_source_camel, Some("typed" | "sdk"));
    let notification_context = dispatched_context
        && event_name == "UserPromptSubmit"
        && (explicit_task_notification_origin
            || (!explicit_person_origin
                && (prompt_text.starts_with("<task-notification>")
                    || (prompt_text.starts_with("[SYSTEM NOTIFICATION - NOT USER INPUT]")
                        && prompt_text.contains("<task-notification>")))));

    let context_chunk_index = env::var("CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK")
        .ok()
        .and_then(|value| parse_non_negative_decimal_prefix(&value));
    let context_only_hook = context_chunk_index.is_some_and(|index| index > 0);

    if !context_only_hook && event_name == "SessionStart" {
        let session_id = input
            .get("session_id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        if !session_id.is_empty() {
            if let Some(context_path) = context_file.as_deref().filter(|path| !path.is_empty()) {
                let _ = fs::write(format!("{context_path}.session-start-id"), session_id);
            }
        }
        if let Some(root) = context_file
            .as_deref()
            .filter(|path| !path.is_empty())
            .and_then(|path| Path::new(path).parent())
            .or_else(|| {
                events_file
                    .as_deref()
                    .filter(|path| !path.is_empty())
                    .and_then(|path| Path::new(path).parent())
            })
        {
            let _ = fs::remove_file(root.join("mcp-config.json"));
        }
    }

    let now_ms = unix_epoch_ms();
    let hook_context_request_id = matches!(
        event_name,
        "UserPromptSubmit" | "PreToolUse" | "PermissionRequest"
    )
    .then(|| generate_request_id(now_ms));
    let hook_context_deadline_ms = now_ms.saturating_add(FRESH_CONTEXT_TIMEOUT.as_millis() as u64);

    let session_id_val = input.get("session_id").unwrap_or(&Value::Null);
    let mut context_failure_event =
        (!context_only_hook && event_name == "UserPromptSubmit").then(|| ContextFailureEvent {
            hook_event_name: "CharioxContextFailed".to_string(),
            hook_context_request_id: hook_context_request_id.clone(),
            session_id: session_id_val.clone(),
        });

    if !context_only_hook {
        let include_prompt_id = matches!(event_name, "PreCompact" | "PostCompact" | "StopFailure");
        let record = HookEventRecord {
            at: utc_iso_millis_now(),
            hook_event_name: event_name,
            session_id: session_id_val,
            hook_context_request_id: hook_context_request_id.as_deref(),
            hook_context_deadline_ms: (event_name == "UserPromptSubmit")
                .then_some(hook_context_deadline_ms),
            notification_context: notification_context.then_some(true),
            origin: input.get("origin"),
            prompt_source: input.get("prompt_source"),
            prompt_source_camel: input.get("promptSource"),
            turn_origin: input.get("turn_origin"),
            turn_origin_camel: input.get("turnOrigin"),
            native_prompt_id: native_prompt_id.as_deref(),
            prompt_id: include_prompt_id.then(|| input.get("prompt_id").unwrap_or(&Value::Null)),
            compact_summary: (event_name == "PostCompact")
                .then(|| input.get("compact_summary").unwrap_or(&Value::Null)),
            prompt: input.get("prompt").unwrap_or(&Value::Null),
            transcript_path: input.get("transcript_path").unwrap_or(&Value::Null),
            permission_mode: input.get("permission_mode").unwrap_or(&Value::Null),
            tool_name: input.get("tool_name").unwrap_or(&Value::Null),
            tool_input: input.get("tool_input").unwrap_or(&Value::Null),
            tool_response: input.get("tool_response").unwrap_or(&Value::Null),
            error: input.get("error").unwrap_or(&Value::Null),
            error_details: if event_name == "StopFailure" {
                input.get("error_details").unwrap_or(&Value::Null)
            } else {
                &Value::Null
            },
            last_assistant_message: if event_name == "StopFailure" {
                input.get("last_assistant_message").unwrap_or(&Value::Null)
            } else {
                &Value::Null
            },
        };
        let events_path = events_file.as_deref().unwrap_or("");
        if let Err(error) = append_json_line(events_path, &record) {
            let _ = writeln!(stderr, "failed to record hook event: {error}");
            return if event_name == "UserPromptSubmit" {
                2
            } else {
                1
            };
        }
    }

    if event_name == "UserPromptSubmit" {
        let outcome = current_context_chunk(
            &raw,
            context_file.as_deref(),
            context_chunk_index,
            dispatched_context,
            notification_context,
            hook_context_request_id.as_deref(),
            Instant::now() + FRESH_CONTEXT_TIMEOUT,
            &watchdog,
        );
        match outcome {
            Ok((additional_context, delivery_socket)) => {
                let output = PromptHookOutput {
                    hook_specific_output: PromptHookSpecificOutput {
                        hook_event_name: "UserPromptSubmit",
                        additional_context: &additional_context,
                    },
                };
                if let Err(error) = write_json_stdout(stdout, &output) {
                    report_context_failure(events_file.as_deref(), context_failure_event.as_ref());
                    let _ = writeln!(stderr, "{error}");
                    return 2;
                }
                #[cfg(unix)]
                if let Some(stream) = delivery_socket {
                    if let Err(error) = finish_peer_delivery(stream, &watchdog) {
                        if error.watchdog_expired {
                            return watchdog.trigger(
                                events_file.as_deref(),
                                context_failure_event.as_ref(),
                                has_chunk_env,
                            );
                        }
                        report_context_failure(
                            events_file.as_deref(),
                            context_failure_event.as_ref(),
                        );
                        let _ = writeln!(stderr, "{}", error.message);
                        return 2;
                    }
                }
                #[cfg(not(unix))]
                let _ = delivery_socket;

                if !context_only_hook
                    && env::var("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS")
                        .ok()
                        .as_deref()
                        == Some("1")
                {
                    let delivered = ContextDeliveredEvent {
                        at_ms: unix_epoch_ms(),
                        hook_event_name: "CharioxContextDelivered",
                        hook_context_request_id: hook_context_request_id.as_deref(),
                        session_id: session_id_val,
                    };
                    if let Some(events_path) = events_file.as_deref() {
                        if let Err(error) = append_json_line(events_path, &delivered) {
                            report_context_failure(
                                events_file.as_deref(),
                                context_failure_event.as_ref(),
                            );
                            let _ = writeln!(stderr, "{error}");
                            return 2;
                        }
                    }
                }
                return 0;
            }
            Err(error) => {
                if error.watchdog_expired {
                    return watchdog.trigger(
                        events_file.as_deref(),
                        context_failure_event.as_ref(),
                        has_chunk_env,
                    );
                }
                if context_only_hook && error.context_rejected && error.retry_native {
                    return 0;
                }
                if error.retry_native {
                    if let Some(failure) = context_failure_event.as_mut() {
                        let output = RetryNativeOutput {
                            decision: "block",
                            reason: "Running the selected native skill.",
                            hook_specific_output: RetryNativeSpecificOutput {
                                hook_event_name: "UserPromptSubmit",
                                suppress_original_prompt: true,
                            },
                        };
                        if let Err(write_err) = write_json_stdout(stdout, &output) {
                            report_context_failure(events_file.as_deref(), Some(failure));
                            let _ = writeln!(stderr, "{write_err}");
                            return 2;
                        }
                        failure.hook_event_name = "CharioxNativeSkillRedirected".to_string();
                        report_context_failure(events_file.as_deref(), Some(failure));
                        return 0;
                    }
                }
                report_context_failure(events_file.as_deref(), context_failure_event.as_ref());
                let msg = if error.message.is_empty() {
                    FALLBACK_CONTEXT_ERROR
                } else {
                    error.message.as_str()
                };
                let _ = writeln!(stderr, "{msg}");
                return 2;
            }
        }
    } else if event_name == "SessionStart"
        && input.get("source").and_then(Value::as_str) == Some("compact")
        && dispatched_context
        && !context_only_hook
    {
        // Row 1274: a compaction during a turn can drop the prompt hook's context that named the
        // running turn's work_id and origin_prompt_id. Claude adds this after the compacted summary.
        let ids = context_file
            .as_deref()
            .filter(|path| !path.is_empty())
            .and_then(|path| fs::read_to_string(format!("{path}.turn-ids")).ok())
            .map(|text| text.trim().to_string())
            .unwrap_or_default();
        if !ids.is_empty() {
            let context =
                format!("Your conversation was compacted. This turn's ids are unchanged:\n{ids}");
            let output = PromptHookOutput {
                hook_specific_output: PromptHookSpecificOutput {
                    hook_event_name: "SessionStart",
                    additional_context: &context,
                },
            };
            let _ = write_json_stdout(stdout, &output);
        }
    } else if event_name == "PreToolUse" || event_name == "PermissionRequest" {
        let permission_mode = input.get("permission_mode").and_then(Value::as_str);
        let tool_name = input.get("tool_name").and_then(Value::as_str);
        // A question always needs a person, in every permission mode: allowing it
        // unanswered would leave Claude's own question menu waiting on no one.
        if permission_mode == Some("bypassPermissions") && tool_name != Some("AskUserQuestion") {
            if event_name == "PermissionRequest" {
                let output = PermissionHookOutput {
                    hook_specific_output: PermissionHookSpecificOutput {
                        hook_event_name: "PermissionRequest",
                        decision: PermissionDecisionOutput {
                            behavior: "allow",
                            message: None,
                            interrupt: None,
                            updated_input: None,
                        },
                    },
                };
                let _ = write_json_stdout(stdout, &output);
            }
            return 0;
        }
        // The kernel bridges only events that name a tool; waiting on any other
        // event would hold Claude for the full decision deadline.
        let Some(tool_name) = tool_name.filter(|name| !name.trim().is_empty()) else {
            return 0;
        };
        watchdog.disarm();
        let response_dir = env::var("CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES")
            .ok()
            .filter(|value| !value.is_empty());
        if let (Some(response_dir), Some(request_id)) =
            (response_dir, hook_context_request_id.as_deref())
        {
            let response_file = Path::new(&response_dir).join(format!("{request_id}.json"));
            // A question has no deadline: nobody may see the agent that asked, so only
            // the answer or Claude's own hook timeout ends the wait.
            let deadline =
                (tool_name != "AskUserQuestion").then(|| Instant::now() + config.permission_wait);
            loop {
                if let Some(limit) = deadline {
                    if Instant::now() >= limit {
                        break;
                    }
                }
                if response_file.exists() {
                    if let Ok(raw_decision) = fs::read_to_string(&response_file) {
                        let _ = fs::remove_file(&response_file);
                        if let Ok(decision) = serde_json::from_str::<Value>(&raw_decision) {
                            if let Some(behavior) = decision
                                .get("behavior")
                                .and_then(Value::as_str)
                                .filter(|value| !value.is_empty())
                            {
                                let message = (behavior == "deny").then(|| {
                                    decision
                                        .get("message")
                                        .and_then(Value::as_str)
                                        .unwrap_or("Denied through Chariox.")
                                });
                                let interrupt = (behavior == "deny"
                                    && decision.get("interrupt").and_then(Value::as_bool)
                                        == Some(true))
                                .then_some(true);
                                let updated_input = (behavior == "allow")
                                    .then(|| decision.get("updatedInput"))
                                    .flatten()
                                    .filter(|value| is_js_truthy(value));
                                let output = PermissionHookOutput {
                                    hook_specific_output: PermissionHookSpecificOutput {
                                        hook_event_name: event_name,
                                        decision: PermissionDecisionOutput {
                                            behavior,
                                            message,
                                            interrupt,
                                            updated_input,
                                        },
                                    },
                                };
                                let _ = write_json_stdout(stdout, &output);
                            }
                        }
                    } else {
                        let _ = fs::remove_file(&response_file);
                    }
                    break;
                }
                thread::sleep(PERMISSION_POLL_INTERVAL);
            }
        }
    }

    0
}

fn is_js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(num) => num.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn parse_non_negative_decimal_prefix(raw: &str) -> Option<usize> {
    let trimmed = raw.trim_start();
    let end = trimmed
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if end == 0 {
        return None;
    }
    trimmed[..end].parse::<usize>().ok()
}

pub fn utf8_context_chunks(value: &str, maximum_bytes: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut chunk = String::new();
    let mut chunk_bytes = 0usize;
    for scalar in value.chars() {
        let scalar_bytes = scalar.len_utf8();
        if !chunk.is_empty() && chunk_bytes + scalar_bytes > maximum_bytes {
            chunks.push(chunk);
            chunk = String::new();
            chunk_bytes = 0;
        }
        chunk.push(scalar);
        chunk_bytes += scalar_bytes;
    }
    if !chunk.is_empty() {
        chunks.push(chunk);
    }
    chunks
}

// Claude appends each hook's additionalContext in the order the hooks finish.
// Peer hooks finish first, released in index order, and the primary (index 0)
// finishes last: peer i carries chunk i - 1 and the primary the final chunk.
fn hook_context_chunk(context: &str, hook_index: usize) -> String {
    let chunks = utf8_context_chunks(context, CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES);
    if hook_index == 0 {
        return chunks.last().cloned().unwrap_or_default();
    }
    if hook_index < chunks.len() {
        chunks[hook_index - 1].clone()
    } else {
        String::new()
    }
}

fn remember_turn_ids(context_path: &str, context: &str) -> io::Result<()> {
    let mut blocks = Vec::new();
    for tag in [
        "chariox-work-context",
        "chariox-agent-message-origin",
        "chariox-agent-instructions",
    ] {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        if let Some(start) = context.find(&open) {
            if let Some(rel_end) = context[start..].find(&close) {
                let end = start + rel_end + close.len();
                blocks.push(&context[start..end]);
            }
        }
    }
    fs::write(format!("{context_path}.turn-ids"), blocks.join("\n"))
}

enum FreshContextState {
    Immediate,
    WaitingResponse {
        response_file: PathBuf,
        failure_file: PathBuf,
        deadline: Instant,
    },
}

fn begin_fresh_context(
    dispatched_context: bool,
    notification_context: bool,
    hook_context_request_id: Option<&str>,
    deadline: Instant,
) -> Result<FreshContextState, ContextError> {
    if dispatched_context && !notification_context {
        return Ok(FreshContextState::Immediate);
    }
    let response_dir = env::var("CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES")
        .ok()
        .filter(|value| !value.is_empty());
    let (Some(request_id), Some(response_dir)) = (hook_context_request_id, response_dir) else {
        return Err(ContextError::plain("missing context response route"));
    };
    let dir = Path::new(&response_dir);
    Ok(FreshContextState::WaitingResponse {
        response_file: dir.join(format!("{request_id}.txt")),
        failure_file: dir.join(format!("{request_id}.error")),
        deadline,
    })
}

fn poll_fresh_context(
    state: &FreshContextState,
    context_file: Option<&str>,
    dispatched_context: bool,
) -> Option<Result<String, ContextError>> {
    match state {
        FreshContextState::Immediate => {
            let path = context_file.unwrap_or("");
            Some(fs::read_to_string(path).map_err(|error| ContextError::plain(error.to_string())))
        }
        FreshContextState::WaitingResponse {
            response_file,
            failure_file,
            deadline,
        } => {
            if failure_file.exists() {
                let parsed = fs::read_to_string(failure_file)
                    .map_err(|error| ContextError::plain(error.to_string()))
                    .and_then(|raw| {
                        let _ = fs::remove_file(failure_file);
                        serde_json::from_str::<Value>(&raw)
                            .map_err(|error| ContextError::plain(error.to_string()))
                    });
                return Some(match parsed {
                    Ok(failure) => Err(ContextError {
                        message: failure
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        context_rejected: false,
                        retry_native: failure.get("retry_native").and_then(Value::as_bool)
                            == Some(true),
                        watchdog_expired: false,
                    }),
                    Err(error) => Err(error),
                });
            }
            if response_file.exists() {
                let read = fs::read_to_string(response_file)
                    .map_err(|error| ContextError::plain(error.to_string()));
                let _ = fs::remove_file(response_file);
                return Some(read.and_then(|context| {
                    if dispatched_context {
                        if let Some(context_path) = context_file {
                            remember_turn_ids(context_path, &context)
                                .map_err(|error| ContextError::plain(error.to_string()))?;
                        }
                    }
                    Ok(context)
                }));
            }
            if Instant::now() >= *deadline {
                return Some(Err(ContextError::plain("context response timed out")));
            }
            None
        }
    }
}

fn fetch_fresh_context_blocking(
    context_file: Option<&str>,
    dispatched_context: bool,
    notification_context: bool,
    hook_context_request_id: Option<&str>,
    deadline: Instant,
    watchdog: &Watchdog,
) -> Result<String, ContextError> {
    let state = begin_fresh_context(
        dispatched_context,
        notification_context,
        hook_context_request_id,
        deadline,
    )?;
    loop {
        if watchdog.expired() {
            return Err(ContextError::watchdog());
        }
        if let Some(result) = poll_fresh_context(&state, context_file, dispatched_context) {
            return result;
        }
        sleep_bounded(PEER_RETRY_INTERVAL, watchdog)?;
    }
}

#[cfg(unix)]
type DeliverySocket = std::os::unix::net::UnixStream;
#[cfg(not(unix))]
type DeliverySocket = ();

#[allow(clippy::too_many_arguments)]
fn current_context_chunk(
    raw: &str,
    context_file: Option<&str>,
    context_chunk_index: Option<usize>,
    dispatched_context: bool,
    notification_context: bool,
    hook_context_request_id: Option<&str>,
    fresh_deadline: Instant,
    watchdog: &Watchdog,
) -> Result<(String, Option<DeliverySocket>), ContextError> {
    let Some(chunk_index) = context_chunk_index else {
        let context = fetch_fresh_context_blocking(
            context_file,
            dispatched_context,
            notification_context,
            hook_context_request_id,
            fresh_deadline,
            watchdog,
        )?;
        let first = utf8_context_chunks(&context, CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES)
            .into_iter()
            .next()
            .unwrap_or_default();
        return Ok((first, None));
    };

    #[cfg(not(unix))]
    {
        let _ = (raw, chunk_index);
        let context = fetch_fresh_context_blocking(
            context_file,
            dispatched_context,
            notification_context,
            hook_context_request_id,
            fresh_deadline,
            watchdog,
        )?;
        return Ok((hook_context_chunk(&context, chunk_index), None));
    }

    #[cfg(unix)]
    {
        use std::os::unix::net::{UnixListener, UnixStream};

        let context_path = context_file
            .filter(|path| !path.is_empty())
            .ok_or_else(|| ContextError::plain("missing CHARIOX_CLAUDE_NATIVE_CONTEXT"))?;
        let context_directory = Path::new(context_path).parent().ok_or_else(|| {
            ContextError::plain("invalid CHARIOX_CLAUDE_NATIVE_CONTEXT directory")
        })?;
        let digest = Sha256::digest(raw.as_bytes());
        let invocation = hex_prefix_24(&digest);
        env::set_current_dir(context_directory)
            .map_err(|error| ContextError::plain(error.to_string()))?;
        let socket_path = format!("./.prompt-context-{invocation}.sock");
        let deadline = Instant::now() + SOCKET_COORDINATION_TIMEOUT;

        if chunk_index > 0 {
            return run_peer_hook(&socket_path, chunk_index, deadline, watchdog);
        }

        // Primary hook (index 0): stale socket probe before binding.
        if fs::symlink_metadata(&socket_path).is_ok() {
            match UnixStream::connect(&socket_path) {
                Ok(_) => return Err(ContextError::plain("context invocation already active")),
                Err(error) if error.kind() == ErrorKind::ConnectionRefused => {
                    let _ = fs::remove_file(&socket_path);
                }
                Err(_) => return Err(ContextError::plain("context invocation already active")),
            }
        }

        let listener = UnixListener::bind(&socket_path)
            .map_err(|error| ContextError::plain(error.to_string()))?;
        let _guard = SocketCleanupGuard(PathBuf::from(&socket_path));
        listener
            .set_nonblocking(true)
            .map_err(|error| ContextError::plain(error.to_string()))?;

        let fresh_state = match begin_fresh_context(
            dispatched_context,
            notification_context,
            hook_context_request_id,
            fresh_deadline,
        ) {
            Ok(state) => Some(state),
            Err(error) => {
                // Keep serving peers the rejection so they exit promptly instead of timing out.
                return coordinate_primary_peers(
                    &listener,
                    None,
                    Some(Err(error)),
                    context_file,
                    dispatched_context,
                    deadline,
                    watchdog,
                );
            }
        };

        coordinate_primary_peers(
            &listener,
            fresh_state.as_ref(),
            None,
            context_file,
            dispatched_context,
            deadline,
            watchdog,
        )
    }
}

#[cfg(unix)]
struct SocketCleanupGuard(PathBuf);

#[cfg(unix)]
impl Drop for SocketCleanupGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(unix)]
fn run_peer_hook(
    socket_path: &str,
    chunk_index: usize,
    deadline: Instant,
    watchdog: &Watchdog,
) -> Result<(String, Option<DeliverySocket>), ContextError> {
    use std::os::unix::net::UnixStream;

    while Instant::now() < deadline {
        if watchdog.expired() {
            return Err(ContextError::watchdog());
        }
        match UnixStream::connect(socket_path) {
            Ok(mut stream) => {
                let _ = stream.set_nonblocking(true);
                let request = format!(
                    "{}\n",
                    json!({ "index": chunk_index, "pid": std::process::id() })
                );
                if write_all_nonblocking(&mut stream, request.as_bytes(), deadline, watchdog)
                    .is_err()
                {
                    if watchdog.expired() {
                        return Err(ContextError::watchdog());
                    }
                    sleep_bounded(PEER_RETRY_INTERVAL, watchdog)?;
                    continue;
                }
                match read_line_nonblocking(
                    &mut stream,
                    MAX_PEER_RESPONSE_BYTES,
                    deadline,
                    watchdog,
                ) {
                    Ok(line) => {
                        let packet: Value = match serde_json::from_slice(&line) {
                            Ok(value) => value,
                            Err(_) => {
                                sleep_bounded(PEER_RETRY_INTERVAL, watchdog)?;
                                continue;
                            }
                        };
                        let accepted = packet
                            .get("accepted")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        if !accepted {
                            let message = packet
                                .get("message")
                                .and_then(Value::as_str)
                                .filter(|value| !value.is_empty())
                                .unwrap_or("context was not accepted")
                                .to_string();
                            let retry_native =
                                packet.get("retryNative").and_then(Value::as_bool) == Some(true);
                            let _ = write_all_nonblocking(
                                &mut stream,
                                b"delivered\n",
                                deadline,
                                watchdog,
                            );
                            let _ = stream.shutdown(std::net::Shutdown::Write);
                            return Err(ContextError {
                                message,
                                context_rejected: true,
                                retry_native,
                                watchdog_expired: false,
                            });
                        }
                        let Some(context) = packet.get("context").and_then(Value::as_str) else {
                            sleep_bounded(PEER_RETRY_INTERVAL, watchdog)?;
                            continue;
                        };
                        return Ok((context.to_string(), Some(stream)));
                    }
                    Err(error) if error.watchdog_expired => return Err(error),
                    Err(_) => {
                        sleep_bounded(PEER_RETRY_INTERVAL, watchdog)?;
                    }
                }
            }
            Err(_) => {
                sleep_bounded(PEER_RETRY_INTERVAL, watchdog)?;
            }
        }
    }
    Err(ContextError::plain("current context chunk unavailable"))
}

#[cfg(unix)]
fn finish_peer_delivery(
    mut stream: DeliverySocket,
    watchdog: &Watchdog,
) -> Result<(), ContextError> {
    use std::os::fd::AsRawFd;

    let deadline = watchdog
        .remaining()
        .map(|rem| Instant::now() + rem)
        .unwrap_or_else(|| Instant::now() + SOCKET_COORDINATION_TIMEOUT);
    write_all_nonblocking(&mut stream, b"delivered\n", deadline, watchdog)?;
    let mut buf = [0u8; 64];
    loop {
        if watchdog.expired() {
            return Err(ContextError::watchdog());
        }
        match stream.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                poll_fd(
                    stream.as_raw_fd(),
                    libc::POLLIN,
                    PRIMARY_POLL_INTERVAL,
                    watchdog,
                )?;
            }
            Err(_) => return Ok(()),
        }
    }
}

#[cfg(unix)]
enum PeerState {
    ReadingRequest {
        buf: Vec<u8>,
    },
    WaitingContext {
        index: usize,
        pid: i32,
    },
    WritingResponse {
        index: usize,
        pid: i32,
        chunk_non_empty: bool,
        payload: Vec<u8>,
        offset: usize,
    },
    ReadingAck {
        index: usize,
        pid: i32,
        chunk_non_empty: bool,
        buf: Vec<u8>,
    },
}

#[cfg(unix)]
struct PeerConn {
    stream: std::os::unix::net::UnixStream,
    state: PeerState,
}

#[cfg(unix)]
fn coordinate_primary_peers(
    listener: &std::os::unix::net::UnixListener,
    fresh_state: Option<&FreshContextState>,
    mut context_result: Option<Result<String, ContextError>>,
    context_file: Option<&str>,
    dispatched_context: bool,
    deadline: Instant,
    watchdog: &Watchdog,
) -> Result<(String, Option<DeliverySocket>), ContextError> {
    use std::os::fd::AsRawFd;

    let mut peers: Vec<PeerConn> = Vec::new();
    let mut delivered_indexes: BTreeSet<usize> = BTreeSet::new();
    let mut delivered = 0usize;
    let mut held: BTreeMap<usize, (std::os::unix::net::UnixStream, i32)> = BTreeMap::new();

    while delivered < 7 && Instant::now() < deadline {
        if watchdog.expired() {
            return Err(ContextError::watchdog());
        }
        if context_result.is_none() {
            if let Some(state) = fresh_state {
                context_result = poll_fresh_context(state, context_file, dispatched_context);
            }
        }
        loop {
            match listener.accept() {
                Ok((stream, _)) => {
                    let _ = stream.set_nonblocking(true);
                    peers.push(PeerConn {
                        stream,
                        state: PeerState::ReadingRequest { buf: Vec::new() },
                    });
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }

        let mut next_peers = Vec::with_capacity(peers.len());
        for mut peer in peers {
            let mut keep = true;
            let mut held_entry: Option<(usize, i32)> = None;
            loop {
                match &mut peer.state {
                    PeerState::ReadingRequest { buf } => {
                        let mut tmp = [0u8; 128];
                        match peer.stream.read(&mut tmp) {
                            Ok(0) => {
                                keep = false;
                                break;
                            }
                            Ok(n) => {
                                buf.extend_from_slice(&tmp[..n]);
                                if buf.len() > MAX_PEER_REQUEST_BYTES {
                                    keep = false;
                                    break;
                                }
                                if !buf.ends_with(b"\n") {
                                    continue;
                                }
                                let parsed = serde_json::from_slice::<Value>(buf).ok();
                                let index = parsed
                                    .as_ref()
                                    .and_then(|v| v.get("index"))
                                    .and_then(Value::as_u64)
                                    .and_then(|n| usize::try_from(n).ok());
                                let pid = parsed
                                    .as_ref()
                                    .and_then(|v| v.get("pid"))
                                    .and_then(Value::as_i64)
                                    .and_then(|n| i32::try_from(n).ok());
                                match (index, pid) {
                                    (Some(index), Some(pid))
                                        if (1..=7).contains(&index)
                                            && pid > 1
                                            && !delivered_indexes.contains(&index) =>
                                    {
                                        delivered_indexes.insert(index);
                                        peer.state = PeerState::WaitingContext { index, pid };
                                    }
                                    _ => {
                                        keep = false;
                                        break;
                                    }
                                }
                            }
                            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                            Err(_) => {
                                keep = false;
                                break;
                            }
                        }
                    }
                    PeerState::WaitingContext { index, pid } => {
                        let Some(result) = context_result.as_ref() else {
                            break;
                        };
                        let (accepted, chunk, message, retry_native) = match result {
                            Ok(context) => (true, hook_context_chunk(context, *index), None, false),
                            Err(error) => (
                                false,
                                String::new(),
                                Some(error.message.as_str()),
                                error.retry_native,
                            ),
                        };
                        let packet = PeerPacket {
                            accepted,
                            context: &chunk,
                            message,
                            retry_native,
                        };
                        let mut payload =
                            serde_json::to_vec(&packet).unwrap_or_else(|_| b"{}".to_vec());
                        payload.push(b'\n');
                        peer.state = PeerState::WritingResponse {
                            index: *index,
                            pid: *pid,
                            chunk_non_empty: !chunk.is_empty(),
                            payload,
                            offset: 0,
                        };
                    }
                    PeerState::WritingResponse {
                        index,
                        pid,
                        chunk_non_empty,
                        payload,
                        offset,
                    } => match peer.stream.write(&payload[*offset..]) {
                        Ok(0) => {
                            keep = false;
                            break;
                        }
                        Ok(n) => {
                            *offset += n;
                            if *offset >= payload.len() {
                                peer.state = PeerState::ReadingAck {
                                    index: *index,
                                    pid: *pid,
                                    chunk_non_empty: *chunk_non_empty,
                                    buf: Vec::new(),
                                };
                            }
                        }
                        Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                        Err(_) => {
                            keep = false;
                            break;
                        }
                    },
                    PeerState::ReadingAck {
                        index,
                        pid,
                        chunk_non_empty,
                        buf,
                    } => {
                        let mut tmp = [0u8; 32];
                        match peer.stream.read(&mut tmp) {
                            Ok(0) => {
                                keep = false;
                                break;
                            }
                            Ok(n) => {
                                buf.extend_from_slice(&tmp[..n]);
                                if buf.as_slice() == b"delivered\n" {
                                    delivered += 1;
                                    if *chunk_non_empty {
                                        held_entry = Some((*index, *pid));
                                    }
                                    keep = false;
                                    break;
                                } else if buf.len() > MAX_PEER_ACK_BYTES {
                                    keep = false;
                                    break;
                                }
                            }
                            Err(error) if error.kind() == ErrorKind::WouldBlock => break,
                            Err(_) => {
                                keep = false;
                                break;
                            }
                        }
                    }
                }
            }
            if let Some((index, pid)) = held_entry {
                held.insert(index, (peer.stream, pid));
            } else if keep {
                next_peers.push(peer);
            }
        }
        peers = next_peers;

        if delivered >= 7 {
            break;
        }

        let mut pollfds = Vec::with_capacity(1 + peers.len());
        pollfds.push(libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        });
        for peer in &peers {
            let events = match peer.state {
                PeerState::ReadingRequest { .. } | PeerState::ReadingAck { .. } => libc::POLLIN,
                PeerState::WritingResponse { .. } => libc::POLLOUT,
                PeerState::WaitingContext { .. } => 0,
            };
            if events != 0 {
                pollfds.push(libc::pollfd {
                    fd: peer.stream.as_raw_fd(),
                    events,
                    revents: 0,
                });
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        let step = remaining.min(PRIMARY_POLL_INTERVAL);
        let bounded = watchdog.remaining().map_or(step, |wd| step.min(wd));
        let timeout_ms = duration_to_poll_timeout_ms(bounded);
        unsafe {
            libc::poll(
                pollfds.as_mut_ptr(),
                pollfds.len() as libc::nfds_t,
                timeout_ms,
            );
        }
    }

    drop(peers);

    if watchdog.expired() {
        return Err(ContextError::watchdog());
    }
    let context = match context_result {
        Some(Ok(context)) => context,
        Some(Err(error)) => return Err(error),
        None => {
            return Err(ContextError::plain(
                "current context was not delivered to every hook",
            ))
        }
    };
    if delivered != 7 {
        return Err(ContextError::plain(
            "current context was not delivered to every hook",
        ));
    }

    for (_index, (stream, pid)) in held {
        drop(stream);
        wait_process_gone(pid, deadline, watchdog)?;
        sleep_bounded(PEER_RELEASE_SETTLE, watchdog)?;
    }

    Ok((hook_context_chunk(&context, 0), None))
}

#[cfg(unix)]
fn wait_process_gone(pid: i32, deadline: Instant, watchdog: &Watchdog) -> Result<(), ContextError> {
    if pid <= 1 {
        return Ok(());
    }
    while Instant::now() < deadline {
        if watchdog.expired() {
            return Err(ContextError::watchdog());
        }
        let rc = unsafe { libc::kill(pid, 0) };
        if rc != 0 && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            return Ok(());
        }
        sleep_bounded(PROCESS_GONE_POLL, watchdog)?;
    }
    Ok(())
}

#[cfg(unix)]
fn poll_fd(
    fd: libc::c_int,
    events: libc::c_short,
    step: Duration,
    watchdog: &Watchdog,
) -> Result<(), ContextError> {
    if watchdog.expired() {
        return Err(ContextError::watchdog());
    }
    let bounded = watchdog.remaining().map_or(step, |wd| step.min(wd));
    let timeout_ms = duration_to_poll_timeout_ms(bounded);
    let mut pfd = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
    if rc < 0 && io::Error::last_os_error().kind() != ErrorKind::Interrupted {
        return Err(ContextError::plain("socket poll failed"));
    }
    if watchdog.expired() {
        return Err(ContextError::watchdog());
    }
    Ok(())
}

#[cfg(unix)]
fn write_all_nonblocking(
    stream: &mut std::os::unix::net::UnixStream,
    data: &[u8],
    deadline: Instant,
    watchdog: &Watchdog,
) -> Result<(), ContextError> {
    use std::os::fd::AsRawFd;

    let mut offset = 0usize;
    while offset < data.len() {
        if watchdog.expired() {
            return Err(ContextError::watchdog());
        }
        if Instant::now() >= deadline {
            return Err(ContextError::plain("context chunk timed out"));
        }
        match stream.write(&data[offset..]) {
            Ok(0) => return Err(ContextError::plain("context chunk closed before delivery")),
            Ok(n) => offset += n,
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                poll_fd(
                    stream.as_raw_fd(),
                    libc::POLLOUT,
                    remaining.min(PRIMARY_POLL_INTERVAL),
                    watchdog,
                )?;
            }
            Err(error) => return Err(ContextError::plain(error.to_string())),
        }
    }
    Ok(())
}

#[cfg(unix)]
fn read_line_nonblocking(
    stream: &mut std::os::unix::net::UnixStream,
    max_bytes: usize,
    deadline: Instant,
    watchdog: &Watchdog,
) -> Result<Vec<u8>, ContextError> {
    use std::os::fd::AsRawFd;

    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        if watchdog.expired() {
            return Err(ContextError::watchdog());
        }
        if Instant::now() >= deadline {
            return Err(ContextError::plain("context chunk timed out"));
        }
        match stream.read(&mut tmp) {
            Ok(0) => return Err(ContextError::plain("context chunk closed before delivery")),
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if buf.len() > max_bytes {
                    return Err(ContextError::plain("invalid context chunk"));
                }
                if buf.ends_with(b"\n") {
                    return Ok(buf);
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                poll_fd(
                    stream.as_raw_fd(),
                    libc::POLLIN,
                    remaining.min(PRIMARY_POLL_INTERVAL),
                    watchdog,
                )?;
            }
            Err(error) => return Err(ContextError::plain(error.to_string())),
        }
    }
}

fn sleep_bounded(step: Duration, watchdog: &Watchdog) -> Result<(), ContextError> {
    if watchdog.expired() {
        return Err(ContextError::watchdog());
    }
    let bounded = watchdog.remaining().map_or(step, |wd| step.min(wd));
    if !bounded.is_zero() {
        thread::sleep(bounded);
    }
    if watchdog.expired() {
        return Err(ContextError::watchdog());
    }
    Ok(())
}

#[cfg(unix)]
fn read_hook_input(timeout: Duration, watchdog: &Watchdog) -> Result<String, ()> {
    let fd = libc::STDIN_FILENO;
    let deadline = Instant::now() + timeout;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 65_536];

    loop {
        if watchdog.expired() {
            return Err(());
        }
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let remaining = deadline.saturating_duration_since(now);
        let bounded = watchdog
            .remaining()
            .map_or(remaining, |wd| remaining.min(wd));
        let timeout_ms = duration_to_poll_timeout_ms(bounded);
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ready = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if ready < 0 {
            if io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if ready == 0 {
            if watchdog.expired() {
                return Err(());
            }
            break;
        }
        if (pfd.revents & (libc::POLLIN | libc::POLLHUP)) != 0 {
            let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n < 0 {
                let err = io::Error::last_os_error().kind();
                if err == ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n as usize]);
        } else {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

#[cfg(not(unix))]
fn read_hook_input(_timeout: Duration, _watchdog: &Watchdog) -> Result<String, ()> {
    let mut bytes = Vec::new();
    let _ = io::stdin().read_to_end(&mut bytes);
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

fn report_context_failure(events_file: Option<&str>, failure: Option<&ContextFailureEvent>) {
    let (Some(events_path), Some(failure)) = (events_file, failure) else {
        return;
    };
    if let Ok(line) = serde_json::to_string(failure) {
        let _ = append_line_best_effort(events_path, &line);
    }
}

fn append_json_line<T: Serialize>(path: &str, value: &T) -> io::Result<()> {
    let line = serde_json::to_string(value)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    append_line_best_effort(path, &line)
}

fn append_line_best_effort(path: &str, line: &str) -> io::Result<()> {
    // Combine record bytes and trailing newline into a single O_APPEND write so
    // concurrent hook processes never interleave JSON and '\n' across records.
    let mut record = Vec::with_capacity(line.len() + 1);
    record.extend_from_slice(line.as_bytes());
    record.push(b'\n');
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(&record)
}

fn write_json_stdout<T: Serialize>(stdout: &mut dyn Write, value: &T) -> io::Result<()> {
    serde_json::to_writer(&mut *stdout, value)
        .map_err(|error| io::Error::new(ErrorKind::InvalidData, error))?;
    stdout.flush()
}

fn unix_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

fn utc_iso_millis_now() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let days = (total_secs / 86_400) as i64;
    let secs_of_day = total_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;
    // Howard Hinnant's civil_from_days algorithm (UTC, no timezone files needed).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn random_u64() -> u64 {
    #[cfg(unix)]
    {
        let mut bytes = [0u8; 8];
        if let Ok(mut f) = fs::File::open("/dev/urandom") {
            if f.read_exact(&mut bytes).is_ok() {
                return u64::from_ne_bytes(bytes);
            }
        }
    }
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
    hasher.write_u32(std::process::id());
    if let Ok(elapsed) = SystemTime::now().duration_since(UNIX_EPOCH) {
        hasher.write_u128(elapsed.as_nanos());
    }
    hasher.finish()
}

fn generate_request_id(now_ms: u64) -> String {
    let pid = std::process::id();
    let mut rng: u64 = random_u64();
    const ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut suffix = [0u8; 11];
    for slot in &mut suffix {
        *slot = ALPHABET[(rng % 36) as usize];
        rng /= 36;
    }
    let suffix = std::str::from_utf8(&suffix).unwrap_or("0");
    format!("{now_ms}-{pid}-{suffix}")
}

#[cfg(unix)]
fn duration_to_poll_timeout_ms(duration: Duration) -> libc::c_int {
    if duration.is_zero() {
        0
    } else {
        duration.as_millis().clamp(1, i32::MAX as u128) as libc::c_int
    }
}

fn hex_prefix_24(digest: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(24);
    for &byte in &digest[..12] {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(any(test, feature = "test-support"))]
pub const TEST_STDOUT_FILE_ENV: &str = "CHARIOX_TEST_CLAUDE_HOOK_STDOUT_FILE";
#[cfg(any(test, feature = "test-support"))]
pub const TEST_WATCHDOG_MS_ENV: &str = "CHARIOX_TEST_CLAUDE_HOOK_WATCHDOG_MS";
#[cfg(any(test, feature = "test-support"))]
pub const TEST_PERMISSION_WAIT_MS_ENV: &str = "CHARIOX_TEST_CLAUDE_HOOK_PERMISSION_WAIT_MS";
#[cfg(any(test, feature = "test-support"))]
pub const TEST_STDIN_TIMEOUT_MS_ENV: &str = "CHARIOX_TEST_CLAUDE_HOOK_STDIN_TIMEOUT_MS";

/// Subprocess entrypoint invoked by unit tests running under a libtest binary
/// (rather than `chariox-kernel`). Writes hook stdout to
/// `CHARIOX_TEST_CLAUDE_HOOK_STDOUT_FILE` when set so libtest's banner never
/// mixes with hook JSON output.
#[cfg(any(test, feature = "test-support"))]
pub fn run_claude_native_hook_for_test_subprocess() -> ! {
    let mut config = HookConfig::default();
    if let Ok(ms) = env::var(TEST_WATCHDOG_MS_ENV)
        .and_then(|v| v.parse::<u64>().map_err(|_| env::VarError::NotPresent))
    {
        config.watchdog_timeout = Duration::from_millis(ms);
    }
    if let Ok(ms) = env::var(TEST_PERMISSION_WAIT_MS_ENV)
        .and_then(|v| v.parse::<u64>().map_err(|_| env::VarError::NotPresent))
    {
        config.permission_wait = Duration::from_millis(ms);
    }
    if let Ok(ms) = env::var(TEST_STDIN_TIMEOUT_MS_ENV)
        .and_then(|v| v.parse::<u64>().map_err(|_| env::VarError::NotPresent))
    {
        config.stdin_timeout = Duration::from_millis(ms);
    }
    let mut stdout_buf = Vec::new();
    let mut stderr = io::stderr().lock();
    let code = run_claude_native_hook_inner(&mut stdout_buf, &mut stderr, config);
    if let Ok(stdout_path) = env::var(TEST_STDOUT_FILE_ENV) {
        let _ = fs::write(stdout_path, &stdout_buf);
    } else {
        let _ = io::stdout().write_all(&stdout_buf);
        let _ = io::stdout().flush();
    }
    std::process::exit(code);
}
