//! OpenCode session endpoint operations and snapshots.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::DaemonError;

use super::{OpenCodeClient, OpenCodeMessage};

/// Runtime reconciliation only needs a recent window; never fetch an unbounded transcript.
pub(super) const RECENT_MESSAGE_LIMIT: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodeSessionSnapshot {
    pub status: OpenCodeSessionStatus,
    pub messages: Vec<OpenCodeMessage>,
}

#[derive(Debug, Deserialize)]
struct OpenCodeSessionCreated {
    id: String,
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
        if self.is_version_2() {
            return self.v2_create_session(permission.as_ref());
        }
        let mut body = json!({});
        if let Some(permission) = permission {
            body["permission"] = permission;
        }
        let created: OpenCodeSessionCreated =
            self.send_json_request("POST", "/session", Some(&body))?;
        Ok(created.id)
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
        if self.is_version_2() {
            return self.v2_abort_session(session_id);
        }
        self.send_json_request::<serde_json::Value>(
            "POST",
            &format!("/session/{session_id}/abort"),
            Some(&json!({})),
        )?;
        Ok(())
    }

    pub fn update_session_permissions(
        &self,
        session_id: &str,
        permission: Value,
    ) -> Result<(), DaemonError> {
        if self.is_version_2() {
            return self.v2_update_permissions(session_id, &permission);
        }
        let _: Value = self.send_json_request(
            "PATCH",
            &format!("/session/{session_id}"),
            Some(&json!({ "permission": permission })),
        )?;
        Ok(())
    }

    pub fn reply_permission(
        &self,
        session_id: &str,
        permission_id: &str,
        response: &str,
    ) -> Result<(), DaemonError> {
        if self.is_version_2() {
            return self.v2_reply_permission(session_id, permission_id, response);
        }
        let _: bool = self.send_json_request(
            "POST",
            &format!("/session/{session_id}/permissions/{permission_id}"),
            Some(&json!({ "response": response })),
        )?;
        Ok(())
    }

    pub fn snapshot(&self, session_id: &str) -> Result<OpenCodeSessionSnapshot, DaemonError> {
        let status = self.session_status(session_id)?;
        let messages = self.recent_messages(session_id)?;

        Ok(OpenCodeSessionSnapshot { status, messages })
    }

    pub fn session_status(&self, session_id: &str) -> Result<OpenCodeSessionStatus, DaemonError> {
        if self.is_version_2() {
            return self.v2_session_status(session_id);
        }
        let mut status_map: BTreeMap<String, OpenCodeSessionStatus> =
            self.send_json_request("GET", "/session/status", None)?;
        // OpenCode removes idle sessions from SessionStatus.list(), so omission means idle.
        Ok(status_map
            .remove(session_id)
            .unwrap_or_else(|| "idle".into()))
    }

    pub fn recent_messages(&self, session_id: &str) -> Result<Vec<OpenCodeMessage>, DaemonError> {
        if self.is_version_2() {
            return self.v2_recent_messages(session_id);
        }
        self.send_json_request(
            "GET",
            &format!("/session/{session_id}/message?limit={RECENT_MESSAGE_LIMIT}"),
            None,
        )
    }
}
