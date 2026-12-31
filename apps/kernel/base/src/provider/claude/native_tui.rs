//! Claude native TUI hook files and launch arguments.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::DaemonError;
use crate::provider::{AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest};

use super::launch_args::{normalized_claude_model, request_uses_metaagent_tools_only};
use super::mcp_config::{
    create_claude_runtime_files_root, materialize_request_claude_mcp_config, ClaudeRuntimeFilesRoot,
};
use super::native_hook::{
    CLAUDE_NATIVE_HOOK_ARG, CLAUDE_NATIVE_HOOK_BINARY_NAME, CLAUDE_NATIVE_HOOK_STANDALONE_NAME,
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
const _: () = assert!(
    chariox_claude_hook::CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES == CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES
);
const _: () = assert!(
    chariox_claude_hook::CLAUDE_NATIVE_PERMISSION_HOOK_WAIT_SECS
        == CLAUDE_NATIVE_PERMISSION_HOOK_WAIT_SECS
);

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

// MP-08 / MP-10 / MP-11: optional home replay is sized against the complete worker turn.
pub fn fit_claude_native_hidden_context(
    provider_run_id: &str,
    mut hidden_context: String,
) -> Result<String, DaemonError> {
    if ensure_claude_native_hidden_context_fits(provider_run_id, &hidden_context).is_ok() {
        return Ok(hidden_context);
    }
    if let Some(fitted) = crate::prompt_assembly::fit_task_recovery_context_to_budget(
        &hidden_context,
        CLAUDE_NATIVE_SAFE_HIDDEN_CONTEXT_BYTES,
    ) {
        hidden_context = fitted;
        if ensure_claude_native_hidden_context_fits(provider_run_id, &hidden_context).is_ok() {
            return Ok(hidden_context);
        }
    }
    let open = crate::prompt_assembly::RECREATED_LEASE_CONTEXT_OPEN;
    let close = crate::prompt_assembly::RECREATED_LEASE_CONTEXT_CLOSE;
    let Some(start) = hidden_context.find(open) else {
        ensure_claude_native_hidden_context_fits(provider_run_id, &hidden_context)?;
        return Ok(hidden_context);
    };
    let body_start = start + open.len();
    let Some(body_end) = hidden_context[body_start..]
        .find(close)
        .map(|end| body_start + end)
    else {
        ensure_claude_native_hidden_context_fits(provider_run_id, &hidden_context)?;
        return Ok(hidden_context);
    };
    let prefix = &hidden_context[..start];
    let suffix = &hidden_context[body_end + close.len()..];
    let required = format!("{prefix}{suffix}");
    // Mandatory origin, skill, attachment and prompt assembly instructions are never truncated.
    ensure_claude_native_hidden_context_fits(provider_run_id, &required)?;
    let capacity = CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS * (CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES - 3);
    let room = capacity.saturating_sub(required.len() + open.len() + close.len());
    if room == 0 {
        ensure_claude_native_hidden_context_fits(provider_run_id, &hidden_context)?;
        return Ok(hidden_context);
    }
    let body = &hidden_context[body_start..body_end];
    const TRUNCATED: &str = "[truncated]\n";
    // Latest turn is last in the home packet. Retain that turn before older
    // summaries, trimming the start at a UTF-8 boundary and disclosing the cut.
    let keep = room.saturating_sub(TRUNCATED.len());
    if keep == 0 {
        ensure_claude_native_hidden_context_fits(provider_run_id, &hidden_context)?;
        return Ok(hidden_context);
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
        ensure_claude_native_hidden_context_fits(provider_run_id, &hidden_context)?;
        return Ok(hidden_context);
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
    Ok(fitted)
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
    let hook_target = preferred_claude_hook_target()?;
    prepare_claude_native_tui_files_with_hook_binary(request, &hook_target)
}

pub fn prepare_claude_native_tui_files_with_hook_binary(
    request: &LaunchProviderRequest,
    hook_target: &Path,
) -> Result<ClaudeNativeTuiFiles, DaemonError> {
    let root = create_claude_runtime_files_root()?;
    let events_file = root.path().join("events.jsonl");
    let context_file = root.path().join("hidden-context.txt");
    let context_response_dir = root.path().join("hook-context-responses");
    let permission_response_dir = root.path().join("permission-responses");
    let settings_file = root.path().join("settings.json");
    let visitor =
        crate::provider::visitor_place::shared_folder(&request.provider_config_overrides).is_some();
    let hook_binary_file = if visitor {
        crate::provider::visitor_place::hook_binary_path()
    } else {
        prepare_claude_hook_binary(root.path(), hook_target)?
    };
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
    let settings_events_file = settings_root.join("events.jsonl");
    let settings_context_file = settings_root.join("hidden-context.txt");
    let settings_context_response_dir = settings_root.join("hook-context-responses");
    let settings_permission_response_dir = settings_root.join("permission-responses");
    let hook_command = claude_native_hook_command(
        &hook_binary_file,
        hook_target,
        &settings_events_file,
        &settings_context_file,
        &settings_context_response_dir,
        &settings_permission_response_dir,
        None,
    );
    let prompt_hooks = (0..CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS)
        .map(|chunk_index| {
            serde_json::json!({
                "type": "command",
                "command": claude_native_hook_command(
                    &hook_binary_file,
                    hook_target,
                    &settings_events_file,
                    &settings_context_file,
                    &settings_context_response_dir,
                    &settings_permission_response_dir,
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

fn sibling_standalone_hook(kernel_binary: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        format!("{CLAUDE_NATIVE_HOOK_STANDALONE_NAME}.exe")
    } else {
        CLAUDE_NATIVE_HOOK_STANDALONE_NAME.to_string()
    };
    // Prefer the un-canonicalized parent first (preserving `<setup>/current/bin` for atomic
    // release flips), then fall back to the canonicalized target's directory when `kernel_binary`
    // is a standalone symlink (for example `~/.local/bin/chariox-kernel -> /.../bin/chariox-kernel`).
    if let Some(sibling) = kernel_binary.parent().map(|parent| parent.join(&name)) {
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    let canonical = kernel_binary.canonicalize().ok()?;
    let sibling = canonical.parent()?.join(&name);
    sibling.is_file().then_some(sibling)
}

pub(in crate::provider) fn preferred_claude_hook_target() -> Result<PathBuf, DaemonError> {
    let kernel_binary = {
        #[cfg(unix)]
        {
            if let Some(program) = crate::hot_reload::start_program().filter(|path| path.is_file())
            {
                program
            } else {
                std::env::current_exe().map_err(|error| DaemonError::LocalTransport {
                    operation: "resolve claude native hook executable",
                    message: error.to_string(),
                })?
            }
        }
        #[cfg(not(unix))]
        {
            std::env::current_exe().map_err(|error| DaemonError::LocalTransport {
                operation: "resolve claude native hook executable",
                message: error.to_string(),
            })?
        }
    };
    Ok(sibling_standalone_hook(&kernel_binary).unwrap_or(kernel_binary))
}

/// Materializes `<root>/chariox-hook` so Claude's `settings.json` hook path
/// stays live for the entire lifetime of Claude:
/// - Same filesystem: hard-links the canonical executable inode (0 extra disk
///   bytes, shared page cache, survives old release removal and in-place binary
///   replacement, and works inside confinement without external symlink targets).
/// - Cross-filesystem (`EXDEV`): creates a Unix symlink to the un-canonicalized
///   installed path (such as `<setup>/current/bin/chariox-kernel`), which
///   survives atomic release flips and is re-pointed on hot reload.
fn prepare_claude_hook_binary(root: &Path, target: &Path) -> Result<PathBuf, DaemonError> {
    let hook_binary = root.join(CLAUDE_NATIVE_HOOK_BINARY_NAME);
    let canonical = target
        .canonicalize()
        .unwrap_or_else(|_| target.to_path_buf());
    if fs::hard_link(&canonical, &hook_binary).is_ok() {
        return Ok(hook_binary);
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(target, &hook_binary).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "prepare claude native hook binary link",
                message: error.to_string(),
            }
        })?;
        Ok(hook_binary)
    }
    #[cfg(not(unix))]
    {
        fs::copy(&canonical, &hook_binary).map_err(|error| DaemonError::LocalTransport {
            operation: "prepare claude native hook binary copy",
            message: error.to_string(),
        })?;
        Ok(hook_binary)
    }
}

/// Atomically refreshes `<root>/chariox-hook` when a new kernel release adopts
/// a handed-over Claude process, so a cross-filesystem symlink (or hard link)
/// never points to a removed release.
#[cfg(unix)]
pub fn refresh_claude_hook_binary_on_adopt(root: &Path) {
    let hook_binary = root.join(CLAUDE_NATIVE_HOOK_BINARY_NAME);
    if fs::symlink_metadata(&hook_binary).is_err() {
        return;
    }
    let Ok(target) = preferred_claude_hook_target() else {
        return;
    };
    let canonical = target.canonicalize().unwrap_or_else(|_| target.clone());
    let temp_path = root.join(format!(
        ".{CLAUDE_NATIVE_HOOK_BINARY_NAME}.{}.tmp",
        std::process::id()
    ));
    let _ = fs::remove_file(&temp_path);
    let staged = fs::hard_link(&canonical, &temp_path).is_ok()
        || std::os::unix::fs::symlink(&target, &temp_path).is_ok();
    if staged && fs::rename(&temp_path, &hook_binary).is_err() {
        let _ = fs::remove_file(&temp_path);
    }
}

/// When `<root>/chariox-hook` is a cross-filesystem symlink, returns the
/// `(real_canonical_file, symlink_target_path)` pair that confinement sandboxes
/// (`bwrap`) must bind-mount read-only so the symlink resolves inside the mount
/// namespace. Returns empty when `<root>/chariox-hook` is a same-fs hard link
/// (already an in-root regular file).
pub fn claude_hook_binary_bind_paths(root: &Path) -> Vec<(PathBuf, PathBuf)> {
    let hook_binary = root.join(CLAUDE_NATIVE_HOOK_BINARY_NAME);
    if !fs::symlink_metadata(&hook_binary).is_ok_and(|meta| meta.file_type().is_symlink()) {
        return Vec::new();
    }
    let Ok(raw_target) = fs::read_link(&hook_binary) else {
        return Vec::new();
    };
    let target = if raw_target.is_absolute() {
        raw_target
    } else {
        root.join(raw_target)
    };
    let Ok(real) = target.canonicalize() else {
        return Vec::new();
    };
    vec![(real, target)]
}

fn shell_quote_path(path: &Path) -> String {
    let text = path.display().to_string();
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn hook_invocation_args(target: &Path) -> &'static str {
    // Keep `--claude-native-hook` even for the standalone `chariox-claude-hook` binary (which
    // ignores argv at zero cost) so hot-reload / rollback adoption falling back to `chariox-kernel`
    // never execs `chariox-kernel` with 0 arguments.
    #[cfg(any(test, feature = "test-support"))]
    {
        if is_cargo_test_harness_binary(target) {
            return "claude_native_hook_test_subprocess --ignored --nocapture";
        }
    }
    let _ = target;
    CLAUDE_NATIVE_HOOK_ARG
}

#[cfg(any(test, feature = "test-support"))]
fn is_cargo_test_harness_binary(target: &Path) -> bool {
    let in_deps = target
        .parent()
        .and_then(|parent| parent.file_name())
        .is_some_and(|name| name == "deps");
    let test_prefix = target
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.starts_with("chariox_kernel_base-")
                || name.starts_with("chariox_kernel-")
                || name.starts_with("chariox_kernel_state-")
        });
    in_deps && test_prefix
}

fn claude_native_hook_command(
    hook_binary_file: &Path,
    hook_target: &Path,
    events_file: &Path,
    context_file: &Path,
    context_response_dir: &Path,
    permission_response_dir: &Path,
    context_chunk_index: Option<usize>,
) -> String {
    let context_chunk = context_chunk_index
        .map(|index| format!(" CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK={index}"))
        .unwrap_or_default();
    let args = hook_invocation_args(hook_target);
    let args_suffix = if args.is_empty() {
        String::new()
    } else {
        format!(" {args}")
    };
    format!(
        "CHARIOX_CLAUDE_NATIVE_EVENTS={} CHARIOX_CLAUDE_NATIVE_CONTEXT={} CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES={} CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES={}{} {}{}",
        shell_quote_path(events_file),
        shell_quote_path(context_file),
        shell_quote_path(context_response_dir),
        shell_quote_path(permission_response_dir),
        context_chunk,
        shell_quote_path(hook_binary_file),
        args_suffix,
    )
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
        claude_hook_binary_bind_paths, claude_native_hidden_context_room, claude_native_tui_args,
        ensure_claude_native_hidden_context_fits, fit_claude_native_hidden_context,
        prepare_claude_hook_binary, prepare_claude_native_tui_files,
        prepare_claude_native_tui_files_with_hook_binary, refresh_claude_hook_binary_on_adopt,
        ClaudeNativeTuiFiles, CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES, CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS,
        CLAUDE_NATIVE_HOOK_ARG, CLAUDE_NATIVE_HOOK_BINARY_NAME,
        CLAUDE_NATIVE_MAX_HIDDEN_CONTEXT_BYTES, CLAUDE_NATIVE_PERMISSION_HOOK_TIMEOUT_SECS,
        CLAUDE_NATIVE_SAFE_HIDDEN_CONTEXT_BYTES,
    };
    use crate::error::DaemonError;
    use crate::provider::claude::native_hook::{
        tests::test_hook_command, TEST_PERMISSION_WAIT_MS_ENV,
    };
    use std::sync::atomic::{AtomicU64, Ordering};

    fn next_stdout_file(root: &Path) -> std::path::PathBuf {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        root.join(format!("hook-stdout-{id}.json"))
    }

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
        let request = LaunchProviderRequest::new(
            "session-bypass-check",
            "claude",
            "claude-headless",
            "default",
            "sonnet",
        );
        let native =
            prepare_claude_native_tui_files(&request).expect("native files should be prepared");
        let root = native.events_file.parent().unwrap();

        // Ordinary tool under bypassPermissions: PermissionRequest returns allow; PreToolUse emits nothing.
        for (event_name, expect_allow) in [("PermissionRequest", true), ("PreToolUse", false)] {
            let stdout_file = next_stdout_file(root);
            let mut child = test_hook_command(&stdout_file)
                .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
                .env(
                    "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES",
                    &native.permission_response_dir,
                )
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .expect("hook handler should start");
            child
                .stdin
                .take()
                .unwrap()
                .write_all(
                    serde_json::json!({
                        "hook_event_name": event_name,
                        "permission_mode": "bypassPermissions",
                        "tool_name": "Bash",
                        "tool_input": { "command": "true" }
                    })
                    .to_string()
                    .as_bytes(),
                )
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(
                output.status.success(),
                "{event_name}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            let stdout_bytes = fs::read(&stdout_file).unwrap_or_default();
            if expect_allow {
                let response: serde_json::Value = serde_json::from_slice(&stdout_bytes).unwrap();
                assert_eq!(
                    response["hookSpecificOutput"]["hookEventName"],
                    "PermissionRequest"
                );
                assert_eq!(
                    response["hookSpecificOutput"]["decision"]["behavior"],
                    "allow"
                );
                assert!(response.to_string().find("permissionDecision").is_none());
            } else {
                assert!(
                    stdout_bytes.is_empty(),
                    "{event_name} must emit no decision"
                );
            }
        }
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
        let request = LaunchProviderRequest::new(
            "session-hook-contract",
            "claude",
            "claude-headless",
            "default",
            "opus",
        );
        let native =
            prepare_claude_native_tui_files(&request).expect("native files should be prepared");
        let root = native.events_file.parent().unwrap();
        let contract: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../../../../../fixtures/claude-permission-hook-contract.json"
        ))
        .expect("shared Claude permission contract should be valid JSON");

        for contract_case in contract {
            let stdout_file = next_stdout_file(root);
            let mut child = test_hook_command(&stdout_file)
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
                .stdout(Stdio::null())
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
                serde_json::from_slice(&fs::read(&stdout_file).unwrap())
                    .expect("hook response should be JSON");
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
        let request = LaunchProviderRequest::new(
            "session-hook-question",
            "claude",
            "claude-headless",
            "default",
            "opus",
        );
        let native =
            prepare_claude_native_tui_files(&request).expect("native files should be prepared");
        let root = native.events_file.parent().unwrap();
        let updated_input = serde_json::json!({
            "questions": [{ "question": "Red or blue?", "options": [{ "label": "Blue" }] }],
            "answers": { "Red or blue?": "Blue" }
        });
        for (event_name, mode) in [
            ("PermissionRequest", "default"),
            ("PermissionRequest", "bypassPermissions"),
        ] {
            let before = fs::read_to_string(&native.events_file).unwrap_or_default();
            let stdout_file = next_stdout_file(root);
            let mut child = test_hook_command(&stdout_file)
                .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
                .env(
                    "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES",
                    &native.permission_response_dir,
                )
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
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
            assert!(output.status.success());
            let response: serde_json::Value =
                serde_json::from_slice(&fs::read(&stdout_file).unwrap())
                    .expect("hook response should be JSON");
            assert_eq!(
                response["hookSpecificOutput"]["decision"]["updatedInput"], updated_input,
                "{mode}"
            );
        }
    }

    fn run_permission_hook_with_short_deadline(
        tool_name: &str,
        wait_ms: u64,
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
        let root = native.events_file.parent().unwrap().to_path_buf();
        let stdout_file = next_stdout_file(&root);
        let mut child = test_hook_command(&stdout_file)
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
            .env(
                "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES",
                &native.permission_response_dir,
            )
            .env(TEST_PERMISSION_WAIT_MS_ENV, wait_ms.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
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
        (native, child, request_id, stdout_file)
    }

    #[test]
    fn a_question_hook_has_no_deadline_while_a_tool_approval_hook_has_one() {
        let (_approval_native, mut approval, _, _) =
            run_permission_hook_with_short_deadline("Bash", 200);
        let exit_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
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

        let (question_native, mut question, question_request_id, stdout_file) =
            run_permission_hook_with_short_deadline("AskUserQuestion", 200);
        std::thread::sleep(std::time::Duration::from_millis(450));
        assert!(
            question.try_wait().expect("hook state").is_none(),
            "a question waits for the person past the tool-approval deadline"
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
        let response: serde_json::Value = serde_json::from_slice(&fs::read(&stdout_file).unwrap())
            .expect("hook response should be JSON");
        assert_eq!(
            response["hookSpecificOutput"]["decision"]["behavior"],
            "allow"
        );
    }

    #[test]
    fn a_stopped_turn_denies_the_pending_call_and_tells_claude_to_stop() {
        let request = LaunchProviderRequest::new(
            "session-hook-stop",
            "claude",
            "claude-headless",
            "default",
            "opus",
        );
        let native =
            prepare_claude_native_tui_files(&request).expect("native files should be prepared");
        let root = native.events_file.parent().unwrap();
        let stdout_file = next_stdout_file(root);
        let mut child = test_hook_command(&stdout_file)
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
            .env(
                "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES",
                &native.permission_response_dir,
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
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
        assert!(output.status.success());
        let response: serde_json::Value = serde_json::from_slice(&fs::read(&stdout_file).unwrap())
            .expect("hook response should be JSON");
        assert_eq!(
            response["hookSpecificOutput"]["decision"]["interrupt"], true,
            "Claude must end the turn, not retry the call"
        );
    }

    #[test]
    fn ask_mode_permission_request_hook_returns_the_kernel_decision() {
        let request = LaunchProviderRequest::new(
            "session-hook-ask",
            "claude",
            "claude-headless",
            "default",
            "opus",
        );
        let native =
            prepare_claude_native_tui_files(&request).expect("native files should be prepared");
        let root = native.events_file.parent().unwrap().to_path_buf();
        let spawn_hook = |input: serde_json::Value| {
            let stdout_file = next_stdout_file(&root);
            let mut child = test_hook_command(&stdout_file)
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
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .expect("hook handler should start");
            child
                .stdin
                .take()
                .expect("hook stdin should be piped")
                .write_all(input.to_string().as_bytes())
                .expect("hook input should write");
            (child, stdout_file)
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
            let (child, stdout_file) = spawn_hook(serde_json::json!({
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
            let stdout_bytes = fs::read(&stdout_file).unwrap_or_default();
            if decision.get("behavior").is_none() {
                // No decision: Claude falls back to its own dialog.
                assert!(stdout_bytes.is_empty(), "{decision}");
                continue;
            }
            let response: serde_json::Value =
                serde_json::from_slice(&stdout_bytes).expect("hook response should be JSON");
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
            let (child, stdout_file) = spawn_hook(serde_json::json!({
                "hook_event_name": "PermissionRequest",
                "permission_mode": "default",
                "tool_name": tool_name
            }));
            let output = child
                .wait_with_output()
                .expect("hook handler should finish");
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(fs::read(&stdout_file).unwrap_or_default().is_empty());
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
        let root = native.events_file.parent().unwrap();
        // MP-08 / MP-10 / MP-11: print turns have already entered the kernel;
        // their dispatched envelope must not wait for a native prompt request.
        for context in [
            format!("{}🦀END", "current-envelope\n".repeat(2000)),
            String::new(),
            "next envelope".into(),
        ] {
            fs::write(&native.context_file, &context).unwrap();
            let children = (0..CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS).map(|index| {
                let stdout_file = next_stdout_file(root);
                let mut child = test_hook_command(&stdout_file)
                    .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES", &native.context_response_dir)
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK", index.to_string())
                    .env("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE", "dispatched")
                    .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped())
                    .spawn().unwrap();
                child.stdin.take().unwrap().write_all(
                    br#"{"hook_event_name":"UserPromptSubmit","session_id":"print","prompt":"same prompt"}"#,
                ).unwrap();
                (index, stdout_file, child)
            }).collect::<Vec<_>>();
            let mut chunks = Vec::new();
            for (_, stdout_file, output) in outputs_in_completion_order(children) {
                assert!(
                    output.status.success(),
                    "dispatched print context must not require a native response: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                let value: serde_json::Value =
                    serde_json::from_slice(&fs::read(&stdout_file).unwrap()).unwrap();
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
        children: Vec<(usize, std::path::PathBuf, std::process::Child)>,
    ) -> Vec<(usize, std::path::PathBuf, std::process::Output)> {
        let (sender, receiver) = std::sync::mpsc::channel();
        let count = children.len();
        for (index, stdout_file, child) in children {
            let sender = sender.clone();
            std::thread::spawn(move || {
                let _ = sender.send((index, stdout_file, child.wait_with_output().unwrap()));
            });
        }
        receiver.iter().take(count).collect()
    }

    #[test]
    fn user_prompt_hook_reports_a_selected_skill_failure_without_a_delivery_receipt() {
        let request =
            LaunchProviderRequest::new("skill-failure", "claude", "claude", "default", "haiku");
        let native = prepare_claude_native_tui_files(&request).unwrap();
        let root = native.events_file.parent().unwrap();
        let stdout_file = next_stdout_file(root);
        let mut child = test_hook_command(&stdout_file)
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
            .env(
                "CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES",
                &native.context_response_dir,
            )
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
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
            fs::read(&stdout_file).unwrap_or_default().is_empty(),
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
        let root = native.events_file.parent().unwrap();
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
                let stdout_file = next_stdout_file(root);
                let mut child = test_hook_command(&stdout_file)
                    .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES", &native.context_response_dir)
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK", index.to_string())
                    .env("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS", "1")
                    .env("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE", if notification { "dispatched" } else { "" })
                    .stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped())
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
                (index, stdout_file, child)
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
            for (_, stdout_file, output) in outputs_in_completion_order(children) {
                let stdout_bytes = fs::read(&stdout_file).unwrap_or_default();
                if wanted.is_none() {
                    assert_eq!(
                        output.status.code(),
                        Some(2),
                        "missing current context must block the prompt"
                    );
                    assert!(stdout_bytes.is_empty());
                } else {
                    assert!(
                        output.status.success(),
                        "{}",
                        String::from_utf8_lossy(&output.stderr)
                    );
                    let response: serde_json::Value =
                        serde_json::from_slice(&stdout_bytes).unwrap();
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
        let root = native.events_file.parent().unwrap();
        let stdout_file = next_stdout_file(root);
        let mut child = test_hook_command(&stdout_file)
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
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
        let root = native.events_file.parent().unwrap();
        let stdout_file = next_stdout_file(root);
        let mut child = test_hook_command(&stdout_file)
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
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
        let root = native.events_file.parent().unwrap();
        let stdout_file = next_stdout_file(root);
        let mut child = test_hook_command(&stdout_file)
            .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
            .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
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
        let root = native.events_file.parent().unwrap().to_path_buf();
        let ids = "<chariox-work-context>work_id `work-1` origin_prompt_id `prompt-1`</chariox-work-context>";
        fs::write(format!("{}.turn-ids", native.context_file.display()), ids).unwrap();
        let run = |source: &str| {
            let stdout_file = next_stdout_file(&root);
            let mut child = test_hook_command(&stdout_file)
                .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
                .env("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE", "dispatched")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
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
            fs::read_to_string(&stdout_file).unwrap_or_default()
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
        let root = native.events_file.parent().unwrap().to_path_buf();
        let ids = |turn: &str| {
            format!(
                "<chariox-work-context>work_id `work-{turn}` origin_prompt_id `prompt-{turn}`</chariox-work-context>\n<chariox-agent-message-origin>use `prompt-{turn}` in this turn</chariox-agent-message-origin>"
            )
        };
        let turn_ids = format!("{}.turn-ids", native.context_file.display());
        fs::write(&turn_ids, ids("A")).unwrap();
        fs::write(&native.events_file, "").unwrap();
        let start = |input: serde_json::Value| {
            let stdout_file = next_stdout_file(&root);
            let mut child = test_hook_command(&stdout_file)
                .env("CHARIOX_CLAUDE_NATIVE_EVENTS", &native.events_file)
                .env("CHARIOX_CLAUDE_NATIVE_CONTEXT", &native.context_file)
                .env(
                    "CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES",
                    &native.context_response_dir,
                )
                .env("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE", "dispatched")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(input.to_string().as_bytes())
                .unwrap();
            (child, stdout_file)
        };
        // Turn B: the kernel answers the notification's context request.
        let (notification, _notif_out) = start(serde_json::json!({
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
        let (compact_child, compact_out) = start(serde_json::json!({
            "hook_event_name": "SessionStart", "source": "compact", "session_id": "s-1",
        }));
        let output = compact_child.wait_with_output().unwrap();
        assert!(output.status.success());
        let restored = fs::read_to_string(&compact_out).unwrap_or_default();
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
            "SessionStart hook must run without PATH (cmd={command}, stderr={})",
            String::from_utf8_lossy(&output.stderr)
        );
        let events = fs::read_to_string(&files.events_file).unwrap();
        assert!(
            events.contains("\"SessionStart\""),
            "SessionStart hook must record event in events.jsonl, got: {events}"
        );
    }

    #[test]
    fn no_hook_command_starts_node_and_script_is_deleted() {
        let deleted_script =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("src/provider/claude/native_tui_hook.mjs");
        assert!(
            !deleted_script.exists(),
            "native_tui_hook.mjs must be deleted: {}",
            deleted_script.display()
        );

        let dir = crate::test_support::TestTempDir::new("claude-hook-no-node");
        let fake_kernel = dir.path().join("chariox-kernel");
        fs::write(&fake_kernel, b"#!/bin/sh\nexit 0\n").unwrap();
        let request = LaunchProviderRequest::new(
            "session-no-node",
            "claude",
            "claude-headless",
            "default",
            "sonnet",
        );
        let files = prepare_claude_native_tui_files_with_hook_binary(&request, &fake_kernel)
            .expect("native files should be prepared");
        let root = files.settings_file.parent().unwrap();
        assert!(root.join(CLAUDE_NATIVE_HOOK_BINARY_NAME).exists());
        assert!(!root.join("hook-handler.mjs").exists());

        let settings: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&files.settings_file).unwrap()).unwrap();
        let hooks = settings["hooks"].as_object().unwrap();
        let mut command_count = 0usize;
        for (event_name, entries) in hooks {
            for entry in entries.as_array().unwrap() {
                for hook in entry["hooks"].as_array().unwrap() {
                    let command = hook["command"].as_str().unwrap();
                    assert!(
                        !command.contains("node") && !command.contains(".mjs"),
                        "hook {event_name} must not invoke Node or .mjs: {command}"
                    );
                    assert!(
                        command.contains(CLAUDE_NATIVE_HOOK_BINARY_NAME)
                            && command.contains(CLAUDE_NATIVE_HOOK_ARG),
                        "hook {event_name} must invoke native kernel subcommand: {command}"
                    );
                    command_count += 1;
                }
            }
        }
        // 7 single-hook events + 8 UserPromptSubmit hooks = 15 hook commands.
        assert_eq!(command_count, 7 + CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS);
    }

    #[cfg(unix)]
    #[test]
    fn hook_binary_survives_release_removal_in_place_replacement_and_hot_reload() {
        use std::os::unix::fs::PermissionsExt;

        let dir = crate::test_support::TestTempDir::new("claude-hook-lifetime");
        let release_old = dir.path().join("releases/0.1.2/bin");
        let release_new = dir.path().join("releases/0.1.3/bin");
        let current_link = dir.path().join("current");
        let runtime_root = dir.path().join("runtime-root");
        fs::create_dir_all(&release_old).unwrap();
        fs::create_dir_all(&release_new).unwrap();
        fs::create_dir_all(&runtime_root).unwrap();

        let old_bin = release_old.join("chariox-kernel");
        let new_bin = release_new.join("chariox-kernel");
        fs::write(&old_bin, b"#!/bin/sh\necho old-release\n").unwrap();
        fs::write(&new_bin, b"#!/bin/sh\necho new-release\n").unwrap();
        fs::set_permissions(&old_bin, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&new_bin, fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink(dir.path().join("releases/0.1.2"), &current_link).unwrap();

        let stable_target = current_link.join("bin/chariox-kernel");
        let hook_binary = prepare_claude_hook_binary(&runtime_root, &stable_target).unwrap();
        assert!(
            !fs::symlink_metadata(&hook_binary)
                .unwrap()
                .file_type()
                .is_symlink(),
            "same-fs preparation should hard-link"
        );
        assert!(claude_hook_binary_bind_paths(&runtime_root).is_empty());

        // 1. Delete old release folder and replace `current` atomically; hard link keeps running!
        let next_link = dir.path().join("current.next");
        std::os::unix::fs::symlink(dir.path().join("releases/0.1.3"), &next_link).unwrap();
        fs::rename(&next_link, &current_link).unwrap();
        fs::remove_dir_all(dir.path().join("releases/0.1.2")).unwrap();

        let output = crate::process_spawn::command(&hook_binary)
            .output()
            .expect("hard-linked hook binary must run even after old release folder is removed");
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "old-release"
        );

        // 2. Replace new_bin in place (unlink + rename); a hard link created against it survives.
        let replaced_root = dir.path().join("replaced-root");
        fs::create_dir_all(&replaced_root).unwrap();
        let hook_bin_2 = prepare_claude_hook_binary(&replaced_root, &new_bin).unwrap();
        let replacement = release_new.join("chariox-kernel.new");
        fs::write(&replacement, b"#!/bin/sh\necho replaced\n").unwrap();
        fs::set_permissions(&replacement, fs::Permissions::from_mode(0o755)).unwrap();
        fs::rename(&replacement, &new_bin).unwrap();
        let output = crate::process_spawn::command(&hook_bin_2)
            .output()
            .expect("hard-linked hook binary must survive in-place replacement");
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "new-release"
        );

        // 3. Cross-fs symlink fallback: points to stable `current/bin/chariox-kernel`,
        // survives release flip + old release deletion, and exposes bind paths for bwrap.
        let symlink_root = dir.path().join("symlink-root");
        fs::create_dir_all(&symlink_root).unwrap();
        let symlink_hook = symlink_root.join(CLAUDE_NATIVE_HOOK_BINARY_NAME);
        std::os::unix::fs::symlink(&stable_target, &symlink_hook).unwrap();
        let binds = claude_hook_binary_bind_paths(&symlink_root);
        assert_eq!(binds.len(), 1);
        assert_eq!(binds[0].0, new_bin.canonicalize().unwrap());
        assert_eq!(binds[0].1, stable_target);
        let output = crate::process_spawn::command(&symlink_hook)
            .output()
            .expect("cross-fs symlink hook must follow flipped current link");
        assert!(output.status.success());
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "replaced");

        // 4. Hot-reload adoption refreshes `<root>/chariox-hook` atomically.
        refresh_claude_hook_binary_on_adopt(&symlink_root);
        assert!(fs::symlink_metadata(&symlink_hook).is_ok());

        // 5. Missing target on a broken symlink fails cleanly (non-zero, no hang).
        let broken_root = dir.path().join("broken-root");
        fs::create_dir_all(&broken_root).unwrap();
        let broken_hook = broken_root.join(CLAUDE_NATIVE_HOOK_BINARY_NAME);
        std::os::unix::fs::symlink(dir.path().join("gone/chariox-kernel"), &broken_hook).unwrap();
        assert!(claude_hook_binary_bind_paths(&broken_root).is_empty());
        let output = crate::process_spawn::command("/bin/sh")
            .args([
                "-c",
                &format!("'{}' --claude-native-hook", broken_hook.display()),
            ])
            .output()
            .expect("shell should run");
        assert!(!output.status.success());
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
    fn row_3205_standalone_claude_hook_binary_is_preferred_when_present_next_to_kernel() {
        let dir = crate::test_support::TestTempDir::new("standalone-claude-hook-resolve");
        let kernel = dir.path().join("chariox-kernel");
        fs::write(&kernel, b"kernel").unwrap();
        assert_eq!(super::sibling_standalone_hook(&kernel), None);

        let standalone = dir.path().join(super::CLAUDE_NATIVE_HOOK_STANDALONE_NAME);
        fs::write(&standalone, b"hook").unwrap();
        assert_eq!(
            super::sibling_standalone_hook(&kernel).as_deref(),
            Some(standalone.as_path())
        );

        // Symlinked kernel falls back to canonicalized parent when no sibling sits beside the link,
        // and prefers the un-canonicalized link parent when a sibling does sit there.
        #[cfg(unix)]
        {
            let link_dir = dir.path().join("link-bin");
            fs::create_dir_all(&link_dir).unwrap();
            let linked_kernel = link_dir.join("chariox-kernel");
            std::os::unix::fs::symlink(&kernel, &linked_kernel).unwrap();
            assert_eq!(
                super::sibling_standalone_hook(&linked_kernel).as_deref(),
                Some(standalone.canonicalize().unwrap().as_path())
            );
            let link_dir_hook = link_dir.join(super::CLAUDE_NATIVE_HOOK_STANDALONE_NAME);
            fs::write(&link_dir_hook, b"link-hook").unwrap();
            assert_eq!(
                super::sibling_standalone_hook(&linked_kernel).as_deref(),
                Some(link_dir_hook.as_path())
            );
        }

        // Both standalone and kernel fallback invocations keep `--claude-native-hook` so adoption
        // across releases (standalone -> kernel fallback) never execs `chariox-kernel` with 0 args.
        let standalone_cmd = super::claude_native_hook_command(
            &dir.path().join("chariox-hook"),
            &standalone,
            &dir.path().join("events.jsonl"),
            &dir.path().join("context.txt"),
            &dir.path().join("ctx"),
            &dir.path().join("perm"),
            Some(0),
        );
        assert!(
            standalone_cmd.ends_with(super::CLAUDE_NATIVE_HOOK_ARG),
            "standalone invocation must keep --claude-native-hook for safe adopt fallback: {standalone_cmd}"
        );

        let fallback_cmd = super::claude_native_hook_command(
            &dir.path().join("chariox-hook"),
            &kernel,
            &dir.path().join("events.jsonl"),
            &dir.path().join("context.txt"),
            &dir.path().join("ctx"),
            &dir.path().join("perm"),
            Some(0),
        );
        assert!(
            fallback_cmd.ends_with(super::CLAUDE_NATIVE_HOOK_ARG),
            "kernel fallback must keep --claude-native-hook: {fallback_cmd}"
        );
    }
}
