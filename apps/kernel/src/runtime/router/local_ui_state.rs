// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Machine-local owner UI continuity state (row 1439): `ReadLocalUiState` and
//! `SaveLocalUiState`.
//!
//! Strictly owner-scoped on this kernel: derives the storage scope from this kernel's own
//! authenticated owner and active pairing, never from request fields, and refuses collaborators,
//! guests, agents, and cross-machine draft targets.

use std::collections::BTreeSet;

use crate::durable_state::local_ui_state::LocalUiStateSaveError;
use crate::error::DaemonError;
use crate::local::{
    LocalDaemonResponse, LocalUiStatePayload, SaveLocalUiStateRequest,
    LOCAL_UI_STATE_MAX_ATTACHMENT_BYTES, LOCAL_UI_STATE_MAX_DESKS, LOCAL_UI_STATE_MAX_DRAFTS,
    LOCAL_UI_STATE_MAX_TEXT_BYTES, LOCAL_UI_STATE_MAX_TOTAL_BYTES,
};
use crate::runtime::command::{
    command_caller_user_id, KernelCallerKind, KernelCommand, KernelCommandSource,
};

use super::person_doc::not_owner;
use super::CommandRouter;

pub(crate) const LOCAL_UI_STATE_CONFLICT: &str = "local_ui_state_conflict";
pub(crate) const LOCAL_UI_STATE_INVALID: &str = "local_ui_state_invalid";

const MAX_ID_BYTES: usize = 128;
const MAX_NAME_BYTES: usize = 128;
const MAX_DRAFT_ID_BYTES: usize = 512;

impl CommandRouter {
    fn authorize_local_ui_state_scope(
        &self,
        command: &KernelCommand,
    ) -> Result<(String, String), DaemonError> {
        if !matches!(
            command.caller.caller_kind,
            KernelCallerKind::LocalClient | KernelCallerKind::RemoteClient
        ) {
            return Err(not_owner());
        }
        let local_owner = self.config_projection.local_owner_user_id();
        if command_caller_user_id(command) != local_owner {
            return Err(not_owner());
        }
        if command.source == KernelCommandSource::RelayClient
            && !self.relay_caller_acts_for_owner(&command.caller)
        {
            return Err(not_owner());
        }
        let config = self.config_projection.snapshot();
        let scope = if let Some(profile) =
            crate::runtime::cloud_relay_control::active_cloud_profile(&config)
        {
            format!(
                "paired:{}:{}:{}",
                profile.realm_id, profile.account_id, profile.user_id
            )
        } else {
            format!("unpaired:{local_owner}")
        };
        Ok((scope, config.daemon_id))
    }

    pub(super) fn read_local_ui_state(
        &self,
        command: &KernelCommand,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let (owner_scope, _) = self.authorize_local_ui_state_scope(command)?;
        let snapshot = self
            .runtime_state
            .durable_state_store()
            .read_local_ui_state(&owner_scope)?;
        Ok(LocalDaemonResponse::LocalUiStateSnapshot {
            revision: snapshot.revision,
            state: snapshot.state,
        })
    }

    pub(super) fn save_local_ui_state(
        &self,
        command: &KernelCommand,
        request: SaveLocalUiStateRequest,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        let (owner_scope, daemon_id) = self.authorize_local_ui_state_scope(command)?;
        validate_payload(&request.state, &daemon_id)?;
        let payload_json = serde_json::to_string(&request.state)
            .map_err(|error| invalid(format!("failed to encode local UI state: {error}")))?;
        if payload_json.len() > LOCAL_UI_STATE_MAX_TOTAL_BYTES {
            return Err(invalid(format!(
                "local UI state exceeds maximum size of {LOCAL_UI_STATE_MAX_TOTAL_BYTES} bytes"
            )));
        }
        let revision = self
            .runtime_state
            .durable_state_store()
            .save_local_ui_state(
                &owner_scope,
                request.expected_revision,
                payload_json,
                crate::session::unix_epoch_ms(),
            )
            .map_err(|error| match error {
                LocalUiStateSaveError::Conflict { current_revision } => {
                    DaemonError::MachineRequest {
                        code: LOCAL_UI_STATE_CONFLICT.into(),
                        message: format!(
                            "local UI state changed (current revision {current_revision}); read the latest state and retry"
                        ),
                    }
                }
                LocalUiStateSaveError::Storage(message) => DaemonError::LocalTransport {
                    operation: "durable_state.local_ui_state",
                    message,
                },
            })?;
        Ok(LocalDaemonResponse::LocalUiStateSaved { revision })
    }
}

fn invalid(message: impl Into<String>) -> DaemonError {
    DaemonError::MachineRequest {
        code: LOCAL_UI_STATE_INVALID.into(),
        message: message.into(),
    }
}

fn validate_payload(state: &LocalUiStatePayload, daemon_id: &str) -> Result<(), DaemonError> {
    if state.desks.is_empty() || state.desks.len() > LOCAL_UI_STATE_MAX_DESKS {
        return Err(invalid(format!(
            "desks must contain between 1 and {LOCAL_UI_STATE_MAX_DESKS} entries"
        )));
    }
    let mut seen_desks = BTreeSet::new();
    for desk in &state.desks {
        if desk.id.trim().is_empty() || desk.id.len() > MAX_ID_BYTES {
            return Err(invalid("desk id must be non-empty and bounded"));
        }
        if !seen_desks.insert(desk.id.as_str()) {
            return Err(invalid("duplicate desk id in local UI state"));
        }
        if let Some(name) = &desk.name {
            if name.len() > MAX_NAME_BYTES {
                return Err(invalid("desk name exceeds length limit"));
            }
        }
    }
    if !seen_desks.contains(state.active_desk_id.as_str()) {
        return Err(invalid("active_desk_id must reference one of desks"));
    }
    if state.drafts.len() > LOCAL_UI_STATE_MAX_DRAFTS {
        return Err(invalid(format!(
            "drafts must contain at most {LOCAL_UI_STATE_MAX_DRAFTS} entries"
        )));
    }
    let mut seen_drafts = BTreeSet::new();
    for draft in &state.drafts {
        if draft.draft_id.trim().is_empty() || draft.draft_id.len() > MAX_DRAFT_ID_BYTES {
            return Err(invalid("draft_id must be non-empty and bounded"));
        }
        if !seen_drafts.insert(draft.draft_id.as_str()) {
            return Err(invalid("duplicate draft_id in local UI state"));
        }
        if !draft_id_belongs_to_kernel(&draft.draft_id, daemon_id) {
            return Err(invalid(
                "draft_id must belong to this kernel and cannot reference another machine",
            ));
        }
        if draft.text.len() > LOCAL_UI_STATE_MAX_TEXT_BYTES {
            return Err(invalid(format!(
                "draft text exceeds {LOCAL_UI_STATE_MAX_TEXT_BYTES} bytes"
            )));
        }
        if draft.text.is_empty() && draft.attachments.is_empty() {
            return Err(invalid(
                "empty drafts must be omitted from local UI state instead of stored",
            ));
        }
        let mut total_attachment_bytes: usize = 0;
        for attachment in &draft.attachments {
            if attachment.url.trim().is_empty() || attachment.mime.trim().is_empty() {
                return Err(invalid("draft attachment requires non-empty url and mime"));
            }
            if let Some(encoded) = &attachment.contents_base64 {
                let decoded_estimate = encoded.len().saturating_mul(3).div_ceil(4);
                total_attachment_bytes = total_attachment_bytes.saturating_add(decoded_estimate);
            }
        }
        if total_attachment_bytes > LOCAL_UI_STATE_MAX_ATTACHMENT_BYTES {
            return Err(invalid(format!(
                "draft attachments exceed {LOCAL_UI_STATE_MAX_ATTACHMENT_BYTES} bytes"
            )));
        }
    }
    Ok(())
}

/// Checks whether a serialized `promptDraftId` belongs strictly to `daemon_id`.
///
/// Matches the browser composer formats:
/// - `[kernelId, sessionId, "agent", agentId]`
/// - `[kernelId, sessionId, "node", workflowId, nodeId]`
/// - `[kernelId, "newRoom"]`
/// - `[null, "newRoom"]` (unassigned new-room draft bound to this kernel)
/// - `["assistant", "initial"]` (initial home-screen assistant draft bound to this kernel)
/// - `["assistant", "<kernelId>/<assistantId>"]`
pub(crate) fn draft_id_belongs_to_kernel(draft_id: &str, daemon_id: &str) -> bool {
    let Ok(serde_json::Value::Array(parts)) = serde_json::from_str::<serde_json::Value>(draft_id)
    else {
        return false;
    };
    if parts.len() < 2 {
        return false;
    }
    match &parts[0] {
        serde_json::Value::String(first) if first == "assistant" => parts
            .get(1)
            .and_then(serde_json::Value::as_str)
            .is_some_and(|key| {
                (parts.len() == 2 && key == "initial")
                    || key.split_once('/').is_some_and(|(kernel, assistant)| {
                        kernel == daemon_id && !assistant.is_empty()
                    })
            }),
        serde_json::Value::String(kernel) => kernel == daemon_id,
        serde_json::Value::Null => parts.len() == 2 && parts[1].as_str() == Some("newRoom"),
        _ => false,
    }
}
