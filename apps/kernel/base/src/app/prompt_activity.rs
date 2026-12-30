// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::runtime::workspace_coordinator::{WorkspaceClaimGuard, WorkspaceOperationClaimSnapshot};
use crate::session::{PromptOrigin, PromptQueueItem};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundToolActivity {
    pub name: String,
    pub started_at_ms: u64,
    /// True for providers (Antigravity ACP) that emit no later completion update for background
    /// launches; cleared as soon as the provider resumes turn progress.
    pub ephemeral: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolOutputActivity {
    pub last_output_at_ms: Option<u64>,
    pub last_output_line: Option<String>,
    last_output_fingerprint: Option<(usize, u64)>,
}

#[derive(Debug, Clone, Default)]
pub struct ActivePromptState {
    pub prompt_id: Option<String>,
    pub last_output_at: Option<Instant>,
    pub saw_response_content: bool,
    pub completion_recorded: bool,
    pub settlement_requested: bool,
    // Adapter-local tool state can disappear before process liveness reports exit.
    pub active_tools: BTreeMap<String, crate::provider::ProviderPromptChunk>,
    /// When each open tool in `active_tools` started (unix ms): a later update of the same tool
    /// keeps its first start.
    pub active_tool_started_at_ms: BTreeMap<String, u64>,
    /// Latest non-empty output observed for each open tool in `active_tools`, updated only when
    /// the tool's output actually changes (status-only updates do not reset the quiet clock).
    pub active_tool_output: BTreeMap<String, ToolOutputActivity>,
    /// Background tools/subagents launched inside this open turn (`background: true, finished_at_ms: null`)
    /// until their end arrives or the turn settles.
    pub active_background_tools: BTreeMap<String, BackgroundToolActivity>,
}

impl ActivePromptState {
    pub fn clear_ephemeral_background_tools(&mut self) {
        self.active_background_tools
            .retain(|_, tool| !tool.ephemeral);
    }
    pub fn request_settlement(&mut self) {
        if self.settlement_requested {
            return;
        }
        self.last_output_at = Some(Instant::now());
        self.saw_response_content = true;
        self.settlement_requested = true;
    }

    /// Updates tracked tool state from a provider tool event. Returns `true`
    /// when a tool call newly opened so callers can wake a backed-off resource watch.
    pub fn observe_provider_tool(&mut self, merge_key: Option<&str>, bytes: &[u8]) -> bool {
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
            return false;
        };
        let Some(record) = value.as_object() else {
            return false;
        };
        let Some(status) = provider_tool_record_status(record) else {
            return false;
        };
        let id = ["id", "call_id", "tool_call_id"]
            .into_iter()
            .find_map(|field| record.get(field).and_then(serde_json::Value::as_str))
            .or(merge_key)
            .filter(|id| !id.is_empty());
        let Some(id) = id else {
            return false;
        };
        let mut newly_opened = false;
        match provider_tool_phase(&status) {
            Some(ProviderToolPhase::Open) => {
                // Any new foreground tool step means the provider resumed turn progress, so
                // synthetic ephemeral background entries from earlier steps no longer hold open.
                self.clear_ephemeral_background_tools();
                newly_opened = !self.active_tools.contains_key(id);
                self.active_tool_started_at_ms
                    .entry(id.to_string())
                    .or_insert_with(crate::session::unix_epoch_ms);
                if let Some(output_text) = extract_provider_tool_output_text(record) {
                    let fingerprint = output_text_fingerprint(&output_text);
                    let entry = self.active_tool_output.entry(id.to_string()).or_default();
                    if entry.last_output_fingerprint != Some(fingerprint) {
                        entry.last_output_fingerprint = Some(fingerprint);
                        entry.last_output_at_ms = Some(crate::session::unix_epoch_ms());
                        if let Some(line) = last_non_empty_output_line(&output_text) {
                            entry.last_output_line = Some(line);
                        }
                    }
                }
                self.active_tools.insert(
                    id.to_string(),
                    crate::provider::ProviderPromptChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderTool,
                        merge_key: merge_key.map(str::to_string),
                        bytes:
                            crate::provider_output_policy::output_bounds::bounded_provider_tool_snapshot_bytes(
                                bytes,
                            ),
                    },
                );
            }
            Some(ProviderToolPhase::Ended) => {
                self.active_tools.remove(id);
                self.active_tool_started_at_ms.remove(id);
                self.active_tool_output.remove(id);
            }
            None => {}
        }
        if record.get("background") == Some(&serde_json::Value::Bool(true)) {
            let still_running = record
                .get("finished_at_ms")
                .is_some_and(serde_json::Value::is_null)
                && !is_failed_or_cancelled_tool_status(&status);
            if still_running {
                let name = provider_tool_name(record);
                let started_at_ms = record
                    .get("started_at_ms")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or_else(crate::session::unix_epoch_ms);
                let ephemeral =
                    record.get("ephemeral_background") == Some(&serde_json::Value::Bool(true));
                self.active_background_tools
                    .entry(id.to_string())
                    .and_modify(|existing| {
                        if existing.name == "a tool" && name != "a tool" {
                            existing.name = name.clone();
                        }
                        existing.ephemeral = ephemeral;
                    })
                    .or_insert(BackgroundToolActivity {
                        name,
                        started_at_ms,
                        ephemeral,
                    });
            } else {
                self.active_background_tools.remove(id);
            }
        }
        newly_opened
    }

    fn take_failed_provider_tools(
        &mut self,
        reason: &str,
    ) -> Vec<crate::provider::ProviderPromptChunk> {
        self.active_tool_started_at_ms.clear();
        self.active_tool_output.clear();
        self.active_background_tools.clear();
        std::mem::take(&mut self.active_tools)
            .into_values()
            .map(|mut chunk| {
                // Only valid, bounded provider tool objects enter active_tools.
                let mut payload: serde_json::Value = serde_json::from_slice(&chunk.bytes)
                    .expect("retained provider tool snapshot must be JSON");
                payload["status"] = serde_json::json!("error");
                payload["error"] = serde_json::json!(reason);
                if let Some(state) = payload
                    .get_mut("state")
                    .and_then(serde_json::Value::as_object_mut)
                {
                    state.insert("status".into(), serde_json::json!("error"));
                    state.insert("error".into(), serde_json::json!(reason));
                }
                chunk.bytes =
                    serde_json::to_vec(&payload).expect("provider tool snapshot must encode");
                chunk
            })
            .collect()
    }

    /// The oldest tool the provider is running, by name, and when it started: a turn in a tool
    /// call (or waiting on a background tool/subagent launched during this open turn) is working,
    /// not waiting on its provider.
    pub fn running_tool(&self) -> Option<(String, u64)> {
        if let Some((id, started_at_ms)) = self
            .active_tool_started_at_ms
            .iter()
            .filter(|(id, _)| self.active_tools.contains_key(*id))
            .min_by_key(|(id, started)| (**started, (*id).clone()))
        {
            let name = serde_json::from_slice::<serde_json::Value>(&self.active_tools[id].bytes)
                .ok()
                .and_then(|value| value.as_object().map(provider_tool_name))
                .unwrap_or_else(|| "a tool".to_owned());
            return Some((name, *started_at_ms));
        }
        self.active_background_tools
            .iter()
            .min_by_key(|(id, tool)| (tool.started_at_ms, (*id).clone()))
            .map(|(_, tool)| (tool.name.clone(), tool.started_at_ms))
    }

    /// Last observed output timestamp and redacted last non-empty output line for the currently
    /// running foreground tool (matching [`Self::running_tool`]).
    pub fn running_tool_output(&self) -> (Option<u64>, Option<String>) {
        let Some((id, _)) = self
            .active_tool_started_at_ms
            .iter()
            .filter(|(id, _)| self.active_tools.contains_key(*id))
            .min_by_key(|(id, started)| (**started, (*id).clone()))
        else {
            return (None, None);
        };
        self.active_tool_output
            .get(id)
            .map(|entry| (entry.last_output_at_ms, entry.last_output_line.clone()))
            .unwrap_or((None, None))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn has_active_provider_tools(&self) -> bool {
        !self.active_tools.is_empty()
    }
}

const MAX_STILL_OUTPUT_LINE_CHARS: usize = 160;

/// Extracts the last non-empty line from command or tool output, stripping ANSI escape sequences
/// and control characters, redacting secrets, and bounding length for display in a decision card.
pub fn last_non_empty_output_line(text: &str) -> Option<String> {
    let cleaned = strip_ansi_sequences(text);
    let raw_line = cleaned
        .split(['\n', '\r'])
        .rev()
        .map(sanitize_single_line)
        .find(|line| !line.is_empty())?;
    let redacted = crate::secret_redaction::redact_secrets(&raw_line);
    let trimmed = redacted.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(truncate_chars(trimmed, MAX_STILL_OUTPUT_LINE_CHARS))
}

fn strip_ansi_sequences(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    chars.next();
                    while let Some(next) = chars.next() {
                        if next == '\u{07}' {
                            break;
                        }
                        if next == '\u{1b}' && chars.peek() == Some(&'\\') {
                            chars.next();
                            break;
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        out.push(ch);
    }
    out
}

fn sanitize_single_line(line: &str) -> String {
    line.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect::<String>()
        .trim()
        .to_string()
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let prefix: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

fn output_text_fingerprint(text: &str) -> (usize, u64) {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    (text.len(), hasher.finish())
}

fn extract_provider_tool_output_text(
    record: &serde_json::Map<String, serde_json::Value>,
) -> Option<String> {
    let from_value = |value: &serde_json::Value| -> Option<String> {
        match value {
            serde_json::Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
            serde_json::Value::Object(map) => ["stdout", "stderr", "output", "text"]
                .into_iter()
                .filter_map(|key| map.get(key).and_then(serde_json::Value::as_str))
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n")
                .into_non_empty(),
            serde_json::Value::Array(items) => items
                .iter()
                .filter_map(|item| {
                    item.get("text")
                        .and_then(serde_json::Value::as_str)
                        .or_else(|| {
                            item.get("content")
                                .and_then(|c| c.get("text"))
                                .and_then(serde_json::Value::as_str)
                        })
                })
                .filter(|s| !s.trim().is_empty())
                .collect::<Vec<_>>()
                .join("\n")
                .into_non_empty(),
            _ => None,
        }
    };
    if let Some(text) = record.get("output").and_then(from_value) {
        return Some(text);
    }
    if let Some(state) = record.get("state").and_then(serde_json::Value::as_object) {
        if let Some(text) = state.get("output").and_then(from_value) {
            return Some(text);
        }
        if let Some(text) = state
            .get("metadata")
            .and_then(serde_json::Value::as_object)
            .and_then(|meta| meta.get("output"))
            .and_then(from_value)
        {
            return Some(text);
        }
    }
    if let Some(meta) = record
        .get("metadata")
        .and_then(serde_json::Value::as_object)
    {
        if let Some(text) = ["output", "stdout", "stderr"]
            .into_iter()
            .find_map(|key| meta.get(key).and_then(from_value))
        {
            return Some(text);
        }
    }
    record.get("text").and_then(from_value)
}

trait IntoNonEmpty {
    fn into_non_empty(self) -> Option<String>;
}

impl IntoNonEmpty for String {
    fn into_non_empty(self) -> Option<String> {
        (!self.trim().is_empty()).then_some(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderToolPhase {
    Open,
    Ended,
}

/// A provider tool row's status, lowercased.
pub fn provider_tool_record_status(
    record: &serde_json::Map<String, serde_json::Value>,
) -> Option<String> {
    record
        .get("status")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            record
                .get("state")
                .and_then(serde_json::Value::as_object)
                .and_then(|state| state.get("status"))
                .and_then(serde_json::Value::as_str)
        })
        .map(|status| status.to_ascii_lowercase())
}

/// How a provider tool row's lowercased `status` reads; `None` for a status
/// that says neither.
pub fn provider_tool_phase(status: &str) -> Option<ProviderToolPhase> {
    match status {
        "pending" | "queued" | "started" | "running" | "in_progress" | "in-progress"
        | "inprogress" | "executing" | "waiting" => Some(ProviderToolPhase::Open),
        "completed" | "complete" | "succeeded" | "success" | "error" | "failed" | "declined"
        | "aborted" | "interrupted" | "rejected" | "skipped" | "stopped" | "timeout"
        | "timed_out" | "cancelled" | "canceled" => Some(ProviderToolPhase::Ended),
        _ => None,
    }
}

fn is_failed_or_cancelled_tool_status(status: &str) -> bool {
    matches!(
        status,
        "error"
            | "failed"
            | "declined"
            | "aborted"
            | "interrupted"
            | "rejected"
            | "skipped"
            | "stopped"
            | "timeout"
            | "timed_out"
            | "cancelled"
            | "canceled"
    )
}

fn provider_tool_name(record: &serde_json::Map<String, serde_json::Value>) -> String {
    ["tool", "name", "tool_name", "title"]
        .into_iter()
        .find_map(|field| record.get(field)?.as_str().map(str::to_owned))
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "a tool".to_owned())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveTurnPhase {
    Accepted,
    /// The prompt is with the provider, which is still reading the context.
    AwaitingFirstOutput,
    /// The model reasons before it answers and streams nothing a person can read.
    Thinking,
    Streaming,
    Settling,
}

impl ActiveTurnPhase {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::AwaitingFirstOutput => "awaiting_first_output",
            Self::Thinking => "thinking",
            Self::Streaming => "streaming",
            Self::Settling => "settling",
        }
    }

    fn rank(&self) -> u8 {
        match self {
            Self::Accepted => 0,
            Self::AwaitingFirstOutput => 1,
            Self::Thinking => 2,
            Self::Streaming => 3,
            Self::Settling => 4,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveTurnState {
    pub session_id: String,
    pub agent_id: String,
    pub prompt_id: String,
    pub source_attachment_id: Option<String>,
    pub prompt_origin: Option<PromptOrigin>,
    pub external_observed_id: Option<crate::history::ExternalProviderObservedId>,
    pub provider_run_id: String,
    pub provider: Option<String>,
    pub trace_id: String,
    pub started_at_ms: u64,
    sent_at_ms: Option<u64>,
    pub phase: ActiveTurnPhase,
    pub settling_since_ms: Option<u64>,
    pub settlement_requested: bool,
    // A durable completion failed after authoritative completion was accepted.
    // Unlike assistant-message completion, this allows retry without another
    // provider end event. It belongs to this exact prompt and provider run.
    pub completion_retry_observed_at_ms: Option<u64>,
    completion_retry_attempt: u32,
    thinking_since_ms: Option<u64>,
    thinking_tokens: u64,
    helpers_done_at_ms: Option<u64>,
    first_model_signal_at_ms: Option<u64>,
    first_thought_at_ms: Option<u64>,
    first_sentence_at_ms: Option<u64>,
    context_kept_tokens: Option<u64>,
    context_new_tokens: Option<u64>,
    turn_latency_logged: bool,
}

impl ActiveTurnState {
    pub fn new(
        session_id: String,
        agent_id: String,
        prompt_id: String,
        provider_run_id: String,
    ) -> Self {
        let trace_id = prompt_id.clone();
        Self {
            session_id,
            agent_id,
            prompt_id,
            source_attachment_id: None,
            prompt_origin: None,
            external_observed_id: None,
            provider_run_id,
            provider: None,
            trace_id,
            started_at_ms: crate::session::unix_epoch_ms(),
            sent_at_ms: None,
            phase: ActiveTurnPhase::Accepted,
            settling_since_ms: None,
            settlement_requested: false,
            completion_retry_observed_at_ms: None,
            completion_retry_attempt: 0,
            thinking_since_ms: None,
            thinking_tokens: 0,
            helpers_done_at_ms: None,
            first_model_signal_at_ms: None,
            first_thought_at_ms: None,
            first_sentence_at_ms: None,
            context_kept_tokens: None,
            context_new_tokens: None,
            turn_latency_logged: false,
        }
    }

    pub fn with_provider(mut self, provider: impl Into<String>) -> Self {
        let provider = provider.into();
        if !provider.trim().is_empty() {
            self.provider = Some(provider);
        }
        self
    }

    /// Structured per-turn latency and context-cache counters (numbers only, never text).
    /// Unreported timestamps or counters serialize as `"not known"`, never `0`.
    pub fn turn_latency_fields(&self) -> serde_json::Value {
        let sent_at_ms = self.sent_at_ms.unwrap_or(self.started_at_ms);
        let known_or_unknown = |value: Option<u64>| match value {
            Some(number) => serde_json::Value::from(number),
            None => serde_json::Value::from("not known"),
        };
        let elapsed_or_unknown =
            |at_ms: Option<u64>| known_or_unknown(at_ms.map(|at| at.saturating_sub(sent_at_ms)));
        serde_json::json!({
            "session_id": &self.session_id,
            "agent_id": &self.agent_id,
            "prompt_id": &self.prompt_id,
            "provider_run_id": &self.provider_run_id,
            "provider": self.provider.as_deref().unwrap_or("not known"),
            "sent_at_ms": sent_at_ms,
            "helpers_done_at_ms": known_or_unknown(self.helpers_done_at_ms),
            "helpers_done_ms": elapsed_or_unknown(self.helpers_done_at_ms),
            "first_model_signal_at_ms": known_or_unknown(self.first_model_signal_at_ms),
            "first_model_signal_ms": elapsed_or_unknown(self.first_model_signal_at_ms),
            "first_thought_at_ms": known_or_unknown(self.first_thought_at_ms),
            "first_thought_ms": elapsed_or_unknown(self.first_thought_at_ms),
            "first_sentence_at_ms": known_or_unknown(self.first_sentence_at_ms),
            "first_sentence_ms": elapsed_or_unknown(self.first_sentence_at_ms),
            "context_kept_tokens": known_or_unknown(self.context_kept_tokens),
            "context_new_tokens": known_or_unknown(self.context_new_tokens),
        })
    }

    pub fn with_phase(mut self, phase: ActiveTurnPhase) -> Self {
        self.phase = phase;
        self
    }

    pub fn with_prompt_metadata(mut self, prompt: &PromptQueueItem) -> Self {
        self.source_attachment_id = Some(prompt.source_attachment_id().to_string());
        self.prompt_origin = Some(prompt.prompt_origin());
        self.external_observed_id = prompt.external_observed_id();
        self
    }

    pub fn with_trace_id(mut self, trace_id: impl Into<String>) -> Self {
        let trace_id = trace_id.into();
        if !trace_id.trim().is_empty() {
            self.trace_id = trace_id;
        }
        self
    }
}

#[derive(Clone, Default)]
pub struct ActiveTurnStore {
    inner: Arc<Mutex<BTreeMap<String, ActiveTurnState>>>,
    sentence_splitters: Arc<
        Mutex<
            BTreeMap<
                String,
                (
                    String,
                    crate::device_shared::voice_replies::SentenceSplitter,
                ),
            >,
        >,
    >,
}

impl std::fmt::Debug for ActiveTurnStore {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ActiveTurnStore")
            .field("inner", &self.inner)
            .finish()
    }
}

impl ActiveTurnStore {
    pub fn start(&self, turn: ActiveTurnState) {
        let (turn, replaced) = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let turn = if let Some(existing) = guard.get(&turn.provider_run_id) {
                merge_active_turn_start(existing, turn)
            } else {
                turn
            };
            let replaced_provider_run_ids = guard
                .iter()
                .filter(|&(provider_run_id, existing)| {
                    provider_run_id != &turn.provider_run_id
                        && existing.session_id == turn.session_id
                        && existing.agent_id == turn.agent_id
                })
                .map(|(provider_run_id, _)| provider_run_id.clone())
                .collect::<Vec<_>>();
            let replaced = replaced_provider_run_ids
                .into_iter()
                .filter_map(|provider_run_id| guard.remove(&provider_run_id))
                .collect::<Vec<_>>();
            guard.insert(turn.provider_run_id.clone(), turn.clone());
            (turn, replaced)
        };
        for mut replaced_turn in replaced {
            self.drop_sentence_splitter(&replaced_turn.provider_run_id);
            crate::runtime::process_resources::set_open_tools_for_key(
                &replaced_turn.provider_run_id,
                false,
                false,
            );
            log_turn_latency_once(&mut replaced_turn);
            record_active_turn_clear(replaced_turn);
        }
        {
            let mut splitters = self
                .sentence_splitters
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if splitters
                .get(&turn.provider_run_id)
                .is_some_and(|(prompt_id, _)| prompt_id != &turn.prompt_id)
            {
                splitters.remove(&turn.provider_run_id);
            }
        }
        crate::runtime::process_resources::wake_for_key(&turn.provider_run_id);
        record_active_turn_event(&turn, "active_turn_start", turn.settlement_requested);
    }

    pub fn mark_sent(&self, provider_run_id: &str, at_ms: u64) {
        if let Some(turn) = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(provider_run_id)
        {
            turn.sent_at_ms.get_or_insert(at_ms);
        }
    }

    pub fn mark_helpers_done(&self, provider_run_id: &str, at_ms: u64) {
        if let Some(turn) = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(provider_run_id)
        {
            turn.helpers_done_at_ms.get_or_insert(at_ms);
        }
    }

    pub fn mark_first_model_signal(&self, provider_run_id: &str, at_ms: u64) {
        if let Some(turn) = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(provider_run_id)
        {
            turn.first_model_signal_at_ms.get_or_insert(at_ms);
        }
    }

    pub fn mark_first_thought(&self, provider_run_id: &str, at_ms: u64, tokens: Option<u64>) {
        if let Some(turn) = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(provider_run_id)
        {
            turn.first_model_signal_at_ms.get_or_insert(at_ms);
            turn.first_thought_at_ms.get_or_insert(at_ms);
            if let Some(tokens) = tokens {
                turn.thinking_tokens = turn.thinking_tokens.max(tokens);
            }
            if turn.thinking_since_ms.is_none() {
                turn.thinking_since_ms = Some(at_ms);
            }
        }
    }

    pub fn note_context_usage(
        &self,
        provider_run_id: &str,
        kept_tokens: Option<u64>,
        new_tokens: Option<u64>,
    ) {
        if kept_tokens.is_none() && new_tokens.is_none() {
            return;
        }
        if let Some(turn) = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(provider_run_id)
        {
            if let Some(kept) = kept_tokens {
                turn.context_kept_tokens.get_or_insert(kept);
            }
            if let Some(new) = new_tokens {
                turn.context_new_tokens.get_or_insert(new);
            }
        }
    }

    /// Observes streamed reply text solely to detect when the first complete spoken
    /// sentence arrives. No text is retained once found and no text is ever logged.
    pub fn observe_output_for_first_sentence(
        &self,
        provider_run_id: &str,
        merge_key: Option<&str>,
        bytes: &[u8],
        replaces: bool,
        at_ms: u64,
    ) {
        let Some(prompt_id) = ({
            let guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let turn = guard.get(provider_run_id);
            match turn {
                Some(turn) if turn.first_sentence_at_ms.is_none() => Some(turn.prompt_id.clone()),
                _ => None,
            }
        }) else {
            return;
        };
        let text = String::from_utf8_lossy(bytes);
        let completed_sentence = {
            let mut splitters = self
                .sentence_splitters
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let entry = splitters
                .entry(provider_run_id.to_string())
                .or_insert_with(|| {
                    (
                        prompt_id.clone(),
                        crate::device_shared::voice_replies::SentenceSplitter::default(),
                    )
                });
            if entry.0 != prompt_id {
                *entry = (
                    prompt_id,
                    crate::device_shared::voice_replies::SentenceSplitter::default(),
                );
            }
            let pieces = entry
                .1
                .pieces(&crate::device_shared::voice_replies::ReplyText::chunk(
                    merge_key.map(str::to_owned),
                    text.into_owned(),
                    replaces,
                ));
            let found = pieces.iter().any(|piece| !piece.words(120).is_empty());
            if found {
                splitters.remove(provider_run_id);
            }
            found
        };
        if completed_sentence {
            if let Some(turn) = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_mut(provider_run_id)
            {
                turn.first_model_signal_at_ms.get_or_insert(at_ms);
                turn.first_sentence_at_ms.get_or_insert(at_ms);
            }
        }
    }

    /// Flushes any short reply that ended cleanly without trailing sentence punctuation.
    pub fn flush_first_sentence_on_completion(&self, provider_run_id: &str, at_ms: u64) {
        let has_sentence = {
            let mut splitters = self
                .sentence_splitters
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            splitters
                .remove(provider_run_id)
                .is_some_and(|(_, mut splitter)| {
                    splitter
                        .finish_turn()
                        .iter()
                        .any(|piece| !piece.words(120).is_empty())
                })
        };
        if has_sentence {
            if let Some(turn) = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get_mut(provider_run_id)
            {
                turn.first_model_signal_at_ms.get_or_insert(at_ms);
                turn.first_sentence_at_ms.get_or_insert(at_ms);
            }
        }
    }

    fn drop_sentence_splitter(&self, provider_run_id: &str) {
        self.sentence_splitters
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(provider_run_id);
    }

    pub fn mark_awaiting_first_output(&self, provider_run_id: &str) {
        self.advance_phase(
            provider_run_id,
            ActiveTurnPhase::AwaitingFirstOutput,
            "active_turn_awaiting_first_output",
        );
    }

    /// The model reasons without visible output; `tokens` is the provider's
    /// estimate so far.
    pub fn mark_thinking(&self, provider_run_id: &str, tokens: u64) {
        if let Some(turn) = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(provider_run_id)
        {
            turn.thinking_tokens = turn.thinking_tokens.max(tokens);
            let now_ms = crate::session::unix_epoch_ms();
            turn.first_model_signal_at_ms.get_or_insert(now_ms);
            turn.first_thought_at_ms.get_or_insert(now_ms);
            if turn.phase.rank() < ActiveTurnPhase::Thinking.rank() {
                turn.phase = ActiveTurnPhase::Thinking;
                turn.thinking_since_ms = Some(now_ms);
                record_active_turn_event(turn, "active_turn_thinking", turn.settlement_requested);
            }
        }
    }

    pub fn mark_streaming(&self, provider_run_id: &str) {
        self.advance_phase(
            provider_run_id,
            ActiveTurnPhase::Streaming,
            "active_turn_streaming",
        );
    }

    pub fn mark_settling(&self, provider_run_id: &str) {
        if let Some(turn) = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(provider_run_id)
        {
            let now_ms = crate::session::unix_epoch_ms();
            if turn.phase.rank() < ActiveTurnPhase::Settling.rank() {
                log_long_wait_before_output(turn, now_ms);
                turn.phase = ActiveTurnPhase::Settling;
            }
            log_turn_latency_once(turn);
            turn.settling_since_ms.get_or_insert(now_ms);
            turn.settlement_requested = true;
            record_active_turn_event(turn, "active_turn_mark_settling", true);
        }
    }

    pub fn mark_completion_retry(
        &self,
        provider_run_id: &str,
        prompt_id: &str,
        observed_at_ms: u64,
    ) -> Option<u64> {
        let mut turns = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let turn = turns.get_mut(provider_run_id)?;
        if turn.prompt_id != prompt_id {
            return None;
        }
        turn.completion_retry_observed_at_ms
            .get_or_insert(observed_at_ms);
        turn.completion_retry_attempt = turn.completion_retry_attempt.saturating_add(1);
        Some(crate::durable_state::durable_settlement_retry_delay_ms(
            turn.completion_retry_attempt,
        ))
    }

    fn advance_phase(&self, provider_run_id: &str, phase: ActiveTurnPhase, event: &str) {
        if let Some(turn) = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(provider_run_id)
        {
            if turn.phase.rank() < phase.rank() {
                if phase.rank() > ActiveTurnPhase::Thinking.rank() {
                    log_long_wait_before_output(turn, crate::session::unix_epoch_ms());
                }
                turn.phase = phase;
            }
            record_active_turn_event(turn, event, turn.settlement_requested);
        }
    }

    pub fn clear(&self, provider_run_id: &str) {
        self.drop_sentence_splitter(provider_run_id);
        let removed = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(provider_run_id);
        crate::runtime::process_resources::set_open_tools_for_key(provider_run_id, false, false);
        if let Some(mut turn) = removed {
            log_turn_latency_once(&mut turn);
            record_active_turn_clear(turn);
        }
    }

    pub fn get(&self, provider_run_id: &str) -> Option<ActiveTurnState> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(provider_run_id)
            .cloned()
    }

    pub fn clear_session(&self, session_id: &str) -> usize {
        self.clear_matching(|turn| turn.session_id == session_id)
    }

    pub fn clear_agent(&self, session_id: &str, agent_id: &str) -> usize {
        self.clear_matching(|turn| turn.session_id == session_id && turn.agent_id == agent_id)
    }

    fn clear_matching(&self, mut predicate: impl FnMut(&ActiveTurnState) -> bool) -> usize {
        let removed = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let provider_run_ids = guard
                .iter()
                .filter(|&(_, turn)| predicate(turn))
                .map(|(provider_run_id, _)| provider_run_id.clone())
                .collect::<Vec<_>>();
            provider_run_ids
                .into_iter()
                .filter_map(|provider_run_id| guard.remove(&provider_run_id))
                .collect::<Vec<_>>()
        };
        let removed_count = removed.len();
        for mut turn in removed {
            self.drop_sentence_splitter(&turn.provider_run_id);
            crate::runtime::process_resources::set_open_tools_for_key(
                &turn.provider_run_id,
                false,
                false,
            );
            log_turn_latency_once(&mut turn);
            record_active_turn_clear(turn);
        }
        removed_count
    }

    pub fn snapshot(&self) -> BTreeMap<String, ActiveTurnState> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

/// A turn that waited longer than this before its first visible output says
/// where the time went.
const LONG_WAIT_BEFORE_OUTPUT_MS: u64 = 5_000;

/// Logs, once per turn, how long the provider read the context and how long the
/// model thought before anything a person can read arrived.
fn log_long_wait_before_output(turn: &ActiveTurnState, now_ms: u64) {
    if turn.phase.rank() > ActiveTurnPhase::Thinking.rank() {
        return;
    }
    let waited_ms = now_ms.saturating_sub(turn.started_at_ms);
    if waited_ms < LONG_WAIT_BEFORE_OUTPUT_MS {
        return;
    }
    let reading_context_ms = turn
        .thinking_since_ms
        .unwrap_or(now_ms)
        .saturating_sub(turn.started_at_ms);
    crate::logging::info_with_fields(
        "daemon.turn_latency",
        "turn waited before its first visible output",
        serde_json::json!({
            "session_id": &turn.session_id,
            "agent_id": &turn.agent_id,
            "prompt_id": &turn.prompt_id,
            "provider_run_id": &turn.provider_run_id,
            "waited_ms": waited_ms,
            "reading_context_ms": reading_context_ms,
            "thinking_ms": waited_ms.saturating_sub(reading_context_ms),
            "thinking_tokens": turn.thinking_tokens,
        }),
    );
}

fn log_turn_latency_once(turn: &mut ActiveTurnState) {
    if turn.turn_latency_logged {
        return;
    }
    turn.turn_latency_logged = true;
    crate::logging::info_with_fields(
        "daemon.turn_latency",
        "turn timing",
        turn.turn_latency_fields(),
    );
}

fn record_active_turn_clear(turn: ActiveTurnState) {
    record_active_turn_event(&turn, "active_turn_clear", turn.settlement_requested);
}

fn record_active_turn_event(turn: &ActiveTurnState, event: &str, settlement_requested: bool) {
    crate::debug_trace::record_terminal_turn(
        &turn.session_id,
        event,
        serde_json::json!({
            "agent_id": &turn.agent_id,
            "prompt_id": &turn.prompt_id,
            "source_attachment_id": turn.source_attachment_id.as_deref(),
            "prompt_origin": turn.prompt_origin.map(prompt_origin_label),
            "external_provider": turn.external_observed_id.as_ref().map(|metadata| metadata.provider.as_str()),
            "external_provider_session_id": turn.external_observed_id.as_ref().map(|metadata| metadata.provider_session_id.as_str()),
            "external_provider_turn_id": turn.external_observed_id.as_ref().map(|metadata| metadata.provider_turn_id.as_str()),
            "provider_run_id": &turn.provider_run_id,
            "trace_id": &turn.trace_id,
            "started_at_ms": turn.started_at_ms,
            "phase": turn.phase.as_str(),
            "settlement_requested": settlement_requested,
        }),
    );
}

fn prompt_origin_label(prompt_origin: PromptOrigin) -> &'static str {
    match prompt_origin {
        PromptOrigin::Chariox => "chariox",
        PromptOrigin::External => "external",
        PromptOrigin::CompletionCheck => "completion_check",
        PromptOrigin::Schedule => "schedule",
        PromptOrigin::Http => "http",
        PromptOrigin::Notification => "notification",
    }
}

fn merge_active_turn_start(
    existing: &ActiveTurnState,
    mut incoming: ActiveTurnState,
) -> ActiveTurnState {
    if existing.prompt_id == incoming.prompt_id {
        incoming.started_at_ms = incoming.started_at_ms.min(existing.started_at_ms);
        incoming.sent_at_ms = existing.sent_at_ms.or(incoming.sent_at_ms);
        if existing.trace_id != existing.prompt_id && incoming.trace_id == incoming.prompt_id {
            incoming.trace_id = existing.trace_id.clone();
        }
        if existing.phase.rank() > incoming.phase.rank() {
            incoming.phase = existing.phase.clone();
        }
        incoming.thinking_since_ms = existing.thinking_since_ms;
        incoming.thinking_tokens = existing.thinking_tokens;
        if incoming.provider.is_none() {
            incoming.provider = existing.provider.clone();
        }
        incoming.helpers_done_at_ms = existing.helpers_done_at_ms.or(incoming.helpers_done_at_ms);
        incoming.first_model_signal_at_ms = existing
            .first_model_signal_at_ms
            .or(incoming.first_model_signal_at_ms);
        incoming.first_thought_at_ms = existing
            .first_thought_at_ms
            .or(incoming.first_thought_at_ms);
        incoming.first_sentence_at_ms = existing
            .first_sentence_at_ms
            .or(incoming.first_sentence_at_ms);
        incoming.context_kept_tokens = existing
            .context_kept_tokens
            .or(incoming.context_kept_tokens);
        incoming.context_new_tokens = existing.context_new_tokens.or(incoming.context_new_tokens);
        incoming.turn_latency_logged = existing.turn_latency_logged;
        if incoming.prompt_origin.is_none() {
            incoming.prompt_origin = existing.prompt_origin;
        }
        if incoming.source_attachment_id.is_none() {
            incoming.source_attachment_id = existing.source_attachment_id.clone();
        }
        if incoming.external_observed_id.is_none() {
            incoming.external_observed_id = existing.external_observed_id.clone();
        }
        incoming.settlement_requested |= existing.settlement_requested;
        incoming.settling_since_ms = incoming.settling_since_ms.or(existing.settling_since_ms);
        if existing.completion_retry_observed_at_ms.is_some() {
            incoming.completion_retry_observed_at_ms = existing.completion_retry_observed_at_ms;
            incoming.completion_retry_attempt = existing.completion_retry_attempt;
        }
        if incoming.settlement_requested && incoming.phase.rank() < ActiveTurnPhase::Settling.rank()
        {
            incoming.phase = ActiveTurnPhase::Settling;
        }
    }
    incoming
}

#[derive(Debug, Clone, Default)]
pub struct PromptActivityStore {
    inner: Arc<Mutex<BTreeMap<String, ActivePromptState>>>,
    /// Runs whose output was taken from their program and is not stored yet.
    output_being_stored: Arc<Mutex<BTreeSet<String>>>,
}

/// Output on its way from a program to history. Its turn is not over before this is dropped.
pub struct OutputBeingStored {
    store: PromptActivityStore,
    provider_run_id: String,
}

impl Drop for OutputBeingStored {
    fn drop(&mut self) {
        // The silence that ends a turn begins once its output is stored.
        if let Some(last_output_at) = self
            .store
            .write()
            .get_mut(&self.provider_run_id)
            .and_then(|state| state.last_output_at.as_mut())
        {
            *last_output_at = Instant::now();
        }
        self.store
            .output_being_stored()
            .remove(&self.provider_run_id);
    }
}

impl PromptActivityStore {
    /// Call it under the app lock that took the output, so that no one sees the turn in between.
    pub fn store_output(&self, provider_run_id: &str) -> OutputBeingStored {
        self.output_being_stored()
            .insert(provider_run_id.to_string());
        OutputBeingStored {
            store: self.clone(),
            provider_run_id: provider_run_id.to_string(),
        }
    }

    fn output_being_stored(&self) -> MutexGuard<'_, BTreeSet<String>> {
        self.output_being_stored
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn output_quiet_after_response(&self, provider_run_id: &str, quiet_for: Duration) -> bool {
        !self.output_being_stored().contains(provider_run_id)
            && self.read().get(provider_run_id).is_some_and(|state| {
                state.saw_response_content
                    && state
                        .last_output_at
                        .is_some_and(|last_output_at| last_output_at.elapsed() >= quiet_for)
            })
    }

    pub fn take_failed_provider_tools(
        &self,
        provider_run_id: &str,
        reason: &str,
    ) -> Vec<crate::provider::ProviderPromptChunk> {
        self.write()
            .get_mut(provider_run_id)
            .map(|state| state.take_failed_provider_tools(reason))
            .unwrap_or_default()
    }

    pub fn read(&self) -> MutexGuard<'_, BTreeMap<String, ActivePromptState>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn write(&self) -> MutexGuard<'_, BTreeMap<String, ActivePromptState>> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[derive(Debug, Clone, Default)]
pub struct PromptWorkspaceClaimStore {
    inner: Arc<Mutex<BTreeMap<String, WorkspaceClaimGuard>>>,
}

impl PromptWorkspaceClaimStore {
    pub fn contains(&self, provider_run_id: &str) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(provider_run_id)
    }

    pub fn any_matching(
        &self,
        mut predicate: impl FnMut(&WorkspaceOperationClaimSnapshot) -> bool,
    ) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .any(|claim| {
                claim
                    .snapshot()
                    .is_some_and(|snapshot| predicate(&snapshot))
            })
    }

    pub fn insert(&self, provider_run_id: String, claim: WorkspaceClaimGuard) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(provider_run_id, claim);
    }

    pub fn remove(&self, provider_run_id: &str) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(provider_run_id)
            .is_some()
    }

    pub fn remove_matching(
        &self,
        mut predicate: impl FnMut(&WorkspaceOperationClaimSnapshot) -> bool,
    ) -> usize {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let provider_run_ids = guard
            .iter()
            .filter_map(|(provider_run_id, claim)| {
                claim
                    .snapshot()
                    .filter(|snapshot| predicate(snapshot))
                    .map(|_| provider_run_id.clone())
            })
            .collect::<Vec<_>>();
        let removed = provider_run_ids.len();
        for provider_run_id in provider_run_ids {
            guard.remove(&provider_run_id);
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_settlement_requests_preserve_the_quiet_window() {
        let mut activity = ActivePromptState {
            prompt_id: None,
            last_output_at: None,
            saw_response_content: false,
            completion_recorded: true,
            settlement_requested: false,
            active_tools: BTreeMap::new(),
            active_tool_started_at_ms: Default::default(),
            active_tool_output: Default::default(),
            active_background_tools: Default::default(),
        };

        activity.request_settlement();
        let first_requested_at = activity
            .last_output_at
            .expect("first settlement request should start the quiet window");
        std::thread::sleep(std::time::Duration::from_millis(2));
        activity.request_settlement();

        assert_eq!(activity.last_output_at, Some(first_requested_at));
        assert!(activity.saw_response_content);
        assert!(activity.settlement_requested);
    }

    #[test]
    fn provider_tool_activity_tracks_running_calls_until_their_terminal_update() {
        let mut activity = ActivePromptState {
            prompt_id: None,
            last_output_at: None,
            saw_response_content: true,
            completion_recorded: false,
            settlement_requested: false,
            active_tools: BTreeMap::new(),
            active_tool_started_at_ms: Default::default(),
            active_tool_output: Default::default(),
            active_background_tools: Default::default(),
        };

        activity.observe_provider_tool(
            Some("tool-1"),
            br#"{"id":"tool-1","tool":"bash","status":"running"}"#,
        );
        assert!(activity.has_active_provider_tools());

        activity.observe_provider_tool(
            Some("tool-1"),
            br#"{"id":"tool-1","tool":"bash","status":"timed_out"}"#,
        );
        assert!(!activity.has_active_provider_tools());
    }

    #[test]
    fn active_turn_start_does_not_infer_external_metadata_from_prompt_ids() {
        let turn = ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            "external:codex:thread-1:user-1".to_string(),
            "run-1".to_string(),
        );

        assert_eq!(turn.prompt_origin, None);
        assert_eq!(turn.external_observed_id, None);
    }

    #[test]
    fn completion_retry_is_prompt_bound_preserves_time_and_backs_off() {
        let turns = ActiveTurnStore::default();
        let turn = || {
            ActiveTurnState::new(
                "session".to_string(),
                "agent".to_string(),
                "prompt".to_string(),
                "run".to_string(),
            )
        };
        turns.start(turn());
        assert_eq!(turns.mark_completion_retry("run", "other", 10), None);
        assert_eq!(turns.mark_completion_retry("run", "prompt", 10), Some(100));
        turns.start(turn());
        assert_eq!(turns.mark_completion_retry("run", "prompt", 20), Some(200));
        assert_eq!(
            turns.get("run").unwrap().completion_retry_observed_at_ms,
            Some(10)
        );
        for _ in 0..20 {
            assert!(turns.mark_completion_retry("run", "prompt", 30).unwrap() <= 5_000);
        }
        turns.start(ActiveTurnState::new(
            "session".to_string(),
            "agent".to_string(),
            "replacement".to_string(),
            "run".to_string(),
        ));
        assert_eq!(
            turns.get("run").unwrap().completion_retry_observed_at_ms,
            None
        );
        assert_eq!(turns.mark_completion_retry("run", "prompt", 40), None);
        assert_eq!(
            turns.mark_completion_retry("run", "replacement", 50),
            Some(100)
        );
        turns.clear("run");
        assert_eq!(turns.mark_completion_retry("run", "replacement", 60), None);
    }

    #[test]
    fn active_turn_uses_dispatch_timestamp_and_keeps_it_for_same_run() {
        let prompt = PromptQueueItem::new(
            "prompt-1",
            "attachment-1",
            "agent-1",
            "hello",
            crate::session::PromptStatus::Running,
        );
        let accepted_at_ms = prompt.created_at_ms();
        std::thread::sleep(std::time::Duration::from_millis(10));
        let store = ActiveTurnStore::default();
        let dispatched = ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            prompt.id().to_string(),
            "run-1".to_string(),
        )
        .with_prompt_metadata(&prompt);
        let dispatched_at_ms = dispatched.started_at_ms;
        store.start(dispatched);
        std::thread::sleep(std::time::Duration::from_millis(10));
        store.start(ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            prompt.id().to_string(),
            "run-1".to_string(),
        ));

        let turn = store.get("run-1").expect("turn should remain active");
        assert!(dispatched_at_ms > accepted_at_ms);
        assert_eq!(turn.started_at_ms, dispatched_at_ms);
    }

    #[test]
    fn active_turn_restart_preserves_existing_command_trace() {
        let store = ActiveTurnStore::default();
        store.start(
            ActiveTurnState::new(
                "session-1".to_string(),
                "agent-1".to_string(),
                "prompt-1".to_string(),
                "run-1".to_string(),
            )
            .with_trace_id("trace-1"),
        );
        let started_at_ms = store
            .snapshot()
            .get("run-1")
            .expect("turn should be active")
            .started_at_ms;

        store.start(ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            "prompt-1".to_string(),
            "run-1".to_string(),
        ));

        let turn = store
            .snapshot()
            .remove("run-1")
            .expect("turn should remain active");
        assert_eq!(turn.trace_id, "trace-1");
        assert_eq!(turn.started_at_ms, started_at_ms);
        assert_eq!(turn.phase, ActiveTurnPhase::Accepted);
    }

    #[test]
    fn active_turn_restart_does_not_regress_phase() {
        let store = ActiveTurnStore::default();
        store.start(
            ActiveTurnState::new(
                "session-1".to_string(),
                "agent-1".to_string(),
                "prompt-1".to_string(),
                "run-1".to_string(),
            )
            .with_phase(ActiveTurnPhase::Streaming),
        );

        store.start(
            ActiveTurnState::new(
                "session-1".to_string(),
                "agent-1".to_string(),
                "prompt-1".to_string(),
                "run-1".to_string(),
            )
            .with_phase(ActiveTurnPhase::AwaitingFirstOutput),
        );

        let turn = store
            .snapshot()
            .remove("run-1")
            .expect("turn should remain active");
        assert_eq!(turn.phase, ActiveTurnPhase::Streaming);
    }

    #[test]
    fn active_turn_restart_preserves_prompt_metadata() {
        let store = ActiveTurnStore::default();
        let external_prompt = PromptQueueItem::external_observed_running(
            "codex",
            "session-1",
            "user-1",
            "agent-1",
            "external prompt",
        );
        store.start(
            ActiveTurnState::new(
                "session-1".to_string(),
                "agent-1".to_string(),
                external_prompt.id().to_string(),
                "run-1".to_string(),
            )
            .with_prompt_metadata(&external_prompt),
        );

        store.start(ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            external_prompt.id().to_string(),
            "run-1".to_string(),
        ));

        let turn = store
            .snapshot()
            .remove("run-1")
            .expect("turn should remain active");
        assert_eq!(turn.prompt_origin, Some(PromptOrigin::External));
        let external = turn
            .external_observed_id
            .expect("external metadata should survive restart");
        assert_eq!(external.provider, "codex");
        assert_eq!(external.provider_session_id, "session-1");
        assert_eq!(external.provider_turn_id, "user-1");
    }

    #[test]
    fn active_turn_restart_for_new_prompt_does_not_preserve_old_turn_state() {
        let store = ActiveTurnStore::default();
        let external_prompt = PromptQueueItem::external_observed_running(
            "codex",
            "session-1",
            "user-1",
            "agent-1",
            "external prompt",
        );
        store.start(
            ActiveTurnState::new(
                "session-1".to_string(),
                "agent-1".to_string(),
                external_prompt.id().to_string(),
                "run-1".to_string(),
            )
            .with_prompt_metadata(&external_prompt)
            .with_phase(ActiveTurnPhase::Streaming),
        );
        store.mark_settling("run-1");

        store.start(ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            "prompt-2".to_string(),
            "run-1".to_string(),
        ));

        let turn = store
            .snapshot()
            .remove("run-1")
            .expect("new turn should be active");
        assert_eq!(turn.prompt_id, "prompt-2");
        assert_eq!(turn.trace_id, "prompt-2");
        assert_eq!(turn.phase, ActiveTurnPhase::Accepted);
        assert!(!turn.settlement_requested);
        assert_eq!(turn.prompt_origin, None);
        assert_eq!(turn.external_observed_id, None);
    }

    #[test]
    fn active_turn_start_replaces_prior_turn_for_same_session_agent() {
        let store = ActiveTurnStore::default();
        store.start(ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            "prompt-1".to_string(),
            "run-1".to_string(),
        ));
        store.start(ActiveTurnState::new(
            "session-1".to_string(),
            "agent-2".to_string(),
            "prompt-2".to_string(),
            "run-2".to_string(),
        ));
        store.start(ActiveTurnState::new(
            "session-2".to_string(),
            "agent-1".to_string(),
            "prompt-3".to_string(),
            "run-3".to_string(),
        ));

        store.start(ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            "prompt-4".to_string(),
            "run-4".to_string(),
        ));

        let snapshot = store.snapshot();
        assert!(!snapshot.contains_key("run-1"));
        assert!(snapshot.contains_key("run-2"));
        assert!(snapshot.contains_key("run-3"));
        assert_eq!(
            snapshot.get("run-4").map(|turn| turn.prompt_id.as_str()),
            Some("prompt-4")
        );
    }

    #[test]
    fn active_turn_phase_advances_without_regressing() {
        let store = ActiveTurnStore::default();
        store.start(ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            "prompt-1".to_string(),
            "run-1".to_string(),
        ));

        store.mark_awaiting_first_output("run-1");
        assert_eq!(
            store
                .snapshot()
                .get("run-1")
                .expect("turn should remain active")
                .phase,
            ActiveTurnPhase::AwaitingFirstOutput
        );

        store.mark_streaming("run-1");
        assert_eq!(
            store
                .snapshot()
                .get("run-1")
                .expect("turn should remain active")
                .phase,
            ActiveTurnPhase::Streaming
        );

        store.mark_settling("run-1");
        let settling = store
            .snapshot()
            .remove("run-1")
            .expect("turn should settle");
        assert_eq!(settling.phase, ActiveTurnPhase::Settling);
        assert!(settling.settlement_requested);

        store.mark_streaming("run-1");
        assert_eq!(
            store
                .snapshot()
                .get("run-1")
                .expect("turn should remain settling")
                .phase,
            ActiveTurnPhase::Settling
        );
    }

    #[test]
    fn active_turn_store_clears_by_session_and_agent() {
        let store = ActiveTurnStore::default();
        store.start(ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            "prompt-1".to_string(),
            "run-1".to_string(),
        ));
        store.start(ActiveTurnState::new(
            "session-1".to_string(),
            "agent-2".to_string(),
            "prompt-2".to_string(),
            "run-2".to_string(),
        ));
        store.start(ActiveTurnState::new(
            "session-2".to_string(),
            "agent-1".to_string(),
            "prompt-3".to_string(),
            "run-3".to_string(),
        ));

        assert_eq!(store.clear_agent("session-1", "agent-1"), 1);
        assert!(!store.snapshot().contains_key("run-1"));
        assert!(store.snapshot().contains_key("run-2"));
        assert!(store.snapshot().contains_key("run-3"));

        assert_eq!(store.clear_session("session-1"), 1);
        assert_eq!(
            store.snapshot().keys().cloned().collect::<Vec<_>>(),
            vec!["run-3".to_string()]
        );
    }

    #[test]
    fn active_turn_store_get_reads_without_clearing() {
        let store = ActiveTurnStore::default();
        store.start(ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            "prompt-1".to_string(),
            "run-1".to_string(),
        ));

        let turn = store.get("run-1").expect("active turn should be readable");

        assert_eq!(turn.prompt_id, "prompt-1");
        assert!(store.snapshot().contains_key("run-1"));
    }

    #[test]
    fn ephemeral_background_tools_clear_on_progress_while_explicit_background_stays_open() {
        let mut activity = ActivePromptState::default();
        // Antigravity ACP background launch: ephemeral_background=true, finished_at_ms=null.
        let agy_bg = serde_json::to_vec(&serde_json::json!({
            "id": "call-agy-1",
            "tool": "invoke_subagent",
            "status": "completed",
            "background": true,
            "ephemeral_background": true,
            "started_at_ms": 1_000,
            "finished_at_ms": null,
        }))
        .unwrap();
        activity.observe_provider_tool(Some("antigravity-tool:call-agy-1"), &agy_bg);
        assert_eq!(
            activity.running_tool(),
            Some(("invoke_subagent".to_string(), 1_000)),
            "ephemeral background tool suppresses stall while provider waits silently"
        );

        // Resuming turn progress clears ephemeral Antigravity background tools.
        activity.clear_ephemeral_background_tools();
        assert_eq!(
            activity.running_tool(),
            None,
            "resuming turn progress must clear ephemeral background tools so later stalls are detected"
        );

        // Re-add an ephemeral background tool plus a Claude-style explicit background tool
        // (ephemeral_background absent) that will report a real finished_at_ms on completion.
        activity.observe_provider_tool(Some("antigravity-tool:call-agy-1"), &agy_bg);
        let claude_bg = serde_json::to_vec(&serde_json::json!({
            "id": "call-claude-1",
            "tool": "Bash",
            "status": "completed",
            "background": true,
            "started_at_ms": 2_000,
            "finished_at_ms": null,
        }))
        .unwrap();
        activity.observe_provider_tool(Some("claude-tool:call-claude-1"), &claude_bg);

        // Opening a new foreground tool clears only the ephemeral entry.
        let fg_open = serde_json::to_vec(&serde_json::json!({
            "id": "call-fg-1",
            "tool": "read_file",
            "status": "in-progress",
            "started_at_ms": 3_000,
        }))
        .unwrap();
        activity.observe_provider_tool(Some("call-fg-1"), &fg_open);
        assert!(!activity.active_background_tools.contains_key("call-agy-1"));
        assert!(activity
            .active_background_tools
            .contains_key("call-claude-1"));

        // Completing the foreground tool falls back to the still-open Claude background task.
        let fg_done = serde_json::to_vec(&serde_json::json!({
            "id": "call-fg-1",
            "tool": "read_file",
            "status": "completed",
            "started_at_ms": 3_000,
        }))
        .unwrap();
        activity.observe_provider_tool(Some("call-fg-1"), &fg_done);
        assert_eq!(activity.running_tool(), Some(("Bash".to_string(), 2_000)));
    }

    #[test]
    fn row2548_tool_output_tracks_last_line_redacts_secrets_and_ignores_unchanged_updates() {
        let mut activity = ActivePromptState::default();
        let initial = serde_json::to_vec(&serde_json::json!({
            "id": "call-1",
            "tool": "bash",
            "status": "running",
            "output": "step 1\n\u{1b}[32mVERDICT: PASS\u{1b}[0m\n\n",
        }))
        .unwrap();
        activity.observe_provider_tool(Some("call-1"), &initial);
        let (first_at, first_line) = activity.running_tool_output();
        assert!(first_at.is_some());
        assert_eq!(first_line.as_deref(), Some("VERDICT: PASS"));

        // Re-emitting the exact same output or a status-only update must not advance last_output_at_ms.
        std::thread::sleep(std::time::Duration::from_millis(5));
        activity.observe_provider_tool(Some("call-1"), &initial);
        let status_only = serde_json::to_vec(&serde_json::json!({
            "id": "call-1",
            "tool": "bash",
            "status": "running",
        }))
        .unwrap();
        activity.observe_provider_tool(Some("call-1"), &status_only);
        assert_eq!(activity.running_tool_output().0, first_at);
        assert_eq!(
            activity.running_tool_output().1.as_deref(),
            Some("VERDICT: PASS")
        );

        // New output updates both the timestamp and the last line, redacting secrets.
        std::thread::sleep(std::time::Duration::from_millis(5));
        let updated = serde_json::to_vec(&serde_json::json!({
            "id": "call-1",
            "tool": "bash",
            "status": "running",
            "output": "step 1\ntoken=ghp_1234567890abcdef1234567890abcdef1234",
        }))
        .unwrap();
        activity.observe_provider_tool(Some("call-1"), &updated);
        let (second_at, second_line) = activity.running_tool_output();
        assert!(second_at.unwrap() >= first_at.unwrap());
        let line = second_line.expect("redacted line present");
        assert!(
            !line.contains("ghp_1234567890abcdef1234567890abcdef1234"),
            "secret must be redacted from last output line: {line}"
        );

        // Ending the tool clears its tracked output state.
        let ended = serde_json::to_vec(&serde_json::json!({
            "id": "call-1",
            "tool": "bash",
            "status": "completed",
        }))
        .unwrap();
        activity.observe_provider_tool(Some("call-1"), &ended);
        assert_eq!(activity.running_tool_output(), (None, None));
    }

    #[test]
    fn turn_latency_records_sent_helpers_model_thought_sentence_and_context_without_words() {
        let store = ActiveTurnStore::default();
        let mut turn = ActiveTurnState::new(
            "session-1".to_string(),
            "agent-1".to_string(),
            "prompt-1".to_string(),
            "run-1".to_string(),
        )
        .with_provider("claude");
        turn.started_at_ms = 1_000_000;
        store.start(turn);

        // Helpers finishing alone must not count as a sign from the model.
        store.mark_helpers_done("run-1", 1_000_220);
        let after_helpers = store.get("run-1").unwrap().turn_latency_fields();
        assert_eq!(after_helpers["sent_at_ms"], 1_000_000);
        assert_eq!(after_helpers["helpers_done_at_ms"], 1_000_220);
        assert_eq!(after_helpers["helpers_done_ms"], 220);
        assert_eq!(after_helpers["first_model_signal_at_ms"], "not known");
        assert_eq!(after_helpers["first_model_signal_ms"], "not known");
        assert_eq!(after_helpers["first_thought_at_ms"], "not known");
        assert_eq!(after_helpers["first_sentence_at_ms"], "not known");
        assert_eq!(after_helpers["context_kept_tokens"], "not known");
        assert_eq!(after_helpers["context_new_tokens"], "not known");

        // Model signal, thought, context breakdown, and streamed first sentence.
        store.mark_first_model_signal("run-1", 1_000_600);
        store.mark_first_thought("run-1", 1_000_950, Some(42));
        store.note_context_usage("run-1", Some(18_400), Some(640));
        // Partial text without sentence end must not stamp first_sentence yet.
        store.observe_output_for_first_sentence(
            "run-1",
            Some("blk-1"),
            b"SecretPhraseOne still streaming",
            false,
            1_001_200,
        );
        assert_eq!(
            store.get("run-1").unwrap().turn_latency_fields()["first_sentence_at_ms"],
            "not known"
        );
        // Completing the first sentence stamps first_sentence once.
        store.observe_output_for_first_sentence(
            "run-1",
            Some("blk-1"),
            b". NextSecretWord",
            false,
            1_001_450,
        );
        // Later updates must not overwrite already-captured first milestones.
        store.mark_helpers_done("run-1", 1_002_000);
        store.mark_first_model_signal("run-1", 1_002_100);
        store.mark_first_thought("run-1", 1_002_200, Some(99));
        store.observe_output_for_first_sentence(
            "run-1",
            Some("blk-1"),
            b" more text. ",
            false,
            1_002_300,
        );
        store.note_context_usage("run-1", Some(999), Some(111));

        let fields = store.get("run-1").unwrap().turn_latency_fields();
        assert_eq!(fields["provider"], "claude");
        assert_eq!(fields["sent_at_ms"], 1_000_000);
        assert_eq!(fields["helpers_done_at_ms"], 1_000_220);
        assert_eq!(fields["helpers_done_ms"], 220);
        assert_eq!(fields["first_model_signal_at_ms"], 1_000_600);
        assert_eq!(fields["first_model_signal_ms"], 600);
        assert_eq!(fields["first_thought_at_ms"], 1_000_950);
        assert_eq!(fields["first_thought_ms"], 950);
        assert_eq!(fields["first_sentence_at_ms"], 1_001_450);
        assert_eq!(fields["first_sentence_ms"], 1_450);
        assert_eq!(fields["context_kept_tokens"], 18_400);
        assert_eq!(fields["context_new_tokens"], 640);

        let serialized = fields.to_string();
        assert!(!serialized.contains("SecretPhraseOne"));
        assert!(!serialized.contains("NextSecretWord"));
    }

    #[test]
    fn turn_latency_uses_not_known_for_missing_values_and_keeps_measured_zero() {
        let store = ActiveTurnStore::default();
        let mut turn = ActiveTurnState::new(
            "session-2".to_string(),
            "agent-2".to_string(),
            "prompt-2".to_string(),
            "run-2".to_string(),
        )
        .with_provider("codex");
        turn.started_at_ms = 2_000_000;
        store.start(turn);

        // Short reply with no punctuation completes on turn flush; explicit 0 cache read is kept as 0.
        store.mark_first_model_signal("run-2", 2_000_300);
        store.note_context_usage("run-2", Some(0), Some(4_200));
        store.observe_output_for_first_sentence("run-2", Some("m-1"), b"Done", false, 2_000_400);
        assert_eq!(
            store.get("run-2").unwrap().turn_latency_fields()["first_sentence_at_ms"],
            "not known"
        );
        store.flush_first_sentence_on_completion("run-2", 2_000_500);

        let fields = store.get("run-2").unwrap().turn_latency_fields();
        assert_eq!(fields["provider"], "codex");
        assert_eq!(fields["helpers_done_at_ms"], "not known");
        assert_eq!(fields["helpers_done_ms"], "not known");
        assert_eq!(fields["first_model_signal_ms"], 300);
        assert_eq!(fields["first_thought_at_ms"], "not known");
        assert_eq!(fields["first_thought_ms"], "not known");
        assert_eq!(fields["first_sentence_at_ms"], 2_000_500);
        assert_eq!(fields["first_sentence_ms"], 500);
        assert_eq!(fields["context_kept_tokens"], 0);
        assert_eq!(fields["context_new_tokens"], 4_200);
        assert!(!fields.to_string().contains("Done"));
    }
}
