//! Codex runtime state and poll result types.

use std::collections::BTreeMap;

use crate::provider::{CodexNotification, CodexRunSelection, CodexSocket, ProviderRunTokenUsage};
use crate::terminal::TerminalOutputKind;

use super::backfill::CodexAuthoritativeBackfillGate;
use super::transcript::{CodexTextTranscriptState, CodexToolTranscriptState};
use super::turn::CodexTurnTracker;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexPollResult {
    pub chunks: Vec<CodexOutputChunk>,
    pub completions: Vec<CodexAssistantCompletion>,
    pub prompt_completed: bool,
    pub terminal_failure: Option<String>,
    pub notices: Vec<String>,
    pub resolved_usage: Option<ProviderRunTokenUsage>,
    pub model_usage: Vec<crate::provider::ModelTurnUsage>,
    pub account_rate_limits: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexOutputChunk {
    pub kind: TerminalOutputKind,
    pub merge_key: Option<String>,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexAssistantCompletion {
    pub message_id: String,
    pub completed_at_ms: u64,
}

struct CodexReportedModel {
    requested: Option<String>,
    reported: String,
}

impl CodexReportedModel {
    fn matches(&self, requested: Option<&str>) -> bool {
        self.requested.as_deref() == requested || Some(self.reported.as_str()) == requested
    }
}

pub struct CodexRuntimeState {
    endpoint: String,
    thread_id: String,
    thread_ready: bool,
    reported_model: Option<CodexReportedModel>,
    /// Read-only discovery must keep its permission and MCP policy when the
    /// event drain reconstructs a client for server requests.
    read_only_discovery_permissions: bool,
    pub(super) ephemeral: bool,
    pub(super) metadata_only_discovery: bool,
    pub(super) notification_only: bool,
    pub(super) socket: CodexSocket,
    #[cfg(unix)]
    output_readiness: Option<super::output_ready::CodexOutputReadiness>,
    pub(super) next_request_id: u64,
    pub(super) buffered_notifications: Vec<CodexNotification>,
    pub(super) active_turn_id: Option<String>,
    /// Row 1513: the most recently finished turn (`turn_id`, `model`) on this thread, kept until
    /// another turn starts so token usage arriving after `turn/completed` is still attributed to it.
    pub(super) last_completed_turn: Option<(String, String)>,
    pub(super) usage_total: Option<crate::usage_accounting::Usage>,
    pub(super) usage_baseline: Option<crate::usage_accounting::Usage>,
    pub(crate) native_approval_origin: Option<crate::session::NativeInteractionOrigin>,
    pub(super) unavailable_workspace_sandbox:
        Option<super::super::codex_client::UnavailableWorkspaceSandbox>,
    pub(super) turn_tracker: CodexTurnTracker,
    pub(super) usage_tracker: super::model_usage::CodexUsageTracker,
    pub(super) selected_model: Option<String>,
    pub(super) delivered_hidden_base: Option<String>,
    /// Row 1274: the running turn's whole hidden context (base, full text). A compaction during
    /// the turn drops the developer item that named its ids; the kernel delivers this again.
    pub(super) running_turn_hidden_context: Option<(String, String)>,
    /// A compaction of the running turn was seen and its context is not delivered again yet.
    pub(super) running_turn_context_redelivery_due: bool,
    pub(super) authoritative_backfill_gate: CodexAuthoritativeBackfillGate,
    pub(super) text_items: BTreeMap<String, CodexTextTranscriptState>,
    pub(super) tool_items: BTreeMap<String, CodexToolTranscriptState>,
    pub(super) rollout_tools: super::rollout_tools::CodexRolloutTools,
    pub(super) tool_snapshots: super::tool_snapshots::ToolSnapshots,
    pub(super) output_notifier: crate::provider::output_ready::ProviderEventNotifier,
    // A turn the previous kernel program handed over, until its prompt is
    // submitted here.
    #[cfg(unix)]
    pub(super) adopted_turn: Option<super::handover::AdoptedTurn>,
}

impl std::fmt::Debug for CodexRuntimeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CodexRuntimeState")
            .field("endpoint", &self.endpoint)
            .field("thread_id", &self.thread_id)
            .field("thread_ready", &self.thread_ready)
            .field(
                "read_only_discovery_permissions",
                &self.read_only_discovery_permissions,
            )
            .field("next_request_id", &self.next_request_id)
            .field("buffered_notifications", &self.buffered_notifications)
            .field("active_turn_id", &self.active_turn_id)
            .field("turn_tracker", &self.turn_tracker)
            .field(
                "authoritative_backfill_gate",
                &self.authoritative_backfill_gate,
            )
            .field("text_items", &self.text_items)
            .field("tool_items", &self.tool_items)
            .finish()
    }
}

impl CodexRuntimeState {
    #[cfg(test)]
    pub(crate) fn active_turn_binding_fixture(
        endpoint: String,
        socket: CodexSocket,
    ) -> crate::provider::ProviderRuntimeBinding {
        let mut state = Self::new(endpoint, "notification-thread".into(), socket, 1);
        state.active_turn_id = Some("notification-turn".into());
        crate::provider::ProviderRuntimeBinding::Codex(CodexRuntimeBinding {
            state,
            selection: CodexRunSelection {
                model: None,
                variant: None,
            },
        })
    }

    pub(super) fn new(
        endpoint: String,
        thread_id: String,
        socket: CodexSocket,
        next_request_id: u64,
    ) -> Self {
        Self {
            endpoint,
            thread_id,
            thread_ready: true,
            reported_model: None,
            read_only_discovery_permissions: false,
            ephemeral: false,
            metadata_only_discovery: false,
            notification_only: false,
            socket,
            #[cfg(unix)]
            output_readiness: None,
            next_request_id,
            buffered_notifications: Vec::new(),
            active_turn_id: None,
            last_completed_turn: None,
            usage_total: None,
            usage_baseline: None,
            native_approval_origin: None,
            unavailable_workspace_sandbox: None,
            turn_tracker: CodexTurnTracker::default(),
            usage_tracker: Default::default(),
            selected_model: None,
            delivered_hidden_base: None,
            running_turn_hidden_context: None,
            running_turn_context_redelivery_due: false,
            authoritative_backfill_gate: CodexAuthoritativeBackfillGate::default(),
            text_items: BTreeMap::new(),
            tool_items: BTreeMap::new(),
            rollout_tools: Default::default(),
            tool_snapshots: Default::default(),
            output_notifier: Default::default(),
            #[cfg(unix)]
            adopted_turn: None,
        }
    }

    pub(super) fn pending(
        endpoint: String,
        thread_id: Option<String>,
        socket: CodexSocket,
        next_request_id: u64,
    ) -> Self {
        let usage_total = thread_id
            .is_none()
            .then(crate::usage_accounting::Usage::zero);
        let mut state = Self::new(
            endpoint,
            thread_id.unwrap_or_default(),
            socket,
            next_request_id,
        );
        state.usage_total = usage_total;
        state.thread_ready = false;
        state
    }

    pub(crate) fn bind_output_ready(
        &mut self,
        run_id: String,
        signal: crate::provider::output_ready::ProviderOutputReadySignal,
    ) {
        self.output_notifier.bind(run_id, signal);
        #[cfg(unix)]
        {
            self.output_readiness = super::output_ready::CodexOutputReadiness::start(
                &self.socket,
                self.output_notifier.clone(),
            );
            if let (Some(readiness), Some((path, offset))) = (
                self.output_readiness.as_ref(),
                self.rollout_tools.path_and_offset(),
            ) {
                readiness.set_rollout_path(path, offset);
            }
        }
    }

    pub(super) fn bind_rollout_path(&mut self, path: std::path::PathBuf) {
        let initial_len = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        self.rollout_tools.bind(path.clone(), initial_len);
        #[cfg(unix)]
        if let Some(readiness) = &self.output_readiness {
            readiness.set_rollout_path(path, initial_len);
        }
    }
    pub(crate) fn acknowledge_output_poll(&self) {
        #[cfg(unix)]
        if let Some(readiness) = &self.output_readiness {
            readiness.polled();
        }
    }

    pub(crate) fn reported_model(&self, selection: &str) -> Option<&str> {
        let requested = super::run_config::normalize_codex_model(selection);
        self.reported_model
            .as_ref()
            .filter(|model| model.matches(requested.as_deref()))
            .map(|model| model.reported.as_str())
    }

    pub(super) fn retain_reported_model_for(&mut self, requested: Option<&str>) {
        if self
            .reported_model
            .as_ref()
            .is_some_and(|model| !model.matches(requested))
        {
            self.reported_model = None;
        }
    }

    pub(super) fn note_reported_model(&mut self, requested: Option<&str>, reported: &str) {
        self.reported_model = (!reported.trim().is_empty()).then(|| CodexReportedModel {
            requested: requested.map(str::to_string),
            reported: reported.trim().to_string(),
        });
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    pub(super) fn observe_context_compaction(&mut self, notification: &CodexNotification) {
        if super::drain::context_compaction_matches_thread(
            notification,
            &self.thread_id,
            self.active_turn_id.as_deref(),
        ) {
            self.delivered_hidden_base = None;
        }
    }

    pub(super) fn observe_buffered_context_compactions(&mut self) -> bool {
        let compacted = self.buffered_notifications.iter().any(|notification| {
            super::drain::context_compaction_matches_thread(
                notification,
                &self.thread_id,
                self.active_turn_id.as_deref(),
            )
        });
        if compacted {
            self.delivered_hidden_base = None;
            // Row 1274: a submission (a steer, or a prompt queued behind the running turn) read
            // the compaction, so the drain never sees it. The running turn's context is owed; a
            // new turn's own delivery clears this when it is remembered.
            if self.active_turn_id.is_some() {
                self.running_turn_context_redelivery_due = true;
            }
        }
        // These events affect the cache only; an idle cleanup must not replay
        // an old compaction after a later prompt delivered a fresh base.
        self.buffered_notifications.retain(|notification| {
            !matches!(notification, CodexNotification::ContextCompacted { .. })
        });
        compacted
    }

    pub(super) fn pending_thread_id(&self) -> Option<&str> {
        (!self.thread_id.trim().is_empty()).then_some(self.thread_id.as_str())
    }

    pub(crate) fn native_resume_turn_accepted(&self) -> bool {
        self.thread_ready && self.active_turn_id.is_some()
    }

    pub(super) fn thread_ready(&self) -> bool {
        self.thread_ready
    }

    pub(super) fn read_only_discovery_permissions(&self) -> bool {
        self.read_only_discovery_permissions
    }

    pub(super) fn set_read_only_discovery_permissions(&mut self, enabled: bool) {
        self.read_only_discovery_permissions = enabled;
    }

    pub(super) fn mark_thread_ready(&mut self, thread_id: impl Into<String>) {
        self.delivered_hidden_base = None;
        self.thread_id = thread_id.into();
        self.thread_ready = true;
    }
}

pub struct CodexRuntimeBinding {
    pub state: CodexRuntimeState,
    pub selection: CodexRunSelection,
}
