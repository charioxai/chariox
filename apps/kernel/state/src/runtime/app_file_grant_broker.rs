// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! SDK `host.pick_file`, `host.pick_file_status`, `files.import` and
//! `files.export` (`externalFiles: ["user_selected"]`), plus `host.pick_folder`,
//! `host.pick_folder_status` and `host.pick_folder_cancel`
//! (`externalFiles: ["user_folder"]`). A pick returns a pending reference at
//! once; the owner answers through a trusted kernel prompt. An import copies
//! one granted file into private data, once; an export triggered by a person
//! or an agent saves straight into Downloads without overwriting existing
//! files and posts a "Saved to Downloads" notice, while unsolicited exports
//! are refused without raising a card.
use super::app_approved_operations::ApprovedOperations;
use super::app_event_routing_broker::RoutingHostSlot;
use super::app_operation_budget::AppOperationBudget;
use super::state::Acting;
use crate::durable_state::{
    app_file_grants::{FileGrantCommand, FilePick, PickState, MAX_FILES, MAX_FILE_BYTES, PICK_MS},
    app_files::AppFileError,
    DurableKernelStateStore, StoredNotice, APP_NOTIFY_NOTICE_PREFIX,
};
use crate::local::PersonInboxPriority;
use base64::Engine;
use chariox_app_package::{ExternalFileAccess, VerifiedApp};
use chariox_app_runtime::{
    app_outbox::EventCatalog,
    folder_grants::{FolderGrantError, FolderQuotas},
    wire::RemoteError,
    worker_peer::BrokerRequest,
    worker_process::{PreparedDataReplace, PrivateData, PrivateDataError},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Semaphore;

const MAX_ACCEPT: usize = 16;
// Base64-encoded folder payloads must fit inside the 1 MiB worker frame limit
// (`chariox_app_runtime::wire::MAX_FRAME_BYTES`, mirrored by worker-host.mjs)
// with room for JSON-RPC envelope overhead (512 KiB raw -> ~683 KiB base64).
const MAX_FOLDER_READ_BYTES: u64 = 512 * 1024;
const MAX_FOLDER_WRITE_BYTES: usize = 512 * 1024;

#[derive(Clone)]
pub struct AppFolderGrantBroker {
    store: DurableKernelStateStore,
    folder_grants: super::app_folder_grants::AppFolderGrantsControl,
    owner: String,
    installation_id: String,
    generation: u64,
    admission: Arc<Semaphore>,
    user_folder: bool,
}

impl AppFolderGrantBroker {
    pub fn new(
        store: DurableKernelStateStore,
        folder_grants: super::app_folder_grants::AppFolderGrantsControl,
        owner: String,
        installation_id: String,
        generation: u64,
        admission: Arc<Semaphore>,
        user_folder: bool,
    ) -> Self {
        Self {
            store,
            folder_grants,
            owner,
            installation_id,
            generation,
            admission,
            user_folder,
        }
    }

    pub async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        if !self.user_folder {
            return Err(error("CAPABILITY_REQUIRED", false));
        }
        let permit = self
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| error("APP_BUSY", true))?;
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            match request.method.as_str() {
                "host.pick_folder" => service.pick_folder(request.params),
                "host.pick_folder_status" => service.pick_folder_status(request.params),
                "host.pick_folder_cancel" => service.pick_folder_cancel(request.params),
                "folders.list" => service.folder_list(request.params),
                "folders.read" => service.folder_read(request.params),
                "folders.write" => service.folder_write(request.params),
                "folders.remove" => service.folder_remove(request.params),
                _ => Err(error("METHOD_UNAVAILABLE", false)),
            }
        })
        .await
        .map_err(|_| error("STORAGE_UNAVAILABLE", true))?
    }

    fn require_user_folder_capability(&self) -> Result<(), RemoteError> {
        let installation = self
            .store
            .get_app_installation(&self.owner, &self.installation_id)
            .map_err(|err| match err {
                crate::durable_state::apps::AppRegistryError::Registry(
                    chariox_app_runtime::installation::InstallationError::NotFound,
                ) => error("NOT_FOUND", false),
                _ => error("STORAGE_UNAVAILABLE", true),
            })?;
        if installation.active.is_none() || installation.generation != self.generation {
            return Err(error("NOT_FOUND", false));
        }
        let caps = self
            .store
            .active_app_connection_capabilities(&self.owner, &self.installation_id)
            .map_err(|err| match err {
                crate::durable_state::app_active_release::ActiveReleaseError::NotActive => {
                    error("NOT_FOUND", false)
                }
                crate::durable_state::app_active_release::ActiveReleaseError::IncompatibleContract => {
                    error("APP_UPDATE_REQUIRED", false)
                }
                crate::durable_state::app_active_release::ActiveReleaseError::NeedsNewerChariox => {
                    error("APP_START_UPDATE_MACHINE", false)
                }
                crate::durable_state::app_active_release::ActiveReleaseError::Untrusted
                | crate::durable_state::app_active_release::ActiveReleaseError::Invalid => {
                    error("CAPABILITY_REQUIRED", false)
                }
                crate::durable_state::app_active_release::ActiveReleaseError::Unavailable
                | crate::durable_state::app_active_release::ActiveReleaseError::Storage => {
                    error("STORAGE_UNAVAILABLE", true)
                }
            })?;
        if !caps
            .external_files
            .contains(&ExternalFileAccess::UserFolder)
        {
            return Err(error("CAPABILITY_REQUIRED", false));
        }
        Ok(())
    }

    fn pick_folder(&self, params: Value) -> Result<Value, RemoteError> {
        let request: PickFolder =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        self.require_user_folder_capability()?;
        let operation_id = format!("folder-pick-{:032x}", rand::random::<u128>());
        let summary = self
            .folder_grants
            .create_pending_request(
                &self.owner,
                &self.installation_id,
                &operation_id,
                &request.reason,
                request.mode,
                crate::session::unix_epoch_ms(),
            )
            .map_err(folder_control_error)?;
        self.store.signal_app_request();
        Ok(json!({
            "operationId": summary.operation_id,
            "state": "pending",
            "requestedMode": summary.requested_mode,
            "requestedAtMs": summary.requested_at_ms,
        }))
    }

    fn pick_folder_status(&self, params: Value) -> Result<Value, RemoteError> {
        let request: Status =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        let record = self
            .folder_grants
            .request_status(&self.owner, &self.installation_id, &request.operation_id)
            .map_err(folder_control_error)?
            .ok_or_else(|| error("NOT_FOUND", false))?;
        Ok(json!({
            "operationId": record.operation_id,
            "state": record.state,
            "grantId": record.grant_id,
            "requestedMode": record.requested_mode,
            "requestedAtMs": record.requested_at_ms,
        }))
    }

    fn pick_folder_cancel(&self, params: Value) -> Result<Value, RemoteError> {
        let request: Status =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        self.folder_grants
            .cancel_request(
                &self.owner,
                &self.installation_id,
                &request.operation_id,
                crate::session::unix_epoch_ms(),
            )
            .map_err(folder_control_error)?;
        self.store.signal_app_request();
        Ok(json!({}))
    }

    fn folder_list(&self, params: Value) -> Result<Value, RemoteError> {
        let request: FolderListParams =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        self.require_user_folder_capability()?;
        let pinned = self
            .folder_grants
            .open_verified_folder(&self.owner, &self.installation_id, &request.grant_id, false)
            .map_err(folder_grant_error)?;
        let entries = pinned
            .list_dir(&request.path, FolderQuotas::default().max_list_entries)
            .map_err(folder_grant_error)?;
        Ok(json!({ "entries": entries }))
    }

    fn folder_read(&self, params: Value) -> Result<Value, RemoteError> {
        let request: FolderReadParams =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        self.require_user_folder_capability()?;
        let pinned = self
            .folder_grants
            .open_verified_folder(&self.owner, &self.installation_id, &request.grant_id, false)
            .map_err(folder_grant_error)?;
        let (bytes, size) = match request.length {
            // A part of a file, also of one too large to be read whole: `size` is the file's.
            Some(length) if length <= MAX_FOLDER_READ_BYTES => pinned
                .read_range(&request.path, request.offset, length)
                .map_err(folder_grant_error)?,
            None if request.offset == 0 => {
                let bytes = pinned
                    .read_file(&request.path, MAX_FOLDER_READ_BYTES)
                    .map_err(folder_grant_error)?;
                let size = bytes.len() as u64;
                (bytes, size)
            }
            _ => return Err(error("INVALID_ARGUMENT", false)),
        };
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        Ok(json!({ "bytesBase64": encoded, "size": size }))
    }

    fn folder_write(&self, params: Value) -> Result<Value, RemoteError> {
        let request: FolderWriteParams =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        self.require_user_folder_capability()?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(request.bytes_base64.as_bytes())
            .map_err(|_| error("INVALID_ARGUMENT", false))?;
        if bytes.len() > MAX_FOLDER_WRITE_BYTES {
            return Err(RemoteError {
                code: "QUOTA_EXCEEDED".into(),
                message: "File exceeds broker write limit".into(),
                retryable: Some(false),
            });
        }
        self.folder_grants
            .write_file_checked(
                &self.owner,
                &self.installation_id,
                &request.grant_id,
                &request.path,
                &bytes,
                || {
                    self.require_user_folder_capability()
                        .map_err(|_| FolderGrantError::GrantRevoked)
                },
            )
            .map_err(folder_grant_error)?;
        Ok(json!({ "bytes": bytes.len() }))
    }

    fn folder_remove(&self, params: Value) -> Result<Value, RemoteError> {
        let request: FolderPathParams =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        self.require_user_folder_capability()?;
        self.folder_grants
            .remove_file_checked(
                &self.owner,
                &self.installation_id,
                &request.grant_id,
                &request.path,
                || {
                    self.require_user_folder_capability()
                        .map_err(|_| FolderGrantError::GrantRevoked)
                },
            )
            .map_err(folder_grant_error)?;
        Ok(json!({}))
    }
}

#[derive(Clone)]
pub struct AppFileGrantBroker {
    store: DurableKernelStateStore,
    owner: String,
    catalog: Arc<EventCatalog>,
    admission: Arc<Semaphore>,
    data: PrivateData,
    user_selected: bool,
    routing_host: RoutingHostSlot,
    #[cfg(any(test, feature = "test-support"))]
    publication_fault: Option<Arc<crate::durable_state::app_files::TestPublicationFault>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Pick {
    #[serde(default)]
    multiple: bool,
    #[serde(default)]
    accept: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FolderListParams {
    grant_id: String,
    #[serde(default)]
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FolderPathParams {
    grant_id: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FolderReadParams {
    grant_id: String,
    path: String,
    #[serde(default)]
    offset: u64,
    #[serde(default)]
    length: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FolderWriteParams {
    grant_id: String,
    path: String,
    bytes_base64: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PickFolder {
    #[serde(default)]
    reason: String,
    #[serde(default = "default_folder_mode")]
    mode: crate::local::AppFolderAccessMode,
}

fn default_folder_mode() -> crate::local::AppFolderAccessMode {
    crate::local::AppFolderAccessMode::ReadOnly
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Status {
    operation_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Export {
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Import {
    grant_id: String,
    destination: String,
}

impl AppFileGrantBroker {
    pub fn new(
        store: DurableKernelStateStore,
        owner: String,
        catalog: Arc<EventCatalog>,
        admission: Arc<Semaphore>,
        data: PrivateData,
        package: &impl VerifiedApp,
        routing_host: RoutingHostSlot,
    ) -> Self {
        let user_selected = package
            .manifest()
            .capabilities
            .external_files
            .contains(&ExternalFileAccess::UserSelected);
        Self {
            store,
            owner,
            catalog,
            admission,
            data,
            user_selected,
            routing_host,
            #[cfg(any(test, feature = "test-support"))]
            publication_fault: None,
        }
    }

    pub async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
        if !self.user_selected {
            return Err(error("CAPABILITY_REQUIRED", false));
        }
        let budget = AppOperationBudget::from_broker(&request);
        let permit = self
            .admission
            .clone()
            .try_acquire_owned()
            .map_err(|_| error("APP_BUSY", true))?;
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            match request.method.as_str() {
                "host.pick_file" => service.pick(request.params),
                "host.pick_file_status" => service.status(request.params),
                "host.pick_file_cancel" => service.cancel(request.params),
                "files.import" => service.import(request.params, budget),
                "files.export" => service.export(request.params, &request.callers),
                _ => Err(error("METHOD_UNAVAILABLE", false)),
            }
        })
        .await
        .map_err(|_| error("STORAGE_UNAVAILABLE", true))?
    }

    fn installation(&self) -> &str {
        self.catalog.installation_id()
    }

    fn pick(&self, params: Value) -> Result<Value, RemoteError> {
        let request: Pick =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        if request.accept.len() > MAX_ACCEPT
            || request.accept.iter().any(|suffix| {
                !suffix.starts_with('.')
                    || suffix.len() < 2
                    || suffix.len() > 16
                    || !suffix[1..]
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'.' || byte == b'-')
            })
        {
            return Err(error("INVALID_ARGUMENT", false));
        }
        let pick = FilePick {
            operation_id: format!("file-pick-{:032x}", rand::random::<u128>()),
            owner: self.owner.clone(),
            installation: self.installation().to_owned(),
            generation: self.catalog.generation(),
            accept: request.accept,
            multiple: request.multiple,
            state: PickState::Pending,
            expires_ms: crate::session::unix_epoch_ms() + PICK_MS,
            grants: Vec::new(),
        };
        let pick = self
            .store
            .app_file_grant(FileGrantCommand::Create(pick))
            .map_err(|code| error(code, code == "STORAGE_UNAVAILABLE"))?
            .ok_or_else(|| error("STORAGE_UNAVAILABLE", true))?;
        Ok(reply(&pick))
    }

    fn status(&self, params: Value) -> Result<Value, RemoteError> {
        let request: Status =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        let pick = self
            .store
            .app_file_pick(&self.owner, self.installation(), &request.operation_id)
            .map_err(|code| error(code, true))?
            .ok_or_else(|| error("NOT_FOUND", false))?;
        Ok(reply(&pick))
    }

    /// The call that waited for the owner's choice went away before the App had the request's id to ask
    /// again with: no one can use the answer, so the request ends and its prompt closes. An answered
    /// request stays as it is.
    fn cancel(&self, params: Value) -> Result<Value, RemoteError> {
        let request: Status =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        self.store
            .app_file_grant(FileGrantCommand::Cancel {
                owner: self.owner.clone(),
                installation: self.installation().to_owned(),
                operation_id: request.operation_id,
                now_ms: crate::session::unix_epoch_ms(),
            })
            .map_err(|code| error(code, code == "STORAGE_UNAVAILABLE"))?;
        Ok(json!({}))
    }

    fn publish_import(
        &self,
        staged: PreparedDataReplace,
        budget: AppOperationBudget,
    ) -> Result<(), AppFileError> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(fault) = &self.publication_fault {
            return self.store.fixture_publish_app_file(
                &self.owner,
                self.catalog.clone(),
                staged,
                budget,
                fault.clone(),
            );
        }
        self.store
            .publish_app_file(&self.owner, self.catalog.clone(), staged, budget)
    }

    fn import(&self, params: Value, budget: AppOperationBudget) -> Result<Value, RemoteError> {
        let request: Import =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        let stopped = |_| error("APP_OPERATION_STOPPED", false);
        budget.check().map_err(stopped)?;
        let grant = || {
            (
                self.owner.clone(),
                self.installation().to_owned(),
                request.grant_id.clone(),
            )
        };
        let (owner, installation, grant_id) = grant();
        let file = self
            .store
            .claim_app_file_grant(FileGrantCommand::Claim {
                owner,
                installation,
                grant_id,
                now_ms: crate::session::unix_epoch_ms(),
            })
            .map_err(|code| error(code, code == "STORAGE_UNAVAILABLE"))?;
        let published = self
            .data
            .prepare_replace(&request.destination, &file.contents)
            .map_err(AppFileError::from)
            .and_then(|staged| {
                budget.check()?;
                self.publish_import(staged, budget)
            });
        // A lost writer reply or a rename with uncertain completion may have
        // committed the copy. The durable claim must stay consumed, including
        // across restart; only a definitely unpublished attempt can release it.
        let published = match published {
            Err(failure @ AppFileError::File(PrivateDataError::OutcomeUncertain)) => {
                return Err(super::app_files_broker::file_failure(failure));
            }
            result => result,
        };
        let (owner, installation, grant_id) = grant();
        let settle = match &published {
            Ok(()) => FileGrantCommand::Imported {
                owner,
                installation,
                grant_id,
            },
            Err(_) => FileGrantCommand::Release {
                owner,
                installation,
                grant_id,
            },
        };
        let settled = self.store.app_file_grant(settle);
        published.map_err(super::app_files_broker::file_failure)?;
        // The copy is published already. Failure to record its settlement
        // cannot be reported as if it were a safe-to-repeat failed import.
        settled.map_err(|_| {
            super::app_files_broker::file_failure(AppFileError::File(
                PrivateDataError::OutcomeUncertain,
            ))
        })?;
        Ok(json!({"bytesWritten": file.contents.len(), "name": file.name}))
    }
}

impl AppFileGrantBroker {
    fn export(&self, params: Value, callers: &[Value]) -> Result<Value, RemoteError> {
        let approved = ApprovedOperations::default();
        match Acting::of(callers, &approved) {
            Ok(Acting::Person) | Ok(Acting::Agent(_)) | Ok(Acting::Approved(_)) => {}
            _ => {
                return Err(RemoteError {
                    code: "APPROVAL_REQUIRED".into(),
                    message: "Exporting a file requires a person action or an agent request."
                        .into(),
                    retryable: Some(false),
                });
            }
        }
        let request: Export =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        let name = request
            .path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned();
        if name.is_empty()
            || matches!(name.as_str(), "." | "..")
            || name.contains('\\')
            || !displayable(&name)
        {
            return Err(error("INVALID_ARGUMENT", false));
        }
        let contents = self
            .data
            .read_file(&request.path, MAX_FILE_BYTES)
            .map_err(|_| error("INVALID_ARGUMENT", false))?;
        let downloads = downloads_dir().ok_or_else(|| error("STORAGE_UNAVAILABLE", true))?;
        let (saved_name, _saved_path) = write_unique_download(&downloads, &name, &contents)
            .map_err(|_| error("STORAGE_UNAVAILABLE", true))?;
        let created_at_ms = crate::session::unix_epoch_ms();
        let operation_id = format!("file-export-{:032x}", rand::random::<u128>());
        let _ = self.store.record_person_notice(StoredNotice {
            card_id: format!(
                "{APP_NOTIFY_NOTICE_PREFIX}{created_at_ms}_{:016x}",
                rand::random::<u64>()
            ),
            owner_user_id: self.owner.clone(),
            session_id: String::new(),
            agent_id: format!("{APP_NOTIFY_NOTICE_PREFIX}{}", self.installation()),
            title: "Saved to Downloads".into(),
            body: Some(saved_name.clone()),
            link: None,
            priority: PersonInboxPriority::Normal,
            created_at_ms,
            read: false,
            seen_at_ms: None,
            folded: 0,
        });
        if let Some(host) = self.routing_host.get() {
            host.state.record_person_inbox_change();
        }
        Ok(json!({
            "operationId": operation_id,
            "state": "saved",
            "name": saved_name,
            "bytesWritten": contents.len(),
        }))
    }
}

fn downloads_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CHARIOX_DOWNLOADS_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(|home| PathBuf::from(home).join("Downloads"))
}

/// Writes `contents` into `downloads` without ever overwriting an existing file.
/// If `name` already exists, tries `stem (2).ext`, `stem (3).ext`, ... atomically via `create_new`.
fn write_unique_download(
    downloads: &Path,
    name: &str,
    contents: &[u8],
) -> std::io::Result<(String, PathBuf)> {
    std::fs::create_dir_all(downloads)?;
    let path = Path::new(name);
    let stem = path.file_stem().map_or_else(
        || name.to_owned(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let extension = path
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()));
    for n in 1u64.. {
        let candidate_name = if n == 1 {
            name.to_owned()
        } else {
            format!("{stem} ({n}){}", extension.as_deref().unwrap_or(""))
        };
        let candidate_path = downloads.join(&candidate_name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate_path)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(contents).and_then(|()| file.sync_all()) {
                    let _ = std::fs::remove_file(&candidate_path);
                    return Err(err);
                }
                return Ok((candidate_name, candidate_path));
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    unreachable!("unique download names are unbounded")
}

fn reply(pick: &FilePick) -> Value {
    debug_assert!(pick.grants.len() <= MAX_FILES);
    json!({
        "operationId": pick.operation_id,
        "state": pick.state.name(),
        "grantIds": pick.grants,
        "expiresAtMs": pick.expires_ms,
    })
}

fn error(code: &str, retryable: bool) -> RemoteError {
    let message = match code {
        "CAPABILITY_REQUIRED" => "The App does not declare user-selected external files",
        "APP_BUSY" => "App operation limit reached",
        "LIMIT_EXCEEDED" => "Too many file requests are waiting for an answer",
        "NOT_FOUND" => "No such file request or grant",
        "INVALID_ARGUMENT" => "Invalid file request",
        _ => "File operation did not complete",
    };
    RemoteError {
        code: code.into(),
        message: message.into(),
        retryable: Some(retryable),
    }
}

fn folder_grant_error(err: FolderGrantError) -> RemoteError {
    let message = match &err {
        FolderGrantError::GrantNotFound => "Folder grant does not exist",
        FolderGrantError::GrantRevoked => "Folder grant has been revoked",
        FolderGrantError::GrantIdentityMismatch => {
            "Granted folder moved, disappeared, or was replaced"
        }
        FolderGrantError::ReadOnlyGrant => "Folder grant is read-only",
        FolderGrantError::FileNotFound => "File or directory not found in granted folder",
        FolderGrantError::InvalidPath(_) => "Invalid relative folder path",
        FolderGrantError::InvalidGrant(_) => "Invalid folder grant request",
        FolderGrantError::UnsafeEntry(_) => "Unsafe path or symlink refused",
        FolderGrantError::QuotaExceeded(_) => "Folder operation exceeded broker quota",
        FolderGrantError::Conflict { .. } => "Concurrent modification conflict",
        FolderGrantError::PublishedRecoveryPreserved { .. }
        | FolderGrantError::UnsupportedAtomicCas(_)
        | FolderGrantError::PublishedSyncUncertain(_) => "Folder publication failed",
        FolderGrantError::Database(_) | FolderGrantError::Io(_) => "Folder storage unavailable",
    };
    let retryable = matches!(err, FolderGrantError::Database(_) | FolderGrantError::Io(_));
    RemoteError {
        code: err.code().into(),
        message: message.into(),
        retryable: Some(retryable),
    }
}

fn folder_control_error(code: crate::local::AppRequestErrorCode) -> RemoteError {
    match code {
        crate::local::AppRequestErrorCode::InvalidRequest => error("INVALID_ARGUMENT", false),
        crate::local::AppRequestErrorCode::LimitExceeded => error("LIMIT_EXCEEDED", false),
        crate::local::AppRequestErrorCode::NotFound => error("NOT_FOUND", false),
        crate::local::AppRequestErrorCode::Conflict => error("CONFLICT", false),
        crate::local::AppRequestErrorCode::Busy => error("APP_BUSY", true),
        _ => error("STORAGE_UNAVAILABLE", true),
    }
}

#[cfg(any(test, feature = "test-support"))]
impl AppFileGrantBroker {
    pub fn fixture_with_publication_fault(
        mut self,
        fault: Arc<crate::durable_state::app_files::TestPublicationFault>,
    ) -> Self {
        self.publication_fault = Some(fault);
        self
    }

    pub fn fixture(
        store: DurableKernelStateStore,
        owner: String,
        catalog: Arc<EventCatalog>,
        admission: Arc<Semaphore>,
        data: PrivateData,
        user_selected: bool,
    ) -> Self {
        Self {
            store,
            owner,
            catalog,
            admission,
            data,
            user_selected,
            routing_host: RoutingHostSlot::default(),
            #[cfg(any(test, feature = "test-support"))]
            publication_fault: None,
        }
    }
}

/// No control or invisible format characters (bidi overrides, zero-width
/// characters, byte order marks), which could make a name read differently.
fn displayable(name: &str) -> bool {
    !name.chars().any(|character| {
        character.is_control()
            || matches!(
                character,
                '\u{00ad}'
                    | '\u{061c}'
                    | '\u{180e}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2060}'..='\u{206f}'
                    | '\u{feff}'
                    | '\u{fff9}'..='\u{fffb}'
            )
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn offered_names_cannot_hide_or_reorder_text() {
        assert!(super::displayable("Plan (v2).md"));
        assert!(super::displayable("résumé 計画.md"));
        for name in [
            "invoice\u{202e}fdp.exe",
            "a\u{200b}b.md",
            "\u{feff}x.md",
            "a\nb.md",
        ] {
            assert!(!super::displayable(name), "{name:?}");
        }
    }

    #[test]
    fn folder_read_and_write_limits_stay_inside_worker_frame_budget() {
        use base64::Engine;
        let max_payload = vec![b'x'; super::MAX_FOLDER_READ_BYTES as usize];
        let response = serde_json::json!({
            "bytesBase64": base64::engine::general_purpose::STANDARD.encode(&max_payload),
            "size": max_payload.len(),
        });
        let encoded_len = serde_json::to_vec(&response).unwrap().len();
        assert!(
            encoded_len + 4096 < chariox_app_runtime::wire::MAX_FRAME_BYTES,
            "max folder read response ({encoded_len} bytes) must fit inside MAX_FRAME_BYTES ({})",
            chariox_app_runtime::wire::MAX_FRAME_BYTES
        );
        assert_eq!(
            super::MAX_FOLDER_READ_BYTES as usize,
            super::MAX_FOLDER_WRITE_BYTES
        );

        let dir = crate::test_support::TestTempDir::new("chariox-r933-p2-frame-limit");
        let root = dir.path().join("approved");
        std::fs::create_dir_all(&root).unwrap();
        let oversized = vec![b'z'; super::MAX_FOLDER_READ_BYTES as usize + 1];
        std::fs::write(root.join("big.bin"), &oversized).unwrap();
        let control =
            crate::runtime::app_folder_grants::AppFolderGrantsControl::new(dir.path().join("g.db"));
        let grant = control
            .grant_folder(
                "owner-1",
                "inst-1",
                None,
                &root.to_string_lossy(),
                crate::local::AppFolderAccessMode::ReadOnly,
                1_000,
            )
            .unwrap();
        let pinned = control
            .open_verified_folder("owner-1", "inst-1", &grant.grant_id, false)
            .unwrap();
        let err = pinned
            .read_file("big.bin", super::MAX_FOLDER_READ_BYTES)
            .unwrap_err();
        assert_eq!(super::folder_grant_error(err).code, "QUOTA_EXCEEDED");
    }

    #[test]
    fn unique_download_never_overwrites_existing_files() {
        let dir = crate::test_support::TestTempDir::new("chariox-r2248-unique-download");
        let downloads = dir.path().join("Downloads");
        let (n1, p1) = super::write_unique_download(&downloads, "notes.md", b"first").unwrap();
        let (n2, p2) = super::write_unique_download(&downloads, "notes.md", b"second").unwrap();
        let (n3, p3) = super::write_unique_download(&downloads, "notes.md", b"third").unwrap();
        assert_eq!(n1, "notes.md");
        assert_eq!(n2, "notes (2).md");
        assert_eq!(n3, "notes (3).md");
        assert_eq!(std::fs::read(p1).unwrap(), b"first");
        assert_eq!(std::fs::read(p2).unwrap(), b"second");
        assert_eq!(std::fs::read(p3).unwrap(), b"third");
    }
}
