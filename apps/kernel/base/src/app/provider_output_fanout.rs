// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::agent::AgentServiceStore;
use crate::app::ActiveTurnStore;
use crate::app::DaemonApp;
use crate::attachment::AttachmentServiceStore;
use crate::history::{OperationalHistoryStore, SessionHistoryEntry};
use crate::provider::ProviderProcessServiceStore;
use crate::provider_output_policy::output_bounds::{
    bounded_terminal_output_bytes, should_log_provider_output_truncation,
    terminal_output_delta_bytes, MAX_PROVIDER_OUTPUT_RECORD_BYTES,
};
use crate::provider_output_policy::tool_history::{
    bounded_history_entry, is_unread_output_history_entry,
};
use crate::runtime::prompt_state::PromptStateOwner;
use crate::session::SessionStateStore;
use crate::terminal::{
    RuntimeNoticeRecord, TerminalOutputKind, TerminalOutputRecord, TerminalStreamStore,
};
pub struct ProviderOutputFanout {
    provider_store: ProviderProcessServiceStore,
    provider_run_projection: crate::runtime::projection::ProviderRunProjectionStore,
    prompt_state_owner: PromptStateOwner,
    active_turns: ActiveTurnStore,
    agent_store: AgentServiceStore,
    attachment_store: AttachmentServiceStore,
    session_store: SessionStateStore,
    operational_history_store: OperationalHistoryStore,
    archive_enabled: bool,
    terminal: TerminalStreamStore,
    metaagent_trace_subscriptions: crate::runtime::metaagent_trace::MetaagentTraceSubscriptionStore,
    voice_replies: std::sync::Arc<crate::device_shared::voice_replies::ReplyListeners>,
    call_agent_flags: crate::app::upper_services::CallAgentFlagsFn,
}

/// Where `ProviderOutputFanout::append_history_entry` stored a row.
/// How an output is kept in history.
#[derive(Clone, Copy)]
enum HistoryRow<'a> {
    /// A row of its own.
    Append,
    Leased(&'a str),
    /// One row per merge key, which holds this text and keeps its place.
    ReplaceWith(&'a str),
}

enum StoredHistoryRow {
    Appended(u64),
    /// It replaced the row stored before under its merge key, which keeps its sequence.
    Replaced,
    /// It took the place of a background call's row in this earlier prompt's
    /// turn (see `OperationalHistoryStore::keep_background_tool_row_in_its_turn`).
    KeptInTurnOf(ActivePromptTranscriptMetadata),
    NotStored,
}

#[derive(Debug, Clone, Default)]
struct ActivePromptTranscriptMetadata {
    prompt_id: Option<String>,
    prompt_origin: Option<crate::session::PromptOrigin>,
    source_attachment_id: Option<String>,
}

impl ProviderOutputFanout {
    pub fn new(app: &DaemonApp) -> Self {
        Self {
            provider_store: app.providers.clone(),
            provider_run_projection: app.provider_run_projection.clone(),
            prompt_state_owner: app.prompt_state_owner(),
            active_turns: app.active_turn_store(),
            agent_store: app.agents.clone(),
            attachment_store: app.attachments.clone(),
            session_store: app.sessions.clone(),
            operational_history_store: app.operational_history_store(),
            archive_enabled: app.history_archive_enabled(),
            terminal: app.terminal.clone(),
            metaagent_trace_subscriptions: app.metaagent_trace_subscription_store(),
            voice_replies: std::sync::Arc::clone(&app.voice_replies),
            call_agent_flags: std::sync::Arc::clone(&app.call_agent_flags),
        }
    }

    pub fn fail_pending_tools(
        &self,
        activity: &crate::app::PromptActivityStore,
        session_id: &str,
        provider_run_id: &str,
        reason: &str,
    ) {
        let recipients = self
            .attachment_store
            .list_session_attachment_ids(session_id);
        for chunk in activity.take_failed_provider_tools(provider_run_id, reason) {
            self.fan_out(
                session_id,
                provider_run_id,
                chunk.kind,
                chunk.merge_key,
                recipients.clone(),
                &chunk.bytes,
            );
        }
    }

    pub fn fan_out(
        &self,
        session_id: &str,
        provider_run_id: &str,
        kind: TerminalOutputKind,
        merge_key: Option<String>,
        recipient_attachment_ids: Vec<String>,
        bytes: &[u8],
    ) -> TerminalOutputRecord {
        let provider_run = self.provider_store.get_run(provider_run_id).ok();
        let agent_id = provider_run
            .as_ref()
            .and_then(|run| run.agent_instance_id().map(str::to_string));
        self.fan_out_for_agent(
            session_id,
            provider_run_id,
            agent_id.as_deref(),
            kind,
            merge_key,
            recipient_attachment_ids,
            bytes,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing fan_out_for_agent operation signature and explicit context arguments"
    )]
    pub fn fan_out_for_agent(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: Option<&str>,
        kind: TerminalOutputKind,
        merge_key: Option<String>,
        recipient_attachment_ids: Vec<String>,
        bytes: &[u8],
    ) -> TerminalOutputRecord {
        self.fan_out_stored(
            session_id,
            provider_run_id,
            agent_id,
            kind,
            merge_key,
            recipient_attachment_ids,
            bytes,
            HistoryRow::Append,
            false,
        )
        .expect("only a leased answer requires a history receipt")
    }

    /// A reply streamed as it is written: clients get `delta`, while one
    /// stored row under `merge_key` holds `text`, everything so far, and is
    /// replaced in place as it grows. A reload therefore shows the reply once.
    pub fn fan_out_live_reply(
        &self,
        session_id: &str,
        provider_run_id: &str,
        merge_key: String,
        recipient_attachment_ids: Vec<String>,
        delta: &str,
        text: &str,
    ) {
        self.fan_out_live_row(
            session_id,
            provider_run_id,
            merge_key,
            recipient_attachment_ids,
            delta,
            text,
            false,
        );
    }

    /// The finished text of a reply streamed live: it replaces the row under
    /// `merge_key` on every client and in history, so the row ends as exactly
    /// this text whatever the stream showed.
    pub fn fan_out_live_reply_replacement(
        &self,
        session_id: &str,
        provider_run_id: &str,
        merge_key: String,
        recipient_attachment_ids: Vec<String>,
        text: &str,
    ) {
        self.fan_out_live_row(
            session_id,
            provider_run_id,
            merge_key,
            recipient_attachment_ids,
            text,
            text,
            true,
        );
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "The fan-out context arguments plus the live row's text"
    )]
    fn fan_out_live_row(
        &self,
        session_id: &str,
        provider_run_id: &str,
        merge_key: String,
        recipient_attachment_ids: Vec<String>,
        sent: &str,
        stored: &str,
        replaces: bool,
    ) {
        let agent_id = self
            .provider_store
            .get_run(provider_run_id)
            .ok()
            .and_then(|run| run.agent_instance_id().map(str::to_string));
        self.fan_out_stored(
            session_id,
            provider_run_id,
            agent_id.as_deref(),
            TerminalOutputKind::ProviderOutput,
            Some(merge_key),
            recipient_attachment_ids,
            sent.as_bytes(),
            HistoryRow::ReplaceWith(stored),
            replaces,
        )
        .expect("only a leased answer requires a history receipt");
    }

    pub(super) fn fan_out_projection(
        &self,
        session_id: &str,
        run: &str,
        agent: &str,
        chunk: &crate::transport::relay_peer::RelayProjectedOutputChunk,
        recipients: Vec<String>,
        event_id: &str,
    ) -> Result<(), crate::error::DaemonError> {
        let history = if chunk.kind == TerminalOutputKind::ProviderOutput {
            HistoryRow::Leased(event_id)
        } else {
            HistoryRow::Append
        };
        self.fan_out_stored(
            session_id,
            run,
            Some(agent),
            chunk.kind.clone(),
            chunk.merge_key.clone(),
            recipients,
            &chunk.bytes,
            history,
            false,
        )
        .map(drop)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "The fan-out context arguments plus how the output is stored"
    )]
    fn fan_out_stored(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: Option<&str>,
        kind: TerminalOutputKind,
        merge_key: Option<String>,
        recipient_attachment_ids: Vec<String>,
        bytes: &[u8],
        history: HistoryRow<'_>,
        replaces: bool,
    ) -> Result<TerminalOutputRecord, crate::error::DaemonError> {
        // The words of a phone call stay out of the Room (row 1967).
        let prompt = agent_id.and_then(|agent_id| {
            let session = self.session_store.get_session(session_id).ok()?;
            self.prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
        });
        let kept = crate::boundary_helpers::room_keeps_with_call_flags(
            &*self.call_agent_flags,
            session_id,
            agent_id,
            prompt.as_ref(),
            &kind,
            bytes,
        )
        .unwrap_or_default();
        let bytes: &[u8] = &kept;
        let delta_bytes = terminal_output_delta_bytes(
            session_id,
            provider_run_id,
            agent_id,
            &kind,
            &merge_key,
            bytes,
        );
        // A replacement is a row's whole text: it goes out whole, in records
        // of the bounded size (see `live_record_pieces`).
        let bounded_bytes = if replaces {
            delta_bytes.clone()
        } else {
            bounded_terminal_output_bytes(&kind, &delta_bytes)
        };
        if bounded_bytes.len() < delta_bytes.len() {
            let kind_label = format!("{kind:?}");
            if let Some(suppressed_logs) = should_log_provider_output_truncation(
                session_id,
                provider_run_id,
                agent_id,
                &kind_label,
                delta_bytes.len(),
            ) {
                crate::logging::warn_with_fields(
                    "daemon.provider_output",
                    "truncated oversized provider terminal output",
                    serde_json::json!({
                        "session_id": session_id,
                        "provider_run_id": provider_run_id,
                        "agent_id": agent_id,
                        "kind": kind_label,
                        "original_bytes": delta_bytes.len(),
                        "bounded_bytes": bounded_bytes.len(),
                        "omitted_bytes": delta_bytes.len().saturating_sub(bounded_bytes.len()),
                        "suppressed_logs": suppressed_logs,
                    }),
                );
            }
        }
        if bounded_bytes.is_empty() {
            return Ok(TerminalOutputRecord {
                record_id: None,
                sequence: None,
                sequence_end: None,
                sequence_byte_lengths: Vec::new(),
                timestamp_ms: crate::session::unix_epoch_ms(),
                session_id: session_id.to_string(),
                provider_run_id: provider_run_id.to_string(),
                agent_id: agent_id.map(str::to_string),
                prompt_id: None,
                prompt_origin: None,
                source_attachment_id: None,
                kind,
                merge_key,
                recipient_attachment_ids: Vec::new(),
                pending_recipient_attachment_ids: Vec::new(),
                bytes: Vec::new(),
                external_observation_metadata: None,
                replaces: false,
                continues_replacement: false,
            });
        }
        let mut prompt_metadata =
            self.active_prompt_transcript_metadata_for_agent(session_id, agent_id);
        let recipient_attachment_ids = if kind == TerminalOutputKind::ProviderTerminal {
            self.agent_owner_recipient_attachment_ids(agent_id, recipient_attachment_ids)
        } else {
            let recipient_attachment_ids = self.agent_trace_recipient_attachment_ids(
                session_id,
                agent_id,
                recipient_attachment_ids,
            );
            self.with_metaagent_trace_recipient_ids(session_id, agent_id, recipient_attachment_ids)
        };
        // History first, so the live record carries its history sequence.
        let mut sequence = None;
        if kind != TerminalOutputKind::PromptEcho && kind != TerminalOutputKind::ProviderTerminal {
            let text = String::from_utf8_lossy(&bounded_bytes).into_owned();
            if kind == TerminalOutputKind::ProviderReasoning {
                if let Some(agent_id) = agent_id {
                    self.record_workflow_thinking_trace(
                        session_id,
                        provider_run_id,
                        agent_id,
                        text.clone(),
                    );
                }
            }
            let text = match history {
                HistoryRow::Append | HistoryRow::Leased(_) => text,
                HistoryRow::ReplaceWith(text) => text.to_string(),
            };
            let entry = SessionHistoryEntry::provider_output(
                session_id,
                provider_run_id,
                agent_id,
                kind.clone(),
                merge_key.clone(),
                text,
            )
            .with_prompt_origin(prompt_metadata.prompt_origin)
            .with_source_attachment_id(prompt_metadata.source_attachment_id.clone());
            let stored = match history {
                HistoryRow::Append => self.append_history_entry(session_id, entry),
                HistoryRow::Leased(id) => {
                    let entry = bounded_history_entry(entry).ok_or_else(|| {
                        crate::error::DaemonError::SessionHistoryFailed {
                            session_id: Some(session_id.to_owned()),
                            operation: "save leased answer",
                            message: "The answer could not be stored. The worker retains it."
                                .into(),
                        }
                    })?;
                    let context = self.history_context(&entry);
                    let event = self
                        .operational_history_store
                        .append_leased_answer(id, &entry, context)?;
                    self.note_appended_entry(session_id, &entry, &event)
                }
                HistoryRow::ReplaceWith(_) => self.replace_history_row(session_id, entry),
            };
            match stored {
                StoredHistoryRow::Appended(appended) => sequence = Some(appended),
                // The row stays in its launching prompt's turn, and so does the live record.
                StoredHistoryRow::KeptInTurnOf(launch) => prompt_metadata = launch,
                StoredHistoryRow::Replaced | StoredHistoryRow::NotStored => {}
            }
        }
        if let (TerminalOutputKind::ProviderOutput, Some(agent_id)) = (&kind, agent_id) {
            // Row 1248: read aloud as it is written.
            self.voice_replies.publish_for_prompt(
                session_id,
                agent_id,
                prompt_metadata.prompt_id.as_deref(),
                merge_key.as_deref(),
                &delta_bytes,
                replaces,
            );
        }
        let notify_trace = kind != TerminalOutputKind::ProviderTerminal;
        let recipient_attachment_ids: std::sync::Arc<[String]> = recipient_attachment_ids.into();
        let pieces = if replaces {
            live_record_pieces(&bounded_bytes)
        } else {
            vec![bounded_bytes]
        };
        let outputs = pieces
            .into_iter()
            .enumerate()
            .map(|(index, bytes)| crate::terminal::TerminalOutputAppend {
                session_id: session_id.to_string(),
                provider_run_id: provider_run_id.to_string(),
                agent_id: agent_id.map(str::to_string),
                prompt_id: prompt_metadata.prompt_id.clone(),
                prompt_origin: prompt_metadata.prompt_origin,
                source_attachment_id: prompt_metadata.source_attachment_id.clone(),
                kind: kind.clone(),
                merge_key: merge_key.clone(),
                sequence: if index == 0 { sequence } else { None },
                recipient_attachment_ids: recipient_attachment_ids.clone(),
                bytes,
                replaces: replaces && index == 0,
                continues_replacement: replaces && index > 0,
            })
            .collect();
        let record = self
            .terminal
            .fan_out_outputs(outputs)
            .into_iter()
            .next()
            .expect("an output yields a record");
        if notify_trace {
            self.notify_metaagent_trace_activity(session_id, agent_id);
        }
        Ok(record)
    }

    fn active_prompt_transcript_metadata_for_agent(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
    ) -> ActivePromptTranscriptMetadata {
        let Some(agent_id) = agent_id else {
            return ActivePromptTranscriptMetadata::default();
        };
        self.session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| {
                self.prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
            })
            .map(|prompt| ActivePromptTranscriptMetadata {
                prompt_id: Some(prompt.id().to_string()),
                prompt_origin: Some(prompt.prompt_origin()),
                source_attachment_id: Some(prompt.source_attachment_id().to_string()),
            })
            .unwrap_or_default()
    }

    fn record_workflow_thinking_trace(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        message: String,
    ) {
        let workflow_node_run_id = self
            .session_store
            .get_session(session_id)
            .ok()
            .and_then(|session| {
                self.prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
            })
            .and_then(|prompt| prompt.workflow_node_run_id().map(str::to_string));
        let Some(workflow_node_run_id) = workflow_node_run_id else {
            return;
        };
        if let Err(error) = self
            .session_store
            .record_workflow_node_thinking_trace_for_node_run(
                session_id,
                &workflow_node_run_id,
                message,
            )
        {
            crate::logging::warn_with_fields(
                "daemon.workflow",
                "failed to record workflow thinking trace",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "agent_id": agent_id,
                    "workflow_node_run_id": workflow_node_run_id,
                    "error": error.to_string(),
                }),
            );
        }
    }

    pub fn record_notice(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) -> RuntimeNoticeRecord {
        self.record_notice_with_kind(
            session_id,
            provider_run_id,
            recipient_attachment_ids,
            crate::history::RuntimeNoticeKind::Status,
            message,
        )
    }

    pub fn record_notice_with_kind(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        notice_kind: crate::history::RuntimeNoticeKind,
        message: impl Into<String>,
    ) -> RuntimeNoticeRecord {
        let message = message.into();
        let agent_id = provider_run_id.and_then(|run_id| {
            self.provider_store
                .get_run(run_id)
                .ok()
                .and_then(|run| run.agent_instance_id().map(str::to_string))
        });
        self.record_notice_for_agent_with_kind(
            session_id,
            provider_run_id,
            agent_id.as_deref(),
            recipient_attachment_ids,
            notice_kind,
            message,
        )
    }

    pub fn record_notice_for_agent(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) -> RuntimeNoticeRecord {
        self.record_notice_for_agent_with_kind(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            crate::history::RuntimeNoticeKind::Status,
            message,
        )
    }

    pub fn record_notice_for_agent_with_kind(
        &self,
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        notice_kind: crate::history::RuntimeNoticeKind,
        message: impl Into<String>,
    ) -> RuntimeNoticeRecord {
        let message = message.into();
        let recipient_attachment_ids = self.agent_trace_recipient_attachment_ids(
            session_id,
            agent_id,
            recipient_attachment_ids,
        );
        let recipient_attachment_ids =
            self.with_metaagent_trace_recipient_ids(session_id, agent_id, recipient_attachment_ids);
        // History first so a notice is durably stored before entering live streams and carries its sequence.
        let history_sequence = match self.append_history_entry(
            session_id,
            SessionHistoryEntry::notice(session_id, provider_run_id, agent_id, message.clone())
                .with_notice_kind(notice_kind),
        ) {
            StoredHistoryRow::Appended(sequence) => Some(sequence),
            StoredHistoryRow::Replaced
            | StoredHistoryRow::KeptInTurnOf(_)
            | StoredHistoryRow::NotStored => None,
        };
        let record = self.terminal.record_notice_with_kind_and_sequence(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            notice_kind,
            history_sequence,
            message,
        );
        self.notify_metaagent_trace_activity(session_id, agent_id);
        record
    }

    pub fn record_assistant_message_completion(
        &self,
        session_id: &str,
        provider_run_id: &str,
        recipient_attachment_ids: Vec<String>,
        message_id: &str,
        completed_at_ms: u64,
    ) {
        let agent_id = self
            .provider_store
            .get_run(provider_run_id)
            .ok()
            .and_then(|run| run.agent_instance_id().map(str::to_string));
        self.record_assistant_message_completion_for_agent(
            session_id,
            provider_run_id,
            agent_id.as_deref(),
            recipient_attachment_ids,
            message_id,
            completed_at_ms,
        );
    }

    pub fn record_assistant_message_completion_for_agent(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message_id: &str,
        completed_at_ms: u64,
    ) {
        let recipient_attachment_ids = self.agent_trace_recipient_attachment_ids(
            session_id,
            agent_id,
            recipient_attachment_ids,
        );
        let recipient_attachment_ids =
            self.with_metaagent_trace_recipient_ids(session_id, agent_id, recipient_attachment_ids);
        self.terminal.record_assistant_message_completion(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            message_id,
            completed_at_ms,
        );
        self.notify_metaagent_trace_activity(session_id, agent_id);
    }

    pub fn agent_trace_recipient_attachment_ids(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
    ) -> Vec<String> {
        let Some(agent_id) = agent_id else {
            return recipient_attachment_ids;
        };
        let Ok(agent) = self.agent_store.get_agent(agent_id) else {
            return Vec::new();
        };
        let Ok(session) = self.session_store.get_session(session_id) else {
            return Vec::new();
        };
        self.attachment_store.filter_attachment_ids_for_agent_trace(
            recipient_attachment_ids,
            &session,
            agent.owner_user_id(),
        )
    }

    fn agent_owner_recipient_attachment_ids(
        &self,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
    ) -> Vec<String> {
        let Some(agent_id) = agent_id else {
            return recipient_attachment_ids;
        };
        let Ok(agent) = self.agent_store.get_agent(agent_id) else {
            return Vec::new();
        };
        self.attachment_store
            .filter_attachment_ids_for_user(recipient_attachment_ids, agent.owner_user_id())
    }

    fn with_metaagent_trace_recipient_ids(
        &self,
        session_id: &str,
        agent_id: Option<&str>,
        mut recipient_attachment_ids: Vec<String>,
    ) -> Vec<String> {
        let Some(agent_id) = agent_id else {
            return recipient_attachment_ids;
        };
        for recipient in self
            .metaagent_trace_subscriptions
            .recipient_attachment_ids_for_target(session_id, agent_id)
        {
            if !recipient_attachment_ids
                .iter()
                .any(|existing| existing == &recipient)
            {
                recipient_attachment_ids.push(recipient);
            }
        }
        recipient_attachment_ids
    }

    fn notify_metaagent_trace_activity(&self, session_id: &str, agent_id: Option<&str>) {
        if let Some(agent_id) = agent_id {
            self.metaagent_trace_subscriptions
                .record_target_activity(session_id, agent_id);
        }
    }

    /// Returns the history sequence of the stored row.
    fn replace_history_row(
        &self,
        session_id: &str,
        entry: SessionHistoryEntry,
    ) -> StoredHistoryRow {
        let Some(entry) = bounded_history_entry(entry) else {
            return StoredHistoryRow::NotStored;
        };
        let Some(merge_key) = entry.merge_key.clone() else {
            return self.append_history_entry(session_id, entry);
        };
        let context = crate::app::HistoryEventContextResolver::new(
            self.provider_store.clone(),
            self.session_store.clone(),
            self.prompt_state_owner.clone(),
            self.active_turns.clone(),
            self.agent_store.clone(),
            self.provider_run_projection.clone(),
        )
        .resolve(&entry);
        match self
            .operational_history_store
            .replace_latest_transcript_by_merge_key(
                session_id,
                entry.agent_id.as_deref(),
                &merge_key,
                &entry,
                context,
            ) {
            Ok(Some(event)) => {
                if self.archive_enabled {
                    if let Err(error) = self
                        .operational_history_store
                        .enqueue_archive_events(std::slice::from_ref(&event))
                    {
                        crate::logging::warn_with_fields(
                            "daemon.history",
                            "failed to enqueue history archive event",
                            serde_json::json!({
                                "session_id": session_id,
                                "error": error.to_string(),
                            }),
                        );
                    }
                }
                StoredHistoryRow::Replaced
            }
            Ok(None) => self.append_history_entry(session_id, entry),
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.history",
                    "failed to replace operational history",
                    serde_json::json!({
                        "session_id": session_id,
                        "merge_key": merge_key,
                        "error": error.to_string(),
                    }),
                );
                StoredHistoryRow::NotStored
            }
        }
    }

    fn history_context(
        &self,
        entry: &SessionHistoryEntry,
    ) -> crate::history::HistoryEventTurnContext {
        crate::app::HistoryEventContextResolver::new(
            self.provider_store.clone(),
            self.session_store.clone(),
            self.prompt_state_owner.clone(),
            self.active_turns.clone(),
            self.agent_store.clone(),
            self.provider_run_projection.clone(),
        )
        .resolve(entry)
    }
    fn note_appended_entry(
        &self,
        session_id: &str,
        entry: &SessionHistoryEntry,
        event: &crate::history::HistoryEvent,
    ) -> StoredHistoryRow {
        let stored_sequence = (event.sequence > 0).then_some(event.sequence);
        if is_unread_output_history_entry(entry) {
            if let Some(agent_id) = entry.agent_id.as_deref() {
                let _ = self
                    .session_store
                    .note_agent_output(session_id, agent_id, stored_sequence);
            }
        }
        if self.archive_enabled && stored_sequence.is_some() {
            if let Err(error) = self
                .operational_history_store
                .enqueue_archive_events(std::slice::from_ref(event))
            {
                crate::logging::warn_with_fields(
                    "daemon.history",
                    "failed to enqueue history archive event",
                    serde_json::json!({
                        "session_id": session_id,
                        "error": error.to_string(),
                    }),
                );
            }
        }
        stored_sequence.map_or(StoredHistoryRow::NotStored, StoredHistoryRow::Appended)
    }

    fn append_history_entry(
        &self,
        session_id: &str,
        entry: SessionHistoryEntry,
    ) -> StoredHistoryRow {
        let Some(entry) = bounded_history_entry(entry) else {
            return StoredHistoryRow::NotStored;
        };
        if let Err(error) = self.session_store.get_session(session_id) {
            crate::logging::warn_with_fields(
                "daemon.history",
                "skipping provider-output history append because session lookup failed",
                serde_json::json!({
                    "session_id": session_id,
                    "error": error.to_string(),
                }),
            );
            return StoredHistoryRow::NotStored;
        }
        let context = self.history_context(&entry);
        match self
            .operational_history_store
            .keep_background_tool_row_in_its_turn(&entry, &context)
        {
            Ok(Some(kept)) => {
                let launch = kept.to_session_history_entry();
                return StoredHistoryRow::KeptInTurnOf(ActivePromptTranscriptMetadata {
                    prompt_id: kept.prompt_id,
                    prompt_origin: launch.as_ref().and_then(|entry| entry.prompt_origin),
                    source_attachment_id: launch.and_then(|entry| entry.source_attachment_id),
                });
            }
            Ok(None) => {}
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.history",
                    "failed to keep a background tool row in its turn",
                    serde_json::json!({
                        "session_id": session_id,
                        "merge_key": entry.merge_key,
                        "error": error.to_string(),
                    }),
                );
            }
        }
        match self
            .operational_history_store
            .append_transcript(&entry, context)
        {
            Ok(event) => self.note_appended_entry(session_id, &entry, &event),
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.history",
                    "failed to append operational history",
                    serde_json::json!({
                        "session_id": session_id,
                        "error": error.to_string(),
                    }),
                );
                StoredHistoryRow::NotStored
            }
        }
    }
}

/// A replacement's text in records of at most the bounded record size, cut
/// between characters: the first record replaces the row, the others add to it
/// in order, all in one batch, so a client ends with the whole text.
fn live_record_pieces(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut pieces = Vec::new();
    let mut rest = bytes;
    while rest.len() > MAX_PROVIDER_OUTPUT_RECORD_BYTES {
        let mut cut = MAX_PROVIDER_OUTPUT_RECORD_BYTES;
        while cut > 0 && (rest[cut] & 0b1100_0000) == 0b1000_0000 {
            cut -= 1;
        }
        pieces.push(rest[..cut].to_vec());
        rest = &rest[cut..];
    }
    pieces.push(rest.to_vec());
    pieces
}
