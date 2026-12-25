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
