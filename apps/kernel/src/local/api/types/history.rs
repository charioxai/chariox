use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetSessionUsageRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetSessionHistoryOutlineRequest {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_prompt_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<SessionHistoryOutlineCursor>,
    /// One cursor per agent. An empty map requests the first delta basis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_sequence:
        Option<std::collections::BTreeMap<String, SessionHistoryOutlineDeltaCursor>>,
    /// Protocol 508: include the bounded initial content for every requested agent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_prefetched_content: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetSessionHistoryBlobContentRequest {
    pub session_id: String,
    pub agent_id: String,
    pub blob_id: String,
}

/// Several blobs of one agent in one round trip (a pane opening fetches the
/// details of its latest turn at once).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetSessionHistoryBlobContentsRequest {
    pub session_id: String,
    pub agent_id: String,
    pub blob_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHistoryBlobContentPage {
    pub blob_id: String,
    pub entries: Vec<crate::session_history_page::SessionHistoryPageEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHistoryOutlineAgent {
    pub agent_id: String,
    pub turns: Vec<SessionHistoryOutlineTurn>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<SessionHistoryPageEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_cursor: Option<SessionHistoryOutlineDeltaCursor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_deltas: Option<Vec<SessionHistoryOutlineTurnDelta>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<SessionHistoryOutlineCursor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefetched_blobs: Option<Vec<SessionHistoryBlobContentPage>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHistoryOutlineCursor {
    pub before_sequence: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHistoryOutlineDeltaCursor {
    pub after_sequence: u64,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHistoryOutlineTurnDelta {
    /// The ordinary turn with its entries, summary and blobs split out.
    pub header: SessionHistoryOutlineDeltaItem<SessionHistoryOutlineTurn>,
    pub summary: Option<SessionHistoryOutlineSummaryDelta>,
    pub entries: Vec<SessionHistoryOutlineDeltaItem<SessionHistoryPageEntry>>,
    pub blobs: Vec<SessionHistoryOutlineDeltaItem<SessionHistoryOutlineBlob>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SessionHistoryOutlineDeltaItem<T> {
    /// Zero-based position in the previous page's flattened parts.
    Retained(usize),
    Changed(T),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SessionHistoryOutlineSummaryDelta {
    Appended {
        append_to: usize,
        suffix: SessionHistoryPageEntry,
    },
    Row(SessionHistoryOutlineDeltaItem<SessionHistoryPageEntry>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHistoryOutlineTurn {
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_id: Option<String>,
    #[serde(default)]
    pub prompt_origin: crate::session::PromptOrigin,
    /// The kernel started the turn itself (a wake or a trigger): its prompt is a system prompt.
    #[serde(default, skip_serializing_if = "crate::session::is_false")]
    pub system_prompt: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider_turn_id: Option<String>,
    pub started_at_ms: u64,
    pub lifecycle: SessionHistoryOutlineTurnLifecycle,
    /// How the turn ended; absent while it is open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<crate::provider::TurnOutcome>,
    #[serde(default)]
    pub completed_at_ms: Option<u64>,
    pub user_prompt: SessionHistoryPageEntry,
    pub entries: Vec<SessionHistoryPageEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<SessionHistoryPageEntry>,
    pub blobs: Vec<SessionHistoryOutlineBlob>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionHistoryOutlineTurnLifecycle {
    Open,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionHistoryOutlineBlob {
    pub blob_id: String,
    pub revision: String,
    pub kind: SessionHistoryEntryKind,
    pub title: String,
    pub summary: String,
    pub sequence_start: u64,
    pub sequence_end: u64,
    pub entry_count: usize,
    pub total_chars: usize,
    pub timestamp_ms: u64,
    /// Display metadata so a row renders before its content is fetched: a
    /// tool call's snapshot without its output, or a thought's first line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// Distinguish a budgeted steer from observed/recovery prompt envelopes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub steering: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptInputHistoryEntryKind {
    Prompt,
    Command,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptInputHistoryEntry {
    pub sequence: u64,
    pub timestamp_ms: u64,
    pub session_id: String,
    pub source_attachment_id: Option<String>,
    pub kind: PromptInputHistoryEntryKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetPromptInputHistoryRequest {
    pub session_id: String,
    pub after_sequence: Option<u64>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordPromptInputHistoryRequest {
    pub session_id: String,
    pub attachment_id: Option<String>,
    pub kind: PromptInputHistoryEntryKind,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct QueryRecallRequest {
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchRecallRequest {
    pub query: String,
    pub session_id: Option<String>,
    pub agent_id: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub workflow_id: Option<String>,
    pub machine_id: Option<String>,
    pub repo_root: Option<String>,
    pub worktree_path: Option<String>,
    pub kind: Option<String>,
    pub after_sequence: Option<u64>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticSearchRecallMode {
    Knn,
    Agent,
}

impl Default for SemanticSearchRecallMode {
    fn default() -> Self {
        Self::Knn
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticSearchRecallRequest {
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<SemanticSearchRecallMode>,
    pub session_id: Option<String>,
    pub agent_id: Option<String>,
    pub provider: Option<String>,
    pub model: Option<String>,
    pub workflow_id: Option<String>,
    pub machine_id: Option<String>,
    pub repo_root: Option<String>,
    pub worktree_path: Option<String>,
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticRecallMatch {
    pub event: HistoryEvent,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score_millis: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chunk_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}
