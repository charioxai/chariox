//! MP-08 / MP-09 / MP-10 / MP-11: OpenCode Console companion-service enrollment
//! through the official `opencode auth login` CLI, plus plan and identity
//! projection from official OpenCode account metadata.
use std::collections::BTreeMap;
use std::io::{Read as _, Write as _};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use portable_pty::{native_pty_system, CommandBuilder, PtySize};
use zeroize::Zeroizing;

use crate::account_profile::{ProviderAccountAuthState, ProviderAccountService};
use crate::error::DaemonError;

const COMPANION_ENROLL_TIMEOUT: Duration = Duration::from_secs(30);
const COMPANION_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Enrolls the companion OpenCode Console service (`opencode-go` or `opencode`)
/// into the profile's native `auth.json` by driving the official
/// `opencode auth login --provider <id> --method "API key"` CLI over a PTY.
/// Never logs or returns the credential.
pub(crate) fn enroll_opencode_companion_key(
    environment: &BTreeMap<String, String>,
    provider_id: &str,
    key: Zeroizing<String>,
) -> Result<(), DaemonError> {
    let executable = crate::provider::resolve_opencode_executable()?;
    let mut launch_env = environment.clone();
    launch_env.insert("OPENCODE_DISABLE_MODELS_FETCH".into(), "1".into());
    let launch = crate::provider::managed_isolated_utility_launch(
        executable.to_string_lossy().to_string(),
        vec![
            "auth".to_string(),
            "login".to_string(),
            "--provider".to_string(),
            provider_id.to_string(),
            "--method".to_string(),
            "API key".to_string(),
        ],
        launch_env,
        None,
        "opencode:console-companion",
    )?;
    let mut env_remove = launch.pty_env_remove;
    env_remove.extend(
        crate::account_profile::provider_auth_env_vars("opencode")
            .iter()
            .map(|name| (*name).to_string()),
    );
    env_remove.sort();
    env_remove.dedup();
    let program = launch
        .pty_program
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "opencode_console_companion",
            message: "OpenCode companion login launch has no executable".into(),
        })?;

    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows: 40,
            cols: 120,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|error| DaemonError::LocalTransport {
            operation: "opencode_console_companion",
            message: format!("failed to allocate PTY for OpenCode companion login: {error}"),
        })?;

    let prepared =
        crate::runtime::process_resources::PreparedDomain::new("opencode:console-companion")
            .map_err(|error| DaemonError::LocalTransport {
                operation: "opencode_console_companion",
                message: format!("failed to prepare OpenCode companion domain: {error}"),
            })?;
    let run = prepared
        .run()
        .map_err(|error| DaemonError::LocalTransport {
            operation: "opencode_console_companion",
            message: format!("failed to prepare OpenCode companion run: {error}"),
        })?;
    let (wrapped_program, wrapped_args) = prepared.command(program, launch.pty_args);
    let mut command = CommandBuilder::new(wrapped_program);
    for arg in wrapped_args {
        command.arg(arg);
    }
    for (name, _) in std::env::vars() {
        if crate::secret::secret_like_env_name(&name) {
            command.env_remove(name);
        }
    }
    for name in env_remove {
        command.env_remove(name);
    }
    for (name, value) in launch.pty_env {
        command.env(name, value);
    }
    for name in crate::provider::managed_provider_parent_credential_env_remove() {
        command.env_remove(name);
    }
    if let Some(working_directory) = launch.working_directory {
        command.cwd(working_directory);
    }

    let mut child =
        crate::process_spawn::spawn_pty(pair.slave, command, &run).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "opencode_console_companion",
                message: format!("failed to start OpenCode companion login: {error}"),
            }
        })?;

    let mut reader = pair.master.try_clone_reader().map_err(|error| {
        let _ = child.kill();
        let _ = crate::runtime::bounded_process::BoundedChildExt::bounded_wait(child.as_mut());
        DaemonError::LocalTransport {
            operation: "opencode_console_companion",
            message: format!("failed to read OpenCode companion PTY: {error}"),
        }
    })?;
    let mut writer = pair.master.take_writer().map_err(|error| {
        let _ = child.kill();
        let _ = crate::runtime::bounded_process::BoundedChildExt::bounded_wait(child.as_mut());
        DaemonError::LocalTransport {
            operation: "opencode_console_companion",
            message: format!("failed to write OpenCode companion PTY: {error}"),
        }
    })?;

    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let reader_handle = std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(read) = reader.read(&mut buf) {
            if read == 0 {
                break;
            }
            if tx.send(buf[..read].to_vec()).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + COMPANION_ENROLL_TIMEOUT;
    let mut screen = Zeroizing::new(Vec::<u8>::new());
    let mut sent = false;
    let outcome = loop {
        while let Ok(chunk) = rx.try_recv() {
            screen.extend_from_slice(&chunk);
        }
        if !sent && crate::runtime::provider_login_vault_entry::asks_for_api_key(&screen) {
            let mut typed = Zeroizing::new(key.as_bytes().to_vec());
            typed.push(b'\r');
            if let Err(error) = writer.write_all(&typed).and_then(|()| writer.flush()) {
                break Err(DaemonError::LocalTransport {
                    operation: "opencode_console_companion",
                    message: format!("failed to send key to OpenCode companion login: {error}"),
                });
            }
            sent = true;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                if status.success() {
                    break Ok(());
                }
                break Err(DaemonError::LocalTransport {
                    operation: "opencode_console_companion",
                    message: format!(
                        "OpenCode companion login exited unsuccessfully (code {})",
                        status.exit_code()
                    ),
                });
            }
            Ok(None) => {}
            Err(error) => {
                break Err(DaemonError::LocalTransport {
                    operation: "opencode_console_companion",
                    message: format!("failed waiting on OpenCode companion login: {error}"),
                });
            }
        }
        if Instant::now() >= deadline {
            break Err(DaemonError::LocalTransport {
                operation: "opencode_console_companion",
                message: "OpenCode companion login timed out".into(),
            });
        }
        std::thread::sleep(COMPANION_POLL_INTERVAL);
    };

    if outcome.is_err() {
        let _ = child.kill();
    }
    let _ = crate::runtime::bounded_process::BoundedChildExt::bounded_wait(child.as_mut());
    drop(writer);
    drop(pair.master);
    let _ = reader_handle.join();
    outcome
}

/// Summarizes the authenticated OpenCode plans/services for display in account
/// lists (for example `OpenCode Go, OpenCode Zen`).
pub(super) fn opencode_plan_summary(services: &[ProviderAccountService]) -> Option<String> {
    let mut labels = Vec::new();
    let authenticated = |service_id: &str| {
        services
            .iter()
            .find(|service| {
                service.service_id == service_id
                    && service.auth_state == ProviderAccountAuthState::Authenticated
            })
            .map(|service| service.label.trim().to_string())
            .filter(|label| !label.is_empty())
    };
    if let Some(go) = authenticated("opencode-go") {
        labels.push(go);
    }
    if let Some(zen) = authenticated("opencode") {
        labels.push(zen);
    }
    let mut others = services
        .iter()
        .filter(|service| {
            service.auth_state == ProviderAccountAuthState::Authenticated
                && !matches!(service.service_id.as_str(), "opencode-go" | "opencode")
        })
        .map(|service| service.label.trim().to_string())
        .filter(|label| !label.is_empty())
        .collect::<Vec<_>>();
    others.sort();
    others.dedup();
    labels.extend(others);
    (!labels.is_empty()).then(|| labels.join(", "))
}

/// Extracts a real account identity (email and/or workspace/org name) from
/// official OpenCode OAuth metadata stored in `auth.json` or returned in the
/// Go usage JSON payload. Returns `None` when OpenCode exposes no identity
/// (bare Console API keys), never a generic placeholder.
pub(super) fn opencode_identity_summary(
    auth_document: Option<&serde_json::Value>,
    go_usage_payload: Option<&serde_json::Value>,
) -> Option<String> {
    if let Some(identity) = auth_document.and_then(identity_from_auth_document) {
        return Some(identity);
    }
    go_usage_payload.and_then(identity_from_usage_payload)
}

fn identity_from_auth_document(document: &serde_json::Value) -> Option<String> {
    let entries = document.as_object()?;
    for service_id in ["opencode", "opencode-go"] {
        if let Some(entry) = entries.get(service_id) {
            if let Some(identity) = identity_from_metadata_object(entry.get("metadata")) {
                return Some(identity);
            }
            if let Some(identity) = identity_from_metadata_object(Some(entry)) {
                return Some(identity);
            }
        }
    }
    None
}

fn identity_from_usage_payload(value: &serde_json::Value) -> Option<String> {
    for candidate in [
        Some(value),
        value.get("account"),
        value.get("user"),
        value.get("workspace"),
        value.get("organization"),
        value.get("org"),
    ] {
        if let Some(identity) = identity_from_metadata_object(candidate) {
            return Some(identity);
        }
    }
    None
}

fn identity_from_metadata_object(value: Option<&serde_json::Value>) -> Option<String> {
    let object = value?.as_object()?;
    let email = first_nonempty_str(object, &["email", "userEmail", "user_email"]);
    let org = first_nonempty_str(
        object,
        &[
            "orgName",
            "org_name",
            "workspaceName",
            "workspace_name",
            "organizationName",
            "organization_name",
        ],
    );
    match (org, email) {
        (Some(org), Some(email)) if !org.eq_ignore_ascii_case(email) => {
            Some(format!("{org} ({email})"))
        }
        (None, Some(email)) | (Some(_), Some(email)) => Some(email.to_string()),
        (Some(org), None) => Some(org.to_string()),
        (None, None) => None,
    }
}

fn first_nonempty_str<'a>(
    object: &'a serde_json::Map<String, serde_json::Value>,
    keys: &[&str],
) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        object
            .get(*key)
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty() && !value.chars().any(char::is_control))
    })
}
