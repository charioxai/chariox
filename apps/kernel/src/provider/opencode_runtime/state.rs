use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use crate::terminal::TerminalOutputKind;

use super::super::{OpenCodeEventSubscription, OpenCodeMessage};
use crate::provider::opencode_client::OpenCodeSessionStatus;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodeOutputChunk {
    pub kind: TerminalOutputKind,
    pub merge_key: Option<String>,
    pub bytes: Vec<u8>,
}

pub(in crate::provider) struct OpenCodeEventDrainResult {
    pub chunks: Vec<OpenCodeOutputChunk>,
    pub completions: Vec<OpenCodeAssistantCompletion>,
    pub prompt_completed: bool,
    pub terminal_failure: Option<String>,
    pub explicit_provider_error: bool,
    pub notices: Vec<String>,
    pub resolved_model: Option<String>,
    pub resolved_model_source: Option<&'static str>,
    pub resolved_variant: Option<String>,
    pub resolved_usage_tokens_total: Option<u64>,
    pub model_usage: Vec<crate::provider::ModelTurnUsage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCodeAssistantCompletion {
    pub message_id: String,
    pub completed_at_ms: u64,
}

#[derive(Debug)]
pub(crate) struct OpenCodeRuntimeState {
    pub(super) base_url: String,
    pub(in crate::provider) prompt_client: Option<crate::provider::OpenCodeClient>,
    pub(super) session_id: String,
    pub(super) emitted_text_by_part: BTreeMap<String, String>,
    pub(super) finalized_text_part_ids: BTreeSet<String>,
    // SSE cumulative position is independent of snapshots: HTTP can observe
    // text that is still queued in the event subscription.
    pub(super) streamed_text_by_part: BTreeMap<String, String>,
    pub(super) emitted_tool_summaries: BTreeMap<String, String>,
    pub(in crate::provider) live_text_from_start: bool,
    pub(super) message_roles: BTreeMap<String, String>,
    pub(super) part_kinds: BTreeMap<String, String>,
    pub(super) part_message_ids: BTreeMap<String, String>,
    pub(super) message_parent_ids: BTreeMap<String, Option<String>>,
    pub(super) preexisting_message_ids: BTreeSet<String>,
    pub(super) event_subscription: OpenCodeEventSubscription,
    pub(super) pending_event: Option<crate::provider::OpenCodeEvent>,
    pub(super) last_status: Option<OpenCodeSessionStatus>,
    pub(super) completed_assistant_message_ids: BTreeSet<String>,
    pub(super) active_terminal_assistant_message_id: Option<String>,
    pub(super) active_user_message_id: Option<String>,
    steered_user_message_ids: BTreeSet<String>,
    pub(in crate::provider) native_approval_origin: Option<crate::session::NativeInteractionOrigin>,
    active_prompt_submitted_at: Option<Instant>,
    prompt_submitted_by_run: bool,
    pub(super) session_errors_require_prompt_match: bool,
    unmatched_session_error: Option<String>,
    unmatched_session_error_idle_since: Option<Instant>,
    pub(super) running_tools: super::stuck_tool::RunningTools,
    pub(super) active_prompt_message_usage: BTreeMap<String, crate::provider::ModelTurnUsage>,
    pub(super) active_prompt_usage_dirty: bool,
    adopted_turn: bool,
    adopted_reconcile_pending: bool,
    /// What the person allowed for this conversation, in the kernel's rule form. OpenCode 2
    /// would keep its own "always" for the whole project and beyond this conversation.
    pub(in crate::provider) session_allowed: Vec<serde_json::Value>,
}

impl OpenCodeRuntimeState {
    pub(in crate::provider) fn new(
        base_url: String,
        session_id: String,
        event_subscription: OpenCodeEventSubscription,
    ) -> Self {
        let port = super::stuck_tool::server_port(&base_url).unwrap_or(0);
        Self {
            base_url,
            prompt_client: None,
            session_id,
            emitted_text_by_part: BTreeMap::new(),
            finalized_text_part_ids: BTreeSet::new(),
            streamed_text_by_part: BTreeMap::new(),
            emitted_tool_summaries: BTreeMap::new(),
            live_text_from_start: false,
            message_roles: BTreeMap::new(),
            part_kinds: BTreeMap::new(),
            part_message_ids: BTreeMap::new(),
            message_parent_ids: BTreeMap::new(),
            preexisting_message_ids: BTreeSet::new(),
            event_subscription,
            pending_event: None,
            last_status: None,
            completed_assistant_message_ids: BTreeSet::new(),
            active_terminal_assistant_message_id: None,
            active_user_message_id: None,
            steered_user_message_ids: BTreeSet::new(),
            active_prompt_submitted_at: None,
            prompt_submitted_by_run: false,
            session_errors_require_prompt_match: false,
            unmatched_session_error: None,
            unmatched_session_error_idle_since: None,
            native_approval_origin: None,
            running_tools: super::stuck_tool::RunningTools::new(port),
            active_prompt_message_usage: BTreeMap::new(),
            active_prompt_usage_dirty: false,
            adopted_turn: false,
            adopted_reconcile_pending: false,
            session_allowed: Vec::new(),
        }
    }

    pub(in crate::provider) fn bind_output_ready(
        &self,
        run_id: String,
        signal: crate::provider::output_ready::ProviderOutputReadySignal,
    ) {
        self.event_subscription.output_notifier.bind(run_id, signal);
    }

    /// Follows a tool part: a command OpenCode shows as running is watched
    /// until its part says otherwise.
    pub(super) fn note_tool_part(&mut self, part: &crate::provider::opencode_client::OpenCodePart) {
        // Version 2 reports a command that was ended from outside by itself.
        if crate::provider::opencode::server_access::is_version_2(&self.base_url) {
            return;
        }
        self.running_tools
            .note(part, Instant::now(), crate::session::unix_epoch_ms());
    }

    pub(in crate::provider) fn base_url(&self) -> &str {
        &self.base_url
    }

    pub(in crate::provider) fn session_id(&self) -> &str {
        &self.session_id
    }

    pub(in crate::provider) fn stop(self) {
        self.event_subscription.stop();
    }

    pub(in crate::provider) fn note_prompt_submitted(&mut self, user_message_id: String) {
        self.active_user_message_id = Some(user_message_id);
        self.steered_user_message_ids.clear();
        self.active_terminal_assistant_message_id = None;
        self.active_prompt_submitted_at = Some(Instant::now());
        self.prompt_submitted_by_run = true;
        self.unmatched_session_error = None;
        self.unmatched_session_error_idle_since = None;
        self.active_prompt_message_usage.clear();
        self.active_prompt_usage_dirty = false;
    }

    pub(in crate::provider) fn note_steer_submitted(&mut self, user_message_id: String) {
        self.steered_user_message_ids.insert(user_message_id);
    }

    pub(super) fn matches_prompt_parent(&self, root: Option<&str>, parent: Option<&str>) -> bool {
        root.is_some_and(|root| {
            parent.is_some_and(|parent| {
                root == parent || self.steered_user_message_ids.contains(parent)
            })
        })
    }

    pub(in crate::provider) fn has_submitted_prompt(&self) -> bool {
        self.prompt_submitted_by_run
    }

    pub(in crate::provider) fn has_active_prompt(&self) -> bool {
        self.active_user_message_id.is_some()
    }

    #[cfg(unix)]
    pub(super) fn take_steered_user_message_ids(&mut self) -> BTreeSet<String> {
        std::mem::take(&mut self.steered_user_message_ids)
    }

    #[cfg(unix)]
    pub(super) fn restore_adopted_prompt(
        &mut self,
        active_user_message_id: Option<String>,
        steered_user_message_ids: BTreeSet<String>,
    ) {
        self.active_user_message_id = active_user_message_id;
        self.steered_user_message_ids = steered_user_message_ids;
        self.active_prompt_submitted_at = Some(Instant::now());
        self.prompt_submitted_by_run = true;
        self.adopted_turn = true;
        self.adopted_reconcile_pending = true;
    }

    pub(in crate::provider) fn take_adopted_turn(&mut self) -> bool {
        std::mem::take(&mut self.adopted_turn)
    }

    pub(super) fn take_adopted_reconcile_pending(&mut self) -> bool {
        std::mem::take(&mut self.adopted_reconcile_pending)
    }

    pub(super) fn note_unmatched_session_error(&mut self, message: String) {
        if self.active_user_message_id.is_some() {
            self.unmatched_session_error = Some(message);
        }
    }

    pub(super) fn unmatched_session_error_after_idle_grace(
        &mut self,
        current_user_without_assistant_is_idle: bool,
        grace: Duration,
    ) -> Option<String> {
        if !current_user_without_assistant_is_idle {
            self.unmatched_session_error_idle_since = None;
            return None;
        }
        let message = self.unmatched_session_error.as_ref()?;
        let idle_since = self
            .unmatched_session_error_idle_since
            .get_or_insert_with(Instant::now);
        (idle_since.elapsed() >= grace).then(|| message.clone())
    }

    pub(super) fn active_prompt_has_elapsed(&self, duration: Duration) -> bool {
        self.active_prompt_submitted_at
            .is_some_and(|submitted_at| submitted_at.elapsed() >= duration)
    }

    pub(in crate::provider) fn baseline_existing_messages(&mut self, messages: &[OpenCodeMessage]) {
        self.preexisting_message_ids = messages
            .iter()
            .map(|message| message.info.id.clone())
            .collect();
        for message in messages {
            self.message_roles
                .insert(message.info.id.clone(), message.info.role.clone());
            self.message_parent_ids
                .insert(message.info.id.clone(), message.info.parent_id.clone());
            if message.info.role == "assistant" && message.info.time.completed.is_some() {
                self.completed_assistant_message_ids
                    .insert(message.info.id.clone());
            }
            for part in &message.parts {
                self.part_message_ids
                    .insert(part.id.clone(), part.message_id.clone());
                self.part_kinds.insert(part.id.clone(), part.kind.clone());
            }
        }
    }

    pub(in crate::provider) fn settle_aborted_turn(&mut self, messages: &[OpenCodeMessage]) {
        self.pending_event = None;
        self.session_errors_require_prompt_match = true;
        self.live_text_from_start = false;
        while self.event_subscription.receiver.try_recv().is_ok() {}
        self.emitted_text_by_part.clear();
        self.finalized_text_part_ids.clear();
        self.streamed_text_by_part.clear();
        self.emitted_tool_summaries.clear();
        self.message_roles.clear();
        self.part_kinds.clear();
        self.part_message_ids.clear();
        self.message_parent_ids.clear();
        self.preexisting_message_ids.clear();
        self.completed_assistant_message_ids.clear();
        self.active_user_message_id = None;
        self.steered_user_message_ids.clear();
        self.active_terminal_assistant_message_id = None;
        self.active_prompt_submitted_at = None;
        self.unmatched_session_error = None;
        self.unmatched_session_error_idle_since = None;
        self.running_tools.clear();
        self.active_prompt_message_usage.clear();
        self.active_prompt_usage_dirty = false;
        self.last_status = Some("idle".into());
        self.baseline_existing_messages(messages);
    }

    pub(super) fn message_belongs_to_active_prompt(&self, message_id: &str) -> bool {
        let Some(active_user_message_id) = self.active_user_message_id.as_deref() else {
            return false;
        };
        if self.preexisting_message_ids.contains(message_id) {
            return false;
        }
        self.message_parent_ids
            .get(message_id)
            .and_then(|parent_id| parent_id.as_deref())
            .is_none_or(|parent_id| {
                self.matches_prompt_parent(Some(active_user_message_id), Some(parent_id))
            })
    }

    pub(super) fn record_assistant_message_usage(
        &mut self,
        info: &crate::provider::OpenCodeMessageInfo,
    ) {
        if info.session_id != self.session_id
            || info.role != "assistant"
            || self.preexisting_message_ids.contains(&info.id)
        {
            return;
        }
        if let Some(active_user) = self.active_user_message_id.as_deref() {
            if !self.matches_prompt_parent(Some(active_user), info.parent_id.as_deref()) {
                return;
            }
        } else {
            return;
        }
        if let Some(usage) = info.model_turn_usage() {
            if self.active_prompt_message_usage.get(&info.id) != Some(&usage) {
                self.active_prompt_message_usage
                    .insert(info.id.clone(), usage);
                self.active_prompt_usage_dirty = true;
            }
        }
    }

    pub(super) fn take_changed_prompt_model_usage(
        &mut self,
        prompt_completed: bool,
    ) -> Vec<crate::provider::ModelTurnUsage> {
        let emit = self.active_prompt_usage_dirty
            || (prompt_completed && !self.active_prompt_message_usage.is_empty());
        let usage = if emit {
            let mut by_model: BTreeMap<String, crate::provider::ModelTokenCounts> = BTreeMap::new();
            for usage in self.active_prompt_message_usage.values() {
                let entry = by_model.entry(usage.model.clone()).or_default();
                entry.input_tokens = entry.input_tokens.saturating_add(usage.tokens.input_tokens);
                entry.output_tokens = entry
                    .output_tokens
                    .saturating_add(usage.tokens.output_tokens);
                entry.cached_input_tokens = entry
                    .cached_input_tokens
                    .saturating_add(usage.tokens.cached_input_tokens);
                entry.cache_write_input_tokens = entry
                    .cache_write_input_tokens
                    .saturating_add(usage.tokens.cache_write_input_tokens);
            }
            by_model
                .into_iter()
                .map(|(model, tokens)| crate::provider::ModelTurnUsage { model, tokens })
                .collect()
        } else {
            Vec::new()
        };
        self.active_prompt_usage_dirty = false;
        if prompt_completed {
            self.active_prompt_message_usage.clear();
        }
        usage
    }
}
