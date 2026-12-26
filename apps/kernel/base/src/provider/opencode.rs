// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::BTreeMap;
use std::env;
use std::path::{Path, PathBuf};

use crate::error::DaemonError;
use crate::provider::{AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult};

use self::mcp_config::runtime_mcp_env;
use self::ports::{resolve_opencode_launch_port, resolve_opencode_port_range_override};
use super::executable_resolution::ExecutableResolutionState;

mod catalog_cache;
mod catalog_endpoint;
mod discovery;
mod mcp_config;
mod ports;
pub mod server_access;
mod sign_ins;
pub mod window;

#[cfg(any(test, feature = "test-support"))]
pub use catalog_cache::{
    age_opencode_catalog_cache_for_test, expire_opencode_catalog_cache_for_test,
};
pub use catalog_cache::{
    get_cached_opencode_skills, load_or_fetch_opencode_catalog_with_max_age,
    load_stored_opencode_catalog, opencode_cache_profile_generation, store_cached_opencode_skills,
    CachedOpenCodeSkills,
};
pub use catalog_endpoint::opencode_catalog_endpoint;
pub use catalog_endpoint::OpenCodeCatalogStartup;
pub use catalog_endpoint::OPENCODE_CATALOG_START;
pub use catalog_endpoint::{
    ensure_opencode_account_endpoint, invalidate_opencode_account_endpoint,
    shutdown_opencode_account_endpoints,
};
pub use discovery::{
    apply_opencode_discovery_environment, isolate_opencode_discovery_configuration,
    OpenCodeDiscoveryConfigDirectory,
};
pub use sign_ins::{
    add_opencode_key, hand_over_opencode_sign_ins, names_no_sign_in as opencode_names_no_sign_in,
    opencode_sign_in_ids, opencode_sign_ins, opencode_sign_ins_of_home, refresh_opencode_sign_ins,
    refresh_used_opencode_sign_ins, OpenCodeSignInIds, SIGN_INS_FILE as OPENCODE_SIGN_INS_FILE,
};

const OPENCODE_ENV_OVERRIDE: &str = "CHARIOX_OPENCODE_BIN";
static OPENCODE_EXECUTABLE_RESOLUTION: ExecutableResolutionState =
    ExecutableResolutionState::new("opencode");
const OPENCODE_BIND_HOST_OVERRIDE: &str = "CHARIOX_OPENCODE_BIND_HOST";

pub fn resolve_opencode_executable() -> Result<PathBuf, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    let _guard = crate::env_lock::lock();
    resolve_opencode_executable_unlocked()
}

/// What `opencode --version` of this program prints, asked once per installed file.
pub fn installed_opencode_version(executable: &Path) -> Option<String> {
    crate::provider::cached_provider_version_probe(
        "opencode:version",
        executable,
        || {
            let command = crate::provider::managed_isolated_utility_command(
                executable.display().to_string(),
                vec!["--version".into()],
                BTreeMap::new(),
                None,
                "opencode:version",
            )
            .map_err(|error| error.to_string())?;
            let output = crate::runtime::bounded_process::capture::capture(
                command,
                std::time::Duration::from_secs(5),
            )
            .map_err(|error| format!("{error:?}"))?;
            std::str::from_utf8(&output.stdout)
                .ok()
                .filter(|_| output.status.success())
                .and_then(opencode_version_number)
                .map(str::to_string)
                .ok_or_else(|| "OpenCode printed no version".to_string())
        },
        std::convert::identity,
    )
    .ok()
}

pub fn is_opencode_older_than_2(executable: &Path) -> bool {
    let Some(version) = installed_opencode_version(executable) else {
        return false;
    };
    version.split('.').next() == Some("1") || version.starts_with("0.")
}

/// Says how to update an OpenCode this kernel cannot talk to, before an agent waits for it.
fn require_opencode_2(executable: &Path) -> Result<(), DaemonError> {
    let Some(version) = installed_opencode_version(executable) else {
        return Ok(());
    };
    if version.split('.').next() != Some("1") && !version.starts_with("0.") {
        return Ok(());
    }
    let command = crate::provider_updates::opencode_2_command(executable);
    Err(DaemonError::LocalTransport {
        operation: OPENCODE_CATALOG_START,
        message: format!(
            "Chariox needs OpenCode 2, and this machine has OpenCode {version}. Update it with `{command}`, then try again."
        ),
    })
}

/// The number in `opencode v2.6.7`; version 1 prints the number alone.
fn opencode_version_number(printed: &str) -> Option<&str> {
    let number = printed.split_whitespace().last()?.trim_start_matches('v');
    (number.len() <= 32
        && number.split('.').count() == 3
        && number
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit())))
    .then_some(number)
}

pub fn peek_opencode_executable() -> Option<PathBuf> {
    #[cfg(any(test, feature = "test-support"))]
    let _guard = crate::env_lock::lock();
    peek_opencode_executable_unlocked()
}

pub fn peek_opencode_executable_unlocked() -> Option<PathBuf> {
    resolve_default_opencode_candidate()
}

/// A command waiting for room still counts against the bash tool's own
/// timeout (2 minutes by default): give it the time a queued build needs.
const BASH_TIMEOUT: (&str, &str) = ("OPENCODE_EXPERIMENTAL_BASH_DEFAULT_TIMEOUT_MS", "1800000");
const OPENCODE_DISABLE_AUTOUPDATE: (&str, &str) = ("OPENCODE_DISABLE_AUTOUPDATE", "true");

fn chariox_managed_opencode_path() -> Option<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from)?;
    let executable = format!("opencode{}", env::consts::EXE_SUFFIX);
    Some(
        home.join(".local")
            .join("share")
            .join("chariox")
            .join("providers")
            .join("opencode")
            .join("package")
            .join("bin")
            .join(executable),
    )
}

fn resolve_default_opencode_candidate() -> Option<PathBuf> {
    if let Some(path) = env::var_os(OPENCODE_ENV_OVERRIDE).map(PathBuf::from) {
        let resolved = resolve_candidate(path, true)?;
        // Row 2344: a kernel self-updated from an install whose service unit pinned OpenCode 1.x
        // keeps that CHARIOX_OPENCODE_BIN until service restart; prefer Chariox's own managed
        // OpenCode 2 whenever it is present alongside an older binary.
        if let Some(managed) = chariox_managed_opencode_path()
            .filter(|managed| managed != &resolved && is_executable_file(managed))
        {
            if is_opencode_older_than_2(&resolved) && !is_opencode_older_than_2(&managed) {
                return Some(managed);
            }
        }
        return Some(resolved);
    }

    let mut candidates = Vec::new();
    let name = format!("opencode{}", env::consts::EXE_SUFFIX);
    if let Some(path_var) = env::var_os("PATH") {
        for directory in env::split_paths(&path_var) {
            let candidate = directory.join(&name);
            if is_executable_file(&candidate) && !candidates.contains(&candidate) {
                candidates.push(candidate);
            }
        }
    }
    if let Some(standard) = resolve_standard_install_candidate() {
        if !candidates.contains(&standard) {
            candidates.push(standard);
        }
    }
    if let Some(managed) =
        chariox_managed_opencode_path().filter(|candidate| is_executable_file(candidate))
    {
        if !candidates.contains(&managed) {
            candidates.push(managed);
        }
    }

    if candidates.len() <= 1 {
        return candidates.into_iter().next();
    }
    candidates
        .iter()
        .find(|candidate| !is_opencode_older_than_2(candidate))
        .cloned()
        .or_else(|| candidates.into_iter().next())
}

fn resolve_opencode_executable_unlocked() -> Result<PathBuf, DaemonError> {
    let fallback_name = env::var(OPENCODE_ENV_OVERRIDE).unwrap_or_else(|_| "opencode".to_string());
    OPENCODE_EXECUTABLE_RESOLUTION
        .resolve(resolve_default_opencode_candidate)
        .ok_or_else(|| DaemonError::ProviderExecutableNotFound {
            adapter_key: "opencode".to_string(),
            executable: fallback_name,
        })
}

fn resolve_standard_install_candidate() -> Option<PathBuf> {
    super::executable_resolution::standard_install_candidates("opencode")
        .into_iter()
        .find_map(|candidate| resolve_candidate(candidate, true))
}

fn resolve_opencode_in_dirs(dirs: &[PathBuf]) -> Option<PathBuf> {
    let candidate = PathBuf::from(format!("opencode{}", env::consts::EXE_SUFFIX));
    dirs.iter()
        .map(|directory| directory.join(&candidate))
        .find(|path| is_executable_file(path))
}

fn resolve_opencode_executable_for_launch(
    request: Option<&LaunchProviderRequest>,
) -> Result<PathBuf, DaemonError> {
    if let Some(request) = request {
        let base_dir = request.working_directory.as_deref();
        if let Some(override_path) = request
            .provider_cli_env
            .binary_override_path(OPENCODE_ENV_OVERRIDE, base_dir)
        {
            return resolve_candidate(override_path.clone(), true).ok_or_else(|| {
                DaemonError::ProviderExecutableNotFound {
                    adapter_key: "opencode".to_string(),
                    executable: override_path.display().to_string(),
                }
            });
        }
        let (before_dirs, after_dirs) = request.provider_cli_env.path_search_dirs_for(base_dir);
        if let Some(found) = resolve_opencode_in_dirs(&before_dirs) {
            return Ok(found);
        }
        return match resolve_opencode_executable_unlocked() {
            Ok(found) => Ok(found),
            Err(error) => resolve_opencode_in_dirs(&after_dirs).ok_or(error),
        };
    }
    resolve_opencode_executable_unlocked()
}

pub fn plan_opencode_launch(
    request: Option<&LaunchProviderRequest>,
) -> Result<ProviderLaunchResult, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    let _guard = crate::env_lock::lock();
    plan_opencode_launch_unlocked(request)
}

/// Plans an isolated OpenCode catalog helper launch. When no explicit
/// `CHARIOX_OPENCODE_PORT_RANGE` is configured, passes `--port 0` and leaves
/// `structured_endpoint` empty so OpenCode binds a free loopback port
/// atomically itself instead of racing a pre-reserved ephemeral port during
/// cold Bun startup (Row 1427).
pub fn plan_opencode_catalog_launch(
    request: &LaunchProviderRequest,
) -> Result<ProviderLaunchResult, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    let _guard = crate::env_lock::lock();
    plan_opencode_catalog_launch_unlocked(request)
}

pub fn plan_opencode_catalog_launch_unlocked(
    request: &LaunchProviderRequest,
) -> Result<ProviderLaunchResult, DaemonError> {
    let port = resolve_opencode_port_range_override()?.unwrap_or(0);
    plan_opencode_request_with_port(request, port)
}

fn plan_opencode_request_with_port(
    request: &LaunchProviderRequest,
    port: u16,
) -> Result<ProviderLaunchResult, DaemonError> {
    let executable = resolve_opencode_executable_for_launch(Some(request))?;
    require_opencode_2(&executable)?;
    sign_ins::hand_over_opencode_sign_ins_to(&executable, &request.provider_account_env)?;
    let base_url = (port > 0).then(|| format!("http://127.0.0.1:{port}"));
    let mut environment = runtime_mcp_env(Some(request))?;
    environment.extend(request.provider_account_env.clone());
    request
        .provider_cli_env
        .apply_to_process_env(&mut environment, request.working_directory.as_deref());
    Ok(managed_launch(
        executable,
        port,
        resolve_opencode_bind_host(),
        base_url,
        environment,
        request.provider_env_remove.clone(),
    ))
}

fn plan_opencode_launch_unlocked(
    request: Option<&LaunchProviderRequest>,
) -> Result<ProviderLaunchResult, DaemonError> {
    if let Some(endpoint) = request.and_then(|request| request.structured_endpoint.clone()) {
        let working_directory = request.and_then(|request| request.working_directory.clone());
        return Ok(ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::External,
            process_label: "opencode:native-server-proxy".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: request
                .map(|request| request.provider_env_remove.clone())
                .unwrap_or_default(),
            working_directory,
            structured_endpoint: Some(endpoint),
        });
    }

    if let Some(request) = request {
        let port = resolve_opencode_launch_port(true)?;
        return plan_opencode_request_with_port(request, port);
    }

    let port = resolve_opencode_launch_port(false)?;
    let base_url = Some(format!("http://127.0.0.1:{port}"));
    let executable = resolve_opencode_executable_unlocked()?;

    let mut environment = runtime_mcp_env(request)?;
    if let Some(request) = request {
        environment.extend(request.provider_account_env.clone());
    }
    Ok(managed_launch(
        executable,
        port,
        resolve_opencode_bind_host(),
        base_url,
        environment,
        request
            .map(|request| request.provider_env_remove.clone())
            .unwrap_or_default(),
    ))
}

fn managed_launch(
    executable: PathBuf,
    port: u16,
    bind_host: String,
    base_url: Option<String>,
    pty_env: BTreeMap<String, String>,
    pty_env_remove: Vec<String>,
) -> ProviderLaunchResult {
    // MP-08 / MP-10 / MP-11: OpenCode's Linux native watcher can synchronously
    // block its server before the upstream subscription timeout can run.
    #[cfg(target_os = "linux")]
    let pty_env = {
        let mut env = pty_env;
        env.insert(
            "OPENCODE_EXPERIMENTAL_DISABLE_FILEWATCHER".into(),
            "true".into(),
        );
        env
    };
    let mut pty_env = pty_env;
    pty_env.insert(BASH_TIMEOUT.0.into(), BASH_TIMEOUT.1.into());
    // Row 989: the person decides when OpenCode updates; it never updates itself under the kernel.
    pty_env.insert(
        OPENCODE_DISABLE_AUTOUPDATE.0.into(),
        OPENCODE_DISABLE_AUTOUPDATE.1.into(),
    );
    let password = server_access::new_password();
    if let Some(base_url) = base_url.as_deref() {
        server_access::remember_password(base_url, &password);
    }
    pty_env.insert(server_access::PASSWORD_ENV.into(), password);
    ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::Managed,
        process_label: "opencode:serve".to_string(),
        pty_target: None,
        pty_program: Some(executable.display().to_string()),
        pty_args: vec![
            "serve".to_string(),
            "--hostname".to_string(),
            bind_host,
            "--port".to_string(),
            port.to_string(),
        ],
        pty_env,
        pty_env_remove,
        working_directory: None,
        structured_endpoint: base_url,
    }
}

fn resolve_opencode_bind_host() -> String {
    env::var(OPENCODE_BIND_HOST_OVERRIDE).unwrap_or_else(|_| "127.0.0.1".to_string())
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
    use crate::mcp::CharioxMcpServerConfig;
    use crate::provider::{AgentEndpointMode, LaunchProviderRequest, RuntimeMcpBinding};
    use std::fs;
    use std::net::TcpListener;

    use super::{plan_opencode_launch, resolve_opencode_executable};

    fn env_guard() -> crate::env_lock::EnvGuard {
        crate::env_lock::lock()
    }

    fn reserve_unused_port() -> u16 {
        TcpListener::bind(("127.0.0.1", 0))
            .expect("ephemeral listener should bind")
            .local_addr()
            .expect("listener should expose a local address")
            .port()
    }

    #[cfg(unix)]
    #[test]
    fn an_old_opencode_is_refused_with_the_way_to_update() {
        use std::os::unix::fs::PermissionsExt as _;
        let _guard = env_guard();
        let folder = crate::test_support::TestTempDir::new("opencode-1-sentence");
        for (printed, refused) in [("1.19.6", true), ("opencode v2.6.7", false), ("x", false)] {
            let program = folder.path().join(format!("opencode-{}", printed.len()));
            fs::write(&program, format!("#!/bin/sh\necho {printed}\n")).unwrap();
            fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
            let told = super::require_opencode_2(&program).map_err(|error| error.to_string());
            assert_eq!(told.is_err(), refused, "{printed}: {told:?}");
            if let Err(told) = told {
                assert!(
                    told.contains("needs OpenCode 2, and this machine has OpenCode 1.19.6")
                        && told.contains("`curl -fsSL https://opencode.ai/install | bash`"),
                    "{told}"
                );
            }
        }
    }

    #[test]
    fn the_version_number_is_read_from_both_forms() {
        for (printed, number) in [
            ("1.19.0\n", Some("1.19.0")),
            ("opencode v2.6.7\n", Some("2.6.7")),
            ("v2.6.7", Some("2.6.7")),
            ("opencode 2.6", None),
            ("2.6.7-beta", None),
            ("", None),
        ] {
            assert_eq!(super::opencode_version_number(printed), number, "{printed}");
        }
    }

    #[test]
    fn a_command_waiting_for_room_gets_the_bash_timeout_a_queued_build_needs() {
        let launch = super::managed_launch(
            std::path::PathBuf::from("opencode"),
            4096,
            "127.0.0.1".into(),
            Some("http://127.0.0.1:4096".into()),
            std::collections::BTreeMap::new(),
            Vec::new(),
        );
        assert_eq!(
            launch
                .pty_env
                .get("OPENCODE_EXPERIMENTAL_BASH_DEFAULT_TIMEOUT_MS")
                .map(String::as_str),
            Some("1800000")
        );
    }

    #[test]
    fn resolves_standard_installer_path_when_daemon_path_omits_it() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let root = std::env::temp_dir().join(format!(
            "chariox-opencode-standard-install-test-{}",
            std::process::id()
        ));
        let executable = root
            .join(".opencode")
            .join("bin")
            .join(format!("opencode{}", std::env::consts::EXE_SUFFIX));
        let empty_path = root.join("empty-path");
        fs::create_dir_all(executable.parent().expect("executable should have parent"))
            .expect("standard install directory should exist");
        fs::create_dir_all(&empty_path).expect("empty PATH directory should exist");
        fs::write(&executable, "#!/bin/sh\nexit 0\n").expect("fixture should exist");

        let previous_home = std::env::var_os("HOME");
        let previous_path = std::env::var_os("PATH");
        let previous_override = std::env::var_os("CHARIOX_OPENCODE_BIN");
        std::env::set_var("HOME", &root);
        std::env::set_var("PATH", &empty_path);
        std::env::remove_var("CHARIOX_OPENCODE_BIN");

        let resolved = resolve_opencode_executable().expect("standard install should resolve");

        match previous_home {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
        match previous_path {
            Some(value) => std::env::set_var("PATH", value),
            None => std::env::remove_var("PATH"),
        }
        match previous_override {
            Some(value) => std::env::set_var("CHARIOX_OPENCODE_BIN", value),
            None => std::env::remove_var("CHARIOX_OPENCODE_BIN"),
        }
        let _ = fs::remove_dir_all(&root);

        assert_eq!(resolved, executable);
    }

    #[test]
    fn row_2113_resolves_and_peeks_opencode_in_npm_global_and_standard_dirs_when_path_omits_them() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let executable_name = format!("opencode{}", std::env::consts::EXE_SUFFIX);

        for relative_dir in [".npm-global/bin", ".local/bin", ".bun/bin", ".opencode/bin"] {
            let root = crate::test_support::TestTempDir::new("opencode-standard-dirs");
            let executable = root.path().join(relative_dir).join(&executable_name);
            let empty_path = root.path().join("empty-path");
            fs::create_dir_all(executable.parent().expect("executable should have parent"))
                .expect("standard install directory should exist");
            fs::create_dir_all(&empty_path).expect("empty PATH directory should exist");
            fs::write(&executable, "#!/bin/sh\nexit 0\n").expect("fixture should exist");

            std::env::set_var("HOME", root.path());
            std::env::set_var("PATH", &empty_path);
            std::env::remove_var("CHARIOX_OPENCODE_BIN");

            assert_eq!(
                super::peek_opencode_executable(),
                Some(executable.clone()),
                "peek_opencode_executable should find opencode in ~/{relative_dir}"
            );
            assert_eq!(
                resolve_opencode_executable()
                    .expect("resolve_opencode_executable should find opencode"),
                executable,
                "resolve_opencode_executable should find opencode in ~/{relative_dir}"
            );
        }
    }

    #[test]
    fn plans_opencode_serve_launch() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-opencode-resolve-test-{}-serve",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &path);
        let port = reserve_unused_port();
        std::env::set_var("CHARIOX_OPENCODE_PORT", port.to_string());

        let launch = plan_opencode_launch(None).expect("launch plan should resolve");

        std::env::remove_var("CHARIOX_OPENCODE_BIN");
        std::env::remove_var("CHARIOX_OPENCODE_PORT");
        let _ = fs::remove_file(&path);

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::Managed);
        assert_eq!(
            launch.pty_program.as_deref(),
            Some(path.to_string_lossy().as_ref())
        );
        assert_eq!(launch.pty_args[0], "serve");
        assert_eq!(launch.pty_args[1], "--hostname");
        assert_eq!(launch.pty_args[2], "127.0.0.1");
        assert_eq!(launch.pty_args[3], "--port");
        let planned_port = launch.pty_args[4]
            .parse::<u16>()
            .expect("port argument should be numeric");
        assert_eq!(planned_port, port);
        assert_eq!(
            launch
                .pty_env
                .get("OPENCODE_DISABLE_AUTOUPDATE")
                .map(String::as_str),
            Some("true"),
            "row 989: the person decides when OpenCode updates"
        );
        let endpoint = format!("http://127.0.0.1:{planned_port}");
        assert_eq!(
            launch.structured_endpoint.as_deref(),
            Some(endpoint.as_str())
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_opencode_servers_disable_blocking_native_filewatcher() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-opencode-filewatcher-{}",
            std::process::id()
        ));
        fs::write(&path, "fixture").unwrap();
        std::env::set_var("CHARIOX_OPENCODE_BIN", &path);
        let request =
            LaunchProviderRequest::new("session-1", "opencode", "opencode", "default", "default");
        let launches = [None, Some(&request)].map(|request| plan_opencode_launch(request).unwrap());
        std::env::remove_var("CHARIOX_OPENCODE_BIN");
        fs::remove_file(path).unwrap();
        for launch in launches {
            assert_eq!(
                launch
                    .pty_env
                    .get("OPENCODE_EXPERIMENTAL_DISABLE_FILEWATCHER")
                    .map(String::as_str),
                Some("true"),
                "catalog and agent servers must not enter OpenCode's blocking Linux watcher"
            );
        }
    }

    #[test]
    fn plans_external_launch_when_structured_endpoint_is_supplied() {
        let request =
            LaunchProviderRequest::new("session-1", "opencode", "opencode", "default", "default")
                .with_structured_endpoint("http://127.0.0.1:45678");

        let launch = plan_opencode_launch(Some(&request)).expect("launch plan should resolve");

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::External);
        assert_eq!(launch.pty_program, None);
        assert!(launch.pty_args.is_empty());
        assert_eq!(
            launch.structured_endpoint.as_deref(),
            Some("http://127.0.0.1:45678"),
        );
    }

    #[test]
    fn injects_runtime_mcp_config_into_managed_launch() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-opencode-resolve-test-{}-mcp",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &path);
        std::env::set_var("CHARIOX_OPENCODE_PORT", reserve_unused_port().to_string());

        let request = LaunchProviderRequest::new(
            "session-1",
            "opencode",
            "opencode",
            "default",
            "anthropic/claude-sonnet-4",
        )
        .with_runtime_mcp_binding(RuntimeMcpBinding::new(
            "http://127.0.0.1:43120/mcp",
            "token-123",
        ));
        let launch = plan_opencode_launch(Some(&request)).expect("launch plan should resolve");

        std::env::remove_var("CHARIOX_OPENCODE_BIN");
        std::env::remove_var("CHARIOX_OPENCODE_PORT");
        let _ = fs::remove_file(&path);

        let config = launch
            .pty_env
            .get("OPENCODE_CONFIG_CONTENT")
            .expect("opencode config env should be set");
        assert!(config.contains("\"mcp\""));
        assert!(config.contains("http://127.0.0.1:43120/mcp"));
        assert!(config.contains("Bearer token-123"));
        assert!(config.contains("\"oauth\":false"));
        assert!(config.contains("\"timeout\":{\"execution\":300000}"));
    }

    #[test]
    fn runtime_mcp_launch_uses_isolated_opencode_server() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-opencode-resolve-test-{}-isolated-mcp",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &path);
        std::env::remove_var("CHARIOX_OPENCODE_ENDPOINT");
        std::env::remove_var("CHARIOX_OPENCODE_PORT");

        let request = LaunchProviderRequest::new(
            "session-1",
            "opencode",
            "opencode",
            "default",
            "anthropic/claude-sonnet-4",
        )
        .with_runtime_mcp_binding(RuntimeMcpBinding::new(
            "http://127.0.0.1:43120/mcp",
            "token-123",
        ));
        let launch = plan_opencode_launch(Some(&request)).expect("launch plan should resolve");

        std::env::remove_var("CHARIOX_OPENCODE_BIN");
        let _ = fs::remove_file(&path);

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::Managed);
        assert_eq!(launch.pty_args[0], "serve");
        assert_eq!(launch.pty_args[1], "--hostname");
        assert_eq!(launch.pty_args[2], "127.0.0.1");
        assert_eq!(launch.pty_args[3], "--port");
        assert!(launch
            .structured_endpoint
            .as_deref()
            .is_some_and(|endpoint| { endpoint.starts_with("http://127.0.0.1:") }));
        assert!(launch.pty_env.contains_key("OPENCODE_CONFIG_CONTENT"));
    }

    #[test]
    fn provider_runs_ignore_external_opencode_endpoint_override() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-opencode-resolve-test-{}-ignore-endpoint",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_OPENCODE_ENDPOINT", "http://127.0.0.1:43119");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &path);
        std::env::remove_var("CHARIOX_OPENCODE_PORT");

        let request = LaunchProviderRequest::new(
            "session-1",
            "opencode",
            "opencode",
            "default",
            "anthropic/claude-sonnet-4",
        )
        .with_runtime_mcp_binding(RuntimeMcpBinding::new(
            "http://127.0.0.1:43120/mcp",
            "token-123",
        ));
        let launch = plan_opencode_launch(Some(&request)).expect("provider run should resolve");

        std::env::remove_var("CHARIOX_OPENCODE_ENDPOINT");
        std::env::remove_var("CHARIOX_OPENCODE_BIN");
        let _ = fs::remove_file(&path);

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::Managed);
        assert_ne!(
            launch.structured_endpoint.as_deref(),
            Some("http://127.0.0.1:43119")
        );
    }

    #[test]
    fn injects_granted_mcp_config_into_managed_launch() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-opencode-resolve-test-{}-granted-mcp",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &path);
        let port = reserve_unused_port();
        std::env::set_var("CHARIOX_OPENCODE_PORT", port.to_string());

        let request = LaunchProviderRequest::new(
            "session-1",
            "opencode",
            "opencode",
            "default",
            "openai/gpt-5.3",
        )
        .with_mcp_servers(vec![CharioxMcpServerConfig::stdio(
            "browser",
            "npx",
            vec!["@playwright/mcp@latest".to_string()],
        )]);
        let launch = plan_opencode_launch(Some(&request)).expect("launch plan should resolve");

        std::env::remove_var("CHARIOX_OPENCODE_BIN");
        std::env::remove_var("CHARIOX_OPENCODE_PORT");
        let _ = fs::remove_file(&path);

        let config = launch
            .pty_env
            .get("OPENCODE_CONFIG_CONTENT")
            .expect("opencode config env should be set");
        assert!(config.contains("\"browser\""));
        assert!(config.contains("\"type\":\"local\""));
        assert!(config.contains("@playwright/mcp@latest"));
        assert!(!config.contains("\"chariox\""));
    }

    #[test]
    fn renders_granted_mcp_as_provider_facing_proxy_when_runtime_mcp_is_bound() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-opencode-resolve-test-{}-proxied-mcp",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &path);
        let port = reserve_unused_port();
        std::env::set_var("CHARIOX_OPENCODE_PORT", port.to_string());

        let request = LaunchProviderRequest::new(
            "session-1",
            "opencode",
            "opencode",
            "default",
            "openai/gpt-5.3",
        )
        .with_runtime_mcp_binding(RuntimeMcpBinding::new(
            "http://127.0.0.1:43120/mcp",
            "token-123",
        ))
        .with_mcp_servers(vec![CharioxMcpServerConfig::stdio(
            "browser",
            "npx",
            vec!["@playwright/mcp@latest".to_string()],
        )]);
        let launch = plan_opencode_launch(Some(&request)).expect("launch plan should resolve");

        std::env::remove_var("CHARIOX_OPENCODE_BIN");
        std::env::remove_var("CHARIOX_OPENCODE_PORT");
        let _ = fs::remove_file(&path);

        let config = launch
            .pty_env
            .get("OPENCODE_CONFIG_CONTENT")
            .expect("opencode config env should be set");
        assert!(config.contains("\"browser\""));
        assert!(config.contains("\"type\":\"remote\""));
        assert!(config.contains("http://127.0.0.1:43120/mcp/proxy/browser"));
        assert!(config.contains("Bearer token-123"));
        assert!(config.contains("\"oauth\":false"));
        assert!(config.contains("\"timeout\":{\"execution\":45000}"));
        assert!(!config.contains("@playwright/mcp@latest"));
    }

    #[test]
    fn plans_managed_workspace_live_sync_launch() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let path = std::env::temp_dir().join(format!(
            "chariox-opencode-resolve-test-{}-workspace-live-sync",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &path);
        let port = reserve_unused_port();
        std::env::set_var("CHARIOX_OPENCODE_PORT", port.to_string());
        let request = LaunchProviderRequest::new(
            "session-1",
            "opencode",
            "opencode",
            "default",
            "anthropic/claude-sonnet-4",
        )
        .with_workspace_live_sync_managed();

        let launch = plan_opencode_launch(Some(&request))
            .expect("workspace live sync launch should resolve");

        std::env::remove_var("CHARIOX_OPENCODE_BIN");
        std::env::remove_var("CHARIOX_OPENCODE_PORT");
        let _ = fs::remove_file(&path);

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::Managed);
        let planned_port = launch.pty_args[4]
            .parse::<u16>()
            .expect("port argument should be numeric");
        assert_eq!(
            launch.structured_endpoint.as_deref(),
            Some(format!("http://127.0.0.1:{planned_port}").as_str())
        );
    }

    #[test]
    fn plans_catalog_launch_without_explicit_opencode_port_override() {
        crate::test_support::isolated_env_test!();
        let _guard = env_guard();
        let previous_bin = std::env::var_os("CHARIOX_OPENCODE_BIN");
        let path = std::env::temp_dir().join(format!(
            "chariox-opencode-resolve-test-{}-managed-catalog-port",
            std::process::id()
        ));
        fs::write(&path, "#!/bin/sh\nsleep 60\n").expect("fixture should exist");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &path);
        let previous_port = std::env::var_os("CHARIOX_OPENCODE_PORT");
        std::env::remove_var("CHARIOX_OPENCODE_PORT");

        let launch = plan_opencode_launch(None).expect("managed catalog port should resolve");

        if let Some(previous_bin) = previous_bin {
            std::env::set_var("CHARIOX_OPENCODE_BIN", previous_bin);
        } else {
            std::env::remove_var("CHARIOX_OPENCODE_BIN");
        }
        let _ = fs::remove_file(&path);
        if let Some(previous_port) = previous_port {
            std::env::set_var("CHARIOX_OPENCODE_PORT", previous_port);
        } else {
            std::env::remove_var("CHARIOX_OPENCODE_PORT");
        }

        assert_eq!(launch.endpoint_mode, AgentEndpointMode::Managed);
        assert!(launch
            .structured_endpoint
            .as_deref()
            .is_some_and(|endpoint| endpoint.starts_with("http://127.0.0.1:")));
    }

    #[test]
    fn per_room_cli_env_overrides_opencode_binary_and_path() {
        let _guard = env_guard();
        let root = crate::test_support::TestTempDir::new("opencode-room-cli-pin");
        let dir_default = root.path().join("default");
        let dir_v1 = root.path().join("v1");
        let dir_v2 = root.path().join("v2");
        for dir in [&dir_default, &dir_v1, &dir_v2] {
            fs::create_dir_all(dir).unwrap();
        }
        let bin_default = dir_default.join("opencode");
        let bin_v1 = dir_v1.join("opencode");
        let bin_v2 = dir_v2.join("opencode");
        for bin in [&bin_default, &bin_v1, &bin_v2] {
            fs::write(bin, "#!/bin/sh\nexit 0\n").unwrap();
        }
        let previous = std::env::var_os("CHARIOX_OPENCODE_BIN");
        std::env::set_var("CHARIOX_OPENCODE_BIN", &bin_default);

        let mut req_path =
            LaunchProviderRequest::new("s1", "opencode", "opencode", "default", "openai/gpt-5");
        req_path.provider_cli_env = crate::provider::ProviderCliEnvironment::from_variables(&[(
            "PATH".into(),
            dir_v1.display().to_string(),
        )]);
        let launch_path = super::plan_opencode_launch_unlocked(Some(&req_path)).unwrap();
        assert_eq!(
            launch_path.pty_program.as_deref(),
            Some(bin_v1.to_string_lossy().as_ref())
        );

        let mut req_bin =
            LaunchProviderRequest::new("s2", "opencode", "opencode", "default", "openai/gpt-5");
        req_bin.provider_cli_env = crate::provider::ProviderCliEnvironment::from_variables(&[(
            "CHARIOX_OPENCODE_BIN".into(),
            bin_v2.display().to_string(),
        )]);
        let launch_bin = super::plan_opencode_launch_unlocked(Some(&req_bin)).unwrap();
        assert_eq!(
            launch_bin.pty_program.as_deref(),
            Some(bin_v2.to_string_lossy().as_ref())
        );

        let mut req_missing =
            LaunchProviderRequest::new("s3", "opencode", "opencode", "default", "openai/gpt-5");
        req_missing.provider_cli_env =
            crate::provider::ProviderCliEnvironment::from_variables(&[(
                "CHARIOX_OPENCODE_BIN".into(),
                root.path().join("missing/opencode").display().to_string(),
            )]);
        assert!(matches!(
            super::plan_opencode_launch_unlocked(Some(&req_missing)),
            Err(crate::error::DaemonError::ProviderExecutableNotFound { .. })
        ));

        let room_checkout = root.path().join("room-checkout");
        let rel_dir = room_checkout.join("node_modules/.bin");
        fs::create_dir_all(&rel_dir).unwrap();
        let rel_bin = rel_dir.join("opencode");
        fs::write(&rel_bin, "#!/bin/sh\nexit 0\n").unwrap();
        assert_ne!(std::env::current_dir().unwrap(), room_checkout);

        let mut req_rel_path =
            LaunchProviderRequest::new("s4", "opencode", "opencode", "default", "openai/gpt-5")
                .with_working_directory(room_checkout.clone());
        req_rel_path.provider_cli_env =
            crate::provider::ProviderCliEnvironment::from_variables(&[(
                "PATH".into(),
                "./node_modules/.bin:$PATH".into(),
            )]);
        let launch_rel_path = super::plan_opencode_launch_unlocked(Some(&req_rel_path)).unwrap();
        assert_eq!(
            launch_rel_path.pty_program.as_deref(),
            Some(rel_bin.to_string_lossy().as_ref())
        );

        let mut req_rel_bin =
            LaunchProviderRequest::new("s5", "opencode", "opencode", "default", "openai/gpt-5")
                .with_working_directory(room_checkout);
        req_rel_bin.provider_cli_env =
            crate::provider::ProviderCliEnvironment::from_variables(&[(
                "CHARIOX_OPENCODE_BIN".into(),
                "./node_modules/.bin/opencode".into(),
            )]);
        let launch_rel_bin = super::plan_opencode_launch_unlocked(Some(&req_rel_bin)).unwrap();
        assert_eq!(
            launch_rel_bin.pty_program.as_deref(),
            Some(rel_bin.to_string_lossy().as_ref())
        );

        match previous {
            Some(val) => std::env::set_var("CHARIOX_OPENCODE_BIN", val),
            None => std::env::remove_var("CHARIOX_OPENCODE_BIN"),
        }
    }

    #[cfg(unix)]
    #[test]
    fn row_2344_prefers_chariox_managed_opencode_2_over_older_1x_in_env_or_path() {
        use std::os::unix::fs::PermissionsExt as _;
        let _guard = env_guard();
        let root = crate::test_support::TestTempDir::new("opencode-row2344-managed-fallback");
        let home = root.path().join("home");
        let user_bin = home.join(".opencode/bin");
        let sys_bin = root.path().join("sysbin");
        let managed_bin = home.join(".local/share/chariox/providers/opencode/package/bin");
        for dir in [&user_bin, &sys_bin, &managed_bin] {
            fs::create_dir_all(dir).unwrap();
        }
        let user_v1 = user_bin.join("opencode");
        let sys_v1 = sys_bin.join("opencode");
        let managed_v2 = managed_bin.join("opencode");
        fs::write(&user_v1, "#!/bin/sh\nprintf '1.19.5\\n'\n").unwrap();
        fs::write(&sys_v1, "#!/bin/sh\nprintf '1.19.6\\n'\n").unwrap();
        fs::write(&managed_v2, "#!/bin/sh\nprintf 'opencode v2.6.7\\n'\n").unwrap();
        for bin in [&user_v1, &sys_v1, &managed_v2] {
            fs::set_permissions(bin, fs::Permissions::from_mode(0o755)).unwrap();
        }

        let prev_home = std::env::var_os("HOME");
        let prev_path = std::env::var_os("PATH");
        let prev_override = std::env::var_os("CHARIOX_OPENCODE_BIN");

        // 1. Inherited CHARIOX_OPENCODE_BIN pointing to 1.19.5 prefers managed 2.6.7.
        std::env::set_var("HOME", &home);
        std::env::set_var("PATH", &sys_bin);
        std::env::set_var("CHARIOX_OPENCODE_BIN", &user_v1);
        assert_eq!(
            super::resolve_opencode_executable_unlocked().unwrap(),
            managed_v2
        );

        // 2. Unset CHARIOX_OPENCODE_BIN with 1.19.6 in PATH and 1.19.5 in ~/.opencode/bin prefers managed 2.6.7.
        std::env::remove_var("CHARIOX_OPENCODE_BIN");
        assert_eq!(
            super::resolve_opencode_executable_unlocked().unwrap(),
            managed_v2
        );

        // 3. Without managed 2.6.7, still resolves 1.19.6 so require_opencode_2 gives the clear refusal.
        fs::remove_file(&managed_v2).unwrap();
        let resolved_old = super::resolve_opencode_executable_unlocked().unwrap();
        assert_eq!(resolved_old, sys_v1);
        assert!(super::require_opencode_2(&resolved_old).is_err());

        match prev_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
        match prev_path {
            Some(v) => std::env::set_var("PATH", v),
            None => std::env::remove_var("PATH"),
        }
        match prev_override {
            Some(v) => std::env::set_var("CHARIOX_OPENCODE_BIN", v),
            None => std::env::remove_var("CHARIOX_OPENCODE_BIN"),
        }
    }
}
