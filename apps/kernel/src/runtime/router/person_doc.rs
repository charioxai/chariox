//! `SyncPersonDoc`: a client carries the person document between the kernels
//! it is linked to (docs/PROTOCOL.md, "The person document"). A kernel holds
//! only its owner's document; it keeps no state about clients.
//! `ReadPersonAsset` and `WritePersonAsset` carry the files its asset
//! references name ("Person assets").
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::Value;

use crate::error::DaemonError;
use crate::local::{
    LocalDaemonResponse, ReadPersonAssetRequest, SyncPersonDocRequest, WritePersonAssetRequest,
    PERSON_ASSET_CHUNK_BYTES,
};
use crate::person_doc::Entry;
use crate::runtime::command::{command_caller_user_id, KernelCommand};

use super::CommandRouter;

pub(crate) const NOT_OWNER: &str = "not_owner";
const ENTRY_REFUSED: &str = "person_doc_entry_refused";

/// A client syncing with every kernel it is linked to stops syncing with one that answers this.
pub(crate) fn not_owner() -> DaemonError {
    DaemonError::MachineRequest {
        code: NOT_OWNER.into(),
        message: "this kernel holds only its owner's person document; stop syncing with it".into(),
    }
}

impl CommandRouter {
    pub(super) fn check_person_doc_owner(
        &self,
        command: &KernelCommand,
    ) -> Result<(), DaemonError> {
        if command_caller_user_id(command) != self.config_projection.local_owner_user_id()
            || !self
                .runtime_state
                .owner_consent(command)
                .carries_owners_consent()
        {
            return Err(not_owner());
        }
        Ok(())
    }

    /// Read-only fast path for `kernel_resource_feed`'s `person_doc` watch,
    /// which only observes the current sequence and preview after running the
    /// same authorization checks as `SyncPersonDoc`.
    pub(super) fn person_doc_feed_sequence(
        &self,
        command: &KernelCommand,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.check_person_doc_owner(command)?;
        let sequence = self
            .runtime_state
            .durable_state_store()
            .person_doc_sequence()?;
        Ok(LocalDaemonResponse::PersonDocSynced {
            entries: Vec::new(),
            sequence,
            missing: Vec::new(),
        })
    }

    pub(super) fn sync_person_doc(
        &self,
        command: &KernelCommand,
        request: SyncPersonDocRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.check_person_doc_owner(command)?;
        let entries = checked_entries(&request.entries)?;
        let merged = self
            .runtime_state
            .merge_person_doc(request.after, entries, None)?;
        Ok(LocalDaemonResponse::PersonDocSynced {
            entries: merged.unseen.iter().map(Entry::to_json).collect(),
            sequence: merged.sequence,
            missing: self
                .runtime_state
                .person_assets()
                .missing(&merged.referenced),
        })
    }

    pub(super) async fn read_person_asset(
        &self,
        command: &KernelCommand,
        request: ReadPersonAssetRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.check_person_doc_owner(command)?;
        let assets = self.runtime_state.person_assets();
        let ReadPersonAssetRequest { sha256, offset } = request;
        let read = {
            let sha256 = sha256.clone();
            move || assets.read(&sha256, offset)
        };
        let chunk = file_task(tokio::task::spawn_blocking(read).await)?;
        Ok(LocalDaemonResponse::PersonAssetChunk {
            sha256,
            offset,
            data_base64: STANDARD.encode(&chunk.data),
            size: chunk.size,
            eof: chunk.eof,
        })
    }

    pub(super) async fn write_person_asset(
        &self,
        command: &KernelCommand,
        request: WritePersonAssetRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        self.check_person_doc_owner(command)?;
        // Base64 of one chunk is a third longer; anything longer cannot decode to a chunk.
        if request.data_base64.len() as u64 > PERSON_ASSET_CHUNK_BYTES.div_ceil(3) * 4 {
            return Err(DaemonError::MachineRequest {
                code: crate::person_assets::CHUNK_TOO_LARGE.into(),
                message: format!(
                    "Send at most {PERSON_ASSET_CHUNK_BYTES} bytes per chunk, base64-encoded in data_base64."
                ),
            });
        }
        let bytes =
            STANDARD
                .decode(&request.data_base64)
                .map_err(|_| DaemonError::MachineRequest {
                    code: crate::person_assets::INVALID.into(),
                    message: "data_base64 is the chunk's bytes in standard base64 with padding."
                        .into(),
                })?;
        let assets = self.runtime_state.person_assets();
        let WritePersonAssetRequest {
            sha256,
            size,
            offset,
            ..
        } = request;
        let write = {
            let sha256 = sha256.clone();
            move || assets.write(&sha256, size, offset, &bytes)
        };
        let written = file_task(tokio::task::spawn_blocking(write).await)?;
        Ok(LocalDaemonResponse::PersonAssetWritten {
            sha256,
            received: written.received,
            complete: written.complete,
        })
    }
}

/// Reading, hashing and writing files run off the request loop.
fn file_task<T>(
    outcome: Result<Result<T, DaemonError>, tokio::task::JoinError>,
) -> Result<T, DaemonError> {
    outcome.unwrap_or_else(|join| {
        Err(DaemonError::MachineRequest {
            code: "person_asset_store_failed".into(),
            message: format!("the person's file task failed ({join}); retry the request"),
        })
    })
}

/// Every entry passes the engine's check, or the request stores nothing and
/// names each refused entry by its path and refusal code.
fn checked_entries(input: &[Value]) -> Result<Vec<Entry>, DaemonError> {
    let mut entries = Vec::with_capacity(input.len());
    let mut refused = Vec::new();
    for (index, value) in input.iter().enumerate() {
        match Entry::parse(value) {
            Ok(entry) => entries.push(entry),
            Err(refusal) => {
                let path = value.get("path").and_then(Value::as_str).map_or_else(
                    || "no path".to_owned(),
                    |path| Value::from(path).to_string(),
                );
                refused.push(format!(
                    "entry {index} ({path}) refused ({}): {}",
                    refusal.code.as_str(),
                    refusal.reason
                ));
            }
        }
    }
    if refused.is_empty() {
        return Ok(entries);
    }
    Err(DaemonError::MachineRequest {
        code: ENTRY_REFUSED.into(),
        message: format!(
            "the person document stored none of this request's entries: {}. Fix or drop the refused entries and sync again",
            refused.join("; ")
        ),
    })
}
