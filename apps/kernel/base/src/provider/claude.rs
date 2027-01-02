use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use crate::error::DaemonError;
use crate::provider::{
    AgentEndpointMode, AgentPermissionLevel, LaunchProviderRequest, ProviderLaunchResult,
};

use super::executable_resolution::ExecutableResolutionState;

mod auth_probe;
mod catalog;
mod catalog_cache;
mod command_shell;
mod launch_args;
mod mcp_config;
pub mod native_hook;
mod native_tui;
mod project_trust;
mod state_file;
mod state_path;
mod usage_capture;
mod usage_probe;

pub use auth_probe::verify_claude_setup_token;
pub use catalog::claude_provider_catalog;
pub use catalog::claude_provider_catalog_cached;
use catalog::CLAUDE_HEADLESS_PROVIDER_ID;
pub use catalog_cache::invalidate_claude_account_catalog;
use launch_args::claude_launch_args;
#[cfg(test)]
pub fn launch_args_for_test(request: &LaunchProviderRequest) -> Vec<String> {
    claude_launch_args(request).expect("Claude args should build")
}
pub use launch_args::{claude_args_with_execution_config, normalized_claude_model};
#[cfg(test)]
pub(crate) use mcp_config::CLAUDE_MCP_CONFIG_PLACEHOLDER;
pub use mcp_config::CLAUDE_RUNTIME_MCP_SERVER;
pub use mcp_config::{materialize_runtime_claude_mcp_config, ClaudeMcpConfigFile};
#[cfg(any(test, feature = "test-support"))]
pub use native_hook::run_claude_native_hook_for_test_subprocess;
pub use native_hook::{
    permission_hook_wait_duration, run_claude_native_hook_from_process, CLAUDE_NATIVE_HOOK_ARG,
    CLAUDE_NATIVE_HOOK_BINARY_NAME,
};
use native_tui::claude_native_tui_args;
#[cfg(any(test, feature = "test-support"))]
pub use native_tui::prepare_claude_native_tui_files_with_hook_binary;
pub use native_tui::{
    claude_hook_binary_bind_paths, claude_native_hidden_context_room,
    claude_native_permission_interaction_id, ensure_claude_native_hidden_context_fits,
    fit_claude_native_hidden_context, is_claude_native_permission,
    refresh_claude_hook_binary_on_adopt, CLAUDE_NATIVE_CONTEXT_CHUNK_BYTES,
    CLAUDE_NATIVE_CONTEXT_HOOK_CHUNKS, CLAUDE_NATIVE_MAX_HIDDEN_CONTEXT_BYTES,
    CLAUDE_NATIVE_PERMISSION_HOOK_WAIT_SECS, CLAUDE_NATIVE_PERMISSION_TIMEOUT_SECS,
    CLAUDE_NATIVE_SAFE_HIDDEN_CONTEXT_BYTES, CLAUDE_PANE_STATUS_FILE_ENV,
    CLAUDE_TERMINAL_MODEL_FILE_ENV, CLAUDE_TERMINAL_MODE_FILE_ENV,
};
pub(super) use native_tui::{preferred_claude_hook_target, prepare_claude_native_tui_files};
pub use project_trust::trusted_workspace_notice;
use project_trust::{ClaudeStateUpdate, StateChange};
pub use usage_capture::hook_node;
pub use usage_probe::{
    probe_claude_skill_version, read_claude_rate_limits, verify_claude_account_credential,
    ClaudeCredentialCheckError,
};

pub const CLAUDE_STRUCTURED_ENDPOINT: &str = "stdio://claude";

const CLAUDE_ENV_OVERRIDE: &str = "CHARIOX_CLAUDE_BIN";
const CLAUDE_CONFIG_DIR_ENV: &str = "CLAUDE_CONFIG_DIR";
const CLAUDE_HEADLESS_STATE_FILE: &str = ".claude.json";
const CLAUDE_DISABLE_AUTOUPDATER_ENV: &str = "DISABLE_AUTOUPDATER";
/// The one bound of a Claude start phase, headless and terminal alike: a
/// start that has not ended within it (anything but an owner-answerable card,
/// which waits as long as the card) fails the turn, naming why.
pub const CLAUDE_START_BUDGET: std::time::Duration = std::time::Duration::from_secs(120);
/// Claude Code waits this long for its MCP servers before a turn starts (30 s
/// by default), as Codex does with `startup_timeout_sec`. It stays inside the
/// start budget, so a server that never answers ends the start with Claude's
/// own `init` status (`claude_runtime::events`) rather than the budget.
const CLAUDE_MCP_STARTUP_TIMEOUT_ENV: &str = "MCP_TIMEOUT";
const CLAUDE_MCP_STARTUP_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(CLAUDE_START_BUDGET.as_secs() - 30);
static CLAUDE_EXECUTABLE_RESOLUTION: ExecutableResolutionState =
    ExecutableResolutionState::new("claude");
pub fn resolve_claude_executable() -> Result<PathBuf, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    let _guard = crate::env_lock::lock();
    resolve_claude_executable_unlocked()
}

pub fn peek_claude_executable() -> Option<PathBuf> {
    #[cfg(any(test, feature = "test-support"))]
    let _guard = crate::env_lock::lock();
    if let Some(path) = env::var_os(CLAUDE_ENV_OVERRIDE).map(PathBuf::from) {
        return resolve_candidate(path, true);
    }
    resolve_candidate(PathBuf::from("claude"), false).or_else(|| {
        super::executable_resolution::standard_install_candidates("claude")
            .into_iter()
            .find_map(|candidate| resolve_candidate(candidate, true))
    })
}

fn resolve_claude_executable_unlocked() -> Result<PathBuf, DaemonError> {
    if let Some(path) = env::var_os(CLAUDE_ENV_OVERRIDE).map(PathBuf::from) {
        return CLAUDE_EXECUTABLE_RESOLUTION
            .resolve(|| resolve_candidate(path.clone(), true))
            .ok_or_else(|| DaemonError::ProviderExecutableNotFound {
                adapter_key: "claude".to_string(),
                executable: env::var(CLAUDE_ENV_OVERRIDE).unwrap_or_else(|_| "claude".to_string()),
            });
    }

    CLAUDE_EXECUTABLE_RESOLUTION
        .resolve(|| {
            resolve_candidate(PathBuf::from("claude"), false).or_else(|| {
                super::executable_resolution::standard_install_candidates("claude")
                    .into_iter()
                    .find_map(|candidate| resolve_candidate(candidate, true))
            })
        })
        .ok_or_else(|| DaemonError::ProviderExecutableNotFound {
            adapter_key: "claude".to_string(),
            executable: "claude".to_string(),
        })
}

fn resolve_claude_in_dirs(dirs: &[PathBuf]) -> Option<PathBuf> {
    let candidate = PathBuf::from(format!("claude{}", env::consts::EXE_SUFFIX));
    for directory in dirs {
        let path = directory.join(&candidate);
        if is_executable_file(&path) {
            return Some(path);
        }
        if let Some(native) = resolve_native_claude_binary_from_stub(&path) {
            return Some(native);
        }
    }
    None
}

fn resolve_claude_executable_for_launch(
    request: Option<&LaunchProviderRequest>,
) -> Result<PathBuf, DaemonError> {
    if let Some(request) = request {
        let base_dir = request.working_directory.as_deref();
        if let Some(override_path) = request
            .provider_cli_env
            .binary_override_path(CLAUDE_ENV_OVERRIDE, base_dir)
        {
            return resolve_candidate(override_path.clone(), true).ok_or_else(|| {
                DaemonError::ProviderExecutableNotFound {
                    adapter_key: "claude".to_string(),
                    executable: override_path.display().to_string(),
                }
            });
        }
        let (before_dirs, after_dirs) = request.provider_cli_env.path_search_dirs_for(base_dir);
        if let Some(found) = resolve_claude_in_dirs(&before_dirs) {
            return Ok(found);
        }
        return match resolve_claude_executable_unlocked() {
            Ok(found) => Ok(found),
            Err(error) => resolve_claude_in_dirs(&after_dirs).ok_or(error),
        };
    }
    resolve_claude_executable_unlocked()
}

pub fn plan_claude_launch(
    request: Option<&LaunchProviderRequest>,
) -> Result<ProviderLaunchResult, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    let _guard = crate::env_lock::lock();
    plan_claude_launch_unlocked(request)
}

fn plan_claude_launch_unlocked(
    request: Option<&LaunchProviderRequest>,
) -> Result<ProviderLaunchResult, DaemonError> {
    let provider = request
        .map(|request| request.provider.as_str())
        .unwrap_or("<none>");
    crate::logging::info_with_fields(
        "daemon.provider.claude",
        "planning Claude launch",
        serde_json::json!({
            "provider": provider,
            "has_structured_endpoint": request.and_then(|request| request.structured_endpoint.as_ref()).is_some(),
            "client_interface": request.map(|request| format!("{:?}", request.client_interface)),
        }),
    );
    if let Some(endpoint) = request.and_then(|request| request.structured_endpoint.clone()) {
        let working_directory = request.and_then(|request| request.working_directory.clone());
        crate::logging::info_with_fields(
            "daemon.provider.claude",
            "planned Claude structured proxy launch",
            serde_json::json!({ "provider": provider }),
        );
        return Ok(ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "claude:structured-stdio-proxy".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: claude_provider_env_remove(request),
            working_directory,
            structured_endpoint: Some(endpoint),
        });
    }

    crate::logging::info_with_fields(
        "daemon.provider.claude",
        "resolving Claude executable",
        serde_json::json!({ "provider": provider }),
    );
    let executable = resolve_claude_executable_for_launch(request)?;
    let request = request.ok_or_else(|| DaemonError::LocalTransport {
        operation: "plan_claude_launch",
        message: "Claude provider launch requires a provider run request".to_string(),
    })?;
    crate::logging::info_with_fields(
        "daemon.provider.claude",
        "resolved Claude executable",
        serde_json::json!({
            "provider": request.provider.as_str(),
            "executable": executable.display().to_string(),
        }),
    );
    if !request.client_interface.is_chariox() && request.provider != CLAUDE_HEADLESS_PROVIDER_ID {
        crate::logging::info_with_fields(
            "daemon.provider.claude",
            "preparing Claude native TUI files",
            serde_json::json!({ "provider": request.provider.as_str() }),
        );
        let mut native = prepare_claude_native_tui_files(request)?;
        native.materialize_mcp_config(request)?;
        let mut pty_env = claude_process_env(request);
        pty_env.insert(
            "CHARIOX_CLAUDE_NATIVE_EVENTS".to_string(),
            native.events_file.display().to_string(),
        );
        pty_env.insert(
            "CHARIOX_CLAUDE_NATIVE_CONTEXT".to_string(),
            native.context_file.display().to_string(),
        );
        pty_env.insert("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS".into(), "1".into());
        pty_env.insert(
            "CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES".to_string(),
            native.context_response_dir.display().to_string(),
        );
        pty_env.insert(
            "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES".to_string(),
            native.permission_response_dir.display().to_string(),
        );
        pty_env.insert(
            "CHARIOX_CLAUDE_USAGE_FILE".to_string(),
            native.usage_file.display().to_string(),
        );
        pty_env.extend(native.terminal_pane.iter().flat_map(|files| files.env()));
        pty_env.insert("TERM".to_string(), "xterm-256color".to_string());
        pty_env.insert("COLORTERM".to_string(), "truecolor".to_string());
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "claude:native-tui".to_string(),
            pty_target: None,
            pty_program: Some(executable.display().to_string()),
            pty_args: claude_native_tui_args(
                request,
                &native.settings_file,
                native.mcp_config_file(),
            )?,
            pty_env,
            pty_env_remove: claude_provider_env_remove(Some(request)),
            working_directory: request.working_directory.clone(),
            structured_endpoint: None,
        };
        native.persist_for_launch();
        return Ok(launch);
    }
    if request.provider == CLAUDE_HEADLESS_PROVIDER_ID {
        crate::logging::info_with_fields(
            "daemon.provider.claude",
            "preparing Claude headless native bridge files",
            serde_json::json!({ "provider": request.provider.as_str() }),
        );
        let mut native = prepare_claude_native_tui_files(request)?;
        native.materialize_mcp_config(request)?;
        let mut pty_env = claude_process_env(request);
        pty_env.insert(
            "CHARIOX_CLAUDE_NATIVE_EVENTS".to_string(),
            native.events_file.display().to_string(),
        );
        pty_env.insert(
            "CHARIOX_CLAUDE_NATIVE_CONTEXT".to_string(),
            native.context_file.display().to_string(),
        );
        pty_env.insert("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS".into(), "1".into());
        pty_env.insert(
            "CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES".to_string(),
            native.context_response_dir.display().to_string(),
        );
        pty_env.insert(
            "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES".to_string(),
            native.permission_response_dir.display().to_string(),
        );
        pty_env.insert(
            "CHARIOX_CLAUDE_SETTINGS_FILE".to_string(),
            native.settings_file.display().to_string(),
        );
        pty_env.insert(
            "CHARIOX_CLAUDE_USAGE_FILE".to_string(),
            native.usage_file.display().to_string(),
        );
        crate::logging::info_with_fields(
            "daemon.provider.claude",
            "building Claude headless native bridge args",
            serde_json::json!({ "provider": request.provider.as_str() }),
        );
        let pty_args =
            claude_native_tui_args(request, &native.settings_file, native.mcp_config_file())?;
        crate::logging::info_with_fields(
            "daemon.provider.claude",
            "planned Claude headless native bridge launch",
            serde_json::json!({
                "provider": request.provider.as_str(),
                "arg_count": pty_args.len(),
            }),
        );
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "claude:headless".to_string(),
            pty_target: None,
            pty_program: Some(executable.display().to_string()),
            pty_args,
            pty_env,
            pty_env_remove: claude_provider_env_remove(Some(request)),
            working_directory: request.working_directory.clone(),
            structured_endpoint: None,
        };
        native.persist_for_launch();
        return Ok(launch);
    }
    let mut native = prepare_claude_native_tui_files(request)?;
    let mut pty_env = claude_process_env(request);
    pty_env.insert(
        "CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE".into(),
        "dispatched".into(),
    );
    pty_env.insert(
        "CHARIOX_CLAUDE_NATIVE_EVENTS".to_string(),
        native.events_file.display().to_string(),
    );
    pty_env.insert(
        "CHARIOX_CLAUDE_NATIVE_CONTEXT".to_string(),
        native.context_file.display().to_string(),
    );
    pty_env.insert("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS".into(), "1".into());
    pty_env.insert(
        "CHARIOX_CLAUDE_NATIVE_CONTEXT_RESPONSES".to_string(),
        native.context_response_dir.display().to_string(),
    );
    pty_env.insert(
        "CHARIOX_CLAUDE_NATIVE_PERMISSION_RESPONSES".to_string(),
        native.permission_response_dir.display().to_string(),
    );
    pty_env.insert(
        "CHARIOX_CLAUDE_SETTINGS_FILE".to_string(),
        native.settings_file.display().to_string(),
    );
    pty_env.insert(
        "CHARIOX_CLAUDE_USAGE_FILE".to_string(),
        native.usage_file.display().to_string(),
    );
    let mut args = claude_launch_args(request)?;
    args.extend([
        "--settings".to_string(),
        native.settings_file.display().to_string(),
    ]);
    let launch = ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::External,
        process_label: "claude:stream-json".to_string(),
        pty_target: None,
        pty_program: Some(executable.display().to_string()),
        pty_args: args,
        pty_env,
        pty_env_remove: claude_provider_env_remove(Some(request)),
        working_directory: request.working_directory.clone(),
        structured_endpoint: Some(CLAUDE_STRUCTURED_ENDPOINT.to_string()),
    };
    native.persist_for_launch();
    Ok(launch)
}

/// Prepares the selected profile's Claude state while the launch environment
/// (including a Project-bound HOME) is still in the request, before secrets are
/// separated from it and its metadata is persisted: onboarding for Chariox-run
/// and vaulted launches, and trust for the workspace Chariox chose for the
/// agent, so Claude never asks a person about a folder they already picked.
///
/// Returns the folder this call newly trusted, for the Room to announce.
pub fn prepare_claude_launch_state(
    request: &LaunchProviderRequest,
    chosen_workspace: &Path,
) -> Result<Option<PathBuf>, DaemonError> {
    if crate::provider::canonical_provider_family(&request.provider) != Some("claude") {
        return Ok(None);
    }
    let headless = request.provider == CLAUDE_HEADLESS_PROVIDER_ID;
    let vaulted_native = !request.client_interface.is_chariox()
        && request
            .provider_credential_env
            .iter()
            .any(|(name, token)| name == "CLAUDE_CODE_OAUTH_TOKEN" && !token.trim().is_empty());
    // A visitor's agent runs in its own place, which nobody chose and Claude need not trust.
    let visitor = super::visitor_place::shared_folder(&request.provider_config_overrides).is_some();
    let trusted_workspace = if visitor {
        None
    } else {
        project_trust::workspace_to_trust(request, chosen_workspace)?
    };
    let update = ClaudeStateUpdate {
        onboarding: headless || vaulted_native || visitor,
        trusted_workspace: trusted_workspace.as_deref(),
    };
    let change = update_claude_state(Some(request), &update)?;
    Ok(trusted_workspace.filter(|_| change.trusted))
}

#[cfg(test)]
fn ensure_claude_headless_onboarding_state(
    request: Option<&LaunchProviderRequest>,
) -> Result<(), DaemonError> {
    update_claude_state(request, &ClaudeStateUpdate::onboarding_only()).map(|_| ())
}

fn update_claude_state(
    request: Option<&LaunchProviderRequest>,
    update: &ClaudeStateUpdate,
) -> Result<StateChange, DaemonError> {
    if update.is_empty() {
        return Ok(StateChange::default());
    }
    let state_path = state_path::for_launch(request)?;
    state_file::update(&state_path, update).map_err(|error| match error {
        DaemonError::LocalTransport {
            operation,
            mut message,
        } => {
            if let Some(request) = request {
                // HOME may be a private launch binding. Keep its value out of errors.
                for (name, value) in request.provider_credential_env.iter() {
                    if name == "HOME" && !value.is_empty() {
                        message = message.replace(value, "[redacted]");
                    }
                }
            }
            DaemonError::LocalTransport { operation, message }
        }
        other => other,
    })
}

#[cfg(test)]
pub fn ensure_claude_headless_onboarding_state_at(state_path: &Path) -> Result<(), DaemonError> {
    state_file::update(state_path, &ClaudeStateUpdate::onboarding_only()).map(|_| ())
}

fn claude_provider_env_remove(request: Option<&LaunchProviderRequest>) -> Vec<String> {
    let mut names = request
        .map(|request| request.provider_env_remove.clone())
        .unwrap_or_default();
    for name in crate::account_profile::provider_auth_env_vars("claude") {
        if !names.iter().any(|existing| existing == name) {
            names.push((*name).to_string());
        }
    }
    names
}

fn claude_process_env(request: &LaunchProviderRequest) -> BTreeMap<String, String> {
    let mut env = BTreeMap::from([
        (CLAUDE_DISABLE_AUTOUPDATER_ENV.to_string(), "1".to_string()),
        (
            CLAUDE_MCP_STARTUP_TIMEOUT_ENV.to_string(),
            CLAUDE_MCP_STARTUP_TIMEOUT.as_millis().to_string(),
        ),
    ]);
    env.extend(request.provider_account_env.clone());
    request
        .provider_cli_env
        .apply_to_process_env(&mut env, request.working_directory.as_deref());
    apply_claude_root_yolo_environment(&mut env, request.permission_level.unwrap_or_default());
    if let Some(tokens) = request
        .provider_config_overrides
        .get(super::launch_contract::MAX_CONTEXT_TOKENS_OVERRIDE)
        .and_then(serde_json::Value::as_u64)
    {
        // Claude Code reads a plain token count; the variable beats its settings.
        env.insert(
            "CLAUDE_CODE_AUTO_COMPACT_WINDOW".to_string(),
            tokens.to_string(),
        );
    }
    env
}

pub fn apply_claude_root_yolo_environment(
    env: &mut BTreeMap<String, String>,
    permission_level: AgentPermissionLevel,
) {
    #[cfg(unix)]
    let kernel_is_root = unsafe { libc::geteuid() } == 0;
    #[cfg(not(unix))]
    let kernel_is_root = false;
    apply_claude_root_yolo_environment_for_user(env, permission_level, kernel_is_root);
}

fn apply_claude_root_yolo_environment_for_user(
    env: &mut BTreeMap<String, String>,
    permission_level: AgentPermissionLevel,
    kernel_is_root: bool,
) {
    if !kernel_is_root {
        return;
    }
    // Claude's undocumented marker permits bypass mode as root. Scope it to
    // this process, and remove it when an existing run leaves YOLO.
    if permission_level.is_yolo() {
        env.insert("IS_SANDBOX".to_string(), "1".to_string());
    } else {
        env.remove("IS_SANDBOX");
    }
}

fn resolve_candidate(candidate: PathBuf, treat_as_literal_path: bool) -> Option<PathBuf> {
    if treat_as_literal_path || candidate.components().count() > 1 {
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
        return resolve_native_claude_binary_from_stub(&candidate);
    }

    if is_executable_file(&candidate) {
        return Some(candidate);
    }

    let path_var = env::var_os("PATH")?;
    for directory in env::split_paths(&path_var) {
        let path = directory.join(&candidate);
        if is_executable_file(&path) {
            return Some(path);
        }
        if let Some(native) = resolve_native_claude_binary_from_stub(&path) {
            return Some(native);
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .map(|metadata| metadata.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn resolve_native_claude_binary_from_stub(candidate: &Path) -> Option<PathBuf> {
    let canonical = fs::canonicalize(candidate).ok()?;
    let file_name = canonical.file_name().and_then(|name| name.to_str())?;
    if file_name != "claude" && file_name != "claude.exe" {
        return None;
    }
    let bin_dir = canonical.parent()?;
    if bin_dir.file_name().and_then(|name| name.to_str()) != Some("bin") {
        return None;
    }
    let package_root = bin_dir.parent()?;
    let platform_package = claude_native_platform_package()?;
    let native = package_root
        .join("node_modules")
        .join("@anthropic-ai")
        .join(platform_package)
        .join("claude");
    is_executable_file(&native).then_some(native)
}

fn claude_native_platform_package() -> Option<&'static str> {
    match (env::consts::OS, env::consts::ARCH) {
        ("macos", "aarch64") => Some("claude-code-darwin-arm64"),
        ("macos", "x86_64") => Some("claude-code-darwin-x64"),
        ("linux", "aarch64") => Some("claude-code-linux-arm64"),
        ("linux", "x86_64") => Some("claude-code-linux-x64"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    use crate::mcp::CharioxMcpServerConfig;
    use crate::provider::{
        AgentEndpointMode, AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest,
        ProviderClientInterface, RuntimeMcpBinding,
    };

    use super::{
        claude_provider_catalog, ensure_claude_headless_onboarding_state,
        ensure_claude_headless_onboarding_state_at, plan_claude_launch, resolve_claude_executable,
        CLAUDE_MCP_CONFIG_PLACEHOLDER,
    };

    fn env_guard() -> crate::env_lock::EnvGuard {
        crate::env_lock::lock()
    }

    #[test]
    fn root_yolo_environment_is_scoped_to_root_and_yolo() {
        for kernel_is_root in [false, true] {
            for permission in [AgentPermissionLevel::Required, AgentPermissionLevel::Yolo] {
                let mut env = std::collections::BTreeMap::from([("OTHER".into(), "kept".into())]);
                super::apply_claude_root_yolo_environment_for_user(
                    &mut env,
                    permission,
                    kernel_is_root,
                );
                assert_eq!(
                    env.get("IS_SANDBOX").map(String::as_str),
                    (kernel_is_root && permission.is_yolo()).then_some("1"),
                );
                assert_eq!(env.get("OTHER").map(String::as_str), Some("kept"));
            }
        }
    }

    fn write_executable_fixture(path: &std::path::Path, contents: &str) {
        fs::write(path, contents).expect("fixture should exist");
        #[cfg(unix)]
        {
            let mut permissions = fs::metadata(path)
                .expect("fixture metadata should exist")
                .permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(path, permissions).expect("fixture should be executable");
        }
    }

    #[test]
    fn resolves_native_binary_when_path_shim_is_non_executable_stub() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        let root = std::env::temp_dir().join(format!(
            "chariox-claude-stub-resolve-test-{}",
            std::process::id()
        ));
        let bin_dir = root.join("bin");
        let native_dir = root
            .join("node_modules")
            .join("@anthropic-ai")
            .join(super::claude_native_platform_package().unwrap_or("unsupported"));
        let shim = bin_dir.join("claude.exe");
        let command = root.join("claude");
        let native = native_dir.join("claude");
        fs::create_dir_all(&bin_dir).expect("bin dir should exist");
        fs::create_dir_all(&native_dir).expect("native dir should exist");
        fs::write(&shim, "echo native binary not installed\n").expect("shim should exist");
        write_executable_fixture(&native, "#!/bin/sh\nexit 0\n");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&shim, &command).expect("command shim should link");
        }
        #[cfg(not(unix))]
        {
            fs::copy(&shim, &command).expect("command shim should exist");
        }
        let previous_path = std::env::var_os("PATH");
        std::env::set_var("PATH", &root);

        let resolved = resolve_claude_executable().expect("native binary should resolve");
        let expected = fs::canonicalize(&native).expect("native should canonicalize");

        if let Some(previous_path) = previous_path {
            std::env::set_var("PATH", previous_path);
        } else {
            std::env::remove_var("PATH");
        }
        let _ = fs::remove_dir_all(&root);
        assert_eq!(resolved, expected);
    }

    #[test]
    fn catalog_reads_additional_claude_model_options_cache() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-claude-config-models-{}.json",
            std::process::id()
        ));
        fs::write(
            &path,
            serde_json::json!({
                "additionalModelOptionsCache": [
                    { "model": "claude-sonnet-4-8", "displayName": "Claude Sonnet 4.8" },
                    "claude-opus-4-8",
                    { "model": "not-a-claude-model", "displayName": "Ignored" }
                ],
                "additionalModelCostsCache": {
                    "claude-haiku-4-5": {}
                }
            })
            .to_string(),
        )
        .expect("fixture should exist");
        std::env::set_var("CHARIOX_CLAUDE_CONFIG", &path);

        let catalog = claude_provider_catalog();

        std::env::remove_var("CHARIOX_CLAUDE_CONFIG");
        let _ = fs::remove_file(&path);

        assert_eq!(
            catalog
                .all
                .iter()
                .map(|provider| provider.id.as_str())
                .collect::<Vec<_>>(),
            vec!["claude-headless", "claude-p"]
        );
        assert_eq!(
            catalog.default.get("claude-headless").map(String::as_str),
            Some("claude-sonnet-5-5")
        );
        assert_eq!(
            catalog.default.get("claude-p").map(String::as_str),
            Some("claude-sonnet-5-5")
        );
        let models = &catalog.all[0].models;
        assert!(!models.contains_key("haiku"));
        assert!(!models.contains_key("sonnet"));
        assert!(!models.contains_key("opus"));
        assert!(models.contains_key("claude-sonnet-4-6"));
        assert_eq!(
            models
                .get("claude-sonnet-4-8")
                .map(|model| model.name.as_str()),
            Some("Sonnet 4.8")
        );
        assert!(models.contains_key("claude-opus-4-8"));
        assert!(models.contains_key("claude-haiku-4-5"));
        assert!(!models.contains_key("not-a-claude-model"));
    }

    #[test]
    fn an_agents_max_context_becomes_claudes_compact_window() {
        let request = |tokens| {
            LaunchProviderRequest::new("session-1", "claude", "claude", "default", "sonnet")
                .with_max_context_tokens(tokens)
        };
        assert_eq!(
            super::claude_process_env(&request(Some(200_000)))
                .get("CLAUDE_CODE_AUTO_COMPACT_WINDOW")
                .map(String::as_str),
            Some("200000")
        );
        assert!(
            !super::claude_process_env(&request(None))
                .contains_key("CLAUDE_CODE_AUTO_COMPACT_WINDOW"),
            "without a max context the provider's own default applies"
        );
    }

    #[test]
    fn an_agents_max_context_becomes_codexs_auto_compact_limit() {
        let request =
            LaunchProviderRequest::new("session-1", "codex", "codex", "default", "gpt-5.4")
                .with_max_context_tokens(Some(150_000));
        assert_eq!(
            request.provider_config_overrides["model_auto_compact_token_limit"],
            serde_json::json!(150_000)
        );
        let none = LaunchProviderRequest::new("session-1", "codex", "codex", "default", "gpt-5.4")
            .with_max_context_tokens(None);
        assert!(!none
            .provider_config_overrides
            .contains_key("model_auto_compact_token_limit"));
    }

    #[test]
    fn plans_structured_stdio_launch_with_permission_mapping() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-claude-resolve-test-{}-launch",
            std::process::id()
        ));
        write_executable_fixture(&path, "#!/bin/sh\nsleep 60\n");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &path);
        std::env::set_var("ANTHROPIC_API_KEY", "not-used-by-chariox");
        std::env::set_var("CLAUDE_CONFIG_DIR", "");

        let request = LaunchProviderRequest::new(
            "session-1",
            "claude",
            "claude",
            "default",
            "claude/claude-sonnet-4-6",
        )
        .with_variant(Some("high".to_string()))
        .with_execution_mode(AgentExecutionMode::Plan)
        .with_permission_level(AgentPermissionLevel::Yolo);
        let launch = plan_claude_launch(Some(&request)).expect("launch should resolve");

        #[cfg(unix)]
        assert_eq!(
            launch.pty_env.get("IS_SANDBOX").map(String::as_str),
            (unsafe { libc::geteuid() } == 0).then_some("1"),
            "root Claude YOLO launches must pass the compatibility environment"
        );

        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        std::env::remove_var("ANTHROPIC_API_KEY");
        std::env::remove_var("CLAUDE_CONFIG_DIR");
        let _ = fs::remove_file(&path);

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::External);
        assert_eq!(
            launch.structured_endpoint.as_deref(),
            Some("stdio://claude")
        );
        assert!(launch
            .pty_args
            .windows(2)
            .any(|pair| pair == ["--model", "claude-sonnet-4-6"]));
        assert!(launch
            .pty_args
            .windows(2)
            .any(|pair| pair == ["--effort", "high"]));
        assert!(launch
            .pty_args
            .windows(2)
            .any(|pair| pair == ["--permission-mode", "plan"]));
        assert!(launch
            .pty_env_remove
            .iter()
            .any(|name| name == "ANTHROPIC_API_KEY"));
        assert!(launch
            .pty_env_remove
            .iter()
            .any(|name| name == "CLAUDE_CONFIG_DIR"));
        assert_eq!(
            launch
                .pty_env
                .get("DISABLE_AUTOUPDATER")
                .map(String::as_str),
            Some("1")
        );
    }

    #[test]
    fn plans_claude_print_mode_with_structured_stdio() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-claude-resolve-test-{}-print-mode",
            std::process::id()
        ));
        write_executable_fixture(&path, "#!/bin/sh\nsleep 60\n");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &path);

        let request = LaunchProviderRequest::new(
            "session-1",
            "claude",
            "claude-p",
            "default",
            "claude-p/claude-sonnet-4-6",
        );
        let launch = plan_claude_launch(Some(&request)).expect("launch should resolve");

        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        let _ = fs::remove_file(&path);

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::External);
        assert_eq!(
            launch.structured_endpoint.as_deref(),
            Some("stdio://claude")
        );
        assert_eq!(launch.pty_args.first().map(String::as_str), Some("-p"));
        assert_eq!(
            launch
                .pty_env
                .get("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE")
                .map(String::as_str),
            Some("dispatched")
        );
        assert_eq!(
            launch
                .pty_env
                .get("DISABLE_AUTOUPDATER")
                .map(String::as_str),
            Some("1")
        );
        assert!(launch
            .pty_args
            .windows(2)
            .any(|pair| pair == ["--model", "claude-sonnet-4-6"]));
    }

    /// The launch records onboarding and trust for the agent's own folder only.
    fn assert_onboarded_and_trusted(state_path: &Path, workspace: &Path) {
        let state: serde_json::Value =
            serde_json::from_slice(&fs::read(state_path).expect("state should exist")).unwrap();
        assert_eq!(
            state,
            serde_json::json!({
                "hasCompletedOnboarding": true,
                "projects": {
                    workspace.canonicalize().unwrap().to_str().unwrap():
                        {"hasTrustDialogAccepted": true}
                }
            })
        );
    }

    #[test]
    fn plans_claude_headless_mode_without_print_stream_json() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let root = std::env::temp_dir().join(format!(
            "chariox-claude-resolve-test-{}-headless-mode",
            std::process::id()
        ));
        let path = root.join("claude");
        let config_dir = root.join("config");
        fs::create_dir_all(&config_dir).expect("config dir should exist");
        write_executable_fixture(&path, "#!/bin/sh\nsleep 60\n");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &path);
        let previous_config_dir = std::env::var_os("CLAUDE_CONFIG_DIR");
        std::env::set_var("CLAUDE_CONFIG_DIR", &config_dir);

        let request = LaunchProviderRequest::new(
            "session-1",
            "claude",
            "claude-headless",
            "default",
            "claude-headless/claude-sonnet-4-6",
        )
        .with_working_directory(root.clone());
        super::prepare_claude_launch_state(&request, &root).expect("state should initialize");
        let launch = plan_claude_launch(Some(&request)).expect("launch should resolve");

        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        if let Some(previous_config_dir) = previous_config_dir {
            std::env::set_var("CLAUDE_CONFIG_DIR", previous_config_dir);
        } else {
            std::env::remove_var("CLAUDE_CONFIG_DIR");
        }

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::Managed);
        assert_eq!(launch.process_label, "claude:headless");
        assert_eq!(launch.structured_endpoint, None);
        assert!(!launch
            .pty_env
            .contains_key("CHARIOX_CLAUDE_PROMPT_CONTEXT_SOURCE"));
        assert!(!launch.pty_args.iter().any(|arg| arg == "-p"));
        assert!(!launch.pty_args.iter().any(|arg| arg == "stream-json"));
        assert!(launch
            .pty_args
            .windows(2)
            .any(|pair| pair == ["--model", "claude-sonnet-4-6"]));
        assert!(launch.pty_env.contains_key("CHARIOX_CLAUDE_SETTINGS_FILE"));
        assert_eq!(
            launch
                .pty_env
                .get("DISABLE_AUTOUPDATER")
                .map(String::as_str),
            Some("1")
        );
        let state_path = config_dir.join(".claude.json");
        assert_onboarded_and_trusted(&state_path, &root);
        #[cfg(unix)]
        assert_eq!(
            fs::metadata(&state_path)
                .expect("headless state metadata should exist")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn selected_claude_profile_removes_ambient_cloud_provider_selectors() {
        let removed = super::claude_provider_env_remove(None);
        for name in [
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDE_CODE_USE_VERTEX",
            "CLAUDE_CODE_USE_FOUNDRY",
        ] {
            assert!(
                removed.iter().any(|value| value == name),
                "{name} must be removed"
            );
        }
    }

    #[test]
    fn plans_claude_headless_onboarding_in_the_selected_account_profile() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let root = std::env::temp_dir().join(format!(
            "chariox-claude-selected-profile-onboarding-{}",
            std::process::id()
        ));
        let executable = root.join("claude");
        let ambient_config_dir = root.join("ambient");
        let selected_config_dir = root.join("selected");
        fs::create_dir_all(&ambient_config_dir).expect("ambient config dir should exist");
        fs::create_dir_all(&selected_config_dir).expect("selected config dir should exist");
        write_executable_fixture(&executable, "#!/bin/sh\nsleep 60\n");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &executable);
        let previous_config_dir = std::env::var_os("CLAUDE_CONFIG_DIR");
        std::env::set_var("CLAUDE_CONFIG_DIR", &ambient_config_dir);

        let request = LaunchProviderRequest::new(
            "session-1",
            "claude",
            "claude-headless",
            "selected",
            "claude-headless/claude-opus-4-8",
        )
        .with_provider_account_env(std::collections::BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".to_string(),
            selected_config_dir.display().to_string(),
        )]))
        .with_working_directory(root.clone());
        super::prepare_claude_launch_state(&request, &root).expect("state should initialize");
        let launch = plan_claude_launch(Some(&request)).expect("launch should resolve");

        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        if let Some(previous_config_dir) = previous_config_dir {
            std::env::set_var("CLAUDE_CONFIG_DIR", previous_config_dir);
        } else {
            std::env::remove_var("CLAUDE_CONFIG_DIR");
        }

        assert_eq!(
            launch.pty_env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some(selected_config_dir.to_string_lossy().as_ref())
        );
        assert_onboarded_and_trusted(&selected_config_dir.join(".claude.json"), &root);
        assert!(
            !ambient_config_dir.join(".claude.json").exists(),
            "launch must not initialize the ambient profile"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn mp08_mp10_vaulted_native_claude_skips_login_onboarding_in_selected_profile() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let root = std::env::temp_dir().join(format!(
            "chariox-claude-vault-native-onboarding-{}",
            std::process::id()
        ));
        let executable = root.join("claude");
        let ambient_config_dir = root.join("ambient");
        let selected_config_dir = root.join("selected");
        fs::create_dir_all(&ambient_config_dir).expect("ambient config dir should exist");
        fs::create_dir_all(&selected_config_dir).expect("selected config dir should exist");
        write_executable_fixture(&executable, "#!/bin/sh\nsleep 60\n");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &executable);
        let previous_config_dir = std::env::var_os("CLAUDE_CONFIG_DIR");
        std::env::set_var("CLAUDE_CONFIG_DIR", &ambient_config_dir);

        let request = LaunchProviderRequest::new(
            "session-1",
            "claude",
            "claude",
            "selected",
            "claude-headless/claude-opus-4-8",
        )
        .with_provider_account_env(std::collections::BTreeMap::from([(
            "CLAUDE_CONFIG_DIR".to_string(),
            selected_config_dir.display().to_string(),
        )]));
        let mut credentials = crate::provider::ProviderCredentialEnvironment::default();
        credentials.insert(
            "CLAUDE_CODE_OAUTH_TOKEN",
            zeroize::Zeroizing::new("synthetic-setup-token".to_string()),
        );
        let request = request
            .with_client_interface(crate::provider::ProviderClientInterface::NativeTui)
            .with_provider_credential_env(credentials)
            .with_working_directory(root.clone());
        super::prepare_claude_launch_state(&request, &root)
            .expect("selected account should initialize");
        let mut request = request;
        let _credentials = std::mem::take(&mut request.provider_credential_env);
        let launch = plan_claude_launch(Some(&request)).expect("launch should resolve");

        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        if let Some(previous_config_dir) = previous_config_dir {
            std::env::set_var("CLAUDE_CONFIG_DIR", previous_config_dir);
        } else {
            std::env::remove_var("CLAUDE_CONFIG_DIR");
        }

        assert_eq!(
            launch.pty_env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some(selected_config_dir.to_string_lossy().as_ref())
        );
        assert_onboarded_and_trusted(&selected_config_dir.join(".claude.json"), &root);
        assert!(
            !ambient_config_dir.join(".claude.json").exists(),
            "launch must not initialize the ambient profile"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn completes_existing_claude_headless_state_without_dropping_fields() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let root = std::env::temp_dir().join(format!(
            "chariox-claude-existing-headless-state-{}",
            std::process::id()
        ));
        let config_dir = root.join("config");
        let state_path = config_dir.join(".claude.json");
        fs::create_dir_all(&config_dir).expect("config dir should exist");
        fs::write(&state_path, "{\"existing\":true}\n").expect("existing state should write");
        let previous_config_dir = std::env::var_os("CLAUDE_CONFIG_DIR");
        std::env::set_var("CLAUDE_CONFIG_DIR", &config_dir);

        ensure_claude_headless_onboarding_state(None).expect("existing state should be accepted");

        if let Some(previous_config_dir) = previous_config_dir {
            std::env::set_var("CLAUDE_CONFIG_DIR", previous_config_dir);
        } else {
            std::env::remove_var("CLAUDE_CONFIG_DIR");
        }
        let state: serde_json::Value = serde_json::from_slice(
            &fs::read(&state_path).expect("completed state should remain readable"),
        )
        .expect("completed state should remain JSON");
        assert_eq!(state["existing"], true);
        assert_eq!(state["hasCompletedOnboarding"], true);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn leaves_completed_claude_headless_state_byte_identical() {
        let root = std::env::temp_dir().join(format!(
            "chariox-claude-completed-headless-state-{}",
            std::process::id()
        ));
        let state_path = root.join(".claude.json");
        fs::create_dir_all(&root).expect("state directory should exist");
        let existing = b"{\"existing\":true,\"hasCompletedOnboarding\":true}\n";
        fs::write(&state_path, existing).expect("completed state should write");

        ensure_claude_headless_onboarding_state_at(&state_path)
            .expect("completed state should be accepted");

        assert_eq!(
            fs::read(&state_path).expect("completed state should remain"),
            existing
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_to_replace_invalid_claude_headless_state() {
        let root = std::env::temp_dir().join(format!(
            "chariox-claude-invalid-headless-state-{}",
            std::process::id()
        ));
        let state_path = root.join(".claude.json");
        fs::create_dir_all(&root).expect("state directory should exist");
        fs::write(&state_path, b"not JSON\n").expect("invalid state should write");

        let error = ensure_claude_headless_onboarding_state_at(&state_path)
            .expect_err("invalid state must be rejected");

        assert!(error.to_string().contains("invalid JSON"));
        assert_eq!(
            fs::read(&state_path).expect("invalid state should remain"),
            b"not JSON\n"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn completes_empty_claude_headless_state() {
        let root = std::env::temp_dir().join(format!(
            "chariox-claude-empty-headless-state-{}",
            std::process::id()
        ));
        let state_path = root.join(".claude.json");
        fs::create_dir_all(&root).expect("state directory should exist");
        fs::write(&state_path, b" \n").expect("empty state should write");

        ensure_claude_headless_onboarding_state_at(&state_path)
            .expect("empty state should be completed");

        let state: serde_json::Value = serde_json::from_slice(
            &fs::read(&state_path).expect("completed state should remain readable"),
        )
        .expect("completed state should remain JSON");
        assert_eq!(state["hasCompletedOnboarding"], true);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_to_follow_symlinked_claude_headless_state() {
        use std::os::unix::fs::symlink;

        let root = std::env::temp_dir().join(format!(
            "chariox-claude-symlinked-headless-state-{}",
            std::process::id()
        ));
        let target_path = root.join("target.json");
        let state_path = root.join(".claude.json");
        fs::create_dir_all(&root).expect("state directory should exist");
        fs::write(&target_path, b"{\"existing\":true}\n").expect("target state should write");
        symlink(&target_path, &state_path).expect("state symlink should write");

        let error = ensure_claude_headless_onboarding_state_at(&state_path)
            .expect_err("state symlink must be rejected");

        assert!(error.to_string().contains("not a regular file"));
        assert_eq!(
            fs::read(&target_path).expect("target state should remain"),
            b"{\"existing\":true}\n"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn maps_yolo_build_to_bypass_permissions() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-claude-resolve-test-{}-yolo",
            std::process::id()
        ));
        write_executable_fixture(&path, "#!/bin/sh\nsleep 60\n");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &path);

        let request = LaunchProviderRequest::new(
            "session-1",
            "claude",
            "claude",
            "default",
            "claude-sonnet-4-6",
        );
        let launch = plan_claude_launch(Some(&request)).expect("launch should resolve");

        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        let _ = fs::remove_file(&path);

        assert!(launch
            .pty_args
            .windows(2)
            .any(|pair| pair == ["--permission-mode", "bypassPermissions"]));
        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg == "--allow-dangerously-skip-permissions"));
    }

    #[test]
    fn injects_runtime_mcp_config_into_launch_args() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-claude-resolve-test-{}-mcp",
            std::process::id()
        ));
        write_executable_fixture(&path, "#!/bin/sh\nsleep 60\n");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &path);

        let request = LaunchProviderRequest::new(
            "session-1",
            "claude",
            "claude",
            "default",
            "claude-sonnet-4-6",
        )
        .with_runtime_mcp_binding(RuntimeMcpBinding::new(
            "http://127.0.0.1:43120/mcp",
            "token-123",
        ));
        let launch = plan_claude_launch(Some(&request)).expect("launch should resolve");

        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        let _ = fs::remove_file(&path);

        let config_arg = launch
            .pty_args
            .windows(2)
            .find_map(|pair| (pair[0] == "--mcp-config").then(|| pair[1].as_str()))
            .expect("mcp config should be passed");
        assert_eq!(config_arg, CLAUDE_MCP_CONFIG_PLACEHOLDER);
        assert!(launch
            .pty_args
            .iter()
            .all(|arg| !arg.contains("token-123") && !arg.contains("mcpServers")));
        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg == "--strict-mcp-config"));
        assert!(
            !launch.pty_args.iter().any(|arg| arg == "--disallowedTools"),
            "Claude Code's own tool search loads the on-demand runtime tools"
        );
    }

    #[test]
    fn metaagent_launch_disables_claude_builtin_tools_but_keeps_runtime_mcp() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-claude-resolve-test-{}-meta-tools",
            std::process::id()
        ));
        write_executable_fixture(&path, "#!/bin/sh\nsleep 60\n");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &path);

        let request =
            LaunchProviderRequest::new("session-1", "claude", "claude-p", "default", "haiku")
                .with_runtime_mcp_binding(RuntimeMcpBinding::new(
                    "http://127.0.0.1:43120/mcp",
                    "token-123",
                ))
                .with_provider_config_override(
                    "chariox.metaagent_tools_only",
                    serde_json::json!(true),
                );
        let launch = plan_claude_launch(Some(&request)).expect("launch should resolve");

        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        let _ = fs::remove_file(&path);

        assert!(launch
            .pty_args
            .windows(2)
            .any(|pair| pair == ["--tools", ""]));
        assert!(launch.pty_args.iter().any(|arg| arg == "--mcp-config"));
    }

    #[test]
    fn injects_mcp_config_into_native_tui_launch_args() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-claude-resolve-test-{}-native-mcp",
            std::process::id()
        ));
        write_executable_fixture(&path, "#!/bin/sh\nsleep 60\n");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &path);

        let request = LaunchProviderRequest::new(
            "session-1",
            "claude",
            "claude",
            "default",
            "claude-sonnet-4-6",
        )
        .with_client_interface(ProviderClientInterface::NativeTui)
        .with_runtime_mcp_binding(RuntimeMcpBinding::new(
            "http://127.0.0.1:43120/mcp",
            "token-123",
        ))
        .with_mcp_servers(vec![CharioxMcpServerConfig::stdio(
            "browser",
            "npx",
            vec!["@playwright/mcp@latest".to_string()],
        )]);
        let launch = plan_claude_launch(Some(&request)).expect("launch should resolve");

        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        let _ = fs::remove_file(&path);

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::Managed);
        assert_eq!(
            launch
                .pty_env
                .get("DISABLE_AUTOUPDATER")
                .map(String::as_str),
            Some("1")
        );
        let config_arg = launch
            .pty_args
            .windows(2)
            .find_map(|pair| (pair[0] == "--mcp-config").then(|| pair[1].as_str()))
            .expect("mcp config should be passed");
        let config_path = std::path::PathBuf::from(config_arg);
        let config_root = config_path
            .parent()
            .expect("config should have a root")
            .to_path_buf();
        assert!(config_path.is_file());
        assert!(launch
            .pty_args
            .iter()
            .all(|arg| !arg.contains("token-123") && !arg.contains("mcpServers")));
        #[cfg(unix)]
        assert_eq!(
            std::fs::metadata(&config_path)
                .expect("config metadata should exist")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let config: serde_json::Value = serde_json::from_slice(
            &std::fs::read(&config_path).expect("config should be readable by the kernel"),
        )
        .expect("config should be JSON");
        assert_eq!(
            config.pointer("/mcpServers/chariox/url"),
            Some(&serde_json::json!("http://127.0.0.1:43120/mcp"))
        );
        assert!(config.pointer("/mcpServers/browser").is_some());
        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg == "--strict-mcp-config"));
        assert!(launch
            .pty_args
            .windows(2)
            .any(|pair| pair == ["--allowedTools", "mcp__chariox__*"]));
        std::fs::remove_dir_all(config_root).expect("test config root should clean up");
    }

    #[test]
    fn per_room_cli_env_overrides_kernel_default_and_fails_fast_when_missing() {
        let _guard = env_guard();
        let root = crate::test_support::TestTempDir::new("claude-room-cli-pin");
        let dir_default = root.path().join("default");
        let dir_v1 = root.path().join("v1");
        let dir_v2 = root.path().join("v2");
        let dir_empty = root.path().join("empty");
        for dir in [&dir_default, &dir_v1, &dir_v2, &dir_empty] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let make_exec = |path: &Path| {
            std::fs::write(path, "#!/bin/sh\nexit 0\n").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        };
        let bin_default = dir_default.join("claude");
        let bin_v1 = dir_v1.join("claude");
        let bin_v2 = dir_v2.join("claude");
        make_exec(&bin_default);
        make_exec(&bin_v1);
        make_exec(&bin_v2);

        let previous = std::env::var_os("CHARIOX_CLAUDE_BIN");
        std::env::set_var("CHARIOX_CLAUDE_BIN", &bin_default);

        let make_request = |vars: &[(&str, &str)]| {
            let mut req = LaunchProviderRequest::new(
                "session-1",
                "claude",
                "claude",
                "default",
                "claude-sonnet-4-6",
            )
            .with_working_directory(root.path().to_path_buf());
            req.provider_cli_env = crate::provider::ProviderCliEnvironment::from_variables(
                &vars
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect::<Vec<_>>(),
            );
            req
        };

        // 1. Room PATH wins over kernel CHARIOX_CLAUDE_BIN when `claude` exists in Room PATH.
        let path_v1 = format!("{}:$PATH", dir_v1.display());
        let req_path = make_request(&[("PATH", &path_v1)]);
        let launch_path = super::plan_claude_launch_unlocked(Some(&req_path)).unwrap();
        assert_eq!(
            launch_path.pty_program.as_deref(),
            Some(bin_v1.to_string_lossy().as_ref())
        );
        assert!(launch_path
            .pty_env
            .get("PATH")
            .is_some_and(|p| std::env::split_paths(p).next() == Some(dir_v1.clone())));

        // 2. Explicit Room CHARIOX_CLAUDE_BIN beats Room PATH.
        let req_bin = make_request(&[
            ("PATH", &path_v1),
            ("CHARIOX_CLAUDE_BIN", &bin_v2.display().to_string()),
        ]);
        let launch_bin = super::plan_claude_launch_unlocked(Some(&req_bin)).unwrap();
        assert_eq!(
            launch_bin.pty_program.as_deref(),
            Some(bin_v2.to_string_lossy().as_ref())
        );
        assert_eq!(
            launch_bin
                .pty_env
                .get("CHARIOX_CLAUDE_BIN")
                .map(String::as_str),
            Some(bin_v2.to_string_lossy().as_ref())
        );

        // 3. Room PATH without `claude` falls back to kernel CHARIOX_CLAUDE_BIN while keeping PATH.
        let req_other_path = make_request(&[("PATH", &dir_empty.display().to_string())]);
        let launch_fallback = super::plan_claude_launch_unlocked(Some(&req_other_path)).unwrap();
        assert_eq!(
            launch_fallback.pty_program.as_deref(),
            Some(bin_default.to_string_lossy().as_ref())
        );
        assert!(launch_fallback
            .pty_env
            .get("PATH")
            .is_some_and(|p| std::env::split_paths(p).next() == Some(dir_empty.clone())));

        // 4. Explicit missing Room CHARIOX_CLAUDE_BIN fails fast without falling back to default.
        let missing = root.path().join("does-not-exist/claude");
        let req_missing = make_request(&[("CHARIOX_CLAUDE_BIN", &missing.display().to_string())]);
        let err = super::plan_claude_launch_unlocked(Some(&req_missing)).unwrap_err();
        assert!(matches!(
            err,
            crate::error::DaemonError::ProviderExecutableNotFound { .. }
        ));

        // 5. Room-relative PATH and CHARIOX_CLAUDE_BIN resolve against working_directory, not kernel cwd.
        let room_checkout = root.path().join("room-checkout");
        let rel_path_dir = room_checkout.join("node_modules/.bin");
        let rel_tools_dir = room_checkout.join("tools");
        std::fs::create_dir_all(&rel_path_dir).unwrap();
        std::fs::create_dir_all(&rel_tools_dir).unwrap();
        let rel_path_bin = rel_path_dir.join("claude");
        let rel_tools_bin = rel_tools_dir.join("claude");
        make_exec(&rel_path_bin);
        make_exec(&rel_tools_bin);
        assert_ne!(std::env::current_dir().unwrap(), room_checkout);

        let mut req_rel_path = LaunchProviderRequest::new(
            "session-rel-path",
            "claude",
            "claude",
            "default",
            "claude-sonnet-4-6",
        )
        .with_working_directory(room_checkout.clone());
        req_rel_path.provider_cli_env =
            crate::provider::ProviderCliEnvironment::from_variables(&[(
                "PATH".into(),
                "./node_modules/.bin:$PATH".into(),
            )]);
        let launch_rel_path = super::plan_claude_launch_unlocked(Some(&req_rel_path)).unwrap();
        assert_eq!(
            launch_rel_path.pty_program.as_deref(),
            Some(rel_path_bin.to_string_lossy().as_ref())
        );
        assert_eq!(
            launch_rel_path
                .pty_env
                .get("PATH")
                .and_then(|p| std::env::split_paths(p).next()),
            Some(rel_path_dir.clone())
        );

        let mut req_rel_bin = LaunchProviderRequest::new(
            "session-rel-bin",
            "claude",
            "claude",
            "default",
            "claude-sonnet-4-6",
        )
        .with_working_directory(room_checkout.clone());
        req_rel_bin.provider_cli_env =
            crate::provider::ProviderCliEnvironment::from_variables(&[(
                "CHARIOX_CLAUDE_BIN".into(),
                "./tools/claude".into(),
            )]);
        let launch_rel_bin = super::plan_claude_launch_unlocked(Some(&req_rel_bin)).unwrap();
        assert_eq!(
            launch_rel_bin.pty_program.as_deref(),
            Some(rel_tools_bin.to_string_lossy().as_ref())
        );
        assert_eq!(
            launch_rel_bin
                .pty_env
                .get("CHARIOX_CLAUDE_BIN")
                .map(String::as_str),
            Some(rel_tools_bin.to_string_lossy().as_ref())
        );

        match previous {
            Some(val) => std::env::set_var("CHARIOX_CLAUDE_BIN", val),
            None => std::env::remove_var("CHARIOX_CLAUDE_BIN"),
        }
    }
}

#[cfg(all(test, unix))]
#[test]
fn mp11_claude_onboarding_fifo_is_rejected_without_waiting() {
    crate::test_support::assert_fifo_rejected(|path| {
        ensure_claude_headless_onboarding_state_at(&path).is_err()
    });
}

#[cfg(test)]
#[path = "claude/state_path_tests.rs"]
mod state_path_tests;
