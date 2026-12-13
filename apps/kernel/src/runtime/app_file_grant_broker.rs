//! SDK `host.pick_file`, `host.pick_file_status`, `files.import` and
//! `files.export` (`externalFiles: ["user_selected"]`), plus `host.pick_folder`,
//! `host.pick_folder_status`, `host.pick_folder_cancel`, and `folders.*`
//! (`externalFiles: ["user_folder"]`). A pick or an export returns a pending
//! reference at once; the owner answers through a trusted kernel prompt. An
//! import copies one granted file into private data, once; an export offers a
//! copy of one private file for the owner to save. Granted folder file operations
//! address files exclusively by opaque `fg_` grant ID and relative path, never
//! exposing raw host paths.
use super::app_operation_budget::AppOperationBudget;
use crate::durable_state::{
    app_file_exports::{FileExport, FileExportCommand, FileExportReply, OFFER_MS},
    app_file_grants::{FileGrantCommand, FilePick, PickState, MAX_FILES, MAX_FILE_BYTES, PICK_MS},
    app_files::AppFileError,
    DurableKernelStateStore,
};
use base64::{engine::general_purpose::STANDARD as BASE64_STANDARD, Engine as _};
use chariox_app_package::{ExternalFileAccess, VerifiedApp};
use chariox_app_runtime::{
    app_outbox::EventCatalog,
    folder_grants::FolderGrantError,
    wire::RemoteError,
    worker_peer::BrokerRequest,
    worker_process::{PreparedDataReplace, PrivateData, PrivateDataError},
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::Semaphore;

const MAX_ACCEPT: usize = 16;
const MAX_FOLDER_BROKER_FILE_BYTES: usize = 512 * 1024;
const MAX_FOLDER_GRANT_ID_BYTES: usize = 128;
/// Reserve headroom for the outer `broker.result` FD3 frame envelope
/// (request ID, JSON-RPC wrapper keys, and framing metadata).
const BROKER_FRAME_ENVELOPE_RESERVE_BYTES: usize = 64 * 1024;
const MAX_FOLDER_LIST_RESPONSE_BYTES: usize =
    chariox_app_runtime::wire::MAX_FRAME_BYTES - BROKER_FRAME_ENVELOPE_RESERVE_BYTES;

#[derive(Clone)]
pub(crate) struct AppFolderGrantBroker {
    store: DurableKernelStateStore,
    folder_grants: super::app_folder_grants::AppFolderGrantsControl,
    owner: String,
    installation_id: String,
    generation: u64,
    admission: Arc<Semaphore>,
    user_folder: bool,
}

impl AppFolderGrantBroker {
    pub(crate) fn new(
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

    pub(crate) async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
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
                "folders.list" => service.list_grants(request.params),
                "folders.list_dir" => service.list_dir(request.params),
                "folders.read_file" => service.read_file(request.params),
                "folders.write_file" => service.write_file(request.params),
                "folders.remove_file" => service.remove_file(request.params),
                _ => Err(error("METHOD_UNAVAILABLE", false)),
            }
        })
        .await
        .map_err(|_| error("STORAGE_UNAVAILABLE", true))?
    }

    fn verify_active_user_folder_capability(&self) -> Result<(), RemoteError> {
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
        self.verify_active_user_folder_capability()?;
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
        Ok(json!({}))
    }

    fn list_grants(&self, params: Value) -> Result<Value, RemoteError> {
        let _: EmptyParams =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        self.verify_active_user_folder_capability()?;
        let store = self
            .folder_grants
            .folder_store()
            .map_err(folder_control_error)?;
        let grants = store
            .list_summaries_for_installation(&self.owner, &self.installation_id)
            .map_err(folder_grant_error)?;
        Ok(json!({ "grants": grants }))
    }

    fn list_dir(&self, params: Value) -> Result<Value, RemoteError> {
        let request: FolderListDir =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        validate_folder_grant_id(&request.grant_id)?;
        self.verify_active_user_folder_capability()?;
        let store = self
            .folder_grants
            .folder_store()
            .map_err(folder_control_error)?;
        let entries = store
            .list_dir(
                &self.owner,
                &self.installation_id,
                &request.grant_id,
                &request.path,
            )
            .map_err(folder_grant_error)?;
        let total = entries.len();
        let start = request.cursor.unwrap_or(0).min(total);
        let build_response = |page: &[Value], next_cursor: Option<usize>| {
            json!({
                "entries": page,
                "nextCursor": next_cursor,
                "truncated": next_cursor.is_some(),
            })
        };
        let mut running_bytes = serde_json::to_vec(&build_response(&[], Some(total)))
            .map_or(usize::MAX, |v| v.len())
            .saturating_add(32);
        let mut page: Vec<Value> = Vec::new();
        let mut end = start;
        for entry in &entries[start..] {
            let entry_val =
                serde_json::to_value(entry).map_err(|_| error("STORAGE_UNAVAILABLE", true))?;
            let entry_bytes = serde_json::to_vec(&entry_val).map_or(usize::MAX, |v| v.len());
            let next_bytes = running_bytes.saturating_add(entry_bytes).saturating_add(1);
            if next_bytes > MAX_FOLDER_LIST_RESPONSE_BYTES {
                if page.is_empty() {
                    return Err(RemoteError {
                        code: "QUOTA_EXCEEDED".into(),
                        message: "Directory entry exceeds broker frame size limit".into(),
                        retryable: Some(false),
                    });
                }
                break;
            }
            page.push(entry_val);
            running_bytes = next_bytes;
            end += 1;
        }
        let mut next_cursor = (end < total).then_some(end);
        let mut response = build_response(&page, next_cursor);
        while serde_json::to_vec(&response).map_or(usize::MAX, |v| v.len())
            > MAX_FOLDER_LIST_RESPONSE_BYTES
        {
            if page.len() <= 1 {
                return Err(RemoteError {
                    code: "QUOTA_EXCEEDED".into(),
                    message: "Directory listing page exceeds broker frame size limit".into(),
                    retryable: Some(false),
                });
            }
            page.pop();
            end -= 1;
            next_cursor = (end < total).then_some(end);
            response = build_response(&page, next_cursor);
        }
        Ok(response)
    }

    fn read_file(&self, params: Value) -> Result<Value, RemoteError> {
        let request: FolderPathOp =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        validate_folder_grant_id(&request.grant_id)?;
        self.verify_active_user_folder_capability()?;
        let store = self
            .folder_grants
            .folder_store()
            .map_err(folder_control_error)?;
        let bytes = store
            .read_file(
                &self.owner,
                &self.installation_id,
                &request.grant_id,
                &request.path,
            )
            .map_err(folder_grant_error)?;
        if bytes.len() > MAX_FOLDER_BROKER_FILE_BYTES {
            return Err(RemoteError {
                code: "QUOTA_EXCEEDED".into(),
                message: format!(
                    "File size exceeds the {} byte broker frame limit",
                    MAX_FOLDER_BROKER_FILE_BYTES
                ),
                retryable: Some(false),
            });
        }
        Ok(json!({
            "contentsBase64": BASE64_STANDARD.encode(&bytes),
            "size": bytes.len(),
        }))
    }

    fn write_file(&self, params: Value) -> Result<Value, RemoteError> {
        let request: FolderWriteFile =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        validate_folder_grant_id(&request.grant_id)?;
        if request.contents_base64.len() > (MAX_FOLDER_BROKER_FILE_BYTES * 4).div_ceil(3) + 4 {
            return Err(RemoteError {
                code: "QUOTA_EXCEEDED".into(),
                message: format!(
                    "Write payload exceeds the {} byte broker frame limit",
                    MAX_FOLDER_BROKER_FILE_BYTES
                ),
                retryable: Some(false),
            });
        }
        let bytes = BASE64_STANDARD
            .decode(request.contents_base64.as_bytes())
            .map_err(|_| error("INVALID_ARGUMENT", false))?;
        if bytes.len() > MAX_FOLDER_BROKER_FILE_BYTES {
            return Err(RemoteError {
                code: "QUOTA_EXCEEDED".into(),
                message: format!(
                    "Write payload exceeds the {} byte broker frame limit",
                    MAX_FOLDER_BROKER_FILE_BYTES
                ),
                retryable: Some(false),
            });
        }
        self.verify_active_user_folder_capability()?;
        let store = self
            .folder_grants
            .folder_store()
            .map_err(folder_control_error)?;
        store
            .write_file(
                &self.owner,
                &self.installation_id,
                &request.grant_id,
                &request.path,
                &bytes,
            )
            .map_err(folder_grant_error)?;
        Ok(json!({ "bytesWritten": bytes.len() }))
    }

    fn remove_file(&self, params: Value) -> Result<Value, RemoteError> {
        let request: FolderPathOp =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        validate_folder_grant_id(&request.grant_id)?;
        self.verify_active_user_folder_capability()?;
        let store = self
            .folder_grants
            .folder_store()
            .map_err(folder_control_error)?;
        store
            .remove_file(
                &self.owner,
                &self.installation_id,
                &request.grant_id,
                &request.path,
            )
            .map_err(folder_grant_error)?;
        Ok(json!({ "removed": true }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyParams {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FolderListDir {
    grant_id: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    cursor: Option<usize>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FolderPathOp {
    grant_id: String,
    path: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct FolderWriteFile {
    grant_id: String,
    path: String,
    contents_base64: String,
}

fn validate_folder_grant_id(grant_id: &str) -> Result<(), RemoteError> {
    if grant_id.is_empty()
        || grant_id.len() > MAX_FOLDER_GRANT_ID_BYTES
        || grant_id.chars().any(char::is_control)
        || grant_id.contains(['/', '\\'])
    {
        return Err(error("INVALID_ARGUMENT", false));
    }
    Ok(())
}

/// Maps `FolderGrantError` to a path-safe `RemoteError` without leaking raw host paths.
fn folder_grant_error(err: FolderGrantError) -> RemoteError {
    let code = err.code().to_string();
    let (message, retryable) = match err {
        FolderGrantError::GrantNotFound => ("Folder grant does not exist".to_string(), false),
        FolderGrantError::GrantRevoked => ("Folder grant has been revoked".to_string(), false),
        FolderGrantError::GrantIdentityMismatch => (
            "Granted folder moved, disappeared, or was replaced; request folder access again"
                .to_string(),
            false,
        ),
        FolderGrantError::InvalidPath(_) => (
            "Path must be a safe relative path inside the granted folder".to_string(),
            false,
        ),
        FolderGrantError::ReadOnlyGrant => (
            "Folder grant is read-only; request read-write access to modify files".to_string(),
            false,
        ),
        FolderGrantError::QuotaExceeded(_) => (
            "Folder grant quota or size limit exceeded".to_string(),
            false,
        ),
        FolderGrantError::UnsafeEntry(_) => (
            "Refused unsafe filesystem entry (symlink, hard link, or special file)".to_string(),
            false,
        ),
        FolderGrantError::FileNotFound => (
            "Requested file or directory does not exist".to_string(),
            false,
        ),
        FolderGrantError::Conflict { .. } => (
            "Target file changed concurrently on host; retry against the latest contents"
                .to_string(),
            true,
        ),
        FolderGrantError::PublishedRecoveryPreserved { .. } => (
            "Target changed concurrently during publication; host copy was preserved".to_string(),
            false,
        ),
        FolderGrantError::UnsupportedAtomicCas(_) => (
            "Filesystem does not support atomic compare-and-swap publication".to_string(),
            false,
        ),
        FolderGrantError::PublishedSyncUncertain(_) => (
            "Folder write may have published, but durability sync failed".to_string(),
            false,
        ),
        FolderGrantError::InvalidGrant(_) => ("Invalid folder grant request".to_string(), false),
        FolderGrantError::Database(_) => ("Folder grant storage unavailable".to_string(), true),
        FolderGrantError::Io(_) => ("Folder operation I/O error".to_string(), false),
    };
    RemoteError {
        code,
        message,
        retryable: Some(retryable),
    }
}

#[derive(Clone)]
pub(crate) struct AppFileGrantBroker {
    store: DurableKernelStateStore,
    owner: String,
    catalog: Arc<EventCatalog>,
    admission: Arc<Semaphore>,
    data: PrivateData,
    user_selected: bool,
    #[cfg(test)]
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
    pub(crate) fn new(
        store: DurableKernelStateStore,
        owner: String,
        catalog: Arc<EventCatalog>,
        admission: Arc<Semaphore>,
        data: PrivateData,
        package: &impl VerifiedApp,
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
            #[cfg(test)]
            publication_fault: None,
        }
    }

    pub(crate) async fn dispatch(&self, request: BrokerRequest) -> Result<Value, RemoteError> {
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
                "files.export" => service.export(request.params),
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
        #[cfg(test)]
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
    fn export(&self, params: Value) -> Result<Value, RemoteError> {
        let request: Export =
            serde_json::from_value(params).map_err(|_| error("INVALID_ARGUMENT", false))?;
        let name = request
            .path
            .rsplit('/')
            .next()
            .unwrap_or_default()
            .to_owned();
        // The name is shown in the owner's trusted prompt and suggested as
        // the saved file's name: nothing may reorder or hide what it reads.
        if !displayable(&name) {
            return Err(error("INVALID_ARGUMENT", false));
        }
        let contents = self
            .data
            .read_file(&request.path, MAX_FILE_BYTES)
            .map_err(|_| error("INVALID_ARGUMENT", false))?;
        let export = FileExport {
            operation_id: format!("file-export-{:032x}", rand::random::<u128>()),
            owner: self.owner.clone(),
            installation: self.installation().to_owned(),
            generation: self.catalog.generation(),
            name,
            size: contents.len() as u64,
            state: "pending".into(),
            expires_ms: crate::session::unix_epoch_ms() + OFFER_MS,
        };
        match self
            .store
            .app_file_export(FileExportCommand::Create { export, contents })
            .map_err(|code| error(code, code == "STORAGE_UNAVAILABLE"))?
        {
            FileExportReply::Export(export) => Ok(json!({"operationId": export.operation_id})),
            _ => Err(error("STORAGE_UNAVAILABLE", true)),
        }
    }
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

#[cfg(test)]
impl AppFileGrantBroker {
    pub(crate) fn fixture_with_publication_fault(
        mut self,
        fault: Arc<crate::durable_state::app_files::TestPublicationFault>,
    ) -> Self {
        self.publication_fault = Some(fault);
        self
    }

    pub(super) fn fixture(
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
            #[cfg(test)]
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
}
