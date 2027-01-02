// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Prompt transcript fan-out to terminal streams and history stores.

use super::*;
use crate::provider_output_policy::output_bounds::{
    bounded_terminal_output_bytes, should_log_provider_output_truncation,
    terminal_output_delta_bytes,
};
use crate::provider_output_policy::tool_history::{
    bounded_history_entry, is_unread_output_history_entry,
};

pub struct TerminalOutputBatchAppend {
    pub provider_run_id: String,
    pub agent_id: Option<String>,
    pub kind: crate::terminal::TerminalOutputKind,
    pub merge_key: Option<String>,
    pub sequence: Option<u64>,
    /// The prompt this output belongs to when that is not the active one.
    pub prompt: Option<ActivePromptTranscriptMetadata>,
    pub bytes: Vec<u8>,
}

pub struct PreparedHistoryEntry {
    pub position: usize,
    pub entry: SessionHistoryEntry,
    pub context: crate::history::HistoryEventTurnContext,
    /// Reserved only when this entry will actually be appended to history.
    /// `None` when history capture is disabled or the row replaced an earlier
    /// stored row in place.
    pub sequence: Option<u64>,
    /// The earlier prompt whose turn this row stays in (see
    /// `keep_background_tool_in_its_turn`).
    pub kept_in_prompt: Option<ActivePromptTranscriptMetadata>,
    /// That row already took the place of the call's newest stored row, so it
    /// is not appended again.
    pub replaced_in_place: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ActivePromptTranscriptMetadata {
    pub prompt_id: Option<String>,
    pub prompt_origin: Option<crate::session::PromptOrigin>,
    pub source_attachment_id: Option<String>,
}

pub type AgentOutputSequenceUpdate = (String, String, Option<u64>);

impl KernelRuntimeOwnedState {
    /// Fan out a dispatch failure using the settled prompt, never a successor's
    /// active prompt metadata. Keep the normal output bounds and trace routing.
    pub fn fan_out_remote_dispatch_error(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        provider_run_id: &str,
        merge_key: Option<String>,
        message: &str,
    ) {
        let message = self
            .room_secret_observations
            .scrub_text_or_withhold(&dispatch.session_id, message);
        let kind = crate::terminal::TerminalOutputKind::ProviderError;
        let delta = terminal_output_delta_bytes(
            &dispatch.session_id,
            provider_run_id,
            Some(&dispatch.agent_id),
            &kind,
            &merge_key,
            message.as_bytes(),
        );
        let bytes = bounded_terminal_output_bytes(&kind, &delta);
        self.log_provider_output_truncation(
            &dispatch.session_id,
            provider_run_id,
            Some(&dispatch.agent_id),
            &kind,
            delta.len(),
            bytes.len(),
        );
        if bytes.is_empty() {
            return;
        }
        let recipients = self.agent_trace_recipient_attachment_ids(
            &dispatch.session_id,
            Some(&dispatch.agent_id),
            self.attachment_store
                .list_session_attachment_ids(&dispatch.session_id),
        );
        let recipients = self.with_metaagent_trace_recipient_ids(
            &dispatch.session_id,
            Some(&dispatch.agent_id),
            recipients,
        );
        self.terminal_stream
            .fan_out_outputs(vec![crate::terminal::TerminalOutputAppend {
                session_id: dispatch.session_id.clone(),
                provider_run_id: provider_run_id.to_string(),
                agent_id: Some(dispatch.agent_id.clone()),
                prompt_id: Some(dispatch.prompt_id.clone()),
                prompt_origin: Some(dispatch.prompt_origin),
                source_attachment_id: Some(dispatch.source_attachment_id.clone()),
                kind,
                merge_key,
                sequence: None,
                recipient_attachment_ids: recipients.into(),
                bytes,
                replaces: false,
                continues_replacement: false,
            }]);
        self.notify_metaagent_trace_activity(&dispatch.session_id, Some(&dispatch.agent_id));
    }

    /// Ends the tool rows a run left open when it ended without its provider
    /// closing them (see `crate::app::ended_open_provider_tool_rows`). A leased
    /// worker's run has no in-memory activity here, so its rows come from history.
    pub fn end_open_provider_tools(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        ending: crate::app::ProviderToolEnding,
    ) -> Result<(), DaemonError> {
        let rows = crate::app::ended_open_provider_tool_rows(
            self.operational_history_store
                .load_provider_tool_entries_for_run(session_id, provider_run_id)?,
            ending,
        );
        self.append_ended_provider_tool_rows(session_id, provider_run_id, agent_id, rows);
        Ok(())
    }

    /// End the original command history before the provider gets its continuation.
    pub fn end_foreground_provider_tools_left_by_restart(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<bool, DaemonError> {
        let mut interrupted = false;
        if let Some(run) = prompt.durable_delivery_provider_run_id() {
            let rows = crate::app::interrupted_foreground_provider_tool_rows(
                self.operational_history_store
                    .load_provider_tool_entries_for_prompt(session_id, run, prompt.id())?,
            );
            interrupted = !rows.is_empty();
            self.append_ended_provider_tool_rows(session_id, run, agent_id, rows);
        }
        Ok(interrupted
            || self
                .operational_history_store
                .foreground_command_interrupted_by_restart(session_id, agent_id, prompt.id())?)
    }

    /// Ends the background commands of a run whose provider process is gone
    /// (see `crate::app::ended_background_provider_tool_rows`).
    pub fn end_background_provider_tools(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
    ) -> Result<(), DaemonError> {
        let rows = crate::app::ended_background_provider_tool_rows(
            self.operational_history_store
                .load_provider_tool_entries_for_run(session_id, provider_run_id)?,
            crate::session::unix_epoch_ms(),
        );
        self.append_ended_provider_tool_rows(session_id, provider_run_id, agent_id, rows);
        Ok(())
    }

    /// The run's provider process stopped with it; failing to settle its
    /// background rows must not undo the stop, so the failure is logged.
    pub fn end_background_provider_tools_of_ended_run(
        &self,
        run: &crate::provider::RuntimeProviderRun,
    ) {
        let Some(agent_id) = run.agent_instance_id() else {
            return;
        };
        if let Err(error) = self.end_background_provider_tools(run.session_id(), run.id(), agent_id)
        {
            crate::logging::warn_with_fields(
                "daemon.history",
                "failed to end background provider tools of an ended run",
                serde_json::json!({
                    "session_id": run.session_id(),
                    "provider_run_id": run.id(),
                    "error": error.to_string(),
                }),
            );
        }
    }

    pub fn append_ended_provider_tool_rows(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        rows: Vec<crate::app::EndedProviderToolRow>,
    ) {
        if rows.is_empty() {
            return;
        }
        let metadata = self.active_prompt_transcript_metadata_for_agent(session_id, Some(agent_id));
        let outputs = rows
            .into_iter()
            .map(|(merge_key, bytes)| {
                let entry = SessionHistoryEntry::provider_output(
                    session_id,
                    provider_run_id,
                    Some(agent_id),
                    crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key.clone(),
                    String::from_utf8_lossy(&bytes).into_owned(),
                )
                .with_prompt_origin(metadata.prompt_origin)
                .with_source_attachment_id(metadata.source_attachment_id.clone());
                (
                    TerminalOutputBatchAppend {
                        provider_run_id: provider_run_id.to_string(),
                        agent_id: Some(agent_id.to_string()),
                        kind: crate::terminal::TerminalOutputKind::ProviderTool,
                        merge_key,
                        sequence: None,
                        prompt: None,
                        bytes,
                    },
                    Some(entry),
                )
            })
            .collect();
        self.append_history_and_fan_out(session_id, None, outputs);
    }

    pub fn record_failed_provider_tools(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        reason: &str,
    ) {
        let metadata = self.active_prompt_transcript_metadata_for_agent(session_id, Some(agent_id));
        let outputs = self
            .prompt_activity
            .take_failed_provider_tools(provider_run_id, reason)
            .into_iter()
            .map(|chunk| {
                let entry = SessionHistoryEntry::provider_output(
                    session_id,
                    provider_run_id,
                    Some(agent_id),
                    chunk.kind.clone(),
                    chunk.merge_key.clone(),
                    String::from_utf8_lossy(&chunk.bytes).into_owned(),
                )
                .with_prompt_origin(metadata.prompt_origin)
                .with_source_attachment_id(metadata.source_attachment_id.clone());
                (
                    TerminalOutputBatchAppend {
                        provider_run_id: provider_run_id.into(),
                        agent_id: Some(agent_id.into()),
                        kind: chunk.kind,
                        merge_key: chunk.merge_key,
                        sequence: None,
                        prompt: None,
                        bytes: chunk.bytes,
                    },
                    Some(entry),
                )
            })
            .collect();
        self.append_history_and_fan_out(session_id, None, outputs);
    }

    pub fn record_cancelled_tool_transcripts(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
        provider_run_id: &str,
        tool_ids: std::collections::BTreeSet<String>,
    ) {
        if tool_ids.is_empty() {
            return;
        }
        let entries = tool_ids
            .into_iter()
            .map(|id| {
                crate::history::SessionHistoryEntry::provider_output(
                    session_id,
                    provider_run_id,
                    Some(agent_id),
                    crate::terminal::TerminalOutputKind::ProviderTool,
                    Some(id.clone()),
                    serde_json::json!({"id": id, "status": "cancelled"}).to_string(),
                )
                .with_prompt_origin(Some(prompt.prompt_origin()))
                .with_source_attachment_id(Some(prompt.source_attachment_id().to_string()))
            })
            .collect::<Vec<_>>();
        let mut prepared = self.prepare_history_entries(session_id, entries.clone());
        prepared.retain(|item| item.sequence.is_some());
        // Another cancellation observer may release this prompt concurrently.
        // Keep its final tool updates on the captured turn.
        for item in &mut prepared {
            item.context = self.operational_history_context(
                &item.entry,
                Some(prompt.id()),
                prompt.workflow_run_id(),
                prompt.workflow_node_run_id(),
            );
        }
        let positions = prepared
            .iter()
            .map(|item| item.position)
            .collect::<Vec<_>>();
        // A refused append is marked on its turn. Still deliver tool cancellation
        // live, without inventing a stored sequence for it.
        let mut sequences = std::collections::BTreeMap::new();
        if let Ok(saved) = self.append_prepared_history_entries(prepared) {
            sequences.extend(positions.into_iter().zip(saved));
        }
        let recipients = self.agent_trace_recipient_attachment_ids(
            session_id,
            Some(agent_id),
            self.attachment_store
                .list_session_attachment_ids(session_id),
        );
        let recipients =
            self.with_metaagent_trace_recipient_ids(session_id, Some(agent_id), recipients);
        self.terminal_stream.fan_out_outputs(
            entries
                .into_iter()
                .enumerate()
                .map(|(position, entry)| crate::terminal::TerminalOutputAppend {
                    session_id: session_id.to_string(),
                    provider_run_id: provider_run_id.to_string(),
                    agent_id: Some(agent_id.to_string()),
                    prompt_id: Some(prompt.id().to_string()),
                    prompt_origin: Some(prompt.prompt_origin()),
                    source_attachment_id: Some(prompt.source_attachment_id().to_string()),
                    kind: crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key: entry.merge_key,
                    sequence: sequences.get(&position).copied(),
                    recipient_attachment_ids: recipients.clone().into(),
                    bytes: entry.text.into_bytes(),
                    replaces: false,
                    continues_replacement: false,
                })
                .collect(),
        );
        self.notify_metaagent_trace_activity(session_id, Some(agent_id));
    }

    pub fn record_provider_failure_output(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        message: &str,
    ) {
        self.append_provider_failure_entry(
            session_id,
            provider_run_id,
            agent_id,
            crate::provider::sanitize_provider_diagnostic(message),
        );
    }

    /// A failed turn's calm explanation and recovery, as `notice` words it.
    pub fn record_provider_failure_notice(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        notice: String,
    ) {
        self.append_provider_failure_entry(session_id, provider_run_id, agent_id, notice);
    }

    /// A refused dispatch shows the owner a typed explanation and recovery; a
    /// kernel-side error stays an internal diagnostic.
    pub fn record_dispatch_failure_output(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        adapter_key: &str,
        error: &DaemonError,
    ) -> Option<crate::provider::TurnOutcome> {
        let failure = self.dispatch_failure_outcome(session_id, adapter_key, error);
        match &failure {
            Some(failure) => self.record_provider_failure_notice(
                session_id,
                provider_run_id,
                agent_id,
                failure.notice(),
            ),
            None => self.record_provider_failure_output(
                session_id,
                provider_run_id,
                agent_id,
                &format!("Provider prompt dispatch failed: {error}"),
            ),
        }
        failure
    }

    /// The outcome a refused or stalled-provider dispatch ends its turn with;
    /// a kernel-side error has none.
    pub fn dispatch_failure_outcome(
        &self,
        session_id: &str,
        adapter_key: &str,
        error: &DaemonError,
    ) -> Option<crate::provider::TurnOutcome> {
        match error {
            DaemonError::ProviderRefusal { message } => {
                let message = self.scrub_room_provider_diagnostic(session_id, message.clone());
                Some(crate::provider::TurnOutcome::classify(
                    adapter_key,
                    &message,
                ))
            }
            DaemonError::ProviderProtocol { .. }
                if crate::provider::is_unresponsive_provider_error(error) =>
            {
                Some(crate::provider::TurnOutcome::provider_unresponsive(
                    adapter_key,
                ))
            }
            _ => None,
        }
    }

    pub fn append_provider_failure_entry(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        message: String,
    ) {
        if message.is_empty() {
            return;
        }
        if self.config_projection.snapshot().room_agent_tools
            && crate::terminal::is_internal_dispatch_diagnostic(&message)
        {
            crate::logging::debug_with_fields(
                "daemon.prompt_delivery",
                "internal dispatch diagnostic",
                serde_json::json!({"session_id": session_id, "provider_run_id": provider_run_id,
                    "agent_id": agent_id, "diagnostic": message}),
            );
            return;
        }
        let prompt_metadata =
            self.active_prompt_transcript_metadata_for_agent(session_id, Some(agent_id));
        let history_entry = crate::history::SessionHistoryEntry::provider_output(
            session_id,
            provider_run_id,
            Some(agent_id),
            crate::terminal::TerminalOutputKind::ProviderError,
            None,
            message.clone(),
        )
        .with_prompt_origin(prompt_metadata.prompt_origin)
        .with_source_attachment_id(prompt_metadata.source_attachment_id);
        self.append_history_and_fan_out(
            session_id,
            None,
            vec![(
                TerminalOutputBatchAppend {
                    provider_run_id: provider_run_id.to_string(),
                    agent_id: Some(agent_id.to_string()),
                    kind: crate::terminal::TerminalOutputKind::ProviderError,
                    merge_key: None,
                    sequence: None,
                    prompt: None,
                    bytes: message.into_bytes(),
                },
                Some(history_entry),
            )],
        );
    }

    /// Persists history rows before fan-out so every live record carries the
    /// sequence of the row it was stored as; clients order live and hydrated
    /// transcript entries by that one key.
    pub fn append_history_and_fan_out(
        &self,
        session_id: &str,
        recipient_attachment_ids: Option<Vec<String>>,
        outputs: Vec<(TerminalOutputBatchAppend, Option<SessionHistoryEntry>)>,
    ) -> Vec<crate::terminal::TerminalOutputRecord> {
        let (mut outputs, entries): (Vec<_>, Vec<_>) = outputs.into_iter().unzip();
        let positions = entries
            .iter()
            .enumerate()
            .filter_map(|(position, entry)| entry.as_ref().map(|_| position))
            .collect::<Vec<_>>();
        let appended = self
            .append_history_entries_in_turns(session_id, entries.into_iter().flatten().collect());
        for (position, appended) in positions.into_iter().zip(appended) {
            if let Some((sequence, kept_in_prompt)) = appended {
                outputs[position].sequence = sequence;
                outputs[position].prompt = kept_in_prompt;
            }
        }
        match recipient_attachment_ids {
            Some(recipient_attachment_ids) => self.fan_out_terminal_outputs_to_recipients(
                session_id,
                recipient_attachment_ids,
                outputs,
            ),
            None => self.fan_out_terminal_outputs(session_id, outputs),
        }
    }

    pub fn other_attachment_ids(&self, session_id: &str, attachment_id: &str) -> Vec<String> {
        self.attachment_store
            .list_session_attachment_ids(session_id)
            .into_iter()
            .filter(|id| id != attachment_id)
            .collect()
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
        let recipient_attachment_ids = self.agent_trace_recipient_attachment_ids(
            session_id,
            agent_id.as_deref(),
            recipient_attachment_ids,
        );
        let recipient_attachment_ids = self.with_metaagent_trace_recipient_ids(
            session_id,
            agent_id.as_deref(),
            recipient_attachment_ids,
        );
        self.terminal_stream.record_assistant_message_completion(
            session_id,
            provider_run_id,
            agent_id.as_deref(),
            recipient_attachment_ids,
            message_id,
            completed_at_ms,
        );
        if let Err(error) =
            self.record_session_activity(session_id, crate::session::unix_epoch_ms())
        {
            crate::logging::error_with_fields(
                "daemon.activity",
                "Could not persist session message activity",
                serde_json::json!({"session_id": session_id, "error": error.to_string()}),
            );
        }
        self.notify_metaagent_trace_activity(session_id, agent_id.as_deref());
    }

    pub fn fan_out_terminal_outputs(
        &self,
        session_id: &str,
        outputs: Vec<TerminalOutputBatchAppend>,
    ) -> Vec<crate::terminal::TerminalOutputRecord> {
        let recipient_attachment_ids = self
            .attachment_store
            .list_session_attachment_ids(session_id);
        self.fan_out_terminal_outputs_to_recipients(session_id, recipient_attachment_ids, outputs)
    }

    pub fn fan_out_terminal_outputs_to_recipients(
        &self,
        session_id: &str,
        recipient_attachment_ids: Vec<String>,
        outputs: Vec<TerminalOutputBatchAppend>,
    ) -> Vec<crate::terminal::TerminalOutputRecord> {
        if outputs.is_empty() {
            return Vec::new();
        }
        let mut trace_agent_ids = std::collections::BTreeSet::new();
        let mut recipient_scope_cache =
            std::collections::BTreeMap::<Option<String>, std::sync::Arc<[String]>>::new();
        let mut prompt_metadata_cache =
            std::collections::BTreeMap::<Option<String>, ActivePromptTranscriptMetadata>::new();
        let mut terminal_outputs = Vec::with_capacity(outputs.len());
        for output in outputs {
            self.collect_private_assessment(session_id, &output);
            let agent_id = output.agent_id;
            let delta_bytes = terminal_output_delta_bytes(
                session_id,
                &output.provider_run_id,
                agent_id.as_deref(),
                &output.kind,
                &output.merge_key,
                &output.bytes,
            );
            let bounded_bytes = bounded_terminal_output_bytes(&output.kind, &delta_bytes);
            self.log_provider_output_truncation(
                session_id,
                &output.provider_run_id,
                agent_id.as_deref(),
                &output.kind,
                delta_bytes.len(),
                bounded_bytes.len(),
            );
            if bounded_bytes.is_empty() {
                continue;
            }
            let prompt_metadata = match output.prompt {
                Some(prompt) => prompt,
                None => prompt_metadata_cache
                    .entry(agent_id.clone())
                    .or_insert_with(|| {
                        self.active_prompt_transcript_metadata_for_agent(
                            session_id,
                            agent_id.as_deref(),
                        )
                    })
                    .clone(),
            };
            if let (crate::terminal::TerminalOutputKind::ProviderOutput, Some(agent)) =
                (&output.kind, agent_id.as_deref())
            {
                // Never echo live voice conversation captions back onto the agent reply stream.
                if !output.provider_run_id.starts_with("voice:") {
                    // Row 1248: read aloud as it is written (structured providers' replies come this way).
                    self.voice.replies().publish_for_prompt(
                        session_id,
                        agent,
                        prompt_metadata.prompt_id.as_deref(),
                        output.merge_key.as_deref(),
                        &delta_bytes,
                        false,
                    );
                }
            }
            let provider_terminal =
                output.kind == crate::terminal::TerminalOutputKind::ProviderTerminal;
            let scoped_recipient_attachment_ids = if provider_terminal {
                std::sync::Arc::from(self.agent_owner_recipient_attachment_ids(
                    agent_id.as_deref(),
                    recipient_attachment_ids.clone(),
                ))
            } else {
                recipient_scope_cache
                    .entry(agent_id.clone())
                    .or_insert_with(|| {
                        let mut scoped_recipient_attachment_ids = self
                            .agent_trace_recipient_attachment_ids(
                                session_id,
                                agent_id.as_deref(),
                                recipient_attachment_ids.clone(),
                            );
                        scoped_recipient_attachment_ids = self.with_metaagent_trace_recipient_ids(
                            session_id,
                            agent_id.as_deref(),
                            scoped_recipient_attachment_ids,
                        );
                        std::sync::Arc::from(scoped_recipient_attachment_ids)
                    })
                    .clone()
            };
            if !provider_terminal {
                if let Some(agent_id) = agent_id.as_deref() {
                    trace_agent_ids.insert(agent_id.to_string());
                }
            }
            if output.kind == crate::terminal::TerminalOutputKind::ProviderReasoning {
                if let Some(agent_id) = agent_id.as_deref() {
                    let message = self.room_secret_observations.scrub_text_or_withhold(
                        session_id,
                        &String::from_utf8_lossy(&bounded_bytes),
                    );
                    self.record_workflow_thinking_trace(
                        session_id,
                        &output.provider_run_id,
                        agent_id,
                        message,
                    );
                }
            }
            terminal_outputs.push(crate::terminal::TerminalOutputAppend {
                session_id: session_id.to_string(),
                provider_run_id: output.provider_run_id,
                agent_id,
                prompt_id: prompt_metadata.prompt_id,
                prompt_origin: prompt_metadata.prompt_origin,
                source_attachment_id: prompt_metadata.source_attachment_id,
                kind: output.kind,
                merge_key: output.merge_key,
                sequence: output.sequence,
                recipient_attachment_ids: scoped_recipient_attachment_ids,
                bytes: bounded_bytes,
                replaces: false,
                continues_replacement: false,
            });
        }
        let records = self.terminal_stream.fan_out_outputs(terminal_outputs);
        for agent_id in trace_agent_ids {
            self.notify_metaagent_trace_activity(session_id, Some(agent_id.as_str()));
        }
        records
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fan_out_terminal_output(
        &self,
        session_id: &str,
        provider_run_id: &str,
        kind: crate::terminal::TerminalOutputKind,
        merge_key: Option<String>,
        recipient_attachment_ids: Vec<String>,
        bytes: &[u8],
    ) -> crate::terminal::TerminalOutputRecord {
        let agent_id = self
            .provider_store
            .get_run(provider_run_id)
            .ok()
            .and_then(|run| run.agent_instance_id().map(str::to_string));
        let prompt_metadata =
            self.active_prompt_transcript_metadata_for_agent(session_id, agent_id.as_deref());
        let delta_bytes = terminal_output_delta_bytes(
            session_id,
            provider_run_id,
            agent_id.as_deref(),
            &kind,
            &merge_key,
            bytes,
        );
        let bounded_bytes = bounded_terminal_output_bytes(&kind, &delta_bytes);
        self.log_provider_output_truncation(
            session_id,
            provider_run_id,
            agent_id.as_deref(),
            &kind,
            delta_bytes.len(),
            bounded_bytes.len(),
        );
        if bounded_bytes.is_empty() {
            return crate::terminal::TerminalOutputRecord {
                record_id: None,
                sequence: None,
                sequence_end: None,
                sequence_byte_lengths: Vec::new(),
                timestamp_ms: crate::session::unix_epoch_ms(),
                session_id: session_id.to_string(),
                provider_run_id: provider_run_id.to_string(),
                agent_id,
                prompt_id: prompt_metadata.prompt_id,
                prompt_origin: prompt_metadata.prompt_origin,
                source_attachment_id: prompt_metadata.source_attachment_id,
                kind,
                merge_key,
                recipient_attachment_ids: Vec::new(),
                pending_recipient_attachment_ids: Vec::new(),
                bytes: Vec::new(),
                external_observation_metadata: None,
                replaces: false,
                continues_replacement: false,
            };
        }
        let recipient_attachment_ids = if kind
            == crate::terminal::TerminalOutputKind::ProviderTerminal
        {
            self.agent_owner_recipient_attachment_ids(agent_id.as_deref(), recipient_attachment_ids)
        } else {
            let recipient_attachment_ids = self.agent_trace_recipient_attachment_ids(
                session_id,
                agent_id.as_deref(),
                recipient_attachment_ids,
            );
            self.with_metaagent_trace_recipient_ids(
                session_id,
                agent_id.as_deref(),
                recipient_attachment_ids,
            )
        };
        let record = self.terminal_stream.fan_out_output_with_prompt_metadata(
            session_id,
            provider_run_id,
            agent_id.as_deref(),
            kind.clone(),
            merge_key.clone(),
            prompt_metadata.prompt_id,
            prompt_metadata.prompt_origin,
            prompt_metadata.source_attachment_id.clone(),
            recipient_attachment_ids,
            &bounded_bytes,
        );
        if kind != crate::terminal::TerminalOutputKind::ProviderTerminal {
            self.notify_metaagent_trace_activity(session_id, agent_id.as_deref());
        }
        if kind != crate::terminal::TerminalOutputKind::PromptEcho
            && kind != crate::terminal::TerminalOutputKind::ProviderTerminal
        {
            let text = String::from_utf8_lossy(&bounded_bytes).into_owned();
            if kind == crate::terminal::TerminalOutputKind::ProviderReasoning {
                if let Some(agent_id) = agent_id.as_deref() {
                    self.record_workflow_thinking_trace(
                        session_id,
                        provider_run_id,
                        agent_id,
                        text.clone(),
                    );
                }
            }
            self.append_history_entry(
                session_id,
                SessionHistoryEntry::provider_output(
                    session_id,
                    provider_run_id,
                    agent_id.as_deref(),
                    kind,
                    merge_key,
                    text,
                )
                .with_prompt_origin(prompt_metadata.prompt_origin)
                .with_source_attachment_id(prompt_metadata.source_attachment_id),
            );
        }
        record
    }

    pub fn log_provider_output_truncation(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: Option<&str>,
        kind: &crate::terminal::TerminalOutputKind,
        original_bytes: usize,
        bounded_bytes: usize,
    ) {
        if bounded_bytes >= original_bytes {
            return;
        }
        let kind_label = format!("{kind:?}");
        let Some(suppressed_logs) = should_log_provider_output_truncation(
            session_id,
            provider_run_id,
            agent_id,
            &kind_label,
            original_bytes,
        ) else {
            return;
        };
        crate::logging::warn_with_fields(
            "daemon.provider_output",
            "truncated oversized provider terminal output",
            serde_json::json!({
                "session_id": session_id,
                "provider_run_id": provider_run_id,
                "agent_id": agent_id,
                "kind": kind_label,
                "original_bytes": original_bytes,
                "bounded_bytes": bounded_bytes,
                "omitted_bytes": original_bytes.saturating_sub(bounded_bytes),
                "suppressed_logs": suppressed_logs,
            }),
        );
    }

    pub fn active_prompt_transcript_metadata_for_agent(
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

    pub fn record_workflow_thinking_trace(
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

    #[cfg(any(test, feature = "test-support"))]
    pub fn append_history_entry(&self, session_id: &str, entry: SessionHistoryEntry) {
        let entry = self
            .room_secret_observations
            .protect_transcript_entry(entry);
        let Some(entry) = bounded_history_entry(entry) else {
            return;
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
            return;
        }
        self.append_operational_history_entry(&entry, None, None, None);
    }

    /// Reserve the live/history identity before the write is handed off.
    /// Capture turn context now, while this batch still belongs to its turn.
    pub fn prepare_history_entries(
        &self,
        session_id: &str,
        entries: Vec<SessionHistoryEntry>,
    ) -> Vec<PreparedHistoryEntry> {
        if self.session_store.get_session(session_id).is_err() {
            return Vec::new();
        }
        let active_turns = self.active_turns.snapshot();
        entries
            .into_iter()
            .enumerate()
            .filter_map(|(position, entry)| {
                let entry = bounded_history_entry(
                    self.room_secret_observations
                        .protect_transcript_entry(entry),
                )?;
                let active_turn = entry
                    .provider_run_id
                    .as_deref()
                    .and_then(|id| active_turns.get(id));
                let context = self.operational_history_context_with_active_turn(
                    &entry,
                    None,
                    None,
                    None,
                    active_turn,
                );
                let (sequence, replaced_in_place, kept_in_prompt) = if !self
                    .operational_history_store
                    .capture_enabled()
                {
                    (None, false, None)
                } else if let Some(kept) = self.keep_background_tool_in_its_turn(&entry, &context) {
                    (None, true, Some(kept))
                } else {
                    (
                        Some(self.operational_history_store.reserve_sequence()),
                        false,
                        None,
                    )
                };
                Some(PreparedHistoryEntry {
                    position,
                    entry,
                    context,
                    sequence,
                    replaced_in_place,
                    kept_in_prompt,
                })
            })
            .collect()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn append_history_entries(
        &self,
        session_id: &str,
        entries: Vec<SessionHistoryEntry>,
    ) -> Vec<Option<u64>> {
        self.append_history_entries_in_turns(session_id, entries)
            .into_iter()
            .map(|appended| appended.and_then(|(sequence, _)| sequence))
            .collect()
    }

    /// The sequence of each appended row (none for a row that replaced an
    /// earlier one), and the earlier prompt it stays in.
    pub fn append_history_entries_in_turns(
        &self,
        session_id: &str,
        entries: Vec<SessionHistoryEntry>,
    ) -> Vec<Option<(Option<u64>, Option<ActivePromptTranscriptMetadata>)>> {
        let mut appended = vec![None; entries.len()];
        let mut to_append = Vec::new();
        for item in self.prepare_history_entries(session_id, entries) {
            if item.replaced_in_place {
                appended[item.position] = Some((None, item.kept_in_prompt));
            } else if item.sequence.is_some() {
                to_append.push(item);
            } else {
                self.note_unsequenced_unread_output(&item.entry);
            }
        }
        let positions = to_append
            .iter()
            .map(|item| item.position)
            .collect::<Vec<_>>();
        // On refusal, keep the already replaced rows and leave the unsaved
        // entries unnumbered. The writer recorded the loss for settlement.
        if let Ok(saved) = self.append_prepared_history_entries(to_append) {
            for (position, sequence) in positions.into_iter().zip(saved) {
                appended[position] = Some((Some(sequence), None));
            }
        }
        appended
    }

    /// The launching prompt of a background tool row that took the place of
    /// its call's newest stored row (see
    /// `OperationalHistoryStore::keep_background_tool_row_in_its_turn`).
    fn keep_background_tool_in_its_turn(
        &self,
        entry: &SessionHistoryEntry,
        context: &crate::history::HistoryEventTurnContext,
    ) -> Option<ActivePromptTranscriptMetadata> {
        match self
            .operational_history_store
            .keep_background_tool_row_in_its_turn(entry, context)
        {
            Ok(Some(kept)) => {
                let launch = kept.to_session_history_entry();
                Some(ActivePromptTranscriptMetadata {
                    prompt_id: kept.prompt_id,
                    prompt_origin: launch.as_ref().and_then(|entry| entry.prompt_origin),
                    source_attachment_id: launch.and_then(|entry| entry.source_attachment_id),
                })
            }
            Ok(None) => None,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.history",
                    "failed to keep a background tool row in its turn",
                    serde_json::json!({
                        "session_id": entry.session_id,
                        "merge_key": entry.merge_key,
                        "error": error.to_string(),
                    }),
                );
                None
            }
        }
    }

    pub fn append_operational_history_entry_sequence(
        &self,
        entry: &crate::history::SessionHistoryEntry,
        prompt_id_override: Option<&str>,
        workflow_run_id_override: Option<&str>,
        workflow_node_run_id_override: Option<&str>,
    ) -> Option<u64> {
        let context = self.operational_history_context(
            entry,
            prompt_id_override,
            workflow_run_id_override,
            workflow_node_run_id_override,
        );
        match self.write_operational_history_entry_with_context_sequence(entry, context) {
            Ok(sequence) => (sequence > 0).then_some(sequence),
            Err(error) => {
                warn_operational_history_append_failed(entry, &error);
                None
            }
        }
    }

    pub fn append_operational_history_entry(
        &self,
        entry: &crate::history::SessionHistoryEntry,
        prompt_id_override: Option<&str>,
        workflow_run_id_override: Option<&str>,
        workflow_node_run_id_override: Option<&str>,
    ) {
        // Context resolution reads session state. Do it before taking the
        // transcript mutex so a session writer can never be forced to wait
        // for this mutex while the history path waits for the session lock.
        let context = self.operational_history_context(
            entry,
            prompt_id_override,
            workflow_run_id_override,
            workflow_node_run_id_override,
        );
        self.append_operational_history_entry_with_context(entry, context);
    }

    /// Rewrites the newest row of `merge_key` in place, so it keeps its place in the turn it was
    /// written in, or appends `entry` when no row has that key yet.
    pub fn upsert_operational_history_row(
        &self,
        entry: &crate::history::SessionHistoryEntry,
        merge_key: &str,
    ) -> Option<crate::history::HistoryEvent> {
        self.upsert_operational_history_row_with_prompt(entry, merge_key, None)
    }

    pub fn upsert_operational_history_row_with_prompt(
        &self,
        entry: &crate::history::SessionHistoryEntry,
        merge_key: &str,
        prompt_id: Option<&str>,
    ) -> Option<crate::history::HistoryEvent> {
        let entry = self
            .room_secret_observations
            .protect_transcript_entry(entry.clone());
        let context = self.operational_history_context(&entry, prompt_id, None, None);
        let _append_guard = self.transcript_history_append_guard();
        let stored = self
            .operational_history_store
            .upsert_transcript_by_merge_key(
                &entry.session_id,
                entry.agent_id.as_deref(),
                merge_key,
                &entry,
                context,
                true,
            );
        match stored {
            Ok(Some(event)) => {
                if self.history_archive_enabled() && event.sequence > 0 {
                    self.enqueue_history_archive_event(&event);
                }
                Some(event)
            }
            Ok(None) => None,
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.history",
                    "failed to write an operational history row",
                    serde_json::json!({
                        "session_id": entry.session_id.as_str(),
                        "merge_key": merge_key,
                        "error": error.to_string(),
                    }),
                );
                None
            }
        }
    }

    pub fn append_operational_history_entry_with_context(
        &self,
        entry: &crate::history::SessionHistoryEntry,
        context: crate::history::HistoryEventTurnContext,
    ) {
        if let Err(error) = self.write_operational_history_entry_with_context(entry, context) {
            warn_operational_history_append_failed(entry, &error);
        }
    }

    /// Appends `entry`, or says why it could not: a caller that keeps its work for a retry keeps
    /// it until this succeeds.
    pub fn write_operational_history_entry_with_context(
        &self,
        entry: &crate::history::SessionHistoryEntry,
        context: crate::history::HistoryEventTurnContext,
    ) -> Result<(), DaemonError> {
        self.write_operational_history_entry_with_context_sequence(entry, context)
            .map(|_| ())
    }

    fn write_operational_history_entry_with_context_sequence(
        &self,
        entry: &crate::history::SessionHistoryEntry,
        context: crate::history::HistoryEventTurnContext,
    ) -> Result<u64, DaemonError> {
        let (sequence, update) = {
            let _append_guard = self.transcript_history_append_guard();
            self.append_operational_history_entry_unlocked_with_sequence(entry, context)?
        };
        self.apply_agent_output_sequence_update(update);
        Ok(sequence)
    }

    pub fn append_operational_history_entry_unlocked(
        &self,
        entry: &crate::history::SessionHistoryEntry,
        context: crate::history::HistoryEventTurnContext,
    ) -> Result<Option<AgentOutputSequenceUpdate>, DaemonError> {
        self.append_operational_history_entry_unlocked_with_sequence(entry, context)
            .map(|(_, update)| update)
    }

    fn append_operational_history_entry_unlocked_with_sequence(
        &self,
        entry: &crate::history::SessionHistoryEntry,
        context: crate::history::HistoryEventTurnContext,
    ) -> Result<(u64, Option<AgentOutputSequenceUpdate>), DaemonError> {
        let entry = self
            .room_secret_observations
            .protect_transcript_entry(entry.clone());
        let entry = &entry;
        let event = self
            .operational_history_store
            .append_transcript(entry, context)?;
        let stored_sequence = (event.sequence > 0).then_some(event.sequence);
        let update = if is_unread_output_history_entry(entry) {
            entry.agent_id.as_deref().map(|agent_id| {
                (
                    entry.session_id.clone(),
                    agent_id.to_string(),
                    stored_sequence,
                )
            })
        } else {
            None
        };
        if self.history_archive_enabled() && stored_sequence.is_some() {
            self.enqueue_history_archive_event(&event);
        }
        Ok((event.sequence, update))
    }

    pub fn note_unsequenced_unread_output(&self, entry: &crate::history::SessionHistoryEntry) {
        if is_unread_output_history_entry(entry) {
            if let Some(agent_id) = entry.agent_id.as_deref() {
                self.apply_agent_output_sequence_update(Some((
                    entry.session_id.clone(),
                    agent_id.to_string(),
                    None,
                )));
            }
        }
    }

    pub fn apply_agent_output_sequence_update(&self, update: Option<AgentOutputSequenceUpdate>) {
        if let Some((session_id, agent_id, sequence)) = update {
            self.agent_store
                .note_agent_event_activity(&agent_id, crate::session::unix_epoch_ms());
            let _ = self
                .session_store
                .note_agent_output(&session_id, &agent_id, sequence);
        }
    }

    pub fn operational_history_context(
        &self,
        entry: &crate::history::SessionHistoryEntry,
        prompt_id_override: Option<&str>,
        workflow_run_id_override: Option<&str>,
        workflow_node_run_id_override: Option<&str>,
    ) -> crate::history::HistoryEventTurnContext {
        let active_turn = entry
            .provider_run_id
            .as_deref()
            .and_then(|provider_run_id| self.active_turns.get(provider_run_id));
        self.operational_history_context_with_active_turn(
            entry,
            prompt_id_override,
            workflow_run_id_override,
            workflow_node_run_id_override,
            active_turn.as_ref(),
        )
    }

    pub fn operational_history_context_with_active_turn(
        &self,
        entry: &crate::history::SessionHistoryEntry,
        prompt_id_override: Option<&str>,
        workflow_run_id_override: Option<&str>,
        workflow_node_run_id_override: Option<&str>,
        active_turn: Option<&crate::app::ActiveTurnState>,
    ) -> crate::history::HistoryEventTurnContext {
        crate::app::HistoryEventContextResolver::new(
            self.provider_store.clone(),
            self.session_store.clone(),
            self.prompt_state_owner.clone(),
            self.active_turns.clone(),
            self.agent_store.clone(),
            self.provider_run_projection.clone(),
        )
        .resolve_with_overrides(
            entry,
            crate::app::HistoryEventContextOverrides {
                prompt_id: prompt_id_override,
                workflow_run_id: workflow_run_id_override,
                workflow_node_run_id: workflow_node_run_id_override,
            },
            active_turn,
        )
    }

    pub fn history_archive_enabled(&self) -> bool {
        self.config_projection
            .snapshot()
            .user_config
            .history
            .archive
            .mode
            == crate::config::HistoryArchiveMode::External
    }

    pub fn enqueue_history_archive_event(&self, event: &crate::history::HistoryEvent) {
        if let Err(error) = self
            .operational_history_store
            .enqueue_archive_events(std::slice::from_ref(event))
        {
            crate::logging::warn_with_fields(
                "daemon.history",
                "failed to enqueue history archive event",
                serde_json::json!({
                    "session_id": event.session_id.as_deref(),
                    "error": error.to_string(),
                }),
            );
        }
    }

    pub fn append_prepared_history_entries(
        &self,
        prepared: Vec<PreparedHistoryEntry>,
    ) -> Result<Vec<u64>, DaemonError> {
        if prepared.is_empty() {
            return Ok(Vec::new());
        }
        let (entries, events): (Vec<_>, Vec<_>) = prepared
            .into_iter()
            .filter_map(|item| {
                let sequence = item.sequence?;
                let entry = self
                    .room_secret_observations
                    .protect_transcript_entry(item.entry);
                let event =
                    crate::history::HistoryEvent::transcript(sequence, &entry, item.context);
                Some((entry, event))
            })
            .unzip();
        if events.is_empty() {
            return Ok(Vec::new());
        }
        let (updates, sequences) = {
            let _append_guard = self.transcript_history_append_guard();
            match self.operational_history_store.append_many(&events) {
                Ok(()) => {
                    let mut updates = Vec::new();
                    for (entry, event) in entries.iter().zip(events.iter()) {
                        if is_unread_output_history_entry(entry) {
                            if let Some(agent_id) = entry.agent_id.as_deref() {
                                updates.push((
                                    entry.session_id.clone(),
                                    agent_id.to_string(),
                                    Some(event.sequence),
                                ));
                            }
                        }
                    }
                    if self.history_archive_enabled() {
                        if let Err(error) = self
                            .operational_history_store
                            .enqueue_archive_events(&events)
                        {
                            crate::logging::warn_with_fields(
                                "daemon.history",
                                "failed to enqueue history archive events",
                                serde_json::json!({
                                    "session_id": entries.first().map(|entry| entry.session_id.as_str()),
                                    "entry_count": entries.len(),
                                    "error": error.to_string(),
                                }),
                            );
                        }
                    }
                    (updates, events.iter().map(|event| event.sequence).collect())
                }
                Err(error) => {
                    // A read or tool cleanup can drain the write job before the
                    // final poll. Only the captured turn owns this failure.
                    for event in &events {
                        if let (Some(run), Some(prompt)) =
                            (&event.provider_run_id, &event.prompt_id)
                        {
                            self.structured_output_records
                                .note_lost_history_write(run, Some(prompt.clone()));
                        }
                    }
                    crate::logging::warn_with_fields(
                        "daemon.history",
                        "failed to append operational history batch",
                        serde_json::json!({
                            "session_id": entries.first().map(|entry| entry.session_id.as_str()),
                            "entry_count": entries.len(),
                            "error": error.to_string(),
                        }),
                    );
                    return Err(error);
                }
            }
        };
        for update in updates {
            self.apply_agent_output_sequence_update(Some(update));
        }
        Ok(sequences)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing append_user_prompt_history operation signature and explicit context arguments"
    )]
    pub fn append_user_prompt_history(
        &self,
        session_id: &str,
        source_attachment_id: &str,
        agent_id: &str,
        prompt: &str,
        attachments: &[crate::session::PromptAttachment],
        prompt_origin: crate::session::PromptOrigin,
        prompt_id: Option<&str>,
        workflow_run_id: Option<&str>,
        workflow_node_run_id: Option<&str>,
        timestamp_ms: Option<u64>,
        prompt_author: Option<&str>,
    ) -> Result<(), DaemonError> {
        // Take the session snapshot before the transcript mutex for the same
        // lock-order reason as provider-output history appends below.
        let _ = self.session_snapshot_without_projection_update(session_id)?;
        let mut entry = crate::history::SessionHistoryEntry::user_prompt_with_attachments(
            session_id,
            source_attachment_id,
            agent_id,
            crate::prompt_transcript::render_prompt_transcript(prompt, attachments),
            attachments,
        )
        .with_prompt_origin(prompt_origin);
        entry.prompt_author = prompt_author.map(str::to_string);
        if let Some(timestamp_ms) = timestamp_ms {
            entry.timestamp_ms = timestamp_ms;
        }
        entry.merge_key = prompt_id.map(user_prompt_history_merge_key);
        self.append_prompt_boundary_history(entry, prompt_id, workflow_run_id, workflow_node_run_id)
    }

    /// A provider's own turn resumes `prompt_id`, a prompt held for its background calls: its
    /// boundary marks where the prompt's answer continues.
    pub fn append_resumed_prompt_history(
        &self,
        session_id: &str,
        source_attachment_id: &str,
        agent_id: &str,
        prompt: &str,
        prompt_id: &str,
        timestamp_ms: u64,
    ) -> Result<(), DaemonError> {
        let _ = self.session_snapshot_without_projection_update(session_id)?;
        let mut entry = crate::history::SessionHistoryEntry::user_prompt_with_attachments(
            session_id,
            source_attachment_id,
            agent_id,
            prompt.to_string(),
            &[],
        )
        .with_prompt_origin(crate::session::PromptOrigin::Notification);
        entry.timestamp_ms = timestamp_ms;
        entry.merge_key = Some(crate::history::resumed_prompt_merge_key(prompt_id));
        self.append_prompt_boundary_history(entry, Some(prompt_id), None, None)
    }

    pub fn append_prompt_boundary_history(
        &self,
        entry: crate::history::SessionHistoryEntry,
        prompt_id: Option<&str>,
        workflow_run_id: Option<&str>,
        workflow_node_run_id: Option<&str>,
    ) -> Result<(), DaemonError> {
        let context = self.operational_history_context(
            &entry,
            prompt_id,
            workflow_run_id,
            workflow_node_run_id,
        );
        let _append_guard = self.transcript_history_append_guard();
        if let Err(error) = self.append_operational_history_entry_unlocked(&entry, context) {
            warn_operational_history_append_failed(&entry, &error);
            return Err(error);
        }
        Ok(())
    }

    /// Writes a restored active prompt from durable state back into operational history
    /// if the previous kernel crashed while the prompt was still held in memory waiting
    /// for a busy history file.
    pub fn ensure_active_prompt_recorded_in_history(
        &self,
        session_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<bool, DaemonError> {
        let merge_key = user_prompt_history_merge_key(prompt.id());
        if self.operational_history_store.has_event_merge_key(
            session_id,
            Some(prompt.target_agent_id()),
            &merge_key,
        )? {
            return Ok(false);
        }
        self.append_started_user_prompt_history(
            session_id,
            prompt.source_attachment_id(),
            prompt,
            prompt.created_at_ms(),
        )?;
        Ok(true)
    }

    pub fn record_started_user_prompt(
        &self,
        session_id: &str,
        source_attachment_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<u64, DaemonError> {
        // A queued prompt's creation time is its queue-admission time, not its
        // turn start. Persist the activation time here so history hydration
        // cannot place a promoted prompt inside the preceding active turn.
        let prompt_sent_at_ms = crate::session::unix_epoch_ms();
        if let Err(error) = self.append_started_user_prompt_history(
            session_id,
            source_attachment_id,
            prompt,
            prompt_sent_at_ms,
        ) {
            // The prompt was already accepted and promoted to the active turn.
            // Keep dispatching so the message is never lost or stranded in Working,
            // and notify the Room that its history boundary could not be written.
            self.notify_accepted_prompt_history_write_failed(
                session_id,
                Some(prompt.target_agent_id()),
                &error,
            );
        }
        self.note_started_prompt_sent_at(session_id, prompt.target_agent_id(), prompt_sent_at_ms)?;
        Ok(prompt_sent_at_ms)
    }

    /// Admission notes a turn start before mirroring its prompt state, so one
    /// durable prompt-state commit carries both the started prompt and its time.
    pub fn note_started_prompt_sent_at(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_sent_at_ms: u64,
    ) -> Result<(), DaemonError> {
        self.agent_store
            .note_prompt_sent_at(agent_id, prompt_sent_at_ms)?;
        self.session_store
            .note_prompt_sent(session_id, agent_id, prompt_sent_at_ms)?;
        Ok(())
    }

    pub fn append_started_user_prompt_history(
        &self,
        session_id: &str,
        source_attachment_id: &str,
        prompt: &crate::session::PromptQueueItem,
        prompt_sent_at_ms: u64,
    ) -> Result<(), DaemonError> {
        let prompt_text = crate::prompt_transcript::workflow_prompt_history_text(prompt);
        self.append_user_prompt_history(
            session_id,
            source_attachment_id,
            prompt.target_agent_id(),
            &prompt_text,
            prompt.attachments(),
            prompt.prompt_origin(),
            Some(prompt.id()),
            prompt.workflow_run_id(),
            prompt.workflow_node_run_id(),
            Some(prompt_sent_at_ms),
            prompt.prompt_author(),
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing append_steering_prompt_history operation signature and explicit context arguments"
    )]
    pub fn append_steering_prompt_history(
        &self,
        session_id: &str,
        provider_run_id: &str,
        active_prompt_id: &str,
        source_attachment_id: &str,
        agent_id: &str,
        prompt_id: &str,
        prompt: &str,
        attachments: &[crate::session::PromptAttachment],
        prompt_origin: crate::session::PromptOrigin,
    ) -> Result<u64, DaemonError> {
        if prompt_origin == crate::session::PromptOrigin::Notification {
            // Bind before the provider write, including an uncertain steer. Its
            // turn must retain every notification lineage it may have received.
            self.durable_state_store.bind_agent_notification_steer(
                session_id,
                prompt_id,
                active_prompt_id,
            )?;
        }
        // Resolve canonical ownership before the transcript/projection locks.
        let public_owner = self
            .session_store
            .get_session(session_id)?
            .owner_user_id()
            .to_owned();
        let _append_guard = self.transcript_history_append_guard();
        let agent = self.agent_store.get_agent(agent_id)?;
        let (history_provider_run_id, provider_run) =
            if let Some(remote_execution) = agent.remote_execution() {
                let projected_provider_run_id = crate::provider::projected_leased_provider_run_id(
                    &remote_execution.leased_agent_id,
                    provider_run_id,
                );
                let provider_run = self
                    .provider_run_projection
                    .get(&projected_provider_run_id)
                    .or_else(|| {
                        self.provider_run_projection
                            .get_for_agent(session_id, agent_id)
                    })
                    .filter(|run| run.session_id() == session_id);
                (projected_provider_run_id, provider_run)
            } else {
                let provider_run = self
                    .provider_store
                    .get_run(provider_run_id)
                    .ok()
                    .or_else(|| self.provider_run_projection.get(provider_run_id));
                if provider_run
                    .as_ref()
                    .is_some_and(|run| run.session_id() != session_id)
                {
                    return Err(DaemonError::ProviderRunNotInSession {
                        session_id: session_id.to_string(),
                        provider_run_id: provider_run_id.to_string(),
                    });
                }
                (provider_run_id.to_string(), provider_run)
            };
        let mut metadata = std::collections::BTreeMap::new();
        metadata.insert(
            "merge_key".to_string(),
            serde_json::Value::String(crate::history::steering_prompt_merge_key(prompt_id)),
        );
        metadata.insert(
            "source_attachment_id".to_string(),
            serde_json::Value::String(source_attachment_id.to_string()),
        );
        if prompt_origin != crate::session::PromptOrigin::Chariox {
            metadata.insert(
                "prompt_origin".to_string(),
                serde_json::to_value(prompt_origin).unwrap_or(serde_json::Value::Null),
            );
        }
        if !attachments.is_empty() {
            metadata.insert(
                "attachments".to_string(),
                serde_json::to_value(
                    attachments
                        .iter()
                        .map(crate::history::SessionHistoryPromptAttachment::from_prompt_attachment)
                        .collect::<Vec<_>>(),
                )
                .unwrap_or(serde_json::Value::Null),
            );
        }
        let active_turn = self.active_turns.get(&history_provider_run_id);
        let context = crate::history::HistoryEventTurnContext {
            public_history_owner_user_id: Some(public_owner),
            session_id: Some(session_id.to_string()),
            agent_id: Some(agent_id.to_string()),
            provider: Some(
                provider_run
                    .as_ref()
                    .map(|run| run.provider())
                    .unwrap_or_else(|| agent.provider())
                    .to_string(),
            ),
            model: provider_run
                .as_ref()
                .map(|run| run.model().to_string())
                .or_else(|| agent.model().map(str::to_string)),
            turn_id: active_turn
                .as_ref()
                .map(|turn| turn.trace_id.clone())
                .or_else(|| Some(active_prompt_id.to_string())),
            prompt_id: Some(active_prompt_id.to_string()),
            provider_run_id: Some(history_provider_run_id),
            provider_session_id: provider_run
                .as_ref()
                .and_then(|run| run.provider_session_id())
                .map(str::to_string),
            worktree_path: provider_run
                .as_ref()
                .and_then(|run| run.working_directory())
                .map(|path| path.display().to_string()),
            ..crate::history::HistoryEventTurnContext::default()
        };
        let content = self.room_secret_observations.scrub_text_or_withhold(
            session_id,
            &crate::prompt_transcript::render_prompt_transcript(prompt, attachments),
        );
        let metadata = match self.room_secret_observations.scrub(session_id, metadata) {
            Ok(scrubbed) => scrubbed,
            Err(_) => {
                // Preserve structural steering keys even when secret scrubbing fails so steered prompts
                // never split into top-level 0s turns in outline projection.
                let mut fallback = std::collections::BTreeMap::new();
                fallback.insert(
                    "merge_key".to_string(),
                    serde_json::Value::String(crate::history::steering_prompt_merge_key(prompt_id)),
                );
                fallback.insert(
                    "source_attachment_id".to_string(),
                    serde_json::Value::String(source_attachment_id.to_string()),
                );
                if prompt_origin != crate::session::PromptOrigin::Chariox {
                    fallback.insert(
                        "prompt_origin".to_string(),
                        serde_json::to_value(prompt_origin).unwrap_or(serde_json::Value::Null),
                    );
                }
                fallback
            }
        };
        let event = self.operational_history_store.append_operational_event(
            crate::history::HistoryEventKind::UserPrompt,
            Some(crate::history::HistoryEventRole::User),
            Some(content),
            metadata,
            context,
        )?;
        if self.history_archive_enabled() && event.sequence > 0 {
            self.enqueue_history_archive_event(&event);
        }
        Ok(event.sequence)
    }

    pub fn transcript_history_append_guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.transcript_history_append_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn echo_prompt_to_other_attachments(
        &self,
        session_id: &str,
        provider_run_id: &str,
        prompt_id: &str,
        source_attachment_id: &str,
        prompt: &str,
        attachments: &[crate::session::PromptAttachment],
    ) {
        // Kernel-internal recovery envelopes carry provider resume text, not
        // user input. The local dispatch runtime guards its own call site, but
        // remote-lease dispatchers reach this helper too; centralize the
        // guard so no caller can leak the envelope into prompt-echo output.
        if crate::runtime::state::is_internal_recovery_prompt_attachment(source_attachment_id) {
            return;
        }
        let recipient_attachment_ids = self
            .attachment_store
            .list_session_attachment_ids(session_id)
            .into_iter()
            .filter(|attachment_id| attachment_id != source_attachment_id)
            .collect::<Vec<_>>();
        self.echo_prompt_to_attachments(
            session_id,
            provider_run_id,
            None,
            prompt_id,
            source_attachment_id,
            prompt,
            attachments,
            recipient_attachment_ids,
            None,
            None,
            None,
        );
    }

    pub fn echo_promoted_queued_prompt_to_attachments(
        &self,
        session_id: &str,
        provider_run_id: &str,
        prompt_id: &str,
        source_attachment_id: &str,
        prompt: &str,
        attachments: &[crate::session::PromptAttachment],
    ) {
        let recipient_attachment_ids = self
            .attachment_store
            .list_session_attachment_ids(session_id);
        self.echo_prompt_to_attachments(
            session_id,
            provider_run_id,
            None,
            prompt_id,
            source_attachment_id,
            prompt,
            attachments,
            recipient_attachment_ids,
            None,
            None,
            None,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn echo_steering_prompt_to_other_attachments(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: &str,
        prompt_id: &str,
        prompt_source_attachment_id: &str,
        steering_attachment_id: &str,
        prompt: &str,
        attachments: &[crate::session::PromptAttachment],
        prompt_origin: crate::session::PromptOrigin,
        sequence: Option<u64>,
    ) {
        let recipient_attachment_ids = self
            .attachment_store
            .list_session_attachment_ids(session_id)
            .into_iter()
            .filter(|attachment_id| attachment_id != steering_attachment_id)
            .collect::<Vec<_>>();
        self.echo_prompt_to_attachments(
            session_id,
            provider_run_id,
            Some(agent_id),
            prompt_id,
            prompt_source_attachment_id,
            prompt,
            attachments,
            recipient_attachment_ids,
            Some(prompt_origin),
            Some(crate::history::steering_prompt_merge_key(prompt_id)),
            sequence.filter(|&seq| seq > 0),
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn echo_prompt_to_attachments(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id_override: Option<&str>,
        prompt_id: &str,
        source_attachment_id: &str,
        prompt: &str,
        attachments: &[crate::session::PromptAttachment],
        recipient_attachment_ids: Vec<String>,
        prompt_origin_override: Option<crate::session::PromptOrigin>,
        merge_key: Option<String>,
        sequence: Option<u64>,
    ) {
        if let Some(echo) = self.prepare_prompt_echo(
            session_id,
            provider_run_id,
            agent_id_override,
            prompt_id,
            source_attachment_id,
            prompt,
            attachments,
            recipient_attachment_ids,
            prompt_origin_override,
            merge_key,
            sequence,
        ) {
            self.show_prepared_prompt_echo(&echo);
            self.notify_metaagent_trace_activity(session_id, echo.agent_id.as_deref());
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_prompt_echo(
        &self,
        session_id: &str,
        provider_run_id: &str,
        agent_id_override: Option<&str>,
        prompt_id: &str,
        source_attachment_id: &str,
        prompt: &str,
        attachments: &[crate::session::PromptAttachment],
        recipient_attachment_ids: Vec<String>,
        prompt_origin_override: Option<crate::session::PromptOrigin>,
        merge_key: Option<String>,
        sequence: Option<u64>,
    ) -> Option<PreparedPromptEcho> {
        if recipient_attachment_ids.is_empty() {
            return None;
        }
        let mut bytes = self
            .room_secret_observations
            .scrub_text_or_withhold(
                session_id,
                &crate::prompt_transcript::render_prompt_transcript(prompt, attachments),
            )
            .into_bytes();
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        let agent_id = agent_id_override.map(str::to_string).or_else(|| {
            self.provider_store
                .get_run(provider_run_id)
                .ok()
                .and_then(|run| run.agent_instance_id().map(str::to_string))
        });
        // Leased worker runs are projections, not home provider-store entries.
        // Resolve the echo's scope from its exact kernel-owned home prompt.
        let agent_id = agent_id.or_else(|| {
            let session = self.session_store.get_session(session_id).ok()?;
            self.agent_store
                .get_session_agents(session_id)
                .iter()
                .find_map(|agent| {
                    self.prompt_state_owner
                        .active_prompt_for_agent(&session, agent.id())
                        .filter(|active| active.id() == prompt_id)
                        .map(|_| agent.id().to_string())
                })
        });
        // Ordinary and promoted prompts were stored before their echo; name
        // that history row so clients place the echo by sequence.
        let sequence = sequence.or_else(|| {
            self.operational_history_store
                .load_latest_user_prompt_events(session_id, agent_id.as_deref()?, None, 8)
                .ok()?
                .into_iter()
                .rev()
                .find(|event| event.prompt_id.as_deref() == Some(prompt_id))
                .map(|event| event.sequence)
        });
        let prompt_origin = prompt_origin_override.or_else(|| {
            agent_id.as_deref().and_then(|agent_id| {
                self.session_store
                    .get_session(session_id)
                    .ok()
                    .and_then(|session| {
                        self.prompt_state_owner
                            .active_prompt_for_agent(&session, agent_id)
                    })
                    .filter(|prompt| prompt.id() == prompt_id)
                    .map(|prompt| prompt.prompt_origin())
            })
        });
        let recipient_attachment_ids = self.agent_trace_recipient_attachment_ids(
            session_id,
            agent_id.as_deref(),
            recipient_attachment_ids,
        );
        let recipient_attachment_ids = self.with_metaagent_trace_recipient_ids(
            session_id,
            agent_id.as_deref(),
            recipient_attachment_ids,
        );
        Some(PreparedPromptEcho {
            session_id: session_id.to_string(),
            provider_run_id: provider_run_id.to_string(),
            agent_id,
            prompt_id: prompt_id.to_string(),
            prompt_origin,
            source_attachment_id: source_attachment_id.to_string(),
            merge_key,
            sequence,
            recipient_attachment_ids,
            bytes,
        })
    }

    /// Takes the terminal stream's lock only.
    pub fn show_prepared_prompt_echo(&self, echo: &PreparedPromptEcho) {
        self.terminal_stream.fan_out_prompt_output_with_merge_key(
            &echo.session_id,
            &echo.provider_run_id,
            echo.agent_id.as_deref(),
            &echo.prompt_id,
            echo.prompt_origin,
            &echo.source_attachment_id,
            echo.merge_key.clone(),
            echo.sequence,
            echo.recipient_attachment_ids.clone(),
            &echo.bytes,
        );
    }

    /// The echo of a message another machine is about to be recorded as having taken. A message
    /// that waited in the queue goes to every window, one sent directly to all but its sender's.
    pub fn prepare_remote_dispatch_echo(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        worker_run_id: &str,
    ) -> Option<PreparedPromptEcho> {
        let session = self.session_store.get_session(&dispatch.session_id).ok()?;
        let prompt = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, &dispatch.agent_id)
            .filter(|active| active.id() == dispatch.prompt_id)?;
        let mut recipient_attachment_ids = self
            .attachment_store
            .list_session_attachment_ids(&dispatch.session_id);
        let provider_run_id = if prompt.durable_initially_queued() == Some(true) {
            crate::provider::projected_leased_provider_run_id(
                &dispatch.leased_agent_id,
                worker_run_id,
            )
        } else {
            // A recovery envelope carries the provider's resume text, not a person's message.
            if crate::runtime::state::is_internal_recovery_prompt_attachment(
                &dispatch.source_attachment_id,
            ) {
                return None;
            }
            recipient_attachment_ids.retain(|id| id != &dispatch.source_attachment_id);
            worker_run_id.to_string()
        };
        self.prepare_prompt_echo(
            &dispatch.session_id,
            &provider_run_id,
            Some(&dispatch.agent_id),
            &dispatch.prompt_id,
            &dispatch.source_attachment_id,
            &dispatch.prompt,
            &dispatch.attachments,
            recipient_attachment_ids,
            None,
            None,
            None,
        )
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

    pub fn agent_owner_recipient_attachment_ids(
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

    pub fn with_metaagent_trace_recipient_ids(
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

    pub fn notify_metaagent_trace_activity(&self, session_id: &str, agent_id: Option<&str>) {
        if let Some(agent_id) = agent_id {
            self.metaagent_trace_subscriptions
                .record_target_activity(session_id, agent_id);
        }
    }
}

/// A prompt echo with everything read that needs a lock, ready to show.
#[derive(Debug)]
pub struct PreparedPromptEcho {
    session_id: String,
    provider_run_id: String,
    agent_id: Option<String>,
    prompt_id: String,
    prompt_origin: Option<crate::session::PromptOrigin>,
    source_attachment_id: String,
    merge_key: Option<String>,
    sequence: Option<u64>,
    recipient_attachment_ids: Vec<String>,
    bytes: Vec<u8>,
}

pub fn warn_operational_history_append_failed(
    entry: &crate::history::SessionHistoryEntry,
    error: &DaemonError,
) {
    crate::logging::warn_with_fields(
        "daemon.history",
        "failed to append operational history",
        serde_json::json!({
            "session_id": entry.session_id.as_str(),
            "error": error.to_string(),
        }),
    );
}

pub fn user_prompt_history_merge_key(prompt_id: &str) -> String {
    format!(
        "{}{prompt_id}",
        crate::history::STARTED_PROMPT_MERGE_KEY_PREFIX
    )
}
