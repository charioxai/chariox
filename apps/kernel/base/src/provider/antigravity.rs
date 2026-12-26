use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};

use crate::error::DaemonError;
use crate::provider::{
    AgentEndpointMode, AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest,
    ProviderLaunchResult, ProviderWriteAccessMode,
};

use super::executable_resolution::ExecutableResolutionState;

mod catalog;
mod catalog_cache;
mod mcp_config;
mod usage;

#[cfg(any(test, feature = "test-support"))]
pub use catalog::antigravity_provider_catalog_cached;
pub use catalog::{
    antigravity_auth_status, antigravity_provider_catalog, invalidate_antigravity_account_catalog,
    logout_antigravity, shutdown_antigravity_account_catalogs,
};
pub use catalog::{
    antigravity_provider_catalog_cached_with_max_age, antigravity_provider_catalog_stored,
};
pub use mcp_config::antigravity_acp_mcp_servers;
pub use usage::read_antigravity_account_usage;
pub use usage::ANTIGRAVITY_USAGE_MANAGEMENT_URL;

pub const ANTIGRAVITY_STRUCTURED_ENDPOINT: &str = "stdio://antigravity";

const ANTIGRAVITY_ENV_OVERRIDE: &str = "CHARIOX_ANTIGRAVITY_BIN";
pub const ANTIGRAVITY_GEMINI_DIR_ENV: &str = "CHARIOX_ANTIGRAVITY_GEMINI_DIR";
pub const ANTIGRAVITY_APP_DATA_DIR_NAME: &str = "antigravity-acp";
const ANTIGRAVITY_OAUTH_TOKEN_FILENAME: &str = "antigravity-oauth-token";
const ANTIGRAVITY_FORCE_FILE_TOKEN_STORAGE_ENV: &str = "AGY_CLI_FORCE_FILE_TOKEN_STORAGE";
const ANTIGRAVITY_DISABLE_AUTO_UPDATE_ENV: &str = "AGY_CLI_DISABLE_AUTO_UPDATE";

static ANTIGRAVITY_EXECUTABLE_RESOLUTION: ExecutableResolutionState =
    ExecutableResolutionState::new("antigravity");

const ANTIGRAVITY_INHERITED_ENV_REMOVE: &[&str] = &[
    "ANTIGRAVITY_AGENT",
    "ANTIGRAVITY_TRAJECTORY_ID",
    "ANTIGRAVITY_CONVERSATION_ID",
    "ANTIGRAVITY_AGENTAPI_EXE",
    "ANTIGRAVITY_APP_DATA_DIR",
    "ANTIGRAVITY_CSRF_TOKEN",
    "ANTIGRAVITY_LS_ADDRESS",
    "ANTIGRAVITY_LS_VERSION",
    "ANTIGRAVITY_PROJECT_ID",
    "ANTIGRAVITY_SOURCE_METADATA",
    "AGY_REQUIRE_AUTHENTICATED_UI_BOOTSTRAP",
    "ELECTRON_RUN_AS_NODE",
    "CHROME_CRASHPAD_PIPE_NAME",
];

pub fn resolve_antigravity_executable() -> Result<PathBuf, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    let _guard = crate::env_lock::lock();
    resolve_antigravity_executable_unlocked()
}

pub fn peek_antigravity_executable() -> Option<PathBuf> {
    #[cfg(any(test, feature = "test-support"))]
    let _guard = crate::env_lock::lock();
    if let Some(path) = env::var_os(ANTIGRAVITY_ENV_OVERRIDE).map(PathBuf::from) {
        return resolve_candidate(path, true);
    }
    resolve_candidate(PathBuf::from("agy"), false)
        .or_else(resolve_default_install_binary)
        .or_else(|| resolve_candidate(PathBuf::from("antigravity"), false))
}

fn resolve_antigravity_executable_unlocked() -> Result<PathBuf, DaemonError> {
    if let Some(path) = env::var_os(ANTIGRAVITY_ENV_OVERRIDE).map(PathBuf::from) {
        return ANTIGRAVITY_EXECUTABLE_RESOLUTION
            .resolve(|| resolve_candidate(path.clone(), true))
            .ok_or_else(|| DaemonError::ProviderExecutableNotFound {
                adapter_key: "antigravity".to_string(),
                executable: env::var(ANTIGRAVITY_ENV_OVERRIDE)
                    .unwrap_or_else(|_| "agy".to_string()),
            });
    }

    ANTIGRAVITY_EXECUTABLE_RESOLUTION
        .resolve(|| {
            resolve_candidate(PathBuf::from("agy"), false)
                .or_else(resolve_default_install_binary)
                .or_else(|| resolve_candidate(PathBuf::from("antigravity"), false))
        })
        .ok_or_else(|| DaemonError::ProviderExecutableNotFound {
            adapter_key: "antigravity".to_string(),
            executable: "agy".to_string(),
        })
}

fn resolve_antigravity_in_dirs(dirs: &[PathBuf]) -> Option<PathBuf> {
    let agy = PathBuf::from(format!("agy{}", env::consts::EXE_SUFFIX));
    let antigravity = PathBuf::from(format!("antigravity{}", env::consts::EXE_SUFFIX));
    for name in [&agy, &antigravity] {
        if let Some(found) = dirs
            .iter()
            .map(|directory| directory.join(name))
            .find(|path| is_executable_file(path))
        {
            return Some(found);
        }
    }
    None
}

fn resolve_antigravity_executable_for_launch(
    request: Option<&LaunchProviderRequest>,
) -> Result<PathBuf, DaemonError> {
    if let Some(request) = request {
        let base_dir = request.working_directory.as_deref();
        if let Some(override_path) = request
            .provider_cli_env
            .binary_override_path(ANTIGRAVITY_ENV_OVERRIDE, base_dir)
        {
            return resolve_candidate(override_path.clone(), true).ok_or_else(|| {
                DaemonError::ProviderExecutableNotFound {
                    adapter_key: "antigravity".to_string(),
                    executable: override_path.display().to_string(),
                }
            });
        }
        let (before_dirs, after_dirs) = request.provider_cli_env.path_search_dirs_for(base_dir);
        if let Some(found) = resolve_antigravity_in_dirs(&before_dirs) {
            return Ok(found);
        }
        return match resolve_antigravity_executable_unlocked() {
            Ok(found) => Ok(found),
            Err(error) => resolve_antigravity_in_dirs(&after_dirs).ok_or(error),
        };
    }
    resolve_antigravity_executable_unlocked()
}

pub fn plan_antigravity_launch(
    request: Option<&LaunchProviderRequest>,
) -> Result<ProviderLaunchResult, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    let _guard = crate::env_lock::lock();
    plan_antigravity_launch_unlocked(request)
}

fn plan_antigravity_launch_unlocked(
    request: Option<&LaunchProviderRequest>,
) -> Result<ProviderLaunchResult, DaemonError> {
    if let Some(endpoint) = request.and_then(|request| request.structured_endpoint.clone()) {
        let working_directory = request.and_then(|request| request.working_directory.clone());
        return Ok(ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "antigravity:acp-proxy".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: antigravity_provider_env_remove(request),
            working_directory,
            structured_endpoint: Some(endpoint),
        });
    }

    let executable = resolve_antigravity_executable_for_launch(request)?;
    let mut env = antigravity_base_process_env();
    let mut args = vec!["acp".to_string()];

    if let Some(request) = request {
        env = antigravity_acp_profile_env(&request.provider_account_env);
        request
            .provider_cli_env
            .apply_to_process_env(&mut env, request.working_directory.as_deref());
        args = antigravity_acp_profile_args(&request.provider_account_env);
        if request.permission_level.unwrap_or_default() == AgentPermissionLevel::Yolo
            && request.execution_mode.unwrap_or_default() == AgentExecutionMode::Build
            && request.write_access_mode == ProviderWriteAccessMode::Unrestricted
        {
            args.push("--dangerously-skip-permissions".to_string());
        }
    }

    let working_directory = request.and_then(|request| request.working_directory.clone());
    Ok(ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::External,
        process_label: "antigravity:acp".to_string(),
        pty_target: None,
        pty_program: Some(executable.display().to_string()),
        pty_args: args,
        pty_env: env,
        pty_env_remove: antigravity_provider_env_remove(request),
        working_directory,
        structured_endpoint: Some(ANTIGRAVITY_STRUCTURED_ENDPOINT.to_string()),
    })
}

pub fn antigravity_base_process_env() -> BTreeMap<String, String> {
    BTreeMap::from([
        (
            ANTIGRAVITY_DISABLE_AUTO_UPDATE_ENV.to_string(),
            "true".to_string(),
        ),
        ("PYTHONUNBUFFERED".to_string(), "1".to_string()),
    ])
}

pub fn antigravity_acp_profile_args(account_env: &BTreeMap<String, String>) -> Vec<String> {
    let mut args = vec!["acp".to_string()];
    if let Some(gemini_dir) = account_env
        .get(ANTIGRAVITY_GEMINI_DIR_ENV)
        .map(String::as_str)
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
    {
        args.extend([
            "--gemini-dir".to_string(),
            gemini_dir.to_string(),
            "--app-data-dir".to_string(),
            ANTIGRAVITY_APP_DATA_DIR_NAME.to_string(),
        ]);
    }
    args
}

pub fn antigravity_acp_profile_env(
    account_env: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut env = antigravity_base_process_env();
    env.extend(account_env.clone());
    if let Some(gemini_dir) = account_env
        .get(ANTIGRAVITY_GEMINI_DIR_ENV)
        .map(String::as_str)
        .map(str::trim)
        .filter(|dir| !dir.is_empty())
    {
        env.insert("GEMINI_HOME".to_string(), gemini_dir.to_string());
        if should_force_file_token_storage(Path::new(gemini_dir)) {
            env.insert(
                ANTIGRAVITY_FORCE_FILE_TOKEN_STORAGE_ENV.to_string(),
                "1".to_string(),
            );
        }
    }
    env
}

fn is_ambient_default_gemini_dir(gemini_dir: &Path) -> bool {
    let Some(home) = env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
    else {
        return false;
    };
    let default_dir = home.join(".gemini");
    if gemini_dir == default_dir {
        return true;
    }
    matches!(
        (gemini_dir.canonicalize(), default_dir.canonicalize()),
        (Ok(left), Ok(right)) if left == right
    )
}

/// Force per-profile file token storage for isolated/copied profiles (and any
/// default profile already storing its token on disk) so an OS keyring cannot
/// mask or cross-contaminate profiles, while preserving ambient `Default`
/// `~/.gemini` logins that live only in the OS keyring.
fn should_force_file_token_storage(gemini_dir: &Path) -> bool {
    if crate::provider::managed_provider_isolation_required() {
        return true;
    }
    if !is_ambient_default_gemini_dir(gemini_dir) {
        return true;
    }
    gemini_dir
        .join(ANTIGRAVITY_APP_DATA_DIR_NAME)
        .join(ANTIGRAVITY_OAUTH_TOKEN_FILENAME)
        .is_file()
}

pub fn antigravity_acp_login_args(account_env: &BTreeMap<String, String>) -> Vec<String> {
    let mut args = antigravity_acp_profile_args(account_env);
    args.push("--login".to_string());
    args
}

pub fn antigravity_provider_env_remove(request: Option<&LaunchProviderRequest>) -> Vec<String> {
    let mut names = request
        .map(|request| request.provider_env_remove.clone())
        .unwrap_or_default();
    for name in ANTIGRAVITY_INHERITED_ENV_REMOVE {
        if !names.iter().any(|existing| existing == name) {
            names.push((*name).to_string());
        }
    }
    names
}

fn resolve_default_install_binary() -> Option<PathBuf> {
    let mut candidates = super::executable_resolution::standard_install_candidates("agy");
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        candidates.push(home.join(".antigravity/bin/agy"));
    }
    candidates
        .into_iter()
        .find(|candidate| is_executable_file(candidate))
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
    use std::path::PathBuf;

    use crate::provider::{
        AgentEndpointMode, AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest,
    };

    use super::{
        plan_antigravity_launch, ANTIGRAVITY_GEMINI_DIR_ENV, ANTIGRAVITY_STRUCTURED_ENDPOINT,
    };

    #[test]
    fn plans_antigravity_acp_launch_with_profile_isolation_and_yolo_flag() {
        let _guard = crate::env_lock::lock();
        let path = std::env::temp_dir().join(format!(
            "chariox-antigravity-plan-test-{}",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nexit 0\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &path);

        let request = LaunchProviderRequest::new(
            "session-1",
            "antigravity",
            "antigravity",
            "work",
            "gemini-4-neon",
        )
        .with_working_directory(PathBuf::from("/tmp"))
        .with_execution_mode(AgentExecutionMode::Build)
        .with_permission_level(AgentPermissionLevel::Yolo)
        .with_provider_account_env(BTreeMap::from([(
            ANTIGRAVITY_GEMINI_DIR_ENV.to_string(),
            "/tmp/ag-profile".to_string(),
        )]));

        let mut launch = plan_antigravity_launch(Some(&request)).expect("launch should plan");

        std::env::remove_var("CHARIOX_ANTIGRAVITY_BIN");
        let _ = fs::remove_file(&path);

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::External);
        assert_eq!(
            launch.structured_endpoint.as_deref(),
            Some(ANTIGRAVITY_STRUCTURED_ENDPOINT)
        );
        assert_eq!(
            launch.pty_args,
            vec![
                "acp",
                "--gemini-dir",
                "/tmp/ag-profile",
                "--app-data-dir",
                "antigravity-acp",
                "--dangerously-skip-permissions",
            ]
        );
        let steer_hooks =
            crate::provider::antigravity_runtime::attach_antigravity_steer_hooks(&mut launch)
                .expect("steer hooks attach")
                .expect("external Antigravity launch with executable must attach steer hooks");
        assert!(launch
            .pty_env
            .contains_key(crate::provider::antigravity_runtime::ANTIGRAVITY_STEER_HOOK_DIR_ENV));
        assert!(launch.pty_args.iter().any(|arg| arg == "--add-dir"));
        drop(steer_hooks);
        assert_eq!(
            launch.pty_env.get("GEMINI_HOME").map(String::as_str),
            Some("/tmp/ag-profile")
        );
        assert_eq!(
            launch
                .pty_env
                .get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            launch
                .pty_env
                .get("AGY_CLI_DISABLE_AUTO_UPDATE")
                .map(String::as_str),
            Some("true")
        );
        assert!(launch
            .pty_env_remove
            .iter()
            .any(|name| name == "ANTIGRAVITY_CONVERSATION_ID"));
    }

    #[test]
    fn login_args_and_env_share_profile_isolation_with_acp_probe() {
        let account_env = BTreeMap::from([(
            ANTIGRAVITY_GEMINI_DIR_ENV.to_string(),
            "/tmp/ag-named-profile".to_string(),
        )]);
        let args = super::antigravity_acp_login_args(&account_env);
        let env = super::antigravity_acp_profile_env(&account_env);

        assert_eq!(
            args,
            vec![
                "acp",
                "--gemini-dir",
                "/tmp/ag-named-profile",
                "--app-data-dir",
                "antigravity-acp",
                "--login",
            ]
        );
        assert_eq!(
            env.get("GEMINI_HOME").map(String::as_str),
            Some("/tmp/ag-named-profile")
        );
        assert_eq!(
            env.get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(env.get("AGY_ACP_FORCE_FILE_STORAGE"), None);
    }

    #[test]
    fn ambient_default_gemini_dir_preserves_keyring_unless_token_file_exists() {
        crate::test_support::isolated_env_test!();
        let _guard = crate::env_lock::lock();
        let previous_home = std::env::var_os("HOME");
        let previous_isolation = std::env::var_os("CHARIOX_MANAGED_PROVIDER_ISOLATION");
        let root = crate::test_support::TestWorktree::new("agy-default-keyring-env");
        let home = root.path().join("home");
        let default_gemini = home.join(".gemini");
        let isolated_gemini = root.path().join("isolated-gemini");
        fs::create_dir_all(&default_gemini).unwrap();
        fs::create_dir_all(&isolated_gemini).unwrap();

        std::env::set_var("HOME", &home);
        std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION");

        let default_account_env = BTreeMap::from([(
            ANTIGRAVITY_GEMINI_DIR_ENV.to_string(),
            default_gemini.display().to_string(),
        )]);
        let default_without_file = super::antigravity_acp_profile_env(&default_account_env);
        assert_eq!(
            default_without_file.get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE"),
            None,
            "ambient default ~/.gemini without a file token must preserve OS keyring logins"
        );

        let isolated_account_env = BTreeMap::from([(
            ANTIGRAVITY_GEMINI_DIR_ENV.to_string(),
            isolated_gemini.display().to_string(),
        )]);
        let isolated_without_file = super::antigravity_acp_profile_env(&isolated_account_env);
        assert_eq!(
            isolated_without_file
                .get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                .map(String::as_str),
            Some("1"),
            "isolated Antigravity profiles must force file token storage even before login"
        );

        let token_dir = default_gemini.join("antigravity-acp");
        fs::create_dir_all(&token_dir).unwrap();
        fs::write(
            token_dir.join("antigravity-oauth-token"),
            br#"{"refresh_token":"default-file"}"#,
        )
        .unwrap();
        let default_with_file = super::antigravity_acp_profile_env(&default_account_env);
        assert_eq!(
            default_with_file
                .get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE")
                .map(String::as_str),
            Some("1"),
            "ambient default ~/.gemini with an on-disk token file must use file token storage"
        );

        match previous_home {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
        match previous_isolation {
            Some(value) => std::env::set_var("CHARIOX_MANAGED_PROVIDER_ISOLATION", value),
            None => std::env::remove_var("CHARIOX_MANAGED_PROVIDER_ISOLATION"),
        }
    }

    #[test]
    fn per_room_cli_env_overrides_antigravity_binary_and_path() {
        let _guard = crate::env_lock::lock();
        let root = crate::test_support::TestTempDir::new("antigravity-room-cli-pin");
        let dir_default = root.path().join("default");
        let dir_v1 = root.path().join("v1");
        let dir_v2 = root.path().join("v2");
        for dir in [&dir_default, &dir_v1, &dir_v2] {
            fs::create_dir_all(dir).unwrap();
        }
        let bin_default = dir_default.join("agy");
        let bin_v1 = dir_v1.join("agy");
        let bin_v2 = dir_v2.join("agy");
        for bin in [&bin_default, &bin_v1, &bin_v2] {
            fs::write(bin, "#!/bin/sh\nexit 0\n").unwrap();
        }
        let previous = std::env::var_os("CHARIOX_ANTIGRAVITY_BIN");
        std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", &bin_default);

        let mut req_path = LaunchProviderRequest::new(
            "s1",
            "antigravity",
            "antigravity",
            "default",
            "gemini-3-pro",
        );
        req_path.provider_cli_env = crate::provider::ProviderCliEnvironment::from_variables(&[(
            "PATH".into(),
            dir_v1.display().to_string(),
        )]);
        let launch_path = super::plan_antigravity_launch_unlocked(Some(&req_path)).unwrap();
        assert_eq!(
            launch_path.pty_program.as_deref(),
            Some(bin_v1.to_string_lossy().as_ref())
        );

        let mut req_bin = LaunchProviderRequest::new(
            "s2",
            "antigravity",
            "antigravity",
            "default",
            "gemini-3-pro",
        );
        req_bin.provider_cli_env = crate::provider::ProviderCliEnvironment::from_variables(&[(
            "CHARIOX_ANTIGRAVITY_BIN".into(),
            bin_v2.display().to_string(),
        )]);
        let launch_bin = super::plan_antigravity_launch_unlocked(Some(&req_bin)).unwrap();
        assert_eq!(
            launch_bin.pty_program.as_deref(),
            Some(bin_v2.to_string_lossy().as_ref())
        );

        let mut req_missing = LaunchProviderRequest::new(
            "s3",
            "antigravity",
            "antigravity",
            "default",
            "gemini-3-pro",
        );
        req_missing.provider_cli_env =
            crate::provider::ProviderCliEnvironment::from_variables(&[(
                "CHARIOX_ANTIGRAVITY_BIN".into(),
                root.path().join("missing/agy").display().to_string(),
            )]);
        assert!(matches!(
            super::plan_antigravity_launch_unlocked(Some(&req_missing)),
            Err(crate::error::DaemonError::ProviderExecutableNotFound { .. })
        ));

        let room_checkout = root.path().join("room-checkout");
        let rel_dir = room_checkout.join("node_modules/.bin");
        fs::create_dir_all(&rel_dir).unwrap();
        let rel_bin = rel_dir.join("agy");
        fs::write(&rel_bin, "#!/bin/sh\nexit 0\n").unwrap();
        assert_ne!(std::env::current_dir().unwrap(), room_checkout);

        let mut req_rel_path = LaunchProviderRequest::new(
            "s4",
            "antigravity",
            "antigravity",
            "default",
            "gemini-3-pro",
        )
        .with_working_directory(room_checkout.clone());
        req_rel_path.provider_cli_env =
            crate::provider::ProviderCliEnvironment::from_variables(&[(
                "PATH".into(),
                "./node_modules/.bin:$PATH".into(),
            )]);
        let launch_rel_path = super::plan_antigravity_launch_unlocked(Some(&req_rel_path)).unwrap();
        assert_eq!(
            launch_rel_path.pty_program.as_deref(),
            Some(rel_bin.to_string_lossy().as_ref())
        );

        let mut req_rel_bin = LaunchProviderRequest::new(
            "s5",
            "antigravity",
            "antigravity",
            "default",
            "gemini-3-pro",
        )
        .with_working_directory(room_checkout);
        req_rel_bin.provider_cli_env =
            crate::provider::ProviderCliEnvironment::from_variables(&[(
                "CHARIOX_ANTIGRAVITY_BIN".into(),
                "./node_modules/.bin/agy".into(),
            )]);
        let launch_rel_bin = super::plan_antigravity_launch_unlocked(Some(&req_rel_bin)).unwrap();
        assert_eq!(
            launch_rel_bin.pty_program.as_deref(),
            Some(rel_bin.to_string_lossy().as_ref())
        );

        match previous {
            Some(val) => std::env::set_var("CHARIOX_ANTIGRAVITY_BIN", val),
            None => std::env::remove_var("CHARIOX_ANTIGRAVITY_BIN"),
        }
    }

    #[test]
    fn row_2418_default_install_binary_checks_standard_user_install_dirs() {
        let _guard = crate::env_lock::lock();
        let previous_home = std::env::var_os("HOME");
        let root = crate::test_support::TestTempDir::new("agy-default-dirs");
        let npm_bin = root.path().join(".npm-global/bin");
        fs::create_dir_all(&npm_bin).unwrap();
        let agy_bin = npm_bin.join(format!("agy{}", std::env::consts::EXE_SUFFIX));
        fs::write(&agy_bin, "#!/bin/sh\nexit 0\n").unwrap();

        std::env::set_var("HOME", root.path());
        let resolved = super::resolve_default_install_binary();
        match previous_home {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
        assert_eq!(resolved.as_deref(), Some(agy_bin.as_path()));
    }
}
