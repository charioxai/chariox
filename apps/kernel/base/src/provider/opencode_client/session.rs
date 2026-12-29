// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! OpenCode session endpoint operations and snapshots.

use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::Value;

use crate::error::DaemonError;

use super::{OpenCodeClient, OpenCodeMessage};

/// Runtime reconciliation only needs a recent window; never fetch an unbounded transcript.
pub const RECENT_MESSAGE_LIMIT: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodeSessionSnapshot {
    pub status: OpenCodeSessionStatus,
    pub messages: Vec<OpenCodeMessage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OpenCodeSessionStatus {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, deserialize_with = "deserialize_status_message")]
    pub message: Option<String>,
    #[serde(default)]
    pub attempt: Option<u64>,
    #[serde(default)]
    pub next: Option<u64>,
    /// What OpenCode offers the person for this retry, when it names one.
    #[serde(default)]
    pub action: Option<OpenCodeStatusAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct OpenCodeStatusAction {
    #[serde(default)]
    pub reason: Option<String>,
}

/// `action.reason` OpenCode reports when its free service answered HTTP 429
/// `FreeUsageLimitError`: it then retries for hours and ends nothing itself.
const FREE_TIER_LIMIT_REASON: &str = "free_tier_limit";

impl OpenCodeSessionStatus {
    /// The free model refused the turn for the free-usage limit; waiting in
    /// OpenCode's own retry loop cannot succeed.
    pub fn is_free_tier_limit(&self) -> bool {
        self.kind == "retry"
            && self
                .action
                .as_ref()
                .and_then(|action| action.reason.as_deref())
                == Some(FREE_TIER_LIMIT_REASON)
    }
}

impl From<&str> for OpenCodeSessionStatus {
    fn from(kind: &str) -> Self {
        Self {
            kind: kind.to_string(),
            message: None,
            attempt: None,
            next: None,
            action: None,
        }
    }
}

fn deserialize_status_message<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.map(|message| {
        message
            .chars()
            .filter(|character| !character.is_control())
            .take(500)
            .collect()
    }))
}

impl OpenCodeClient {
    pub fn create_session(&self, permission: Option<Value>) -> Result<String, DaemonError> {
        self.v2_create_session(permission.as_ref())
    }

    pub fn create_session_with_retry(
        &self,
        permission: Option<Value>,
        timeout: Duration,
        retry_interval: Duration,
    ) -> Result<String, DaemonError> {
        let deadline = Instant::now() + timeout;
        let mut last_error = None;

        loop {
            match self.create_session(permission.clone()) {
                Ok(session_id) => return Ok(session_id),
                Err(error) if Instant::now() < deadline => {
                    last_error = Some(error);
                    std::thread::sleep(retry_interval);
                }
                Err(error) => return Err(last_error.unwrap_or(error)),
            }
        }
    }

    pub fn abort_session(&self, session_id: &str) -> Result<(), DaemonError> {
        self.v2_abort_session(session_id)
    }

    pub fn update_session_permissions(
        &self,
        session_id: &str,
        permission: Value,
    ) -> Result<(), DaemonError> {
        self.v2_update_permissions(session_id, &permission)
    }

    pub fn reply_permission(
        &self,
        session_id: &str,
        permission_id: &str,
        response: &str,
    ) -> Result<(), DaemonError> {
        self.v2_reply_permission(session_id, permission_id, response)
    }

    pub fn list_questions(
        &self,
        session_id: &str,
    ) -> Result<Vec<super::OpenCodeQuestionRequest>, DaemonError> {
        self.v2_list_questions(session_id)
    }

    pub fn reply_question(
        &self,
        session_id: &str,
        form_id: &str,
        answer: &serde_json::Map<String, Value>,
    ) -> Result<(), DaemonError> {
        self.v2_reply_question(session_id, form_id, answer)
    }

    pub fn reject_question(&self, session_id: &str, form_id: &str) -> Result<(), DaemonError> {
        self.v2_reject_question(session_id, form_id)
    }

    pub fn snapshot(&self, session_id: &str) -> Result<OpenCodeSessionSnapshot, DaemonError> {
        let status = self.session_status(session_id)?;
        let messages = self.recent_messages(session_id)?;

        Ok(OpenCodeSessionSnapshot { status, messages })
    }

    pub fn session_status(&self, session_id: &str) -> Result<OpenCodeSessionStatus, DaemonError> {
        self.v2_session_status(session_id)
    }

    pub fn recent_messages(&self, session_id: &str) -> Result<Vec<OpenCodeMessage>, DaemonError> {
        self.v2_recent_messages(session_id)
    }
}
