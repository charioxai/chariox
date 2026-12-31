// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 3205 Step 5: refresh an idle Claude assistant's prompt cache in the background while the
//! person speaks, using a throw-away `--fork-session --no-session-persistence` invocation that
//! shares the live run's exact system/tools/messages prefix without mutating the live session.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};

use super::state::ClaudeRuntimeState;
use crate::provider::ProviderCredentialEnvironment;

/// Refresh prompt cache when the last completed turn is at least 4m 30s old
/// (just ahead of Anthropic's 5-minute ephemeral prompt-cache expiry).
pub const CLAUDE_CONTEXT_WARMUP_IDLE_THRESHOLD_MS: u64 = 270_000;

/// Minimum interval between warm-up requests for the same run so rapid presses never double-spend.
pub const CLAUDE_CONTEXT_WARMUP_COOLDOWN_MS: u64 = 240_000;

/// Hard wall-clock ceiling for a background cache warm-up child.
pub const CLAUDE_CONTEXT_WARMUP_TIMEOUT: Duration = Duration::from_secs(15);

/// Minimal prompt that keeps output to a single token and forbids tool calls.
pub const CLAUDE_CONTEXT_WARMUP_PROMPT: &str =
    "Reply with only the single word ok. Do not call any tools.";

/// Inline settings object that prevents any hooks from firing inside the throw-away fork.
const WARMUP_DISABLE_HOOKS_SETTINGS: &str = r#"{"disableAllHooks":true}"#;

/// Detached specification for running one throw-away Claude prompt-cache warm-up.
pub struct ClaudeContextWarmupSpec {
    pub run_id: String,
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub credentials: ProviderCredentialEnvironment,
    pub env_remove: Vec<String>,
    pub working_directory: Option<PathBuf>,
    pub idle_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeContextWarmupOutcome {
    pub outcome: &'static str,
    pub elapsed_ms: u64,
    pub cache_read_tokens: Option<u64>,
    pub cache_creation_tokens: Option<u64>,
}

/// Builds the CLI argument list for a throw-away `--fork-session --no-session-persistence`
/// prompt-cache warm-up, preserving every flag that shapes the provider's prompt-cache prefix
/// (`--model`, `--effort`, `--permission-mode`, `--mcp-config`, `--strict-mcp-config`, `--tools`,
/// `--setting-sources`, `--allowedTools`, `--append-system-prompt`, `--system-prompt`) while
/// stripping live-session, hook, and permission-bypass flags.
pub fn build_claude_context_warmup_args(live_args: &[String], session_id: &str) -> Vec<String> {
    let mut args = vec![
        "-p".to_string(),
        CLAUDE_CONTEXT_WARMUP_PROMPT.to_string(),
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--verbose".to_string(),
        "--resume".to_string(),
        session_id.to_string(),
        "--fork-session".to_string(),
        "--no-session-persistence".to_string(),
        "--settings".to_string(),
        WARMUP_DISABLE_HOOKS_SETTINGS.to_string(),
    ];

    let mut iter = live_args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--model"
            | "--effort"
            | "--permission-mode"
            | "--mcp-config"
            | "--tools"
            | "--setting-sources"
            | "--allowedTools"
            | "--append-system-prompt"
            | "--system-prompt" => {
                if let Some(value) = iter.next() {
                    args.push(arg.clone());
                    args.push(value.clone());
                }
            }
            "--strict-mcp-config" => {
                args.push(arg.clone());
            }
            "--session-id"
            | "--resume"
            | "--settings"
            | "--input-format"
            | "--output-format"
            | "--permission-prompt-tool" => {
                let _ = iter.next();
            }
            _ if arg.starts_with("--model=")
                || arg.starts_with("--effort=")
                || arg.starts_with("--permission-mode=")
                || arg.starts_with("--mcp-config=")
                || arg.starts_with("--tools=")
                || arg.starts_with("--setting-sources=")
                || arg.starts_with("--allowedTools=")
                || arg.starts_with("--append-system-prompt=")
                || arg.starts_with("--system-prompt=") =>
            {
                args.push(arg.clone());
            }
            _ => {}
        }
    }

    args
}

fn filter_warmup_env(live_env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    live_env
        .iter()
        .filter(|(key, _)| {
            !key.starts_with("CHARIOX_CLAUDE_NATIVE_")
                && *key != "CHARIOX_CLAUDE_SETTINGS_FILE"
                && *key != "CHARIOX_CLAUDE_USAGE_FILE"
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

/// Checks whether `state` is an idle, live Claude run whose prompt cache is stale enough to warm
/// in the background. Stamps `last_context_warmup_at_ms` atomically so concurrent callers coalesce.
pub fn prepare_claude_context_warmup(
    state: &mut ClaudeRuntimeState,
    now_ms: u64,
    min_idle_ms: u64,
) -> Option<ClaudeContextWarmupSpec> {
    if state.is_process_parked()
        || state.exit_reported
        || state.active_turn_id.is_some()
        || state.active_prompt_message.is_some()
        || state.own_turn
    {
        return None;
    }
    let session_id = state
        .session_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())?;
    let last_done_ms = state.last_turn_completed_at_ms?;
    let idle_ms = now_ms.saturating_sub(last_done_ms);
    if idle_ms < min_idle_ms {
        return None;
    }
    if state
        .last_context_warmup_at_ms
        .is_some_and(|last| now_ms.saturating_sub(last) < CLAUDE_CONTEXT_WARMUP_COOLDOWN_MS)
    {
        return None;
    }

    state.last_context_warmup_at_ms = Some(now_ms);
    Some(ClaudeContextWarmupSpec {
        run_id: state.run_context.id().to_string(),
        program: state.program.clone(),
        args: build_claude_context_warmup_args(&state.args, session_id),
        env: filter_warmup_env(&state.env),
        credentials: state.provider_credential_env.clone(),
        env_remove: state.env_remove.clone(),
        working_directory: state.working_directory.clone(),
        idle_ms,
    })
}

fn extract_usage_cache_tokens(value: &Value) -> (Option<u64>, Option<u64>) {
    let usage = value
        .get("usage")
        .or_else(|| value.get("message").and_then(|msg| msg.get("usage")));
    let Some(usage) = usage else {
        return (None, None);
    };
    (
        usage.get("cache_read_input_tokens").and_then(Value::as_u64),
        usage
            .get("cache_creation_input_tokens")
            .and_then(Value::as_u64),
    )
}

fn message_contains_tool_use(value: &Value) -> bool {
    let blocks = value
        .get("message")
        .and_then(|msg| msg.get("content"))
        .and_then(Value::as_array)
        .or_else(|| value.get("content").and_then(Value::as_array));
    blocks.is_some_and(|items| {
        items
            .iter()
            .any(|item| item.get("type").and_then(Value::as_str) == Some("tool_use"))
    })
}

/// Runs one throw-away Claude context warm-up child under `timeout`, stopping immediately on
/// `result`, on any `tool_use` attempt, or on timeout. Logs numeric metrics only.
pub async fn run_claude_context_warmup(
    spec: ClaudeContextWarmupSpec,
    timeout: Duration,
) -> ClaudeContextWarmupOutcome {
    let started = Instant::now();
    let mut command = crate::process_spawn::async_command(&spec.program);
    command
        .args(&spec.args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some(dir) = &spec.working_directory {
        command.current_dir(dir);
    }
    for key in &spec.env_remove {
        command.env_remove(key);
    }
    for (key, value) in &spec.env {
        command.env(key, value);
    }
    for (key, value) in spec.credentials.iter() {
        command.env(key, value);
    }

    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => {
            return log_and_return(
                &spec.run_id,
                spec.idle_ms,
                ClaudeContextWarmupOutcome {
                    outcome: "failed",
                    elapsed_ms: started.elapsed().as_millis() as u64,
                    cache_read_tokens: None,
                    cache_creation_tokens: None,
                },
            );
        }
    };

    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill().await;
        return log_and_return(
            &spec.run_id,
            spec.idle_ms,
            ClaudeContextWarmupOutcome {
                outcome: "failed",
                elapsed_ms: started.elapsed().as_millis() as u64,
                cache_read_tokens: None,
                cache_creation_tokens: None,
            },
        );
    };

    let mut lines = BufReader::new(stdout).lines();
    let mut cache_read_tokens = None;
    let mut cache_creation_tokens = None;

    let read_result = tokio::time::timeout(timeout, async {
        while let Ok(Some(line)) = lines.next_line().await {
            let Ok(value) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let (read_tok, create_tok) = extract_usage_cache_tokens(&value);
            if read_tok.is_some() {
                cache_read_tokens = read_tok;
            }
            if create_tok.is_some() {
                cache_creation_tokens = create_tok;
            }
            if message_contains_tool_use(&value) {
                return "tool_blocked";
            }
            if value.get("type").and_then(Value::as_str) == Some("result") {
                let is_error = value
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                return if is_error { "failed" } else { "warmed" };
            }
        }
        "failed"
    })
    .await;

    let outcome_label = read_result.unwrap_or("timeout");

    if outcome_label != "warmed" {
        let _ = child.kill().await;
    }
    let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;

    log_and_return(
        &spec.run_id,
        spec.idle_ms,
        ClaudeContextWarmupOutcome {
            outcome: outcome_label,
            elapsed_ms: started.elapsed().as_millis() as u64,
            cache_read_tokens,
            cache_creation_tokens,
        },
    )
}

fn log_and_return(
    run_id: &str,
    idle_ms: u64,
    result: ClaudeContextWarmupOutcome,
) -> ClaudeContextWarmupOutcome {
    crate::logging::info_with_fields(
        "daemon.provider",
        "claude context warmup finished",
        serde_json::json!({
            "run_id": run_id,
            "idle_ms": idle_ms,
            "outcome": result.outcome,
            "elapsed_ms": result.elapsed_ms,
            "cache_read_tokens": result.cache_read_tokens,
            "cache_creation_tokens": result.cache_creation_tokens,
        }),
    );
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::provider::claude_runtime::tests::parser_state;

    #[test]
    fn row_3205_step5_warmup_args_preserve_cache_prefix_and_strip_hooks_and_bypass() {
        let live_args = vec![
            "-p".to_string(),
            "--input-format".to_string(),
            "stream-json".to_string(),
            "--output-format".to_string(),
            "stream-json".to_string(),
            "--verbose".to_string(),
            "--session-id".to_string(),
            "old-sid".to_string(),
            "--settings".to_string(),
            "/tmp/live-hooks.json".to_string(),
            "--model".to_string(),
            "claude-sonnet-5-5".to_string(),
            "--effort".to_string(),
            "medium".to_string(),
            "--permission-mode".to_string(),
            "bypassPermissions".to_string(),
            "--allow-dangerously-skip-permissions".to_string(),
            "--permission-prompt-tool".to_string(),
            "mcp__chariox__chariox_permission_prompt".to_string(),
            "--mcp-config".to_string(),
            "/tmp/mcp.json".to_string(),
            "--strict-mcp-config".to_string(),
            "--allowedTools".to_string(),
            "mcp__chariox__*".to_string(),
            "--tools".to_string(),
            String::new(),
        ];
        let args = build_claude_context_warmup_args(&live_args, "live-sid-42");

        assert!(args.windows(2).any(|w| w == ["--resume", "live-sid-42"]));
        assert!(args.contains(&"--fork-session".to_string()));
        assert!(args.contains(&"--no-session-persistence".to_string()));
        assert!(args
            .windows(2)
            .any(|w| w == ["--settings", WARMUP_DISABLE_HOOKS_SETTINGS]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--model", "claude-sonnet-5-5"]));
        assert!(args.windows(2).any(|w| w == ["--effort", "medium"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--permission-mode", "bypassPermissions"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--mcp-config", "/tmp/mcp.json"]));
        assert!(args.contains(&"--strict-mcp-config".to_string()));
        assert!(args
            .windows(2)
            .any(|w| w == ["--allowedTools", "mcp__chariox__*"]));
        assert!(args.windows(2).any(|w| w == ["--tools", ""]));

        // Live-session hooks & permission bypass must never enter the throw-away fork.
        assert!(!args.contains(&"/tmp/live-hooks.json".to_string()));
        assert!(!args.contains(&"--session-id".to_string()));
        assert!(!args.contains(&"--permission-prompt-tool".to_string()));
        assert!(!args.contains(&"--allow-dangerously-skip-permissions".to_string()));
    }

    #[test]
    fn row_3205_step5_prepare_gates_on_idle_history_activity_and_cooldown() {
        let (mut state, _) = parser_state();
        state.active_turn_id = None;
        state.session_id = Some("sid-1".to_string());
        state.env.insert(
            "CHARIOX_CLAUDE_NATIVE_EVENTS".to_string(),
            "/tmp/live-events.jsonl".to_string(),
        );
        state
            .env
            .insert("CLAUDE_CONFIG_DIR".to_string(), "/tmp/cfg".to_string());

        // 1. No prior completed turn -> skip.
        state.last_turn_completed_at_ms = None;
        assert!(prepare_claude_context_warmup(&mut state, 500_000, 270_000).is_none());

        // 2. Recent turn (< threshold) -> skip.
        state.last_turn_completed_at_ms = Some(400_000);
        assert!(prepare_claude_context_warmup(&mut state, 500_000, 270_000).is_none());

        // 3. Active turn in flight -> skip.
        state.last_turn_completed_at_ms = Some(100_000);
        state.active_turn_id = Some("turn-live".to_string());
        assert!(prepare_claude_context_warmup(&mut state, 500_000, 270_000).is_none());
        state.active_turn_id = None;

        // 4. Parked process -> skip.
        state.process_parked = true;
        assert!(prepare_claude_context_warmup(&mut state, 500_000, 270_000).is_none());
        state.process_parked = false;

        // 5. Idle >= threshold -> eligible, strips hook env vars, keeps config dir.
        let spec = prepare_claude_context_warmup(&mut state, 500_000, 270_000)
            .expect("idle run with history should warm");
        assert_eq!(spec.idle_ms, 400_000);
        assert!(!spec.env.contains_key("CHARIOX_CLAUDE_NATIVE_EVENTS"));
        assert_eq!(
            spec.env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some("/tmp/cfg")
        );

        // 6. Immediate second press within cooldown -> skipped.
        assert!(prepare_claude_context_warmup(&mut state, 510_000, 270_000).is_none());

        // 7. After cooldown elapses -> eligible again.
        assert!(prepare_claude_context_warmup(
            &mut state,
            500_000 + CLAUDE_CONTEXT_WARMUP_COOLDOWN_MS,
            270_000
        )
        .is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn row_3205_step5_runner_handles_warmed_tool_blocked_and_timeout() {
        let base_spec = |script: &str| ClaudeContextWarmupSpec {
            run_id: "run-test".to_string(),
            program: "/bin/sh".to_string(),
            args: vec!["-c".to_string(), script.to_string()],
            env: BTreeMap::new(),
            credentials: ProviderCredentialEnvironment::default(),
            env_remove: Vec::new(),
            working_directory: None,
            idle_ms: 300_000,
        };

        // 1. Warmed result extracts numeric cache tokens.
        let warmed = run_claude_context_warmup(
            base_spec(
                r#"printf '%s\n' '{"type":"result","is_error":false,"usage":{"cache_creation_input_tokens":18500,"cache_read_input_tokens":0}}'"#,
            ),
            Duration::from_secs(3),
        )
        .await;
        assert_eq!(warmed.outcome, "warmed");
        assert_eq!(warmed.cache_creation_tokens, Some(18_500));
        assert_eq!(warmed.cache_read_tokens, Some(0));

        // 2. Any tool_use block aborts immediately instead of letting the child wait.
        let blocked = run_claude_context_warmup(
            base_spec(
                r#"printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"tool_use","name":"Bash"}]}}'; sleep 10"#,
            ),
            Duration::from_secs(3),
        )
        .await;
        assert_eq!(blocked.outcome, "tool_blocked");
        assert!(blocked.elapsed_ms < 2_000);

        // 3. Hung process is terminated cleanly at timeout.
        let timed_out =
            run_claude_context_warmup(base_spec("sleep 10"), Duration::from_millis(120)).await;
        assert_eq!(timed_out.outcome, "timeout");
        assert!(timed_out.elapsed_ms < 1_500);
    }
}
