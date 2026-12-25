use crate::runtime::bounded_process::BoundedCommandExt as _;
use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use crate::error::DaemonError;
use crate::provider::{AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult};

use self::mcp_config::runtime_mcp_config;
pub use self::ports::configured_session_capacity;
use self::ports::resolve_codex_launch_port;
use super::executable_resolution::ExecutableResolutionState;

mod catalog_endpoint;
mod mcp_config;
mod ports;

pub use catalog_endpoint::codex_catalog_endpoint;
pub use catalog_endpoint::{
    ensure_codex_account_endpoint, invalidate_codex_account_endpoint, retain_codex_account_login,
    shutdown_codex_account_endpoints,
};

const CODEX_ENV_OVERRIDE: &str = "CHARIOX_CODEX_BIN";
static CODEX_EXECUTABLE_RESOLUTION: ExecutableResolutionState =
    ExecutableResolutionState::new("codex");
const CODEX_BIND_HOST_OVERRIDE: &str = "CHARIOX_CODEX_BIND_HOST";
pub const CODEX_MCP_TOKEN_ENV: &str = "CHARIOX_MCP_TOKEN";
const CODEX_SESSION_ENV_VARS: &[&str] = &[
    "CODEX_THREAD_ID",
    "CODEX_TURN_METADATA_HEADER",
    "CODEX_TURN_STATE_HEADER",
    "CODEX_STARTING_DIFF",
    "CODEX_ESCALATE_SOCKET",
    "RUST_LOG",
    // This is macOS process bookkeeping, not provider configuration. Carrying
    // a parent's 0x2 value into a fresh Codex app-server breaks its auth HTTP
    // requests, even though the same request succeeds without the inherited flag.
    #[cfg(target_os = "macos")]
    "XPC_FLAGS",
];

pub fn resolve_codex_executable() -> Result<PathBuf, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    let _guard = crate::env_lock::lock();
    resolve_codex_executable_unlocked()
}

pub fn peek_codex_executable() -> Option<PathBuf> {
    #[cfg(any(test, feature = "test-support"))]
    let _guard = crate::env_lock::lock();
    peek_codex_executable_unlocked()
}

fn peek_codex_executable_unlocked() -> Option<PathBuf> {
    if let Some(path) = env::var_os(CODEX_ENV_OVERRIDE).map(PathBuf::from) {
        return resolve_candidate(path, true);
    }
    resolve_candidate(PathBuf::from("codex"), false).or_else(|| {
        super::executable_resolution::standard_install_candidates("codex")
            .into_iter()
            .find_map(|candidate| resolve_candidate(candidate, true))
    })
}

fn resolve_codex_executable_unlocked() -> Result<PathBuf, DaemonError> {
    if let Some(path) = env::var_os(CODEX_ENV_OVERRIDE).map(PathBuf::from) {
        return CODEX_EXECUTABLE_RESOLUTION
            .resolve(|| resolve_candidate(path.clone(), true))
            .ok_or_else(|| DaemonError::ProviderExecutableNotFound {
                adapter_key: "codex".to_string(),
                executable: env::var(CODEX_ENV_OVERRIDE).unwrap_or_else(|_| "codex".to_string()),
            });
    }

    CODEX_EXECUTABLE_RESOLUTION
        .resolve(|| {
            resolve_candidate(PathBuf::from("codex"), false).or_else(|| {
                super::executable_resolution::standard_install_candidates("codex")
                    .into_iter()
                    .find_map(|candidate| resolve_candidate(candidate, true))
            })
        })
        .ok_or_else(|| DaemonError::ProviderExecutableNotFound {
            adapter_key: "codex".to_string(),
            executable: "codex".to_string(),
        })
}

fn resolve_codex_in_dirs(dirs: &[PathBuf]) -> Option<PathBuf> {
    let candidate = PathBuf::from(format!("codex{}", env::consts::EXE_SUFFIX));
    dirs.iter()
        .map(|directory| directory.join(&candidate))
        .find(|path| is_executable_file(path))
}

fn resolve_codex_executable_for_launch(
    request: Option<&LaunchProviderRequest>,
) -> Result<PathBuf, DaemonError> {
    if let Some(request) = request {
        let base_dir = request.working_directory.as_deref();
        if let Some(override_path) = request
            .provider_cli_env
            .binary_override_path(CODEX_ENV_OVERRIDE, base_dir)
        {
            return resolve_candidate(override_path.clone(), true).ok_or_else(|| {
                DaemonError::ProviderExecutableNotFound {
                    adapter_key: "codex".to_string(),
                    executable: override_path.display().to_string(),
                }
            });
        }
        let (before_dirs, after_dirs) = request.provider_cli_env.path_search_dirs_for(base_dir);
        if let Some(found) = resolve_codex_in_dirs(&before_dirs) {
            return Ok(found);
        }
        return match resolve_codex_executable_unlocked() {
            Ok(found) => Ok(found),
            Err(error) => resolve_codex_in_dirs(&after_dirs).ok_or(error),
        };
    }
    resolve_codex_executable_unlocked()
}

pub fn plan_codex_launch(
    request: Option<&LaunchProviderRequest>,
) -> Result<ProviderLaunchResult, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    let _guard = crate::env_lock::lock();
    plan_codex_launch_unlocked(request)
}

fn plan_codex_launch_unlocked(
    request: Option<&LaunchProviderRequest>,
) -> Result<ProviderLaunchResult, DaemonError> {
    if let Some(endpoint) = request.and_then(|request| request.structured_endpoint.clone()) {
        let working_directory = request.and_then(|request| request.working_directory.clone());
        return Ok(ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "codex:native-app-server".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: codex_provider_env_remove(request),
            working_directory,
            structured_endpoint: Some(endpoint),
        });
    }

    let port = resolve_codex_launch_port(request.is_some())?;
    let endpoint = format!("ws://127.0.0.1:{port}");
    let listen_endpoint = format!("ws://{}:{port}", resolve_codex_bind_host());

    let executable = resolve_codex_executable_for_launch(request)?;
    let (config_args, mut env) = runtime_mcp_config(request)?;
    if let Some(request) = request {
        env.extend(request.provider_account_env.clone());
        request
            .provider_cli_env
            .apply_to_process_env(&mut env, request.working_directory.as_deref());
    }
    let working_directory = request.and_then(|request| request.working_directory.clone());
    Ok(ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::Managed,
        process_label: "codex:app-server".to_string(),
        pty_target: None,
        pty_program: Some(executable.display().to_string()),
        pty_args: {
            let mut args = vec!["app-server".to_string()];
            args.extend(config_args);
            args.extend(["--listen".to_string(), listen_endpoint]);
            args
        },
        pty_env: env,
        pty_env_remove: codex_provider_env_remove(request),
        working_directory,
        structured_endpoint: Some(endpoint),
    })
}

fn resolve_codex_bind_host() -> String {
    env::var(CODEX_BIND_HOST_OVERRIDE).unwrap_or_else(|_| "127.0.0.1".to_string())
}

fn codex_provider_env_remove(request: Option<&LaunchProviderRequest>) -> Vec<String> {
    let mut names = request
        .map(|request| request.provider_env_remove.clone())
        .unwrap_or_default();
    for name in CODEX_SESSION_ENV_VARS {
        if !names.iter().any(|existing| existing == name) {
            names.push((*name).to_string());
        }
    }
    names
}

pub fn logout_codex(provider_account_env: &BTreeMap<String, String>) -> Result<(), DaemonError> {
    let executable = resolve_codex_executable()?;
    let mut command = crate::provider::managed_isolated_utility_command(
        executable.display().to_string(),
        vec!["logout".to_string()],
        provider_account_env.clone(),
        None,
        "codex:logout",
    )?;
    for name in crate::account_profile::provider_auth_env_vars("codex") {
        command.env_remove(name);
    }
    let status = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .bounded_output()
        .map(|output| output.status)
        .map_err(|error| DaemonError::LocalTransport {
            operation: "logout_codex",
            message: format!("failed to start `codex logout`: {error}"),
        })?;
    if !status.success() {
        return Err(DaemonError::LocalTransport {
            operation: "logout_codex",
            message: format!("`codex logout` exited unsuccessfully: {status}"),
        });
    }
    Ok(())
}

fn resolve_candidate(candidate: PathBuf, treat_as_literal_path: bool) -> Option<PathBuf> {
    if treat_as_literal_path || candidate.components().count() > 1 {
        return candidate.exists().then_some(candidate);
    }

    if candidate.is_absolute() && candidate.exists() {
        return Some(candidate);
    }

    let path_var = env::var_os("PATH")?;
    env::split_paths(&path_var)
        .map(|directory| directory.join(&candidate))
        .find(|path| is_executable_file(path))
}

fn is_executable_file(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::fs;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use crate::mcp::CharioxMcpServerConfig;
    use crate::provider::{AgentEndpointMode, LaunchProviderRequest, RuntimeMcpBinding};

    use super::{logout_codex, plan_codex_launch};

    fn env_guard() -> crate::env_lock::EnvGuard {
        crate::env_lock::lock()
    }

    #[test]
    fn plans_codex_app_server_launch() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-codex-resolve-test-{}-serve",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_CODEX_BIN", &path);
        std::env::set_var("CHARIOX_CODEX_PORT", "43142");

        let launch = plan_codex_launch(None).expect("launch plan should resolve");

        std::env::remove_var("CHARIOX_CODEX_BIN");
        std::env::remove_var("CHARIOX_CODEX_PORT");
        let _ = fs::remove_file(&path);

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::Managed);
        assert_eq!(
            launch.pty_program.as_deref(),
            Some(path.to_string_lossy().as_ref())
        );
        assert_eq!(
            launch.pty_args,
            vec![
                "app-server".to_string(),
                "--listen".to_string(),
                "ws://127.0.0.1:43142".to_string(),
            ]
        );
        assert_eq!(
            launch.structured_endpoint.as_deref(),
            Some("ws://127.0.0.1:43142")
        );
    }

    #[test]
    fn plans_codex_launch_scrubs_inherited_session_env() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-codex-resolve-test-{}-env-remove",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_CODEX_BIN", &path);
        std::env::set_var("CHARIOX_CODEX_PORT", "43142");
        let request =
            LaunchProviderRequest::new("session-1", "codex", "codex", "default", "codex-mini")
                .with_provider_env_remove(vec!["OPENAI_API_KEY".to_string()]);

        let launch = plan_codex_launch(Some(&request)).expect("launch plan should resolve");

        std::env::remove_var("CHARIOX_CODEX_BIN");
        std::env::remove_var("CHARIOX_CODEX_PORT");
        let _ = fs::remove_file(&path);

        assert!(launch
            .pty_env_remove
            .iter()
            .any(|name| name == "OPENAI_API_KEY"));
        assert!(launch
            .pty_env_remove
            .iter()
            .any(|name| name == "CODEX_THREAD_ID"));
        assert!(launch
            .pty_env_remove
            .iter()
            .any(|name| name == "CODEX_TURN_METADATA_HEADER"));
        assert!(launch
            .pty_env_remove
            .iter()
            .any(|name| name == "CODEX_TURN_STATE_HEADER"));
        assert!(launch.pty_env_remove.iter().any(|name| name == "RUST_LOG"));
        #[cfg(target_os = "macos")]
        assert!(
            launch.pty_env_remove.iter().any(|name| name == "XPC_FLAGS"),
            "Codex must not inherit macOS XPC process flags that break account-service networking"
        );
    }

    #[test]
    fn plans_codex_catalog_launch_without_explicit_port_override() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-codex-resolve-test-{}-managed-catalog-port",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_CODEX_BIN", &path);
        std::env::remove_var("CHARIOX_CODEX_PORT");

        let launch = plan_codex_launch(None).expect("managed catalog port should resolve");

        std::env::remove_var("CHARIOX_CODEX_BIN");
        std::env::remove_var("CHARIOX_CODEX_PORT");
        let _ = fs::remove_file(&path);

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::Managed);
        assert!(launch
            .structured_endpoint
            .as_deref()
            .is_some_and(|endpoint| endpoint.starts_with("ws://127.0.0.1:")));
    }

    #[test]
    fn injects_runtime_mcp_config_into_managed_launch() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-codex-resolve-test-{}-mcp",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_CODEX_BIN", &path);
        std::env::set_var("CHARIOX_CODEX_PORT", "43143");

        let request =
            LaunchProviderRequest::new("session-1", "codex", "codex", "default", "codex-mini")
                .with_workspace_live_sync_managed()
                .with_runtime_mcp_binding(RuntimeMcpBinding::new(
                    "http://127.0.0.1:43120/mcp",
                    "token-123",
                ));
        let launch = plan_codex_launch(Some(&request)).expect("launch plan should resolve");

        std::env::remove_var("CHARIOX_CODEX_BIN");
        std::env::remove_var("CHARIOX_CODEX_PORT");
        let _ = fs::remove_file(&path);

        assert_eq!(
            launch.pty_env.get("CHARIOX_MCP_TOKEN").map(String::as_str),
            Some("token-123")
        );
        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg.contains("mcp_servers.chariox.url")));
        assert!(!launch
            .pty_args
            .iter()
            .any(|arg| arg.contains(".transport") || arg.contains("transport=")));
        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg.contains("mcp_servers.chariox.bearer_token_env_var")));
        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg == "mcp_servers.chariox.required=true"));
        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg == "mcp_servers.chariox.startup_timeout_sec=90"));
        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg == "mcp_servers.chariox.tool_timeout_sec=300"));
        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg.contains("model_catalog_json")));
        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg == "features.apply_patch_freeform=false"));
        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg == "include_apply_patch_tool=false"));
        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg == "approval_policy=\"never\""));
    }

    #[test]
    fn runtime_mcp_config_does_not_force_workspace_live_sync_overrides_for_unrestricted_launch() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-codex-resolve-test-{}-runtime-mcp-unrestricted",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_CODEX_BIN", &path);
        std::env::set_var("CHARIOX_CODEX_PORT", "43143");

        let request =
            LaunchProviderRequest::new("session-1", "codex", "codex", "default", "codex-mini")
                .with_runtime_mcp_binding(RuntimeMcpBinding::new(
                    "http://127.0.0.1:43120/mcp",
                    "token-123",
                ));
        let launch = plan_codex_launch(Some(&request)).expect("launch plan should resolve");

        std::env::remove_var("CHARIOX_CODEX_BIN");
        std::env::remove_var("CHARIOX_CODEX_PORT");
        let _ = fs::remove_file(&path);

        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg.contains("mcp_servers.chariox.url")));
        assert!(!launch
            .pty_args
            .iter()
            .any(|arg| arg.contains(".transport") || arg.contains("transport=")));
        assert!(!launch
            .pty_args
            .iter()
            .any(|arg| arg.contains("model_catalog_json")));
        assert!(!launch
            .pty_args
            .iter()
            .any(|arg| arg == "features.apply_patch_freeform=false"));
        assert!(!launch
            .pty_args
            .iter()
            .any(|arg| arg == "include_apply_patch_tool=false"));
        assert!(!launch
            .pty_args
            .iter()
            .any(|arg| arg == "approval_policy=\"never\""));
    }

    #[test]
    fn injects_granted_mcp_config_into_managed_launch() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-codex-resolve-test-{}-granted-mcp",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_CODEX_BIN", &path);
        std::env::set_var("CHARIOX_CODEX_PORT", "43144");

        let request =
            LaunchProviderRequest::new("session-1", "codex", "codex", "default", "codex-mini")
                .with_mcp_servers(vec![CharioxMcpServerConfig::stdio(
                    "browser",
                    "npx",
                    vec!["@playwright/mcp@latest".to_string()],
                )]);
        let launch = plan_codex_launch(Some(&request)).expect("launch plan should resolve");

        std::env::remove_var("CHARIOX_CODEX_BIN");
        std::env::remove_var("CHARIOX_CODEX_PORT");
        let _ = fs::remove_file(&path);

        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg == "mcp_servers.browser.command=\"npx\""));
        assert!(launch
            .pty_args
            .iter()
            .any(|arg| arg.contains("mcp_servers.browser.args")));
        assert!(!launch
            .pty_args
            .iter()
            .any(|arg| arg.contains("mcp_servers.chariox.url")));
    }

    #[test]
    fn renders_granted_mcp_as_provider_facing_proxy_when_runtime_mcp_is_bound() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-codex-resolve-test-{}-proxied-mcp",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_CODEX_BIN", &path);
        std::env::set_var("CHARIOX_CODEX_PORT", "43144");

        let request =
            LaunchProviderRequest::new("session-1", "codex", "codex", "default", "codex-mini")
                .with_runtime_mcp_binding(RuntimeMcpBinding::new(
                    "http://127.0.0.1:43120/mcp",
                    "token-123",
                ))
                .with_mcp_servers(vec![CharioxMcpServerConfig::stdio(
                    "browser",
                    "npx",
                    vec!["@playwright/mcp@latest".to_string()],
                )]);
        let launch = plan_codex_launch(Some(&request)).expect("launch plan should resolve");

        std::env::remove_var("CHARIOX_CODEX_BIN");
        std::env::remove_var("CHARIOX_CODEX_PORT");
        let _ = fs::remove_file(&path);

        let browser_config = launch
            .pty_args
            .iter()
            .find(|arg| arg.starts_with("mcp_servers.chariox_mcp_browser={"))
            .expect("browser MCP should be rendered as one streamable HTTP table");
        assert!(!browser_config.contains("transport="));
        assert!(browser_config.contains("url=\"http://127.0.0.1:43120/mcp/proxy/browser\""));
        assert!(browser_config.contains("bearer_token_env_var=\"CHARIOX_MCP_TOKEN\""));
        assert!(!browser_config.contains("http_headers"));
        assert!(!launch
            .pty_args
            .iter()
            .any(|arg| arg == "mcp_servers.browser.command=\"npx\""));
    }

    #[test]
    fn plans_managed_workspace_live_sync_launch() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-codex-resolve-test-{}-workspace-live-sync",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_CODEX_BIN", &path);
        std::env::set_var("CHARIOX_CODEX_PORT", "43144");
        let request =
            LaunchProviderRequest::new("session-1", "codex", "codex", "default", "codex-mini")
                .with_workspace_live_sync_managed();

        let launch =
            plan_codex_launch(Some(&request)).expect("workspace live sync launch should resolve");

        std::env::remove_var("CHARIOX_CODEX_BIN");
        std::env::remove_var("CHARIOX_CODEX_PORT");
        let _ = fs::remove_file(&path);

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::Managed);
        assert!(launch
            .structured_endpoint
            .as_deref()
            .is_some_and(|endpoint| endpoint.starts_with("ws://127.0.0.1:")));
    }

    #[test]
    fn logout_codex_invokes_the_configured_executable() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path =
            std::env::temp_dir().join(format!("chariox-codex-logout-test-{}", std::process::id()));
        let marker = std::env::temp_dir().join(format!(
            "chariox-codex-logout-marker-{}",
            std::process::id()
        ));
        fs::write(
            &path,
            format!(
                "#!/bin/sh\nprintf '%s' \"$1\" > \"{}\"\nexit 0\n",
                marker.display()
            ),
        )
        .expect("fixture should exist");
        #[cfg(unix)]
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
            .expect("fixture should be executable");
        std::env::set_var("CHARIOX_CODEX_BIN", &path);

        logout_codex(&BTreeMap::new()).expect("logout should succeed");

        std::env::remove_var("CHARIOX_CODEX_BIN");
        let logged = fs::read_to_string(&marker).expect("marker should be written");
        let _ = fs::remove_file(&path);
        let _ = fs::remove_file(&marker);

        assert_eq!(logged, "logout");
    }

    #[test]
    fn per_room_cli_env_overrides_codex_binary_and_path() {
        let _guard = env_guard();
        let root = crate::test_support::TestTempDir::new("codex-room-cli-pin");
        let dir_default = root.path().join("default");
        let dir_v1 = root.path().join("v1");
        let dir_v2 = root.path().join("v2");
        for dir in [&dir_default, &dir_v1, &dir_v2] {
            fs::create_dir_all(dir).unwrap();
        }
        let bin_default = dir_default.join("codex");
        let bin_v1 = dir_v1.join("codex");
        let bin_v2 = dir_v2.join("codex");
        for bin in [&bin_default, &bin_v1, &bin_v2] {
            fs::write(bin, "#!/bin/sh\nexit 0\n").unwrap();
        }
        let previous = std::env::var_os("CHARIOX_CODEX_BIN");
        std::env::set_var("CHARIOX_CODEX_BIN", &bin_default);

        let mut req_path = LaunchProviderRequest::new("s1", "codex", "codex", "default", "gpt-5.4");
        req_path.provider_cli_env = crate::provider::ProviderCliEnvironment::from_variables(&[(
            "PATH".into(),
            dir_v1.display().to_string(),
        )]);
        let launch_path = super::plan_codex_launch_unlocked(Some(&req_path)).unwrap();
        assert_eq!(
            launch_path.pty_program.as_deref(),
            Some(bin_v1.to_string_lossy().as_ref())
        );

        let mut req_bin = LaunchProviderRequest::new("s2", "codex", "codex", "default", "gpt-5.4");
        req_bin.provider_cli_env = crate::provider::ProviderCliEnvironment::from_variables(&[(
            "CHARIOX_CODEX_BIN".into(),
            bin_v2.display().to_string(),
        )]);
        let launch_bin = super::plan_codex_launch_unlocked(Some(&req_bin)).unwrap();
        assert_eq!(
            launch_bin.pty_program.as_deref(),
            Some(bin_v2.to_string_lossy().as_ref())
        );

        let mut req_missing =
            LaunchProviderRequest::new("s3", "codex", "codex", "default", "gpt-5.4");
        req_missing.provider_cli_env =
            crate::provider::ProviderCliEnvironment::from_variables(&[(
                "CHARIOX_CODEX_BIN".into(),
                root.path().join("missing/codex").display().to_string(),
            )]);
        assert!(matches!(
            super::plan_codex_launch_unlocked(Some(&req_missing)),
            Err(crate::error::DaemonError::ProviderExecutableNotFound { .. })
        ));

        // Room-relative PATH and CHARIOX_CODEX_BIN resolve against working_directory, not kernel cwd.
        let room_checkout = root.path().join("room-checkout");
        let rel_dir = room_checkout.join("node_modules/.bin");
        fs::create_dir_all(&rel_dir).unwrap();
        let rel_bin = rel_dir.join("codex");
        fs::write(&rel_bin, "#!/bin/sh\nexit 0\n").unwrap();
        assert_ne!(std::env::current_dir().unwrap(), room_checkout);

        let mut req_rel_path =
            LaunchProviderRequest::new("s4", "codex", "codex", "default", "gpt-5.4")
                .with_working_directory(room_checkout.clone());
        req_rel_path.provider_cli_env =
            crate::provider::ProviderCliEnvironment::from_variables(&[(
                "PATH".into(),
                "./node_modules/.bin:$PATH".into(),
            )]);
        let launch_rel_path = super::plan_codex_launch_unlocked(Some(&req_rel_path)).unwrap();
        assert_eq!(
            launch_rel_path.pty_program.as_deref(),
            Some(rel_bin.to_string_lossy().as_ref())
        );
        assert_eq!(
            launch_rel_path
                .pty_env
                .get("PATH")
                .and_then(|p| std::env::split_paths(p).next()),
            Some(rel_dir)
        );

        let mut req_rel_bin =
            LaunchProviderRequest::new("s5", "codex", "codex", "default", "gpt-5.4")
                .with_working_directory(room_checkout);
        req_rel_bin.provider_cli_env =
            crate::provider::ProviderCliEnvironment::from_variables(&[(
                "CHARIOX_CODEX_BIN".into(),
                "./node_modules/.bin/codex".into(),
            )]);
        let launch_rel_bin = super::plan_codex_launch_unlocked(Some(&req_rel_bin)).unwrap();
        assert_eq!(
            launch_rel_bin.pty_program.as_deref(),
            Some(rel_bin.to_string_lossy().as_ref())
        );

        match previous {
            Some(val) => std::env::set_var("CHARIOX_CODEX_BIN", val),
            None => std::env::remove_var("CHARIOX_CODEX_BIN"),
        }
    }
}
