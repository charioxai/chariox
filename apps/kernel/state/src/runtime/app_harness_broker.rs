// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Kernel broker for `capabilities.harnesses` (`harnesses.launch`, `harnesses.wait`,
//! `harnesses.cancel`).
//!
//! Enforces the App's active signed `capabilities.harnesses` (`scope`, `providers`),
//! resolves official provider binaries strictly through the kernel's provider resolvers
//! (never accepting arbitrary paths from the App), delegates OS-contained execution and
//! revocation serialization to `chariox_app_runtime::harnesses::HarnessSupervisor`, and
//! never leaks host filesystem paths back to the App worker.
use super::app_folder_grants::AppFolderGrantsControl;
use crate::durable_state::DurableKernelStateStore;
use chariox_app_package::{ExternalFileAccess, HarnessScope as ManifestHarnessScope};
use chariox_app_runtime::{
    harnesses::{HarnessError, HarnessRunOutput, HarnessRunRequest, HarnessScope},
    wire::RemoteError,
    worker_peer::BrokerRequest,
    worker_process::wasm::storage,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tokio::sync::Semaphore;

const MAX_HARNESS_ARGS: usize = 128;
const MAX_HARNESS_ARG_BYTES: usize = 16 * 1024;
const MAX_HARNESS_ENV_ENTRIES: usize = 64;
const MAX_HARNESS_ENV_VALUE_BYTES: usize = 8 * 1024;
const MAX_HARNESS_OUTPUT_BYTES: usize = 256 * 1024;

#[derive(Clone)]
pub struct AppHarnessBroker {
    store: DurableKernelStateStore,
    folder_grants: AppFolderGrantsControl,
    owner: String,
    installation_id: String,
    generation: u64,
    admission: Arc<Semaphore>,
    has_harnesses: bool,
    active_runs: Arc<Mutex<HashSet<String>>>,
}

impl AppHarnessBroker {
    pub fn new(
        store: DurableKernelStateStore,
        folder_grants: AppFolderGrantsControl,
        owner: String,
        installation_id: String,
        generation: u64,
        admission: Arc<Semaphore>,
        has_harnesses: bool,
    ) -> Self {
        Self {
            store,
            folder_grants,
            owner,
            installation_id,
            generation,
            admission,
            has_harnesses,
            active_runs: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    /// Terminates and reaps any active harnesses owned by this installation (called when
    /// the App worker drains or shuts down).
    pub async fn drain(&self) {
        let folder_grants = self.folder_grants.clone();
        let owner = self.owner.clone();
        let installation_id = self.installation_id.clone();
        let active_runs = self.active_runs.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Ok(supervisor) = folder_grants.harness_supervisor() {
                let _ = supervisor.terminate_installation(&owner, &installation_id);
            }
            if let Ok(mut runs) = active_runs.lock() {
                runs.clear();
            }
        })
        .await;
    }

    pub async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        if !self.has_harnesses {
            return Err(error(
                "CAPABILITY_REQUIRED",
                "The App does not declare brokered harnesses",
                false,
            ));
        }
        let permit = self
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| error("APP_BUSY", "App operation limit reached", true))?;
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            match request.method.as_str() {
                "harnesses.launch" => service.launch(request.params),
                "harnesses.wait" => service.wait(request.params),
                "harnesses.cancel" => service.cancel(request.params),
                _ => Err(error(
                    "METHOD_UNAVAILABLE",
                    "Harness operation is unavailable",
                    false,
                )),
            }
        })
        .await
        .map_err(|_| error("STORAGE_UNAVAILABLE", "Harness service unavailable", true))?
    }

    fn active_capabilities(&self) -> Result<chariox_app_package::Capabilities, RemoteError> {
        let installation = self
            .store
            .get_app_installation(&self.owner, &self.installation_id)
            .map_err(|err| match err {
                crate::durable_state::apps::AppRegistryError::Registry(
                    chariox_app_runtime::installation::InstallationError::NotFound,
                ) => error("NOT_FOUND", "App installation not found", false),
                _ => error("STORAGE_UNAVAILABLE", "App storage unavailable", true),
            })?;
        if installation.active.is_none() || installation.generation != self.generation {
            return Err(error("NOT_FOUND", "App installation is not active", false));
        }
        self.store
            .active_app_connection_capabilities(&self.owner, &self.installation_id)
            .map_err(|err| match err {
                crate::durable_state::app_active_release::ActiveReleaseError::NotActive => {
                    error("NOT_FOUND", "App release is not active", false)
                }
                crate::durable_state::app_active_release::ActiveReleaseError::IncompatibleContract => {
                    error(
                        "APP_UPDATE_REQUIRED",
                        "This App needs an update to run on this version of Chariox",
                        false,
                    )
                }
                crate::durable_state::app_active_release::ActiveReleaseError::NeedsNewerChariox => {
                    error(
                        "APP_START_UPDATE_MACHINE",
                        "Chariox on this machine needs an update to run this App",
                        false,
                    )
                }
                crate::durable_state::app_active_release::ActiveReleaseError::Untrusted
                | crate::durable_state::app_active_release::ActiveReleaseError::Invalid => error(
                    "CAPABILITY_REQUIRED",
                    "App release capabilities are not trusted",
                    false,
                ),
                crate::durable_state::app_active_release::ActiveReleaseError::Unavailable
                | crate::durable_state::app_active_release::ActiveReleaseError::Storage => {
                    error("STORAGE_UNAVAILABLE", "App storage unavailable", true)
                }
            })
    }

    fn launch(&self, params: Value) -> Result<Value, RemoteError> {
        let request: LaunchHarnessParams = serde_json::from_value(params).map_err(|_| {
            error(
                "INVALID_ARGUMENT",
                "Invalid harness launch parameters",
                false,
            )
        })?;
        let caps = self.active_capabilities()?;
        let harness_caps = caps.harnesses.as_ref().ok_or_else(|| {
            error(
                "CAPABILITY_REQUIRED",
                "The App does not declare brokered harnesses",
                false,
            )
        })?;
        if !harness_caps
            .providers
            .iter()
            .any(|p| p == &request.provider)
        {
            return Err(error(
                "PROVIDER_NOT_ALLOWED",
                "Requested harness provider is not declared in the App manifest",
                false,
            ));
        }

        let manifest_scope = match harness_caps.scope {
            ManifestHarnessScope::AppData => HarnessScope::AppData,
            ManifestHarnessScope::ApprovedFolders => HarnessScope::ApprovedFolders,
        };
        let requested_scope = match request.scope {
            Some(RequestedScope::AppData) => HarnessScope::AppData,
            Some(RequestedScope::ApprovedFolders) => HarnessScope::ApprovedFolders,
            None => manifest_scope,
        };

        if manifest_scope == HarnessScope::AppData
            && (requested_scope == HarnessScope::ApprovedFolders || request.grant_id.is_some())
        {
            return Err(error(
                "FORBIDDEN_SCOPE",
                "App manifest limits harnesses to app_data scope",
                false,
            ));
        }
        if requested_scope == HarnessScope::AppData && request.grant_id.is_some() {
            return Err(error(
                "FORBIDDEN_SCOPE",
                "app_data harness scope cannot accept a folder grantId",
                false,
            ));
        }
        if requested_scope == HarnessScope::ApprovedFolders
            && !caps
                .external_files
                .contains(&ExternalFileAccess::UserFolder)
        {
            return Err(error(
                "CAPABILITY_REQUIRED",
                "approved_folders harnesses require externalFiles user_folder capability",
                false,
            ));
        }

        validate_args(&request.args)?;
        let env = build_sanitized_env(&request.env)?;
        let program = resolve_official_harness_binary(&request.provider)?;

        let app_data_dir = if requested_scope == HarnessScope::AppData {
            let root = storage::root(self.store.path()).map_err(|_| {
                error(
                    "STORAGE_UNAVAILABLE",
                    "App private data directory is unavailable",
                    true,
                )
            })?;
            Some(
                root.join(storage::installation(&self.installation_id))
                    .join("data"),
            )
        } else {
            None
        };

        let supervisor = self.folder_grants.harness_supervisor().map_err(|_| {
            error(
                "STORAGE_UNAVAILABLE",
                "Harness supervisor is unavailable",
                true,
            )
        })?;
        let handle = supervisor
            .launch(HarnessRunRequest {
                owner_id: self.owner.clone(),
                installation_id: self.installation_id.clone(),
                scope: requested_scope,
                grant_id: request.grant_id,
                requires_write: request.requires_write,
                app_data_dir,
                program,
                args: request.args,
                env,
            })
            .map_err(harness_error)?;

        if let Ok(mut runs) = self.active_runs.lock() {
            runs.insert(handle.run_id.clone());
        }

        let scope_str = match handle.scope {
            HarnessScope::AppData => "app_data",
            HarnessScope::ApprovedFolders => "approved_folders",
        };
        Ok(json!({
            "runId": handle.run_id,
            "scope": scope_str,
            "grantId": handle.grant_id,
        }))
    }

    fn wait(&self, params: Value) -> Result<Value, RemoteError> {
        let request: RunIdParams = serde_json::from_value(params)
            .map_err(|_| error("INVALID_ARGUMENT", "Invalid harness wait parameters", false))?;
        self.ensure_owned_run(&request.run_id)?;
        let supervisor = self.folder_grants.harness_supervisor().map_err(|_| {
            error(
                "STORAGE_UNAVAILABLE",
                "Harness supervisor is unavailable",
                true,
            )
        })?;
        let result = supervisor.wait_run(&request.run_id);
        self.remove_owned_run(&request.run_id);
        let output = result.map_err(harness_error)?;
        Ok(format_output(output))
    }

    fn cancel(&self, params: Value) -> Result<Value, RemoteError> {
        let request: RunIdParams = serde_json::from_value(params).map_err(|_| {
            error(
                "INVALID_ARGUMENT",
                "Invalid harness cancel parameters",
                false,
            )
        })?;
        self.ensure_owned_run(&request.run_id)?;
        let supervisor = self.folder_grants.harness_supervisor().map_err(|_| {
            error(
                "STORAGE_UNAVAILABLE",
                "Harness supervisor is unavailable",
                true,
            )
        })?;
        let result = supervisor.cancel_run(&request.run_id);
        self.remove_owned_run(&request.run_id);
        let output = result.map_err(harness_error)?;
        Ok(format_output(output))
    }

    fn ensure_owned_run(&self, run_id: &str) -> Result<(), RemoteError> {
        if run_id.trim().is_empty() || run_id.len() > 128 || run_id.chars().any(char::is_control) {
            return Err(error("INVALID_ARGUMENT", "Invalid harness runId", false));
        }
        let owned = self
            .active_runs
            .lock()
            .map(|runs| runs.contains(run_id))
            .unwrap_or(false);
        if !owned {
            return Err(error("RUN_NOT_FOUND", "Harness run does not exist", false));
        }
        Ok(())
    }

    fn remove_owned_run(&self, run_id: &str) {
        if let Ok(mut runs) = self.active_runs.lock() {
            runs.remove(run_id);
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum RequestedScope {
    AppData,
    ApprovedFolders,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct LaunchHarnessParams {
    provider: String,
    #[serde(default)]
    scope: Option<RequestedScope>,
    #[serde(default)]
    grant_id: Option<String>,
    #[serde(default)]
    requires_write: bool,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct RunIdParams {
    run_id: String,
}

fn resolve_official_harness_binary(provider: &str) -> Result<PathBuf, RemoteError> {
    let resolved = crate::provider::resolve_provider_executable(provider)
        .ok_or_else(|| {
            error(
                "PROVIDER_NOT_ALLOWED",
                "Unsupported harness provider",
                false,
            )
        })?
        .map_err(|_| {
            error(
                "PROVIDER_UNAVAILABLE",
                "Official provider CLI is not installed on this machine",
                false,
            )
        })?;
    Ok(std::fs::canonicalize(&resolved).unwrap_or(resolved))
}

fn validate_args(args: &[String]) -> Result<(), RemoteError> {
    if args.len() > MAX_HARNESS_ARGS {
        return Err(error(
            "INVALID_ARGUMENT",
            "Too many harness arguments",
            false,
        ));
    }
    for arg in args {
        if arg.len() > MAX_HARNESS_ARG_BYTES || arg.as_bytes().contains(&0) {
            return Err(error("INVALID_ARGUMENT", "Invalid harness argument", false));
        }
    }
    Ok(())
}

fn build_sanitized_env(
    requested: &BTreeMap<String, String>,
) -> Result<Vec<(String, String)>, RemoteError> {
    if requested.len() > MAX_HARNESS_ENV_ENTRIES {
        return Err(error(
            "INVALID_ARGUMENT",
            "Too many harness environment variables",
            false,
        ));
    }
    let mut env = BTreeMap::new();
    if let Ok(path) = std::env::var("PATH") {
        env.insert("PATH".to_string(), path);
    }
    env.insert("LANG".to_string(), "C.UTF-8".to_string());
    env.insert("LC_ALL".to_string(), "C.UTF-8".to_string());
    env.insert("TERM".to_string(), "dumb".to_string());

    for (key, value) in requested {
        if !is_safe_env_key(key)
            || value.len() > MAX_HARNESS_ENV_VALUE_BYTES
            || value.as_bytes().contains(&0)
        {
            return Err(error(
                "INVALID_ARGUMENT",
                "Invalid or forbidden harness environment variable",
                false,
            ));
        }
        env.insert(key.clone(), value.clone());
    }
    Ok(env.into_iter().collect())
}

fn is_safe_env_key(key: &str) -> bool {
    if key.is_empty() || key.len() > 128 {
        return false;
    }
    let bytes = key.as_bytes();
    if !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
        return false;
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return false;
    }
    let upper = key.to_ascii_uppercase();
    if upper.starts_with("LD_")
        || upper.starts_with("DYLD_")
        || upper.starts_with("PYTHON")
        || upper.starts_with("CHARIOX_")
    {
        return false;
    }
    !matches!(
        upper.as_str(),
        "PATH"
            | "HOME"
            | "TMPDIR"
            | "BASH_ENV"
            | "ENV"
            | "IFS"
            | "NODE_OPTIONS"
            | "NODE_EXTRA_CA_CERTS"
            | "RUBYOPT"
            | "PERL5OPT"
            | "PERL5LIB"
            | "CLASSPATH"
            | "GCONV_PATH"
            | "LOCPATH"
    )
}

fn format_output(output: HarnessRunOutput) -> Value {
    let (stdout, stdout_truncated) = bounded_utf8(&output.stdout, MAX_HARNESS_OUTPUT_BYTES);
    let (stderr, stderr_truncated) = bounded_utf8(&output.stderr, MAX_HARNESS_OUTPUT_BYTES);
    json!({
        "runId": output.run_id,
        "exitCode": output.exit_code,
        "signal": output.signal,
        "stdout": stdout,
        "stderr": stderr,
        "stdoutTruncated": stdout_truncated,
        "stderrTruncated": stderr_truncated,
        "terminatedByRevocation": output.terminated_by_revocation,
        "workspaceSynced": output.workspace_synced,
    })
}

fn bounded_utf8(bytes: &[u8], limit: usize) -> (String, bool) {
    if bytes.len() <= limit {
        return (String::from_utf8_lossy(bytes).into_owned(), false);
    }
    (String::from_utf8_lossy(&bytes[..limit]).into_owned(), true)
}

fn harness_error(err: HarnessError) -> RemoteError {
    let message = match &err {
        HarnessError::ForbiddenScope(_) => "Requested harness scope is forbidden by manifest",
        HarnessError::GrantNotFound => "Folder grant does not exist",
        HarnessError::GrantRevoked => "Folder grant has been revoked",
        HarnessError::GrantIdentityMismatch => "Granted folder moved, disappeared, or was replaced",
        HarnessError::ReadOnlyGrant => "Folder grant is read-only",
        HarnessError::SyncBackConflict { .. } => "Workspace sync-back conflict detected",
        HarnessError::SyncBackPartialFailure { .. } => "Workspace sync-back partially failed",
        HarnessError::MacosContainmentUnavailable(_)
        | HarnessError::LinuxContainmentUnavailable(_) => {
            "OS harness containment is unavailable on this machine"
        }
        HarnessError::RunNotFound => "Harness run does not exist",
        HarnessError::InvalidRequest(_) => "Invalid harness request",
        HarnessError::FolderGrant(_) => "Folder grant operation failed",
        HarnessError::Io(_) => "Harness execution I/O error",
    };
    let retryable = matches!(err, HarnessError::Io(_));
    RemoteError {
        code: err.code().into(),
        message: message.into(),
        retryable: Some(retryable),
    }
}

fn error(code: &str, message: &str, retryable: bool) -> RemoteError {
    RemoteError {
        code: code.into(),
        message: message.into(),
        retryable: Some(retryable),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_sanitization_blocks_loader_and_host_overrides() {
        for blocked in [
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "DYLD_INSERT_LIBRARIES",
            "NODE_OPTIONS",
            "PATH",
            "HOME",
            "TMPDIR",
            "BASH_ENV",
            "PYTHONPATH",
            "CHARIOX_CODEX_BIN",
            "1BAD",
            "BAD-KEY",
            "",
        ] {
            assert!(!is_safe_env_key(blocked), "{blocked} must be blocked");
        }
        for allowed in ["FOO", "APP_MODE", "RUST_LOG", "_CUSTOM_1"] {
            assert!(is_safe_env_key(allowed), "{allowed} should be allowed");
        }
    }

    #[test]
    fn args_validation_rejects_nul_and_excess_count() {
        assert!(validate_args(&["--version".into()]).is_ok());
        assert!(validate_args(&["bad\0arg".into()]).is_err());
        let too_many: Vec<String> = (0..=MAX_HARNESS_ARGS).map(|i| i.to_string()).collect();
        assert!(validate_args(&too_many).is_err());
    }

    #[test]
    fn output_truncation_marks_truncated_flag() {
        let (text, trunc) = bounded_utf8(b"hello", 10);
        assert_eq!(text, "hello");
        assert!(!trunc);
        let (text, trunc) = bounded_utf8(b"0123456789", 4);
        assert_eq!(text, "0123");
        assert!(trunc);
    }
}
