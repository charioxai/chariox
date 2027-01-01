// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::error::DaemonError;

pub use handoff_brief::AgentHandoffBrief;
mod call_turns;
mod compaction_boundary;
pub use compaction_boundary::AgentCompactionOrigin;
mod handoff_brief;
pub mod leased_projection;
pub mod model_usage;
mod operational_archive;
mod operational_legacy_import;
mod operational_purge;
mod operational_query;
mod operational_retention;
mod operational_session;
mod operational_usage;
pub mod public_history;
mod range_cache;
mod remote_lease_context;
mod session_log;
pub mod usage_rates;

pub use operational_archive::HistoryArchiveOutboxItem;
pub use operational_purge::HistoryPurgeStats;
#[cfg(unix)]
pub use operational_session::PromptEnding;
pub use operational_session::{
    CharioxOwnedPrompt, ExternalImportHistoryEntry, ExternalImportHistoryIndex,
};
pub use session_log::{
    external_provider_observed_merge_key, external_provider_observed_merge_key_prefix,
    external_provider_observed_state_merge_key, parse_external_provider_observed_id,
    ExternalProviderObservedId, RuntimeNoticeKind, SessionHistoryEntry, SessionHistoryEntryKind,
    SessionHistoryEntrySource, SessionHistoryExternalObservation, SessionHistoryNoticeReason,
    SessionHistoryPromptAttachment, SessionHistoryStore,
    EXTERNAL_PROVIDER_ACTIVE_PROMPT_SETTLED_REASON, EXTERNAL_PROVIDER_ACTIVE_PROMPT_STARTED_REASON,
    EXTERNAL_PROVIDER_HISTORY_UPDATED_STATUS,
};

pub const STEERING_PROMPT_MERGE_KEY_PREFIX: &str = "steering-prompt:";
/// Where a provider's own turn resumes a prompt held for its background calls: the prompt's
/// answer reads this segment as well as the one after its own boundary.
pub const RESUMED_PROMPT_MERGE_KEY_PREFIX: &str = "resumed-prompt:";
pub const PROMPT_SETTLED_AT_MS_METADATA_KEY: &str = "prompt_settled_at_ms";
pub const PROMPT_SETTLEMENT_STATUS_METADATA_KEY: &str = "prompt_settlement_status";
pub const TURN_OUTCOME_METADATA_KEY: &str = "turn_outcome";
/// Settlements saved before the turn outcome kept a failure here, as `{ cause, retryable, message }`.
pub const PRE_OUTCOME_FAILURE_METADATA_KEY: &str = "prompt_failure";
const OPERATIONAL_HISTORY_WAL_CHECK_INTERVAL_BYTES: u64 = 1024 * 1024;
const OPERATIONAL_HISTORY_READ_CONNECTIONS: usize = 4;
const OPERATIONAL_HISTORY_WRITE_QUEUE_LIMIT: usize = 4096;
const OPERATIONAL_HISTORY_WRITE_BATCH_LIMIT: usize = 256;
/// How long a write that finds the file busy is started again. One attempt waits up to the
/// connection's 5 s, so its caller waits at most about 15 s.
const OPERATIONAL_HISTORY_BUSY_RETRY: Duration = Duration::from_secs(10);
/// Keeps an attempt that fails without waiting from turning into a busy loop.
const OPERATIONAL_HISTORY_BUSY_PAUSE: Duration = Duration::from_millis(20);

/// The prefix of the row a prompt's own start writes.
pub const STARTED_PROMPT_MERGE_KEY_PREFIX: &str = "prompt:";

pub fn steering_prompt_merge_key(prompt_id: &str) -> String {
    format!("{STEERING_PROMPT_MERGE_KEY_PREFIX}{prompt_id}")
}

pub fn resumed_prompt_merge_key(prompt_id: &str) -> String {
    format!("{RESUMED_PROMPT_MERGE_KEY_PREFIX}{prompt_id}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryEventKind {
    UserPrompt,
    ProviderOutput,
    ProviderReasoning,
    ProviderTool,
    ProviderError,
    ProviderStatus,
    ContextCompacted,
    Notice,
    SessionCreated,
    AgentCreated,
    AgentMoved,
    WorkflowStarted,
    WorkflowNodeStarted,
    WorkflowNodeCompleted,
    McpGranted,
    SkillGranted,
    RemoteMachineConnected,
    RemoteMachineDisconnected,
    ArtifactStored,
    GitCommitDetected,
    GitWorktreeChanged,
    GitWorktreeDirty,
    GitWorktreeClean,
    GitPushDetected,
    WorkspaceLiveSyncModeChanged,
    PromptInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryEventRole {
    User,
    Assistant,
    Tool,
    System,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryAttributionConfidence {
    Definite,
    Likely,
    Ambiguous,
    Unattributed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEventTurnContext {
    /// MP-08 / MP-11: trusted producer provenance, never accepted from JSON.
    #[doc(hidden)]
    #[serde(skip)]
    pub public_history_owner_user_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEvent {
    /// MP-08 / MP-11: trusted producer provenance, never accepted from JSON.
    #[doc(hidden)]
    #[serde(skip)]
    pub public_history_owner_user_id: Option<String>,
    pub event_id: String,
    pub sequence: u64,
    pub timestamp_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    pub kind: HistoryEventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<HistoryEventRole>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_ref: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub metadata: BTreeMap<String, serde_json::Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_agent_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_prompt_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_turn_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution_confidence: Option<HistoryAttributionConfidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caused_by_event_id: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HistoryEventQuery {
    pub session_id: Option<String>,
    pub agent_id: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub workflow_id: Option<String>,
    pub machine_id: Option<String>,
    pub repo_root: Option<String>,
    pub worktree_path: Option<String>,
    pub kind: Option<String>,
    pub text: Option<String>,
    pub after_sequence: Option<u64>,
    pub before_sequence: Option<u64>,
    pub limit: Option<usize>,
}

impl HistoryEvent {
    /// Takes `origin`'s turn, prompt, workflow and workspace attribution.
    fn keep_attribution_of(&mut self, origin: &HistoryEvent) {
        self.workspace_id.clone_from(&origin.workspace_id);
        self.agent_alias.clone_from(&origin.agent_alias);
        self.turn_id.clone_from(&origin.turn_id);
        self.prompt_id.clone_from(&origin.prompt_id);
        self.workflow_id.clone_from(&origin.workflow_id);
        self.workflow_run_id.clone_from(&origin.workflow_run_id);
        self.workflow_node_id.clone_from(&origin.workflow_node_id);
        self.machine_id.clone_from(&origin.machine_id);
        self.repo_root.clone_from(&origin.repo_root);
        self.worktree_path.clone_from(&origin.worktree_path);
        self.caused_by_event_id
            .clone_from(&origin.caused_by_event_id);
        for key in ["prompt_origin", "prompt_author", "source_attachment_id"] {
            match origin.metadata.get(key) {
                Some(value) => self.metadata.insert(key.to_string(), value.clone()),
                None => self.metadata.remove(key),
            };
        }
        self.candidate_agent_ids
            .clone_from(&origin.candidate_agent_ids);
        self.candidate_prompt_ids
            .clone_from(&origin.candidate_prompt_ids);
        self.candidate_turn_ids
            .clone_from(&origin.candidate_turn_ids);
        self.attribution_confidence = origin.attribution_confidence;
    }

    pub fn transcript(
        sequence: u64,
        entry: &SessionHistoryEntry,
        context: HistoryEventTurnContext,
    ) -> Self {
        let kind = HistoryEventKind::from(entry.kind);
        let role = HistoryEventRole::from_session_history_kind(entry.kind);
        let timestamp_ms = entry.timestamp_ms;
        let event_id = history_event_id(sequence, timestamp_ms);
        let mut metadata = BTreeMap::new();
        if let Some(merge_key) = entry.merge_key.clone() {
            metadata.insert(
                "merge_key".to_string(),
                serde_json::Value::String(merge_key),
            );
        }
        if let Some(source_attachment_id) = entry.source_attachment_id.clone() {
            metadata.insert(
                "source_attachment_id".to_string(),
                serde_json::Value::String(source_attachment_id),
            );
        }
        if let Some(author) = entry.prompt_author.as_ref() {
            metadata.insert(
                "prompt_author".to_string(),
                serde_json::Value::String(author.clone()),
            );
        }
        if let Some(prompt_origin) = entry.prompt_origin {
            metadata.insert(
                "prompt_origin".to_string(),
                serde_json::to_value(prompt_origin).unwrap_or(serde_json::Value::Null),
            );
        }
        if let Some(notice_kind) = entry.notice_kind {
            metadata.insert(
                "notice_kind".to_string(),
                serde_json::to_value(notice_kind).unwrap_or(serde_json::Value::Null),
            );
        }
        if let Some(reason) = entry.notice_reason {
            metadata.insert(
                "notice_reason".to_string(),
                serde_json::to_value(reason).unwrap_or(serde_json::Value::Null),
            );
        }
        if let Some(source) = entry.source {
            metadata.insert(
                "source".to_string(),
                serde_json::to_value(source).unwrap_or(serde_json::Value::Null),
            );
        }
        if let Some(provider) = entry.external_provider.clone() {
            metadata.insert(
                "external_provider".to_string(),
                serde_json::Value::String(provider),
            );
        }
        if let Some(provider_session_id) = entry.external_provider_session_id.clone() {
            metadata.insert(
                "external_provider_session_id".to_string(),
                serde_json::Value::String(provider_session_id),
            );
        }
        if let Some(provider_turn_id) = entry.external_provider_turn_id.clone() {
            metadata.insert(
                "external_provider_turn_id".to_string(),
                serde_json::Value::String(provider_turn_id),
            );
        }
        if let Some(observed_at_ms) = entry.observed_at_ms {
            metadata.insert(
                "observed_at_ms".to_string(),
                serde_json::Value::Number(observed_at_ms.into()),
            );
        }
        if let Some(external_observation) = entry.external_observation.clone() {
            metadata.insert(
                "external_observation".to_string(),
                serde_json::to_value(external_observation).unwrap_or(serde_json::Value::Null),
            );
        }
        if !entry.attachments.is_empty() {
            metadata.insert(
                "attachments".to_string(),
                serde_json::to_value(&entry.attachments).unwrap_or(serde_json::Value::Null),
            );
        }
        Self {
            event_id,
            sequence,
            timestamp_ms,
            public_history_owner_user_id: context.public_history_owner_user_id,
            workspace_id: context.workspace_id,
            session_id: context
                .session_id
                .or_else(|| Some(entry.session_id.clone())),
            agent_id: context.agent_id.or_else(|| entry.agent_id.clone()),
            agent_alias: context.agent_alias,
            provider: context.provider,
            model: context.model,
            turn_id: context.turn_id,
            prompt_id: context.prompt_id,
            provider_run_id: context
                .provider_run_id
                .or_else(|| entry.provider_run_id.clone()),
            provider_session_id: context.provider_session_id,
            workflow_id: context.workflow_id,
            workflow_run_id: context.workflow_run_id,
            workflow_node_id: context.workflow_node_id,
            machine_id: context.machine_id,
            repo_root: context.repo_root,
            worktree_path: context.worktree_path,
            kind,
            role: Some(role),
            content: Some(entry.text.clone()),
            content_ref: None,
            metadata,
            candidate_agent_ids: Vec::new(),
            candidate_prompt_ids: Vec::new(),
            candidate_turn_ids: Vec::new(),
            attribution_confidence: None,
            caused_by_event_id: None,
        }
    }

    /// The kernel's own completion assessment turn (prompt, answer, settlement)
    /// is internal protocol; clients never project it into a transcript.
    pub fn is_completion_check_turn(&self) -> bool {
        self.metadata
            .get("prompt_origin")
            .and_then(serde_json::Value::as_str)
            == Some("completion_check")
            || self.prompt_id.as_deref().is_some_and(
                crate::durable_state::agent_lifecycle::goals::is_completion_check_prompt_id,
            )
    }

    /// Agent-only kernel instructions never become user prompt rows. A steered
    /// message is recorded under the running turn's prompt id, so a steering
    /// row is judged by its own id in the steering merge key: the running turn
    /// being a kernel continuation says nothing about who wrote the steer.
    pub fn is_internal_prompt_echo(&self) -> bool {
        self.kind == HistoryEventKind::UserPrompt
            && self
                .steering_prompt_id()
                .or(self.prompt_id.as_deref())
                .is_some_and(crate::session::is_internal_prompt_echo_id)
    }

    /// The id of the prompt a steering row carries into a running turn.
    pub fn steering_prompt_id(&self) -> Option<&str> {
        self.merge_key()?
            .strip_prefix(STEERING_PROMPT_MERGE_KEY_PREFIX)
    }

    /// MP-08/MP-10/MP-11: historical kernel diagnostics are not agent speech.
    pub fn is_internal_dispatch_diagnostic(&self) -> bool {
        matches!(
            self.kind,
            HistoryEventKind::ProviderError | HistoryEventKind::Notice
        ) && self
            .content
            .as_deref()
            .is_some_and(crate::terminal::is_internal_dispatch_diagnostic)
    }

    /// The kind of the entry `to_session_history_entry` builds, without building it.
    pub fn session_history_entry_kind(&self) -> Option<SessionHistoryEntryKind> {
        if self.kind == HistoryEventKind::ProviderTool
            && self
                .content
                .as_deref()
                .is_some_and(|text| public_history::is_private_history_tool_record(text.as_bytes()))
        {
            return None;
        }
        self.session_id.as_ref()?;
        SessionHistoryEntryKind::try_from(self.kind).ok()
    }

    /// The entry's text, read without building the entry; outline reads check every streamed
    /// fragment of a turn, so they read fields and build entries only for what they return.
    pub fn session_history_entry_text(&self) -> Option<&str> {
        self.session_history_entry_kind()?;
        Some(self.content.as_deref().unwrap_or_default())
    }

    pub fn merge_key(&self) -> Option<&str> {
        self.metadata
            .get("merge_key")
            .and_then(serde_json::Value::as_str)
    }

    pub fn is_external_provider_observed(&self) -> bool {
        self.metadata.get("source").is_some_and(|source| {
            SessionHistoryEntrySource::deserialize(source).ok()
                == Some(SessionHistoryEntrySource::ExternalProviderObserved)
        }) && self.session_history_entry_kind().is_some()
    }

    pub fn is_external_provider_observed_state_signal(&self) -> bool {
        self.is_external_provider_observed()
            && self
                .to_session_history_entry()
                .is_some_and(|entry| entry.is_external_provider_observed_state_signal())
    }

    pub fn session_history_observed_at_ms(&self) -> Option<u64> {
        self.metadata
            .get("observed_at_ms")
            .and_then(|value| value.as_u64())
    }

    pub fn to_session_history_entry(&self) -> Option<SessionHistoryEntry> {
        let kind = self.session_history_entry_kind()?;
        let session_id = self.session_id.clone()?;
        #[cfg(any(test, feature = "test-support"))]
        session_history_entry_builds::BUILDS.with(|count| count.set(count.get() + 1));
        let source_attachment_id = self
            .metadata
            .get("source_attachment_id")
            .and_then(|value| value.as_str())
            .map(str::to_string);
        let mut entry = SessionHistoryEntry {
            prompt_author: self
                .metadata
                .get("prompt_author")
                .and_then(|value| value.as_str())
                .map(str::to_string),
            session_id,
            provider_run_id: self.provider_run_id.clone(),
            agent_id: self.agent_id.clone(),
            source_attachment_id,
            prompt_origin: self
                .metadata
                .get("prompt_origin")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok()),
            kind,
            notice_kind: self
                .metadata
                .get("notice_kind")
                .and_then(|kind| RuntimeNoticeKind::deserialize(kind).ok())
                .or_else(|| {
                    (kind == SessionHistoryEntryKind::Notice).then_some(RuntimeNoticeKind::Status)
                }),
            notice_reason: self
                .metadata
                .get("notice_reason")
                .and_then(|reason| SessionHistoryNoticeReason::deserialize(reason).ok()),
            merge_key: self
                .metadata
                .get("merge_key")
                .and_then(|value| value.as_str())
                .map(str::to_string),
            source: self
                .metadata
                .get("source")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok()),
            external_provider: self
                .metadata
                .get("external_provider")
                .and_then(|value| value.as_str())
                .map(str::to_string),
            external_provider_session_id: self
                .metadata
                .get("external_provider_session_id")
                .and_then(|value| value.as_str())
                .map(str::to_string),
            external_provider_turn_id: self
                .metadata
                .get("external_provider_turn_id")
                .and_then(|value| value.as_str())
                .map(str::to_string),
            observed_at_ms: self.session_history_observed_at_ms(),
            external_observation: self.metadata_external_observation(),
            attachments: self
                .metadata
                .get("attachments")
                .cloned()
                .and_then(|value| serde_json::from_value(value).ok())
                .unwrap_or_default(),
            text: self.content.clone().unwrap_or_default(),
            timestamp_ms: self.timestamp_ms,
        };
        entry.rehydrate_attachment_preview_urls();
        Some(entry)
    }

    pub fn session_history_external_observation(
        &self,
    ) -> Option<SessionHistoryExternalObservation> {
        self.session_history_entry_kind()?;
        self.metadata_external_observation()
    }

    fn metadata_external_observation(&self) -> Option<SessionHistoryExternalObservation> {
        SessionHistoryExternalObservation::deserialize(self.metadata.get("external_observation")?)
            .ok()
    }

    pub fn operational(
        sequence: u64,
        kind: HistoryEventKind,
        role: Option<HistoryEventRole>,
        content: Option<String>,
        metadata: BTreeMap<String, serde_json::Value>,
        context: HistoryEventTurnContext,
    ) -> Self {
        let timestamp_ms = unix_epoch_ms();
        Self {
            event_id: history_event_id(sequence, timestamp_ms),
            sequence,
            timestamp_ms,
            public_history_owner_user_id: context.public_history_owner_user_id,
            workspace_id: context.workspace_id,
            session_id: context.session_id,
            agent_id: context.agent_id,
            agent_alias: context.agent_alias,
            provider: context.provider,
            model: context.model,
            turn_id: context.turn_id,
            prompt_id: context.prompt_id,
            provider_run_id: context.provider_run_id,
            provider_session_id: context.provider_session_id,
            workflow_id: context.workflow_id,
            workflow_run_id: context.workflow_run_id,
            workflow_node_id: context.workflow_node_id,
            machine_id: context.machine_id,
            repo_root: context.repo_root,
            worktree_path: context.worktree_path,
            kind,
            role,
            content,
            content_ref: None,
            metadata,
            candidate_agent_ids: Vec::new(),
            candidate_prompt_ids: Vec::new(),
            candidate_turn_ids: Vec::new(),
            attribution_confidence: None,
            caused_by_event_id: None,
        }
    }
}

/// Per-thread count of entries built from events, so tests can assert how much work a read repeats.
#[cfg(any(test, feature = "test-support"))]
pub mod session_history_entry_builds {
    use std::cell::Cell;

    thread_local! {
        pub static BUILDS: Cell<usize> = const { Cell::new(0) };
    }
}

impl From<SessionHistoryEntryKind> for HistoryEventKind {
    fn from(kind: SessionHistoryEntryKind) -> Self {
        match kind {
            SessionHistoryEntryKind::UserPrompt => Self::UserPrompt,
            SessionHistoryEntryKind::ProviderOutput => Self::ProviderOutput,
            SessionHistoryEntryKind::ProviderReasoning => Self::ProviderReasoning,
            SessionHistoryEntryKind::ProviderTool => Self::ProviderTool,
            SessionHistoryEntryKind::ProviderError => Self::ProviderError,
            SessionHistoryEntryKind::ProviderStatus => Self::ProviderStatus,
            SessionHistoryEntryKind::ContextCompacted => Self::ContextCompacted,
            SessionHistoryEntryKind::Notice => Self::Notice,
        }
    }
}

impl TryFrom<HistoryEventKind> for SessionHistoryEntryKind {
    type Error = ();

    fn try_from(kind: HistoryEventKind) -> Result<Self, Self::Error> {
        match kind {
            HistoryEventKind::UserPrompt => Ok(Self::UserPrompt),
            HistoryEventKind::ProviderOutput => Ok(Self::ProviderOutput),
            HistoryEventKind::ProviderReasoning => Ok(Self::ProviderReasoning),
            HistoryEventKind::ProviderTool => Ok(Self::ProviderTool),
            HistoryEventKind::ProviderError => Ok(Self::ProviderError),
            HistoryEventKind::ProviderStatus => Ok(Self::ProviderStatus),
            HistoryEventKind::ContextCompacted => Ok(Self::ContextCompacted),
            HistoryEventKind::Notice => Ok(Self::Notice),
            _ => Err(()),
        }
    }
}

impl HistoryEventRole {
    fn from_session_history_kind(kind: SessionHistoryEntryKind) -> Self {
        match kind {
            SessionHistoryEntryKind::UserPrompt => Self::User,
            SessionHistoryEntryKind::ProviderOutput
            | SessionHistoryEntryKind::ProviderReasoning
            | SessionHistoryEntryKind::ProviderError => Self::Assistant,
            SessionHistoryEntryKind::ProviderTool => Self::Tool,
            SessionHistoryEntryKind::ProviderStatus
            | SessionHistoryEntryKind::ContextCompacted
            | SessionHistoryEntryKind::Notice => Self::System,
        }
    }
}

fn history_event_id(sequence: u64, timestamp_ms: u64) -> String {
    format!("evt_{timestamp_ms}_{sequence}")
}

#[derive(Debug)]
struct OperationalHistoryWriteRecord {
    event: HistoryEvent,
    event_json: String,
    metadata_text: String,
    merge_key: Option<String>,
}

#[derive(Debug)]
struct OperationalHistoryWriteRequest {
    records: Vec<OperationalHistoryWriteRecord>,
    response: mpsc::Sender<Result<(), String>>,
}

#[derive(Debug)]
struct OperationalHistoryWriter {
    sender: Mutex<Option<SyncSender<OperationalHistoryWriteRequest>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
    health: Arc<OperationalHistoryWriterHealth>,
}

#[derive(Debug, Default)]
struct OperationalHistoryWriterHealth {
    committed_batches: AtomicU64,
    committed_records: AtomicU64,
    max_batch_records: AtomicU64,
    /// The store closes: a busy file is not tried again.
    closing: AtomicBool,
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OperationalHistoryWriterHealthSnapshot {
    committed_batches: u64,
    committed_records: u64,
    max_batch_records: u64,
}

impl Drop for OperationalHistoryWriter {
    fn drop(&mut self) {
        self.health.closing.store(true, Ordering::Release);
        self.sender
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(worker) = self
            .worker
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            let _ = worker.join();
        }
        let committed_records = self.health.committed_records.load(Ordering::Acquire);
        if committed_records > 0 {
            crate::logging::info_with_fields(
                "daemon.history_writer",
                "operational history writer stopped",
                serde_json::json!({
                    "committed_batches": self.health.committed_batches.load(Ordering::Acquire),
                    "committed_records": committed_records,
                    "max_batch_records": self.health.max_batch_records.load(Ordering::Acquire),
                }),
            );
        }
    }
}

/// What `OperationalHistoryStore::append_prompt_settlement` did with a settlement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptSettlementWrite {
    /// History stored it.
    Written,
    /// Operational history capture is off: nothing was stored.
    Skipped,
}

#[derive(Debug, Clone)]
pub struct OperationalHistoryStore {
    path: PathBuf,
    connection: Arc<Mutex<Connection>>,
    legacy_import_lock: Arc<Mutex<()>>,
    projection_schema_initialized: Arc<AtomicBool>,
    public_history_projector: Arc<public_history::ProjectorSlot>,
    public_history_lock: Arc<Mutex<()>>,
    read_connections: Arc<Vec<Mutex<Connection>>>,
    next_read_connection: Arc<AtomicU64>,
    next_sequence: Arc<AtomicU64>,
    /// Advances after every committed change to stored rows: appends, in-place
    /// rewrites and deletes.
    committed_revision: Arc<AtomicU64>,
    range_cache: Arc<range_cache::RangeCache>,
    checkpoint_in_progress: Arc<AtomicBool>,
    appended_bytes_since_wal_check: Arc<AtomicU64>,
    read_delay_ms: u64,
    #[cfg(any(test, feature = "test-support"))]
    read_gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
    #[cfg(any(test, feature = "test-support"))]
    delayed_reads: Arc<AtomicU64>,
    #[cfg(any(test, feature = "test-support"))]
    agent_history_loads: Arc<AtomicU64>,
    capture_enabled: Arc<AtomicBool>,
    writer: Arc<OperationalHistoryWriter>,
    pending_model_usage: Arc<Mutex<VecDeque<model_usage::PendingModelUsageWrite>>>,
    flushed_model_usage_alerts: Arc<Mutex<VecDeque<model_usage::PendingModelUsageWrite>>>,
    #[cfg(any(test, feature = "test-support"))]
    fail_next_model_usage_writes: Arc<AtomicU64>,
    attachment_roots_override:
        Arc<Mutex<Option<crate::prompt_attachment_storage::ManagedAttachmentRoots>>>,
}

#[cfg(any(test, feature = "test-support"))]
pub struct OperationalHistoryReadGate {
    gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for OperationalHistoryReadGate {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.gate;
        *lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = false;
        cvar.notify_all();
    }
}

impl OperationalHistoryStore {
    pub fn open(path: PathBuf) -> Result<Self, DaemonError> {
        Self::open_with_read_delay(path, 0)
    }

    pub fn open_with_read_delay(path: PathBuf, read_delay_ms: u64) -> Result<Self, DaemonError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: None,
                operation: "create operational history directory",
                message: error.to_string(),
            })?;
        }
        let mut connection =
            Connection::open(&path).map_err(|error| operational_history_error("open", error))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "protect history file",
                    message: error.to_string(),
                }
            })?;
        }
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(|error| operational_history_error("enable WAL mode", error))?;
        connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(|error| operational_history_error("configure busy timeout", error))?;
        connection
            .execute_batch("PRAGMA secure_delete=ON; PRAGMA temp_store=MEMORY;")
            .map_err(|error| operational_history_error("protect history connection", error))?;
        connection
            .execute_batch(OPERATIONAL_HISTORY_SCHEMA)
            .map_err(|error| operational_history_error("migrate schema", error))?;
        connection
            .execute_batch(
                crate::prompt_attachment_storage::ref_index::OPERATIONAL_ATTACHMENT_REF_SCHEMA,
            )
            .map_err(|error| operational_history_error("migrate attachment ref schema", error))?;
        ensure_operational_history_merge_key_index(&mut connection)?;
        public_history::initialize_public_history(&connection)?;
        ensure_operational_history_answered_sessions(&connection)?;
        compaction_boundary::migrate(&connection)?;
        model_usage::migrate(&connection)?;
        remote_lease_context::migrate(&connection)?;
        let max_sequence: u64 = connection
            .query_row(
                "SELECT COALESCE(MAX(sequence), 0) FROM history_events",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map(|value| value.max(0) as u64)
            .map_err(|error| operational_history_error("load max sequence", error))?;
        let has_existing_attachment_sources: bool = max_sequence > 0
            || connection
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM history_events LIMIT 1)
                         OR EXISTS(SELECT 1 FROM history_archive_outbox LIMIT 1)
                         OR EXISTS(SELECT 1 FROM history_agent_handoff_briefs LIMIT 1)",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .map_err(|error| {
                    operational_history_error("inspect existing history rows", error)
                })?
                != 0;
        crate::prompt_attachment_storage::ref_index::init_backfill_meta_if_absent(
            &connection,
            has_existing_attachment_sources,
        )
        .map_err(|error| operational_history_error("initialize attachment ref metadata", error))?;
        let read_connections = (0..OPERATIONAL_HISTORY_READ_CONNECTIONS)
            .map(|_| {
                let read_connection =
                    Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(
                        |error| {
                            operational_history_error("open read-only history connection", error)
                        },
                    )?;
                read_connection
                    .pragma_update(None, "query_only", true)
                    .map_err(|error| {
                        operational_history_error("configure read-only history connection", error)
                    })?;
                Ok(Mutex::new(read_connection))
            })
            .collect::<Result<Vec<_>, DaemonError>>()?;
        let writer_connection = Connection::open(&path)
            .map_err(|error| operational_history_error("open writer", error))?;
        writer_connection
            .pragma_update(None, "journal_mode", "WAL")
            .map_err(|error| operational_history_error("configure writer WAL", error))?;
        writer_connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(|error| operational_history_error("configure writer timeout", error))?;
        writer_connection
            .execute_batch("PRAGMA secure_delete=ON; PRAGMA temp_store=MEMORY;")
            .map_err(|error| operational_history_error("protect writer", error))?;
        let (writer_sender, writer_receiver) =
            mpsc::sync_channel(OPERATIONAL_HISTORY_WRITE_QUEUE_LIMIT);
        let writer_health = Arc::new(OperationalHistoryWriterHealth::default());
        let worker_health = Arc::clone(&writer_health);
        let public_history_projector = Arc::<public_history::ProjectorSlot>::default();
        let worker_projector = Arc::clone(&public_history_projector);
        let committed_revision = Arc::<AtomicU64>::default();
        let worker_revision = Arc::clone(&committed_revision);
        let next_sequence = Arc::new(AtomicU64::new(max_sequence + 1));
        let attachment_roots_override = Arc::new(Mutex::new(None));
        let worker_attachment_roots = Arc::clone(&attachment_roots_override);
        let writer_worker = thread::Builder::new()
            .name("chariox-history-writer".to_string())
            // MP-08 / MP-10 / MP-11: joined messages are re-projected here.
            .stack_size(crate::boundary_constants::KERNEL_RUNTIME_THREAD_STACK_SIZE)
            .spawn(move || {
                run_operational_history_writer(
                    writer_connection,
                    writer_receiver,
                    worker_health,
                    worker_projector,
                    worker_revision,
                    worker_attachment_roots,
                )
            })
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: None,
                operation: "start operational history writer",
                message: error.to_string(),
            })?;
        let store = Self {
            path,
            connection: Arc::new(Mutex::new(connection)),
            legacy_import_lock: Arc::new(Mutex::new(())),
            projection_schema_initialized: Arc::new(AtomicBool::new(false)),
            public_history_projector,
            public_history_lock: Default::default(),
            read_connections: Arc::new(read_connections),
            next_read_connection: Arc::new(AtomicU64::new(0)),
            next_sequence,
            committed_revision,
            range_cache: Arc::default(),
            checkpoint_in_progress: Arc::new(AtomicBool::new(false)),
            appended_bytes_since_wal_check: Arc::new(AtomicU64::new(0)),
            read_delay_ms,
            #[cfg(any(test, feature = "test-support"))]
            read_gate: Arc::new((Mutex::new(false), std::sync::Condvar::new())),
            #[cfg(any(test, feature = "test-support"))]
            delayed_reads: Arc::default(),
            #[cfg(any(test, feature = "test-support"))]
            agent_history_loads: Arc::default(),
            capture_enabled: Arc::new(AtomicBool::new(true)),
            pending_model_usage: Arc::default(),
            flushed_model_usage_alerts: Arc::default(),
            #[cfg(any(test, feature = "test-support"))]
            fail_next_model_usage_writes: Arc::default(),
            attachment_roots_override,
            writer: Arc::new(OperationalHistoryWriter {
                sender: Mutex::new(Some(writer_sender)),
                worker: Mutex::new(Some(writer_worker)),
                health: writer_health,
            }),
        };
        store.checkpoint_large_wal()?;
        Ok(store)
    }

    pub fn delay_read_if_configured(&self) {
        #[cfg(any(test, feature = "test-support"))]
        {
            self.delayed_reads.fetch_add(1, Ordering::SeqCst);
            let (lock, cvar) = &*self.read_gate;
            let mut paused = lock
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            while *paused {
                paused = cvar
                    .wait(paused)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        }
        if self.read_delay_ms > 0 {
            thread::sleep(Duration::from_millis(self.read_delay_ms));
        }
    }

    /// Holds blocking history reads until the returned guard is dropped so tests can
    /// observe concurrent callers genuinely in flight without relying on sleep timing.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pause_reads_for_test(&self) -> OperationalHistoryReadGate {
        let (lock, _) = &*self.read_gate;
        *lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = true;
        OperationalHistoryReadGate {
            gate: Arc::clone(&self.read_gate),
        }
    }

    /// Equal values mean no stored row was appended, rewritten or deleted in between.
    pub fn committed_revision(&self) -> u64 {
        self.committed_revision.load(Ordering::Acquire)
    }

    /// Rows already read changed or went: cached ranges load again and the
    /// committed revision advances.
    pub fn rows_rewritten(&self) {
        self.range_cache.invalidate();
        self.committed_revision.fetch_add(1, Ordering::AcqRel);
    }

    /// How many reads this store served, for tests that count repeated work.
    #[cfg(any(test, feature = "test-support"))]
    pub fn reads_served(&self) -> u64 {
        self.delayed_reads.load(Ordering::SeqCst)
    }

    /// How many times one agent's history was read, whole or from a sequence on.
    #[cfg(any(test, feature = "test-support"))]
    pub fn agent_history_loads(&self) -> u64 {
        self.agent_history_loads.load(Ordering::SeqCst)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn count_agent_history_load(&self) {
        self.agent_history_loads.fetch_add(1, Ordering::SeqCst);
    }

    pub fn capture_enabled(&self) -> bool {
        self.capture_enabled.load(Ordering::Acquire)
    }

    pub fn set_capture_enabled(&self, enabled: bool) {
        self.capture_enabled.store(enabled, Ordering::Release);
    }

    pub fn lock_read_connection(
        &self,
        session_id: Option<&str>,
    ) -> Result<MutexGuard<'_, Connection>, DaemonError> {
        let index = self.next_read_connection.fetch_add(1, Ordering::Relaxed) as usize
            % self.read_connections.len();
        self.read_connections[index]
            .lock()
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: session_id.map(str::to_string),
                operation: "lock read-only operational history connection",
                message: error.to_string(),
            })
    }

    pub fn append_transcript(
        &self,
        entry: &SessionHistoryEntry,
        context: HistoryEventTurnContext,
    ) -> Result<HistoryEvent, DaemonError> {
        entry.validate_for_history_append("append operational history transcript")?;
        if !self.capture_enabled() {
            return Ok(HistoryEvent::transcript(0, entry, context));
        }
        let sequence = self.reserve_sequence();
        let event = HistoryEvent::transcript(sequence, entry, context);
        self.append(&event)?;
        Ok(event)
    }

    pub fn append_transcripts(
        &self,
        entries: Vec<(&SessionHistoryEntry, HistoryEventTurnContext)>,
    ) -> Result<Vec<HistoryEvent>, DaemonError> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        for (entry, _) in &entries {
            entry.validate_for_history_append("append operational history transcripts")?;
        }
        if !self.capture_enabled() {
            return Ok(entries
                .into_iter()
                .map(|(entry, context)| HistoryEvent::transcript(0, entry, context))
                .collect());
        }
        let events = entries
            .into_iter()
            .map(|(entry, context)| {
                let sequence = self.reserve_sequence();
                HistoryEvent::transcript(sequence, entry, context)
            })
            .collect::<Vec<_>>();
        self.append_many(&events)?;
        Ok(events)
    }

    pub fn replace_transcript_by_merge_key(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
        merge_key: &str,
        entry: &SessionHistoryEntry,
        context: HistoryEventTurnContext,
    ) -> Result<Option<HistoryEvent>, DaemonError> {
        self.replace_transcript_row(session_id, agent_id, merge_key, entry, context, false)
    }

    /// Replaces the newest row of `merge_key` in place: the row keeps its
    /// sequence and attribution, so it stays in the turn, prompt and workflow
    /// it was written in.
    pub fn replace_latest_transcript_by_merge_key(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
        merge_key: &str,
        entry: &SessionHistoryEntry,
        context: HistoryEventTurnContext,
    ) -> Result<Option<HistoryEvent>, DaemonError> {
        self.replace_transcript_row(session_id, agent_id, merge_key, entry, context, true)
    }

    fn replace_transcript_row(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
        merge_key: &str,
        entry: &SessionHistoryEntry,
        context: HistoryEventTurnContext,
        newest: bool,
    ) -> Result<Option<HistoryEvent>, DaemonError> {
        if !self.capture_enabled() {
            return Ok(None);
        }
        entry.validate_for_history_append("replace operational history transcript")?;
        let _public_guard = self.lock_public_history()?;
        self.flush_public_history_appends_locked()?;
        let mut connection =
            self.connection
                .lock()
                .map_err(|error| DaemonError::SessionHistoryFailed {
                    session_id: Some(session_id.to_string()),
                    operation: "lock operational history store",
                    message: error.to_string(),
                })?;
        let existing = connection
            .query_row(
                if newest {
                    "SELECT event_json
                     FROM history_events
                     WHERE session_id = ?1 AND agent_id IS ?2 AND merge_key = ?3
                     ORDER BY sequence DESC
                     LIMIT 1"
                } else {
                    "SELECT event_json
                     FROM history_events
                     WHERE session_id = ?1 AND agent_id IS ?2 AND merge_key = ?3
                     ORDER BY sequence ASC
                     LIMIT 1"
                },
                params![session_id, agent_id, merge_key],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: Some(session_id.to_string()),
                operation: "query indexed operational history replacement lookup",
                message: error.to_string(),
            })?
            .map(|event_json| {
                serde_json::from_str::<HistoryEvent>(&event_json).map_err(|error| {
                    DaemonError::SessionHistoryFailed {
                        session_id: Some(session_id.to_string()),
                        operation: "decode operational history replacement event",
                        message: error.to_string(),
                    }
                })
            })
            .transpose()?;
        let Some(existing) = existing else {
            return Ok(None);
        };
        let mut replacement = HistoryEvent::transcript(existing.sequence, entry, context);
        replacement.event_id = existing.event_id.clone();
        replacement.sequence = existing.sequence;
        if newest {
            replacement.keep_attribution_of(&existing);
        }
        let event_json = serde_json::to_string(&replacement).map_err(|error| {
            DaemonError::SessionHistoryFailed {
                session_id: replacement.session_id.clone(),
                operation: "encode operational history replacement",
                message: error.to_string(),
            }
        })?;
        let metadata_text = searchable_metadata(&replacement);
        let transaction = connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| operational_history_error("replace public history", error))?;
        transaction
            .execute(
                "UPDATE history_events
                 SET timestamp_ms = ?2,
                     kind = ?3,
                     session_id = ?4,
                     agent_id = ?5,
                     provider = ?6,
                     model = ?7,
                     turn_id = ?8,
                     prompt_id = ?9,
                     provider_run_id = ?10,
                     workflow_id = ?11,
                     workflow_run_id = ?12,
                     workflow_node_id = ?13,
                     machine_id = ?14,
                     repo_root = ?15,
                     worktree_path = ?16,
                     content = ?17,
                     content_ref = ?18,
                     metadata_text = ?19,
                     merge_key = ?20,
                     event_json = ?21
                 WHERE event_id = ?1",
                params![
                    replacement.event_id.as_str(),
                    replacement.timestamp_ms as i64,
                    history_event_kind_key(replacement.kind),
                    replacement.session_id.as_deref(),
                    replacement.agent_id.as_deref(),
                    replacement.provider.as_deref(),
                    replacement.model.as_deref(),
                    replacement.turn_id.as_deref(),
                    replacement.prompt_id.as_deref(),
                    replacement.provider_run_id.as_deref(),
                    replacement.workflow_id.as_deref(),
                    replacement.workflow_run_id.as_deref(),
                    replacement.workflow_node_id.as_deref(),
                    replacement.machine_id.as_deref(),
                    replacement.repo_root.as_deref(),
                    replacement.worktree_path.as_deref(),
                    replacement.content.as_deref(),
                    replacement.content_ref.as_deref(),
                    metadata_text,
                    history_event_merge_key(&replacement),
                    event_json,
                ],
            )
            .map_err(|error| DaemonError::SessionHistoryFailed {
                session_id: replacement.session_id.clone(),
                operation: "replace operational history event",
                message: error.to_string(),
            })?;
        public_history::write_public_document(
            &transaction,
            &replacement,
            &self.public_history_projector,
        )
        .map_err(|error| operational_history_error("replace public history", error))?;
        let roots = self.attachment_roots();
        crate::prompt_attachment_storage::ref_index::replace_refs_from_json(
            &transaction,
            crate::prompt_attachment_storage::ref_index::OWNER_HISTORY_EVENT,
            replacement.event_id.as_str(),
            replacement.session_id.as_deref(),
            replacement.agent_id.as_deref(),
            &event_json,
            &roots,
        )
        .map_err(|error| DaemonError::SessionHistoryFailed {
            session_id: replacement.session_id.clone(),
            operation: "index operational history replacement attachment refs",
            message: error.to_string(),
        })?;
        transaction
            .commit()
            .map_err(|error| operational_history_error("replace public history", error))?;
        self.rows_rewritten();
        Ok(Some(replacement))
    }

    pub fn reserve_sequence(&self) -> u64 {
        self.next_sequence.fetch_add(1, Ordering::Relaxed)
    }

    pub fn append_operational_event(
        &self,
        kind: HistoryEventKind,
        role: Option<HistoryEventRole>,
        content: Option<String>,
        metadata: BTreeMap<String, serde_json::Value>,
        context: HistoryEventTurnContext,
    ) -> Result<HistoryEvent, DaemonError> {
        if !self.capture_enabled() {
            return Ok(HistoryEvent::operational(
                0, kind, role, content, metadata, context,
            ));
        }
        let sequence = self.next_sequence.fetch_add(1, Ordering::Relaxed);
        let event = HistoryEvent::operational(sequence, kind, role, content, metadata, context);
        self.append(&event)?;
        Ok(event)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing record_prompt_settlement operation signature and explicit context arguments"
    )]
    pub fn record_prompt_settlement(
        &self,
        archive_enabled: bool,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: Option<&str>,
        settled_at_ms: u64,
        status: &str,
        failure: Option<&crate::provider::TurnOutcome>,
    ) {
        if let Err(error) = self.append_prompt_settlement(
            archive_enabled,
            session_id,
            agent_id,
            prompt_id,
            provider_run_id,
            settled_at_ms,
            status,
            failure,
        ) {
            crate::logging::warn_with_fields(
                "daemon.history",
                "failed to persist prompt settlement history event",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "prompt_id": prompt_id,
                    "error": error.to_string(),
                }),
            );
        }
    }

    /// The prompt's settlement event, acknowledged: `Written` once history has stored it,
    /// `Skipped` when operational history capture is off and nothing was stored.
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing record_prompt_settlement operation signature and explicit context arguments"
    )]
    pub fn append_prompt_settlement(
        &self,
        archive_enabled: bool,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        provider_run_id: Option<&str>,
        settled_at_ms: u64,
        status: &str,
        failure: Option<&crate::provider::TurnOutcome>,
    ) -> Result<PromptSettlementWrite, DaemonError> {
        if !self.capture_enabled() {
            return Ok(PromptSettlementWrite::Skipped);
        }
        let written = PromptSettlementWrite::Written;
        let mut metadata = BTreeMap::from([
            (
                PROMPT_SETTLED_AT_MS_METADATA_KEY.to_string(),
                serde_json::Value::Number(settled_at_ms.into()),
            ),
            (
                PROMPT_SETTLEMENT_STATUS_METADATA_KEY.to_string(),
                serde_json::Value::String(status.to_string()),
            ),
        ]);
        let outcome = match status {
            "completed" => failure
                .filter(|outcome| outcome.kind == crate::provider::TurnOutcomeKind::AnsweredInTurn)
                .cloned()
                .unwrap_or_else(crate::provider::TurnOutcome::completed),
            "cancelled" => failure
                .filter(|outcome| outcome.kind == crate::provider::TurnOutcomeKind::Cancelled)
                .cloned()
                .unwrap_or_else(crate::provider::TurnOutcome::cancelled),
            _ => crate::provider::TurnOutcome::settled(
                crate::git_observer::CompletedTurnSettlementStatus::Failed,
                failure.cloned(),
            ),
        };
        metadata.insert(
            TURN_OUTCOME_METADATA_KEY.to_string(),
            serde_json::json!(outcome),
        );
        let settlement_event = |target_prompt_id: &str| {
            let sequence = self.next_sequence.fetch_add(1, Ordering::Relaxed);
            HistoryEvent::operational(
                sequence,
                HistoryEventKind::ProviderStatus,
                Some(HistoryEventRole::System),
                None,
                metadata.clone(),
                HistoryEventTurnContext {
                    session_id: Some(session_id.to_string()),
                    agent_id: Some(agent_id.to_string()),
                    turn_id: Some(target_prompt_id.to_string()),
                    prompt_id: Some(target_prompt_id.to_string()),
                    provider_run_id: provider_run_id.map(str::to_string),
                    ..HistoryEventTurnContext::default()
                },
            )
        };
        // A workflow output follow-up replaces the original prompt in place without settling it
        // first, while the session outline groups the turn under the original prompt id. Settle
        // both atomically, putting the original prompt first so the follow-up turn keeps the
        // higher sequence for latest-settlement readers.
        let mut events = Vec::with_capacity(2);
        if let Some(source_prompt_id) = prompt_id
            .strip_prefix(crate::session::WORKFLOW_OUTPUT_FOLLOW_UP_PREFIX)
            .filter(|id| !id.is_empty())
        {
            events.push(settlement_event(source_prompt_id));
        }
        events.push(settlement_event(prompt_id));
        self.append_many(&events)?;
        // The event is durable; the archive copy is the archive's own work.
        if archive_enabled {
            if let Err(error) = self.enqueue_archive_events(&events) {
                crate::logging::warn_with_fields(
                    "daemon.history",
                    "failed to enqueue prompt settlement history event",
                    serde_json::json!({
                        "session_id": session_id,
                        "agent_id": agent_id,
                        "prompt_id": prompt_id,
                        "error": error.to_string(),
                    }),
                );
            }
        }
        Ok(written)
    }

    pub fn append(&self, event: &HistoryEvent) -> Result<(), DaemonError> {
        self.append_many(std::slice::from_ref(event))
    }

    #[cfg(test)]
    fn writer_health_snapshot(&self) -> OperationalHistoryWriterHealthSnapshot {
        OperationalHistoryWriterHealthSnapshot {
            committed_batches: self.writer.health.committed_batches.load(Ordering::Acquire),
            committed_records: self.writer.health.committed_records.load(Ordering::Acquire),
            max_batch_records: self.writer.health.max_batch_records.load(Ordering::Acquire),
        }
    }

    pub fn append_many(&self, events: &[HistoryEvent]) -> Result<(), DaemonError> {
        if events.is_empty() || !self.capture_enabled() {
            return Ok(());
        }
        let _public_guard = self.lock_public_history()?;
        let mut encoded_events = Vec::with_capacity(events.len());
        let mut estimated_append_bytes = 0_u64;
        for event in events {
            let event_json = serde_json::to_string(event).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: event.session_id.clone(),
                    operation: "encode operational history event",
                    message: error.to_string(),
                }
            })?;
            let metadata_text = searchable_metadata(event);
            estimated_append_bytes = estimated_append_bytes.saturating_add(
                estimate_history_event_storage_bytes(&event_json, &metadata_text),
            );
            let merge_key = history_event_merge_key(event).map(str::to_string);
            encoded_events.push(OperationalHistoryWriteRecord {
                event: event.clone(),
                event_json,
                metadata_text,
                merge_key,
            });
        }
        let response = self.enqueue_history_records(encoded_events)?;
        // Enqueue while provenance is fenced, then release before the writer ACK
        // so concurrent producers retain the existing grouped-write behavior.
        drop(_public_guard);
        self.await_history_write(response)?;
        self.checkpoint_after_append(estimated_append_bytes)
    }

    fn enqueue_history_records(
        &self,
        records: Vec<OperationalHistoryWriteRecord>,
    ) -> Result<Receiver<Result<(), String>>, DaemonError> {
        let (response, receiver) = mpsc::channel();
        self.writer
            .sender
            .lock()
            .map_err(|error| history_writer_error(error.to_string()))?
            .as_ref()
            .ok_or_else(|| history_writer_error("operational history writer stopped".into()))?
            .send(OperationalHistoryWriteRequest { records, response })
            .map_err(|error| history_writer_error(error.to_string()))?;
        Ok(receiver)
    }

    fn await_history_write(
        &self,
        response: Receiver<Result<(), String>>,
    ) -> Result<(), DaemonError> {
        let await_commit = || response.recv();
        let reply = if tokio::runtime::Handle::try_current().is_ok_and(|handle| {
            handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread
        }) {
            tokio::task::block_in_place(await_commit)
        } else {
            await_commit()
        };
        reply
            .map_err(|error| history_writer_error(error.to_string()))?
            .map_err(history_writer_error)
    }

    // Caller holds the projection mutex. Every previously queued record is
    // projected and committed before invalidation, and no new record can enqueue until
    // the protected mutation releases that mutex. No writer takes this mutex.
    pub fn flush_public_history_appends_locked(&self) -> Result<(), DaemonError> {
        self.await_history_write(self.enqueue_history_records(Vec::new())?)
    }

    pub(crate) fn attachment_roots(
        &self,
    ) -> crate::prompt_attachment_storage::ManagedAttachmentRoots {
        self.attachment_roots_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(crate::prompt_attachment_storage::ManagedAttachmentRoots::current)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_attachment_roots_for_tests(
        &self,
        roots: crate::prompt_attachment_storage::ManagedAttachmentRoots,
    ) {
        *self
            .attachment_roots_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(roots);
    }
}

fn history_writer_error(message: String) -> DaemonError {
    DaemonError::SessionHistoryFailed {
        session_id: None,
        operation: "write operational history",
        message,
    }
}

fn run_operational_history_writer(
    mut connection: Connection,
    receiver: Receiver<OperationalHistoryWriteRequest>,
    health: Arc<OperationalHistoryWriterHealth>,
    projector: Arc<public_history::ProjectorSlot>,
    committed_revision: Arc<AtomicU64>,
    attachment_roots_override: Arc<
        Mutex<Option<crate::prompt_attachment_storage::ManagedAttachmentRoots>>,
    >,
) {
    while let Ok(first) = receiver.recv() {
        let batch = collect_ready_history_batch(first, || receiver.try_recv().ok());
        commit_operational_history_batch(
            &mut connection,
            batch,
            &health,
            &projector,
            &committed_revision,
            &attachment_roots_override,
        );
    }
}

fn collect_ready_history_batch(
    first: OperationalHistoryWriteRequest,
    mut try_next: impl FnMut() -> Option<OperationalHistoryWriteRequest>,
) -> Vec<OperationalHistoryWriteRequest> {
    let mut record_count = first.records.len();
    let mut batch = vec![first];
    while record_count < OPERATIONAL_HISTORY_WRITE_BATCH_LIMIT {
        let Some(request) = try_next() else { break };
        record_count = record_count.saturating_add(request.records.len());
        batch.push(request);
    }
    batch
}

fn commit_operational_history_batch(
    connection: &mut Connection,
    batch: Vec<OperationalHistoryWriteRequest>,
    health: &OperationalHistoryWriterHealth,
    projector: &public_history::ProjectorSlot,
    committed_revision: &AtomicU64,
    attachment_roots_override: &Mutex<
        Option<crate::prompt_attachment_storage::ManagedAttachmentRoots>,
    >,
) {
    let result = retry_while_busy(OPERATIONAL_HISTORY_BUSY_RETRY, &health.closing, || {
        // A flush only waits for the writes before it; it needs no lock of its own.
        if batch.iter().all(|request| request.records.is_empty()) {
            return Ok(());
        }
        // Preparing the insert on a new connection opens the text index its triggers write to, and
        // that reads the file. Without the write lock taken first, the write after such a read fails
        // at once while another connection writes, whatever the busy timeout.
        let transaction =
            connection.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let mut statement = transaction.prepare(OPERATIONAL_HISTORY_INSERT_SQL)?;
        let mut public_events = Vec::new();
        let mut answered = transaction.prepare(OPERATIONAL_HISTORY_ANSWERED_SESSION_SQL)?;
        let mut cached_roots: Option<crate::prompt_attachment_storage::ManagedAttachmentRoots> =
            None;
        for record in batch.iter().flat_map(|request| request.records.iter()) {
            let event = &record.event;
            if let (
                HistoryEventKind::ProviderOutput,
                Some(session_id),
                Some(agent_id),
                Some(provider_session_id),
            ) = (
                event.kind,
                event.session_id.as_deref(),
                event.agent_id.as_deref(),
                event.provider_session_id.as_deref(),
            ) {
                answered.execute(params![session_id, agent_id, provider_session_id])?;
            }
            let inserted = statement.execute(params![
                event.event_id.as_str(),
                event.sequence as i64,
                event.timestamp_ms as i64,
                history_event_kind_key(event.kind),
                event.session_id.as_deref(),
                event.agent_id.as_deref(),
                event.provider.as_deref(),
                event.model.as_deref(),
                event.turn_id.as_deref(),
                event.prompt_id.as_deref(),
                event.provider_run_id.as_deref(),
                event.workflow_id.as_deref(),
                event.workflow_run_id.as_deref(),
                event.workflow_node_id.as_deref(),
                event.machine_id.as_deref(),
                event.repo_root.as_deref(),
                event.worktree_path.as_deref(),
                event.content.as_deref(),
                event.content_ref.as_deref(),
                record.metadata_text.as_str(),
                record.merge_key.as_deref(),
                record.event_json.as_str(),
            ])?;
            if inserted > 0 {
                if crate::prompt_attachment_storage::json_may_reference_managed_attachment(
                    record.event_json.as_str(),
                ) {
                    let roots = cached_roots.get_or_insert_with(|| {
                        attachment_roots_override
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .clone()
                            .unwrap_or_else(
                                crate::prompt_attachment_storage::ManagedAttachmentRoots::current,
                            )
                    });
                    crate::prompt_attachment_storage::ref_index::index_refs_from_json(
                        &transaction,
                        crate::prompt_attachment_storage::ref_index::OWNER_HISTORY_EVENT,
                        event.event_id.as_str(),
                        event.session_id.as_deref(),
                        event.agent_id.as_deref(),
                        record.event_json.as_str(),
                        roots,
                    )?;
                }
                public_events.push(event);
            }
        }
        drop(statement);
        public_history::write_public_batch(&transaction, &public_events, projector)?;
        drop(answered);
        transaction.commit()
    });
    match result {
        Ok(()) => {
            let batch_records = batch
                .iter()
                .map(|request| request.records.len() as u64)
                .sum::<u64>();
            health.committed_batches.fetch_add(1, Ordering::AcqRel);
            health
                .committed_records
                .fetch_add(batch_records, Ordering::AcqRel);
            health
                .max_batch_records
                .fetch_max(batch_records, Ordering::AcqRel);
            // Before the ACKs: a writer that saw its append committed reads the new revision.
            if batch_records > 0 {
                committed_revision.fetch_add(1, Ordering::AcqRel);
            }
            for request in batch {
                let _ = request.response.send(Ok(()));
            }
        }
        Err(error) => {
            send_operational_history_batch_error(batch, error.to_string());
        }
    }
}

/// Runs `attempt` again while the file is busy, until `limit` is over or the store closes. A
/// failed attempt left nothing behind (its transaction was rolled back), so nothing is doubled,
/// and the single writer thread keeps the order.
fn retry_while_busy(
    limit: Duration,
    closing: &AtomicBool,
    mut attempt: impl FnMut() -> Result<(), rusqlite::Error>,
) -> Result<(), rusqlite::Error> {
    let started = Instant::now();
    let mut told = false;
    loop {
        match attempt() {
            Err(error)
                if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                    && started.elapsed() < limit
                    && !closing.load(Ordering::Acquire) =>
            {
                if !std::mem::replace(&mut told, true) {
                    crate::logging::warn_with_fields(
                        "daemon.history_writer",
                        "the history file is busy; the write is kept and tried again",
                        serde_json::json!({
                            "error": error.to_string(),
                            "waited_ms": started.elapsed().as_millis() as u64,
                        }),
                    );
                }
                thread::sleep(OPERATIONAL_HISTORY_BUSY_PAUSE);
            }
            result => return result,
        }
    }
}

fn send_operational_history_batch_error(
    batch: Vec<OperationalHistoryWriteRequest>,
    message: String,
) {
    for request in batch {
        let _ = request.response.send(Err(message.clone()));
    }
}

const OPERATIONAL_HISTORY_INSERT_SQL: &str = "INSERT OR IGNORE INTO history_events (
                    event_id,
                    sequence,
                    timestamp_ms,
                    kind,
                    session_id,
                    agent_id,
                    provider,
                    model,
                    turn_id,
                    prompt_id,
                    provider_run_id,
                    workflow_id,
                    workflow_run_id,
                    workflow_node_id,
                    machine_id,
                    repo_root,
                    worktree_path,
                    content,
                    content_ref,
                    metadata_text,
                    merge_key,
                    event_json
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)";

const OPERATIONAL_HISTORY_ANSWERED_SESSION_SQL: &str =
    "INSERT OR IGNORE INTO history_answered_provider_sessions (
        session_id,
        agent_id,
        provider_session_id
    ) VALUES (?1, ?2, ?3)";

impl OperationalHistoryStore {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

const OPERATIONAL_HISTORY_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS history_events (
    event_id TEXT PRIMARY KEY,
    sequence INTEGER NOT NULL,
    timestamp_ms INTEGER NOT NULL,
    kind TEXT NOT NULL,
    session_id TEXT,
    agent_id TEXT,
    provider TEXT,
    model TEXT,
    turn_id TEXT,
    prompt_id TEXT,
    provider_run_id TEXT,
    workflow_id TEXT,
    workflow_run_id TEXT,
    workflow_node_id TEXT,
    machine_id TEXT,
    repo_root TEXT,
    worktree_path TEXT,
    content TEXT,
    content_ref TEXT,
    metadata_text TEXT,
    merge_key TEXT,
    event_json TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_history_events_session_sequence
    ON history_events(session_id, sequence);
CREATE INDEX IF NOT EXISTS idx_history_events_session_notices
    ON history_events(session_id, agent_id, sequence)
    WHERE kind = 'notice';
CREATE INDEX IF NOT EXISTS idx_history_events_turn_usage
    ON history_events(session_id, prompt_id, provider_run_id, sequence DESC)
    WHERE json_extract(event_json, '$.metadata.provider_usage_accounting_v1') IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_history_events_agent_sequence
    ON history_events(agent_id, sequence);
CREATE INDEX IF NOT EXISTS idx_history_events_provider_model
    ON history_events(provider, model);
CREATE INDEX IF NOT EXISTS idx_history_events_kind_timestamp
    ON history_events(kind, timestamp_ms);
CREATE INDEX IF NOT EXISTS idx_history_events_workflow
    ON history_events(workflow_id, workflow_run_id, workflow_node_id);
CREATE INDEX IF NOT EXISTS idx_history_events_machine
    ON history_events(machine_id, timestamp_ms);
CREATE INDEX IF NOT EXISTS idx_history_events_repo
    ON history_events(repo_root, worktree_path);

CREATE TABLE IF NOT EXISTS history_archive_outbox (
    event_id TEXT PRIMARY KEY,
    event_json TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    archived_at_ms INTEGER,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_history_archive_outbox_pending
    ON history_archive_outbox(archived_at_ms, created_at_ms);

CREATE TABLE IF NOT EXISTS history_session_markers (
    session_id TEXT PRIMARY KEY,
    legacy_fallback_disabled_at_ms INTEGER
);

CREATE TABLE IF NOT EXISTS history_agent_handoff_briefs (
    session_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    covered_through_sequence INTEGER NOT NULL,
    brief TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (session_id, agent_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS history_agent_compaction_observations (
    session_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    provider_family TEXT NOT NULL,
    account_profile TEXT NOT NULL,
    provider_session_id TEXT NOT NULL,
    provider_turn_id TEXT NOT NULL,
    PRIMARY KEY (session_id, agent_id, provider_family, account_profile, provider_session_id, provider_turn_id)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS history_agent_compaction_reloads (
    session_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    skill_id TEXT NOT NULL,
    digest TEXT NOT NULL,
    PRIMARY KEY (session_id, agent_id, revision, skill_id, digest)
) WITHOUT ROWID;
"#;

/// The provider sessions that answered each agent, kept apart from the events
/// so retention cannot erase which native sessions hold an agent's conversation.
fn ensure_operational_history_answered_sessions(
    connection: &Connection,
) -> Result<(), DaemonError> {
    let exists = connection
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master
             WHERE type = 'table' AND name = 'history_answered_provider_sessions')",
            [],
            |row| row.get::<_, bool>(0),
        )
        .map_err(|error| operational_history_error("inspect answered provider sessions", error))?;
    if exists {
        return Ok(());
    }
    connection
        .execute_batch(
            "BEGIN;
             CREATE TABLE history_answered_provider_sessions (
                 session_id TEXT NOT NULL,
                 agent_id TEXT NOT NULL,
                 provider_session_id TEXT NOT NULL,
                 PRIMARY KEY (session_id, agent_id, provider_session_id)
             ) WITHOUT ROWID;
             INSERT OR IGNORE INTO history_answered_provider_sessions
             SELECT session_id, agent_id, json_extract(event_json, '$.provider_session_id')
             FROM history_events
             WHERE kind = 'provider_output'
               AND session_id IS NOT NULL
               AND agent_id IS NOT NULL
               AND json_extract(event_json, '$.provider_session_id') IS NOT NULL;
             COMMIT;",
        )
        .map_err(|error| operational_history_error("create answered provider sessions", error))
}

fn ensure_operational_history_merge_key_index(
    connection: &mut Connection,
) -> Result<(), DaemonError> {
    let has_merge_key = {
        let mut statement = connection
            .prepare("PRAGMA table_info(history_events)")
            .map_err(|error| operational_history_error("inspect history schema", error))?;
        let columns = statement
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|error| operational_history_error("read history schema", error))?;
        let mut found = false;
        for column in columns {
            if column.map_err(|error| operational_history_error("decode history schema", error))?
                == "merge_key"
            {
                found = true;
                break;
            }
        }
        found
    };
    if !has_merge_key {
        connection
            .execute("ALTER TABLE history_events ADD COLUMN merge_key TEXT", [])
            .map_err(|error| operational_history_error("add history merge key", error))?;
        backfill_operational_history_merge_keys(connection)?;
    }
    connection
        .execute(
            "CREATE INDEX IF NOT EXISTS idx_history_events_session_agent_merge_sequence
             ON history_events(session_id, agent_id, merge_key, sequence)",
            [],
        )
        .map_err(|error| operational_history_error("index history merge keys", error))?;
    Ok(())
}

fn backfill_operational_history_merge_keys(connection: &mut Connection) -> Result<(), DaemonError> {
    let indexed_events = {
        let mut statement = connection
            .prepare("SELECT event_id, event_json FROM history_events")
            .map_err(|error| {
                operational_history_error("prepare history merge-key migration", error)
            })?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| {
                operational_history_error("read history merge-key migration", error)
            })?;
        let mut indexed_events = Vec::new();
        for row in rows {
            let (event_id, event_json) = row.map_err(|error| {
                operational_history_error("decode history merge-key migration", error)
            })?;
            let event = serde_json::from_str::<HistoryEvent>(&event_json).map_err(|error| {
                DaemonError::SessionHistoryFailed {
                    session_id: None,
                    operation: "decode history merge-key migration event",
                    message: error.to_string(),
                }
            })?;
            if let Some(merge_key) = history_event_merge_key(&event) {
                indexed_events.push((event_id, merge_key.to_string()));
            }
        }
        indexed_events
    };
    let transaction = connection
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|error| operational_history_error("begin history merge-key migration", error))?;
    {
        let mut statement = transaction
            .prepare("UPDATE history_events SET merge_key = ?2 WHERE event_id = ?1")
            .map_err(|error| {
                operational_history_error("prepare history merge-key backfill", error)
            })?;
        for (event_id, merge_key) in indexed_events {
            statement
                .execute(params![event_id, merge_key])
                .map_err(|error| operational_history_error("backfill history merge key", error))?;
        }
    }
    transaction
        .commit()
        .map_err(|error| operational_history_error("commit history merge-key migration", error))
}

fn operational_history_error(operation: &'static str, error: rusqlite::Error) -> DaemonError {
    DaemonError::SessionHistoryFailed {
        session_id: None,
        operation,
        message: error.to_string(),
    }
}

fn history_event_kind_key(kind: HistoryEventKind) -> &'static str {
    match kind {
        HistoryEventKind::UserPrompt => "user_prompt",
        HistoryEventKind::ProviderOutput => "provider_output",
        HistoryEventKind::ProviderReasoning => "provider_reasoning",
        HistoryEventKind::ProviderTool => "provider_tool",
        HistoryEventKind::ProviderError => "provider_error",
        HistoryEventKind::ProviderStatus => "provider_status",
        HistoryEventKind::ContextCompacted => "context_compacted",
        HistoryEventKind::Notice => "notice",
        HistoryEventKind::SessionCreated => "session_created",
        HistoryEventKind::AgentCreated => "agent_created",
        HistoryEventKind::AgentMoved => "agent_moved",
        HistoryEventKind::WorkflowStarted => "workflow_started",
        HistoryEventKind::WorkflowNodeStarted => "workflow_node_started",
        HistoryEventKind::WorkflowNodeCompleted => "workflow_node_completed",
        HistoryEventKind::McpGranted => "mcp_granted",
        HistoryEventKind::SkillGranted => "skill_granted",
        HistoryEventKind::RemoteMachineConnected => "remote_machine_connected",
        HistoryEventKind::RemoteMachineDisconnected => "remote_machine_disconnected",
        HistoryEventKind::ArtifactStored => "artifact_stored",
        HistoryEventKind::GitCommitDetected => "git_commit_detected",
        HistoryEventKind::GitWorktreeChanged => "git_worktree_changed",
        HistoryEventKind::GitWorktreeDirty => "git_worktree_dirty",
        HistoryEventKind::GitWorktreeClean => "git_worktree_clean",
        HistoryEventKind::GitPushDetected => "git_push_detected",
        HistoryEventKind::WorkspaceLiveSyncModeChanged => "workspace_live_sync_mode_changed",
        HistoryEventKind::PromptInput => "prompt_input",
    }
}

fn searchable_metadata(event: &HistoryEvent) -> String {
    let mut parts = Vec::new();
    for value in event.metadata.values() {
        collect_searchable_json_strings(value, &mut parts);
    }
    parts.extend(event.candidate_agent_ids.iter().cloned());
    parts.extend(event.candidate_prompt_ids.iter().cloned());
    parts.extend(event.candidate_turn_ids.iter().cloned());
    parts.join("\n")
}

fn history_event_merge_key(event: &HistoryEvent) -> Option<&str> {
    event
        .metadata
        .get("merge_key")
        .and_then(serde_json::Value::as_str)
}

fn estimate_history_event_storage_bytes(event_json: &str, metadata_text: &str) -> u64 {
    event_json
        .len()
        .saturating_add(metadata_text.len())
        .saturating_add(512) as u64
}

fn collect_searchable_json_strings(value: &serde_json::Value, parts: &mut Vec<String>) {
    match value {
        serde_json::Value::String(value) => parts.push(value.clone()),
        serde_json::Value::Array(values) => {
            for value in values {
                collect_searchable_json_strings(value, parts);
            }
        }
        serde_json::Value::Object(values) => {
            for value in values.values() {
                collect_searchable_json_strings(value, parts);
            }
        }
        _ => {}
    }
}

fn unix_epoch_ms() -> u64 {
    crate::session::unix_epoch_ms()
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod writer_busy_tests;
#[cfg(test)]
mod writer_latency_tests;
