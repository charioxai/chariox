// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 3205 Step 5: refresh an idle Claude assistant's prompt cache in the background while the
//! person speaks, using a throw-away `--fork-session --no-session-persistence` invocation that
//! shares the live run's exact system/tools/messages prefix without mutating the live session.
//!
//! Every warm-up child is spawned through the run's `PreparedDomain`, `ProviderSpawnGate`, and
//! `process_spawn::spawn_command`, and registered on `ClaudeRuntimeState` so stopping, restarting,
//! or dropping the provider run tears down any in-flight warm-up child immediately.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::Notify;

use super::process::{ClaudeChild, ClaudeOwnedChild, ClaudeRuntimeProcess};
use super::state::ClaudeRuntimeState;
use crate::provider::{ProviderCredentialEnvironment, ProviderSpawnGate};
use crate::runtime::process_resources::{PreparedDomain, ProcessDomain};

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

#[derive(Default)]
struct ActiveWarmupSlot {
    cancelled: bool,
    process: Option<ClaudeRuntimeProcess>,
    resources: Option<ProcessDomain>,
}

/// Run-owned handle for an in-flight background prompt-cache warm-up child.
#[derive(Clone, Default)]
pub struct ActiveClaudeContextWarmup {
    inner: Arc<Mutex<ActiveWarmupSlot>>,
    notify: Arc<Notify>,
}

impl ActiveClaudeContextWarmup {
    pub fn is_cancelled(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .cancelled
    }

    /// Registers a freshly spawned warm-up process under this run handle. If the run was already
    /// stopped while spawning, retires the child immediately and returns `false`.
    fn attach(&self, process: ClaudeRuntimeProcess, resources: ProcessDomain) -> bool {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.cancelled {
            drop(guard);
            process.retire();
            drop(resources);
            return false;
        }
        guard.process = Some(process);
        guard.resources = Some(resources);
        true
    }

    /// Synchronously cancels and tears down the warm-up process and its process domain.
    pub fn stop(&self) {
        let (process, resources) = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.cancelled = true;
            (guard.process.take(), guard.resources.take())
        };
        self.notify.notify_waiters();
        if let Some(process) = process {
            process.retire();
        }
        drop(resources);
    }

    #[cfg(test)]
    fn pid(&self) -> Option<u32> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .process
            .as_ref()
            .map(ClaudeRuntimeProcess::id)
    }

    async fn cancelled(&self) {
        loop {
            let notified = self.notify.notified();
            if self.is_cancelled() {
                return;
            }
            notified.await;
        }
    }
}

/// Specification for running one run-owned throw-away Claude prompt-cache warm-up.
pub struct ClaudeContextWarmupSpec {
    pub run_id: String,
    pub resource_unit: String,
    pub spawn_gate: ProviderSpawnGate,
    pub handle: ActiveClaudeContextWarmup,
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
/// in the background. Stamps `last_context_warmup_at_ms` atomically so concurrent callers coalesce
/// and registers an `ActiveClaudeContextWarmup` on `state` for run-owned teardown.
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

    if let Some(previous) = state.active_context_warmup.take() {
        previous.stop();
    }
    let handle = ActiveClaudeContextWarmup::default();
    state.active_context_warmup = Some(handle.clone());
    state.last_context_warmup_at_ms = Some(now_ms);
    let run_id = state.run_context.id().to_string();
    let resource_unit = state
        .run_context
        .agent_instance_id()
        .unwrap_or(state.run_context.id())
        .to_string();
    Some(ClaudeContextWarmupSpec {
        run_id,
        resource_unit,
        spawn_gate: state.spawn_gate.clone(),
        handle,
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

fn spawn_warmup_child(
    spec: &ClaudeContextWarmupSpec,
) -> Option<(
    ClaudeRuntimeProcess,
    std::process::ChildStdout,
    ProcessDomain,
)> {
    spec.spawn_gate
        .start(|| {
            let prepared = PreparedDomain::new(&spec.resource_unit).map_err(|error| {
                crate::error::DaemonError::LocalTransport {
                    operation: "claude_context_warmup",
                    message: error.to_string(),
                }
            })?;
            let run =
                prepared
                    .run()
                    .map_err(|error| crate::error::DaemonError::LocalTransport {
                        operation: "claude_context_warmup",
                        message: error.to_string(),
                    })?;
            let (program, args) = prepared.command(spec.program.clone(), spec.args.clone());
            let mut command = crate::process_spawn::command(program);
            command
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            for (name, _) in std::env::vars() {
                if crate::secret::secret_like_env_name(&name) {
                    command.env_remove(name);
                }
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
            crate::provider::process_owner::stamp(&mut command);
            command.env("CHARIOX_PROVIDER_RUN_ID", &spec.run_id);
            if let Some(dir) = &spec.working_directory {
                command.current_dir(dir);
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
            let mut child =
                crate::process_spawn::spawn_command(command, &run).map_err(|error| {
                    crate::error::DaemonError::LocalTransport {
                        operation: "claude_context_warmup",
                        message: error.to_string(),
                    }
                })?;
            let Some(stdout) = child.stdout.take() else {
                let owned = ClaudeRuntimeProcess::new(ClaudeOwnedChild::new(
                    ClaudeChild::started(child),
                    Some(run),
                ));
                owned.retire();
                return Err(crate::error::DaemonError::LocalTransport {
                    operation: "claude_context_warmup",
                    message: "warmup child missing stdout".to_string(),
                });
            };
            let pid = child.id();
            let owned = ClaudeRuntimeProcess::new(ClaudeOwnedChild::new(
                ClaudeChild::started(child),
                Some(run),
            ));
            let resources = match prepared.start(pid) {
                Ok(resources) => resources,
                Err(error) => {
                    owned.retire();
                    return Err(crate::error::DaemonError::LocalTransport {
                        operation: "claude_context_warmup",
                        message: error.to_string(),
                    });
                }
            };
            Ok((owned, stdout, resources))
        })
        .ok()
}

/// Runs one run-owned throw-away Claude context warm-up child under `timeout`, stopping immediately
/// on `result`, on any `tool_use` attempt, on timeout, or when the owning provider run stops.
/// Logs numeric metrics only.
pub async fn run_claude_context_warmup(
    spec: ClaudeContextWarmupSpec,
    timeout: Duration,
) -> ClaudeContextWarmupOutcome {
    let started = Instant::now();
    if spec.handle.is_cancelled() {
        return log_and_return(
            &spec.run_id,
            spec.idle_ms,
            ClaudeContextWarmupOutcome {
                outcome: "cancelled",
                elapsed_ms: started.elapsed().as_millis() as u64,
                cache_read_tokens: None,
                cache_creation_tokens: None,
            },
        );
    }

    let Some((process, stdout, resources)) = spawn_warmup_child(&spec) else {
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
    if !spec.handle.attach(process, resources) {
        return log_and_return(
            &spec.run_id,
            spec.idle_ms,
            ClaudeContextWarmupOutcome {
                outcome: "cancelled",
                elapsed_ms: started.elapsed().as_millis() as u64,
                cache_read_tokens: None,
                cache_creation_tokens: None,
            },
        );
    }

    let (line_tx, mut line_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    let _reader_thread = std::thread::Builder::new()
        .name("claude-warmup-stdout".to_string())
        .spawn(move || {
            let reader = BufReader::new(stdout);
            for line in reader.lines() {
                let Ok(line) = line else {
                    break;
                };
                if line_tx.send(line).is_err() {
                    break;
                }
            }
        });

    let mut cache_read_tokens = None;
    let mut cache_creation_tokens = None;

    let read_future = async {
        while let Some(line) = line_rx.recv().await {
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
    };

    let outcome_label = tokio::select! {
        biased;
        () = spec.handle.cancelled() => "cancelled",
        result = tokio::time::timeout(timeout, read_future) => result.unwrap_or("timeout"),
    };

    // Always retire the warm-up process and release its ProcessDomain on completion/cancel/timeout.
    let handle = spec.handle.clone();
    let _ = tokio::task::spawn_blocking(move || handle.stop()).await;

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

        // 5. Idle >= threshold -> eligible, strips hook env vars, keeps config dir, registers handle.
        let spec = prepare_claude_context_warmup(&mut state, 500_000, 270_000)
            .expect("idle run with history should warm");
        assert_eq!(spec.idle_ms, 400_000);
        assert!(!spec.env.contains_key("CHARIOX_CLAUDE_NATIVE_EVENTS"));
        assert_eq!(
            spec.env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some("/tmp/cfg")
        );
        assert!(state.active_context_warmup.is_some());

        // 6. Immediate second press within cooldown -> skipped.
        assert!(prepare_claude_context_warmup(&mut state, 510_000, 270_000).is_none());

        // 7. After cooldown elapses -> eligible again and cancels prior handle.
        assert!(prepare_claude_context_warmup(
            &mut state,
            500_000 + CLAUDE_CONTEXT_WARMUP_COOLDOWN_MS,
            270_000
        )
        .is_some());
        assert!(spec.handle.is_cancelled());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn row_3205_step5_runner_handles_warmed_tool_blocked_timeout_and_run_stop() {
        let base_spec = |script: &str| ClaudeContextWarmupSpec {
            run_id: "run-test".to_string(),
            resource_unit: "run-test".to_string(),
            spawn_gate: ProviderSpawnGate::default(),
            handle: ActiveClaudeContextWarmup::default(),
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

        // 4. Stopping the owning provider run immediately tears down an in-flight warm-up child.
        let stop_spec = base_spec("sleep 15");
        let run_handle = stop_spec.handle.clone();
        let task = tokio::spawn(run_claude_context_warmup(
            stop_spec,
            Duration::from_secs(15),
        ));
        let pid = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Some(pid) = run_handle.pid() {
                    return pid;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .expect("warmup child should register its PID on the run handle");

        let stopper = run_handle.clone();
        tokio::task::spawn_blocking(move || stopper.stop())
            .await
            .unwrap();
        let cancelled = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("warmup task must end promptly on run stop")
            .unwrap();
        assert_eq!(cancelled.outcome, "cancelled");
        assert!(cancelled.elapsed_ms < 3_000);
        let alive = unsafe { libc::kill(pid as libc::pid_t, 0) == 0 };
        assert!(
            !alive,
            "warm-up child PID {pid} must be terminated on run stop"
        );
    }
}
