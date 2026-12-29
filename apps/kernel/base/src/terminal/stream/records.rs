// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInputRecord {
    pub session_id: String,
    pub provider_run_id: String,
    pub source_attachment_id: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalOutputKind {
    ProviderOutput,
    /// Fullscreen provider terminal bytes for a native renderer. These bytes
    /// are transient transport state, not semantic agent transcript.
    ProviderTerminal,
    PromptEcho,
    ProviderReasoning,
    ProviderTool,
    ProviderError,
    ProviderStatus,
    /// Claude summarised the conversation to free context; the bytes are the summary.
    ContextCompacted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOutputRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub record_id: Option<u64>,
    /// History sequence of the row this output was persisted as. Live and
    /// hydrated transcript entries share this one ordering key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence: Option<u64>,
    /// Inclusive last persisted row in a coalesced consecutive range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sequence_end: Option<u64>,
    /// UTF-8 byte lengths of the persisted rows, present only after coalescing.
    /// Clients can discard already hydrated rows without losing unseen text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sequence_byte_lengths: Vec<usize>,
    pub timestamp_ms: u64,
    pub session_id: String,
    pub provider_run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_origin: Option<PromptOrigin>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_attachment_id: Option<String>,
    pub kind: TerminalOutputKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_key: Option<String>,
    pub recipient_attachment_ids: Vec<String>,
    pub pending_recipient_attachment_ids: Vec<String>,
    pub bytes: Vec<u8>,
    #[serde(default, flatten, skip_serializing_if = "Option::is_none")]
    pub external_observation_metadata: Option<TerminalOutputExternalObservationMetadata>,
    /// The bytes take the place of what clients show under `merge_key`
    /// instead of being added to it: a reply streamed live gets its
    /// finished text this way.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub replaces: bool,
    /// The bytes are more of the text a `replaces` record of the same `merge_key` set, in the same batch: a
    /// replacement longer than one record goes out in pieces, and a piece after the first joins that row
    /// wherever it now is, not after a tool row that came later.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub continues_replacement: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOutputExternalObservationMetadata {
    pub source: SessionHistoryEntrySource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_observation: Option<SessionHistoryExternalObservation>,
}

impl TerminalOutputExternalObservationMetadata {
    pub fn from_session_history_entry(entry: &crate::history::SessionHistoryEntry) -> Option<Self> {
        let source = entry.source?;
        Some(Self {
            source,
            external_provider: entry.external_provider.clone(),
            external_provider_session_id: entry.external_provider_session_id.clone(),
            external_provider_turn_id: entry.external_provider_turn_id.clone(),
            observed_at_ms: entry.observed_at_ms,
            external_observation: entry.external_observation.clone(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalOutputAppend {
    pub session_id: String,
    pub provider_run_id: String,
    pub agent_id: Option<String>,
    pub prompt_id: Option<String>,
    pub prompt_origin: Option<PromptOrigin>,
    pub source_attachment_id: Option<String>,
    pub kind: TerminalOutputKind,
    pub merge_key: Option<String>,
    pub sequence: Option<u64>,
    pub recipient_attachment_ids: Arc<[String]>,
    pub bytes: Vec<u8>,
    /// See `TerminalOutputRecord::replaces`.
    pub replaces: bool,
    /// See `TerminalOutputRecord::continues_replacement`.
    pub continues_replacement: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeNoticeRecord {
    pub session_id: String,
    pub provider_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub recipient_attachment_ids: Vec<String>,
    pub pending_recipient_attachment_ids: Vec<String>,
    #[serde(default)]
    pub notice_kind: crate::history::RuntimeNoticeKind,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistantMessageCompletionRecord {
    pub session_id: String,
    pub provider_run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    pub recipient_attachment_ids: Vec<String>,
    pub pending_recipient_attachment_ids: Vec<String>,
    pub message_id: String,
    pub completed_at_ms: u64,
}

/// Authoritative terminal workflow-run transition fanned out to session
/// attachments. Archiving removes terminal runs from hot snapshots, so
/// subscribers receive these drained updates explicitly instead of diffing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct WorkflowRunUpdateRecord {
    pub(super) session_id: String,
    pub(super) pending_recipient_attachment_ids: Vec<String>,
    pub(super) workflow_run: crate::session::WorkflowRun,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TerminalStreamHealthSnapshot {
    pub pending_output_records: usize,
    pub pending_notice_records: usize,
    pub pending_completion_records: usize,
    pub pending_output_record_limit_per_attachment: usize,
    pub trimmed_pending_output_recipients: u64,
}

#[derive(Debug, Clone)]
pub struct TerminalStreamHealthStore {
    snapshots: Arc<Vec<Arc<StdMutex<TerminalStreamHealthSnapshot>>>>,
}

impl Default for TerminalStreamHealthStore {
    fn default() -> Self {
        Self {
            snapshots: Arc::new(vec![Arc::new(StdMutex::new(
                TerminalStreamHealthSnapshot::default(),
            ))]),
        }
    }
}

impl TerminalStreamHealthStore {
    pub fn snapshot(&self) -> TerminalStreamHealthSnapshot {
        self.snapshots.iter().fold(
            TerminalStreamHealthSnapshot::default(),
            |mut aggregate, snapshot| {
                let snapshot = snapshot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                aggregate.pending_output_records += snapshot.pending_output_records;
                aggregate.pending_notice_records += snapshot.pending_notice_records;
                aggregate.pending_completion_records += snapshot.pending_completion_records;
                aggregate.pending_output_record_limit_per_attachment = aggregate
                    .pending_output_record_limit_per_attachment
                    .max(snapshot.pending_output_record_limit_per_attachment);
                aggregate.trimmed_pending_output_recipients +=
                    snapshot.trimmed_pending_output_recipients;
                aggregate
            },
        )
    }

    pub(super) fn update(&self, snapshot: TerminalStreamHealthSnapshot) {
        let Some(current) = self.snapshots.first() else {
            return;
        };
        *current
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = snapshot;
    }

    pub(super) fn aggregate(stores: impl IntoIterator<Item = Self>) -> Self {
        Self {
            snapshots: Arc::new(
                stores
                    .into_iter()
                    .flat_map(|store| store.snapshots.iter().cloned().collect::<Vec<_>>())
                    .collect(),
            ),
        }
    }
}
