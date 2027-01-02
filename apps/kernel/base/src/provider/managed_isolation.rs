// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
#[cfg(target_os = "linux")]
use crate::runtime::bounded_process::BoundedCommandExt as _;
use std::collections::BTreeMap;
#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;

use crate::error::DaemonError;

use super::{AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun};

pub const MANAGED_PROVIDER_ISOLATION_ENV: &str = "CHARIOX_MANAGED_PROVIDER_ISOLATION";
pub const MANAGED_SLICE_SERVICE_ROOT_ENV: &str = "CHARIOX_MANAGED_SLICE_SERVICE_ROOT";
pub const MANAGED_SLICE_PUBLICATION_ROOT_ENV: &str = "CHARIOX_MANAGED_SLICE_PUBLICATION_ROOT";
#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
const CLAUDE_SANDBOX_ENV: &str = "IS_SANDBOX";
#[cfg(target_os = "linux")]
pub const MANAGED_PROVIDER_HOME_ENV: &str = "CHARIOX_MANAGED_PROVIDER_HOME";
pub const MANAGED_PROVIDER_ISOLATION_MARKER_ENV: &str = "CHARIOX_MANAGED_PROVIDER_ISOLATION_ACTIVE";
const MANAGED_WORKSPACE_ROOT_COUNT_ENV: &str = "CHARIOX_MANAGED_WORKSPACE_ROOT_COUNT";
const MANAGED_WORKSPACE_ROOT_ENV_PREFIX: &str = "CHARIOX_MANAGED_WORKSPACE_ROOT_";
#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
const MAX_MANAGED_WORKSPACE_ROOTS: usize = 128;
#[cfg(target_os = "linux")]
const MANAGED_PROTECTED_FILE_ENV_NAMES: &[&str] = &[
    "CHARIOX_MANAGED_VAULT_PATH",
    "CHARIOX_SLICE_DOCKER_BROKER_SOCKET",
    "CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE",
    "CHARIOX_MANAGED_BOOTSTRAP_PATH",
    "CHARIOX_MANAGED_BOOTSTRAP_RECEIPT",
    "CHARIOX_DISPOSABLE_WORKER_BOOTSTRAP_PATH",
    "CHARIOX_DISPOSABLE_WORKER_RECEIPT",
    "CHARIOX_DAEMON_SOCKET",
];
#[cfg(target_os = "linux")]
const MANAGED_EXACT_PROTECTED_FILE_ENV_NAMES: &[&str] = &[
    "CHARIOX_MANAGED_BOOTSTRAP_PATH",
    "CHARIOX_MANAGED_BOOTSTRAP_RECEIPT",
    "CHARIOX_DISPOSABLE_WORKER_BOOTSTRAP_PATH",
    "CHARIOX_DISPOSABLE_WORKER_RECEIPT",
];
#[cfg(target_os = "linux")]
const MANAGED_RUNTIME_USER_STARTUP_FILE_NAMES: &[&str] = &[
    ".bash_profile",
    ".bash_login",
    ".profile",
    ".bashrc",
    ".bash_logout",
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".zlogin",
    ".zlogout",
    ".kshrc",
    ".screenrc",
    ".xsession",
    ".xsessionrc",
    ".xinitrc",
    ".xprofile",
];
#[cfg(target_os = "linux")]
// Openbox is started by the host-side desktop lifecycle as the same runtime
// user. These files are command-bearing configuration, not a reason to mask
// the user's ordinary configuration or project tree wholesale.
const MANAGED_RUNTIME_USER_OPENBOX_FILE_NAMES: &[&str] = &[
    ".config/openbox/rc.xml",
    ".config/openbox/menu.xml",
    ".config/openbox/autostart",
];
#[cfg(target_os = "linux")]
const MANAGED_RUNTIME_USER_COMMAND_DIRECTORY_NAMES: &[&str] = &[
    ".config/openbox",
    ".config/autostart",
    ".config/systemd/user",
    ".config/environment.d",
    ".local/share/applications",
];

#[cfg(target_os = "linux")]
const BWRAP_PATH: &str = "/usr/bin/bwrap";
#[cfg(target_os = "linux")]
const MANAGED_PROVIDER_BWRAP_ENV: &str = "CHARIOX_MANAGED_PROVIDER_BWRAP";
const SANDBOX_HOME: &str = "/home/chariox";
const SANDBOX_ACCOUNT_ROOT: &str = "/home/chariox/.provider-account";
#[cfg(target_os = "linux")]
const SANDBOX_ACCESS_SOCKET: &str = "/run/chariox-agent-access.sock";
const SANDBOX_PREPARATION_HOME: &str = "/home/chariox/.chariox-preparation";

// These values are inherited from the kernel's process environment unless a
// provider launch explicitly supplies a replacement. They must never become
// ambient discovery credentials or host-side Git/SSH control knobs.
const AMBIENT_PROVIDER_CREDENTIAL_ENVIRONMENT: &[&str] = &[
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "SSH_AGENT_PID",
    "SSH_AUTH_SOCK",
    "SSH_CONFIG",
    "SSH_CONFIG_FILE",
    "SSH_KNOWN_HOSTS",
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
];

const CONTROL_ENVIRONMENT_NAMES: &[&str] = &[
    "CHARIOX_HOME",
    "CHARIOX_CLI",
    "CHARIOX_CLI_BIN",
    "CHARIOX_MANAGED_REPOSITORY_ROOT",
    "CHARIOX_KERNEL_HOST",
    "CHARIOX_KERNEL_PORT",
    "CHARIOX_ACCEPT_REMOTE_LEASES",
    "CHARIOX_KERNEL_RUNTIME_ROLE",
    "CHARIOX_REMOTE_LEASE_CAPACITY",
    "CHARIOX_LEASE_WORKER_HOME_CALLER",
    "CHARIOX_MANAGED_PROVIDER_TOPOLOGY",
    "CHARIOX_MANAGED_RELEASE_MANIFEST",
    "CHARIOX_MANAGED_KERNEL_BINARY",
    "CHARIOX_CAPABILITY_ISOLATION_ROOT",
    "CHARIOX_RELAY_TOKEN",
    "CHARIOX_CLOUD_RELAY_CONFIG_JSON",
    "CHARIOX_CLOUD_RELAY_CONFIG_PATH",
    "CHARIOX_KERNEL_LOCAL_AUTH_TOKEN",
    "CHARIOX_KERNEL_LOCAL_AUTH_TOKEN_FILE",
    "CHARIOX_SLICE_DOCKER_BROKER_SOCKET",
    "CHARIOX_SLICE_DOCKER_BROKER_FD",
    "CHARIOX_SLICE_DOCKER_BROKER_REQUIRED",
    "CHARIOX_MANAGED_BOOTSTRAP_PATH",
    "CHARIOX_MANAGED_BOOTSTRAP_RECEIPT",
    "CHARIOX_DISPOSABLE_WORKER_BOOTSTRAP_PATH",
    "CHARIOX_DISPOSABLE_WORKER_RECEIPT",
    "CHARIOX_MANAGED_PROVIDER_BWRAP",
    "CHARIOX_MANAGED_PROVIDER_HOME",
    "CHARIOX_MANAGED_PROVIDER_ISOLATION",
    MANAGED_PROVIDER_ISOLATION_MARKER_ENV,
    "CHARIOX_MANAGED_VAULT_PATH",
    crate::managed_bootstrap::MANAGED_KERNEL_PURPOSE_ENV,
    "CHARIOX_DAEMON_SOCKET",
    "CHARIOX_SLICE_ROOT",
    "CHARIOX_SLICE_PRIVATE_ROOT",
    MANAGED_SLICE_SERVICE_ROOT_ENV,
    MANAGED_SLICE_PUBLICATION_ROOT_ENV,
    "CHARIOX_MANAGED_RELEASE_SIGNATURE",
    "CHARIOX_MANAGED_RELEASE_PUBLIC_KEY",
    "CHARIOX_TRUSTED_BUILDER_PUBLIC_KEY",
];

// MP-08 / MP-11: also read on every platform by provider_account_environment_on_kernel.
const PROVIDER_ACCOUNT_PATH_ENVIRONMENT: &[&str] = &[
    "CODEX_HOME",
    "CLAUDE_CONFIG_DIR",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "XDG_RUNTIME_DIR",
    "OPENCODE_CONFIG_DIR",
    "CHARIOX_ANTIGRAVITY_GEMINI_DIR",
    "GEMINI_HOME",
    "GH_CONFIG_DIR",
];

pub fn managed_provider_isolation_required() -> bool {
    std::env::var(MANAGED_PROVIDER_ISOLATION_ENV)
        .ok()
        .is_some_and(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
}

pub fn managed_provider_control_env_remove() -> Vec<String> {
    let mut names = CONTROL_ENVIRONMENT_NAMES
        .iter()
        .map(|name| (*name).to_string())
        .collect::<Vec<_>>();
    names.extend([
        MANAGED_WORKSPACE_ROOT_COUNT_ENV.to_string(),
        "GIT_CONFIG_COUNT".to_string(),
        "GIT_CONFIG_PARAMETERS".to_string(),
    ]);
    names.extend(std::env::vars_os().filter_map(|(name, _)| {
        let name = name.into_string().ok()?;
        (name.starts_with(MANAGED_WORKSPACE_ROOT_ENV_PREFIX)
            || name.starts_with("GIT_CONFIG_KEY_")
            || name.starts_with("GIT_CONFIG_VALUE_"))
        .then_some(name)
    }));
    names.sort();
    names.dedup();
    names
}

pub fn managed_provider_isolation_env_remove() -> Vec<String> {
    let mut names = managed_provider_control_env_remove();
    #[cfg(target_os = "linux")]
    names.extend(
        PROVIDER_ACCOUNT_PATH_ENVIRONMENT
            .iter()
            .map(|name| (*name).to_string()),
    );
    names.sort();
    names.dedup();
    names
}

pub fn managed_provider_parent_credential_env_remove() -> &'static [&'static str] {
    AMBIENT_PROVIDER_CREDENTIAL_ENVIRONMENT
}

/// Replace the fixed managed-provider HOME with the durable worker
/// preparation HOME and mount that host directory into the namespace. The
/// marker is intentionally accepted only for the kernel-created preparation
/// directory shape; an arbitrary HOME must not cause a host directory to be
/// mounted into a provider sandbox.
pub fn apply_preparation_home_to_managed_launch(
    args: &mut Vec<String>,
    host_home: &Path,
    host_path: &str,
) -> Result<(), DaemonError> {
    let separator = args.iter().position(|arg| arg == "--");
    let managed = separator.is_some_and(|separator| {
        args[..separator]
            .windows(3)
            .any(|window| window == ["--setenv", MANAGED_PROVIDER_ISOLATION_MARKER_ENV, "1"])
    });
    if !managed {
        return Ok(());
    }
    let separator = separator.ok_or_else(|| {
        isolation_error("managed provider launch is missing its command separator")
    })?;

    let host_home = canonical_preparation_home(host_home)?;
    let host_home_text = host_home.display().to_string();
    let home = args[..separator]
        .windows(3)
        .position(|window| {
            window[0] == "--setenv"
                && window[1] == "HOME"
                && (matches!(window[2].as_str(), SANDBOX_HOME | SANDBOX_PREPARATION_HOME)
                    || window[2] == host_home_text)
        })
        .ok_or_else(|| isolation_error("managed provider launch is missing its HOME binding"))?;
    args[home + 2] = host_home_text.clone();

    if let Some(path) = args[..separator]
        .windows(3)
        .position(|window| window[0] == "--setenv" && window[1] == "PATH")
    {
        args[path + 2] = host_path.to_string();
    } else {
        args.splice(
            separator..separator,
            [
                "--setenv".to_string(),
                "PATH".to_string(),
                host_path.to_string(),
            ],
        );
    }

    let existing_binding = args[..separator].windows(3).position(|window| {
        (window[0] == "--bind" && window[2] == SANDBOX_PREPARATION_HOME)
            || (window[0] == "--bind" && window[1] == host_home_text && window[2] == host_home_text)
    });

    let mut mount = Vec::new();
    let mut ancestors = host_home.ancestors().collect::<Vec<_>>();
    ancestors.reverse();
    for ancestor in ancestors {
        if ancestor == Path::new("/")
            || args[..separator]
                .windows(2)
                .any(|window| window[0] == "--dir" && window[1] == ancestor.display().to_string())
        {
            continue;
        }
        mount.extend(["--dir".to_string(), ancestor.display().to_string()]);
    }
    if let Some(index) = existing_binding {
        args[index + 1] = host_home_text.clone();
        args[index + 2] = host_home_text;
        // A provider run restored from the previous synthetic namespace may
        // already have the bind, but not the parent directories for the
        // durable host pathname. Put any missing parents immediately before
        // the bind so bubblewrap sees them in order.
        args.splice(index..index, mount);
        return Ok(());
    }
    mount.extend(["--bind".to_string(), host_home_text.clone(), host_home_text]);
    args.splice(separator..separator, mount);
    Ok(())
}

/// Where a fresh provider child starts inside a managed launch.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FreshChildFolder {
    /// The namespace's empty `/tmp`: the child reads nothing of the workspace.
    Empty,
    /// The run's own folder: the child works on the files the person asked about.
    RunFolder,
}

/// The arguments of a fresh provider child. A managed launch keeps its bubblewrap prefix through
/// the provider program and starts in `folder`; an unmanaged one keeps its state confinement
/// prefix before the provider's own arguments and starts where the run does.
pub fn fresh_provider_child_args(
    current: &[String],
    provider_args: Vec<String>,
    folder: FreshChildFolder,
) -> Vec<String> {
    if let Some(mut prefix) = super::state_confinement::confinement_prefix_len(current) {
        if current.get(prefix.saturating_sub(1)).map(String::as_str)
            == Some("/usr/bin/sandbox-exec")
        {
            if let Some(fence_len) =
                super::workspace_write_fence::workspace_write_fence_prefix_len(&current[prefix..])
            {
                prefix += fence_len;
            }
        }
        let mut args = current[..prefix].to_vec();
        args.extend(provider_args);
        return args;
    }
    if let Some(prefix) = super::workspace_write_fence::workspace_write_fence_prefix_len(current) {
        let mut args = current[..prefix].to_vec();
        args.extend(provider_args);
        return args;
    }
    let separator = current.iter().position(|arg| arg == "--");
    let Some(separator) = separator.filter(|separator| {
        current[..*separator]
            .windows(3)
            .any(|window| window == ["--setenv", MANAGED_PROVIDER_ISOLATION_MARKER_ENV, "1"])
    }) else {
        return provider_args;
    };
    let mut prefix =
        super::antigravity_runtime::strip_antigravity_steer_hook_args(&current[..separator]);
    if folder == FreshChildFolder::Empty {
        if let Some(chdir) = prefix.iter().position(|arg| arg == "--chdir") {
            if let Some(directory) = prefix.get_mut(chdir + 1) {
                *directory = "/tmp".to_string();
            }
        }
    }
    prefix.extend(
        current[separator..current.len().min(separator + 2)]
            .iter()
            .cloned(),
    );
    prefix.extend(provider_args);
    prefix
}

pub fn is_kernel_preparation_home(path: &Path) -> bool {
    canonical_preparation_home(path).is_ok()
}

fn canonical_preparation_home(path: &Path) -> Result<PathBuf, DaemonError> {
    if !path.is_absolute() {
        return Err(isolation_error(
            "worker preparation HOME must be an absolute path",
        ));
    }
    let metadata = std::fs::symlink_metadata(path).map_err(|error| {
        isolation_error(format!(
            "worker preparation HOME could not be inspected: {error}"
        ))
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(isolation_error(
            "worker preparation HOME must be a real directory",
        ));
    }
    let preparation_root = path
        .parent()
        .ok_or_else(|| isolation_error("worker preparation HOME has no durable state parent"))?;
    let preparation_metadata = std::fs::symlink_metadata(preparation_root).map_err(|error| {
        isolation_error(format!(
            "worker preparation state root could not be inspected: {error}"
        ))
    })?;
    if preparation_metadata.file_type().is_symlink() || !preparation_metadata.is_dir() {
        return Err(isolation_error(
            "worker preparation state root must be a real directory",
        ));
    }
    let canonical = path.canonicalize().map_err(|error| {
        isolation_error(format!("worker preparation HOME is unavailable: {error}"))
    })?;
    let canonical_preparation_root = preparation_root.canonicalize().map_err(|error| {
        isolation_error(format!(
            "worker preparation state root is unavailable: {error}"
        ))
    })?;
    if canonical.parent() != Some(canonical_preparation_root.as_path()) {
        return Err(isolation_error(
            "worker preparation HOME has an inconsistent durable state parent",
        ));
    }
    let home_key = canonical.file_name().and_then(|name| name.to_str());
    if home_key
        .is_none_or(|name| name.len() != 64 || !name.bytes().all(|byte| byte.is_ascii_hexdigit()))
    {
        return Err(isolation_error(
            "worker preparation HOME is outside the durable project state boundary",
        ));
    }

    // Existing runs can still carry the former workspace-adjacent location;
    // keep accepting that exact boundary for rollback/restart. New setup runs
    // use the durable kernel state tree and must match its complete directory
    // shape, not just the hash-named leaf.
    match preparation_root.file_name().and_then(|name| name.to_str()) {
        Some(".chariox-project-environment") => return Ok(canonical),
        Some("project-environment-preparation") => {}
        _ => {
            return Err(isolation_error(
                "worker preparation HOME is outside the durable project state boundary",
            ))
        }
    }

    let state_root = preparation_root.parent().ok_or_else(|| {
        isolation_error("worker preparation state root has no kernel home parent")
    })?;
    let kernel_home = state_root
        .parent()
        .ok_or_else(|| isolation_error("worker preparation state root has no kernel home"))?;
    if state_root.file_name().and_then(|name| name.to_str()) != Some("state") {
        return Err(isolation_error(
            "worker preparation HOME is outside the durable kernel state boundary",
        ));
    }

    let canonical_state_root = canonical_preparation_directory(state_root, "kernel state root")?;
    let canonical_kernel_home = canonical_preparation_directory(kernel_home, "kernel home")?;
    if canonical_preparation_root.parent() != Some(canonical_state_root.as_path())
        || canonical_state_root.parent() != Some(canonical_kernel_home.as_path())
    {
        return Err(isolation_error(
            "worker preparation HOME has an inconsistent kernel state path",
        ));
    }

    validate_preparation_home_directory(&metadata, "worker preparation HOME", true)?;
    validate_preparation_home_directory(
        &preparation_metadata,
        "worker preparation state root",
        true,
    )?;
    let state_metadata = std::fs::symlink_metadata(state_root).map_err(|error| {
        isolation_error(format!("kernel state root could not be inspected: {error}"))
    })?;
    let kernel_metadata = std::fs::symlink_metadata(kernel_home)
        .map_err(|error| isolation_error(format!("kernel home could not be inspected: {error}")))?;
    validate_preparation_home_directory(&state_metadata, "kernel state root", false)?;
    validate_preparation_home_directory(&kernel_metadata, "kernel home", false)?;
    Ok(canonical)
}

fn canonical_preparation_directory(path: &Path, label: &str) -> Result<PathBuf, DaemonError> {
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| isolation_error(format!("{label} could not be inspected: {error}")))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(isolation_error(format!("{label} must be a real directory")));
    }
    path.canonicalize()
        .map_err(|error| isolation_error(format!("{label} could not be resolved: {error}")))
}

fn validate_preparation_home_directory(
    metadata: &std::fs::Metadata,
    label: &str,
    private: bool,
) -> Result<(), DaemonError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;

        if metadata.uid() != unsafe { libc::geteuid() } {
            return Err(isolation_error(format!(
                "{label} must be owned by the kernel user"
            )));
        }
        let mode = metadata.mode() & 0o777;
        if (private && mode != 0o700) || (!private && mode & 0o022 != 0) {
            return Err(isolation_error(format!("{label} has unsafe permissions")));
        }
    }
    #[cfg(not(unix))]
    let _ = (metadata, label, private);

    Ok(())
}

/// MP-08 / MP-10 / MP-11: recover host account roots from the existing
/// managed launch record, whose parent environment intentionally scrubs them.
pub fn provider_account_environment_on_kernel(
    run: &RuntimeProviderRun,
) -> BTreeMap<String, String> {
    let mut environment = run
        .pty_env()
        .iter()
        .filter(|(name, _)| PROVIDER_ACCOUNT_PATH_ENVIRONMENT.contains(&name.as_str()))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect::<BTreeMap<_, _>>();
    let args = run.pty_args();
    let separator = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    let options = &args[..separator];
    if !options
        .windows(3)
        .any(|args| args == ["--setenv", MANAGED_PROVIDER_ISOLATION_MARKER_ENV, "1"])
    {
        return environment;
    }
    for setting in options.windows(3).filter(|args| {
        args[0] == "--setenv" && PROVIDER_ACCOUNT_PATH_ENVIRONMENT.contains(&args[1].as_str())
    }) {
        let value = provider_reported_path_binding(run, &setting[2])
            .map(|(path, _)| path.display().to_string())
            .unwrap_or_else(|| setting[2].clone());
        environment.insert(setting[1].clone(), value);
    }
    environment
}

pub fn provider_reported_transcript_on_kernel(
    run: &RuntimeProviderRun,
    reported_path: &str,
) -> Option<super::reported_transcript_file::ProviderReportedTranscript> {
    let (path, confined) = provider_reported_path_binding(run, reported_path)?;
    super::reported_transcript_file::ProviderReportedTranscript::open(path, confined)
}

/// Where a transcript path the provider reported lives on this kernel, when the
/// run may read it; the file itself may not exist yet.
pub fn provider_reported_transcript_location(
    run: &RuntimeProviderRun,
    reported_path: &str,
) -> Option<PathBuf> {
    provider_reported_path_binding(run, reported_path).map(|(path, _)| path)
}

fn provider_reported_path_binding(
    run: &RuntimeProviderRun,
    reported_path: &str,
) -> Option<(PathBuf, bool)> {
    let reported_path = Path::new(reported_path);
    if super::visitor_place::shared_folder(run.provider_config_overrides()).is_some() {
        let agent_id = run.agent_instance_id()?;
        let place = super::visitor_place::VisitorPlace::of(run.session_id(), agent_id);
        let project_mount = Path::new(super::visitor_place::PROFILE_PROJECT_MOUNT);
        let (host_root, relative) = if let Ok(rel) = reported_path.strip_prefix(project_mount) {
            (
                place.existing_claude_project_dir()?.canonicalize().ok()?,
                rel,
            )
        } else {
            let profile = place.profile_path().canonicalize().ok()?;
            let profile_mount = Path::new(super::visitor_place::PROFILE_MOUNT);
            let rel = reported_path
                .strip_prefix(profile_mount)
                .or_else(|_| reported_path.strip_prefix(&profile))
                .ok()?;
            (profile, rel)
        };
        if relative.components().any(|component| {
            matches!(
                component,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        }) {
            return None;
        }
        return Some((host_root.join(relative), true));
    }
    let managed = run
        .pty_args()
        .windows(3)
        .any(|args| args == ["--setenv", MANAGED_PROVIDER_ISOLATION_MARKER_ENV, "1"]);
    if !managed {
        return Some((reported_path.to_path_buf(), false));
    }

    let args = run.pty_args();
    let separator = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    let (source, destination) = args[..separator]
        .windows(3)
        .filter(|args| matches!(args[0].as_str(), "--bind" | "--ro-bind"))
        .filter_map(|args| {
            let source = PathBuf::from(&args[1]);
            let destination = PathBuf::from(&args[2]);
            if !destination.starts_with(SANDBOX_ACCOUNT_ROOT) {
                return None;
            }
            if reported_path.starts_with(&destination) {
                Some((source, destination))
            } else if reported_path.starts_with(&source) {
                Some((source.clone(), source))
            } else {
                None
            }
        })
        .max_by_key(|(_, destination)| destination.components().count())?;
    let relative = reported_path.strip_prefix(&destination).ok()?;
    if relative.components().any(|component| {
        matches!(
            component,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    }) {
        return None;
    }
    Some((source.join(relative), true))
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn managed_slice_workspace_roots() -> Result<Vec<PathBuf>, DaemonError> {
    // These are trusted mounts for workspace data that lives below a masked
    // service-state tree. They are not the provider's filesystem allowlist:
    // the managed namespace keeps the ordinary host filesystem mounted and
    // only uses these roots to re-expose transferred data after masking.
    let Some(raw_count) = std::env::var_os(MANAGED_WORKSPACE_ROOT_COUNT_ENV) else {
        return Ok(Vec::new());
    };
    let raw_count = raw_count
        .into_string()
        .map_err(|_| isolation_error("managed workspace root count must be valid UTF-8"))?;
    let count = raw_count
        .parse::<usize>()
        .map_err(|_| isolation_error("managed workspace root count must be an unsigned integer"))?;
    if count > MAX_MANAGED_WORKSPACE_ROOTS {
        return Err(isolation_error(format!(
            "managed workspace root count exceeds {MAX_MANAGED_WORKSPACE_ROOTS}"
        )));
    }
    let mut roots = Vec::with_capacity(count);
    for index in 0..count {
        let name = format!("{MANAGED_WORKSPACE_ROOT_ENV_PREFIX}{index}");
        let value = std::env::var_os(&name)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| isolation_error(format!("managed workspace root {index} is missing")))?;
        let root = PathBuf::from(value);
        if !root.is_absolute() {
            return Err(isolation_error(format!(
                "managed workspace root {index} must be absolute"
            )));
        }
        if roots.iter().all(|existing| existing != &root) {
            roots.push(root);
        }
    }
    Ok(roots)
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn managed_private_temp_roots(process_temp_root: &Path) -> Vec<PathBuf> {
    let mut roots = vec![
        PathBuf::from("/tmp"),
        PathBuf::from("/var/tmp"),
        process_temp_root.to_path_buf(),
    ];
    roots.sort();
    roots.dedup();
    roots
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn managed_private_namespace_roots(process_temp_root: &Path) -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/run")];
    roots.extend(managed_private_temp_roots(process_temp_root));
    roots.sort();
    roots.dedup();
    roots
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn managed_configured_slice_service_root() -> Result<Option<PathBuf>, DaemonError> {
    configured_managed_boundary_directory(
        MANAGED_SLICE_SERVICE_ROOT_ENV,
        "managed slice service root",
    )
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn managed_configured_slice_publication_root() -> Result<Option<PathBuf>, DaemonError> {
    if let Some(raw) = std::env::var_os(MANAGED_SLICE_PUBLICATION_ROOT_ENV) {
        if raw.is_empty() {
            return Err(isolation_error(format!(
                "{MANAGED_SLICE_PUBLICATION_ROOT_ENV} must not be empty"
            )));
        }
        return Ok(Some(validate_boundary_directory(
            &PathBuf::from(raw),
            "managed slice publication root",
        )?));
    }

    // Keep the known host default safe if a pre-contract managed supervisor
    // starts this kernel without the explicit publication invariant. New
    // relocated deployments must set MANAGED_SLICE_PUBLICATION_ROOT_ENV;
    // transport socket topology is deliberately not policy here.
    let slice_root = std::env::var_os("CHARIOX_SLICE_ROOT")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    let Some(slice_root) = slice_root else {
        return Ok(None);
    };
    if slice_root != Path::new("/var/lib/chariox-slice-share/slices") {
        return Ok(None);
    }
    Ok(Some(validate_boundary_directory(
        &slice_root,
        "managed slice publication root",
    )?))
}

#[cfg(target_os = "linux")]
fn managed_protected_namespace_directories(extra: &[PathBuf]) -> Result<Vec<PathBuf>, DaemonError> {
    let mut paths = vec![PathBuf::from("/run")];
    paths.extend(crate::agent_temp::private_root());
    let chariox_home = if let Some(raw) = std::env::var_os("CHARIOX_HOME") {
        if raw.is_empty() {
            return Err(isolation_error("CHARIOX_HOME must not be empty"));
        }
        Some(validate_boundary_directory(
            &PathBuf::from(raw),
            "CHARIOX_HOME",
        )?)
    } else if let Some(raw) = std::env::var_os("HOME") {
        if raw.is_empty() {
            return Err(isolation_error("HOME must not be empty"));
        }
        let home = validate_boundary_directory(&PathBuf::from(raw), "HOME")?;
        Some(home.join(".chariox"))
    } else {
        None
    };

    if let Some(home) = chariox_home {
        if home.file_name() == Some(std::ffi::OsStr::new(".chariox")) {
            paths.push(validate_boundary_directory(&home, "managed Chariox state")?);
        } else {
            for relative in [
                ".chariox",
                "kernels",
                "state",
                "managed-context",
                "managed-runtime-auth",
                "managed",
                "sessions",
                "daemon",
                "machine",
            ] {
                paths.push(validate_boundary_directory(
                    &home.join(relative),
                    "managed Chariox state",
                )?);
            }
        }
    }

    for boundary in [
        managed_configured_slice_service_root()?,
        managed_configured_slice_publication_root()?,
    ]
    .into_iter()
    .flatten()
    {
        paths.push(boundary);
    }

    // Configured support roots are not a provider filesystem allowlist. The
    // ordinary root remains mounted, while trusted helper code is mounted
    // read-only below. The managed slice service boundary is handled above as
    // service state so only selected publication children are re-exposed.
    for name in [
        "CHARIOX_CAPABILITY_ISOLATION_ROOT",
        "CHARIOX_MANAGED_PROVIDER_HOME",
        "CHARIOX_SLICE_PRIVATE_ROOT",
    ] {
        if let Some(raw) = std::env::var_os(name) {
            if raw.is_empty() {
                return Err(isolation_error(format!("{name} must not be empty")));
            }
            paths.push(validate_boundary_directory(&PathBuf::from(raw), name)?);
        }
    }
    for name in MANAGED_PROTECTED_FILE_ENV_NAMES {
        let Some(raw) = std::env::var_os(name) else {
            continue;
        };
        if raw.is_empty() {
            return Err(isolation_error(format!("{name} must not be empty")));
        }
        let path = validate_control_file_path(&PathBuf::from(raw), name)?;
        if MANAGED_EXACT_PROTECTED_FILE_ENV_NAMES.contains(name) {
            continue;
        }
        if let Some(parent) = path.parent().map(Path::to_path_buf) {
            paths.push(parent.clone());
            if *name == "CHARIOX_SLICE_DOCKER_BROKER_SOCKET"
                && parent.file_name() == Some(std::ffi::OsStr::new("control"))
            {
                if let Some(private_root) = parent.parent() {
                    paths.push(private_root.to_path_buf());
                }
            }
        }
    }
    for path in extra {
        paths.push(validate_boundary_directory(
            path,
            "managed protected namespace directory",
        )?);
    }
    paths.sort_by_key(|path| path.components().count());
    paths.dedup();
    let mut compact = Vec::with_capacity(paths.len());
    for path in paths {
        if path == Path::new("/") || compact.iter().any(|parent| path.starts_with(parent)) {
            continue;
        }
        compact.push(path);
    }
    Ok(compact)
}

#[cfg(target_os = "linux")]
fn managed_protected_namespace_files() -> Result<Vec<PathBuf>, DaemonError> {
    let mut files = Vec::new();
    for name in MANAGED_PROTECTED_FILE_ENV_NAMES {
        let Some(raw) = std::env::var_os(name) else {
            continue;
        };
        if raw.is_empty() {
            return Err(isolation_error(format!("{name} must not be empty")));
        }
        let path = validate_control_file_path(&PathBuf::from(raw), name)?;
        if path.parent() == Some(Path::new("/"))
            || MANAGED_EXACT_PROTECTED_FILE_ENV_NAMES.contains(name)
        {
            files.push(path);
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

#[cfg(target_os = "linux")]
fn managed_runtime_user_home() -> Result<Option<PathBuf>, DaemonError> {
    let Some(raw) = std::env::var_os("HOME") else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Err(isolation_error("HOME must not be empty"));
    }
    Ok(Some(canonical_directory(
        &PathBuf::from(raw),
        "managed runtime user HOME",
    )?))
}

#[cfg(target_os = "linux")]
fn managed_runtime_user_files_for_home(home: &Path, names: &[&str]) -> Vec<PathBuf> {
    if !home.is_absolute() || home == Path::new("/") {
        return Vec::new();
    }
    names.iter().map(|name| home.join(name)).collect()
}

#[cfg(target_os = "linux")]
#[cfg(test)]
fn managed_runtime_user_startup_files() -> Result<Vec<PathBuf>, DaemonError> {
    Ok(managed_runtime_user_home()?
        .as_deref()
        .map(|home| {
            managed_runtime_user_files_for_home(home, MANAGED_RUNTIME_USER_STARTUP_FILE_NAMES)
        })
        .unwrap_or_default())
}

#[cfg(target_os = "linux")]
#[cfg(test)]
fn managed_runtime_user_openbox_files() -> Result<Vec<PathBuf>, DaemonError> {
    Ok(managed_runtime_user_home()?
        .as_deref()
        .map(|home| {
            managed_runtime_user_files_for_home(home, MANAGED_RUNTIME_USER_OPENBOX_FILE_NAMES)
        })
        .unwrap_or_default())
}

#[cfg(target_os = "linux")]
fn managed_runtime_command_roots() -> Result<Vec<PathBuf>, DaemonError> {
    let Some(home) = managed_runtime_user_home()? else {
        return Ok(Vec::new());
    };
    MANAGED_RUNTIME_USER_COMMAND_DIRECTORY_NAMES
        .iter()
        .map(|relative| {
            validate_boundary_directory(&home.join(relative), "runtime user command directory")
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn append_managed_runtime_user_openbox_boundary(
    args: &mut Vec<String>,
    home: &Path,
    created: &mut BTreeSet<PathBuf>,
) -> Result<(), DaemonError> {
    let config = home.join(".config");
    append_managed_runtime_user_anchor(args, &config, "runtime user .config", created)?;
    let local = home.join(".local");
    append_managed_runtime_user_anchor(args, &local, "runtime user .local", created)?;
    for relative in MANAGED_RUNTIME_USER_COMMAND_DIRECTORY_NAMES {
        let command_directory =
            validate_boundary_directory(&home.join(relative), "runtime user command directory")?;
        append_directory(args, &command_directory, created);
        args.extend([
            "--tmpfs".to_string(),
            command_directory.display().to_string(),
        ]);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn append_managed_runtime_nss_boundary(
    args: &mut Vec<String>,
    home: &Path,
    created: &mut BTreeSet<PathBuf>,
) -> Result<(), DaemonError> {
    let nss =
        validate_boundary_directory(&home.join(".local/share/pki/nssdb"), "runtime NSS alias")?;
    append_directory(args, &nss, created);
    args.extend(["--tmpfs".to_string(), nss.display().to_string()]);
    Ok(())
}

#[cfg(target_os = "linux")]
fn append_managed_runtime_user_anchor(
    args: &mut Vec<String>,
    path: &Path,
    label: &str,
    created: &mut BTreeSet<PathBuf>,
) -> Result<(), DaemonError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => {
            let path = canonical_directory(path, label)?;
            // A same-path bind makes the ancestor a mountpoint. The provider
            // can still modify ordinary entries below it, but cannot rename
            // the ancestor underneath protected command directories.
            append_bind(args, &path, &path, created);
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            append_directory(args, path, created);
            // A missing anchor must become a mountpoint, not merely a
            // namespace-created directory. Otherwise the provider can rename
            // it and recreate the path in the writable root below.
            args.extend(["--tmpfs".to_string(), path.display().to_string()]);
        }
        Err(error) => {
            return Err(isolation_error(format!(
                "failed to inspect {label}: {error}"
            )));
        }
    }
    Ok(())
}

#[cfg(target_os = "linux")]
/// MP-08 / MP-10 / MP-11: `skill_cache_roots` are the authenticated current
/// execution's kernel-materialized Skills; no other execution's cache is exposed.
fn managed_trusted_read_only_paths(
    skill_cache_roots: &[PathBuf],
) -> Result<Vec<PathBuf>, DaemonError> {
    let mut candidates = skill_cache_roots.to_vec();
    let default_slice_root = Path::new("/opt/chariox-slice");
    if default_slice_root.exists() {
        candidates.push(default_slice_root.to_path_buf());
    }
    if let Some(raw) = std::env::var_os("CHARIOX_SLICE_ROOT") {
        if raw.is_empty() {
            return Err(isolation_error("CHARIOX_SLICE_ROOT must not be empty"));
        }
        let path = PathBuf::from(raw);
        if !path.is_absolute() {
            return Err(isolation_error("CHARIOX_SLICE_ROOT must be absolute"));
        }
        if managed_configured_slice_publication_root()?.as_deref() != Some(path.as_path()) {
            candidates.push(path);
        }
    }
    if let Some(raw) = std::env::var_os(MANAGED_PROVIDER_BWRAP_ENV) {
        if raw.is_empty() {
            return Err(isolation_error(format!(
                "{MANAGED_PROVIDER_BWRAP_ENV} must not be empty"
            )));
        }
        let path = PathBuf::from(raw);
        if !path.is_absolute() {
            return Err(isolation_error(
                "CHARIOX_MANAGED_PROVIDER_BWRAP must be absolute",
            ));
        }
        candidates.push(path);
    }

    let mut paths = candidates
        .into_iter()
        .map(|path| {
            if path.is_dir() {
                canonical_directory(&path, "managed trusted runtime directory")
            } else {
                canonical_file(&path, "managed trusted runtime file")
            }
        })
        .collect::<Result<Vec<_>, _>>()?;
    paths.sort_by_key(|path| path.components().count());
    paths.dedup();
    let mut compact = Vec::with_capacity(paths.len());
    for path in paths {
        if path == Path::new("/") || compact.iter().any(|parent| path.starts_with(parent)) {
            continue;
        }
        compact.push(path);
    }
    Ok(compact)
}

#[cfg(target_os = "linux")]
fn append_managed_protected_namespace_directories(
    args: &mut Vec<String>,
    directories: &[PathBuf],
    created: &mut BTreeSet<PathBuf>,
) {
    for directory in directories {
        // /run is masked while the root namespace is assembled, before
        // resolver and current-run runtime paths are re-exposed. Reapplying
        // a tmpfs here would hide those legitimate later bindings.
        if directory == Path::new("/run") {
            continue;
        }
        // A masked ancestor already hides this path; masking it again would
        // recreate it inside the ancestor's otherwise empty mask.
        if directories.iter().any(|ancestor| {
            ancestor != directory
                && ancestor != Path::new("/run")
                && directory.starts_with(ancestor)
        }) {
            continue;
        }
        append_directory(args, directory, created);
        args.extend(["--tmpfs".to_string(), directory.display().to_string()]);
    }
}

// A file inside a masked directory is already hidden; masking it again would
// recreate its path inside the otherwise empty mask. /run is not re-masked.
#[cfg(target_os = "linux")]
fn protected_files_outside_masked_directories(
    files: &[PathBuf],
    directories: &[PathBuf],
) -> Vec<PathBuf> {
    files
        .iter()
        .filter(|file| {
            !directories
                .iter()
                .any(|directory| directory != Path::new("/run") && file.starts_with(directory))
        })
        .cloned()
        .collect()
}

#[cfg(target_os = "linux")]
fn append_managed_protected_namespace_files(
    args: &mut Vec<String>,
    files: &[PathBuf],
    created: &mut BTreeSet<PathBuf>,
) {
    for file in files {
        append_directory(args, file.parent().unwrap_or(Path::new("/")), created);
        args.extend([
            "--ro-bind".to_string(),
            "/dev/null".to_string(),
            file.display().to_string(),
        ]);
    }
}

#[cfg(target_os = "linux")]
fn append_managed_protected_namespace_file_parent_anchors(
    args: &mut Vec<String>,
    files: &[PathBuf],
    protected_directories: &[PathBuf],
    created: &mut BTreeSet<PathBuf>,
) {
    let mut parents = files
        .iter()
        .filter_map(|file| file.parent())
        .filter(|parent| *parent != Path::new("/"))
        .filter(|parent| {
            !protected_directories
                .iter()
                .any(|protected| parent.starts_with(protected))
        })
        .map(Path::to_path_buf)
        .collect::<Vec<_>>();
    parents.sort();
    parents.dedup();
    for parent in parents {
        // Keep a writable shared parent stable without hiding unrelated user
        // workspaces below it. Exact control-file masks are applied after all
        // protected child directories have been hidden.
        append_bind(args, &parent, &parent, created);
    }
}

#[cfg(target_os = "linux")]
fn append_managed_trusted_read_only_paths(
    args: &mut Vec<String>,
    paths: &[PathBuf],
    created: &mut BTreeSet<PathBuf>,
) {
    for path in paths {
        append_read_only_bind(args, path, path, created);
    }
}

pub fn apply_managed_provider_isolation(
    mut launch: ProviderLaunchResult,
    request: &LaunchProviderRequest,
) -> Result<ProviderLaunchResult, DaemonError> {
    // Everything the kernel starts for the agent writes its scratch in the
    // agent's own folder; it joins the launch before the launch is confined, so
    // the confinement keeps it reachable wherever the kernel home lies.
    let agent_temp = crate::agent_temp::attach_environment(
        &request.session_id,
        request.agent_id.as_deref(),
        &mut launch.pty_env,
    )?;
    let visitors_shared_folder =
        super::visitor_place::shared_folder(&request.provider_config_overrides);
    if visitors_shared_folder.is_some() && managed_provider_isolation_required() {
        return Err(isolation_error(
            "an agent cannot be kept to a visitor's own place on this kernel",
        ));
    }
    if !managed_provider_isolation_required() {
        if let Some(working_directory) = request.working_directory.as_deref() {
            let reexposed: Vec<_> = super::visitor_place::authorized_working_directory(request)?
                .into_iter()
                .collect();
            crate::git_worktree_placement::preflight_working_directory(
                working_directory,
                "provider launch",
                false,
                &reexposed,
            )?;
        }
        let mut environment_remove = managed_provider_control_env_remove();
        environment_remove.extend(launch.pty_env.keys().filter_map(|name| {
            (name.starts_with("GIT_CONFIG_KEY_") || name.starts_with("GIT_CONFIG_VALUE_"))
                .then_some(name.clone())
        }));
        environment_remove.sort();
        environment_remove.dedup();
        for name in environment_remove {
            launch.pty_env.remove(&name);
            if !launch.pty_env_remove.iter().any(|value| value == &name) {
                launch.pty_env_remove.push(name);
            }
        }
        launch.pty_env_remove.sort();
        launch.pty_env_remove.dedup();
        if let Some(shared) = visitors_shared_folder {
            return super::visitor_place::fence(launch, request, shared);
        }
        let mut shared = request.skill_cache_roots.clone();
        let covered = |path: &Path| super::state_confinement::covers(path);
        if let Some((cli, socket)) = agent_cli(request) {
            launch
                .pty_env_remove
                .retain(|name| name != "CHARIOX_CLI" && name != "CHARIOX_DAEMON_SOCKET");
            let (named, bound) = reachable_command(cli, covered);
            launch
                .pty_env
                .insert("CHARIOX_CLI".into(), named.display().to_string());
            launch
                .pty_env
                .insert("CHARIOX_DAEMON_SOCKET".into(), socket.display().to_string());
            shared.extend(bound);
            shared.push(socket.to_path_buf());
        }
        shared.extend(
            chariox_command(request)
                .filter(|(file, named)| covered(file) || covered(named))
                .map(|(file, _)| file),
        );
        return super::state_confinement::confine_launch(launch, &shared);
    }

    let Some(program) = launch.pty_program.take() else {
        if launch.endpoint_mode == AgentEndpointMode::External {
            return Err(isolation_error(
                "managed kernels reject provider endpoints that are not launched inside the managed isolation boundary",
            ));
        }
        return Err(isolation_error(
            "managed provider launch did not expose an executable",
        ));
    };

    #[cfg(not(target_os = "linux"))]
    {
        let _ = (program, request, agent_temp);
        Err(isolation_error(
            "managed provider isolation is only supported on Linux",
        ))
    }

    #[cfg(target_os = "linux")]
    {
        let bubblewrap = managed_bubblewrap_binary()?;
        let provider_home = managed_provider_home()?;
        let workspace_roots = managed_workspace_roots(request)?;
        let working_directory = managed_working_directory(request, &workspace_roots)?;
        let runtime_roots = managed_runtime_roots(&launch)?;
        let inherited_github = managed_inherited_github_config(&provider_home, &launch.pty_env)?;
        let account_bindings = managed_account_bindings(&mut launch.pty_env)?;
        if let Some(directory) = inherited_github {
            launch
                .pty_env
                .insert("GH_CONFIG_DIR".to_string(), directory);
        }
        let program = rewrite_managed_program_path(&program, &provider_home, &account_bindings);
        let prompt_attachment_root = managed_prompt_attachment_root(request)?;
        let protected_namespace_roots = managed_protected_namespace_directories(&[])?;
        let protected_namespace_files = managed_protected_namespace_files()?;
        // The provider runs with the outer service user's uid in the user
        // namespace. Keep that user's ordinary home available, but protect
        // only the shell/Screen/Openbox startup files that later host-side
        // lifecycle commands would execute.
        let runtime_user_home = managed_runtime_user_home()?;
        let runtime_user_startup_files = runtime_user_home
            .as_deref()
            .map(|home| {
                managed_runtime_user_files_for_home(home, MANAGED_RUNTIME_USER_STARTUP_FILE_NAMES)
            })
            .unwrap_or_default();
        let runtime_user_openbox_files = runtime_user_home
            .as_deref()
            .map(|home| {
                managed_runtime_user_files_for_home(home, MANAGED_RUNTIME_USER_OPENBOX_FILE_NAMES)
            })
            .unwrap_or_default();
        let trusted_read_only_paths = managed_trusted_read_only_paths(&request.skill_cache_roots)?;
        let workflow_instructions = validate_boundary_directory(
            &crate::config::DaemonConfig::workflow_instruction_mount(),
            "workflow instruction directory",
        )?;
        let runtime_command_roots = managed_runtime_command_roots()?;

        let resolver = managed_resolver_binding()?;
        let (mut args, mut created_directories) =
            managed_namespace_args(resolver.as_deref(), Path::exists, None);
        // Ordinary workspaces may contain runtime control paths. Bind them
        // before protection so a home-root repository cannot cover the masks.
        // A selected path below the synthetic provider HOME is the exception:
        // bind it after provider_home has been mounted or that parent mount
        // would hide the selected workspace. Protection is still applied
        // after both mounts, so .chariox and other control state stay hidden.
        let provider_home_workspace_roots = managed_provider_home_workspace_roots(
            &workspace_roots,
            &protected_namespace_roots,
            &trusted_read_only_paths,
            &runtime_command_roots,
        );
        let early_workspace_roots = workspace_roots
            .iter()
            .filter(|root| {
                !provider_home_workspace_roots.contains(root)
                    && (root.as_path() == Path::new("/home")
                        || managed_workspace_root_requires_rebind(
                            root,
                            &protected_namespace_roots,
                            &trusted_read_only_paths,
                        ))
                    && !managed_workspace_root_binds_after_protection(
                        root,
                        &protected_namespace_roots,
                        &trusted_read_only_paths,
                        &runtime_command_roots,
                    )
            })
            .collect::<Vec<_>>();
        for root in &early_workspace_roots {
            append_bind(&mut args, root, root, &mut created_directories);
        }
        append_directory(&mut args, Path::new(SANDBOX_HOME), &mut created_directories);
        append_bind(
            &mut args,
            &provider_home,
            Path::new(SANDBOX_HOME),
            &mut created_directories,
        );
        for root in &provider_home_workspace_roots {
            append_bind(&mut args, root, root, &mut created_directories);
        }
        append_directory(
            &mut args,
            Path::new(SANDBOX_ACCOUNT_ROOT),
            &mut created_directories,
        );
        for (source, destination) in &account_bindings {
            append_bind(&mut args, source, destination, &mut created_directories);
        }
        let mut protected_directories = protected_namespace_roots.clone();
        protected_directories.push(provider_home.clone());
        protected_directories.extend(account_bindings.iter().map(|(source, _)| source.clone()));
        // Shared browser upload staging (`~/.cache/chariox-prompt-attachments`) holds files for
        // all Rooms and agents; hide it from every provider run and expose only files staged into
        // the target agent's own `<session>/<agent>` attachment folder.
        if let Some(home) = runtime_user_home.as_deref() {
            let upload_cache =
                crate::provider::prompt_attachments::prompt_upload_cache_root_for_home(home);
            if let Ok(validated) = validate_boundary_directory(&upload_cache, "prompt upload cache")
            {
                protected_directories.push(validated);
            } else if let Ok(canonical) = std::fs::canonicalize(&upload_cache) {
                if canonical.is_dir() && canonical != Path::new("/") {
                    protected_directories.push(canonical);
                }
            }
        }
        // Mask the parent prompt-attachments directory holding all Rooms/agents, then re-bind
        // only this agent's own `<room>/<agent>` subfolder read-only below.
        let prompt_attachment_base =
            crate::boundary_helpers::prompt_attachment_materialization::inline_prompt_attachment_base();
        if let Ok(canonical) = std::fs::canonicalize(&prompt_attachment_base) {
            if canonical.is_dir() && canonical != Path::new("/") {
                protected_directories.push(canonical);
            }
        }
        append_managed_protected_namespace_file_parent_anchors(
            &mut args,
            &protected_namespace_files,
            &protected_directories,
            &mut created_directories,
        );
        append_managed_protected_namespace_directories(
            &mut args,
            &protected_directories,
            &mut created_directories,
        );
        append_managed_protected_namespace_files(
            &mut args,
            &protected_files_outside_masked_directories(
                &protected_namespace_files,
                &protected_directories,
            ),
            &mut created_directories,
        );
        append_managed_protected_namespace_files(
            &mut args,
            &runtime_user_startup_files,
            &mut created_directories,
        );
        if let Some(home) = runtime_user_home.as_deref() {
            append_managed_runtime_user_openbox_boundary(
                &mut args,
                home,
                &mut created_directories,
            )?;
        }
        append_managed_protected_namespace_files(
            &mut args,
            &runtime_user_openbox_files,
            &mut created_directories,
        );
        append_managed_trusted_read_only_paths(
            &mut args,
            &trusted_read_only_paths,
            &mut created_directories,
        );
        for root in runtime_roots {
            append_bind(&mut args, &root, &root, &mut created_directories);
        }
        for root in &workspace_roots {
            if !early_workspace_roots.contains(&root)
                && !provider_home_workspace_roots.contains(root)
                && (managed_workspace_root_requires_rebind(
                    root,
                    &protected_namespace_roots,
                    &trusted_read_only_paths,
                ) || runtime_command_roots
                    .iter()
                    .any(|command| root.starts_with(command)))
            {
                append_bind(&mut args, root, root, &mut created_directories);
            }
        }
        if workflow_instructions.is_dir() {
            append_managed_trusted_read_only_paths(
                &mut args,
                &[workflow_instructions],
                &mut created_directories,
            );
        }

        if let Some(root) = prompt_attachment_root.as_deref() {
            append_read_only_bind(&mut args, root, root, &mut created_directories);
        }

        if let Some(directory) = agent_temp {
            append_bind(&mut args, &directory, &directory, &mut created_directories);
        }

        // Runtime and late workspace binds must not re-expose the browser's
        // private NSS alias. Keep this mask after every filesystem rebind.
        if std::env::var_os("CHARIOX_SLICE_PRIVATE_ROOT").is_some() {
            if let Some(home) = runtime_user_home.as_deref() {
                append_managed_runtime_nss_boundary(&mut args, home, &mut created_directories)?;
            }
        }

        let mut environment_remove = managed_provider_isolation_env_remove();
        environment_remove.extend(launch.pty_env.keys().filter_map(|name| {
            (name.starts_with("GIT_CONFIG_KEY_") || name.starts_with("GIT_CONFIG_VALUE_"))
                .then_some(name.clone())
        }));
        environment_remove.sort();
        environment_remove.dedup();
        let account_environment = PROVIDER_ACCOUNT_PATH_ENVIRONMENT
            .iter()
            .filter_map(|name| {
                launch
                    .pty_env
                    .get(*name)
                    .map(|value| ((*name).to_string(), value.clone()))
            })
            .collect::<Vec<_>>();
        for name in environment_remove {
            args.extend(["--unsetenv".to_string(), name.clone()]);
            launch.pty_env.remove(&name);
            if !launch.pty_env_remove.iter().any(|value| value == &name) {
                launch.pty_env_remove.push(name);
            }
        }
        // Account paths are scrubbed from the inherited kernel environment,
        // then restored only to their validated, namespace-local destinations.
        // This keeps an inherited XDG_RUNTIME_DIR (or provider-specific home)
        // from pointing back into the host while preserving the account
        // binding requested by the launch.
        for (name, value) in account_environment {
            args.extend(["--setenv".to_string(), name, value]);
        }
        // After the scrub: the control set also names the isolation marker.
        append_managed_namespace_environment(&mut args, request);
        let private_roots = managed_private_namespace_roots(&std::env::temp_dir());
        let covered =
            |path: &Path| managed_folder_covers(path, &protected_directories, &private_roots);
        if let Some((cli, socket)) = agent_cli(request) {
            let (named, bound) = reachable_command(cli, covered);
            if let Some(file) = bound {
                append_read_only_bind(&mut args, &file, &file, &mut created_directories);
            }
            append_read_only_bind(
                &mut args,
                socket,
                Path::new(SANDBOX_ACCESS_SOCKET),
                &mut created_directories,
            );
            args.extend([
                "--setenv".into(),
                "CHARIOX_CLI".into(),
                named.display().to_string(),
            ]);
            args.extend([
                "--setenv".into(),
                "CHARIOX_DAEMON_SOCKET".into(),
                SANDBOX_ACCESS_SOCKET.into(),
            ]);
        }
        if let Some((file, named)) =
            chariox_command(request).filter(|(file, named)| covered(file) || covered(named))
        {
            append_read_only_bind(&mut args, &file, &named, &mut created_directories);
        }
        append_managed_git_safe_directory_environment(&mut args, &workspace_roots);
        args.extend([
            "--chdir".to_string(),
            working_directory.display().to_string(),
            "--".to_string(),
            program,
        ]);
        args.append(&mut launch.pty_args);

        launch.pty_program = Some(bubblewrap.display().to_string());
        launch.pty_args = args;
        // Provider-account utilities use the synthetic sandbox home, which
        // does not exist until bubblewrap assembles the namespace. Ordinary
        // runs keep the real workspace as both the process cwd and the
        // provider protocol cwd so turns do not fall back to /tmp.
        launch.working_directory = Some(managed_launch_working_directory(
            request,
            &provider_home,
            &working_directory,
        ));
        launch.process_label = format!("{}:managed-isolated", launch.process_label);
        Ok(launch)
    }
}

fn agent_cli(request: &LaunchProviderRequest) -> Option<(PathBuf, &Path)> {
    use std::os::unix::fs::FileTypeExt;

    let socket = request.local_access_socket.as_deref()?;
    if !socket.metadata().ok()?.file_type().is_socket() {
        return None;
    }
    Some((chariox_cli_executable()?, socket))
}

/// The `chariox` command a credentialed process's PATH names, and the file it runs.
/// The kernel finds the command where it is installed, but the process's namespace
/// may mask that folder (a host home, the kernel's private state): the file is bound
/// in read-only at the name, so `chariox` runs by name inside it too.
fn chariox_command(request: &LaunchProviderRequest) -> Option<(PathBuf, PathBuf)> {
    if !request.chariox_command {
        return None;
    }
    let named = chariox_cli_command()?;
    Some((named.canonicalize().ok()?, named))
}

/// How a confined process names the `chariox` command `cli`, and the file to bind in
/// for it. A process that sees the folder of the command follows its lasting name
/// through every update. A file bound in is the one of today for as long as the
/// process lives, so only a command in a `covered` folder is.
fn reachable_command(cli: PathBuf, covered: impl Fn(&Path) -> bool) -> (PathBuf, Option<PathBuf>) {
    let named = chariox_cli_command().unwrap_or_else(|| cli.clone());
    if covered(&cli) || covered(&named) {
        (cli.clone(), Some(cli))
    } else {
        (named, None)
    }
}

/// Whether a managed process has something else at `path` than the kernel: the folders
/// of other homes, temporary files and service sockets start empty, private ones are masked.
#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn managed_folder_covers(path: &Path, protected: &[PathBuf], private: &[PathBuf]) -> bool {
    path.starts_with("/home")
        || protected
            .iter()
            .chain(private)
            .any(|folder| path.starts_with(folder))
}

/// The `chariox` command with every link resolved: the file a sandbox binds in.
pub fn chariox_cli_executable() -> Option<PathBuf> {
    chariox_cli_command()?.canonicalize().ok()
}

/// The `chariox` command an agent's shell runs, as the install names it:
/// `CHARIOX_CLI_BIN` when set (an override), otherwise the `chariox` that sits
/// beside the running kernel program (a release bundle's bin/), by a name that
/// lasts across updates. A link is kept as a link, so the folder that names the
/// command is the folder for PATH.
pub fn chariox_cli_command() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("CHARIOX_CLI_BIN") {
        return runnable(PathBuf::from(path));
    }
    chariox_cli_beside(&std::env::current_exe().ok()?)
}

pub fn chariox_cli_beside(kernel: &Path) -> Option<PathBuf> {
    let bin = kernel.parent()?;
    // In a folder no agent sees, the file itself is bound in, and only by its own name.
    lasting_bin(bin)
        .filter(|_| !super::state_confinement::covers(bin))
        .into_iter()
        .chain([bin.to_path_buf()])
        .find_map(|bin| {
            ["chariox", "chariox-cli"]
                .into_iter()
                .find_map(|name| runnable(bin.join(name)))
        })
}

/// An installed kernel runs from `<root>/releases/<release>/bin`, and every update
/// moves the link `<root>/current` to the next release. An agent outlives the
/// release it started with, so it is given `<root>/current/bin`.
fn lasting_bin(bin: &Path) -> Option<PathBuf> {
    let releases = bin.parent()?.parent()?;
    if bin.file_name()? != "bin" || releases.file_name()? != "releases" {
        return None;
    }
    let current = releases.parent()?.join("current");
    let target = std::fs::read_link(&current).ok()?;
    (target.parent() == Some(Path::new("releases")) && target.file_name().is_some())
        .then(|| current.join("bin"))
}

fn runnable(path: PathBuf) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;

    let metadata = path.metadata().ok()?;
    (metadata.is_file() && metadata.permissions().mode() & 0o111 != 0).then_some(path)
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn managed_launch_working_directory(
    request: &LaunchProviderRequest,
    provider_home: &Path,
    sandbox_working_directory: &Path,
) -> PathBuf {
    if request.session_id == "provider-account" {
        provider_home.to_path_buf()
    } else {
        sandbox_working_directory.to_path_buf()
    }
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn append_managed_namespace_environment(args: &mut Vec<String>, request: &LaunchProviderRequest) {
    args.extend([
        "--setenv".to_string(),
        "HOME".to_string(),
        SANDBOX_HOME.to_string(),
        "--setenv".to_string(),
        "USER".to_string(),
        "chariox".to_string(),
        "--setenv".to_string(),
        "LOGNAME".to_string(),
        "chariox".to_string(),
        "--setenv".to_string(),
        "SHELL".to_string(),
        "/bin/sh".to_string(),
        "--setenv".to_string(),
        MANAGED_PROVIDER_ISOLATION_MARKER_ENV.to_string(),
        "1".to_string(),
    ]);
    if request.adapter_key == "claude" {
        args.extend([
            "--setenv".to_string(),
            CLAUDE_SANDBOX_ENV.to_string(),
            "1".to_string(),
        ]);
    } else {
        args.extend(["--unsetenv".to_string(), CLAUDE_SANDBOX_ENV.to_string()]);
    }
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn append_managed_git_safe_directory_environment(
    args: &mut Vec<String>,
    workspace_roots: &[PathBuf],
) {
    if workspace_roots.is_empty() {
        return;
    }
    let safe_directory_count = workspace_roots.len().saturating_mul(2);
    args.extend([
        "--setenv".to_string(),
        "GIT_CONFIG_COUNT".to_string(),
        safe_directory_count.saturating_add(1).to_string(),
        "--setenv".to_string(),
        "GIT_CONFIG_KEY_0".to_string(),
        "safe.directory".to_string(),
        "--setenv".to_string(),
        "GIT_CONFIG_VALUE_0".to_string(),
        String::new(),
    ]);
    for (index, root) in workspace_roots.iter().enumerate() {
        for (offset, value) in [root.display().to_string(), format!("{}/*", root.display())]
            .into_iter()
            .enumerate()
        {
            let index = index
                .saturating_mul(2)
                .saturating_add(offset)
                .saturating_add(1);
            args.extend([
                "--setenv".to_string(),
                format!("GIT_CONFIG_KEY_{index}"),
                "safe.directory".to_string(),
                "--setenv".to_string(),
                format!("GIT_CONFIG_VALUE_{index}"),
                value,
            ]);
        }
    }
}

pub fn expose_runtime_directory_in_managed_namespace(
    args: &mut Vec<String>,
    directory: &Path,
) -> Result<(), DaemonError> {
    let managed = args
        .windows(3)
        .any(|window| window == ["--setenv", MANAGED_PROVIDER_ISOLATION_MARKER_ENV, "1"]);
    if !managed {
        return Ok(());
    }
    if !directory.is_absolute() || directory.parent() != Some(std::env::temp_dir().as_path()) {
        return Err(isolation_error(
            "managed provider runtime directory must be a direct child of the process temp directory",
        ));
    }
    let separator = args.iter().position(|arg| arg == "--").ok_or_else(|| {
        isolation_error("managed provider launch is missing its command separator")
    })?;
    let path = directory.display().to_string();
    args.splice(
        separator..separator,
        [
            "--dir".to_string(),
            path.clone(),
            "--ro-bind".to_string(),
            path.clone(),
            path,
        ],
    );
    Ok(())
}

pub fn managed_isolated_utility_launch(
    program: impl Into<String>,
    args: Vec<String>,
    environment: BTreeMap<String, String>,
    working_directory: Option<PathBuf>,
    label: &str,
) -> Result<ProviderLaunchResult, DaemonError> {
    isolated_launch(program, args, environment, working_directory, label, |_| {})
}

/// A job's launch. A job given a kernel credential runs `chariox` by name, and an
/// agent's job reaches the agent's local access endpoint (`local_access_socket`)
/// exactly as the agent's own shell does: the same variables, the same binds. It writes
/// its scratch in the agent's own folder: the kernel's own TMPDIR may lie inside
/// protected service state, where programs that check their paths refuse to work.
pub fn managed_isolated_job_launch(
    program: impl Into<String>,
    args: Vec<String>,
    environment: BTreeMap<String, String>,
    working_directory: PathBuf,
    local_access_socket: Option<PathBuf>,
    room: &str,
    agent: Option<&str>,
) -> Result<ProviderLaunchResult, DaemonError> {
    let chariox_command = environment.contains_key("CHARIOX_AGENT_CLI_TOKEN");
    isolated_launch(
        program,
        args,
        environment,
        Some(working_directory),
        "agent-job",
        |request| {
            request.chariox_command = chariox_command;
            request.local_access_socket = local_access_socket;
            request.session_id = room.to_string();
            request.agent_id = agent.map(str::to_string);
        },
    )
}

fn isolated_launch(
    program: impl Into<String>,
    args: Vec<String>,
    environment: BTreeMap<String, String>,
    working_directory: Option<PathBuf>,
    label: &str,
    configure: impl FnOnce(&mut LaunchProviderRequest),
) -> Result<ProviderLaunchResult, DaemonError> {
    let mut request = LaunchProviderRequest::new(
        if working_directory.is_some() {
            "managed-utility"
        } else {
            "provider-account"
        },
        "managed-utility",
        "managed-utility",
        "default",
        "default",
    );
    if let Some(directory) = working_directory.clone() {
        request = request.with_working_directory(directory);
    }
    configure(&mut request);
    let launch = ProviderLaunchResult {
        endpoint_mode: AgentEndpointMode::Managed,
        process_label: label.to_string(),
        pty_target: None,
        pty_program: Some(program.into()),
        pty_args: args,
        pty_env: environment,
        pty_env_remove: managed_provider_isolation_env_remove(),
        working_directory,
        structured_endpoint: None,
    };
    apply_managed_provider_isolation(launch, &request)
}

pub fn managed_isolated_utility_command(
    program: impl Into<String>,
    args: Vec<String>,
    environment: BTreeMap<String, String>,
    working_directory: Option<PathBuf>,
    label: &str,
) -> Result<Command, DaemonError> {
    let launch =
        managed_isolated_utility_launch(program, args, environment, working_directory, label)?;
    command_from_provider_launch(launch)
}

pub fn command_from_provider_launch(launch: ProviderLaunchResult) -> Result<Command, DaemonError> {
    let program = launch
        .pty_program
        .ok_or_else(|| isolation_error("managed utility launch did not expose an executable"))?;
    let mut command = crate::process_spawn::command(program);
    command.args(launch.pty_args);
    for (name, _) in std::env::vars() {
        if crate::secret::secret_like_env_name(&name) {
            command.env_remove(name);
        }
    }
    for name in launch.pty_env_remove {
        command.env_remove(name);
    }
    for name in AMBIENT_PROVIDER_CREDENTIAL_ENVIRONMENT {
        command.env_remove(name);
    }
    let mut environment = launch.pty_env;
    for name in AMBIENT_PROVIDER_CREDENTIAL_ENVIRONMENT {
        environment.remove(*name);
    }
    command.envs(environment);
    crate::provider::process_owner::stamp(&mut command);
    if let Some(directory) = launch.working_directory {
        command.current_dir(directory);
    }
    Ok(command)
}

#[cfg(target_os = "linux")]
fn managed_bubblewrap_binary() -> Result<PathBuf, DaemonError> {
    use std::os::unix::fs::MetadataExt;

    let path = std::env::var_os(MANAGED_PROVIDER_BWRAP_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(BWRAP_PATH));
    if !path.is_absolute() {
        return Err(isolation_error(
            "managed provider isolation needs an absolute Bubblewrap launcher path",
        ));
    }
    let path = canonical_file(&path, "managed provider Bubblewrap launcher")?;
    let metadata = std::fs::metadata(&path).map_err(|error| {
        isolation_error(format!(
            "managed provider isolation needs {}: {error}",
            path.display()
        ))
    })?;
    if metadata.file_type().is_symlink()
        || !metadata.is_file()
        || metadata.uid() != 0
        || metadata.mode() & 0o022 != 0
        || metadata.mode() & 0o111 == 0
    {
        return Err(isolation_error(
            "managed provider isolation needs a root-owned, non-writable Bubblewrap launcher",
        ));
    }
    Ok(path)
}

#[cfg(target_os = "linux")]
fn managed_provider_home() -> Result<PathBuf, DaemonError> {
    let home = std::env::var_os(MANAGED_PROVIDER_HOME_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| isolation_error("managed provider HOME is not configured"))?;
    canonical_directory(&home, "managed provider HOME")
}

#[cfg(target_os = "linux")]
fn managed_resolver_binding() -> Result<Option<PathBuf>, DaemonError> {
    let resolver = Path::new("/etc/resolv.conf");
    let target = resolver.canonicalize().map_err(|error| {
        isolation_error(format!(
            "managed provider isolation cannot resolve /etc/resolv.conf: {error}"
        ))
    })?;
    let metadata = std::fs::metadata(&target).map_err(|error| {
        isolation_error(format!(
            "managed provider isolation cannot inspect resolver target: {error}"
        ))
    })?;
    if !metadata.is_file() {
        return Err(isolation_error(
            "managed provider resolver target must be a regular file",
        ));
    }
    Ok(target.starts_with("/run").then_some(target))
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn managed_namespace_args(
    resolver: Option<&Path>,
    path_exists: impl Fn(&Path) -> bool,
    prompt_attachment_root: Option<&Path>,
) -> (Vec<String>, BTreeSet<PathBuf>) {
    let process_temp_root = std::env::temp_dir();
    managed_namespace_args_with_process_temp_root(
        resolver,
        path_exists,
        prompt_attachment_root,
        &process_temp_root,
    )
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn managed_namespace_args_with_process_temp_root(
    resolver: Option<&Path>,
    path_exists: impl Fn(&Path) -> bool,
    prompt_attachment_root: Option<&Path>,
    process_temp_root: &Path,
) -> (Vec<String>, BTreeSet<PathBuf>) {
    let mut args = vec![
        "--die-with-parent".to_string(),
        "--new-session".to_string(),
        "--unshare-user".to_string(),
        "--disable-userns".to_string(),
        "--unshare-pid".to_string(),
        "--unshare-ipc".to_string(),
        "--unshare-uts".to_string(),
        "--unshare-cgroup-try".to_string(),
        "--uid".to_string(),
        "0".to_string(),
        "--gid".to_string(),
        "0".to_string(),
        "--cap-drop".to_string(),
        "ALL".to_string(),
        // Managed isolation must preserve ordinary filesystem permission
        // checks. Protected service paths are masked separately below; the
        // rest of the host/container root remains available to the provider.
        "--bind".to_string(),
        "/".to_string(),
        "/".to_string(),
        // The synthetic provider HOME is rebound below. Its parent must be
        // private and writable while bwrap constructs /home/chariox: the outer
        // service uid cannot create that directory in a root-owned host /home.
        "--tmpfs".to_string(),
        "/home".to_string(),
    ];
    // The ordinary root remains available so providers retain the host's
    // normal filesystem-permission behavior. The kernel's process temp roots
    // (including the configured std::env::temp_dir()) are the exception:
    // every managed provider runs with the same outer service uid, so shared
    // temp roots would let sibling runs read or mutate private runtime files
    // despite their 0700/0600 modes. Current-run runtime and prompt-
    // attachment directories are rebound below.
    // GNU Screen and other service-owned control sockets live below /run. It
    // is re-exposed only through explicit resolver/runtime bindings added
    // after this mask.
    let private_namespace_roots = managed_private_namespace_roots(process_temp_root);
    for path in private_namespace_roots {
        if path.is_absolute() && path != Path::new("/") && path_exists(&path) {
            args.extend(["--tmpfs".to_string(), path.display().to_string()]);
        }
    }
    args.extend([
        "--proc".to_string(),
        "/proc".to_string(),
        "--dev".to_string(),
        "/dev".to_string(),
    ]);

    let mut created_directories = BTreeSet::new();
    if let Some(resolver) = resolver {
        append_read_only_bind(&mut args, resolver, resolver, &mut created_directories);
    }
    if let Some(root) = prompt_attachment_root {
        append_read_only_bind(&mut args, root, root, &mut created_directories);
    }
    (args, created_directories)
}

#[cfg(target_os = "linux")]
fn managed_prompt_attachment_root(
    request: &LaunchProviderRequest,
) -> Result<Option<PathBuf>, DaemonError> {
    if request.session_id == "provider-account" {
        return Ok(None);
    }
    let Some(agent_id) = request.agent_id.as_deref() else {
        return Ok(None);
    };
    let root =
        crate::boundary_helpers::prompt_attachment_materialization::ensure_inline_prompt_attachment_root(
            &request.session_id,
            agent_id,
        )
        .map_err(|error| {
            isolation_error(format!(
                "managed provider prompt attachment directory could not be created: {error}"
            ))
        })?;
    let metadata = std::fs::symlink_metadata(&root).map_err(|error| {
        isolation_error(format!(
            "managed provider prompt attachment directory could not be inspected: {error}"
        ))
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(isolation_error(
            "managed provider prompt attachment path must be a nonsymlink directory",
        ));
    }
    let base =
        crate::boundary_helpers::prompt_attachment_materialization::inline_prompt_attachment_base();
    let relative = root.strip_prefix(&base).map_err(|_| {
        isolation_error(
            "managed provider prompt attachment path must stay under the prompt attachment root",
        )
    })?;
    let expected = base
        .canonicalize()
        .map_err(|error| {
            isolation_error(format!(
                "managed provider prompt attachment base directory could not be resolved: {error}"
            ))
        })?
        .join(relative);
    let canonical = root.canonicalize().map_err(|error| {
        isolation_error(format!(
            "managed provider prompt attachment directory could not be resolved: {error}"
        ))
    })?;
    if canonical != expected {
        return Err(isolation_error(
            "managed provider prompt attachment path must not traverse symlinks",
        ));
    }
    Ok(Some(root))
}

#[cfg(target_os = "linux")]
fn managed_workspace_roots(request: &LaunchProviderRequest) -> Result<Vec<PathBuf>, DaemonError> {
    let process_temp_root = std::env::temp_dir();
    managed_workspace_roots_with_private_temp_roots(
        request,
        &managed_private_temp_roots(&process_temp_root),
    )
}

#[cfg(target_os = "linux")]
fn managed_workspace_roots_with_private_temp_roots(
    request: &LaunchProviderRequest,
    private_temp_roots: &[PathBuf],
) -> Result<Vec<PathBuf>, DaemonError> {
    if request.session_id == "provider-account" {
        return Ok(Vec::new());
    }
    let protected = managed_protected_namespace_directories(&[])?;
    let runtime_command_roots = managed_runtime_command_roots()?;
    let host_publication_root = managed_configured_slice_publication_root()?;
    let configured = managed_slice_workspace_roots()?;
    let mut roots = configured.clone();
    let mut requested = request.workspace_live_sync_roots.clone();
    let canonical_cwd = match request.working_directory.as_ref() {
        Some(working_directory) => Some(canonical_directory(
            working_directory,
            "managed provider working directory",
        )?),
        None => None,
    };
    let working_root = match (request.working_directory.as_ref(), canonical_cwd.as_ref()) {
        (Some(working_directory), Some(canonical_cwd)) => {
            if let Some(assistant_root) =
                crate::git_worktree_placement::kernel_owned_assistant_folder(
                    canonical_cwd,
                    "managed provider working directory",
                )?
            {
                Some(assistant_root)
            } else {
                Some(
                    resolve_git_root(working_directory)
                        .unwrap_or_else(|| working_directory.clone()),
                )
            }
        }
        _ => None,
    };
    if requested.is_empty() {
        requested.push(
            working_root
                .clone()
                .ok_or_else(|| isolation_error("managed provider launch has no workspace"))?,
        );
    } else if let Some(working_root) = working_root {
        // A caller may provide live-sync roots separately from the selected
        // cwd. Keep the cwd as a candidate when it is below a masked private
        // temp root; otherwise the provider would chdir into the empty mask.
        requested.push(working_root);
    }

    // Git discovery may select an ancestor above a command-directory mask.
    // Keep the actual cwd too, so the late bind restores that selected subtree.
    if let Some(cwd) = canonical_cwd {
        if runtime_command_roots
            .iter()
            .any(|command| cwd.starts_with(command))
        {
            requested.push(cwd);
        }
    }

    // A protected service tree may contain a selected repository. Rebind only
    // that exact repository after masking the service tree. Private temp and
    // home roots also need their selected children rebound, while leaving
    // siblings hidden. Paths outside these actual masked roots stay
    // on the ordinary root mount with normal filesystem permissions.
    for root in requested {
        let root = canonical_directory(&root, "managed provider workspace")?;
        if runtime_command_roots.contains(&root) {
            return Err(isolation_error(
                "managed provider workspace must not equal a runtime command directory",
            ));
        }
        let below_runtime_command_root = runtime_command_roots
            .iter()
            .any(|command| root.starts_with(command));
        let below_private_temp_root = private_temp_roots
            .iter()
            .any(|private| root != *private && root.starts_with(private));
        let below_host_publication_root = host_publication_root
            .as_ref()
            .is_some_and(|publication| root != *publication && root.starts_with(publication));
        let below_protected_root = protected
            .iter()
            .any(|protected| root.starts_with(protected));
        let below_private_home =
            root != Path::new("/home") && root.starts_with("/home") && !below_protected_root;
        let below_kernel_owned_assistant_folder =
            crate::git_worktree_placement::kernel_owned_assistant_folder(
                &root,
                "managed provider workspace",
            )?
            .is_some();
        if !below_private_temp_root
            && !below_private_home
            && !below_runtime_command_root
            && !(below_protected_root
                && (is_managed_transfer_path(&root)
                    || below_host_publication_root
                    || below_kernel_owned_assistant_folder))
        {
            continue;
        }
        roots.push(root);
    }

    let mut canonical = Vec::new();
    for root in roots {
        let root = canonical_directory(&root, "managed provider workspace")?;
        if runtime_command_roots.contains(&root) {
            return Err(isolation_error(
                "managed provider workspace must not equal a runtime command directory",
            ));
        }
        if canonical.iter().all(|existing| existing != &root) {
            canonical.push(root);
        }
    }
    Ok(canonical)
}

#[cfg(target_os = "linux")]
fn is_managed_transfer_path(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(
            component,
            std::path::Component::Normal(name)
                if name == std::ffi::OsStr::new("managed-context-workspaces")
                    || name == std::ffi::OsStr::new("managed-context-empty-workspaces")
        )
    })
}

#[cfg(target_os = "linux")]
fn managed_workspace_root_requires_rebind(
    root: &Path,
    protected: &[PathBuf],
    trusted_read_only: &[PathBuf],
) -> bool {
    let process_temp_root = std::env::temp_dir();
    managed_workspace_root_requires_rebind_with_private_temp_roots(
        root,
        protected,
        trusted_read_only,
        &managed_private_temp_roots(&process_temp_root),
    )
}

#[cfg(target_os = "linux")]
fn managed_workspace_root_requires_rebind_with_private_temp_roots(
    root: &Path,
    protected: &[PathBuf],
    trusted_read_only: &[PathBuf],
    private_temp_roots: &[PathBuf],
) -> bool {
    if protected
        .iter()
        .chain(trusted_read_only)
        .any(|path| root == path)
    {
        return false;
    }
    if protected
        .iter()
        .chain(trusted_read_only)
        .any(|path| root.starts_with(path))
    {
        return true;
    }
    // /home is a private synthetic parent, like the process temp roots.
    // Re-expose the selected workspace after that mask without exposing sibling
    // homes. Exact protected roots above must still remain inaccessible.
    (root != Path::new("/home") && root.starts_with("/home"))
        || private_temp_roots
            .iter()
            .any(|path| root != path && root.starts_with(path))
}

#[cfg(target_os = "linux")]
fn managed_workspace_root_overlays_provider_home(root: &Path) -> bool {
    root.starts_with(Path::new(SANDBOX_HOME))
}

#[cfg(target_os = "linux")]
fn managed_workspace_root_binds_after_protection(
    root: &Path,
    protected_namespace_roots: &[PathBuf],
    trusted_read_only_paths: &[PathBuf],
    runtime_command_roots: &[PathBuf],
) -> bool {
    protected_namespace_roots
        .iter()
        .chain(trusted_read_only_paths.iter())
        .chain(runtime_command_roots.iter())
        .any(|protected| root.starts_with(protected))
}

#[cfg(target_os = "linux")]
fn managed_provider_home_workspace_roots(
    workspace_roots: &[PathBuf],
    protected_namespace_roots: &[PathBuf],
    trusted_read_only_paths: &[PathBuf],
    runtime_command_roots: &[PathBuf],
) -> Vec<PathBuf> {
    workspace_roots
        .iter()
        .filter(|root| {
            managed_workspace_root_overlays_provider_home(root)
                && !managed_workspace_root_binds_after_protection(
                    root,
                    protected_namespace_roots,
                    trusted_read_only_paths,
                    runtime_command_roots,
                )
        })
        .cloned()
        .collect()
}

#[cfg(target_os = "linux")]
fn managed_working_directory(
    request: &LaunchProviderRequest,
    roots: &[PathBuf],
) -> Result<PathBuf, DaemonError> {
    if request.session_id == "provider-account" {
        return Ok(PathBuf::from(SANDBOX_HOME));
    }
    let directory = request
        .working_directory
        .as_ref()
        .ok_or_else(|| isolation_error("managed provider launch has no working directory"))?;
    let preflight = crate::git_worktree_placement::preflight_working_directory(
        directory,
        "managed provider working directory",
        false,
        roots,
    )
    .map_err(|error| isolation_error(error.to_string()))?;

    // Preserve the managed namespace's existing mask contract. The shared
    // ordinary check handles exact control paths and re-exposed roots; this
    // additional topology check keeps /run and any managed-only service
    // boundary hidden unless one selected child is explicitly rebound.
    let protected = managed_protected_namespace_directories(&[])
        .map_err(|error| isolation_error(error.to_string()))?;
    if let Some(protected_root) = protected
        .iter()
        .find(|path| preflight.canonical_path.starts_with(path))
    {
        let reexposed_child = roots.iter().any(|root| {
            root != protected_root
                && root.starts_with(protected_root)
                && preflight.canonical_path.starts_with(root)
        });
        if !reexposed_child {
            return Err(isolation_error(
                "managed provider working directory is inside protected managed service state",
            ));
        }
    }
    Ok(preflight.canonical_path)
}

#[cfg(target_os = "linux")]
fn managed_runtime_roots(launch: &ProviderLaunchResult) -> Result<Vec<PathBuf>, DaemonError> {
    let mut roots = Vec::new();
    for (name, value) in &launch.pty_env {
        // The receipts flag and chunk index are not paths; every other native value is.
        let is_claude_runtime_path = name.starts_with("CHARIOX_CLAUDE_NATIVE_")
            && !matches!(
                name.as_str(),
                "CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS" | "CHARIOX_CLAUDE_NATIVE_CONTEXT_CHUNK"
            );
        let is_antigravity_runtime_path =
            name == crate::provider::antigravity_runtime::ANTIGRAVITY_STEER_HOOK_DIR_ENV;
        if !is_claude_runtime_path && !is_antigravity_runtime_path {
            continue;
        }
        let path = PathBuf::from(value);
        let candidate = if path.is_dir() {
            path
        } else {
            path.parent()
                .map(Path::to_path_buf)
                .ok_or_else(|| isolation_error("managed Claude runtime path has no parent"))?
        };
        let root = canonical_directory(&candidate, "managed provider runtime files")?;
        if let Some(private) = std::env::var_os("CHARIOX_SLICE_PRIVATE_ROOT") {
            let private =
                canonical_directory(&PathBuf::from(private), "protected slice private root")?;
            if root.starts_with(&private) || private.starts_with(&root) {
                return Err(isolation_error(
                    "managed runtime files intersect protected slice private storage",
                ));
            }
        }
        if roots.iter().all(|existing| existing != &root) {
            roots.push(root);
        }
    }
    roots.sort();
    roots.dedup_by(|next, previous| next.starts_with(previous));
    Ok(roots)
}

#[cfg(target_os = "linux")]
fn managed_inherited_github_config(
    provider_home: &Path,
    environment: &BTreeMap<String, String>,
) -> Result<Option<String>, DaemonError> {
    if environment.contains_key("GH_CONFIG_DIR") {
        return Ok(None); // Explicit account selection is validated and bound below.
    }
    let Some(directory) = std::env::var_os("GH_CONFIG_DIR") else {
        return Ok(None);
    };
    // The inherited protected setting belongs to the configured provider HOME.
    // It may not exist before login. Never expose an arbitrary ambient directory.
    if directory != provider_home.join(".config/gh") {
        return Err(isolation_error(
            "inherited GitHub configuration is outside managed provider HOME",
        ));
    }
    Ok(Some(format!("{SANDBOX_HOME}/.config/gh")))
}

#[cfg(target_os = "linux")]
fn managed_account_bindings(
    environment: &mut BTreeMap<String, String>,
) -> Result<Vec<(PathBuf, PathBuf)>, DaemonError> {
    let mut bindings: Vec<(PathBuf, PathBuf)> = Vec::new();
    for (ordinal, name) in PROVIDER_ACCOUNT_PATH_ENVIRONMENT.iter().enumerate() {
        let Some(value) = environment.get(*name).cloned() else {
            continue;
        };
        let source = canonical_directory(Path::new(&value), "provider account directory")?;
        if let Some((parent_source, parent_destination)) = bindings
            .iter()
            .find(|(existing, _)| source.starts_with(existing))
        {
            let relative = source.strip_prefix(parent_source).map_err(|_| {
                isolation_error("provider account directory binding is inconsistent")
            })?;
            environment.insert(
                (*name).to_string(),
                parent_destination.join(relative).display().to_string(),
            );
            continue;
        }
        let destination = Path::new(SANDBOX_ACCOUNT_ROOT).join(format!("root-{ordinal}"));
        environment.insert((*name).to_string(), destination.display().to_string());
        bindings.push((source, destination));
    }
    Ok(bindings)
}

#[cfg(target_os = "linux")]
fn rewrite_managed_program_path(
    program: &str,
    provider_home: &Path,
    account_bindings: &[(PathBuf, PathBuf)],
) -> String {
    let path = Path::new(program);
    if !path.is_absolute() {
        return program.to_string();
    }
    if let Ok(relative) = path.strip_prefix(provider_home) {
        return Path::new(SANDBOX_HOME).join(relative).display().to_string();
    }
    for (source, destination) in account_bindings {
        if let Ok(relative) = path.strip_prefix(source) {
            return destination.join(relative).display().to_string();
        }
    }
    program.to_string()
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn configured_managed_boundary_directory(
    name: &str,
    label: &str,
) -> Result<Option<PathBuf>, DaemonError> {
    let Some(raw) = std::env::var_os(name) else {
        return Ok(None);
    };
    if raw.is_empty() {
        return Err(isolation_error(format!("{name} must not be empty")));
    }
    Ok(Some(validate_boundary_directory(
        &PathBuf::from(raw),
        label,
    )?))
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn validate_directory_ancestors(path: &Path, label: &str) -> Result<(), DaemonError> {
    if !path.is_absolute() {
        return Err(isolation_error(format!("{label} must be absolute")));
    }
    if path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(isolation_error(format!(
            "{label} must not contain a parent-directory component"
        )));
    }

    let mut current = path.to_path_buf();
    loop {
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Err(isolation_error(format!(
                        "{label} must not traverse symlinked directories"
                    )));
                }
                if !metadata.is_dir() {
                    return Err(isolation_error(format!(
                        "{label} has a non-directory ancestor"
                    )));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(isolation_error(format!(
                    "failed to inspect an ancestor of {label}: {error}"
                )));
            }
        }
        if current == Path::new("/") {
            break;
        }
        let Some(parent) = current.parent() else {
            break;
        };
        current = parent.to_path_buf();
    }
    Ok(())
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn validate_boundary_directory(path: &Path, label: &str) -> Result<PathBuf, DaemonError> {
    if !path.is_absolute() {
        return Err(isolation_error(format!("{label} must be absolute")));
    }
    if path == Path::new("/") {
        return Err(isolation_error(format!(
            "{label} must not be the root directory"
        )));
    }
    validate_directory_ancestors(path, label)?;
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => path
            .canonicalize()
            .map_err(|error| isolation_error(format!("failed to canonicalize {label}: {error}")))
            .and_then(|canonical| {
                if canonical == Path::new("/") {
                    Err(isolation_error(format!(
                        "{label} must not resolve to the root directory"
                    )))
                } else {
                    Ok(canonical)
                }
            }),
        Ok(_) => Err(isolation_error(format!("{label} must be a directory"))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(error) => Err(isolation_error(format!(
            "failed to inspect {label}: {error}"
        ))),
    }
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn validate_control_file_path(path: &Path, label: &str) -> Result<PathBuf, DaemonError> {
    if !path.is_absolute() {
        return Err(isolation_error(format!("{label} must be absolute")));
    }
    if path == Path::new("/") {
        return Err(isolation_error(format!(
            "{label} must not be the root directory"
        )));
    }
    let parent = path.parent().unwrap_or(Path::new("/"));
    validate_directory_ancestors(parent, label)?;
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(isolation_error(format!("{label} must not be a symlink")))
        }
        Ok(metadata) if metadata.is_dir() => Err(isolation_error(format!(
            "{label} must name a file or socket"
        ))),
        Ok(_) => path
            .canonicalize()
            .map_err(|error| isolation_error(format!("failed to canonicalize {label}: {error}"))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(error) => Err(isolation_error(format!(
            "failed to inspect {label}: {error}"
        ))),
    }
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn canonical_file(path: &Path, label: &str) -> Result<PathBuf, DaemonError> {
    if !path.is_absolute() {
        return Err(isolation_error(format!("{label} must be absolute")));
    }
    if path == Path::new("/") {
        return Err(isolation_error(format!(
            "{label} must not be the root directory"
        )));
    }
    let parent = path.parent().unwrap_or(Path::new("/"));
    validate_directory_ancestors(parent, label)?;
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| isolation_error(format!("failed to inspect {label}: {error}")))?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(isolation_error(format!("{label} must be a real file")));
    }
    path.canonicalize()
        .map_err(|error| isolation_error(format!("failed to canonicalize {label}: {error}")))
}

#[cfg(target_os = "linux")]
fn canonical_directory(path: &Path, label: &str) -> Result<PathBuf, DaemonError> {
    if !path.is_absolute() {
        return Err(isolation_error(format!("{label} must be absolute")));
    }
    if path == Path::new("/") {
        return Err(isolation_error(format!(
            "{label} must not be the root directory"
        )));
    }
    validate_directory_ancestors(path, label)?;
    let metadata = std::fs::symlink_metadata(path)
        .map_err(|error| isolation_error(format!("failed to inspect {label}: {error}")))?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(isolation_error(format!("{label} must be a real directory")));
    }
    let canonical = path
        .canonicalize()
        .map_err(|error| isolation_error(format!("failed to canonicalize {label}: {error}")))?;
    if canonical == Path::new("/") {
        return Err(isolation_error(format!(
            "{label} must not resolve to the root directory"
        )));
    }
    Ok(canonical)
}

#[cfg(target_os = "linux")]
fn resolve_git_root(path: &Path) -> Option<PathBuf> {
    let output = crate::process_spawn::command("git")
        .arg("-C")
        .arg(path)
        .args(["rev-parse", "--show-toplevel"])
        .bounded_output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let root = String::from_utf8(output.stdout).ok()?;
    let root = PathBuf::from(root.trim());
    (!root.as_os_str().is_empty()).then_some(root)
}

#[cfg(target_os = "linux")]
fn append_bind(
    args: &mut Vec<String>,
    source: &Path,
    destination: &Path,
    created: &mut BTreeSet<PathBuf>,
) {
    append_directory(args, destination, created);
    args.extend([
        "--bind".to_string(),
        source.display().to_string(),
        destination.display().to_string(),
    ]);
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn append_read_only_bind(
    args: &mut Vec<String>,
    source: &Path,
    destination: &Path,
    created: &mut BTreeSet<PathBuf>,
) {
    append_directory(
        args,
        destination.parent().unwrap_or(Path::new("/")),
        created,
    );
    args.extend([
        "--ro-bind".to_string(),
        source.display().to_string(),
        destination.display().to_string(),
    ]);
}

#[cfg(any(target_os = "linux", any(test, feature = "test-support")))]
fn append_directory(args: &mut Vec<String>, destination: &Path, created: &mut BTreeSet<PathBuf>) {
    let mut ancestors = destination.ancestors().collect::<Vec<_>>();
    ancestors.reverse();
    for ancestor in ancestors {
        if ancestor == Path::new("/") || !created.insert(ancestor.to_path_buf()) {
            continue;
        }
        args.extend(["--dir".to_string(), ancestor.display().to_string()]);
    }
}

fn isolation_error(message: impl Into<String>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "managed_provider_isolation",
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {

    // MP-08 / MP-10 / MP-11: a managed provider reads only the bundled files of
    // its own execution; another lease's materialized skills stay masked.
    #[cfg(target_os = "linux")]
    #[test]
    fn managed_provider_reads_only_its_own_skill_execution_root() {
        let _env = crate::env_lock::lock();
        let home = std::env::temp_dir().join(format!(
            "chariox-skill-root-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let base = home.join("state/skill-materializations/home-kernel");
        let own = base.join("execution-own");
        let other = base.join("execution-other");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let previous = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &home);
        let trusted = managed_trusted_read_only_paths(std::slice::from_ref(&own))
            .expect("trusted paths should resolve");
        restore_env("CHARIOX_HOME", previous);
        let own = own.canonicalize().unwrap();
        let other = other.canonicalize().unwrap();
        assert!(
            trusted.iter().any(|path| own.starts_with(path)),
            "{trusted:?}"
        );
        assert!(
            !trusted.iter().any(|path| other.starts_with(path)),
            "another execution's skill cache must stay masked: {trusted:?}"
        );
        let _ = std::fs::remove_dir_all(home);
    }
    include!("managed_isolation/protected_account_tests.rs");

    // Row 3268: a file bound in is named by its release for as long as the process
    // lives, so a managed process is given one only where the folder is covered.
    #[test]
    fn a_managed_process_is_given_the_command_only_where_its_folder_is_covered() {
        crate::test_support::isolated_env_test!();
        let install = crate::test_temp_dir::TestTempDir::new("managed-cli-release");
        let bin = install
            .path()
            .canonicalize()
            .unwrap()
            .join("releases/one/bin");
        std::fs::create_dir_all(&bin).unwrap();
        let cli = bin.join("chariox");
        std::fs::write(&cli, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let root = install.path().canonicalize().unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("releases/one", root.join("current")).unwrap();
        let lasting = root.join("current/bin/chariox");
        std::env::set_var("CHARIOX_CLI_BIN", &lasting);

        let seen = |path: &Path| managed_folder_covers(path, &[], &[PathBuf::from("/run")]);
        if !root.starts_with("/home") {
            assert_eq!(reachable_command(cli.clone(), seen), (lasting, None));
        }
        let masked = |path: &Path| managed_folder_covers(path, &[root.clone()], &[]);
        assert_eq!(
            reachable_command(cli.clone(), masked),
            (cli.clone(), Some(cli))
        );
        assert!(managed_folder_covers(
            Path::new("/home/other/bin/chariox"),
            &[],
            &[]
        ));
        assert!(!managed_folder_covers(
            Path::new("/opt/chariox/bin/chariox"),
            &[],
            &[]
        ));
    }

    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn a_managed_utility_names_its_kernel_so_a_later_kernel_can_end_it() {
        let command = command_from_provider_launch(ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "codex:app-server".into(),
            pty_target: None,
            pty_program: Some("/bin/true".into()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        })
        .unwrap();
        let kernel = crate::provider::process_owner::marker_for_pid(std::process::id()).unwrap();
        assert!(command.get_envs().any(|(name, value)| {
            name == crate::provider::process_owner::OWNER_ENV
                && value == Some(std::ffi::OsStr::new(&kernel))
        }));
    }

    fn kernel_preparation_home_fixture(root: &Path) -> PathBuf {
        let kernel_home = root.join("kernel-home");
        let home = kernel_home
            .join("state")
            .join("project-environment-preparation")
            .join("d".repeat(64));
        std::fs::create_dir_all(&home).expect("kernel preparation HOME should exist");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            let preparation_root = home.parent().expect("preparation root should exist");
            std::fs::set_permissions(&kernel_home, std::fs::Permissions::from_mode(0o700))
                .expect("kernel home should be private");
            std::fs::set_permissions(preparation_root, std::fs::Permissions::from_mode(0o700))
                .expect("preparation root should be private");
            std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))
                .expect("preparation HOME should be private");
        }
        home.canonicalize()
            .expect("kernel preparation HOME should canonicalize")
    }

    fn preparation_test_run(provider: &str, program: &str) -> RuntimeProviderRun {
        let request = LaunchProviderRequest::new(
            "preparation-home-provider-test",
            provider,
            provider,
            "default",
            "default",
        );
        let launch_result = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: provider.to_string(),
            pty_target: None,
            pty_program: Some(program.to_string()),
            pty_args: vec![
                "--setenv".to_string(),
                "HOME".to_string(),
                SANDBOX_HOME.to_string(),
                "--setenv".to_string(),
                MANAGED_PROVIDER_ISOLATION_MARKER_ENV.to_string(),
                "1".to_string(),
                "--".to_string(),
                program.to_string(),
            ],
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        RuntimeProviderRun::new("preparation-home-provider-run", &request, launch_result)
    }

    #[test]
    fn managed_provider_reported_path_resolves_through_its_account_bind() {
        let root = std::env::temp_dir().canonicalize().unwrap().join(format!(
            "chariox-managed-reported-path-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms(),
        ));
        let host_account = root.join("account");
        let host_transcript = host_account.join("projects/session.jsonl");
        std::fs::create_dir_all(
            host_transcript
                .parent()
                .expect("transcript should have a parent"),
        )
        .expect("account transcript root should exist");
        std::fs::write(&host_transcript, "{}\n").expect("transcript should exist");
        let sandbox_account = Path::new("/home/chariox/.provider-account").join("root-1");
        let sandbox_transcript = sandbox_account.join("projects/session.jsonl");
        let request = LaunchProviderRequest::new(
            "session-managed-path",
            "claude",
            "claude-headless",
            "default",
            "claude-opus",
        );
        let run = RuntimeProviderRun::new(
            "provider-run-managed-path",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "claude:headless:managed-isolated".to_string(),
                pty_target: None,
                pty_program: Some("/usr/bin/bwrap".to_string()),
                pty_args: vec![
                    "--ro-bind".to_string(),
                    "/".to_string(),
                    "/".to_string(),
                    "--bind".to_string(),
                    host_account.display().to_string(),
                    sandbox_account.display().to_string(),
                    "--setenv".to_string(),
                    MANAGED_PROVIDER_ISOLATION_MARKER_ENV.to_string(),
                    "1".to_string(),
                    "--".to_string(),
                    "/usr/local/bin/claude".to_string(),
                ],
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );

        assert_eq!(
            provider_reported_transcript_on_kernel(
                &run,
                sandbox_transcript
                    .to_str()
                    .expect("sandbox transcript should be utf8"),
            )
            .map(|file| file.path),
            Some(
                host_transcript
                    .canonicalize()
                    .expect("host path should resolve")
            ),
        );
        assert_eq!(
            provider_reported_transcript_on_kernel(
                &run,
                host_transcript
                    .to_str()
                    .expect("host transcript should be utf8"),
            )
            .map(|file| file.path),
            Some(
                host_transcript
                    .canonicalize()
                    .expect("host path should resolve")
            ),
            "persisted transcript cursors must remain resolvable",
        );
        let pending_sandbox_transcript = sandbox_account.join("projects/pending.jsonl");
        assert_eq!(
            provider_reported_transcript_on_kernel(
                &run,
                pending_sandbox_transcript
                    .to_str()
                    .expect("pending sandbox transcript should be utf8"),
            ).map(|file| file.path),
            None,
            "a transcript reported before its first flush remains unavailable without reopening a path",
        );
        assert_eq!(
            provider_reported_transcript_on_kernel(
                &run,
                "/home/chariox/.provider-account/root-1/../root-2/session.jsonl",
            )
            .map(|file| file.path),
            None,
            "provider paths must not escape their kernel-owned bind",
        );
        let outside_bind = root.join("outside-bind.jsonl");
        std::fs::write(&outside_bind, "secret\n").expect("outside fixture should exist");
        assert_eq!(
            provider_reported_transcript_on_kernel(
                &run,
                outside_bind
                    .to_str()
                    .expect("outside fixture should be utf8"),
            )
            .map(|file| file.path),
            None,
            "the Bubblewrap root binding must not authorize arbitrary host paths",
        );
        #[cfg(unix)]
        {
            let outside = root.join("outside.jsonl");
            let escape = host_account.join("projects/escape.jsonl");
            std::fs::write(&outside, "secret\n").expect("outside fixture should exist");
            std::os::unix::fs::symlink(&outside, &escape)
                .expect("escape symlink should be created");
            assert_eq!(
                provider_reported_transcript_on_kernel(
                    &run,
                    "/home/chariox/.provider-account/root-1/projects/escape.jsonl",
                )
                .map(|file| file.path),
                None,
                "provider transcript symlinks must not escape their account bind",
            );
        }
        #[cfg(unix)]
        {
            // MP-11: consume the authorization's opened file, never reopen its path.
            let mut retained = Vec::new();
            for replace_parent in [false, true] {
                let authorized = provider_reported_transcript_on_kernel(
                    &run,
                    sandbox_transcript.to_str().unwrap(),
                )
                .expect("ordinary bound transcript should be authorized");
                let outside = root.join("replacement");
                std::fs::create_dir_all(&outside).unwrap();
                std::fs::write(outside.join("session.jsonl"), "MP-11 OUTSIDE CANARY\n").unwrap();
                let original = if replace_parent {
                    host_account.join("projects")
                } else {
                    host_transcript.clone()
                };
                let saved = root.join("saved");
                std::fs::rename(&original, &saved).unwrap();
                std::os::unix::fs::symlink(
                    if replace_parent {
                        outside.clone()
                    } else {
                        outside.join("session.jsonl")
                    },
                    &original,
                )
                .unwrap();
                let read = authorized.read().unwrap();
                std::fs::remove_file(&original).unwrap();
                std::fs::rename(&saved, &original).unwrap();
                retained.push(read);
            }
            let saved_account = root.join("saved-account");
            let replacement_account = root.join("replacement-account");
            std::fs::create_dir_all(replacement_account.join("projects")).unwrap();
            std::fs::write(
                replacement_account.join("projects/session.jsonl"),
                "MP-11 OUTSIDE CANARY\n",
            )
            .unwrap();
            std::fs::rename(&host_account, &saved_account).unwrap();
            std::os::unix::fs::symlink(&replacement_account, &host_account).unwrap();
            let changed_root_rejected =
                provider_reported_transcript_on_kernel(&run, sandbox_transcript.to_str().unwrap())
                    .is_none();
            std::fs::remove_dir_all(&root).unwrap();
            assert_eq!(
                retained,
                ["{}\n", "{}\n"],
                "authorization must pin leaf and parent replacements"
            );
            assert!(
                changed_root_rejected,
                "a replaced bind root must not authorize outside data"
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn namespace_args_keep_the_ordinary_root_and_private_temp_roots() {
        let resolver = Path::new("/run/systemd/resolve/stub-resolv.conf");
        let (args, _) = managed_namespace_args(
            Some(resolver),
            |path| {
                path == Path::new("/run")
                    || path == Path::new("/tmp")
                    || path == Path::new("/var/tmp")
            },
            None,
        );

        let binding = args
            .windows(3)
            .position(|args| {
                args == [
                    "--ro-bind",
                    "/run/systemd/resolve/stub-resolv.conf",
                    "/run/systemd/resolve/stub-resolv.conf",
                ]
            })
            .expect("resolver target should be restored read-only");
        assert!(args.windows(3).any(|args| args == ["--bind", "/", "/"]));
        assert!(args.iter().any(|arg| arg == "--disable-userns"));
        assert!(args.windows(2).any(|args| args == ["--tmpfs", "/home"]));
        assert!(args.windows(2).any(|args| args == ["--tmpfs", "/tmp"]));
        assert!(args.windows(2).any(|args| args == ["--tmpfs", "/var/tmp"]));
        let run_mask = args
            .windows(2)
            .position(|args| args == ["--tmpfs", "/run"])
            .expect("the service runtime tree must be masked");
        assert!(
            run_mask < binding,
            "resolver must be re-exposed after /run is masked"
        );
        assert_eq!(
            &args[binding - 6..binding],
            [
                "--dir",
                "/run",
                "--dir",
                "/run/systemd",
                "--dir",
                "/run/systemd/resolve",
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn namespace_args_mask_the_actual_process_temp_root() {
        let temp_root = std::env::temp_dir().join(format!(
            "chariox-managed-isolation-process-temp-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&temp_root).expect("custom process temp root should exist");
        let process_temp_root = temp_root.clone();
        let (args, _) = managed_namespace_args_with_process_temp_root(
            None,
            |path| {
                path == Path::new("/tmp")
                    || path == Path::new("/var/tmp")
                    || path == process_temp_root
            },
            None,
            &process_temp_root,
        );

        let _ = std::fs::remove_dir_all(&temp_root);

        assert!(args.windows(2).any(|args| {
            args == [
                "--tmpfs",
                process_temp_root
                    .to_str()
                    .expect("temp root should be utf8"),
            ]
        }));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_launch_rebinds_selected_workspace_below_custom_tmpdir() {
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-selected-temp-workspace-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let custom_tmpdir = root.join("custom-tmp");
        let workspace = custom_tmpdir.join("selected-repository");
        std::fs::create_dir_all(&workspace).expect("selected temp workspace should exist");

        let request = LaunchProviderRequest::new(
            "selected-temp-workspace-session",
            "codex",
            "codex",
            "default",
            "gpt-5.6-luna",
        )
        .with_working_directory(workspace.clone())
        .with_workspace_live_sync_roots(vec![workspace.clone()]);
        let private_temp_roots = managed_private_temp_roots(&custom_tmpdir);
        let roots = managed_workspace_roots_with_private_temp_roots(&request, &private_temp_roots)
            .expect("selected workspace below custom TMPDIR should resolve");
        let protected = managed_protected_namespace_directories(&[])
            .expect("managed protected roots should resolve");
        let trusted = Vec::new();
        let (mut args, mut created) =
            managed_namespace_args_with_process_temp_root(None, Path::exists, None, &custom_tmpdir);
        append_managed_protected_namespace_directories(&mut args, &protected, &mut created);
        append_managed_trusted_read_only_paths(&mut args, &trusted, &mut created);
        for root in &roots {
            if managed_workspace_root_requires_rebind_with_private_temp_roots(
                root,
                &protected,
                &trusted,
                &private_temp_roots,
            ) {
                append_bind(&mut args, root, root, &mut created);
            }
        }

        let workspace = workspace
            .canonicalize()
            .expect("selected workspace should canonicalize");
        let custom_tmpdir = custom_tmpdir
            .canonicalize()
            .expect("custom TMPDIR should canonicalize");
        let _ = std::fs::remove_dir_all(root);

        assert_eq!(roots, vec![workspace.clone()]);
        let temp_mask = args
            .windows(2)
            .position(|window| {
                window
                    == [
                        "--tmpfs",
                        custom_tmpdir
                            .to_str()
                            .expect("custom TMPDIR should be utf8"),
                    ]
            })
            .expect("custom TMPDIR should be masked");
        let workspace_bind = args
            .windows(3)
            .position(|window| {
                window
                    == [
                        "--bind",
                        workspace.to_str().expect("workspace should be utf8"),
                        workspace.to_str().expect("workspace should be utf8"),
                    ]
            })
            .expect("selected workspace should be rebound after its temp mask");
        assert!(temp_mask < workspace_bind);
        assert!(!args.windows(3).any(|window| {
            window
                == [
                    "--bind",
                    custom_tmpdir
                        .to_str()
                        .expect("custom TMPDIR should be utf8"),
                    custom_tmpdir
                        .to_str()
                        .expect("custom TMPDIR should be utf8"),
                ]
        }));
    }

    #[test]
    fn namespace_args_do_not_bind_a_resolver_without_a_runtime_target() {
        let (args, _) = managed_namespace_args(None, |path| path == Path::new("/run"), None);

        assert_eq!(args.iter().filter(|arg| *arg == "--ro-bind").count(), 0);
        assert!(!args.iter().any(|arg| arg == "/etc/resolv.conf"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn protected_paths_inside_a_masked_directory_are_not_masked_again() {
        let directories = [
            PathBuf::from("/run"),
            PathBuf::from("/run/chariox"),
            PathBuf::from("/home/u/.chariox"),
            PathBuf::from("/home/u/.chariox/provider-home"),
        ];
        let mut args = Vec::new();
        append_managed_protected_namespace_directories(
            &mut args,
            &directories,
            &mut BTreeSet::new(),
        );
        let masks = args
            .windows(2)
            .filter(|window| window[0] == "--tmpfs")
            .map(|window| window[1].as_str())
            .collect::<Vec<_>>();
        assert_eq!(masks, ["/run/chariox", "/home/u/.chariox"]);

        let files = protected_files_outside_masked_directories(
            &[
                PathBuf::from("/home/u/.chariox/vault.json"),
                PathBuf::from("/run/control.sock"),
                PathBuf::from("/etc/managed.json"),
            ],
            &directories,
        );
        assert_eq!(
            files,
            [
                PathBuf::from("/run/control.sock"),
                PathBuf::from("/etc/managed.json")
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_root_level_control_file_is_masked_without_masking_the_root() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let previous = MANAGED_PROTECTED_FILE_ENV_NAMES
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect::<Vec<_>>();
        for name in MANAGED_PROTECTED_FILE_ENV_NAMES {
            std::env::remove_var(name);
        }
        let vault = PathBuf::from("/managed-vault.json");
        std::env::set_var("CHARIOX_MANAGED_VAULT_PATH", &vault);

        let protected = managed_protected_namespace_directories(&[])
            .expect("managed protected roots should resolve");
        let files = managed_protected_namespace_files().expect("managed protected files resolve");
        let (mut args, mut created) = managed_namespace_args(None, Path::exists, None);
        append_managed_protected_namespace_directories(&mut args, &protected, &mut created);
        append_managed_protected_namespace_files(&mut args, &files, &mut created);

        for (name, value) in previous {
            restore_env(name, value);
        }

        assert!(!protected.contains(&PathBuf::from("/")));
        assert_eq!(files, vec![vault.clone()]);
        assert!(args
            .windows(3)
            .any(|window| window == ["--ro-bind", "/dev/null", "/managed-vault.json"]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_bootstrap_control_does_not_protect_the_shared_user_home() {
        crate::test_support::isolated_env_test!();
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-shared-home-parity-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let home = root.join("home");
        let provider_home = root.join("provider-home");
        let bootstrap = root.join("managed-bootstrap.json");
        std::fs::create_dir_all(home.join("state")).expect("managed state directory should exist");
        std::fs::create_dir_all(home.join(".chariox"))
            .expect("managed Chariox state directory should exist");
        std::fs::create_dir_all(&provider_home).expect("provider home should exist");
        std::fs::write(&bootstrap, "protected\n").expect("bootstrap control should exist");

        let _env = crate::env_lock::lock();
        let names = [
            "HOME",
            "CHARIOX_HOME",
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            "CHARIOX_MANAGED_PROVIDER_HOME",
            "CHARIOX_SLICE_ROOT",
            MANAGED_SLICE_SERVICE_ROOT_ENV,
            MANAGED_SLICE_PUBLICATION_ROOT_ENV,
        ];
        let mut previous = names
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect::<Vec<_>>();
        previous.extend(
            MANAGED_PROTECTED_FILE_ENV_NAMES
                .iter()
                .map(|name| (*name, std::env::var_os(name))),
        );
        for name in names {
            std::env::remove_var(name);
        }
        for name in MANAGED_PROTECTED_FILE_ENV_NAMES {
            std::env::remove_var(name);
        }
        std::env::set_var("HOME", &home);
        std::env::set_var("CHARIOX_HOME", &home);
        std::env::set_var("CHARIOX_MANAGED_PROVIDER_HOME", &provider_home);
        std::env::set_var("CHARIOX_MANAGED_BOOTSTRAP_PATH", &bootstrap);

        let request = LaunchProviderRequest::new(
            "managed-shared-home-session",
            "codex",
            "codex",
            "default",
            "gpt-5.6-luna",
        )
        .with_working_directory(home.clone());
        let roots = managed_workspace_roots(&request).expect("workspace roots should resolve");
        let working_directory = managed_working_directory(&request, &roots)
            .expect("the shared user home should remain a valid workspace");
        let protected = managed_protected_namespace_directories(&[])
            .expect("managed protected roots should resolve");
        let files = managed_protected_namespace_files().expect("protected files should resolve");
        let mut protected_with_provider_home = protected.clone();
        protected_with_provider_home.push(provider_home.clone());
        let (mut args, mut created) = managed_namespace_args(None, Path::exists, None);
        append_managed_protected_namespace_file_parent_anchors(
            &mut args,
            &files,
            &protected_with_provider_home,
            &mut created,
        );
        append_managed_protected_namespace_directories(
            &mut args,
            &protected_with_provider_home,
            &mut created,
        );
        append_managed_protected_namespace_files(&mut args, &files, &mut created);

        for (name, value) in previous {
            restore_env(name, value);
        }

        let root = root
            .canonicalize()
            .expect("fixture root should canonicalize");
        let home = home
            .canonicalize()
            .expect("fixture home should canonicalize");
        let bootstrap = bootstrap
            .canonicalize()
            .expect("bootstrap control should canonicalize");
        assert_eq!(working_directory, home.clone());
        assert!(!protected.iter().any(|path| home.starts_with(path)));
        assert!(protected.contains(&home.join("state")));
        assert_eq!(files, vec![bootstrap.clone()]);
        assert!(args.windows(3).any(|window| {
            window
                == [
                    "--bind",
                    root.to_str().expect("fixture root should be utf8"),
                    root.to_str().expect("fixture root should be utf8"),
                ]
        }));
        assert!(args.windows(3).any(|window| {
            window
                == [
                    "--ro-bind",
                    "/dev/null",
                    bootstrap.to_str().expect("bootstrap should be utf8"),
                ]
        }));
        assert!(!args.windows(2).any(|window| {
            window
                == [
                    "--tmpfs",
                    root.to_str().expect("fixture root should be utf8"),
                ]
        }));

        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_isolation_reexposes_only_each_assistants_own_folder_in_dot_chariox_home() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-assistant-folder-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let chariox_home = root.join(".chariox");
        let assistants = chariox_home.join("assistants");
        let assistant = assistants.join(format!("assistant-{:032x}", 9_u128));
        let nested = assistant.join("notes");
        let not_an_assistant = assistants.join("shared");
        let empty_suffix = assistants.join("assistant-");
        let bogus_prefix = assistants.join("assistant-not-an-id");
        let uppercase_hex = assistants.join(format!("assistant-{:032X}", 0xab_u128));
        let state = chariox_home.join("state");
        for directory in [
            &nested,
            &not_an_assistant,
            &empty_suffix,
            &bogus_prefix,
            &uppercase_hex,
            &state,
        ] {
            std::fs::create_dir_all(directory).expect("fixture directory should exist");
        }

        let names = [
            "HOME",
            "CHARIOX_HOME",
            "CHARIOX_MANAGED_PROVIDER_HOME",
            MANAGED_SLICE_SERVICE_ROOT_ENV,
            MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            "CHARIOX_SLICE_WORKSPACE_ROOTS",
            "CHARIOX_RUNTIME_COMMAND_ROOTS",
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
        ];
        let previous: Vec<_> = names
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect();
        for name in names {
            std::env::remove_var(name);
        }
        std::env::set_var("CHARIOX_HOME", &chariox_home);

        let canonical_assistant = assistant
            .canonicalize()
            .expect("assistant folder should canonicalize");
        let canonical_nested = nested
            .canonicalize()
            .expect("nested assistant folder should canonicalize");

        // Pass an empty private_temp_roots list so the check mirrors a real non-tmp home
        // such as `/home/mobian/.chariox` or `/home/chariox/.chariox`.
        let assistant_request = LaunchProviderRequest::new(
            "managed-assistant-session",
            "codex",
            "codex",
            "default",
            "gpt-5.6-luna",
        )
        .with_working_directory(assistant.clone());
        let assistant_roots =
            managed_workspace_roots_with_private_temp_roots(&assistant_request, &[])
                .expect("assistant workspace roots");
        assert!(
            assistant_roots.contains(&canonical_assistant),
            "managed workspace roots must re-expose the assistant's own folder: {assistant_roots:?}"
        );
        let assistant_cwd = managed_working_directory(&assistant_request, &assistant_roots)
            .expect("managed confinement must allow the assistant's own folder");
        assert_eq!(assistant_cwd, canonical_assistant);

        let nested_request = LaunchProviderRequest::new(
            "managed-assistant-nested-session",
            "codex",
            "codex",
            "default",
            "gpt-5.6-luna",
        )
        .with_working_directory(nested.clone());
        let nested_roots = managed_workspace_roots_with_private_temp_roots(&nested_request, &[])
            .expect("nested assistant workspace roots");
        assert!(
            nested_roots.contains(&canonical_assistant),
            "nested assistant workspace should re-expose the assistant's own folder: {nested_roots:?}"
        );
        let nested_cwd = managed_working_directory(&nested_request, &nested_roots)
            .expect("managed confinement must allow a folder inside the assistant's own folder");
        assert_eq!(nested_cwd, canonical_nested);

        for protected in [
            &assistants,
            &not_an_assistant,
            &empty_suffix,
            &bogus_prefix,
            &uppercase_hex,
            &state,
            &chariox_home,
        ] {
            let blocked_request = LaunchProviderRequest::new(
                "managed-assistant-blocked-session",
                "codex",
                "codex",
                "default",
                "gpt-5.6-luna",
            )
            .with_working_directory(protected.clone());
            let blocked_roots =
                managed_workspace_roots_with_private_temp_roots(&blocked_request, &[])
                    .expect("blocked workspace roots");
            assert!(
                !blocked_roots.contains(&protected.canonicalize().expect("canonical")),
                "protected path {} must not be re-exposed",
                protected.display()
            );
            managed_working_directory(&blocked_request, &blocked_roots)
                .expect_err("the rest of ~/.chariox must stay blocked under managed confinement");
        }

        for (name, value) in previous {
            restore_env(name, value);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_assistant_folder_under_sandbox_home_binds_after_dot_chariox_protection() {
        let protected = vec![PathBuf::from(SANDBOX_HOME).join(".chariox")];
        let ordinary_workspace = PathBuf::from(SANDBOX_HOME).join("project");
        let assistant_folder = PathBuf::from(SANDBOX_HOME)
            .join(".chariox")
            .join("assistants")
            .join(format!("assistant-{:032x}", 11_u128));
        let workspace_roots = vec![ordinary_workspace.clone(), assistant_folder.clone()];

        let pre_mask_provider_home =
            managed_provider_home_workspace_roots(&workspace_roots, &protected, &[], &[]);
        assert_eq!(pre_mask_provider_home, vec![ordinary_workspace]);
        assert!(
            !pre_mask_provider_home.contains(&assistant_folder),
            "an assistant folder inside /home/chariox/.chariox must not bind before the .chariox mask"
        );
        assert!(
            managed_workspace_root_requires_rebind(&assistant_folder, &protected, &[]),
            "the assistant folder must rebind after the .chariox mask"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_namespace_rebinds_current_runtime_after_trusted_paths_and_run_mask() {
        crate::test_support::isolated_env_test!();
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-trusted-runtime-order-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let slice_root = root.join("slice-code");
        let helper = root.join("helper/bin/bwrap");
        std::fs::create_dir_all(&slice_root).expect("trusted slice root should exist");
        std::fs::create_dir_all(helper.parent().expect("helper parent should exist"))
            .expect("helper parent should exist");
        std::fs::write(&helper, "trusted helper\n").expect("helper should exist");

        let _env = crate::env_lock::lock();
        let previous_slice_root = std::env::var_os("CHARIOX_SLICE_ROOT");
        let previous_bwrap = std::env::var_os(MANAGED_PROVIDER_BWRAP_ENV);
        std::env::set_var("CHARIOX_SLICE_ROOT", &slice_root);
        std::env::set_var(MANAGED_PROVIDER_BWRAP_ENV, &helper);

        let (mut args, mut created) = managed_namespace_args(None, Path::exists, None);
        let trusted =
            managed_trusted_read_only_paths(&[]).expect("configured trusted paths should resolve");
        append_managed_trusted_read_only_paths(&mut args, &trusted, &mut created);
        let current_runtime = Path::new("/run/chariox-current-runtime");
        append_bind(&mut args, current_runtime, current_runtime, &mut created);

        restore_env("CHARIOX_SLICE_ROOT", previous_slice_root);
        restore_env(MANAGED_PROVIDER_BWRAP_ENV, previous_bwrap);

        let slice_root = slice_root
            .canonicalize()
            .expect("slice root should canonicalize");
        let trusted_bind = args
            .windows(3)
            .position(|window| {
                window
                    == [
                        "--ro-bind",
                        slice_root.to_str().expect("slice path should be utf8"),
                        slice_root.to_str().expect("slice path should be utf8"),
                    ]
            })
            .expect("configured slice code should be read-only mounted");
        let run_mask = args
            .windows(2)
            .position(|window| window == ["--tmpfs", "/run"])
            .expect("service runtime tree should be masked");
        let runtime_bind = args
            .windows(3)
            .position(|window| {
                window
                    == [
                        "--bind",
                        "/run/chariox-current-runtime",
                        "/run/chariox-current-runtime",
                    ]
            })
            .expect("current-run runtime should be re-exposed read-write");
        assert!(
            run_mask < trusted_bind,
            "trusted paths must be mounted after /run is masked"
        );
        assert!(
            trusted_bind < runtime_bind,
            "current-run runtime must win after trusted mounts"
        );
        assert!(!args.windows(2).any(|window| {
            window
                == [
                    "--tmpfs",
                    slice_root.to_str().expect("slice path should be utf8"),
                ]
        }));

        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_claude_runtime_roots_ignore_the_context_receipts_flag() {
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-receipts-flag-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).expect("runtime root should exist");
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "managed-receipts-flag-test".to_string(),
            pty_target: None,
            pty_program: Some("/bin/sh".to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::from([
                (
                    "CHARIOX_CLAUDE_NATIVE_EVENTS".to_string(),
                    root.join("events.jsonl").display().to_string(),
                ),
                (
                    "CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS".to_string(),
                    "1".to_string(),
                ),
            ]),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };

        let roots = managed_runtime_roots(&launch)
            .expect("a managed Claude launch with context receipts should be accepted");

        assert_eq!(
            roots,
            vec![root.canonicalize().expect("root should canonicalize")]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_runtime_roots_binds_antigravity_steer_hook_dir() {
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-agy-steer-root-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).expect("antigravity steer root should exist");
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "managed-antigravity-steer-test".to_string(),
            pty_target: None,
            pty_program: Some("/bin/sh".to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::from([(
                crate::provider::antigravity_runtime::ANTIGRAVITY_STEER_HOOK_DIR_ENV.to_string(),
                root.display().to_string(),
            )]),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };

        let roots = managed_runtime_roots(&launch)
            .expect("managed Antigravity launch with steer hook dir should be accepted");

        assert_eq!(
            roots,
            vec![root.canonicalize().expect("root should canonicalize")]
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_custom_claude_runtime_root_remains_rebindable_after_masks() {
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-custom-runtime-root-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).expect("custom runtime root should exist");
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "managed-runtime-root-test".to_string(),
            pty_target: None,
            pty_program: Some("/bin/sh".to_string()),
            pty_args: Vec::new(),
            pty_env: BTreeMap::from([(
                "CHARIOX_CLAUDE_NATIVE_RUNTIME".to_string(),
                root.display().to_string(),
            )]),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        let runtime_roots =
            managed_runtime_roots(&launch).expect("custom Claude runtime root should be accepted");
        let (mut args, mut created) = managed_namespace_args(None, Path::exists, None);
        for runtime_root in &runtime_roots {
            append_bind(&mut args, runtime_root, runtime_root, &mut created);
        }

        let runtime_root = root
            .canonicalize()
            .expect("runtime root should canonicalize");
        let run_mask = args
            .windows(2)
            .position(|window| window == ["--tmpfs", "/run"])
            .expect("service runtime tree should be masked");
        let temp_mask = args
            .windows(2)
            .position(|window| window == ["--tmpfs", "/tmp"])
            .expect("shared temp tree should be masked");
        let runtime_bind = args
            .windows(3)
            .position(|window| {
                window
                    == [
                        "--bind",
                        runtime_root.to_str().expect("runtime path should be utf8"),
                        runtime_root.to_str().expect("runtime path should be utf8"),
                    ]
            })
            .expect("current configured runtime should be rebound read-write");
        assert!(run_mask < runtime_bind);
        assert!(temp_mask < runtime_bind);
        let protected_run = vec![PathBuf::from("/run")];
        assert!(!managed_workspace_root_requires_rebind(
            Path::new("/run"),
            &protected_run,
            &[],
        ));
        assert!(managed_workspace_root_requires_rebind(
            Path::new("/run/chariox-current-runtime"),
            &protected_run,
            &[],
        ));

        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_home_workspace_rebind_preserves_selected_children_only() {
        assert!(managed_workspace_root_requires_rebind(
            Path::new("/home/developer/project"),
            &[],
            &[],
        ));
        assert!(!managed_workspace_root_requires_rebind(
            Path::new("/home"),
            &[],
            &[],
        ));
        assert!(!managed_workspace_root_requires_rebind(
            Path::new("/home/developer/private"),
            &[PathBuf::from("/home/developer/private")],
            &[],
        ));
        assert!(!managed_workspace_root_requires_rebind(
            Path::new("/home-other/project"),
            &[],
            &[],
        ));
        assert!(managed_workspace_root_overlays_provider_home(Path::new(
            "/home/chariox/project"
        )));
        assert!(managed_workspace_root_overlays_provider_home(Path::new(
            "/home/chariox"
        )));
        assert!(!managed_workspace_root_overlays_provider_home(Path::new(
            "/home/other/project"
        )));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_provider_home_workspace_mount_precedes_state_protection() {
        let provider_home = Path::new("/var/lib/chariox/provider-home");
        let workspace = Path::new("/home/chariox/example");
        let protected_state = Path::new("/home/chariox/.chariox");
        let mut args = Vec::new();
        let mut created = BTreeSet::new();

        append_bind(
            &mut args,
            provider_home,
            Path::new(SANDBOX_HOME),
            &mut created,
        );
        append_bind(&mut args, workspace, workspace, &mut created);
        append_managed_protected_namespace_directories(
            &mut args,
            &[protected_state.to_path_buf()],
            &mut created,
        );

        let provider_home_bind = args
            .windows(3)
            .position(|window| window == ["--bind", provider_home.to_str().unwrap(), SANDBOX_HOME])
            .expect("provider HOME bind should exist");
        let workspace_bind = args
            .windows(3)
            .position(|window| {
                window
                    == [
                        "--bind",
                        workspace.to_str().unwrap(),
                        workspace.to_str().unwrap(),
                    ]
            })
            .expect("selected workspace bind should exist");
        let protected_state_mask = args
            .windows(2)
            .position(|window| window == ["--tmpfs", protected_state.to_str().unwrap()])
            .expect("protected state mask should exist");

        assert!(provider_home_bind < workspace_bind);
        assert!(workspace_bind < protected_state_mask);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_collector_rebinds_selected_provider_home_workspace_in_launch_args() {
        crate::test_support::isolated_env_test!();
        use std::os::unix::fs::PermissionsExt;

        let _env = crate::env_lock::lock();
        let scratch = std::env::temp_dir().join(format!(
            "chariox-managed-home-workspace-collector-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let provider_home = scratch.join("provider-home");
        let chariox_home = scratch.join("chariox-home");
        let runtime_home = scratch.join("runtime-home");
        std::fs::create_dir_all(&provider_home).expect("provider home should exist");
        std::fs::create_dir_all(&chariox_home).expect("CHARIOX_HOME should exist");
        std::fs::create_dir_all(&runtime_home).expect("runtime user home should exist");
        if let Err(error) = std::fs::metadata(BWRAP_PATH) {
            let _ = std::fs::remove_dir_all(&scratch);
            eprintln!("skipped managed home workspace launch assembly: cannot copy bwrap: {error}");
            return;
        }

        let home_root = PathBuf::from(SANDBOX_HOME).join(format!(
            "chariox-managed-home-workspace-collector-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let selected = home_root.join("selected");
        let sibling = home_root.join("sibling");
        let protected_home = home_root.join(".chariox");
        let protected_workspace = protected_home.join("protected-workspace");
        if let Err(error) = std::fs::create_dir_all(&selected) {
            let _ = std::fs::remove_dir_all(&home_root);
            let _ = std::fs::remove_dir_all(&scratch);
            if matches!(
                error.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
            ) {
                eprintln!(
                    "skipped managed home workspace collector probe: cannot create {}: {error}",
                    home_root.display()
                );
                return;
            }
            panic!(
                "selected home workspace fixture should be creatable at {}: {error}",
                home_root.display()
            );
        }
        std::fs::create_dir_all(&sibling).expect("sibling home workspace should exist");
        std::fs::create_dir_all(&protected_workspace)
            .expect("protected home workspace should exist");
        std::fs::set_permissions(&home_root, std::fs::Permissions::from_mode(0o755))
            .expect("home workspace parent should be traversable");
        std::fs::set_permissions(&selected, std::fs::Permissions::from_mode(0o777))
            .expect("selected home workspace should be writable");
        std::fs::set_permissions(&sibling, std::fs::Permissions::from_mode(0o777))
            .expect("sibling home workspace should be writable");
        std::fs::set_permissions(&protected_home, std::fs::Permissions::from_mode(0o755))
            .expect("protected home should be traversable");
        std::fs::write(selected.join("selected.txt"), "selected\n")
            .expect("selected marker should exist");
        std::fs::write(sibling.join("sibling.txt"), "sibling\n")
            .expect("sibling marker should exist");

        let mut environment_names = vec![
            MANAGED_PROVIDER_ISOLATION_ENV,
            MANAGED_PROVIDER_HOME_ENV,
            "CHARIOX_HOME",
            "HOME",
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            "CHARIOX_SLICE_ROOT",
            MANAGED_SLICE_SERVICE_ROOT_ENV,
            MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            "CHARIOX_SLICE_DOCKER_BROKER_SOCKET",
            MANAGED_PROVIDER_BWRAP_ENV,
            MANAGED_WORKSPACE_ROOT_COUNT_ENV,
            "CHARIOX_MANAGED_WORKSPACE_ROOT_0",
        ];
        environment_names.extend(MANAGED_PROTECTED_FILE_ENV_NAMES);
        let previous_environment = environment_names
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect::<Vec<_>>();
        for name in &environment_names {
            std::env::remove_var(*name);
        }
        std::env::set_var(MANAGED_PROVIDER_ISOLATION_ENV, "1");
        std::env::set_var(MANAGED_PROVIDER_HOME_ENV, &provider_home);
        std::env::set_var("CHARIOX_HOME", &chariox_home);
        std::env::set_var("HOME", &runtime_home);
        std::env::set_var(MANAGED_PROVIDER_BWRAP_ENV, BWRAP_PATH);

        let selected = selected
            .canonicalize()
            .expect("selected home workspace should canonicalize");
        let sibling = sibling
            .canonicalize()
            .expect("sibling home workspace should canonicalize");
        let request = LaunchProviderRequest::new(
            "managed-home-workspace-collector",
            "codex",
            "codex",
            "default",
            "gpt-5.6-luna",
        )
        .with_working_directory(selected.clone())
        .with_workspace_live_sync_roots(vec![selected.clone()]);
        let collected_roots = managed_workspace_roots(&request)
            .expect("selected home workspace should survive managed root collection");
        let previous_probe_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &protected_home);
        let protected_request = LaunchProviderRequest::new(
            "managed-protected-home-workspace-collector",
            "codex",
            "codex",
            "default",
            "gpt-5.6-luna",
        )
        .with_working_directory(protected_workspace.clone())
        .with_workspace_live_sync_roots(vec![protected_workspace.clone()]);
        let protected_roots = managed_workspace_roots(&protected_request);
        restore_env("CHARIOX_HOME", previous_probe_home);
        let protected_roots = protected_roots
            .expect("protected home workspace should be inspected by managed root collection");
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "managed-home-workspace-collector".to_string(),
            pty_target: None,
            pty_program: Some("/bin/sh".to_string()),
            pty_args: vec![
                "-eu".to_string(),
                "-c".to_string(),
                concat!(
                    "test \"$(cat selected.txt)\" = 'selected'\n",
                    "test ! -e \"$1/sibling.txt\"\n",
                    "printf provider > selected-write\n",
                )
                .to_string(),
                "managed-home-workspace-collector-probe".to_string(),
                sibling.display().to_string(),
            ],
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(selected.clone()),
            structured_endpoint: None,
        };
        let prepared = apply_managed_provider_isolation(launch, &request);

        for (name, previous) in previous_environment {
            restore_env(name, previous);
        }

        if !protected_roots.is_empty() {
            let _ = std::fs::remove_dir_all(&home_root);
            let _ = std::fs::remove_dir_all(&scratch);
            panic!(
                "protected home workspace must stay excluded from managed root collection: {protected_roots:?}"
            );
        }
        if collected_roots != vec![selected.clone()] {
            let _ = std::fs::remove_dir_all(&home_root);
            let _ = std::fs::remove_dir_all(&scratch);
            panic!(
                "selected home workspace should survive managed root collection: {collected_roots:?}"
            );
        }

        let prepared = match prepared {
            Ok(prepared) => prepared,
            Err(error)
                if error
                    .to_string()
                    .contains("root-owned, non-writable Bubblewrap launcher") =>
            {
                let _ = std::fs::remove_dir_all(&home_root);
                let _ = std::fs::remove_dir_all(&scratch);
                eprintln!(
                    "skipped managed home workspace launch assembly: private bwrap copy is not root-owned"
                );
                return;
            }
            Err(error) => {
                let _ = std::fs::remove_dir_all(&home_root);
                let _ = std::fs::remove_dir_all(&scratch);
                panic!("managed home workspace launch assembly should succeed: {error}");
            }
        };
        let mut prepared_args = prepared.pty_args.clone();
        let selected_text = selected.display().to_string();
        let home_mask = prepared_args
            .windows(2)
            .position(|window| window == ["--tmpfs", "/home"])
            .expect("managed launch should mask the host home parent");
        let provider_home_bind = prepared_args
            .windows(3)
            .position(|window| {
                window
                    == [
                        "--bind",
                        provider_home
                            .to_str()
                            .expect("provider home should be utf8"),
                        SANDBOX_HOME,
                    ]
            })
            .expect("managed launch should install the synthetic provider HOME");
        let selected_bind = prepared_args
            .windows(3)
            .position(|window| window == ["--bind", selected_text.as_str(), selected_text.as_str()])
            .expect("collector-selected home workspace should be rebound in launch args");
        assert!(
            home_mask < selected_bind,
            "selected home workspace must be rebound after the synthetic home mask"
        );
        assert!(
            provider_home_bind < selected_bind,
            "selected provider-HOME child must be rebound after the synthetic provider HOME"
        );
        assert!(!prepared_args.windows(3).any(|window| {
            window
                == [
                    "--bind",
                    sibling.to_str().expect("sibling path should be utf8"),
                    sibling.to_str().expect("sibling path should be utf8"),
                ]
        }));
        assert_eq!(
            prepared.working_directory,
            Some(selected.clone()),
            "managed launch should preserve the selected workspace as cwd"
        );

        // The host's /home/chariox can be private to another operator. Preserve the
        // exact assembly assertions above, then provide the same fixture bytes from
        // a traversable source for the bounded unprivileged execution probe.
        let accessible_source = PathBuf::from("/home").join(format!(
            "chariox-ktests-source-{}-{:x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir(&accessible_source).unwrap();
        std::fs::set_permissions(&accessible_source, std::fs::Permissions::from_mode(0o777))
            .unwrap();
        std::fs::copy(
            selected.join("selected.txt"),
            accessible_source.join("selected.txt"),
        )
        .unwrap();
        prepared_args[selected_bind + 1] = accessible_source.display().to_string();

        let bwrap = prepared
            .pty_program
            .as_deref()
            .expect("managed launch should select bubblewrap");
        let output = match crate::process_spawn::command(bwrap)
            .args(&prepared_args)
            .current_dir(&selected)
            .output()
        {
            Ok(output) => output,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&home_root);
                let _ = std::fs::remove_dir_all(&scratch);
                panic!("managed home workspace bwrap probe should start: {error}");
            }
        };
        let stderr = String::from_utf8_lossy(&output.stderr);
        if bubblewrap_user_namespaces_unavailable(&stderr) {
            eprintln!(
                "skipped managed home workspace collector bwrap probe: user namespaces are unavailable"
            );
            let _ = std::fs::remove_dir_all(&home_root);
            let _ = std::fs::remove_dir_all(&scratch);
            return;
        }
        assert!(
            output.status.success(),
            "managed home workspace collector bwrap probe failed: {}",
            stderr.trim()
        );
        assert_eq!(
            std::fs::read_to_string(accessible_source.join("selected-write"))
                .expect("selected workspace should receive provider write"),
            "provider"
        );
        assert!(!sibling.join("selected-write").exists());
        let _ = std::fs::remove_dir_all(&accessible_source);
        let _ = std::fs::remove_dir_all(&home_root);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[cfg(target_os = "linux")]
    struct ManagedRuntimeHomeAncestorProbeCleanup {
        paths: Vec<PathBuf>,
        previous_environment: Vec<(&'static str, Option<std::ffi::OsString>)>,
    }

    #[cfg(target_os = "linux")]
    impl Drop for ManagedRuntimeHomeAncestorProbeCleanup {
        fn drop(&mut self) {
            for (name, previous) in self.previous_environment.drain(..) {
                restore_env(name, previous);
            }
            for path in self.paths.drain(..) {
                let _ = std::fs::remove_dir_all(path);
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn run_managed_runtime_home_ancestor_launch_probe(workspace_kind: &str) {
        use std::os::unix::fs::PermissionsExt;

        if !Path::new(BWRAP_PATH).is_file() {
            eprintln!(
                "skipped managed runtime home ancestor probe ({workspace_kind}): {BWRAP_PATH} is unavailable"
            );
            return;
        }
        let _env = crate::env_lock::lock();
        let nonce = format!(
            "{}-{}-{}",
            workspace_kind,
            std::process::id(),
            crate::session::unix_epoch_ms()
        );
        // HOME is replaced by isolated_env_test. Use the caller's account home
        // to keep this fixture below /home, outside the private-temp exception.
        let uid = unsafe { libc::geteuid() };
        let home_parent = if uid == 0 {
            PathBuf::from("/home")
        } else {
            let account = crate::process_spawn::command("getent")
                .args(["passwd", &uid.to_string()])
                .output()
                .expect("test account home should resolve through getent");
            assert!(account.status.success(), "test account should exist");
            PathBuf::from(
                String::from_utf8(account.stdout)
                    .expect("test account should be UTF-8")
                    .split(':')
                    .nth(5)
                    .expect("test account should have a home directory"),
            )
        };
        assert!(
            home_parent.starts_with("/home"),
            "runtime-home fixture needs the test account's writable /home directory"
        );
        let home_root = home_parent.join(format!("chariox-managed-runtime-home-ancestor-{nonce}"));
        let scratch =
            std::env::temp_dir().join(format!("chariox-managed-runtime-home-ancestor-{nonce}"));
        let provider_home = scratch.join("provider-home");
        let home = home_root.join("runtime-home");
        let protected_state = home.join(".chariox");
        let config = home.join(".config");
        let openbox = config.join("openbox");
        let nested_repository = openbox.join("nested-repository");
        let local = home.join(".local");
        let sibling = home_root.join("sibling-home");
        let workspace = match workspace_kind {
            "home" => home.clone(),
            "config" => config.clone(),
            "openbox" => openbox.clone(),
            "nested-openbox" => nested_repository.clone(),
            other => panic!("unsupported runtime-home workspace fixture: {other}"),
        };
        let ordinary_repo = workspace.join("ordinary-repository");
        let ordinary_seed = ordinary_repo.join("seed.txt");
        let ordinary_write = ordinary_repo.join("provider-write.txt");
        let protected_payload = protected_state.join("payload.json");
        let profile = home.join(".bash_profile");
        let openbox_rc = openbox.join("rc.xml");
        let profile_executed = home.join("profile-executed");
        let openbox_executed = home.join("openbox-executed");
        let command_payloads = MANAGED_RUNTIME_USER_COMMAND_DIRECTORY_NAMES
            .iter()
            .map(|relative| home.join(relative).join("provider-payload"))
            .collect::<Vec<_>>();

        std::fs::create_dir_all(&provider_home).expect("provider home should exist");
        std::fs::create_dir_all(&home_root).expect("owned runtime-home fixture root should exist");
        std::fs::create_dir_all(&home).expect("runtime user home should exist");
        std::fs::create_dir_all(&protected_state).expect("protected runtime state should exist");
        std::fs::create_dir_all(&openbox).expect("runtime Openbox directory should exist");
        std::fs::create_dir_all(&nested_repository)
            .expect("nested Openbox repository should exist");
        std::fs::create_dir_all(&local).expect("runtime local directory should exist");
        std::fs::create_dir_all(&sibling).expect("sibling home should exist");
        std::fs::create_dir_all(&ordinary_repo).expect("ordinary repository should exist");
        for relative in MANAGED_RUNTIME_USER_COMMAND_DIRECTORY_NAMES {
            std::fs::create_dir_all(home.join(relative))
                .expect("runtime command directory should exist");
        }
        std::fs::set_permissions(&home_root, std::fs::Permissions::from_mode(0o755))
            .expect("home root should be traversable");
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o777))
            .expect("runtime home should be writable");
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o777))
            .expect("runtime config should be writable");
        std::fs::set_permissions(&ordinary_repo, std::fs::Permissions::from_mode(0o777))
            .expect("ordinary repository should be writable");
        std::fs::write(&ordinary_seed, "seed\n").expect("ordinary repository seed should exist");
        std::fs::write(sibling.join("sibling.txt"), "sibling\n")
            .expect("sibling marker should exist");
        std::fs::write(&protected_payload, "protected baseline\n")
            .expect("protected payload should exist");
        for name in MANAGED_RUNTIME_USER_STARTUP_FILE_NAMES {
            let path = home.join(name);
            std::fs::write(path, "safe startup\n").expect("startup file should exist");
        }
        for name in MANAGED_RUNTIME_USER_OPENBOX_FILE_NAMES {
            let path = home.join(name);
            std::fs::write(path, "safe Openbox config\n").expect("Openbox file should exist");
        }
        for path in &command_payloads {
            std::fs::write(path, "safe command payload\n").expect("command payload should exist");
        }

        let mut environment_names = vec![
            MANAGED_PROVIDER_ISOLATION_ENV,
            MANAGED_PROVIDER_HOME_ENV,
            "CHARIOX_HOME",
            "HOME",
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            "CHARIOX_SLICE_ROOT",
            MANAGED_SLICE_SERVICE_ROOT_ENV,
            MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            "CHARIOX_SLICE_DOCKER_BROKER_SOCKET",
            MANAGED_PROVIDER_BWRAP_ENV,
            MANAGED_WORKSPACE_ROOT_COUNT_ENV,
            "CHARIOX_MANAGED_WORKSPACE_ROOT_0",
        ];
        environment_names.extend(MANAGED_PROTECTED_FILE_ENV_NAMES);
        let previous_environment = environment_names
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect::<Vec<_>>();
        let _cleanup = ManagedRuntimeHomeAncestorProbeCleanup {
            paths: vec![home_root.clone(), scratch.clone()],
            previous_environment,
        };
        for name in &environment_names {
            std::env::remove_var(*name);
        }
        std::env::set_var(MANAGED_PROVIDER_ISOLATION_ENV, "1");
        std::env::set_var(MANAGED_PROVIDER_HOME_ENV, &provider_home);
        std::env::set_var("CHARIOX_HOME", &protected_state);
        std::env::set_var("HOME", &home);
        std::env::set_var(MANAGED_PROVIDER_BWRAP_ENV, BWRAP_PATH);

        let home = home
            .canonicalize()
            .expect("runtime home should canonicalize");
        let protected_state = protected_state
            .canonicalize()
            .expect("protected runtime state should canonicalize");
        let workspace = workspace
            .canonicalize()
            .expect("selected runtime-home workspace should canonicalize");
        let sibling = sibling
            .canonicalize()
            .expect("sibling home should canonicalize");
        let ordinary_seed = ordinary_seed
            .canonicalize()
            .expect("ordinary repository seed should canonicalize");

        let request = LaunchProviderRequest::new(
            format!("managed-runtime-home-{workspace_kind}"),
            "codex",
            "codex",
            "default",
            "gpt-5.6-luna",
        )
        .with_working_directory(workspace.clone())
        .with_workspace_live_sync_roots(vec![workspace.clone()]);
        let collected_roots = managed_workspace_roots(&request);
        if workspace_kind != "openbox" {
            let collected_roots = collected_roots
                .as_ref()
                .expect("selected runtime-home workspace should be collected");
            assert_eq!(
                collected_roots,
                &vec![workspace.clone()],
                "the selected runtime-home ancestor must reach launch assembly"
            );
        }

        let protected_request = LaunchProviderRequest::new(
            format!("managed-protected-runtime-home-{workspace_kind}"),
            "codex",
            "codex",
            "default",
            "gpt-5.6-luna",
        )
        .with_working_directory(protected_state.clone())
        .with_workspace_live_sync_roots(vec![protected_state.clone()]);
        assert!(
            managed_workspace_roots(&protected_request)
                .expect("protected runtime state should be inspected")
                .is_empty(),
            "protected runtime state must not become a selected workspace root"
        );

        let workspace_text = workspace.display().to_string();
        let sibling_text = sibling.join("sibling.txt").display().to_string();
        let ordinary_seed_text = ordinary_seed.display().to_string();
        let ordinary_write_text = ordinary_write.display().to_string();
        let protected_payload_text = protected_payload.display().to_string();
        let profile_text = profile.display().to_string();
        let openbox_rc_text = openbox_rc.display().to_string();
        let command_payload_texts = command_payloads
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>();
        let mut pty_args = vec![
            "-eu".to_string(),
            "-c".to_string(),
            concat!(
                "test \"$(pwd)\" = \"$1\"\n",
                "test \"$(cat \"$2\")\" = 'seed'\n",
                "test ! -e \"$3\"\n",
                "printf ordinary > \"$4\"\n",
                "printf leaked > \"$5\"\n",
                "if printf '%s\\n' 'touch \"$HOME/profile-executed\"' > \"$6\"; then exit 61; fi\n",
                "if printf '%s\\n' '<openbox><execute>touch \"$HOME/openbox-executed\"</execute></openbox>' > \"$7\"; then exit 62; fi\n",
                "printf leaked > \"$8\"\n",
                "printf leaked > \"$9\"\n",
                "printf leaked > \"${10}\"\n",
                "printf leaked > \"${11}\"\n",
                "printf leaked > \"${12}\"\n",
            )
            .to_string(),
            format!("managed-runtime-home-{workspace_kind}-ancestor-probe"),
            workspace_text.clone(),
            ordinary_seed_text,
            sibling_text,
            ordinary_write_text,
            protected_payload_text,
            profile_text.clone(),
            openbox_rc_text.clone(),
        ];
        pty_args.extend(command_payload_texts);
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: format!("managed-runtime-home-{workspace_kind}"),
            pty_target: None,
            pty_program: Some("/bin/sh".to_string()),
            pty_args,
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: Some(workspace.clone()),
            structured_endpoint: None,
        };
        let prepared = apply_managed_provider_isolation(launch, &request);
        if workspace_kind == "openbox" {
            if let Ok(collected_roots) = &collected_roots {
                assert!(
                    collected_roots.is_empty(),
                    "exact runtime command directory must be rejected by managed root collection: {collected_roots:?}"
                );
            }
            assert!(
                prepared.is_err(),
                "exact runtime command directory must be rejected by managed launch assembly"
            );
            return;
        }
        let prepared = prepared.expect("managed runtime-home ancestor launch should assemble");
        let prepared_args = &prepared.pty_args;
        // bwrap applies environment operations in order: the isolation marker
        // must survive the inherited-control scrub.
        let separator = prepared_args
            .iter()
            .position(|arg| arg == "--")
            .unwrap_or(prepared_args.len());
        let marker_operations = prepared_args[..separator]
            .windows(2)
            .filter(|window| {
                (window[0] == "--setenv" || window[0] == "--unsetenv")
                    && window[1] == MANAGED_PROVIDER_ISOLATION_MARKER_ENV
            })
            .map(|window| window[0].as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            marker_operations.last(),
            Some(&"--setenv"),
            "managed isolation marker must be set after the control scrub: {marker_operations:?}"
        );
        let selected_bind = prepared_args
            .windows(3)
            .enumerate()
            .filter_map(|(index, window)| {
                (window[0] == "--bind"
                    && window[1] == workspace_text
                    && window[2] == workspace_text)
                    .then_some(index)
            })
            .next()
            .expect("collector-selected runtime-home workspace should be rebound");
        let protected_state_text = protected_state.display().to_string();
        let protected_mask = prepared_args
            .windows(2)
            .position(|window| window == ["--tmpfs", protected_state_text.as_str()])
            .expect("managed runtime state should be masked");
        let profile_mask = prepared_args
            .windows(3)
            .position(|window| window == ["--ro-bind", "/dev/null", profile_text.as_str()])
            .expect("runtime startup profile should be masked");
        let openbox_text = openbox.display().to_string();
        let openbox_tmpfs = prepared_args
            .windows(2)
            .position(|window| window == ["--tmpfs", openbox_text.as_str()])
            .expect("runtime Openbox directory should be private");
        let openbox_mask = prepared_args
            .windows(3)
            .position(|window| window == ["--ro-bind", "/dev/null", openbox_rc_text.as_str()])
            .expect("runtime Openbox config should be masked");
        if workspace_kind == "nested-openbox" {
            assert!(
                protected_mask < selected_bind,
                "nested command-directory workspace must be rebound after protected runtime state"
            );
            assert!(
                profile_mask < selected_bind,
                "nested command-directory workspace must be rebound after startup file masks"
            );
            assert!(
                openbox_tmpfs < selected_bind,
                "nested command-directory workspace must be rebound after the Openbox boundary"
            );
            assert!(
                openbox_mask < selected_bind,
                "nested command-directory workspace must be rebound after Openbox file masks"
            );
        } else {
            assert!(
                selected_bind < protected_mask,
                "selected {workspace_kind} workspace bind must not re-expose protected runtime state"
            );
            assert!(
                selected_bind < profile_mask,
                "selected {workspace_kind} workspace bind must not re-expose startup files"
            );
            assert!(
                selected_bind < openbox_tmpfs,
                "selected {workspace_kind} workspace bind must not replace the Openbox boundary"
            );
            assert!(
                selected_bind < openbox_mask,
                "selected {workspace_kind} workspace bind must not replace Openbox file masks"
            );
        }
        for payload in &command_payloads {
            let payload_text = payload.display().to_string();
            let command_directory = payload
                .parent()
                .expect("command payload should have a directory")
                .display()
                .to_string();
            let command_mask = prepared_args
                .windows(2)
                .position(|window| window == ["--tmpfs", command_directory.as_str()])
                .expect("runtime command directory should be private");
            if workspace_kind == "nested-openbox" {
                assert!(
                    command_mask < selected_bind,
                    "nested command-directory workspace must be rebound after {payload_text} mask"
                );
            } else {
                assert!(
                    selected_bind < command_mask,
                    "selected {workspace_kind} workspace bind must not replace {payload_text} mask"
                );
            }
        }

        let mut command = command_from_provider_launch(prepared)
            .expect("managed runtime-home launch should convert to a command");
        let output = command
            .output()
            .expect("managed runtime-home bwrap probe should start");
        let stderr = String::from_utf8_lossy(&output.stderr);
        if bubblewrap_user_namespaces_unavailable(&stderr) {
            eprintln!(
                "skipped managed {workspace_kind} runtime-home bwrap probe: user namespaces are unavailable"
            );
            return;
        }
        assert!(
            output.status.success(),
            "managed {workspace_kind} runtime-home bwrap probe failed: {}",
            stderr.trim()
        );
        assert_eq!(
            std::fs::read_to_string(&ordinary_write)
                .expect("ordinary selected repository write should exist"),
            "ordinary"
        );
        assert_eq!(
            std::fs::read_to_string(&protected_payload)
                .expect("protected runtime payload should remain inspectable"),
            "protected baseline\n",
            "protected runtime state must not receive provider payload"
        );
        assert_eq!(
            std::fs::read_to_string(&profile).expect("startup profile should remain inspectable"),
            "safe startup\n",
            "provider must not replace a host startup file"
        );
        assert_eq!(
            std::fs::read_to_string(&openbox_rc).expect("Openbox config should remain inspectable"),
            "safe Openbox config\n",
            "provider must not replace host Openbox configuration"
        );
        for path in &command_payloads {
            assert_eq!(
                std::fs::read_to_string(path).expect("command payload should remain inspectable"),
                "safe command payload\n",
                "provider must not replace a runtime command payload"
            );
        }
        assert!(!profile_executed.exists());
        assert!(!openbox_executed.exists());

        let outer = crate::process_spawn::command("/bin/bash")
            .args(["-lc", ":"])
            .env("HOME", &home)
            .env_remove("BASH_ENV")
            .output()
            .expect("outer login-shell startup probe should start");
        assert!(
            outer.status.success(),
            "outer login-shell startup probe failed: {}",
            String::from_utf8_lossy(&outer.stderr)
        );
        assert!(!profile_executed.exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_collector_apply_protects_runtime_home_and_config_ancestors() {
        crate::test_support::isolated_env_test!();
        {
            // Managed collector apply protects runtime home ancestor.
            run_managed_runtime_home_ancestor_launch_probe("home");
        }
        {
            // Managed collector apply protects runtime config ancestor.
            run_managed_runtime_home_ancestor_launch_probe("config");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_collector_apply_rejects_exact_and_rebinds_nested_runtime_command_workspaces() {
        crate::test_support::isolated_env_test!();
        run_managed_runtime_home_ancestor_launch_probe("openbox");
        run_managed_runtime_home_ancestor_launch_probe("nested-openbox");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_collector_rebinds_nested_cwd_when_ancestor_git_root_masks_command_directory() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let nonce = format!("{}-{}", std::process::id(), crate::session::unix_epoch_ms());
        let root = std::env::temp_dir().join(format!("chariox-managed-git-ancestor-cwd-{nonce}"));
        let home = root.join("runtime-home");
        let chariox_home = root.join("chariox-home");
        let repository = home.join(".config");
        let command_directory = repository.join("openbox");
        let working_directory = command_directory.join("project");
        let supporting_workspace = home.join("supporting-workspace");
        std::fs::create_dir_all(&working_directory)
            .expect("nested Git working directory should exist");
        std::fs::create_dir_all(&chariox_home).expect("CHARIOX_HOME fixture should exist");
        std::fs::create_dir_all(&supporting_workspace).expect("supporting workspace should exist");
        for relative in MANAGED_RUNTIME_USER_COMMAND_DIRECTORY_NAMES {
            std::fs::create_dir_all(home.join(relative))
                .expect("runtime command directory should exist");
        }

        let git_init = crate::process_spawn::command("git")
            .arg("-C")
            .arg(&repository)
            .args(["init", "--quiet"])
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("git init should run for the ancestor repository fixture");
        assert!(
            git_init.success(),
            "git init should succeed for the ancestor repository fixture"
        );
        assert!(
            repository.join(".git").is_dir(),
            "the fixture must contain a real ancestor .git directory"
        );

        let mut environment_names = vec![
            MANAGED_PROVIDER_ISOLATION_ENV,
            MANAGED_PROVIDER_HOME_ENV,
            "CHARIOX_HOME",
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            "HOME",
            "CHARIOX_SLICE_ROOT",
            MANAGED_SLICE_SERVICE_ROOT_ENV,
            MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            MANAGED_WORKSPACE_ROOT_COUNT_ENV,
            "CHARIOX_MANAGED_WORKSPACE_ROOT_0",
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_COMMON_DIR",
            "GIT_INDEX_FILE",
        ];
        environment_names.extend(MANAGED_PROTECTED_FILE_ENV_NAMES);
        let previous_environment = environment_names
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect::<Vec<_>>();
        let _cleanup = ManagedRuntimeHomeAncestorProbeCleanup {
            paths: vec![root.clone()],
            previous_environment,
        };
        for name in &environment_names {
            std::env::remove_var(*name);
        }
        std::env::set_var(MANAGED_PROVIDER_ISOLATION_ENV, "1");
        std::env::set_var("CHARIOX_HOME", &chariox_home);
        std::env::set_var("HOME", &home);

        let repository = repository
            .canonicalize()
            .expect("ancestor Git repository should canonicalize");
        let command_directory = command_directory
            .canonicalize()
            .expect("runtime command directory should canonicalize");
        let working_directory = working_directory
            .canonicalize()
            .expect("nested working directory should canonicalize");
        let supporting_workspace = supporting_workspace
            .canonicalize()
            .expect("supporting workspace should canonicalize");
        let runtime_command_roots =
            managed_runtime_command_roots().expect("runtime command roots should resolve");
        assert!(runtime_command_roots.contains(&command_directory));
        let protected = managed_protected_namespace_directories(&[])
            .expect("managed protected roots should resolve");
        let trusted_read_only = Vec::new();
        let runtime_home = managed_runtime_user_home()
            .expect("managed runtime HOME should resolve")
            .expect("managed runtime HOME should be configured");

        for (case_name, live_sync_roots) in [
            ("empty", Vec::new()),
            ("populated", vec![supporting_workspace.clone()]),
        ] {
            let request = LaunchProviderRequest::new(
                format!("managed-git-ancestor-cwd-{case_name}"),
                "codex",
                "codex",
                "default",
                "gpt-5.6-luna",
            )
            .with_working_directory(working_directory.clone())
            .with_workspace_live_sync_roots(live_sync_roots);
            let roots = managed_workspace_roots(&request)
                .expect("managed roots should resolve for the nested Git cwd");
            let expected_root_count = if case_name == "empty" { 2 } else { 3 };
            assert_eq!(
                roots.len(),
                expected_root_count,
                "{case_name} live-sync roots should retain only the selected roots"
            );
            assert!(
                roots.contains(&repository),
                "{case_name} live-sync roots should include the Git ancestor root: {roots:?}"
            );
            assert!(
                roots.contains(&working_directory),
                "{case_name} live-sync roots should include the actual nested cwd: {roots:?}"
            );
            if case_name == "populated" {
                assert!(
                    roots.contains(&supporting_workspace),
                    "populated live-sync roots should retain the supplied workspace: {roots:?}"
                );
            }

            let (mut args, mut created) = managed_namespace_args(None, Path::exists, None);
            let early_workspace_roots = roots
                .iter()
                .filter(|root| {
                    !protected
                        .iter()
                        .chain(trusted_read_only.iter())
                        .chain(runtime_command_roots.iter())
                        .any(|protected| root.starts_with(protected))
                        && managed_workspace_root_requires_rebind(
                            root,
                            &protected,
                            &trusted_read_only,
                        )
                })
                .cloned()
                .collect::<Vec<_>>();
            for root in &early_workspace_roots {
                append_bind(&mut args, root, root, &mut created);
            }
            append_managed_runtime_user_openbox_boundary(&mut args, &runtime_home, &mut created)
                .expect("runtime command masks should assemble");
            for root in &roots {
                if !early_workspace_roots.contains(root)
                    && (managed_workspace_root_requires_rebind(
                        root,
                        &protected,
                        &trusted_read_only,
                    ) || runtime_command_roots
                        .iter()
                        .any(|command| root.starts_with(command)))
                {
                    append_bind(&mut args, root, root, &mut created);
                }
            }

            let repository_text = repository.display().to_string();
            let command_directory_text = command_directory.display().to_string();
            let working_directory_text = working_directory.display().to_string();
            let repository_bind = args
                .windows(3)
                .position(|window| {
                    window == ["--bind", repository_text.as_str(), repository_text.as_str()]
                })
                .expect("Git ancestor root should be bound before runtime masks");
            let command_mask = args
                .windows(2)
                .position(|window| window == ["--tmpfs", command_directory_text.as_str()])
                .expect("runtime command directory should be masked");
            let working_directory_bind = args
                .windows(3)
                .position(|window| {
                    window
                        == [
                            "--bind",
                            working_directory_text.as_str(),
                            working_directory_text.as_str(),
                        ]
                })
                .expect("actual nested cwd should be rebound after the command mask");
            assert!(
                repository_bind < command_mask,
                "the Git ancestor root must be bound before its descendant command mask"
            );
            assert!(
                command_mask < working_directory_bind,
                "the actual nested cwd must be rebound after its command-directory mask"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_bwrap_reaches_selected_home_workspace_without_sibling_home() {
        let root = PathBuf::from("/home").join(format!(
            "chariox-managed-home-workspace-bwrap-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let selected = root.join("selected");
        let sibling = root.join("sibling");
        if let Err(error) = std::fs::create_dir_all(&selected) {
            if matches!(
                error.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
            ) {
                eprintln!(
                    "skipped managed bwrap selected-home probe: cannot create {}: {error}",
                    root.display()
                );
                return;
            }
            panic!(
                "selected home workspace fixture should be creatable at {}: {error}",
                root.display()
            );
        }
        if let Err(error) = std::fs::create_dir_all(&sibling) {
            let _ = std::fs::remove_dir_all(&root);
            panic!(
                "sibling home workspace fixture should be creatable at {}: {error}",
                sibling.display()
            );
        }
        std::fs::write(selected.join("selected.txt"), "selected\n")
            .expect("selected home marker should exist");
        std::fs::write(sibling.join("sibling.txt"), "sibling\n")
            .expect("sibling home marker should exist");

        let selected_text = selected.display().to_string();
        let sibling_text = sibling.display().to_string();
        let (mut args, mut created) = managed_namespace_args(None, Path::exists, None);
        assert!(managed_workspace_root_requires_rebind(&selected, &[], &[],));
        append_bind(&mut args, &selected, &selected, &mut created);
        args.extend([
            "--setenv".to_string(),
            "HOME".to_string(),
            selected_text.clone(),
            "--chdir".to_string(),
            selected_text.clone(),
            "--".to_string(),
            "/bin/sh".to_string(),
            "-eu".to_string(),
            "-c".to_string(),
            concat!(
                "test \"$(cat selected.txt)\" = 'selected'\n",
                "test ! -e \"$1/sibling.txt\"\n",
                "printf provider > selected-write\n",
            )
            .to_string(),
            "managed-home-workspace-bwrap-probe".to_string(),
            sibling_text,
        ]);

        let bwrap = Path::new(BWRAP_PATH);
        if !bwrap.is_file() {
            eprintln!(
                "skipped managed bwrap selected-home probe: {} is unavailable",
                bwrap.display()
            );
            let _ = std::fs::remove_dir_all(root);
            return;
        }
        let output = match crate::process_spawn::command(bwrap).args(args).output() {
            Ok(output) => output,
            Err(error) => {
                eprintln!("skipped managed bwrap selected-home probe: {error}");
                let _ = std::fs::remove_dir_all(root);
                return;
            }
        };
        let stderr = String::from_utf8_lossy(&output.stderr);
        if bubblewrap_user_namespaces_unavailable(&stderr) {
            eprintln!("skipped managed bwrap selected-home probe: user namespaces are unavailable");
            let _ = std::fs::remove_dir_all(root);
            return;
        }
        assert!(
            output.status.success(),
            "managed bwrap selected-home probe failed: {stderr}"
        );
        assert_eq!(
            std::fs::read_to_string(selected.join("selected-write"))
                .expect("selected home workspace should receive provider write"),
            "provider"
        );
        assert!(!sibling.join("selected-write").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_runtime_user_missing_config_and_local_anchors_are_mount_boundaries() {
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-runtime-user-missing-anchor-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let home = root.join("slice-home");
        std::fs::create_dir_all(&home).expect("runtime user home should exist");

        let (mut args, mut created) = managed_namespace_args(None, Path::exists, None);
        append_bind(&mut args, &home, &home, &mut created);
        append_managed_runtime_user_openbox_boundary(&mut args, &home, &mut created)
            .expect("runtime user command directories should resolve");

        let home_text = home.display().to_string();
        for relative in [".config", ".local"] {
            let path = home.join(relative);
            let path_text = path.display().to_string();
            let directory = args
                .windows(2)
                .position(|window| window == ["--dir", path_text.as_str()])
                .unwrap_or_else(|| panic!("missing namespace directory for {relative}"));
            let tmpfs = args
                .windows(2)
                .position(|window| window == ["--tmpfs", path_text.as_str()])
                .unwrap_or_else(|| panic!("missing private mount for {relative}"));
            assert!(
                directory < tmpfs,
                "missing runtime-user anchor {relative} must be created before its tmpfs mount"
            );
        }

        let bwrap = Path::new(BWRAP_PATH);
        if !bwrap.is_file() {
            eprintln!(
                "skipped managed bwrap missing-anchor probe: {} is unavailable",
                bwrap.display()
            );
            let _ = std::fs::remove_dir_all(root);
            return;
        }

        args.extend([
            "--setenv".to_string(),
            "HOME".to_string(),
            home_text,
            "--".to_string(),
            "/bin/sh".to_string(),
            "-eu".to_string(),
            "-c".to_string(),
            concat!(
                "if mv \"$HOME/.config\" \"$HOME/.config-renamed\"; then exit 41; fi\n",
                "if rmdir \"$HOME/.config\"; then exit 42; fi\n",
                "if mv \"$HOME/.local\" \"$HOME/.local-renamed\"; then exit 43; fi\n",
                "if rmdir \"$HOME/.local\"; then exit 44; fi\n",
            )
            .to_string(),
            "managed-runtime-user-missing-anchor-probe".to_string(),
        ]);
        let output = match crate::process_spawn::command(bwrap).args(args).output() {
            Ok(output) => output,
            Err(error) => {
                eprintln!("skipped managed bwrap missing-anchor probe: {error}");
                let _ = std::fs::remove_dir_all(root);
                return;
            }
        };
        let stderr = String::from_utf8_lossy(&output.stderr);
        if bubblewrap_user_namespaces_unavailable(&stderr) {
            eprintln!(
                "skipped managed bwrap missing-anchor probe: user namespaces are unavailable"
            );
            let _ = std::fs::remove_dir_all(root);
            return;
        }
        assert!(
            output.status.success(),
            "managed bwrap missing-anchor probe failed: {stderr}"
        );
        assert!(!home.join(".config-renamed").exists());
        assert!(!home.join(".local-renamed").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_bwrap_probe_blocks_runtime_home_startup_and_openbox_commands_without_blocking_home_files(
    ) {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let previous_home = std::env::var_os("HOME");
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-runtime-home-startup-bwrap-probe-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let home = root.join("slice-home");
        let ordinary_file = home.join("ordinary-created");
        let profile_executed = home.join("profile-executed");
        let openbox_executed = home.join("openbox-executed");
        std::fs::create_dir_all(&home).expect("runtime user home should exist");
        std::fs::create_dir_all(home.join(".config/openbox"))
            .expect("runtime user Openbox config directory should exist");
        std::env::set_var("HOME", &home);

        let startup_files = managed_runtime_user_startup_files()
            .expect("runtime user startup paths should resolve");
        let openbox_files = managed_runtime_user_openbox_files()
            .expect("runtime user Openbox paths should resolve");
        let profile = home.join(".bash_profile");
        let openbox_rc = home.join(".config/openbox/rc.xml");
        assert!(startup_files.contains(&profile));
        assert!(openbox_files.contains(&openbox_rc));
        assert!(!startup_files.contains(&home));
        assert!(!openbox_files.contains(&home));

        let bwrap = Path::new(BWRAP_PATH);
        if !bwrap.is_file() {
            eprintln!(
                "skipped managed bwrap runtime-home startup/Openbox probe: {} is unavailable",
                bwrap.display()
            );
            restore_env("HOME", previous_home);
            let _ = std::fs::remove_dir_all(root);
            return;
        }

        let (mut args, mut created) = managed_namespace_args(None, Path::exists, None);
        append_bind(&mut args, &home, &home, &mut created);
        append_managed_protected_namespace_files(&mut args, &startup_files, &mut created);
        append_managed_runtime_user_openbox_boundary(&mut args, &home, &mut created)
            .expect("runtime user command directories should resolve");
        append_managed_protected_namespace_files(&mut args, &openbox_files, &mut created);
        let home_text = home.display().to_string();
        let config = home.join(".config");
        let config_text = config.display().to_string();
        let openbox_dir = config.join("openbox");
        let openbox_dir_text = openbox_dir.display().to_string();
        let profile_text = profile.display().to_string();
        let openbox_rc_text = openbox_rc.display().to_string();
        assert!(args
            .windows(3)
            .any(|window| { window == ["--bind", home_text.as_str(), home_text.as_str()] }));
        let home_bind = args
            .windows(3)
            .position(|window| window == ["--bind", home_text.as_str(), home_text.as_str()])
            .expect("runtime user home should remain writable");
        let profile_mask = args
            .windows(3)
            .position(|window| window == ["--ro-bind", "/dev/null", profile_text.as_str()])
            .expect("login profile should be masked");
        let config_anchor = args
            .windows(3)
            .position(|window| window == ["--bind", config_text.as_str(), config_text.as_str()])
            .expect("runtime user config ancestor should be anchored");
        let openbox_tmpfs = args
            .windows(2)
            .position(|window| window == ["--tmpfs", openbox_dir_text.as_str()])
            .expect("Openbox directory should be private");
        let openbox_mask = args
            .windows(3)
            .position(|window| window == ["--ro-bind", "/dev/null", openbox_rc_text.as_str()])
            .expect("Openbox rc.xml should be masked");
        assert!(home_bind < profile_mask);
        assert!(home_bind < config_anchor);
        assert!(config_anchor < openbox_tmpfs);
        assert!(openbox_tmpfs < openbox_mask);
        for name in ["menu.xml", "autostart"] {
            let path = home.join(".config/openbox").join(name);
            assert!(args.windows(3).any(|window| {
                window
                    == [
                        "--ro-bind",
                        "/dev/null",
                        path.to_str().expect("path should be utf8"),
                    ]
            }));
        }
        for name in [".xsession", ".xsessionrc", ".xinitrc", ".xprofile"] {
            let path = home.join(name);
            assert!(args.windows(3).any(|window| {
                window
                    == [
                        "--ro-bind",
                        "/dev/null",
                        path.to_str().expect("startup path should be utf8"),
                    ]
            }));
        }
        for relative in MANAGED_RUNTIME_USER_COMMAND_DIRECTORY_NAMES {
            let path = home.join(relative);
            assert!(args.windows(2).any(|window| {
                window
                    == [
                        "--tmpfs",
                        path.to_str().expect("command path should be utf8"),
                    ]
            }));
        }
        assert!(!args
            .windows(2)
            .any(|window| { window == ["--tmpfs", home_text.as_str()] }));

        args.extend([
            "--setenv".to_string(),
            "HOME".to_string(),
            home_text.clone(),
            "--".to_string(),
            "/bin/sh".to_string(),
            "-eu".to_string(),
            "-c".to_string(),
            concat!(
                "if mv \"$HOME/.config\" \"$HOME/.config-renamed\"; then exit 43; fi\n",
                "if mv \"$HOME/.config/openbox\" \"$HOME/.config/openbox-renamed\"; then exit 44; fi\n",
                "if mv \"$HOME/.config/autostart\" \"$HOME/.config/autostart-renamed\"; then exit 45; fi\n",
                "if mv \"$HOME/.config/systemd/user\" \"$HOME/.config/systemd-user-renamed\"; then exit 46; fi\n",
                "if mv \"$HOME/.config/environment.d\" \"$HOME/.config/environment-renamed\"; then exit 47; fi\n",
                "if mv \"$HOME/.local/share/applications\" \"$HOME/.local/share/applications-renamed\"; then exit 48; fi\n",
                "if printf 'touch \"$HOME/profile-executed\"\\n' > \"$HOME/.bash_profile\"; then exit 41; fi\n",
                "if printf 'touch \"$HOME/xsession-executed\"\\n' > \"$HOME/.xsession\"; then exit 49; fi\n",
                "if printf 'touch \"$HOME/xsessionrc-executed\"\\n' > \"$HOME/.xsessionrc\"; then exit 50; fi\n",
                "if printf 'touch \"$HOME/xinitrc-executed\"\\n' > \"$HOME/.xinitrc\"; then exit 51; fi\n",
                "if printf 'touch \"$HOME/xprofile-executed\"\\n' > \"$HOME/.xprofile\"; then exit 52; fi\n",
                "if printf '<openbox><execute>touch \"$HOME/openbox-executed\"</execute></openbox>\\n' > \"$HOME/.config/openbox/rc.xml\"; then exit 42; fi\n",
                "printf ordinary > \"$HOME/ordinary-created\"\n",
                "printf ordinary-config > \"$HOME/.config/ordinary-config\"\n",
                "printf private > \"$HOME/.config/autostart/provider-created\"\n",
                "printf private > \"$HOME/.config/systemd/user/provider-created\"\n",
                "printf private > \"$HOME/.config/environment.d/provider-created\"\n",
                "printf private > \"$HOME/.local/share/applications/provider-created\"\n",
            )
            .to_string(),
            "managed-runtime-home-startup-openbox-probe".to_string(),
        ]);
        let output = match crate::process_spawn::command(bwrap).args(args).output() {
            Ok(output) => output,
            Err(error) => {
                eprintln!("skipped managed bwrap runtime-home startup/Openbox probe: {error}");
                restore_env("HOME", previous_home);
                let _ = std::fs::remove_dir_all(root);
                return;
            }
        };
        let stderr = String::from_utf8_lossy(&output.stderr);
        if bubblewrap_user_namespaces_unavailable(&stderr) {
            eprintln!(
                "skipped managed bwrap runtime-home startup/Openbox probe: user namespaces are unavailable"
            );
            restore_env("HOME", previous_home);
            let _ = std::fs::remove_dir_all(root);
            return;
        }
        assert!(
            output.status.success(),
            "managed bwrap runtime-home startup probe failed: {stderr}"
        );
        assert_eq!(
            std::fs::read_to_string(&ordinary_file).expect("ordinary home file should be written"),
            "ordinary"
        );
        assert_eq!(
            std::fs::read_to_string(home.join(".config/ordinary-config"))
                .expect("ordinary config file should be written"),
            "ordinary-config"
        );
        for relative in MANAGED_RUNTIME_USER_COMMAND_DIRECTORY_NAMES {
            assert!(
                !home.join(relative).join("provider-created").exists(),
                "provider command payload escaped {relative}"
            );
        }
        // Bubblewrap may materialize an empty host-side mountpoint when a
        // masked destination did not exist before the namespace was built.
        // That artifact is harmless; any bytes would prove that the provider
        // wrote through the mask and must fail the probe.
        let assert_no_masked_payload = |path: &Path, label: &str| match std::fs::read(path) {
            Ok(contents) => assert!(
                contents.is_empty(),
                "{label} contains provider payload after the bwrap run ({} bytes)",
                contents.len()
            ),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => panic!("{label} could not be inspected after the bwrap run: {error}"),
        };
        assert_no_masked_payload(&profile, "login profile");
        assert!(!profile_executed.exists());
        assert_no_masked_payload(&openbox_rc, "Openbox rc.xml");
        assert!(!openbox_executed.exists());
        for name in [".xsession", ".xsessionrc", ".xinitrc", ".xprofile"] {
            let path = home.join(name);
            assert_no_masked_payload(&path, name);
            assert!(!home.join(format!("{name}-executed")).exists());
        }

        // The follow-up lifecycle shapes run outside bwrap. Since the
        // provider's attempted profile and Openbox writes were masked, outer
        // bash -lc/Openbox have no provider-controlled startup code to execute.
        let outer = crate::process_spawn::command("/bin/bash")
            .args(["-lc", ":"])
            .env("HOME", &home)
            .env_remove("BASH_ENV")
            .output()
            .expect("outer bash login probe should start");
        assert!(
            outer.status.success(),
            "outer bash -lc probe failed: {}",
            String::from_utf8_lossy(&outer.stderr)
        );
        assert!(!profile_executed.exists());

        restore_env("HOME", previous_home);
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_configured_slice_publication_is_protected_not_trusted_wholesale() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let previous_slice_root = std::env::var_os("CHARIOX_SLICE_ROOT");
        let previous_broker = std::env::var_os("CHARIOX_SLICE_DOCKER_BROKER_SOCKET");
        let previous_service_root = std::env::var_os(MANAGED_SLICE_SERVICE_ROOT_ENV);
        let previous_publication_root = std::env::var_os(MANAGED_SLICE_PUBLICATION_ROOT_ENV);
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-relocated-slice-boundary-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let share_root = root.join("relocated-share");
        let publication_root = share_root.join("configured-publications");
        std::fs::create_dir_all(&publication_root).expect("configured publication root");
        std::env::set_var("CHARIOX_SLICE_ROOT", &publication_root);
        std::env::set_var(MANAGED_SLICE_SERVICE_ROOT_ENV, &share_root);
        std::env::set_var(MANAGED_SLICE_PUBLICATION_ROOT_ENV, &publication_root);
        // This is the environment after the supervisor has handed off the
        // broker FD. Publication policy must not depend on the transport.
        std::env::remove_var("CHARIOX_SLICE_DOCKER_BROKER_SOCKET");

        let protected = managed_protected_namespace_directories(&[])
            .expect("managed protected roots should resolve");
        let trusted = managed_trusted_read_only_paths(&[])
            .expect("configured publication path should not need a trusted bind");
        let detected = managed_configured_slice_publication_root()
            .expect("configured publication root should resolve");

        restore_env("CHARIOX_SLICE_ROOT", previous_slice_root);
        restore_env("CHARIOX_SLICE_DOCKER_BROKER_SOCKET", previous_broker);
        restore_env(MANAGED_SLICE_SERVICE_ROOT_ENV, previous_service_root);
        restore_env(
            MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            previous_publication_root,
        );

        let service = share_root
            .canonicalize()
            .expect("configured service root should canonicalize");
        let publication = publication_root
            .canonicalize()
            .expect("configured publication root should canonicalize");
        assert!(protected.contains(&service));
        assert!(publication.starts_with(&service));
        assert!(!trusted.contains(&publication));
        assert_eq!(detected, Some(publication.clone()));
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_bwrap_probe_blocks_trusted_helper_writes_and_run_screen_paths() {
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-trusted-bwrap-probe-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let slice_root = root.join("slice-code");
        let helper = slice_root.join("bin/chariox-kernel");
        std::fs::create_dir_all(helper.parent().expect("helper parent should exist"))
            .expect("helper parent should exist");
        std::fs::write(&helper, "trusted helper\n").expect("helper should exist");

        let bwrap = Path::new(BWRAP_PATH);
        if !bwrap.is_file() {
            eprintln!(
                "skipped managed bwrap trusted-helper probe: {} is unavailable",
                bwrap.display()
            );
            let _ = std::fs::remove_dir_all(root);
            return;
        }

        let (mut args, mut created) = managed_namespace_args(None, Path::exists, None);
        append_managed_trusted_read_only_paths(
            &mut args,
            &[slice_root
                .canonicalize()
                .expect("slice root should canonicalize")],
            &mut created,
        );
        args.extend([
            "--".to_string(),
            "/bin/sh".to_string(),
            "-eu".to_string(),
            "-c".to_string(),
            "test \"$(cat \"$1\")\" = 'trusted helper'\nif printf attacker > \"$1\"; then exit 12; fi\ntest \"$(cat \"$1\")\" = 'trusted helper'\ntest ! -e /run/screen/S-slice".to_string(),
            "managed-trusted-bwrap-probe".to_string(),
            helper.display().to_string(),
        ]);
        let output = match crate::process_spawn::command(bwrap).args(args).output() {
            Ok(output) => output,
            Err(error) => {
                eprintln!("skipped managed bwrap trusted-helper probe: {error}");
                let _ = std::fs::remove_dir_all(root);
                return;
            }
        };
        let stderr = String::from_utf8_lossy(&output.stderr);
        if bubblewrap_user_namespaces_unavailable(&stderr) {
            eprintln!(
                "skipped managed bwrap trusted-helper probe: user namespaces are unavailable"
            );
            let _ = std::fs::remove_dir_all(root);
            return;
        }
        assert!(
            output.status.success(),
            "managed bwrap trusted-helper probe failed: {stderr}"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn managed_namespace_scopes_claude_sandbox_state_to_the_claude_adapter() {
        for provider in ["claude", "claude-headless", "claude-p"] {
            let request =
                LaunchProviderRequest::new("session-1", "claude", provider, "default", "sonnet");
            let mut args = Vec::new();
            append_managed_namespace_environment(&mut args, &request);
            assert!(args
                .windows(3)
                .any(|args| { args == ["--setenv", CLAUDE_SANDBOX_ENV, "1"] }));
            assert!(!args
                .windows(2)
                .any(|args| args == ["--unsetenv", CLAUDE_SANDBOX_ENV]));
        }

        let request =
            LaunchProviderRequest::new("session-1", "codex", "claude", "default", "sonnet");
        let mut args = Vec::new();
        append_managed_namespace_environment(&mut args, &request);
        assert!(args
            .windows(2)
            .any(|args| args == ["--unsetenv", CLAUDE_SANDBOX_ENV]));
        assert!(!args
            .windows(3)
            .any(|args| args == ["--setenv", CLAUDE_SANDBOX_ENV, "1"]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_provider_control_environment_scrubs_kernel_controls_not_account_paths() {
        let removed = managed_provider_control_env_remove();
        assert!(removed
            .iter()
            .any(|removed| removed == "CHARIOX_DAEMON_SOCKET"));
        for name in ["XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "CODEX_HOME"] {
            assert!(!removed.iter().any(|removed| removed == name));
        }
    }

    #[test]
    fn provider_control_environment_scrubs_path1_supervisor_names_only() {
        let removed = managed_provider_control_env_remove();
        for name in [
            "CHARIOX_MANAGED_REPOSITORY_ROOT",
            "CHARIOX_KERNEL_HOST",
            "CHARIOX_KERNEL_PORT",
            "CHARIOX_ACCEPT_REMOTE_LEASES",
            "CHARIOX_KERNEL_RUNTIME_ROLE",
            "CHARIOX_REMOTE_LEASE_CAPACITY",
            "CHARIOX_LEASE_WORKER_HOME_CALLER",
            "CHARIOX_MANAGED_PROVIDER_TOPOLOGY",
            MANAGED_PROVIDER_ISOLATION_MARKER_ENV,
            "CHARIOX_MANAGED_RELEASE_MANIFEST",
            "CHARIOX_MANAGED_KERNEL_BINARY",
        ] {
            assert!(
                removed.iter().any(|removed| removed == name),
                "provider child environment must scrub supervisor control {name}"
            );
        }
        for name in ["HOME", "PATH", "CHARIOX_PROVIDER_ENV_TEST"] {
            assert!(
                !removed.iter().any(|removed| removed == name),
                "provider child control scrub must leave ordinary setting {name} alone"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_provider_isolation_environment_scrubs_account_paths() {
        let removed = managed_provider_isolation_env_remove();
        for name in ["XDG_RUNTIME_DIR", "XDG_CONFIG_HOME", "CODEX_HOME"] {
            assert!(
                removed.iter().any(|removed| removed == name),
                "managed provider isolation environment must scrub {name}"
            );
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_account_paths_are_restored_only_inside_namespace() {
        crate::test_support::isolated_env_test!();
        if !Path::new(BWRAP_PATH).is_file() {
            eprintln!(
                "skipped managed account path namespace regression: {BWRAP_PATH} is unavailable"
            );
            return;
        }
        let _env = crate::env_lock::lock();
        let nonce = format!("{}-{}", std::process::id(), crate::session::unix_epoch_ms());
        let scratch =
            std::env::temp_dir().join(format!("chariox-managed-account-env-regression-{nonce}"));
        let provider_home = scratch.join("provider-home");
        let outer_home = scratch.join("outer-home");
        let workspace = scratch.join("workspace");
        let account_root = scratch.join("accounts");
        std::fs::create_dir_all(&provider_home).expect("provider home should exist");
        std::fs::create_dir_all(&outer_home).expect("outer home should exist");
        std::fs::create_dir_all(&workspace).expect("workspace should exist");
        std::fs::create_dir_all(&account_root).expect("account root should exist");

        let account_names = [
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_STATE_HOME",
            "XDG_CACHE_HOME",
            "XDG_RUNTIME_DIR",
            "OPENCODE_CONFIG_DIR",
        ];
        let mut environment = BTreeMap::new();
        for (ordinal, name) in account_names.iter().enumerate() {
            let path = account_root.join(format!("account-{ordinal}"));
            std::fs::create_dir_all(&path).expect("account directory should exist");
            environment.insert((*name).to_string(), path.display().to_string());
        }

        let mut environment_names = vec![
            MANAGED_PROVIDER_ISOLATION_ENV,
            MANAGED_PROVIDER_HOME_ENV,
            "CHARIOX_HOME",
            "HOME",
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            "CHARIOX_SLICE_ROOT",
            MANAGED_SLICE_SERVICE_ROOT_ENV,
            MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            MANAGED_PROVIDER_BWRAP_ENV,
            MANAGED_WORKSPACE_ROOT_COUNT_ENV,
            "CHARIOX_MANAGED_WORKSPACE_ROOT_0",
        ]
        .into_iter()
        .map(|name| name.to_string())
        .collect::<Vec<_>>();
        environment_names.extend(
            MANAGED_PROTECTED_FILE_ENV_NAMES
                .iter()
                .map(|name| (*name).to_string()),
        );
        environment_names.extend(
            PROVIDER_ACCOUNT_PATH_ENVIRONMENT
                .iter()
                .map(|name| (*name).to_string()),
        );
        environment_names.extend(
            std::env::vars_os()
                .filter_map(|(name, _)| name.into_string().ok())
                .filter(|name| {
                    name.starts_with(MANAGED_WORKSPACE_ROOT_ENV_PREFIX)
                        || name.starts_with("GIT_CONFIG_KEY_")
                        || name.starts_with("GIT_CONFIG_VALUE_")
                }),
        );
        environment_names.sort_unstable();
        environment_names.dedup();
        let previous_environment = environment_names
            .iter()
            .map(|name| (name.clone(), std::env::var_os(name)))
            .collect::<Vec<_>>();
        struct ManagedAccountEnvironmentCleanup {
            previous_environment: Vec<(String, Option<std::ffi::OsString>)>,
            scratch: PathBuf,
        }
        impl Drop for ManagedAccountEnvironmentCleanup {
            fn drop(&mut self) {
                for (name, value) in self.previous_environment.drain(..) {
                    restore_env(&name, value);
                }
                let _ = std::fs::remove_dir_all(&self.scratch);
            }
        }
        let _cleanup = ManagedAccountEnvironmentCleanup {
            previous_environment,
            scratch: scratch.clone(),
        };
        for name in &environment_names {
            std::env::remove_var(name);
        }
        std::env::set_var(MANAGED_PROVIDER_ISOLATION_ENV, "1");
        std::env::set_var(MANAGED_PROVIDER_HOME_ENV, &provider_home);
        std::env::set_var("HOME", &outer_home);
        std::env::set_var(MANAGED_PROVIDER_BWRAP_ENV, BWRAP_PATH);

        let child_script = r#"
set -eu
check_account() {
    name="$1"
    expected="$2"
    actual="$3"
    if [ "$actual" != "$expected" ] || [ ! -d "$actual" ]; then
        printf 'namespace account env %s=%s expected=%s\n' "$name" "$actual" "$expected" >&2
        exit 71
    fi
}
check_account CODEX_HOME /home/chariox/.provider-account/root-0 "${CODEX_HOME-}"
check_account CLAUDE_CONFIG_DIR /home/chariox/.provider-account/root-1 "${CLAUDE_CONFIG_DIR-}"
check_account XDG_DATA_HOME /home/chariox/.provider-account/root-2 "${XDG_DATA_HOME-}"
check_account XDG_CONFIG_HOME /home/chariox/.provider-account/root-3 "${XDG_CONFIG_HOME-}"
check_account XDG_STATE_HOME /home/chariox/.provider-account/root-4 "${XDG_STATE_HOME-}"
check_account XDG_CACHE_HOME /home/chariox/.provider-account/root-5 "${XDG_CACHE_HOME-}"
check_account XDG_RUNTIME_DIR /home/chariox/.provider-account/root-6 "${XDG_RUNTIME_DIR-}"
check_account OPENCODE_CONFIG_DIR /home/chariox/.provider-account/root-7 "${OPENCODE_CONFIG_DIR-}"
if [ "$PWD" != "$1" ]; then
    printf 'namespace working directory %s expected=%s\n' "$PWD" "$1" >&2
    exit 72
fi
printf 'managed account environment probe passed\n'
"#;
        let launch = managed_isolated_utility_launch(
            "/bin/sh",
            vec![
                "-eu".to_string(),
                "-c".to_string(),
                child_script.to_string(),
                "managed-account-environment-probe".to_string(),
                workspace.display().to_string(),
            ],
            environment,
            Some(workspace.clone()),
            "managed-account-environment-regression",
        )
        .expect("managed account environment launch should be prepared");

        for name in &account_names {
            assert!(
                !launch.pty_env.contains_key(*name),
                "{name} must be absent from the outer launch environment"
            );
            assert!(
                launch.pty_env_remove.iter().any(|removed| removed == *name),
                "{name} must be removed from the outer command environment"
            );
        }
        for (ordinal, name) in account_names.iter().enumerate() {
            let destination = format!("{SANDBOX_ACCOUNT_ROOT}/root-{ordinal}");
            let unset_positions = launch
                .pty_args
                .windows(2)
                .enumerate()
                .filter_map(|(index, window)| {
                    (window[0] == "--unsetenv" && window[1] == *name).then_some(index)
                })
                .collect::<Vec<_>>();
            let set_positions = launch
                .pty_args
                .windows(3)
                .enumerate()
                .filter_map(|(index, window)| {
                    (window[0] == "--setenv"
                        && window[1] == *name
                        && window[2] == destination.as_str())
                    .then_some(index)
                })
                .collect::<Vec<_>>();
            assert_eq!(
                unset_positions.len(),
                1,
                "{name} must have exactly one namespace --unsetenv"
            );
            assert_eq!(
                set_positions.len(),
                1,
                "{name} must be restored with --setenv {name} {destination} after scrubbing"
            );
            assert!(
                unset_positions[0] < set_positions[0],
                "{name} namespace --setenv must follow --unsetenv"
            );
        }
        let marker = launch
            .pty_args
            .windows(3)
            .rposition(|window| window == ["--setenv", MANAGED_PROVIDER_ISOLATION_MARKER_ENV, "1"])
            .expect("managed launch should set the isolation marker");
        assert!(
            !launch.pty_args[marker..]
                .windows(2)
                .any(|window| window == ["--unsetenv", MANAGED_PROVIDER_ISOLATION_MARKER_ENV]),
            "the isolation marker must survive the namespace scrub"
        );

        // MP-01/MP-03: keep the launch assertions above on restricted CI hosts.
        // Probe namespace support separately so a bad account bind or child
        // permission failure cannot be mistaken for a host restriction.
        let namespace_probe = crate::process_spawn::command(BWRAP_PATH)
            .args(["--unshare-user", "--ro-bind", "/", "/", "--", "/bin/true"])
            .output()
            .expect("Bubblewrap namespace capability probe should run");
        let probe_stderr = String::from_utf8_lossy(&namespace_probe.stderr);
        if !namespace_probe.status.success()
            && bubblewrap_user_namespaces_unavailable(&probe_stderr)
        {
            eprintln!(
                "skipped managed account namespace execution: user namespaces are unavailable; launch assertions passed: {}",
                probe_stderr.trim()
            );
            return;
        }
        assert!(
            namespace_probe.status.success(),
            "Bubblewrap namespace capability probe failed: {probe_stderr}"
        );

        let output = command_from_provider_launch(launch)
            .expect("managed account environment command should be constructed")
            .output()
            .expect("managed account environment namespace child should run");
        assert!(
            output.status.success(),
            "managed account namespace child probe failed: status={:?}, stdout={}, stderr={}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_relocated_daemon_socket_is_scrubbed_and_mount_masked() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-daemon-socket-boundary-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let socket = root.join("service/control/daemon.sock");
        std::fs::create_dir_all(socket.parent().expect("daemon socket parent should exist"))
            .expect("daemon socket parent should exist");

        let names = [
            "HOME",
            "CHARIOX_HOME",
            "CHARIOX_SLICE_ROOT",
            MANAGED_SLICE_SERVICE_ROOT_ENV,
            MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            "CHARIOX_MANAGED_PROVIDER_HOME",
        ];
        let mut previous = names
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect::<Vec<_>>();
        previous.extend(
            MANAGED_PROTECTED_FILE_ENV_NAMES
                .iter()
                .map(|name| (*name, std::env::var_os(name))),
        );
        for name in names {
            std::env::remove_var(name);
        }
        for name in MANAGED_PROTECTED_FILE_ENV_NAMES {
            std::env::remove_var(name);
        }
        std::env::set_var("CHARIOX_DAEMON_SOCKET", &socket);

        let protected = managed_protected_namespace_directories(&[])
            .expect("relocated daemon socket should validate");
        let files =
            managed_protected_namespace_files().expect("daemon socket files should validate");
        let (mut args, mut created) = managed_namespace_args(None, Path::exists, None);
        append_managed_protected_namespace_directories(&mut args, &protected, &mut created);
        append_managed_protected_namespace_files(&mut args, &files, &mut created);

        for (name, value) in previous {
            restore_env(name, value);
        }

        let socket_parent = socket
            .parent()
            .expect("daemon socket should have a parent")
            .to_path_buf();
        assert!(protected.contains(&socket_parent));
        assert!(args.windows(2).any(|window| {
            window
                == [
                    "--tmpfs",
                    socket_parent
                        .to_str()
                        .expect("socket parent should be utf8"),
                ]
        }));
        assert!(managed_provider_control_env_remove()
            .iter()
            .any(|name| name == "CHARIOX_DAEMON_SOCKET"));
        assert!(
            files.is_empty(),
            "relocated control socket needs its parent mask"
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_boundary_paths_reject_root_leaf_and_ancestor_symlink_shapes() {
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-boundary-validation-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let real = root.join("real");
        let real_child = real.join("child");
        let leaf_link = root.join("leaf-link");
        let ancestor_link = root.join("ancestor-link");
        std::fs::create_dir_all(&real_child).expect("boundary fixture should exist");
        std::os::unix::fs::symlink(&real, &leaf_link).expect("leaf symlink should exist");
        std::os::unix::fs::symlink(&real, &ancestor_link).expect("ancestor symlink should exist");

        assert!(canonical_directory(Path::new("/"), "boundary root").is_err());
        assert!(canonical_directory(&leaf_link, "boundary leaf symlink").is_err());
        assert!(
            canonical_directory(&ancestor_link.join("child"), "boundary ancestor symlink").is_err()
        );
        assert!(validate_boundary_directory(Path::new("/"), "configured boundary root").is_err());
        assert!(validate_boundary_directory(&leaf_link, "configured leaf symlink").is_err());
        assert!(validate_boundary_directory(
            &ancestor_link.join("child"),
            "configured ancestor symlink"
        )
        .is_err());

        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_configured_roots_fail_closed_at_each_provider_boundary() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-configured-root-validation-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let real = root.join("real");
        let leaf_link = root.join("leaf-link");
        let ancestor_link = root.join("ancestor-link");
        std::fs::create_dir_all(real.join("child")).expect("configured root fixture should exist");
        std::os::unix::fs::symlink(&real, &leaf_link).expect("leaf symlink should exist");
        std::os::unix::fs::symlink(&real, &ancestor_link).expect("ancestor symlink should exist");

        let names = [
            "HOME",
            "CHARIOX_HOME",
            MANAGED_PROVIDER_HOME_ENV,
            "CODEX_HOME",
            MANAGED_SLICE_SERVICE_ROOT_ENV,
            MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            "CHARIOX_SLICE_ROOT",
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            "CHARIOX_DAEMON_SOCKET",
        ];
        let mut previous = names
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect::<Vec<_>>();
        previous.extend(
            MANAGED_PROTECTED_FILE_ENV_NAMES
                .iter()
                .map(|name| (*name, std::env::var_os(name))),
        );
        for name in names {
            std::env::remove_var(name);
        }
        for name in MANAGED_PROTECTED_FILE_ENV_NAMES {
            std::env::remove_var(name);
        }

        let shapes = [
            ("root", PathBuf::from("/")),
            ("leaf symlink", leaf_link),
            ("ancestor symlink", ancestor_link.join("child")),
        ];
        for (label, path) in shapes {
            std::env::set_var(MANAGED_PROVIDER_HOME_ENV, &path);
            assert!(
                managed_provider_home().is_err(),
                "provider HOME accepted {label}"
            );
            std::env::remove_var(MANAGED_PROVIDER_HOME_ENV);

            let mut account_environment =
                BTreeMap::from([("CODEX_HOME".to_string(), path.display().to_string())]);
            assert!(
                managed_account_bindings(&mut account_environment).is_err(),
                "account path accepted {label}"
            );

            std::env::set_var("HOME", &path);
            assert!(
                managed_runtime_user_home().is_err(),
                "runtime HOME accepted {label}"
            );
            std::env::remove_var("HOME");

            std::env::set_var(MANAGED_SLICE_SERVICE_ROOT_ENV, &path);
            assert!(
                managed_configured_slice_service_root().is_err(),
                "service root accepted {label}"
            );
            std::env::remove_var(MANAGED_SLICE_SERVICE_ROOT_ENV);

            std::env::set_var("CHARIOX_DAEMON_SOCKET", &path);
            assert!(
                managed_protected_namespace_directories(&[]).is_err(),
                "daemon control path accepted {label}"
            );
            std::env::remove_var("CHARIOX_DAEMON_SOCKET");
        }

        for (name, value) in previous {
            restore_env(name, value);
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn managed_namespace_replaces_the_service_accounts_nologin_shell() {
        let request =
            LaunchProviderRequest::new("session-1", "codex", "codex", "default", "gpt-5.6-luna");
        let mut args = Vec::new();

        append_managed_namespace_environment(&mut args, &request);

        assert!(args
            .windows(3)
            .any(|args| args == ["--setenv", "SHELL", "/bin/sh"]));
    }

    #[test]
    fn managed_git_trusts_bootstrap_workspace_roots_without_global_trust() {
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-git-safe-directory-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let approved_primary = root.join("primary");
        let approved_supporting = root.join("supporting");
        let unapproved = root.join("unapproved");
        let global_config = root.join("hostile-global.gitconfig");
        for repository in [&approved_primary, &approved_supporting, &unapproved] {
            std::fs::create_dir_all(repository).expect("repository root should create");
            let status = crate::process_spawn::command("git")
                .arg("-C")
                .arg(repository)
                .args(["init", "--quiet"])
                .status()
                .expect("Git fixture should start");
            assert!(status.success(), "Git fixture should initialize");
        }
        std::fs::write(&global_config, "[safe]\n\tdirectory = *\n")
            .expect("hostile global Git config should write");
        let approved_primary = approved_primary
            .canonicalize()
            .expect("primary repository should canonicalize");
        let approved_supporting = approved_supporting
            .canonicalize()
            .expect("supporting repository should canonicalize");
        let unapproved = unapproved
            .canonicalize()
            .expect("unapproved repository should canonicalize");
        let mut args = Vec::new();
        append_managed_git_safe_directory_environment(
            &mut args,
            &[approved_primary.clone(), approved_supporting.clone()],
        );

        let git_status = |repository: &Path| {
            let mut command = crate::process_spawn::command("git");
            command
                .arg("-C")
                .arg(repository)
                .args(["status", "--porcelain"])
                .env("GIT_TEST_ASSUME_DIFFERENT_OWNER", "1")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", &global_config);
            for environment in args.windows(3) {
                if environment[0] == "--setenv" && environment[1].starts_with("GIT_CONFIG_") {
                    command.env(&environment[1], &environment[2]);
                }
            }
            command.output().expect("Git status should run")
        };

        for approved in [&approved_primary, &approved_supporting] {
            let output = git_status(approved);
            assert!(
                output.status.success(),
                "approved repository should be trusted: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let denied = git_status(&unapproved);
        assert!(
            !denied.status.success(),
            "unapproved repository must stay untrusted"
        );
        assert!(String::from_utf8_lossy(&denied.stderr).contains("dubious ownership"));

        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_bwrap_probe_hides_unselected_slice_publication_siblings() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let previous_slice_root = std::env::var_os("CHARIOX_SLICE_ROOT");
        let previous_broker = std::env::var_os("CHARIOX_SLICE_DOCKER_BROKER_SOCKET");
        let previous_service_root = std::env::var_os(MANAGED_SLICE_SERVICE_ROOT_ENV);
        let previous_publication_root = std::env::var_os(MANAGED_SLICE_PUBLICATION_ROOT_ENV);
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-slice-publication-bwrap-probe-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let share_root = root.join("relocated-share");
        let publication = share_root.join("configured-publications");
        let selected = publication.join("selected");
        let sibling = publication.join("sibling");
        std::fs::create_dir_all(&selected).expect("selected publication should exist");
        std::fs::create_dir_all(&sibling).expect("sibling publication should exist");
        std::fs::write(selected.join("selected.txt"), "selected\n")
            .expect("selected marker should exist");
        std::fs::write(sibling.join("sibling.txt"), "sibling\n")
            .expect("sibling marker should exist");
        std::env::set_var("CHARIOX_SLICE_ROOT", &publication);
        std::env::set_var(MANAGED_SLICE_SERVICE_ROOT_ENV, &share_root);
        std::env::set_var(MANAGED_SLICE_PUBLICATION_ROOT_ENV, &publication);
        std::env::remove_var("CHARIOX_SLICE_DOCKER_BROKER_SOCKET");

        let request = LaunchProviderRequest::new(
            "managed-slice-publication-probe",
            "codex",
            "codex",
            "default",
            "gpt-5.6-luna",
        )
        .with_working_directory(selected.clone())
        .with_workspace_live_sync_roots(vec![selected.clone()]);
        let workspace_roots = managed_workspace_roots(&request)
            .expect("selected configured publication should resolve");
        let protected = managed_protected_namespace_directories(&[])
            .expect("managed protected roots should resolve");
        let trusted = managed_trusted_read_only_paths(&[])
            .expect("configured publication should not be trusted wholesale");
        assert_eq!(
            managed_configured_slice_publication_root()
                .expect("configured publication root should resolve"),
            Some(publication.clone())
        );
        assert_eq!(workspace_roots, vec![selected.canonicalize().unwrap()]);

        let bwrap = Path::new(BWRAP_PATH);
        if !bwrap.is_file() {
            eprintln!(
                "skipped managed bwrap slice-publication probe: {} is unavailable",
                bwrap.display()
            );
            restore_env("CHARIOX_SLICE_ROOT", previous_slice_root);
            restore_env("CHARIOX_SLICE_DOCKER_BROKER_SOCKET", previous_broker);
            restore_env(MANAGED_SLICE_SERVICE_ROOT_ENV, previous_service_root);
            restore_env(
                MANAGED_SLICE_PUBLICATION_ROOT_ENV,
                previous_publication_root,
            );
            let _ = std::fs::remove_dir_all(root);
            return;
        }

        let (mut args, mut created) = managed_namespace_args(None, Path::exists, None);
        append_managed_protected_namespace_directories(&mut args, &protected, &mut created);
        append_managed_trusted_read_only_paths(&mut args, &trusted, &mut created);
        for root in &workspace_roots {
            if managed_workspace_root_requires_rebind(root, &protected, &trusted) {
                append_bind(&mut args, root, root, &mut created);
            }
        }
        assert!(args.windows(2).any(|window| {
            window
                == [
                    "--tmpfs",
                    share_root.to_str().expect("service root should be utf8"),
                ]
        }));
        assert!(args.windows(3).any(|window| {
            window
                == [
                    "--bind",
                    selected.to_str().expect("selected path should be utf8"),
                    selected.to_str().expect("selected path should be utf8"),
                ]
        }));
        assert!(!args.windows(3).any(|window| {
            window
                == [
                    "--ro-bind",
                    publication.to_str().expect("publication should be utf8"),
                    publication.to_str().expect("publication should be utf8"),
                ]
        }));
        args.extend([
            "--".to_string(),
            "/bin/sh".to_string(),
            "-eu".to_string(),
            "-c".to_string(),
            "test -r \"$1/selected.txt\"\ntest ! -e \"$2/sibling.txt\"\nprintf provider > \"$1/provider-write\""
                .to_string(),
            "managed-slice-publication-probe".to_string(),
            selected.display().to_string(),
            sibling.display().to_string(),
        ]);
        restore_env("CHARIOX_SLICE_ROOT", previous_slice_root);
        restore_env("CHARIOX_SLICE_DOCKER_BROKER_SOCKET", previous_broker);
        restore_env(MANAGED_SLICE_SERVICE_ROOT_ENV, previous_service_root);
        restore_env(
            MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            previous_publication_root,
        );
        let output = match crate::process_spawn::command(bwrap).args(args).output() {
            Ok(output) => output,
            Err(error) => {
                eprintln!("skipped managed bwrap slice-publication probe: {error}");
                let _ = std::fs::remove_dir_all(root);
                return;
            }
        };
        let stderr = String::from_utf8_lossy(&output.stderr);
        if bubblewrap_user_namespaces_unavailable(&stderr) {
            eprintln!(
                "skipped managed bwrap slice-publication probe: user namespaces are unavailable"
            );
            let _ = std::fs::remove_dir_all(root);
            return;
        }
        assert!(
            output.status.success(),
            "managed bwrap slice-publication probe failed: {stderr}"
        );
        assert!(selected.join("provider-write").is_file());
        assert!(!sibling.join("provider-write").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_isolation_keeps_ordinary_repositories_outside_transfer_roots() {
        crate::test_support::isolated_env_test!();
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-isolation-ordinary-filesystem-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let chariox_home = root.join("chariox-home");
        let transferred_repository =
            chariox_home.join(".chariox/state/managed-context-workspaces/publication/selected");
        let outside_repository = root.join("ordinary/new-repository");
        let cloned_repository = root.join("ordinary/cloned-repository");
        let slice_code = root.join("slice-code");
        let custom_helper = root.join("custom-helper/bin/bwrap");
        let broker_socket = root.join("slice-share/.broker-private/control/control.sock");
        std::fs::create_dir_all(&transferred_repository).expect("transferred repository");
        std::fs::create_dir_all(&outside_repository).expect("outside repository");
        std::fs::create_dir_all(&slice_code).expect("trusted slice code directory");
        std::fs::create_dir_all(custom_helper.parent().expect("helper parent"))
            .expect("custom helper directory");
        std::fs::write(&custom_helper, "trusted helper\n").expect("custom helper should exist");
        std::fs::create_dir_all(broker_socket.parent().expect("broker socket parent"))
            .expect("broker control directory");

        let _env = crate::env_lock::lock();
        let previous_home = std::env::var_os("CHARIOX_HOME");
        let previous_capability_root = std::env::var_os("CHARIOX_CAPABILITY_ISOLATION_ROOT");
        let previous_vault = std::env::var_os("CHARIOX_MANAGED_VAULT_PATH");
        let previous_broker = std::env::var_os("CHARIOX_SLICE_DOCKER_BROKER_SOCKET");
        let previous_slice_root = std::env::var_os("CHARIOX_SLICE_ROOT");
        let previous_bwrap = std::env::var_os(MANAGED_PROVIDER_BWRAP_ENV);
        let previous_workspace_count = std::env::var_os(MANAGED_WORKSPACE_ROOT_COUNT_ENV);
        std::env::set_var("CHARIOX_HOME", &chariox_home);
        std::env::set_var(
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            chariox_home.join("managed-context/kernel"),
        );
        std::env::set_var(
            "CHARIOX_MANAGED_VAULT_PATH",
            chariox_home.join(".chariox/vault/vault.json"),
        );
        std::env::set_var("CHARIOX_SLICE_DOCKER_BROKER_SOCKET", &broker_socket);
        std::env::set_var("CHARIOX_SLICE_ROOT", &slice_code);
        std::env::set_var(MANAGED_PROVIDER_BWRAP_ENV, &custom_helper);
        std::env::remove_var(MANAGED_WORKSPACE_ROOT_COUNT_ENV);

        let request = LaunchProviderRequest::new(
            "ordinary-filesystem-session",
            "codex",
            "codex",
            "default",
            "gpt-5.6-luna",
        )
        .with_working_directory(outside_repository.clone())
        .with_workspace_live_sync_roots(vec![transferred_repository.clone()]);
        let roots = managed_workspace_roots(&request).expect("managed roots should resolve");
        let working_directory = managed_working_directory(&request, &roots)
            .expect("ordinary paths outside service state should remain valid cwd");
        let protected = managed_protected_namespace_directories(&[])
            .expect("managed protected roots should resolve");
        let trusted_read_only =
            managed_trusted_read_only_paths(&[]).expect("configured trusted paths should resolve");
        let mut args = managed_namespace_args(None, |_| true, None).0;
        let mut created = BTreeSet::new();
        append_managed_protected_namespace_directories(&mut args, &protected, &mut created);
        append_managed_trusted_read_only_paths(&mut args, &trusted_read_only, &mut created);
        for root in &roots {
            if managed_workspace_root_requires_rebind(root, &protected, &trusted_read_only) {
                append_bind(&mut args, root, root, &mut created);
            }
        }

        restore_env("CHARIOX_HOME", previous_home);
        restore_env(
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            previous_capability_root,
        );
        restore_env("CHARIOX_MANAGED_VAULT_PATH", previous_vault);
        restore_env("CHARIOX_SLICE_DOCKER_BROKER_SOCKET", previous_broker);
        restore_env("CHARIOX_SLICE_ROOT", previous_slice_root);
        restore_env(MANAGED_PROVIDER_BWRAP_ENV, previous_bwrap);
        restore_env(MANAGED_WORKSPACE_ROOT_COUNT_ENV, previous_workspace_count);

        assert_eq!(
            roots,
            vec![
                transferred_repository.canonicalize().unwrap(),
                outside_repository.canonicalize().unwrap(),
            ]
        );
        assert_eq!(
            working_directory,
            outside_repository.canonicalize().unwrap()
        );
        assert!(roots.contains(&outside_repository.canonicalize().unwrap()));
        assert!(protected.contains(&chariox_home.join(".chariox")));
        assert!(protected.contains(&root.join("slice-share/.broker-private")));
        assert!(!protected.contains(&slice_code));
        assert!(trusted_read_only.contains(&slice_code.canonicalize().unwrap()));
        assert!(trusted_read_only.contains(&custom_helper.canonicalize().unwrap()));
        assert!(args.windows(3).any(|window| window == ["--bind", "/", "/"]));
        assert!(args.windows(3).any(|window| {
            window
                == [
                    "--ro-bind",
                    slice_code.to_str().expect("slice path utf8"),
                    slice_code.to_str().expect("slice path utf8"),
                ]
        }));
        assert!(args.windows(3).any(|window| {
            window
                == [
                    "--ro-bind",
                    custom_helper.to_str().expect("helper path utf8"),
                    custom_helper.to_str().expect("helper path utf8"),
                ]
        }));
        assert!(args.windows(3).any(|window| {
            window
                == [
                    "--bind",
                    transferred_repository
                        .to_str()
                        .expect("transferred repository should be utf8"),
                    transferred_repository
                        .to_str()
                        .expect("transferred repository should be utf8"),
                ]
        }));
        assert!(args.windows(3).any(|window| {
            window
                == [
                    "--bind",
                    outside_repository.to_str().expect("outside path utf8"),
                    outside_repository.to_str().expect("outside path utf8"),
                ]
        }));
        assert!(!args.windows(3).any(|window| {
            window
                == [
                    "--bind",
                    chariox_home
                        .join(".chariox/state/managed-context-workspaces/publication")
                        .to_str()
                        .expect("publication root should be utf8"),
                    chariox_home
                        .join(".chariox/state/managed-context-workspaces/publication")
                        .to_str()
                        .expect("publication root should be utf8"),
                ]
        }));
        assert!(!args.windows(2).any(|window| {
            window
                == [
                    "--tmpfs",
                    outside_repository.to_str().expect("outside path utf8"),
                ]
        }));
        assert!(!args.windows(2).any(|window| {
            window == ["--tmpfs", slice_code.to_str().expect("slice path utf8")]
        }));

        let status = crate::process_spawn::command("git")
            .arg("-C")
            .arg(&outside_repository)
            .args(["init", "--quiet"])
            .status()
            .expect("Git should start outside the transfer root");
        assert!(status.success());
        std::fs::write(
            outside_repository.join("README.md"),
            "ordinary filesystem\n",
        )
        .expect("ordinary repository should be writable");
        let status = crate::process_spawn::command("git")
            .arg("-C")
            .arg(&outside_repository)
            .args(["add", "README.md"])
            .status()
            .expect("Git add should start outside the transfer root");
        assert!(status.success());
        let status = crate::process_spawn::command("git")
            .arg("-C")
            .arg(&outside_repository)
            .args([
                "-c",
                "user.name=probe",
                "-c",
                "user.email=probe@example.invalid",
            ])
            .args(["commit", "--quiet", "-m", "probe"])
            .status()
            .expect("Git commit should start outside the transfer root");
        assert!(status.success());
        let status = crate::process_spawn::command("git")
            .args(["clone", "--quiet"])
            .arg(&outside_repository)
            .arg(&cloned_repository)
            .status()
            .expect("Git clone should start outside the transfer root");
        assert!(status.success());
        let status = crate::process_spawn::command("git")
            .arg("-C")
            .arg(&cloned_repository)
            .args(["status", "--porcelain"])
            .status()
            .expect("Git status should start outside the transfer root");
        assert!(status.success());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn path1_ordinary_provider_launch_is_only_state_confined_and_scrubs_managed_controls() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let previous_isolation = std::env::var_os(MANAGED_PROVIDER_ISOLATION_ENV);
        std::env::remove_var(MANAGED_PROVIDER_ISOLATION_ENV);
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "ordinary-provider".to_string(),
            pty_target: None,
            pty_program: Some("/bin/sh".to_string()),
            pty_args: vec!["-c".to_string(), "printf ordinary".to_string()],
            pty_env: BTreeMap::from([
                (String::from("ORDINARY_FS"), String::from("1")),
                (
                    String::from("CODEX_HOME"),
                    String::from("/home/chariox/.codex"),
                ),
                (
                    String::from("CHARIOX_MANAGED_PROVIDER_ISOLATION"),
                    String::from("1"),
                ),
                (
                    MANAGED_PROVIDER_ISOLATION_MARKER_ENV.to_string(),
                    String::from("1"),
                ),
                (
                    String::from("CHARIOX_MANAGED_PROVIDER_BWRAP"),
                    String::from("/usr/bin/bwrap"),
                ),
                (
                    String::from("CHARIOX_MANAGED_PROVIDER_HOME"),
                    String::from("/home/chariox/provider-home"),
                ),
                (
                    String::from("CHARIOX_CAPABILITY_ISOLATION_ROOT"),
                    String::from("/home/chariox/.chariox/managed-context/kernel"),
                ),
                (
                    String::from("CHARIOX_RELAY_TOKEN"),
                    String::from("relay-secret"),
                ),
                (
                    String::from("GIT_CONFIG_KEY_0"),
                    String::from("credential.helper"),
                ),
            ]),
            pty_env_remove: Vec::new(),
            working_directory: Some(PathBuf::from("/tmp")),
            structured_endpoint: None,
        };
        let request = LaunchProviderRequest::new(
            "ordinary-kernel-session",
            "codex",
            "codex",
            "default",
            "gpt-5.6-luna",
        );
        let prepared = apply_managed_provider_isolation(launch, &request)
            .expect("ordinary kernel launch should not require managed isolation");
        restore_env(MANAGED_PROVIDER_ISOLATION_ENV, previous_isolation);

        let program = super::super::state_confinement::confinement_prefix_len(&prepared.pty_args)
            .expect("an ordinary launch keeps the kernel's state out of reach");
        assert_eq!(prepared.pty_args[program - 1], "/bin/sh");
        assert_eq!(prepared.pty_args[program..], ["-c", "printf ordinary"]);
        assert_eq!(prepared.working_directory, Some(PathBuf::from("/tmp")));
        assert_eq!(
            prepared.pty_env.get("ORDINARY_FS").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            prepared.pty_env.get("CODEX_HOME").map(String::as_str),
            Some("/home/chariox/.codex")
        );
        for name in [
            "CHARIOX_MANAGED_PROVIDER_ISOLATION",
            MANAGED_PROVIDER_ISOLATION_MARKER_ENV,
            "CHARIOX_MANAGED_PROVIDER_BWRAP",
            "CHARIOX_MANAGED_PROVIDER_HOME",
            "CHARIOX_CAPABILITY_ISOLATION_ROOT",
            "CHARIOX_RELAY_TOKEN",
            "GIT_CONFIG_KEY_0",
        ] {
            assert!(!prepared.pty_env.contains_key(name));
            assert!(prepared
                .pty_env_remove
                .iter()
                .any(|removed| removed == name));
        }
        assert!(!prepared
            .pty_env_remove
            .iter()
            .any(|removed| removed == "CODEX_HOME"));
        assert!(!prepared
            .pty_args
            .windows(3)
            .any(|window| window == ["--setenv", MANAGED_PROVIDER_ISOLATION_MARKER_ENV, "1"]));
    }

    #[test]
    fn managed_launch_keeps_the_workspace_cwd_and_starts_from_the_real_profile_home() {
        {
            // Managed launch keeps the workspace as the provider protocol cwd.
            let request = LaunchProviderRequest::new(
                "session-1",
                "codex",
                "codex",
                "default",
                "gpt-5.6-luna",
            );
            assert_eq!(
                managed_launch_working_directory(
                    &request,
                    Path::new("/home/chariox/provider-accounts/codex/default"),
                    Path::new("/home/chariox/workspaces/repo"),
                ),
                PathBuf::from("/home/chariox/workspaces/repo"),
            );
        }
        {
            // Managed provider account launch starts from the real profile home.
            let request = LaunchProviderRequest::new(
                "provider-account",
                "managed-utility",
                "managed-utility",
                "default",
                "default",
            );
            assert_eq!(
                managed_launch_working_directory(
                    &request,
                    Path::new("/home/chariox/provider-accounts/codex/default"),
                    Path::new(SANDBOX_HOME),
                ),
                PathBuf::from("/home/chariox/provider-accounts/codex/default"),
            );
        }
    }

    #[test]
    fn managed_slice_workspace_roots_are_loaded_and_removed_from_provider_environment() {
        crate::test_support::isolated_env_test!();
        let primary = std::env::temp_dir().join(format!(
            "chariox-managed-slice-primary-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let supporting = std::env::temp_dir().join(format!(
            "chariox-managed-slice-supporting-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&primary).expect("primary workspace should exist");
        std::fs::create_dir_all(&supporting).expect("supporting workspace should exist");

        let _env = crate::env_lock::lock();
        let previous_count = std::env::var_os(MANAGED_WORKSPACE_ROOT_COUNT_ENV);
        let previous_primary = std::env::var_os("CHARIOX_MANAGED_WORKSPACE_ROOT_0");
        let previous_supporting = std::env::var_os("CHARIOX_MANAGED_WORKSPACE_ROOT_1");
        let previous_git_key = std::env::var_os("GIT_CONFIG_KEY_17");
        let previous_git_value = std::env::var_os("GIT_CONFIG_VALUE_17");
        std::env::set_var(MANAGED_WORKSPACE_ROOT_COUNT_ENV, "2");
        std::env::set_var("CHARIOX_MANAGED_WORKSPACE_ROOT_0", &primary);
        std::env::set_var("CHARIOX_MANAGED_WORKSPACE_ROOT_1", &supporting);
        std::env::set_var("GIT_CONFIG_KEY_17", "unsafe.fixture");
        std::env::set_var("GIT_CONFIG_VALUE_17", "unsafe-fixture");

        let roots =
            managed_slice_workspace_roots().expect("managed slice workspace roots should load");
        #[cfg(target_os = "linux")]
        let isolated_roots = managed_workspace_roots(
            &LaunchProviderRequest::new(
                "hidden-session",
                "codex",
                "codex",
                "default",
                "gpt-5.6-luna",
            )
            .with_working_directory(primary.clone())
            .with_workspace_live_sync_roots(vec![primary.clone()]),
        )
        .expect("managed live-sync isolation should retain every slice workspace root");
        let removed = managed_provider_control_env_remove();

        restore_env(MANAGED_WORKSPACE_ROOT_COUNT_ENV, previous_count);
        restore_env("CHARIOX_MANAGED_WORKSPACE_ROOT_0", previous_primary);
        restore_env("CHARIOX_MANAGED_WORKSPACE_ROOT_1", previous_supporting);
        restore_env("GIT_CONFIG_KEY_17", previous_git_key);
        restore_env("GIT_CONFIG_VALUE_17", previous_git_value);

        assert_eq!(roots, vec![primary.clone(), supporting.clone()]);
        #[cfg(target_os = "linux")]
        assert_eq!(isolated_roots, vec![primary.clone(), supporting.clone()]);
        for name in [
            MANAGED_WORKSPACE_ROOT_COUNT_ENV,
            "CHARIOX_MANAGED_WORKSPACE_ROOT_0",
            "CHARIOX_MANAGED_WORKSPACE_ROOT_1",
            MANAGED_SLICE_SERVICE_ROOT_ENV,
            MANAGED_SLICE_PUBLICATION_ROOT_ENV,
            "GIT_CONFIG_COUNT",
            "GIT_CONFIG_PARAMETERS",
            "GIT_CONFIG_KEY_17",
            "GIT_CONFIG_VALUE_17",
        ] {
            assert!(removed.iter().any(|removed| removed == name));
        }
        let _ = std::fs::remove_dir_all(primary);
        let _ = std::fs::remove_dir_all(supporting);
    }

    #[test]
    fn managed_namespace_exposes_runtime_directory_read_only_before_the_command() {
        let mut args = vec![
            "--tmpfs".to_string(),
            "/tmp".to_string(),
            "--setenv".to_string(),
            MANAGED_PROVIDER_ISOLATION_MARKER_ENV.to_string(),
            "1".to_string(),
            "--".to_string(),
            "/usr/local/bin/claude".to_string(),
        ];
        let directory = std::env::temp_dir().join("chariox-claude-runtime-test");
        let directory_text = directory.display().to_string();

        expose_runtime_directory_in_managed_namespace(&mut args, &directory)
            .expect("managed runtime directory should be exposed");

        let separator = args
            .iter()
            .position(|arg| arg == "--")
            .expect("command separator should remain present");
        assert_eq!(
            &args[separator - 5..separator],
            [
                "--dir",
                directory_text.as_str(),
                "--ro-bind",
                directory_text.as_str(),
                directory_text.as_str(),
            ]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_namespace_concurrent_runs_keep_sibling_runtime_tokens_invisible() {
        let temp_root = std::env::temp_dir();
        let probe_id = format!(
            "chariox-managed-runtime-sibling-probe-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        );
        let runtime_a = temp_root.join(format!("{probe_id}-a"));
        let runtime_b = temp_root.join(format!("{probe_id}-b"));
        let cleanup = || {
            let _ = std::fs::remove_dir_all(&runtime_a);
            let _ = std::fs::remove_dir_all(&runtime_b);
        };
        std::fs::create_dir_all(&runtime_a).expect("first runtime directory should exist");
        std::fs::create_dir_all(&runtime_b).expect("second runtime directory should exist");
        let token_a = runtime_a.join("mcp-config.json");
        let token_b = runtime_b.join("mcp-config.json");
        std::fs::write(&token_a, "Bearer sibling-a").expect("first token should exist");
        std::fs::write(&token_b, "Bearer sibling-b").expect("second token should exist");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;

            for runtime in [&runtime_a, &runtime_b] {
                std::fs::set_permissions(runtime, std::fs::Permissions::from_mode(0o700))
                    .expect("runtime directory should be private");
            }
            for token in [&token_a, &token_b] {
                std::fs::set_permissions(token, std::fs::Permissions::from_mode(0o600))
                    .expect("runtime token should be private");
            }
        }

        let bwrap = Path::new(BWRAP_PATH);
        if !bwrap.is_file() {
            eprintln!(
                "skipped managed bwrap sibling probe: {} is unavailable",
                bwrap.display()
            );
            cleanup();
            return;
        }

        let make_args = |own_runtime: &Path, sibling_token: &Path, expected_token: &str| {
            let (mut args, _) = managed_namespace_args(None, Path::exists, None);
            args.extend([
                "--setenv".to_string(),
                MANAGED_PROVIDER_ISOLATION_MARKER_ENV.to_string(),
                "1".to_string(),
                "--".to_string(),
                "/bin/sh".to_string(),
            ]);
            expose_runtime_directory_in_managed_namespace(&mut args, own_runtime)
                .expect("current runtime should be re-exposed");
            args.extend([
                "-eu".to_string(),
                "-c".to_string(),
                concat!(
                    "test \"$(cat \"$1\")\" = \"$3\"\n",
                    "test ! -e \"$2\"\n",
                    "command -v unshare >/dev/null\n",
                    "if unshare -Ur true 2>/dev/null; then exit 46; fi\n",
                )
                .to_string(),
                "managed-runtime-sibling-probe".to_string(),
                own_runtime.join("mcp-config.json").display().to_string(),
                sibling_token.display().to_string(),
                expected_token.to_string(),
            ]);
            args
        };

        let mut first = crate::process_spawn::command(bwrap);
        first
            .args(make_args(&runtime_a, &token_b, "Bearer sibling-a"))
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut second = crate::process_spawn::command(bwrap);
        second
            .args(make_args(&runtime_b, &token_a, "Bearer sibling-b"))
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        let mut first = match first.spawn() {
            Ok(child) => child,
            Err(error) => {
                eprintln!("skipped managed bwrap sibling probe: {error}");
                cleanup();
                return;
            }
        };
        let second = match second.spawn() {
            Ok(child) => child,
            Err(error) => {
                let _ = first.kill();
                let _ = first.wait();
                eprintln!("skipped managed bwrap sibling probe: {error}");
                cleanup();
                return;
            }
        };
        let first = first
            .wait_with_output()
            .expect("first bwrap sibling probe should finish");
        let second = second
            .wait_with_output()
            .expect("second bwrap sibling probe should finish");
        let namespace_unavailable = |output: &std::process::Output| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bubblewrap_user_namespaces_unavailable(&stderr)
        };
        if namespace_unavailable(&first) || namespace_unavailable(&second) {
            eprintln!("skipped managed bwrap sibling probe: user namespaces are unavailable");
            cleanup();
            return;
        }
        assert!(
            first.status.success(),
            "first managed bwrap sibling probe failed: {}",
            String::from_utf8_lossy(&first.stderr)
        );
        assert!(
            second.status.success(),
            "second managed bwrap sibling probe failed: {}",
            String::from_utf8_lossy(&second.stderr)
        );
        cleanup();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn managed_namespace_exposes_materialized_prompt_attachment_to_its_provider() {
        use base64::Engine;

        let _env = crate::env_lock::lock();
        let home_dir = crate::test_support::TestTempDir::new("managed-att-home");
        std::env::set_var("CHARIOX_HOME", home_dir.path());
        let session_id = format!(
            "managed-attachment-session-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        );
        let request =
            LaunchProviderRequest::new(&session_id, "codex", "codex", "default", "gpt-5.6-luna")
                .with_agent_id("agent:two");
        let attachment_root = managed_prompt_attachment_root(&request)
            .expect("managed attachment root should prepare")
            .expect("agent-bound launches should have an attachment root");
        let global_root =
            crate::boundary_helpers::prompt_attachment_materialization::inline_prompt_attachment_base();
        assert!(attachment_root.starts_with(&global_root));
        let attachment = crate::session::PromptAttachment::new(
            "chariox-cloud://artifact/art-1",
            "text/plain",
            Some("remote-attachment-probe.txt".to_string()),
        )
        .with_contents_base64(base64::engine::general_purpose::STANDARD.encode("attachment probe"));
        let materialized = crate::boundary_helpers::prompt_attachment_materialization::materialize_inline_prompt_attachments(
            &session_id,
            "agent:two",
            vec![attachment],
        )
        .expect("inline attachment should materialize before provider input");
        let attachment_path = Path::new(
            materialized[0]
                .url()
                .strip_prefix("file://")
                .expect("materialized attachment should use a file URL"),
        );

        let (args, _) = managed_namespace_args(
            None,
            |path| path == Path::new("/tmp"),
            Some(&attachment_root),
        );

        assert!(attachment_path.starts_with(&attachment_root));
        assert!(args.windows(3).any(|window| {
            window[0] == "--ro-bind"
                && window[1] == attachment_root.to_string_lossy()
                && window[2] == attachment_root.to_string_lossy()
        }));
        assert!(!args.windows(3).any(|window| {
            window[0] == "--ro-bind"
                && window[1] == global_root.to_string_lossy()
                && window[2] == global_root.to_string_lossy()
        }));

        // A symlinked agent attachment folder must be rejected.
        let outside = home_dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let sym_agent = global_root.join(&session_id).join("agent-sym");
        std::os::unix::fs::symlink(&outside, &sym_agent).unwrap();
        let sym_request =
            LaunchProviderRequest::new(&session_id, "codex", "codex", "default", "gpt-5.6-luna")
                .with_agent_id("agent-sym");
        assert!(
            managed_prompt_attachment_root(&sym_request).is_err(),
            "symlinked agent attachment folder must be rejected"
        );

        // Sign-in / account-check runs (`provider-account`) must NEVER receive an attachment root.
        let account_request = LaunchProviderRequest::new(
            "provider-account",
            "opencode",
            "opencode",
            "default",
            "opencode/big-pickle",
        )
        .with_agent_id("agent:two");
        assert_eq!(
            managed_prompt_attachment_root(&account_request)
                .expect("provider-account attachment root lookup should succeed"),
            None,
            "provider-account runs must never bind any prompt attachment directory"
        );
    }

    #[cfg(unix)]
    #[test]
    fn runtime_provider_run_rejects_unrelated_symlinked_and_insecure_preparation_homes() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let root = std::env::temp_dir().join(format!(
            "chariox-kernel-preparation-home-rejected-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms(),
        ));
        let home = kernel_preparation_home_fixture(&root);
        let unrelated = root.join("unrelated-home");
        std::fs::create_dir_all(&unrelated).expect("unrelated HOME should exist");

        let mut unrelated_run = preparation_test_run("codex", "/usr/bin/codex");
        assert!(unrelated_run
            .set_preparation_environment(unrelated.display().to_string(), "/usr/bin".to_string())
            .is_err());

        let malformed_home = home
            .parent()
            .expect("preparation root should exist")
            .join("d".repeat(63));
        std::fs::create_dir_all(&malformed_home).expect("malformed HOME should exist");
        let mut malformed_run = preparation_test_run("codex", "/usr/bin/codex");
        assert!(malformed_run
            .set_preparation_environment(
                malformed_home.display().to_string(),
                "/usr/bin".to_string(),
            )
            .is_err());

        let matching_leaf_outside_state = root
            .join("not-kernel-state")
            .join("project-environment-preparation")
            .join("e".repeat(64));
        std::fs::create_dir_all(&matching_leaf_outside_state)
            .expect("wrong-boundary HOME should exist");
        let mut wrong_boundary_run = preparation_test_run("codex", "/usr/bin/codex");
        assert!(wrong_boundary_run
            .set_preparation_environment(
                matching_leaf_outside_state.display().to_string(),
                "/usr/bin".to_string(),
            )
            .is_err());

        let symlink_home = root.join("symlink-home");
        symlink(&home, &symlink_home).expect("symlink HOME should be created");
        let mut symlink_run = preparation_test_run("claude", "/usr/bin/claude");
        assert!(symlink_run
            .set_preparation_environment(symlink_home.display().to_string(), "/usr/bin".to_string())
            .is_err());

        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755))
            .expect("insecure HOME permissions should be set");
        let mut insecure_run = preparation_test_run("opencode", "/usr/bin/opencode");
        assert!(insecure_run
            .set_preparation_environment(home.display().to_string(), "/usr/bin".to_string())
            .is_err());
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700))
            .expect("HOME permissions should be restored for cleanup");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn managed_namespace_rejects_arbitrary_preparation_home() {
        let root = std::env::temp_dir().join(format!(
            "chariox-managed-preparation-home-rejected-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms(),
        ));
        std::fs::create_dir_all(&root).expect("fixture home should exist");
        let mut args = vec![
            "--setenv".to_string(),
            "HOME".to_string(),
            SANDBOX_HOME.to_string(),
            "--setenv".to_string(),
            MANAGED_PROVIDER_ISOLATION_MARKER_ENV.to_string(),
            "1".to_string(),
            "--".to_string(),
            "/usr/bin/codex".to_string(),
        ];

        let error = apply_preparation_home_to_managed_launch(&mut args, &root, "/usr/bin")
            .expect_err("managed provider must not mount an arbitrary host HOME");
        assert!(error
            .to_string()
            .contains("outside the durable project state boundary"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn managed_utility_command_drops_ambient_credential_controls() {
        let launch = ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "ambient-credential-regression".to_string(),
            pty_target: None,
            pty_program: Some("/bin/sh".to_string()),
            pty_args: vec![
                "-c".to_string(),
                "test -z \"${GIT_SSH_COMMAND:-}\"; test -z \"${SSH_AUTH_SOCK:-}\"; test \"$CHARIOX_TEST_SELECTED\" = selected".to_string(),
            ],
            pty_env: BTreeMap::from([
                ("GIT_SSH_COMMAND".to_string(), "/tmp/unselected-ssh".to_string()),
                ("SSH_AUTH_SOCK".to_string(), "/tmp/unselected-agent".to_string()),
                ("CHARIOX_TEST_SELECTED".to_string(), "selected".to_string()),
            ]),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        };
        let status = command_from_provider_launch(launch)
            .expect("managed utility command should be constructed")
            .status()
            .expect("managed utility credential probe should run");
        assert!(status.success());
    }

    #[cfg(unix)]
    #[test]
    fn ordinary_account_utility_child_scrubs_path1_controls_and_preserves_provider_env() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        let controls = [
            "CHARIOX_MANAGED_REPOSITORY_ROOT",
            "CHARIOX_KERNEL_HOST",
            "CHARIOX_KERNEL_PORT",
            "CHARIOX_ACCEPT_REMOTE_LEASES",
            "CHARIOX_KERNEL_RUNTIME_ROLE",
            "CHARIOX_REMOTE_LEASE_CAPACITY",
            "CHARIOX_LEASE_WORKER_HOME_CALLER",
            "CHARIOX_MANAGED_PROVIDER_TOPOLOGY",
            MANAGED_PROVIDER_ISOLATION_MARKER_ENV,
            "CHARIOX_MANAGED_RELEASE_MANIFEST",
            "CHARIOX_MANAGED_KERNEL_BINARY",
        ];
        let mut names = controls.to_vec();
        names.push(MANAGED_PROVIDER_ISOLATION_ENV);
        let previous = names
            .iter()
            .map(|name| (*name, std::env::var_os(name)))
            .collect::<Vec<_>>();
        for name in controls {
            std::env::set_var(name, "supervisor-only-value");
        }
        std::env::remove_var(MANAGED_PROVIDER_ISOLATION_ENV);

        let absent_checks = controls
            .iter()
            .map(|name| format!("test \"${{{name}+present}}\" != present"))
            .collect::<Vec<_>>()
            .join("\n");
        let script = format!(
            "set -eu\n{absent_checks}\ntest \"$HOME\" = preserved-home\ntest \"$PATH\" = preserved-path\ntest \"$CHARIOX_PROVIDER_ENV_TEST\" = preserved-provider-value"
        );
        let mut environment = BTreeMap::from([
            ("HOME".to_string(), "preserved-home".to_string()),
            ("PATH".to_string(), "preserved-path".to_string()),
            (
                "CHARIOX_PROVIDER_ENV_TEST".to_string(),
                "preserved-provider-value".to_string(),
            ),
        ]);
        for name in controls {
            environment.insert(name.to_string(), "provider-supplied-control".into());
        }
        let result = managed_isolated_utility_command(
            "/bin/sh",
            vec!["-c".to_string(), script],
            environment,
            None,
            "path1-account-utility-environment-regression",
        )
        .map_err(|error| error.to_string())
        .and_then(|mut command| command.status().map_err(|error| error.to_string()));

        for (name, value) in previous {
            restore_env(name, value);
        }
        let status = result.expect("ordinary account utility child should run");
        assert!(status.success(), "provider child environment checks failed");
    }

    // MP-01/MP-03: Debian/Ubuntu versions differ on the article in this error.
    fn bubblewrap_user_namespaces_unavailable(stderr: &str) -> bool {
        (stderr.contains("No permissions to create") && stderr.contains("namespace"))
            || stderr.contains("Operation not permitted")
    }

    #[test]
    fn bubblewrap_namespace_gate_recognizes_ubuntu_and_legacy_diagnostics() {
        for message in [
            "bwrap: No permissions to create new namespace, likely because the kernel does not allow non-privileged user namespaces.",
            "bwrap: No permissions to create a new namespace",
            "bwrap: Creating new namespace failed: Operation not permitted",
        ] {
            assert!(bubblewrap_user_namespaces_unavailable(message));
        }
        for message in ["", "bwrap: Can't bind mount account: Permission denied"] {
            assert!(!bubblewrap_user_namespaces_unavailable(message));
        }
    }

    fn restore_env(name: &str, previous: Option<std::ffi::OsString>) {
        match previous {
            Some(value) => std::env::set_var(name, value),
            None => std::env::remove_var(name),
        }
    }
}
