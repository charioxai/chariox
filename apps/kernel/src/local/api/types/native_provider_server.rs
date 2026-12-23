// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

/// What a provider's own terminal window asks of the server that runs its agent now. The kernel
/// that runs the server finds the agent's run, which a restart replaces, and adds the server's
/// password; no message carries it. Only who acts for the agent's owner
/// may send it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativeProviderServerRequest {
    pub session_id: String,
    pub agent_id: String,
    pub operation: NativeServerOperation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum NativeServerOperation {
    /// One request to the server. What belongs to the kernel (prompts, stops, the model, the
    /// agent, permission answers) is refused.
    Request {
        method: String,
        /// The path with its query, below `/api/`.
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        body: Option<serde_json::Value>,
    },
    /// Starts reading the server's events from now on.
    OpenEvents,
    /// The events after the first `after` ones; waits up to `wait_ms` for one.
    ReadEvents {
        stream_id: String,
        after: u64,
        wait_ms: u64,
    },
    CloseEvents {
        stream_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum NativeServerResult {
    /// The server's own answer, a refusal of its own included.
    Response {
        status: u16,
        body: String,
    },
    EventsOpened {
        stream_id: String,
    },
    /// `next` is the `after` of the next read. Once `ended`, open a new stream and read the
    /// conversation again: events may be missing in between.
    Events {
        events: Vec<String>,
        next: u64,
        ended: bool,
    },
    EventsClosed,
}

impl NativeServerOperation {
    /// Reading events and closing a stream may simply run again; so may a request that only reads.
    pub(crate) fn is_repeatable(&self) -> bool {
        match self {
            Self::Request { method, .. } => method == "GET",
            Self::OpenEvents | Self::ReadEvents { .. } | Self::CloseEvents { .. } => true,
        }
    }

    /// How long the kernel that runs the server may take on purpose.
    pub(crate) fn wait_ms(&self) -> u64 {
        match self {
            Self::Request { .. } => {
                crate::provider::OPENCODE_WINDOW_REQUEST_LIMIT.as_millis() as u64
            }
            Self::ReadEvents { wait_ms, .. } => *wait_ms,
            Self::OpenEvents | Self::CloseEvents { .. } => 0,
        }
    }
}
