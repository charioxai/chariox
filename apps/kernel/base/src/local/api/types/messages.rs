// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Cellular SMS messaging protocol types (row 1039): threads, messages, incoming-text rules,
//! and owner/agent parity requests over `LocalDaemonRequest::Messages`.
//!
//! Message bodies, phone numbers, and contact names are private to the person: custom `Debug`
//! implementations redact them so kernel logs and traces never leak SMS contents.
use super::*;
use std::fmt;

pub const MESSAGES_THREADS_LIMIT_DEFAULT: u32 = 50;
pub const MESSAGES_THREADS_LIMIT_MAX: u32 = 200;
pub const MESSAGES_THREAD_MESSAGES_LIMIT_DEFAULT: u32 = 100;
pub const MESSAGES_THREAD_MESSAGES_LIMIT_MAX: u32 = 500;
pub const SMS_MAX_BODY_CHARS: usize = 1600;
pub const SMS_RULE_INSTRUCTION_MAX_CHARS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmsDirection {
    Inbound,
    Outbound,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmsDeliveryState {
    Sending,
    Uncertain,
    Sent,
    Failed,
    Received,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmsSenderKind {
    Person,
    Agent,
    Peer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmsAutoReplyMode {
    #[default]
    Off,
    AskMe,
    AutoReply,
}

#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmsRule {
    #[serde(default)]
    pub mode: SmsAutoReplyMode,
    #[serde(default)]
    pub instruction: String,
}

impl fmt::Debug for SmsRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmsRule")
            .field("mode", &self.mode)
            .field("instruction_len", &self.instruction.len())
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmsContactRule {
    pub peer: String,
    #[serde(default)]
    pub mode: SmsAutoReplyMode,
    #[serde(default)]
    pub instruction: String,
}

impl fmt::Debug for SmsContactRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmsContactRule")
            .field("peer", &"<redacted>")
            .field("mode", &self.mode)
            .field("instruction_len", &self.instruction.len())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessagesAgentRef {
    pub session_id: String,
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessagesRules {
    #[serde(default)]
    pub default_rule: SmsRule,
    #[serde(default)]
    pub contact_rules: Vec<SmsContactRule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_agent: Option<MessagesAgentRef>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmsMessageRecord {
    pub message_id: String,
    pub seq: u64,
    pub thread_id: String,
    pub peer: String,
    pub direction: SmsDirection,
    pub state: SmsDeliveryState,
    pub body: String,
    /// 0 when the modem does not know when the text came.
    pub timestamp_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_at_ms: Option<u64>,
    pub sent_by: SmsSenderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    /// Why `body` is empty: a text that was read or sent opens only with the person's Vault.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_locked: Option<super::CallTextLock>,
}

impl fmt::Debug for SmsMessageRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmsMessageRecord")
            .field("message_id", &self.message_id)
            .field("seq", &self.seq)
            .field("thread_id", &self.thread_id)
            .field("peer", &"<redacted>")
            .field("direction", &self.direction)
            .field("state", &self.state)
            .field("body_len", &self.body.len())
            .field("timestamp_ms", &self.timestamp_ms)
            .field("sent_by", &self.sent_by)
            .field("error_code", &self.error_code)
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmsThreadSummary {
    pub thread_id: String,
    pub peer: String,
    pub can_reply: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_name: Option<String>,
    pub last_message_preview: String,
    pub last_message_direction: SmsDirection,
    /// 0 when the modem knows no time for any text of the thread.
    pub last_message_at_ms: u64,
    pub unread_count: u32,
    /// Why `last_message_preview` is empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_locked: Option<super::CallTextLock>,
}

impl fmt::Debug for SmsThreadSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SmsThreadSummary")
            .field("thread_id", &self.thread_id)
            .field("peer", &"<redacted>")
            .field("can_reply", &self.can_reply)
            .field("has_contact_name", &self.contact_name.is_some())
            .field("preview_len", &self.last_message_preview.len())
            .field("last_message_direction", &self.last_message_direction)
            .field("last_message_at_ms", &self.last_message_at_ms)
            .field("unread_count", &self.unread_count)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessagesStatus {
    pub sms_capable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modem_name: Option<String>,
    pub unread_count: u32,
    pub threads_revision: u64,
    pub rules: MessagesRules,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum MessagesCommand {
    Status,
    ListThreads {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_ms: Option<u64>,
    },
    GetThread {
        thread_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_seq: Option<u64>,
    },
    Send {
        to: String,
        body: String,
    },
    MarkRead {
        thread_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        up_to_seq: Option<u64>,
    },
    DeleteMessage {
        message_id: String,
    },
    DeleteThread {
        thread_id: String,
    },
    GetRules,
    SetRules {
        rules: MessagesRules,
    },
    ProposeAgentReply {
        thread_id: String,
        body: String,
    },
}

impl MessagesCommand {
    pub fn is_read(&self) -> bool {
        matches!(
            self,
            Self::Status | Self::ListThreads { .. } | Self::GetThread { .. } | Self::GetRules
        )
    }
}

impl fmt::Debug for MessagesCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Status => f.write_str("MessagesCommand::Status"),
            Self::ListThreads { limit, before_ms } => f
                .debug_struct("MessagesCommand::ListThreads")
                .field("limit", limit)
                .field("before_ms", before_ms)
                .finish(),
            Self::GetThread {
                thread_id,
                limit,
                before_seq,
            } => f
                .debug_struct("MessagesCommand::GetThread")
                .field("thread_id", thread_id)
                .field("limit", limit)
                .field("before_seq", before_seq)
                .finish(),
            Self::Send { body, .. } => f
                .debug_struct("MessagesCommand::Send")
                .field("to", &"<redacted>")
                .field("body_len", &body.len())
                .finish(),
            Self::MarkRead {
                thread_id,
                up_to_seq,
            } => f
                .debug_struct("MessagesCommand::MarkRead")
                .field("thread_id", thread_id)
                .field("up_to_seq", up_to_seq)
                .finish(),
            Self::DeleteMessage { message_id } => f
                .debug_struct("MessagesCommand::DeleteMessage")
                .field("message_id", message_id)
                .finish(),
            Self::DeleteThread { thread_id } => f
                .debug_struct("MessagesCommand::DeleteThread")
                .field("thread_id", thread_id)
                .finish(),
            Self::GetRules => f.write_str("MessagesCommand::GetRules"),
            Self::SetRules { rules } => f
                .debug_struct("MessagesCommand::SetRules")
                .field("rules", rules)
                .finish(),
            Self::ProposeAgentReply { thread_id, body } => f
                .debug_struct("MessagesCommand::ProposeAgentReply")
                .field("thread_id", thread_id)
                .field("body_len", &body.len())
                .finish(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessagesRequest {
    pub command: MessagesCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MessagesResult {
    Status {
        status: MessagesStatus,
    },
    Threads {
        threads: Vec<SmsThreadSummary>,
        unread_count: u32,
    },
    Thread {
        thread: SmsThreadSummary,
        messages: Vec<SmsMessageRecord>,
    },
    Sent {
        message: SmsMessageRecord,
        thread: SmsThreadSummary,
    },
    MarkedRead {
        thread_id: String,
        unread_count: u32,
    },
    Deleted {
        id: String,
        unread_count: u32,
    },
    Rules {
        rules: MessagesRules,
    },
    ApprovalRequested {
        card_id: String,
        thread_id: String,
    },
}
