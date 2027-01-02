//! Claude native TUI hook files and launch arguments.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::DaemonError;
use crate::provider::{AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest};

use super::launch_args::{normalized_claude_model, request_uses_metaagent_tools_only};
use super::mcp_config::{
    create_claude_runtime_files_root, materialize_request_claude_mcp_config, ClaudeRuntimeFilesRoot,
};
use super::usage_capture::materialize_claude_usage_capture;

pub const CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS: usize = 8;
pub const CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES: usize = 6_000;
pub const CLAUDE_NATIVE_MAX_HIDDEN_CONTEXT_BYTES: usize =
    CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS * CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES;
/// Guaranteed UTF-8-safe capacity across all hook chunks (every chunk closes at most 3 bytes
/// early to avoid splitting a 4-byte scalar).
pub const CLAUDE_NATIVE_SAFE_HIDDEN_CONTEXT_BYTES: usize =
    CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS * (CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES - 3);
/// The timeout of the kernel interaction a Claude permission request raises.
pub const CLAUDE_NATIVE_PERMISSION_TIMEOUT_SECS: u64 = 300;
/// How long the hook waits for the kernel's decision (`deadline` in the
/// handler): past the longest a provider terminal holds a card, the interaction
/// timeout and a forwarded interaction's relay buffer, so whatever the kernel
/// settles the card with finds it waiting. The kernel always settles first.
pub const CLAUDE_NATIVE_PERMISSION_HOOK_WAIT_SECS: u64 =
    crate::boundary_constants::PROVIDER_TERMINAL_HOLD_LIMIT_SECS
        + CLAUDE_NATIVE_PERMISSION_TIMEOUT_SECS
        + 60;
/// Claude's timeout for the permission hook: past the hook's own wait, and a
/// day for a question, which waits for the person with no deadline of its own.
const CLAUDE_NATIVE_PERMISSION_HOOK_TIMEOUT_SECS: u64 = 86_400;
const _: () =
    assert!(CLAUDE_NATIVE_PERMISSION_HOOK_TIMEOUT_SECS > CLAUDE_NATIVE_PERMISSION_HOOK_WAIT_SECS);

/// The bytes one more section can add to `hidden_context`, separator included,
/// and still fit the chunked hook delivery. Every chunk but the last closes at
/// least 5,997 bytes in, because a UTF-8 scalar is at most four bytes.
pub fn claude_native_hidden_context_room(hidden_context: &str) -> usize {
    let used = hidden_context.trim().len();
    (CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS * (CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES - 3))
        .saturating_sub(used + if used == 0 { 0 } else { 2 })
}

pub fn ensure_claude_native_hidden_context_fits(
    provider_run_id: &str,
    hidden_context: &str,
) -> Result<(), DaemonError> {
    let mut chunk_count = usize::from(!hidden_context.is_empty());
    let mut chunk_bytes = 0usize;
    for scalar in hidden_context.chars() {
        let scalar_bytes = scalar.len_utf8();
        if chunk_bytes > 0 && chunk_bytes + scalar_bytes > CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES {
            chunk_count += 1;
            chunk_bytes = 0;
        }
        chunk_bytes += scalar_bytes;
    }
    if chunk_count <= CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS {
        return Ok(());
    }
    Err(DaemonError::ProviderProtocol {
        provider_run_id: provider_run_id.to_string(),
        operation: "claude_hidden_context_size",
        message: format!(
            "hidden context is {} bytes and requires {} UTF-8-safe chunks; Claude native delivery supports {} chunks of at most {} bytes ({} bytes theoretical maximum). Select fewer or shorter skills or attachments, then send the message again",
            hidden_context.len(),
            chunk_count,
            CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS,
            CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES,
            CLAUDE_NATIVE_MAX_HIDDEN_CONTEXT_BYTES
        ),
    })
}

/// Generic 1-line fallback used only when the specific cancellation block does not fit Claude's
/// native hidden-context budget. Because this line omits which work/waits were cancelled, turns
/// that fall back to it (or drop the block completely) do not settle the underlying notices —
/// they remain pending until a turn delivers the real notice details.
const COMPACT_OWNER_CANCELLATIONS: &str = "<chariox-owner-cancellations>Earlier work or waits were cancelled; keep them cancelled.</chariox-owner-cancellations>";

fn find_owner_cancellations_span(hidden_context: &str) -> Option<(usize, usize)> {
    let open = crate::prompt_assembly::OWNER_CANCELLATIONS_OPEN;
    let close = crate::prompt_assembly::OWNER_CANCELLATIONS_CLOSE;
    let close_start = hidden_context.rfind(close)?;
    let start = hidden_context[..close_start].rfind(open)?;
    Some((start, close_start + close.len()))
}

/// True when `hidden_context` still carries the specific `<chariox-owner-cancellations>` notice
/// details rather than having dropped them or replaced them with the generic 1-line fallback.
pub fn claude_hidden_context_carries_owner_cancellations(hidden_context: &str) -> bool {
    let Some((start, end)) = find_owner_cancellations_span(hidden_context) else {
        return false;
    };
    &hidden_context[start..end] != COMPACT_OWNER_CANCELLATIONS
}

fn replace_owner_cancellations_block(hidden_context: &str, replacement: &str) -> Option<String> {
    let (start, end) = find_owner_cancellations_span(hidden_context)?;
    if replacement.is_empty() {
        let prefix = hidden_context[..start].trim_end_matches('\n');
        let suffix = hidden_context[end..].trim_start_matches('\n');
        let joined = match (prefix.is_empty(), suffix.is_empty()) {
            (true, true) => String::new(),
            (true, false) => suffix.to_string(),
            (false, true) => prefix.to_string(),
            (false, false) => format!("{prefix}\n{suffix}"),
        };
        return Some(joined);
    }
    if &hidden_context[start..end] == replacement {
        return None;
    }
    Some(format!(
        "{}{replacement}{}",
        &hidden_context[..start],
        &hidden_context[end..]
    ))
}

fn fit_recreated_lease_context(
    provider_run_id: &str,
    hidden_context: &str,
) -> Result<Option<String>, DaemonError> {
    let open = crate::prompt_assembly::RECREATED_LEASE_CONTEXT_OPEN;
    let close = crate::prompt_assembly::RECREATED_LEASE_CONTEXT_CLOSE;
    let Some(start) = hidden_context.find(open) else {
        return Ok(None);
    };
    let body_start = start + open.len();
    let Some(body_end) = hidden_context[body_start..]
        .find(close)
        .map(|end| body_start + end)
    else {
        return Ok(None);
    };
    let prefix = &hidden_context[..start];
    let suffix = &hidden_context[body_end + close.len()..];
    let required = format!("{prefix}{suffix}");
    // Mandatory origin, skill, attachment and prompt assembly instructions are never truncated.
    if ensure_claude_native_hidden_context_fits(provider_run_id, &required).is_err() {
        return Ok(None);
    }
    let capacity = CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS * (CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES - 3);
    let room = capacity.saturating_sub(required.len() + open.len() + close.len());
    if room == 0 {
        return Ok(None);
    }
    let body = &hidden_context[body_start..body_end];
    const TRUNCATED: &str = "[truncated]\n";
    // Latest turn is last in the home packet. Retain that turn before older
    // summaries, trimming the start at a UTF-8 boundary and disclosing the cut.
    let keep = room.saturating_sub(TRUNCATED.len());
    if keep == 0 {
        return Ok(None);
    }
    let latest_start = body
        .find("\nLatest turn:\n")
        .map(|index| index + 1)
        .or_else(|| body.starts_with("Latest turn:\n").then_some(0))
        .unwrap_or(body.len());
    let (prior, latest) = body.split_at(latest_start);
    let mut latest_end = latest.len().min(keep);
    while !latest.is_char_boundary(latest_end) {
        latest_end -= 1;
    }
    if !latest.is_empty() && latest_end <= "Latest turn:\n".len() {
        // A header without any latest-turn detail is not a usable replay.
        return Ok(None);
    }
    let prior_room = keep - latest_end;
    let mut begin = prior.len().saturating_sub(prior_room);
    while !prior.is_char_boundary(begin) {
        begin += 1;
    }
    let fitted = format!(
        "{prefix}{open}{TRUNCATED}{}{}{close}{suffix}",
        &prior[begin..],
        &latest[..latest_end]
    );
    ensure_claude_native_hidden_context_fits(provider_run_id, &fitted)?;
    Ok(Some(fitted))
}

fn fit_recovery_and_lease_context(
    provider_run_id: &str,
    mut hidden_context: String,
) -> Result<Option<String>, DaemonError> {
    if let Some(fitted) = crate::prompt_assembly::fit_task_recovery_context_to_budget(
        &hidden_context,
        CLAUDE_NATIVE_SAFE_HIDDEN_CONTEXT_BYTES,
    ) {
        hidden_context = fitted;
        if ensure_claude_native_hidden_context_fits(provider_run_id, &hidden_context).is_ok() {
            return Ok(Some(hidden_context));
        }
    }
    fit_recreated_lease_context(provider_run_id, &hidden_context)
}

// MP-08 / MP-10 / MP-11: optional home replay, task recovery and passive cancellation notices
// are sized against the complete worker turn so none can block a message from being delivered.
pub fn fit_claude_native_hidden_context(
    provider_run_id: &str,
    mut hidden_context: String,
) -> Result<String, DaemonError> {
    if ensure_claude_native_hidden_context_fits(provider_run_id, &hidden_context).is_ok() {
        return Ok(hidden_context);
    }
    if let Some(compacted) =
        replace_owner_cancellations_block(&hidden_context, COMPACT_OWNER_CANCELLATIONS)
    {
        hidden_context = compacted;
        if ensure_claude_native_hidden_context_fits(provider_run_id, &hidden_context).is_ok() {
            return Ok(hidden_context);
        }
    }
    if let Some(fitted) = fit_recovery_and_lease_context(provider_run_id, hidden_context.clone())? {
        return Ok(fitted);
    }
    // Passive cancellation notices must never push out mandatory context or stop delivery.
    if let Some(stripped) = replace_owner_cancellations_block(&hidden_context, "") {
        if ensure_claude_native_hidden_context_fits(provider_run_id, &stripped).is_ok() {
            return Ok(stripped);
        }
        if let Some(fitted) = fit_recovery_and_lease_context(provider_run_id, stripped)? {
            return Ok(fitted);
        }
    }
    ensure_claude_native_hidden_context_fits(provider_run_id, &hidden_context)?;
    Ok(hidden_context)
}

pub struct ClaudeNativeTuiFiles {
    root: ClaudeRuntimeFilesRoot,
    pub events_file: PathBuf,
    pub context_file: PathBuf,
    pub context_response_dir: PathBuf,
    pub permission_response_dir: PathBuf,
    pub settings_file: PathBuf,
    pub usage_file: PathBuf,
    /// Only for a provider terminal: its agent pane on Claude's own surfaces.
    pub terminal_pane: Option<ClaudeTerminalPaneFiles>,
    mcp_config_file: Option<PathBuf>,
}

/// What Claude's own terminal shows of its agent pane and reports back
/// (docs/PROTOCOL.md section 3.3.2.1). The kernel writes the status lines; the
/// status line command writes the model and effort, the hook the permission mode.
pub struct ClaudeTerminalPaneFiles {
    pub status_file: PathBuf,
    pub model_file: PathBuf,
    pub mode_file: PathBuf,
}

impl ClaudeTerminalPaneFiles {
    pub fn env(&self) -> [(String, String); 3] {
        [
            (CLAUDE_PANE_STATUS_FILE_ENV, &self.status_file),
            (CLAUDE_TERMINAL_MODEL_FILE_ENV, &self.model_file),
            (CLAUDE_TERMINAL_MODE_FILE_ENV, &self.mode_file),
        ]
        .map(|(name, path)| (name.to_string(), path.display().to_string()))
    }
}

/// The card behind Claude's own permission dialog in a native run: that dialog is its
/// terminal face, so the terminal's pane adapter opens no second one for it.
pub fn claude_native_permission_interaction_id(provider_run_id: &str, request_id: &str) -> String {
    format!(
        "{}{request_id}",
        claude_native_permission_prefix(provider_run_id)
    )
}

pub fn is_claude_native_permission(interaction_id: &str, provider_run_id: &str) -> bool {
    interaction_id.starts_with(&claude_native_permission_prefix(provider_run_id))
}

fn claude_native_permission_prefix(provider_run_id: &str) -> String {
    format!("claude-native-permission-{provider_run_id}-")
}

pub const CLAUDE_PANE_STATUS_FILE_ENV: &str = "CHARIOX_CLAUDE_PANE_STATUS_FILE";
pub const CLAUDE_TERMINAL_MODEL_FILE_ENV: &str = "CHARIOX_CLAUDE_TERMINAL_MODEL_FILE";
pub const CLAUDE_TERMINAL_MODE_FILE_ENV: &str = "CHARIOX_CLAUDE_TERMINAL_MODE_FILE";
/// Seconds between status line refreshes while Claude is idle.
const CLAUDE_PANE_STATUS_REFRESH_SECS: u64 = 2;

impl ClaudeNativeTuiFiles {
    pub fn materialize_mcp_config(
        &mut self,
        request: &LaunchProviderRequest,
    ) -> Result<(), DaemonError> {
        self.mcp_config_file = materialize_request_claude_mcp_config(request, &self.root)?;
        Ok(())
    }

    pub fn mcp_config_file(&self) -> Option<&Path> {
        self.mcp_config_file.as_deref()
    }

    pub fn persist_for_launch(&mut self) {
        self.root.persist_for_launch();
    }
}

pub fn prepare_claude_native_tui_files(
    request: &LaunchProviderRequest,
) -> Result<ClaudeNativeTuiFiles, DaemonError> {
    let root = create_claude_runtime_files_root()?;
    let events_file = root.path().join("events.jsonl");
    let context_file = root.path().join("hidden-context.txt");
    let context_response_dir = root.path().join("hook-context-responses");
    let permission_response_dir = root.path().join("permission-responses");
    let settings_file = root.path().join("settings.json");
    let hook_handler_file = root.path().join("hook-handler.mjs");
    let usage_capture = materialize_claude_usage_capture(&root)?;
    let usage_file = usage_capture.usage_file().to_path_buf();
    let terminal_pane = (!request.client_interface.is_chariox()
        && request.provider != super::catalog::CLAUDE_HEADLESS_PROVIDER_ID)
        .then(|| ClaudeTerminalPaneFiles {
            status_file: root.path().join("pane-status.txt"),
            model_file: root.path().join("terminal-model.json"),
            mode_file: root.path().join("terminal-mode"),
        });
    crate::agent_temp::ensure_private_directory(&context_response_dir).map_err(|error| {
        DaemonError::LocalTransport {
            operation: "prepare claude native context response dir",
            message: error.to_string(),
        }
    })?;
    crate::agent_temp::ensure_private_directory(&permission_response_dir).map_err(|error| {
        DaemonError::LocalTransport {
            operation: "prepare claude native permission response dir",
            message: error.to_string(),
        }
    })?;
    fs::write(&events_file, "").map_err(|error| DaemonError::LocalTransport {
        operation: "prepare claude native events file",
        message: error.to_string(),
    })?;
    fs::write(&context_file, "").map_err(|error| DaemonError::LocalTransport {
        operation: "prepare claude native context file",
        message: error.to_string(),
    })?;
    fs::write(&hook_handler_file, claude_native_hook_handler()).map_err(|error| {
        DaemonError::LocalTransport {
            operation: "prepare claude native hook handler",
            message: error.to_string(),
        }
    })?;
    let visitor =
        crate::provider::visitor_place::shared_folder(&request.provider_config_overrides).is_some();
    let settings_root = if visitor {
        PathBuf::from(crate::provider::visitor_place::RUNTIME_HOOKS_MOUNT)
    } else {
        root.path().to_path_buf()
    };
    let hook_node_cmd = if visitor {
        crate::provider::visitor_place::hook_node_path().map_or_else(
            || "node".to_string(),
            |path| super::usage_capture::shell_quote_path(&path),
        )
    } else {
        super::usage_capture::claude_hook_node_command()
    };
    let settings_hook_handler = settings_root.join("hook-handler.mjs");
    let settings_events_file = settings_root.join("events.jsonl");
    let settings_context_file = settings_root.join("hidden-context.txt");
    let settings_context_response_dir = settings_root.join("hook-context-responses");
    let settings_permission_response_dir = settings_root.join("permission-responses");
    let hook_command = claude_native_hook_command(
        &settings_hook_handler,
        &settings_events_file,
        &settings_context_file,
        &settings_context_response_dir,
        &settings_permission_response_dir,
        &hook_node_cmd,
        None,
    );
    let prompt_hooks = (0..CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS)
        .map(|chunk_index| {
            serde_json::json!({
                "type": "command",
                "command": claude_native_hook_command(
                    &settings_hook_handler,
                    &settings_events_file,
                    &settings_context_file,
                    &settings_context_response_dir,
                    &settings_permission_response_dir,
                    &hook_node_cmd,
                    Some(chunk_index),
                )
            })
        })
        .collect::<Vec<_>>();
    let mut status_line = serde_json::json!({
        "type": "command",
        "command": if visitor {
            usage_capture.command_in(&settings_root, &hook_node_cmd)
        } else {
            usage_capture.command()
        }
    });
    if terminal_pane.is_some() {
        status_line["refreshInterval"] = CLAUDE_PANE_STATUS_REFRESH_SECS.into();
    }
    let mut settings = serde_json::json!({
        "skipDangerousModePermissionPrompt": request.permission_level.unwrap_or_default()
            == AgentPermissionLevel::Yolo,
        "hooks": {
            "SessionStart": [{ "hooks": [{ "type": "command", "command": hook_command }] }],
            "UserPromptSubmit": [{ "hooks": prompt_hooks }],
            "PreCompact": [{ "hooks": [{ "type": "command", "command": hook_command }] }],
            "PostCompact": [{ "hooks": [{ "type": "command", "command": hook_command }] }],
            "Stop": [{ "hooks": [{ "type": "command", "command": hook_command }] }],
            "StopFailure": [{ "hooks": [{ "type": "command", "command": hook_command }] }],
            "SessionEnd": [{ "hooks": [{ "type": "command", "command": hook_command }] }],
            // Claude must not cancel the hook before its own decision wait.
            "PermissionRequest": [{ "matcher": "*", "hooks": [{ "type": "command", "command": hook_command, "timeout": CLAUDE_NATIVE_PERMISSION_HOOK_TIMEOUT_SECS }] }]
        },
        "statusLine": status_line,
        // A command waiting for room still counts against the Bash tool's
        // timeout (2 minutes by default): give it the time a queued build needs.
        "env": {
            "BASH_DEFAULT_TIMEOUT_MS": "1800000",
            "BASH_MAX_TIMEOUT_MS": "7200000"
        }
    });
    if !visitor {
        let chosen = super::state_path::for_launch(Some(request))
            .ok()
            .and_then(|state_file| super::command_shell::chosen_in_settings(&state_file));
        let shell = super::command_shell::materialize(root.path(), chosen).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "prepare claude command shell",
                message: error.to_string(),
            }
        })?;
        if let Some(shell) = shell {
            settings["env"][super::command_shell::CLAUDE_SHELL_ENV] =
                serde_json::json!(shell.display().to_string());
        }
    }
    match request.service_tier.as_deref() {
        Some("fast") => {
            settings["fastMode"] = serde_json::json!(true);
        }
        Some("standard") => {
            settings["fastMode"] = serde_json::json!(false);
        }
        _ => {}
    }
    let settings =
        serde_json::to_string_pretty(&settings).map_err(|error| DaemonError::LocalTransport {
            operation: "prepare claude native settings",
            message: error.to_string(),
        })?;
    fs::write(&settings_file, settings).map_err(|error| DaemonError::LocalTransport {
        operation: "prepare claude native settings file",
        message: error.to_string(),
    })?;
    Ok(ClaudeNativeTuiFiles {
        root,
        events_file,
        context_file,
        context_response_dir,
        permission_response_dir,
        settings_file,
        usage_file,
        terminal_pane,
        mcp_config_file: None,
    })
}

fn claude_native_hook_command(
    hook_handler_file: &Path,
    events_file: &Path,
    context_file: &Path,
    context_response_dir: &Path,
    permission_response_dir: &Path,
    node_command: &str,
    context_chunk_index: Option<usize>,
) -> String {
    let quoted = |path: &Path| {
        serde_json::to_string(&path.display().to_string())
            .expect("serializing a filesystem path should not fail")
    };
    let context_chunk = context_chunk_index
        .map(|index| format!(" CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK={index}"))
        .unwrap_or_default();
    format!(
        "CHARIOX_CLAUDE_NATIVE_EVENTS={} CHARIOX_CLAUDE_NATIVE_CONTEXT={} CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES={} CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES={}{} {} {}",
        quoted(events_file),
        quoted(context_file),
        quoted(context_response_dir),
        quoted(permission_response_dir),
        context_chunk,
        node_command,
        quoted(hook_handler_file),
    )
}

fn claude_native_hook_handler() -> &'static str {
    include_str!("native_tui_hook.mjs")
}

pub fn claude_native_tui_args(
    request: &LaunchProviderRequest,
    settings_file: &Path,
    mcp_config_file: Option<&Path>,
) -> Result<Vec<String>, DaemonError> {
    let mut args = vec![
        "--settings".to_string(),
        settings_file.display().to_string(),
        "--permission-mode".to_string(),
        match (
            request.execution_mode.unwrap_or_default(),
            request.permission_level.unwrap_or_default(),
        ) {
            (AgentExecutionMode::Plan, _) => "plan".to_string(),
            (AgentExecutionMode::Build, AgentPermissionLevel::Required) => "default".to_string(),
            (AgentExecutionMode::Build, AgentPermissionLevel::Yolo) => {
                "bypassPermissions".to_string()
            }
        },
    ];
    let model = normalized_claude_model(&request.model);
    if !model.is_empty() && model != "default" {
        args.extend(["--model".to_string(), model]);
    }
    if let Some(variant) = request
        .variant
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        args.extend(["--effort".to_string(), variant.to_string()]);
    }
    if let Some(session_id) = request
        .resume_state
        .as_ref()
        .and_then(|state| state.claude_session_id())
    {
        args.extend(["--resume".to_string(), session_id.to_string()]);
    }
    if request.permission_level.unwrap_or_default() == AgentPermissionLevel::Yolo {
        args.push("--allow-dangerously-skip-permissions".to_string());
    }
    if let Some(config_file) = mcp_config_file {
        args.extend([
            "--mcp-config".to_string(),
            config_file.display().to_string(),
        ]);
        args.push("--strict-mcp-config".to_string());
        if request.runtime_mcp_binding.is_some() {
            args.extend(["--allowedTools".to_string(), "mcp__chariox__*".to_string()]);
        }
    }
    if request_uses_metaagent_tools_only(request) {
        args.extend(["--tools".to_string(), String::new()]);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;
    use std::path::Path;
    use std::process::Stdio;

    use crate::provider::{
        AgentPermissionLevel, LaunchProviderRequest, ProviderResumeState, RuntimeMcpBinding,
    };

    use super::{
        claude_hidden_context_carries_owner_cancellations, claude_native_hidden_context_room,
        claude_native_hook_handler, claude_native_tui_args,
        ensure_claude_native_hidden_context_fits, fit_claude_native_hidden_context,
        prepare_claude_native_tui_files, ClaudeNativeTuiFiles, CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES,
        CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS, CLAUDE_NATIVE_MAX_HIDDEN_CONTEXT_BYTES,
        CLAUDE_NATIVE_PERMISSION_HOOK_TIMEOUT_SECS, CLAUDE_NATIVE_SAFE_HIDDEN_CONTEXT_BYTES,
        COMPACT_OWNER_CANCELLATIONS,
    };
    use crate::error::DaemonError;

    #[test]
    fn claude_native_compaction_hooks_preserve_prompt_ids_and_payload_fields() {
        let request = LaunchProviderRequest::new(
            "session-1",
            "claude",
            "claude-headless",
            "default",
            "sonnet",
        );
        let native = prepare_claude_native_tui_files(&request).unwrap();
        let settings: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&native.settings_file).unwrap()).unwrap();
        let inputs = [
            serde_json::json!({"hook_event_name": "PreCompact", "prompt_id": "claude-first"}),
            serde_json::json!({
                "hook_event_name": "PostCompact",
                "prompt_id": "claude-first",
                "compact_summary": "Summary from Claude."
            }),
            serde_json::json!({
                "hook_event_name": "StopFailure",
                "prompt_id": "claude-next",
                "error": "rate_limit",
                "error_details": "429 Too Many Requests",
                "last_assistant_message": "You've hit your session limit · resets 4am (Europe/Madrid)"
            }),
        ];
        for input in &inputs {
            let event_name = input["hook_event_name"].as_str().unwrap();
            let command = settings["hooks"][event_name][0]["hooks"][0]["command"]
                .as_str()
                .unwrap();
            let mut child = crate::process_spawn::command("sh")
                .args(["-c", command])
                .stdin(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.to_string().as_bytes())
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let raw = fs::read_to_string(&native.events_file).unwrap();
        let records = raw.lines().collect::<Vec<_>>();
        assert_eq!(records.len(), inputs.len());
        for (record, input) in records.into_iter().zip(inputs) {
            let record: serde_json::Value = serde_json::from_str(record).unwrap();
            for (key, value) in input.as_object().unwrap() {
                assert_eq!(&record[key], value, "{key} must reach the native bridge");
            }
        }
    }

    #[test]
    fn hook_auto_allows_only_bypass_permissions() {
        let handler = claude_native_hook_handler();
        let after_bypass_guard = handler
            .split_once(
                "  if (input.permission_mode === \"bypassPermissions\" && input.tool_name !== \"AskUserQuestion\") {\n",
            )
            .expect("ordinary tools bypass permission approval; questions must not")
            .1;
        let (ordinary_tools, permission_wait) = after_bypass_guard
            .split_once("  clearTimeout(hookWatchdog)\n")
            .expect("the decision wait follows the ordinary-tool bypass");

        assert!(ordinary_tools.starts_with("    if (eventName === \"PermissionRequest\") {\n"));
        assert!(ordinary_tools.contains("\n          hookEventName: \"PermissionRequest\","));
        assert!(ordinary_tools.contains("\n            behavior: \"allow\"\n"));
        assert!(ordinary_tools.contains("\n    }\n    process.exit(0)\n  }\n"));
        assert!(!handler.contains("permissionDecision"));
        assert!(!handler.contains("toolName.startsWith"));
        assert!(permission_wait.contains(&format!(
            concat!(
                "\n    const deadline = input.tool_name === \"AskUserQuestion\" ? Infinity : ",
                "Date.now() + {}\n    while (Date.now() < deadline) {{\n",
            ),
            super::CLAUDE_NATIVE_PERMISSION_HOOK_WAIT_SECS * 1000
        )));
    }

    #[test]
    fn status_line_captures_official_subscription_windows_atomically() {
        if crate::process_spawn::command("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let request = LaunchProviderRequest::new(
            "session-usage",
            "claude",
            "claude-headless",
            "default",
            "sonnet",
        );
        let native =
            prepare_claude_native_tui_files(&request).expect("native files should be prepared");
        let handler = native
            .usage_file
            .parent()
            .expect("usage file should have a root")
            .join("usage-handler.mjs");
        let mut child = crate::process_spawn::command("node")
            .arg(handler)
            .env("CHARIOX_CLAUDE_USAGE_FILE", &native.usage_file)
            .stdin(Stdio::piped())
            .spawn()
            .expect("usage handler should start");
        child
            .stdin
            .take()
            .expect("usage stdin should be piped")
            .write_all(
                br#"{"rate_limits":{"five_hour":{"used_percentage":21},"seven_day":{"used_percentage":34}}}"#,
            )
            .expect("usage input should write");
        assert!(child.wait().expect("usage handler should finish").success());

        let captured: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(&native.usage_file).expect("usage capture should exist"),
        )
        .expect("usage capture should be valid JSON");
        assert_eq!(captured["rate_limits"]["five_hour"]["used_percentage"], 21);
        assert!(!native
            .usage_file
            .parent()
            .expect("usage root")
            .read_dir()
            .expect("usage root should list")
            .flatten()
            .any(|entry| entry.path().extension().and_then(|value| value.to_str()) == Some("tmp")));

        let settings: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(&native.settings_file).expect("settings should exist"),
        )
        .expect("settings should be valid JSON");
        assert_eq!(settings["statusLine"]["type"], "command");
        assert_eq!(settings["env"]["BASH_DEFAULT_TIMEOUT_MS"], "1800000");
        // Row 1964: its commands run in the kernel's front for the shell, with an empty input.
        #[cfg(unix)]
        {
            let shell =
                std::path::PathBuf::from(settings["env"]["CLAUDE_CODE_SHELL"].as_str().unwrap());
            assert_eq!(shell.parent(), native.settings_file.parent());
            assert!(shell.is_file());
        }
        assert_eq!(settings["env"]["BASH_MAX_TIMEOUT_MS"], "7200000");
        assert!(settings["statusLine"]["command"]
            .as_str()
            .is_some_and(|command| command.contains("usage-handler.mjs")));
    }

    #[test]
    fn status_line_preserves_usage_when_a_later_tick_has_no_rate_limits() {
        if crate::process_spawn::command("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let request = LaunchProviderRequest::new(
            "session-usage-sequence",
            "claude",
            "claude-headless",
            "default",
            "sonnet",
        );
        let native =
            prepare_claude_native_tui_files(&request).expect("native files should be prepared");
        let settings: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(&native.settings_file).expect("settings should exist"),
        )
        .expect("settings should be valid JSON");
        let usage_command = settings["statusLine"]["command"]
            .as_str()
            .expect("usage command");
        for payload in [
            br#"{"rate_limits":{"five_hour":{"used_percentage":21}}}"#.as_slice(),
            br#"{"model":{"display_name":"Claude"}}"#.as_slice(),
        ] {
            let mut child = crate::process_spawn::command("/bin/sh")
                .args(["-c", usage_command])
                // The generated native command must override an inherited
                // internal probe flag instead of capturing ordinary ticks.
                .env("CHARIOX_CLAUDE_CAPTURE_ALL", "1")
                .stdin(Stdio::piped())
                .spawn()
                .expect("usage handler should start");
            child
                .stdin
                .take()
                .expect("usage stdin should be piped")
                .write_all(payload)
                .expect("usage input should write");
            assert!(child.wait().expect("usage handler should finish").success());
        }

        let captured: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(&native.usage_file).expect("usage capture should exist"),
        )
        .expect("usage capture should be valid JSON");
        assert_eq!(captured["rate_limits"]["five_hour"]["used_percentage"], 21);
    }

    #[test]
    fn permission_request_hook_uses_permission_request_specific_decision_contract() {
        if crate::process_spawn::command("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let request = LaunchProviderRequest::new(
            "session-hook-contract",
            "claude",
            "claude-headless",
            "default",
            "opus",
        );
        let native =
            prepare_claude_native_tui_files(&request).expect("native files should be prepared");
        let hook_handler = native
            .events_file
            .parent()
            .expect("events file should have a root")
            .join("hook-handler.mjs");
        let contract: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../../../../../fixtures/claude-permission-hook-contract.json"
        ))
        .expect("shared Claude permission contract should be valid JSON");

        for contract_case in contract {
            let mut child = crate::process_spawn::command("node")
                .arg(&hook_handler)
                .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
                .env(
                    "CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES",
                    &native.context_response_dir,
                )
                .env(
                    "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES",
                    &native.permission_response_dir,
                )
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("hook handler should start");
            child
                .stdin
                .take()
                .expect("hook stdin should be piped")
                .write_all(
                    serde_json::to_string(&contract_case["input"])
                        .expect("contract input should serialize")
                        .as_bytes(),
                )
                .expect("hook input should write");

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            while child
                .try_wait()
                .expect("hook process status should be readable")
                .is_none()
            {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!(
                        "PermissionRequest hook blocked instead of resolving contract case {}",
                        contract_case["name"]
                    );
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let output = child
                .wait_with_output()
                .expect("hook handler should finish");
            assert!(
                output.status.success(),
                "hook handler failed for {}: {}",
                contract_case["name"],
                String::from_utf8_lossy(&output.stderr)
            );
            let response: serde_json::Value =
                serde_json::from_slice(&output.stdout).expect("hook response should be JSON");
            assert_eq!(
                response["hookSpecificOutput"]["hookEventName"], "PermissionRequest",
                "{}",
                contract_case["name"]
            );
            assert_eq!(
                response["hookSpecificOutput"]["decision"]["behavior"], contract_case["behavior"],
                "{}",
                contract_case["name"]
            );
        }
    }

    #[test]
    fn question_hook_waits_for_the_person_in_every_mode_and_returns_the_answer() {
        if crate::process_spawn::command("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let request = LaunchProviderRequest::new(
            "session-hook-question",
            "claude",
            "claude-headless",
            "default",
            "opus",
        );
        let native =
            prepare_claude_native_tui_files(&request).expect("native files should be prepared");
        let hook_handler = native
            .events_file
            .parent()
            .expect("events file should have a root")
            .join("hook-handler.mjs");
        let updated_input = serde_json::json!({
            "questions": [{ "question": "Red or blue?", "options": [{ "label": "Blue" }] }],
            "answers": { "Red or blue?": "Blue" }
        });
        for (event_name, mode) in [
            ("PermissionRequest", "default"),
            ("PermissionRequest", "bypassPermissions"),
        ] {
            let before = fs::read_to_string(&native.events_file).unwrap_or_default();
            let mut child = crate::process_spawn::command("node")
                .arg(&hook_handler)
                .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
                .env(
                    "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES",
                    &native.permission_response_dir,
                )
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("hook handler should start");
            child
                .stdin
                .take()
                .expect("hook stdin should be piped")
                .write_all(
                    serde_json::json!({
                        "hook_event_name": event_name,
                        "permission_mode": mode,
                        "tool_name": "AskUserQuestion",
                        "tool_input": { "questions": updated_input["questions"] }
                    })
                    .to_string()
                    .as_bytes(),
                )
                .expect("hook input should write");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let request_id = loop {
                let now = fs::read_to_string(&native.events_file).unwrap_or_default();
                if let Some(id) = now
                    .strip_prefix(before.as_str())
                    .unwrap_or(&now)
                    .lines()
                    .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                    .find_map(|event| {
                        event["hook_context_request_id"]
                            .as_str()
                            .map(str::to_string)
                    })
                {
                    break id;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "{mode}: the hook never asked for an answer"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            };
            assert!(
                child.try_wait().expect("hook state").is_none(),
                "{mode}: the hook must wait for the person's answer"
            );
            crate::app::write_claude_permission_payload(
                native.context_file.to_str().unwrap(),
                &request_id,
                serde_json::json!({ "behavior": "allow", "updatedInput": updated_input }),
            );
            let output = child
                .wait_with_output()
                .expect("hook handler should finish");
            let response: serde_json::Value =
                serde_json::from_slice(&output.stdout).expect("hook response should be JSON");
            assert_eq!(
                response["hookSpecificOutput"]["decision"]["updatedInput"], updated_input,
                "{mode}"
            );
        }
    }

    /// The hook with its clock moved a day ahead once `jump` exists, so a
    /// wait with a deadline ends and one without keeps waiting.
    fn run_hook_until_the_clock_jumps(
        tool_name: &str,
    ) -> (
        ClaudeNativeTuiFiles,
        std::process::Child,
        String,
        std::path::PathBuf,
    ) {
        let request = LaunchProviderRequest::new(
            format!("session-hook-clock-{tool_name}"),
            "claude",
            "claude-headless",
            "default",
            "opus",
        );
        let native =
            prepare_claude_native_tui_files(&request).expect("native files should be prepared");
        let root = native
            .events_file
            .parent()
            .expect("events file should have a root")
            .to_path_buf();
        let armed = root.join("armed");
        let jump = root.join("jump");
        let saw_jump = root.join("saw-jump");
        let preload = root.join("clock.cjs");
        fs::write(
            &preload,
            format!(
                "const fs = require('node:fs'); const now = Date.now; \
                 let postEventCalls = 0, jumpedChecks = 0, noted = false; \
                 Date.now = () => {{ \
                   let eventWritten = false; \
                   try {{ eventWritten = fs.statSync({:?}).size > 0; }} catch {{}} \
                   if (eventWritten) {{ \
                     postEventCalls += 1; \
                     if (postEventCalls === 1) {{ \
                       fs.writeFileSync({:?}, '1'); \
                       return now(); \
                     }} \
                   }} \
                   if (!eventWritten || !fs.existsSync({:?})) return now(); \
                   jumpedChecks += 1; \
                   if (jumpedChecks >= 2 && !noted) {{ \
                     noted = true; \
                     fs.writeFileSync({:?}, String(jumpedChecks)); \
                   }} \
                   return now() + 86400000; \
                 }};",
                native.events_file.to_string_lossy(),
                armed.to_string_lossy(),
                jump.to_string_lossy(),
                saw_jump.to_string_lossy(),
            ),
        )
        .expect("clock preload should write");
        let mut child = crate::process_spawn::command("node")
            .arg("--require")
            .arg(&preload)
            .arg(root.join("hook-handler.mjs"))
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
            .env(
                "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES",
                &native.permission_response_dir,
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("hook handler should start");
        child
            .stdin
            .take()
            .expect("hook stdin should be piped")
            .write_all(
                serde_json::json!({
                    "hook_event_name": "PermissionRequest",
                    "permission_mode": "default",
                    "tool_name": tool_name,
                    "tool_input": { "questions": [], "command": "true" }
                })
                .to_string()
                .as_bytes(),
            )
            .expect("hook input should write");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let request_id = loop {
            if let Some(request_id) = fs::read_to_string(&native.events_file)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .find_map(|event| {
                    event
                        .get("hook_context_request_id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string)
                })
            {
                break request_id;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the hook never asked for a decision"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        let arm_deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !armed.exists() {
            assert!(
                std::time::Instant::now() < arm_deadline,
                "the hook never reached its permission wait"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        fs::write(&jump, "").expect("clock jump should write");
        (native, child, request_id, saw_jump)
    }

    #[test]
    fn a_question_hook_has_no_deadline_while_a_tool_approval_hook_has_one() {
        if crate::process_spawn::command("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let (_approval_native, mut approval, _, _) = run_hook_until_the_clock_jumps("Bash");
        let exit_deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let approval_status = loop {
            if let Some(status) = approval.try_wait().expect("hook state") {
                break status;
            }
            assert!(
                std::time::Instant::now() < exit_deadline,
                "an approval nobody answers returns to Claude's own dialog"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert!(
            approval_status.success(),
            "expired approval hook should exit cleanly: {approval_status}"
        );

        let (question_native, mut question, question_request_id, saw_jump) =
            run_hook_until_the_clock_jumps("AskUserQuestion");
        let jump_deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !saw_jump.exists() {
            assert!(
                question.try_wait().expect("hook state").is_none(),
                "a question waits for the person, however long it takes"
            );
            assert!(
                std::time::Instant::now() < jump_deadline,
                "the question hook never checked the jumped clock"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            question.try_wait().expect("hook state").is_none(),
            "a question waits for the person, however long it takes"
        );
        crate::app::write_claude_permission_payload(
            question_native.context_file.to_str().unwrap(),
            &question_request_id,
            serde_json::json!({ "behavior": "allow" }),
        );
        let output = question
            .wait_with_output()
            .expect("question hook should finish once answered");
        assert!(
            output.status.success(),
            "answered question hook should exit cleanly: {}",
            output.status
        );
        let response: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("hook response should be JSON");
        assert_eq!(
            response["hookSpecificOutput"]["decision"]["behavior"],
            "allow"
        );
    }

    #[test]
    fn a_stopped_turn_denies_the_pending_call_and_tells_claude_to_stop() {
        if crate::process_spawn::command("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let request = LaunchProviderRequest::new(
            "session-hook-stop",
            "claude",
            "claude-headless",
            "default",
            "opus",
        );
        let native =
            prepare_claude_native_tui_files(&request).expect("native files should be prepared");
        let hook_handler = native
            .events_file
            .parent()
            .expect("events file should have a root")
            .join("hook-handler.mjs");
        let mut child = crate::process_spawn::command("node")
            .arg(&hook_handler)
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
            .env(
                "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES",
                &native.permission_response_dir,
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("hook handler should start");
        child
            .stdin
            .take()
            .expect("hook stdin should be piped")
            .write_all(
                serde_json::json!({
                    "hook_event_name": "PermissionRequest",
                    "permission_mode": "default",
                    "tool_name": "Bash",
                    "tool_input": { "command": "sleep 20" }
                })
                .to_string()
                .as_bytes(),
            )
            .expect("hook input should write");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let request_id = loop {
            if let Some(id) = fs::read_to_string(&native.events_file)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .find_map(|event| {
                    event["hook_context_request_id"]
                        .as_str()
                        .map(str::to_string)
                })
            {
                break id;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "hook never recorded its permission request"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        crate::app::write_claude_permission_payload(
            native.context_file.to_str().unwrap(),
            &request_id,
            serde_json::json!({
                "behavior": "deny",
                "message": "Stopped.",
                "interrupt": true
            }),
        );
        let output = child
            .wait_with_output()
            .expect("hook handler should finish");
        let response: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("hook response should be JSON");
        assert_eq!(
            response["hookSpecificOutput"]["decision"]["interrupt"], true,
            "Claude must end the turn, not retry the call"
        );
    }

    #[test]
    fn ask_mode_permission_request_hook_returns_the_kernel_decision() {
        if crate::process_spawn::command("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let request = LaunchProviderRequest::new(
            "session-hook-ask",
            "claude",
            "claude-headless",
            "default",
            "opus",
        );
        let native =
            prepare_claude_native_tui_files(&request).expect("native files should be prepared");
        let hook_handler = native
            .events_file
            .parent()
            .expect("events file should have a root")
            .join("hook-handler.mjs");
        let spawn_hook = |input: serde_json::Value| {
            let mut child = crate::process_spawn::command("node")
                .arg(&hook_handler)
                .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
                .env(
                    "CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES",
                    &native.context_response_dir,
                )
                .env(
                    "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES",
                    &native.permission_response_dir,
                )
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .expect("hook handler should start");
            child
                .stdin
                .take()
                .expect("hook stdin should be piped")
                .write_all(input.to_string().as_bytes())
                .expect("hook input should write");
            child
        };
        let recorded_request_ids = || {
            fs::read_to_string(&native.events_file)
                .expect("events should be readable")
                .lines()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                .filter_map(|event| {
                    event["hook_context_request_id"]
                        .as_str()
                        .map(str::to_string)
                })
                .collect::<Vec<_>>()
        };

        // The kernel's decisions, and its pass-through when no client can
        // answer (see write_claude_permission_response and _passthrough).
        for decision in [
            serde_json::json!({ "behavior": "deny", "message": "Denied in the Room." }),
            serde_json::json!({ "behavior": "allow", "message": "" }),
            serde_json::json!({}),
        ] {
            let known = recorded_request_ids();
            let child = spawn_hook(serde_json::json!({
                "hook_event_name": "PermissionRequest",
                "permission_mode": "default",
                "tool_name": "Bash",
                "tool_input": { "command": "true" }
            }));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            let request_id = loop {
                if let Some(id) = recorded_request_ids()
                    .into_iter()
                    .find(|id| !known.contains(id))
                {
                    break id;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "hook never recorded its permission request"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            };
            crate::app::write_claude_permission_payload(
                native.context_file.to_str().unwrap(),
                &request_id,
                decision.clone(),
            );
            let output = child
                .wait_with_output()
                .expect("hook handler should finish");
            assert!(
                output.status.success(),
                "hook handler failed for {decision}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            if decision.get("behavior").is_none() {
                // No decision: Claude falls back to its own dialog.
                assert!(output.stdout.is_empty(), "{decision}");
                continue;
            }
            let response: serde_json::Value =
                serde_json::from_slice(&output.stdout).expect("hook response should be JSON");
            assert_eq!(
                response["hookSpecificOutput"]["hookEventName"],
                "PermissionRequest"
            );
            assert_eq!(
                response["hookSpecificOutput"]["decision"]["behavior"],
                decision["behavior"]
            );
            if decision["behavior"] == "deny" {
                assert_eq!(
                    response["hookSpecificOutput"]["decision"]["message"],
                    decision["message"]
                );
            }
        }

        // A request that names no tool is never bridged, so the hook must
        // return at once instead of waiting for a decision.
        for tool_name in [serde_json::json!(" "), serde_json::json!(7)] {
            let started = std::time::Instant::now();
            let output = spawn_hook(serde_json::json!({
                "hook_event_name": "PermissionRequest",
                "permission_mode": "default",
                "tool_name": tool_name
            }))
            .wait_with_output()
            .expect("hook handler should finish");
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(output.stdout.is_empty());
            assert!(started.elapsed() < std::time::Duration::from_secs(3));
        }
    }

    #[test]
    fn print_prompt_hooks_use_the_current_dispatched_context() {
        let request = LaunchProviderRequest::new(
            "session-print-context",
            "claude",
            "claude-p",
            "default",
            "sonnet",
        );
        let native = prepare_claude_native_tui_files(&request).unwrap();
        let hook = native
            .events_file
            .parent()
            .unwrap()
            .join("hook-handler.mjs");
        // MP-08 / MP-10 / MP-11: print turns have already entered the kernel;
        // their dispatched envelope must not wait for a native prompt request.
        for context in [
            format!("{}🦀END", "current-envelope\n".repeat(2000)),
            String::new(),
            "next envelope".into(),
        ] {
            fs::write(&native.context_file, &context).unwrap();
            let children = (0..CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS).map(|index| {
                let mut child = crate::process_spawn::command("node").arg(&hook)
                    .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES", &native.context_response_dir)
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK", index.to_string())
                    .env("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE", "dispatched")
                    .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
                    .spawn().unwrap();
                child.stdin.take().unwrap().write_all(
                    br#"{"hook_event_name":"UserPromptSubmit","session_id":"print","prompt":"same prompt"}"#,
                ).unwrap();
                child
            }).collect::<Vec<_>>();
            let mut chunks = Vec::new();
            for (_, output) in
                outputs_in_completion_order(children.into_iter().enumerate().collect())
            {
                assert!(
                    output.status.success(),
                    "dispatched print context must not require a native response: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                chunks.push(
                    value["hookSpecificOutput"]["additionalContext"]
                        .as_str()
                        .unwrap()
                        .to_string(),
                );
            }
            assert_eq!(chunks.concat(), context);
        }
    }

    /// Claude appends each prompt hook's additionalContext in the order the
    /// hooks finish, so the chunks must arrive in that order.
    fn outputs_in_completion_order(
        children: Vec<(usize, std::process::Child)>,
    ) -> Vec<(usize, std::process::Output)> {
        let (sender, receiver) = std::sync::mpsc::channel();
        let count = children.len();
        for (index, child) in children {
            let sender = sender.clone();
            std::thread::spawn(move || {
                let _ = sender.send((index, child.wait_with_output().unwrap()));
            });
        }
        receiver.iter().take(count).collect()
    }

    #[test]
    fn user_prompt_hook_reports_a_selected_skill_failure_without_a_delivery_receipt() {
        let request =
            LaunchProviderRequest::new("skill-failure", "claude", "claude", "default", "haiku");
        let native = prepare_claude_native_tui_files(&request).unwrap();
        let mut child = crate::process_spawn::command("node")
            .arg(
                native
                    .events_file
                    .parent()
                    .unwrap()
                    .join("hook-handler.mjs"),
            )
            .env("NODE_OPTIONS", "--max-old-space-size=1024")
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
            .env(
                "CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES",
                &native.context_response_dir,
            )
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(br#"{"hook_event_name":"UserPromptSubmit","session_id":"native","prompt":"$review inspect source"}"#).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let request_id = loop {
            let event = fs::read_to_string(&native.events_file)
                .ok()
                .and_then(|events| {
                    events
                        .lines()
                        .find_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
                });
            if let Some(id) = event.and_then(|event| {
                event["hook_context_request_id"]
                    .as_str()
                    .map(str::to_string)
            }) {
                break id;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "hook never requested context"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        crate::app::write_claude_hook_context_rejection(
            native.context_file.to_str().unwrap(),
            &request_id,
            "Skills were not delivered: review package is missing; refresh Skills and retry.",
            false,
        )
        .unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(
            output.stdout.is_empty(),
            "failed instructions must never become successful hook context"
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains("review package is missing"));
        let events = fs::read_to_string(&native.events_file).unwrap();
        assert!(events.contains("CharioxContextFailed"));
        assert!(!events.contains("CharioxContextDelivered"));
    }

    #[test]
    fn user_prompt_hooks_deliver_only_the_current_response_to_every_chunk() {
        let request = LaunchProviderRequest::new(
            "session-fresh-context",
            "claude",
            "claude-headless",
            "default",
            "opus",
        );
        let native = prepare_claude_native_tui_files(&request).unwrap();
        let hook = native
            .events_file
            .parent()
            .unwrap()
            .join("hook-handler.mjs");
        let large = format!("{}🦀END", "exact-record\n".repeat(3000));
        for (wanted, notification) in [
            (Some(large.as_str()), false),
            (Some(""), false),
            (Some("next response"), false),
            (None, false),
            (Some("current notification context"), true),
        ] {
            fs::write(&native.context_file, "STALE PREVIOUS TURN").unwrap();
            fs::write(&native.events_file, "").unwrap();
            let children = (0..CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS).rev().map(|index| {
                let mut child = crate::process_spawn::command("node").arg(&hook)
                    .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES", &native.context_response_dir)
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK", index.to_string())
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS", "1")
                    .env("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE", if notification { "dispatched" } else { "" })
                    .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
                    .spawn().expect("official hook should start");
                let input = serde_json::json!({
                    "hook_event_name": "UserPromptSubmit",
                    "session_id": "native",
                    "prompt": if notification {
                        "<task-notification><task-id>bg1</task-id><status>completed</status></task-notification>"
                    } else {
                        "same prompt"
                    },
                });
                serde_json::to_writer(child.stdin.take().unwrap(), &input).unwrap();
                (index, child)
            }).collect::<Vec<_>>();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            let event = loop {
                if let Some(event) =
                    fs::read_to_string(&native.events_file)
                        .ok()
                        .and_then(|events| {
                            events.lines().next().and_then(|line| {
                                serde_json::from_str::<serde_json::Value>(line).ok()
                            })
                        })
                {
                    break event;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "primary hook did not request fresh context"
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            };
            if let Some(context) = wanted {
                let id = event["hook_context_request_id"].as_str().unwrap();
                crate::app::write_claude_hook_context_response(
                    native.context_file.to_str().unwrap(),
                    id,
                    context,
                )
                .unwrap();
            }
            let mut chunks = Vec::new();
            for (_, output) in outputs_in_completion_order(children) {
                if wanted.is_none() {
                    assert_eq!(
                        output.status.code(),
                        Some(2),
                        "missing current context must block the prompt"
                    );
                    assert!(output.stdout.is_empty());
                } else {
                    assert!(
                        output.status.success(),
                        "{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    let response: serde_json::Value =
                        serde_json::from_slice(&output.stdout).unwrap();
                    let chunk = response["hookSpecificOutput"]["additionalContext"]
                        .as_str()
                        .unwrap();
                    assert!(chunk.len() <= CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES);
                    chunks.push(chunk.to_string());
                }
            }
            if let Some(context) = wanted {
                assert_eq!(chunks.concat(), context);
            }
            let events = fs::read_to_string(&native.events_file)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(
                events
                    .iter()
                    .filter(|e| e["hook_event_name"] == "UserPromptSubmit")
                    .count(),
                1,
                "chunk hooks must record the actual native prompt once"
            );
            if wanted.is_none() {
                assert!(
                    events
                        .iter()
                        .any(|e| e["hook_event_name"] == "CharioxContextFailed"
                            && e["hook_context_request_id"] == event["hook_context_request_id"]),
                    "failed hook did not notify the kernel"
                );
            }
            let receipts = events
                .iter()
                .filter(|e| e["hook_event_name"] == "CharioxContextDelivered")
                .collect::<Vec<_>>();
            assert_eq!(
                receipts.len(),
                usize::from(wanted.is_some()),
                "failed delivery must not acknowledge context"
            );
            if let Some(receipt) = receipts.first() {
                assert_eq!(
                    receipt["hook_context_request_id"],
                    event["hook_context_request_id"]
                );
                assert_eq!(receipt["session_id"], "native");
            }
            assert!(fs::read_dir(native.events_file.parent().unwrap())
                .unwrap()
                .all(|entry| !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".sock")));
        }
    }

    #[test]
    fn hidden_context_room_always_fits_the_chunked_delivery() {
        let ascii = "x".repeat(20_000);
        let multibyte = "🦀".repeat(5_000);
        for base in ["", "x", ascii.as_str(), multibyte.as_str()] {
            let room = claude_native_hidden_context_room(base);
            for fill in ["x", "é", "🦀"] {
                let section = fill.repeat(room / fill.len());
                let joined = if base.is_empty() {
                    section
                } else {
                    format!("{base}\n\n{section}")
                };
                ensure_claude_native_hidden_context_fits("run-room", &joined)
                    .expect("a section within the room should fit");
            }
        }
        assert_eq!(claude_native_hidden_context_room(&"x".repeat(60_000)), 0);
    }

    #[test]
    fn oversized_hidden_context_fails_before_claude_receives_a_partial_instruction_set() {
        let five_chunk_reviewer_context = "x".repeat(CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES * 5);
        ensure_claude_native_hidden_context_fits(
            "run-five-chunk-reviewer-context",
            &five_chunk_reviewer_context,
        )
        .expect("the native bridge should carry a bounded five-chunk reviewer context");

        let exact = "x".repeat(CLAUDE_NATIVE_MAX_HIDDEN_CONTEXT_BYTES);
        ensure_claude_native_hidden_context_fits("run-exact", &exact)
            .expect("the exact transport ceiling should be accepted");

        let mut multibyte_boundary_spill = "x".repeat(5_999);
        for _ in 0..CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS - 1 {
            multibyte_boundary_spill.push('🦀');
            multibyte_boundary_spill.push_str(&"x".repeat(5_995));
        }
        multibyte_boundary_spill.push('🦀');
        assert!(multibyte_boundary_spill.len() <= CLAUDE_NATIVE_MAX_HIDDEN_CONTEXT_BYTES);
        let error = ensure_claude_native_hidden_context_fits(
            "run-multibyte-boundary-spill",
            &multibyte_boundary_spill,
        )
        .expect_err("UTF-8 boundary spill requiring a fifth chunk must fail closed");
        assert!(matches!(
            error,
            DaemonError::ProviderProtocol {
                provider_run_id,
                operation: "claude_hidden_context_size",
                ..
            } if provider_run_id == "run-multibyte-boundary-spill"
        ));

        let oversized = format!("{exact}x");
        let error = ensure_claude_native_hidden_context_fits("run-oversized", &oversized)
            .expect_err("oversized hidden context must fail closed");
        assert!(matches!(
            error,
            DaemonError::ProviderProtocol {
                provider_run_id,
                operation: "claude_hidden_context_size",
                ..
            } if provider_run_id == "run-oversized"
        ));
    }

    #[test]
    fn session_start_hook_removes_materialized_mcp_credentials() {
        if crate::process_spawn::command("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let request = LaunchProviderRequest::new(
            "session-1",
            "claude",
            "claude",
            "default",
            "claude-sonnet-4-6",
        )
        .with_runtime_mcp_binding(RuntimeMcpBinding::new(
            "http://127.0.0.1:43120/mcp",
            "private-token",
        ));
        let mut native =
            prepare_claude_native_tui_files(&request).expect("native files should be prepared");
        native
            .materialize_mcp_config(&request)
            .expect("MCP config should materialize");
        let config_path = native
            .mcp_config_file()
            .expect("MCP config path should exist")
            .to_path_buf();
        let hook_handler = native
            .events_file
            .parent()
            .expect("events file should have a root")
            .join("hook-handler.mjs");
        let mut child = crate::process_spawn::command("node")
            .arg(hook_handler)
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("hook handler should start");
        child
            .stdin
            .take()
            .expect("hook stdin should be piped")
            .write_all(br#"{"hook_event_name":"SessionStart"}"#)
            .expect("hook input should write");

        let output = child
            .wait_with_output()
            .expect("hook handler should finish");

        assert!(
            output.status.success(),
            "hook handler failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!config_path.exists());
        assert!(std::fs::read_to_string(&native.events_file)
            .expect("hook event should be recorded")
            .contains("SessionStart"));
    }

    #[test]
    fn native_session_start_preserves_session_identity_without_a_transcript() {
        let request =
            LaunchProviderRequest::new("session-1", "claude", "claude", "default", "haiku");
        let native = prepare_claude_native_tui_files(&request).unwrap();
        let hook = native
            .events_file
            .parent()
            .unwrap()
            .join("hook-handler.mjs");
        let mut child = crate::process_spawn::command("node")
            .arg(hook)
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(br#"{"hook_event_name":"SessionStart","source":"clear","session_id":"fresh-session-before-any-turn"}"#).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let event: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(native.events_file).unwrap()).unwrap();
        assert_eq!(event["session_id"], "fresh-session-before-any-turn");
    }

    #[test]
    fn native_session_start_writes_an_independent_identity_receipt() {
        let request =
            LaunchProviderRequest::new("session-1", "claude", "claude", "default", "haiku");
        let native = prepare_claude_native_tui_files(&request).unwrap();
        let hook = native
            .events_file
            .parent()
            .unwrap()
            .join("hook-handler.mjs");
        let mut child = crate::process_spawn::command("node")
            .arg(hook)
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(br#"{"hook_event_name":"SessionStart","source":"clear","session_id":"fresh-session-before-any-turn"}"#).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success());
        let event: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&native.events_file).unwrap()).unwrap();
        assert_eq!(event["session_id"], "fresh-session-before-any-turn");
        fs::write(&native.events_file, "").unwrap();
        assert_eq!(
            fs::read_to_string(format!(
                "{}.session-start-id",
                native.context_file.display()
            ))
            .unwrap(),
            "fresh-session-before-any-turn"
        );
    }

    /// Row 1274: after Claude compacts a dispatched turn, its SessionStart hook adds the running
    /// turn's ids back; any other SessionStart adds nothing.
    #[test]
    fn a_compacted_dispatched_turn_gets_its_ids_back_from_session_start() {
        let request =
            LaunchProviderRequest::new("session-1", "claude", "claude", "default", "haiku");
        let native = prepare_claude_native_tui_files(&request).unwrap();
        let ids = "<chariox-work-context>work_id `work-1` origin_prompt_id `prompt-1`</chariox-work-context>";
        fs::write(format!("{}.turn-ids", native.context_file.display()), ids).unwrap();
        let hook = native
            .events_file
            .parent()
            .unwrap()
            .join("hook-handler.mjs");
        let run = |source: &str| {
            let mut child = crate::process_spawn::command("node")
                .arg(&hook)
                .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
                .env("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE", "dispatched")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(
                    serde_json::json!({"hook_event_name": "SessionStart", "source": source, "session_id": "s-1"})
                        .to_string()
                        .as_bytes(),
                )
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8(output.stdout).unwrap()
        };
        let compacted: serde_json::Value = serde_json::from_str(&run("compact"))
            .expect("a compaction must answer with the running turn's ids");
        assert_eq!(
            compacted["hookSpecificOutput"]["hookEventName"],
            "SessionStart"
        );
        assert!(compacted["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap()
            .contains(ids));
        assert_eq!(run("resume"), "");
    }

    /// Review P2: after dispatched turn A ends, a background completion starts adopted
    /// notification turn B, whose context the kernel answers through the response file. A
    /// compaction during B must name B's ids, never A's.
    #[test]
    fn a_compacted_notification_turn_gets_its_own_ids_not_the_previous_turns() {
        let request =
            LaunchProviderRequest::new("session-1", "claude", "claude", "default", "haiku");
        let native = prepare_claude_native_tui_files(&request).unwrap();
        let ids = |turn: &str| {
            format!(
                "<chariox-work-context>work_id `work-{turn}` origin_prompt_id `prompt-{turn}`</chariox-work-context>\n<chariox-agent-message-origin>use `prompt-{turn}` in this turn</chariox-agent-message-origin>"
            )
        };
        let turn_ids = format!("{}.turn-ids", native.context_file.display());
        fs::write(&turn_ids, ids("A")).unwrap();
        fs::write(&native.events_file, "").unwrap();
        let hook = native
            .events_file
            .parent()
            .unwrap()
            .join("hook-handler.mjs");
        let start = |input: serde_json::Value| {
            let mut child = crate::process_spawn::command("node")
                .arg(&hook)
                .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
                .env(
                    "CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES",
                    &native.context_response_dir,
                )
                .env("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE", "dispatched")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.to_string().as_bytes())
                .unwrap();
            child
        };
        // Turn B: the kernel answers the notification's context request.
        let notification = start(serde_json::json!({
            "hook_event_name": "UserPromptSubmit",
            "session_id": "s-1",
            "prompt": "<task-notification><task-id>bg1</task-id><status>completed</status></task-notification>",
        }));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let request_id = loop {
            if let Some(id) = fs::read_to_string(&native.events_file)
                .ok()
                .and_then(|events| {
                    events.lines().find_map(|line| {
                        serde_json::from_str::<serde_json::Value>(line).ok()?
                            ["hook_context_request_id"]
                            .as_str()
                            .map(str::to_owned)
                    })
                })
            {
                break id;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the notification hook did not ask the kernel for its context"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        crate::app::write_claude_hook_context_response(
            native.context_file.to_str().unwrap(),
            &request_id,
            &format!("RUN BASE\n\n{}", ids("B")),
        )
        .unwrap();
        let output = notification.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        // A compaction during turn B.
        let output = start(serde_json::json!({
            "hook_event_name": "SessionStart", "source": "compact", "session_id": "s-1",
        }))
        .wait_with_output()
        .unwrap();
        assert!(output.status.success());
        let restored = String::from_utf8(output.stdout).unwrap();
        assert!(
            restored.contains("prompt-B") && restored.contains("work-B"),
            "the compaction must name turn B's ids: {restored}"
        );
        assert!(
            !restored.contains("prompt-A") && !restored.contains("work-A"),
            "the compaction named the previous turn's ids: {restored}"
        );
    }

    #[test]
    fn native_tui_resumes_requested_claude_session() {
        let request = LaunchProviderRequest::new(
            "session-1",
            "claude",
            "claude-headless",
            "default",
            "sonnet",
        )
        .with_resume_state(ProviderResumeState::from_claude_session_id(
            "claude-session-1",
        ));

        let args = claude_native_tui_args(&request, Path::new("settings.json"), None)
            .expect("Claude native TUI args should resolve");

        assert!(args
            .windows(2)
            .any(|pair| pair == ["--resume", "claude-session-1"]));
    }

    #[test]
    fn a_provider_terminal_shows_its_pane_and_reports_its_settings_and_headless_runs_do_not() {
        if crate::process_spawn::command("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let run = |command: &str, env: &[(String, String)], input: &[u8]| {
            let mut child = crate::process_spawn::command("/bin/sh")
                .args(["-c", command])
                .envs(env.iter().map(|(name, value)| (name, value)))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("the command should start");
            child
                .stdin
                .take()
                .expect("stdin should be piped")
                .write_all(input)
                .expect("input should write");
            let output = child.wait_with_output().expect("the command should finish");
            assert!(output.status.success());
            String::from_utf8(output.stdout).expect("output is text")
        };
        let settings_of = |files: &super::ClaudeNativeTuiFiles| -> serde_json::Value {
            serde_json::from_str(&fs::read_to_string(&files.settings_file).unwrap()).unwrap()
        };
        let headless = prepare_claude_native_tui_files(&LaunchProviderRequest::new(
            "session-headless",
            "claude",
            "claude-headless",
            "default",
            "sonnet",
        ))
        .unwrap();
        assert!(
            headless.terminal_pane.is_none(),
            "nobody sees a headless terminal"
        );
        assert!(settings_of(&headless)["statusLine"]
            .get("refreshInterval")
            .is_none());

        let terminal = prepare_claude_native_tui_files(
            &LaunchProviderRequest::new("session-pane", "claude", "claude", "default", "sonnet")
                .with_client_interface(crate::provider::ProviderClientInterface::NativeTui),
        )
        .unwrap();
        let settings = settings_of(&terminal);
        assert_eq!(settings["statusLine"]["refreshInterval"], 2);
        let pane = terminal
            .terminal_pane
            .as_ref()
            .expect("a terminal has a pane");
        let env = pane.env();
        fs::write(&pane.status_file, "Room · claude-1\nWorking").unwrap();
        let shown = run(
            settings["statusLine"]["command"].as_str().unwrap(),
            &env,
            br#"{"model":{"id":"claude-opus-5-5"},"effort":{"level":"high"},"context_window":{}}"#,
        );
        assert_eq!(shown, "Room · claude-1\nWorking");
        let reported: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&pane.model_file).unwrap()).unwrap();
        assert_eq!(
            reported,
            serde_json::json!({ "model": "claude-opus-5-5", "effort": "high" })
        );

        run(
            settings["hooks"]["Stop"][0]["hooks"][0]["command"]
                .as_str()
                .unwrap(),
            &env,
            br#"{"hook_event_name":"Stop","session_id":"s","permission_mode":"plan"}"#,
        );
        assert_eq!(fs::read_to_string(&pane.mode_file).unwrap(), "plan");
    }

    #[test]
    fn native_settings_accept_dangerous_mode_only_for_yolo_agents() {
        let yolo = LaunchProviderRequest::new(
            "session-1",
            "claude",
            "claude-headless",
            "default",
            "sonnet",
        )
        .with_permission_level(AgentPermissionLevel::Yolo);
        let required = LaunchProviderRequest::new(
            "session-2",
            "claude",
            "claude-headless",
            "default",
            "sonnet",
        )
        .with_permission_level(AgentPermissionLevel::Required);

        let yolo_files = prepare_claude_native_tui_files(&yolo).unwrap();
        let required_files = prepare_claude_native_tui_files(&required).unwrap();
        let yolo_settings: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(yolo_files.settings_file).unwrap()).unwrap();
        let required_settings: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(required_files.settings_file).unwrap())
                .unwrap();

        assert_eq!(yolo_settings["skipDangerousModePermissionPrompt"], true);
        assert_eq!(
            required_settings["skipDangerousModePermissionPrompt"],
            false
        );
        let yolo_hook = yolo_settings["hooks"]["Stop"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(yolo_hook.contains("CHARIOX_CLAUDE_NATIVE_EVENTS="));
        assert!(yolo_hook.contains("CHARIOX_CLAUDE_NATIVE_CONTEXT="));
        assert!(yolo_hook.contains("CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES="));
        assert!(yolo_hook.contains("CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES="));
        assert_eq!(
            yolo_settings["hooks"]["PermissionRequest"][0]["matcher"],
            "*"
        );
        assert_eq!(
            yolo_settings["hooks"]["PermissionRequest"][0]["hooks"][0]["timeout"],
            CLAUDE_NATIVE_PERMISSION_HOOK_TIMEOUT_SECS,
            "Claude keeps the hook past every card the kernel may hold"
        );
    }

    #[test]
    fn native_settings_enable_fast_mode_only_for_fast_service_tier() {
        let fast = LaunchProviderRequest::new(
            "session-1",
            "claude",
            "claude-headless",
            "default",
            "claude-opus-5-5",
        )
        .with_service_tier(Some("fast".to_string()));
        let standard = LaunchProviderRequest::new(
            "session-2",
            "claude",
            "claude-headless",
            "default",
            "claude-opus-5-5",
        )
        .with_service_tier(Some("standard".to_string()));
        let inherited = LaunchProviderRequest::new(
            "session-3",
            "claude",
            "claude-headless",
            "default",
            "claude-opus-5-5",
        );

        let fast_files = prepare_claude_native_tui_files(&fast).unwrap();
        let standard_files = prepare_claude_native_tui_files(&standard).unwrap();
        let inherited_files = prepare_claude_native_tui_files(&inherited).unwrap();
        let fast_settings: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(fast_files.settings_file).unwrap()).unwrap();
        let standard_settings: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(standard_files.settings_file).unwrap())
                .unwrap();
        let inherited_settings: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(inherited_files.settings_file).unwrap())
                .unwrap();

        assert_eq!(fast_settings["fastMode"], true);
        assert_eq!(standard_settings["fastMode"], false);
        assert!(inherited_settings.get("fastMode").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn native_hook_command_runs_under_empty_path_and_records_hook_event() {
        use std::io::Write;
        let request = LaunchProviderRequest::new(
            "session-node-path",
            "claude",
            "claude-headless",
            "default",
            "claude-sonnet-5-5",
        );
        let files = prepare_claude_native_tui_files(&request).unwrap();
        let settings: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&files.settings_file).unwrap()).unwrap();
        let command = settings["hooks"]["SessionStart"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        let mut child = crate::process_spawn::command("/bin/sh")
            .arg("-c")
            .arg(command)
            .env("PATH", "/nonexistent")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(br#"{"hook_event_name":"SessionStart"}"#)
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "SessionStart hook must resolve Node outside /bin/sh PATH (cmd={command}, stderr={})",
            String::from_utf8_lossy(&output.stderr)
        );
        let events = fs::read_to_string(&files.events_file).unwrap();
        assert!(
            events.contains("\"SessionStart\""),
            "SessionStart hook must record event in events.jsonl, got: {events}"
        );
    }
    #[test]
    fn fit_claude_native_hidden_context_trims_task_recovery_only_by_missing_bytes() {
        let base = "m".repeat(32_000);
        let head = "HEAD_20KB_FIT: ";
        let tail = " :TAIL_20KB_FIT";
        let original = format!(
            "{head}{}{tail}",
            "z".repeat(20_480 - head.len() - tail.len())
        );
        let recovery = crate::prompt_assembly::render_task_recovery_context(
            &crate::prompt_assembly::TaskRecoveryInput {
                agent_id: "agent-wake",
                task_id: "prompt-wake",
                original_event_ref: Some("evt-wake-20k"),
                original_turn: Some(&original),
                original_notes: None,
                previous_yield_reason: "Waiting for timer",
            },
            None,
        );
        let combined = format!("{base}\n{recovery}");
        assert!(ensure_claude_native_hidden_context_fits("run-1", &combined).is_err());

        let fitted = fit_claude_native_hidden_context("run-1", combined).unwrap();
        assert!(ensure_claude_native_hidden_context_fits("run-1", &fitted).is_ok());
        assert!(fitted.contains(&base));
        assert!(fitted.contains(crate::prompt_assembly::TASK_RECOVERY_OPEN));
        assert!(fitted.contains("HEAD_20KB_FIT"));
        assert!(fitted.contains("TAIL_20KB_FIT"));
        assert!(fitted.contains("evt-wake-20k"));
        assert!(fitted.contains("chariox.history.read"));
        assert!(fitted.contains("chariox.history.turn"));
        assert!(
            fitted.len() >= CLAUDE_NATIVE_SAFE_HIDDEN_CONTEXT_BYTES - 512,
            "must trim only the missing bytes: {} vs {}",
            fitted.len(),
            CLAUDE_NATIVE_SAFE_HIDDEN_CONTEXT_BYTES
        );
    }

    #[test]
    fn fit_claude_native_hidden_context_compacts_or_drops_owner_cancellations_before_failing() {
        let base = "m".repeat(CLAUDE_NATIVE_MAX_HIDDEN_CONTEXT_BYTES - 500);
        let large_notice = format!(
            "{}{}{}",
            crate::prompt_assembly::OWNER_CANCELLATIONS_OPEN,
            "c".repeat(1_800),
            crate::prompt_assembly::OWNER_CANCELLATIONS_CLOSE
        );
        let with_large = format!("{base}\n{large_notice}");
        assert!(ensure_claude_native_hidden_context_fits("run-1", &with_large).is_err());

        let compacted = fit_claude_native_hidden_context("run-1", with_large).unwrap();
        assert!(ensure_claude_native_hidden_context_fits("run-1", &compacted).is_ok());
        assert!(compacted.contains(&base));
        assert!(compacted.contains(COMPACT_OWNER_CANCELLATIONS));
        assert!(
            !claude_hidden_context_carries_owner_cancellations(&compacted),
            "generic 1-line fallback must not mark specific notices as delivered"
        );

        // Quoted earlier tags in base context must not be corrupted when compacting the trailing
        // kernel-emitted owner-cancellations block.
        let quoted = format!(
            "quoted {}example{} {}\n{large_notice}",
            crate::prompt_assembly::OWNER_CANCELLATIONS_OPEN,
            crate::prompt_assembly::OWNER_CANCELLATIONS_CLOSE,
            "q".repeat(CLAUDE_NATIVE_MAX_HIDDEN_CONTEXT_BYTES - 500),
        );
        let fitted_quoted = fit_claude_native_hidden_context("run-1", quoted).unwrap();
        assert!(ensure_claude_native_hidden_context_fits("run-1", &fitted_quoted).is_ok());
        assert!(fitted_quoted
            .contains("quoted <chariox-owner-cancellations>example</chariox-owner-cancellations>"));
        assert!(fitted_quoted.ends_with(COMPACT_OWNER_CANCELLATIONS));
        assert!(!claude_hidden_context_carries_owner_cancellations(
            &fitted_quoted
        ));

        // Even when mandatory context leaves fewer bytes than the 1-line compact notice,
        // passive cancellation notices drop rather than blocking delivery.
        let tight = "m".repeat(CLAUDE_NATIVE_MAX_HIDDEN_CONTEXT_BYTES - 20);
        let over_tight = format!("{tight}\n{large_notice}");
        let dropped = fit_claude_native_hidden_context("run-1", over_tight).unwrap();
        assert!(ensure_claude_native_hidden_context_fits("run-1", &dropped).is_ok());
        assert_eq!(dropped, tight);
        assert!(!dropped.contains(crate::prompt_assembly::OWNER_CANCELLATIONS_OPEN));
        assert!(!claude_hidden_context_carries_owner_cancellations(&dropped));
        assert!(claude_hidden_context_carries_owner_cancellations(&format!(
            "{base}\n{large_notice}"
        )));
    }
}
