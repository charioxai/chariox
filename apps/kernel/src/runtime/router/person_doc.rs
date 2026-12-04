//! `SyncPersonDoc`: a client carries the person document between the kernels
//! it is linked to (docs/PROTOCOL.md, "The person document"). A kernel holds
//! only its owner's document; it keeps no state about clients.
use serde_json::Value;

use crate::error::DaemonError;
use crate::local::{LocalDaemonResponse, SyncPersonDocRequest};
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
    pub(super) fn sync_person_doc(
        &self,
        command: &KernelCommand,
        request: SyncPersonDocRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        if command_caller_user_id(command) != self.config_projection.local_owner_user_id() {
            return Err(not_owner());
        }
        let entries = checked_entries(&request.entries)?;
        let merged = self
            .runtime_state
            .merge_person_doc(request.after, entries, None)?;
        Ok(LocalDaemonResponse::PersonDocSynced {
            entries: merged.unseen.iter().map(Entry::to_json).collect(),
            sequence: merged.sequence,
        })
    }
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
