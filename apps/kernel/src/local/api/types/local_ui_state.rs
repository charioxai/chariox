// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

/// Local 1042 (row 1439): maximum number of Desks stored in machine-local UI continuity state.
pub const LOCAL_UI_STATE_MAX_DESKS: usize = 24;
/// Local 1042 (row 1439): maximum number of unsent prompt drafts stored per owner on this kernel.
pub const LOCAL_UI_STATE_MAX_DRAFTS: usize = 16;
/// Local 1042 (row 1439): maximum UTF-8 text length of one stored prompt draft.
pub const LOCAL_UI_STATE_MAX_TEXT_BYTES: usize = 64 * 1024;
/// Local 1042 (row 1439): maximum decoded attachment bytes in one stored prompt draft (matches the
/// browser storage 2 MiB draft attachment limit).
pub const LOCAL_UI_STATE_MAX_ATTACHMENT_BYTES: usize = 2 * 1024 * 1024;
/// Local 1042 (row 1439): maximum serialized JSON size of the whole machine-local UI state payload.
pub const LOCAL_UI_STATE_MAX_TOTAL_BYTES: usize = 3 * 1024 * 1024;

/// Local 1042 (row 1439): ordered Desk entry preserved across origin switches on this kernel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalUiDesk {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Local 1042 (row 1439): one unsent prompt attachment preserved across origin switches.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalUiPromptAttachment {
    pub url: String,
    pub mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contents_base64: Option<String>,
}

impl std::fmt::Debug for LocalUiPromptAttachment {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LocalUiPromptAttachment")
            .field("mime", &self.mime)
            .field("has_filename", &self.filename.is_some())
            .field(
                "encoded_bytes",
                &self.contents_base64.as_ref().map(String::len).unwrap_or(0),
            )
            .finish()
    }
}

/// Local 1042 (row 1439): one unsent composer draft scoped to a target on this kernel.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalUiPromptDraft {
    pub draft_id: String,
    pub text: String,
    #[serde(default)]
    pub attachments: Vec<LocalUiPromptAttachment>,
}

impl std::fmt::Debug for LocalUiPromptDraft {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LocalUiPromptDraft")
            .field("draft_id", &self.draft_id)
            .field("text_bytes", &self.text.len())
            .field("attachments", &self.attachments.len())
            .finish()
    }
}

/// Local 1042 (row 1439): machine-local owner UI continuity state (selected Desk, Desk order, and
/// unsent composer drafts scoped strictly to this kernel). Private to the kernel's authenticated
/// owner and never replicated in `person_doc` or exposed to agents.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalUiStatePayload {
    pub desks: Vec<LocalUiDesk>,
    pub active_desk_id: String,
    #[serde(default)]
    pub drafts: Vec<LocalUiPromptDraft>,
}

impl std::fmt::Debug for LocalUiStatePayload {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LocalUiStatePayload")
            .field("desks", &self.desks.len())
            .field("active_desk_id", &self.active_desk_id)
            .field("drafts", &self.drafts.len())
            .finish()
    }
}

/// Local 1042 (row 1439): reads this kernel's machine-local owner UI continuity state.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadLocalUiStateRequest {}

/// Local 1042 (row 1439): atomically replaces this kernel's machine-local owner UI continuity
/// state when `expected_revision` matches the kernel's stored revision.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveLocalUiStateRequest {
    pub expected_revision: u64,
    pub state: LocalUiStatePayload,
}

impl std::fmt::Debug for SaveLocalUiStateRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SaveLocalUiStateRequest")
            .field("expected_revision", &self.expected_revision)
            .field("desks", &self.state.desks.len())
            .field("active_desk_id", &self.state.active_desk_id)
            .field("drafts", &self.state.drafts.len())
            .finish()
    }
}
