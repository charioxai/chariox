// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! What a conversation of OpenCode tells the kernel while it runs.

use super::{session::OpenCodeSessionStatus, OpenCodeMessageInfo, OpenCodePart};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenCodeEvent {
    MessageUpdated {
        info: OpenCodeMessageInfo,
    },
    MessagePartDelta {
        session_id: String,
        message_id: String,
        part_id: String,
        field: String,
        delta: String,
    },
    MessagePartUpdated {
        part: Box<OpenCodePart>,
    },
    SessionError {
        session_id: String,
        message: String,
    },
    SessionStatus {
        session_id: String,
        status: OpenCodeSessionStatus,
    },
    PermissionAsked {
        request: OpenCodePermissionRequest,
    },
    QuestionAsked {
        request: OpenCodeQuestionRequest,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenCodeQuestionFieldType {
    String,
    MultiSelect,
    Boolean,
    Number,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodeQuestionOption {
    pub value: String,
    pub label: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodeQuestionInfo {
    pub key: String,
    pub question: String,
    pub header: Option<String>,
    pub options: Vec<OpenCodeQuestionOption>,
    pub field_type: OpenCodeQuestionFieldType,
    pub multiple: bool,
    pub custom: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodeQuestionRequest {
    pub id: String,
    pub session_id: String,
    pub title: Option<String>,
    pub questions: Vec<OpenCodeQuestionInfo>,
    pub message_id: Option<String>,
    pub call_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodePermissionRequest {
    pub id: String,
    pub session_id: String,
    pub permission: String,
    pub tool: Option<String>,
    pub message_id: Option<String>,
    pub command: Option<String>,
    pub cwd: Option<String>,
    pub reason: Option<String>,
    pub patterns: Vec<String>,
    /// What "Allow for session" covers, when the kernel has to keep that promise itself.
    pub session_patterns: Vec<String>,
}
