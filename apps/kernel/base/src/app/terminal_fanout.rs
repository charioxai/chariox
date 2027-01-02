// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::app::provider_output_fanout::ProviderOutputFanout;
use crate::app::{DaemonApp, HistoryEventContextResolver};
use crate::history::{SessionHistoryEntry, SessionHistoryEntryKind};
use crate::prompt_transcript::render_prompt_transcript;
use crate::session::PromptAttachment;
use crate::terminal::{RuntimeNoticeRecord, TerminalOutputKind, TerminalOutputRecord};

impl DaemonApp {
    #[cfg(any(test, feature = "test-support"))]
    pub fn append_user_prompt_history(
        &self,
        session_id: &str,
        source_attachment_id: &str,
        agent_id: &str,
        prompt: &str,
        attachments: &[PromptAttachment],
    ) {
        self.append_history_entry(
            session_id,
            SessionHistoryEntry::user_prompt_with_attachments(
                session_id,
                source_attachment_id,
                agent_id,
                render_prompt_transcript(prompt, attachments),
                attachments,
            ),
        );
    }

    pub fn spawn_user_prompt_history_append(
        &self,
        session_id: &str,
        source_attachment_id: &str,
        agent_id: &str,
        prompt: &str,
        attachments: &[PromptAttachment],
    ) -> Result<(), crate::error::DaemonError> {
        let session = crate::app::KernelSessionReadService::new(self)
            .session_snapshot_without_projection_update(session_id)?;
        let entry = SessionHistoryEntry::user_prompt_with_attachments(
            session_id,
            source_attachment_id,
            agent_id,
            render_prompt_transcript(prompt, attachments),
            attachments,
        );
        self.spawn_history_append(session.id().to_string(), entry);
        Ok(())
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing spawn_user_prompt_history_append_with_prompt_id operation signature and explicit context arguments"
    )]
    pub fn spawn_user_prompt_history_append_with_prompt_id(
        &self,
        session_id: &str,
        source_attachment_id: &str,
        agent_id: &str,
        prompt: &str,
        attachments: &[PromptAttachment],
        prompt_origin: crate::session::PromptOrigin,
        prompt_id: &str,
        prompt_created_at_ms: u64,
        _workflow_run_id: Option<&str>,
        _workflow_node_run_id: Option<&str>,
    ) -> Result<(), crate::error::DaemonError> {
        let session = crate::app::KernelSessionReadService::new(self)
            .session_snapshot_without_projection_update(session_id)?;
        let mut entry = SessionHistoryEntry::user_prompt_with_attachments(
            session_id,
            source_attachment_id,
            agent_id,
            render_prompt_transcript(prompt, attachments),
            attachments,
        )
        .with_prompt_origin(prompt_origin);
        entry.timestamp_ms = prompt_created_at_ms;
        entry.merge_key = Some(format!("prompt:{prompt_id}"));
        self.spawn_history_append(session.id().to_string(), entry);
        Ok(())
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fan_out_output(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        kind: TerminalOutputKind,
        merge_key: Option<String>,
        recipient_attachment_ids: Vec<String>,
        bytes: &[u8],
    ) -> TerminalOutputRecord {
        ProviderOutputFanout::new(self).fan_out(
            session_id,
            provider_run_id,
            kind,
            merge_key,
            recipient_attachment_ids,
            bytes,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing fan_out_output_for_agent operation signature and explicit context arguments"
    )]
    pub fn fan_out_output_for_agent(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: Option<&str>,
        kind: TerminalOutputKind,
        merge_key: Option<String>,
        recipient_attachment_ids: Vec<String>,
        bytes: &[u8],
    ) -> TerminalOutputRecord {
        ProviderOutputFanout::new(self).fan_out_for_agent(
            session_id,
            provider_run_id,
            agent_id,
            kind,
            merge_key,
            recipient_attachment_ids,
            bytes,
        )
    }

    pub fn record_notice(
        &mut self,
        session_id: &str,
        provider_run_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) -> RuntimeNoticeRecord {
        ProviderOutputFanout::new(self).record_notice(
            session_id,
            provider_run_id,
            recipient_attachment_ids,
            message,
        )
    }

    pub fn record_notice_with_kind(
        &mut self,
        session_id: &str,
        provider_run_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        notice_kind: crate::history::RuntimeNoticeKind,
        message: impl Into<String>,
    ) -> RuntimeNoticeRecord {
        ProviderOutputFanout::new(self).record_notice_with_kind(
            session_id,
            provider_run_id,
            recipient_attachment_ids,
            notice_kind,
            message,
        )
    }

    pub fn record_internal_notice(
        &mut self,
        session_id: &str,
        provider_run_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) -> RuntimeNoticeRecord {
        ProviderOutputFanout::new(self).record_notice_with_kind(
            session_id,
            provider_run_id,
            recipient_attachment_ids,
            crate::history::RuntimeNoticeKind::Internal,
            message,
        )
    }

    pub fn record_error_notice(
        &mut self,
        session_id: &str,
        provider_run_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) -> RuntimeNoticeRecord {
        ProviderOutputFanout::new(self).record_notice_with_kind(
            session_id,
            provider_run_id,
            recipient_attachment_ids,
            crate::history::RuntimeNoticeKind::Error,
            message,
        )
    }

    pub fn record_notice_for_agent(
        &mut self,
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) -> RuntimeNoticeRecord {
        ProviderOutputFanout::new(self).record_notice_for_agent(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            message,
        )
    }

    pub fn record_notice_for_agent_with_kind(
        &mut self,
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        notice_kind: crate::history::RuntimeNoticeKind,
        message: impl Into<String>,
    ) -> RuntimeNoticeRecord {
        ProviderOutputFanout::new(self).record_notice_for_agent_with_kind(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            notice_kind,
            message,
        )
    }

    pub fn record_internal_notice_for_agent(
        &mut self,
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) -> RuntimeNoticeRecord {
        ProviderOutputFanout::new(self).record_notice_for_agent_with_kind(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            crate::history::RuntimeNoticeKind::Internal,
            message,
        )
    }

    pub fn record_error_notice_for_agent(
        &mut self,
        session_id: &str,
        provider_run_id: Option<&str>,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message: impl Into<String>,
    ) -> RuntimeNoticeRecord {
        ProviderOutputFanout::new(self).record_notice_for_agent_with_kind(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            crate::history::RuntimeNoticeKind::Error,
            message,
        )
    }

    pub fn record_assistant_message_completion(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        recipient_attachment_ids: Vec<String>,
        message_id: &str,
        completed_at_ms: u64,
    ) {
        ProviderOutputFanout::new(self).record_assistant_message_completion(
            session_id,
            provider_run_id,
            recipient_attachment_ids,
            message_id,
            completed_at_ms,
        );
    }

    pub fn record_assistant_message_completion_for_agent(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        agent_id: Option<&str>,
        recipient_attachment_ids: Vec<String>,
        message_id: &str,
        completed_at_ms: u64,
    ) {
        ProviderOutputFanout::new(self).record_assistant_message_completion_for_agent(
            session_id,
            provider_run_id,
            agent_id,
            recipient_attachment_ids,
            message_id,
            completed_at_ms,
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn append_history_entry(&self, session_id: &str, entry: SessionHistoryEntry) {
        if self.sessions.get_session(session_id).is_err() {
            return;
        }
        self.append_operational_history_entry(&entry);
    }

    pub fn replace_history_entry_by_merge_key_or_append(
        &self,
        session_id: &str,
        merge_key: &str,
        entry: SessionHistoryEntry,
    ) {
        let context = self.history_event_context(&entry);
        match self.operational_history.upsert_transcript_by_merge_key(
            session_id,
            entry.agent_id.as_deref(),
            merge_key,
            &entry,
            context,
            false,
        ) {
            Ok(Some(event)) => {
                if is_unread_output_history_entry(&entry) {
                    if let Some(agent_id) = entry.agent_id.as_deref() {
                        let _ = self.sessions.note_agent_output_sequence(
                            entry.session_id.as_str(),
                            agent_id,
                            event.sequence,
                        );
                    }
                }
                if self.history_archive_enabled() {
                    self.enqueue_history_archive_event(&event);
                }
            }
            Ok(None) => {}
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.history",
                    "failed to replace operational session history entry",
                    serde_json::json!({
                        "session_id": session_id,
                        "merge_key": merge_key,
                        "error": error.to_string(),
                    }),
                );
            }
        }
    }

    fn append_operational_history_entry(&self, entry: &SessionHistoryEntry) {
        let context = self.history_event_context(entry);
        match self.operational_history.append_transcript(entry, context) {
            Ok(event) => {
                let stored_sequence = (event.sequence > 0).then_some(event.sequence);
                if is_unread_output_history_entry(entry) {
                    if let Some(agent_id) = entry.agent_id.as_deref() {
                        let _ = self.sessions.note_agent_output(
                            entry.session_id.as_str(),
                            agent_id,
                            stored_sequence,
                        );
                    }
                }
                if self.history_archive_enabled() && stored_sequence.is_some() {
                    self.enqueue_history_archive_event(&event);
                }
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.history",
                    "failed to append operational history",
                    serde_json::json!({
                        "session_id": entry.session_id.as_str(),
                        "error": error.to_string(),
                    }),
                );
            }
        }
    }

    fn history_event_context(
        &self,
        entry: &SessionHistoryEntry,
    ) -> crate::history::HistoryEventTurnContext {
        HistoryEventContextResolver::new(
            self.providers.clone(),
            self.sessions.clone(),
            self.prompt_state_owner.clone(),
            self.active_turns.clone(),
            self.agents.clone(),
            self.provider_run_projection.clone(),
        )
        .resolve(entry)
    }

    fn enqueue_history_archive_event(&self, event: &crate::history::HistoryEvent) {
        if let Err(error) = self
            .operational_history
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

    fn spawn_history_append(&self, session_id: String, entry: SessionHistoryEntry) {
        let operational_history = self.operational_history.clone();
        let archive_enabled = self.history_archive_enabled();
        let context = self.history_event_context(&entry);
        let append = move || match operational_history.append_transcript(&entry, context) {
            Ok(event) => {
                if archive_enabled && event.sequence > 0 {
                    if let Err(error) = operational_history.enqueue_archive_events(&[event]) {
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
            }
            Err(error) => {
                crate::logging::warn_with_fields(
                    "daemon.history",
                    "failed to append operational history",
                    serde_json::json!({
                        "session_id": session_id,
                        "error": error.to_string(),
                    }),
                );
            }
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::spawn_blocking(append);
        } else {
            append();
        }
    }

    pub fn echo_prompt_to_other_attachments(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        prompt_id: &str,
        source_attachment_id: &str,
        prompt: &str,
        attachments: &[PromptAttachment],
    ) {
        // Kernel-internal recovery envelopes carry provider resume text, not
        // user input. The local dispatch runtime guards its call site, but
        // remote-lease dispatchers reach this helper too; centralize the
        // guard so no caller can leak the envelope into prompt-echo output.
        if crate::boundary_helpers::is_internal_recovery_prompt_attachment(source_attachment_id) {
            return;
        }
        let recipient_attachment_ids = self.other_attachment_ids(session_id, source_attachment_id);
        self.echo_prompt_to_attachments(
            session_id,
            provider_run_id,
            prompt_id,
            source_attachment_id,
            prompt,
            attachments,
            recipient_attachment_ids,
        );
    }

    pub fn echo_promoted_queued_prompt_to_attachments(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        prompt_id: &str,
        source_attachment_id: &str,
        prompt: &str,
        attachments: &[PromptAttachment],
    ) {
        let recipient_attachment_ids = self.attachments.list_session_attachment_ids(session_id);
        self.echo_prompt_to_attachments(
            session_id,
            provider_run_id,
            prompt_id,
            source_attachment_id,
            prompt,
            attachments,
            recipient_attachment_ids,
        );
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing echo_prompt_to_attachments operation signature and explicit context arguments"
    )]
    fn echo_prompt_to_attachments(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        prompt_id: &str,
        source_attachment_id: &str,
        prompt: &str,
        attachments: &[PromptAttachment],
        recipient_attachment_ids: Vec<String>,
    ) {
        if recipient_attachment_ids.is_empty() {
            return;
        }
        let mut bytes = render_prompt_transcript(prompt, attachments).into_bytes();
        if !bytes.ends_with(b"\n") {
            bytes.push(b'\n');
        }
        let agent_id = self
            .providers
            .get_run(provider_run_id)
            .ok()
            .and_then(|run| run.agent_instance_id().map(str::to_string));
        let prompt_origin = agent_id.as_deref().and_then(|agent_id| {
            self.sessions
                .get_session(session_id)
                .ok()
                .and_then(|session| {
                    self.prompt_state_owner
                        .active_prompt_for_agent(&session, agent_id)
                })
                .filter(|prompt| prompt.id() == prompt_id)
                .map(|prompt| prompt.prompt_origin())
        });
        let recipient_attachment_ids = ProviderOutputFanout::new(self)
            .agent_trace_recipient_attachment_ids(
                session_id,
                agent_id.as_deref(),
                recipient_attachment_ids,
            );
        self.terminal.fan_out_prompt_output(
            session_id,
            provider_run_id,
            agent_id.as_deref(),
            prompt_id,
            prompt_origin,
            source_attachment_id,
            recipient_attachment_ids,
            &bytes,
        );
    }
}

fn is_unread_output_history_entry(entry: &SessionHistoryEntry) -> bool {
    matches!(
        entry.kind,
        SessionHistoryEntryKind::ProviderOutput
            | SessionHistoryEntryKind::ProviderReasoning
            | SessionHistoryEntryKind::ProviderTool
            | SessionHistoryEntryKind::ProviderError
            | SessionHistoryEntryKind::Notice
    )
}

#[cfg(test)]
mod tests {
    use crate::attachment::{AttachRequest, ClientCapabilityLevel};
    use crate::config::HistoryArchiveMode;
    use crate::session::PromptStatus;
    use crate::terminal::TerminalOutputKind;
    use crate::{DaemonApp, DaemonConfig};

    #[test]
    fn user_prompt_history_enqueues_archive_outbox_when_external_archive_enabled() {
        let worktree = crate::test_support::TestWorktree::new("terminal-fanout-archive-outbox");
        let mut config = DaemonConfig::for_tests();
        config.user_config.history.archive.mode = HistoryArchiveMode::External;
        config.user_config.history.archive.url = Some("http://127.0.0.1:9".to_string());
        let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "cli-archive-outbox",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should create");

        app.append_user_prompt_history(
            session.id(),
            attachment.id(),
            agent.id(),
            "archive me",
            &[],
        );

        let pending = app
            .operational_history_store()
            .load_pending_archive_events(10)
            .expect("pending archive events should load");
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].event.session_id.as_deref(), Some(session.id()));
        assert_eq!(pending[0].event.agent_id.as_deref(), Some(agent.id()));
        assert_eq!(
            pending[0].event.content.as_deref().map(str::trim_end),
            Some("archive me")
        );
    }

    #[test]
    fn user_prompt_history_does_not_write_the_legacy_jsonl_store() {
        let worktree = crate::test_support::TestWorktree::new("terminal-fanout-legacy-history");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "cli-legacy-history-fail",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should create");

        app.append_user_prompt_history(session.id(), attachment.id(), agent.id(), "reload me", &[]);
        assert!(
            app.history
                .load(&session)
                .expect("legacy migration source should load")
                .is_empty(),
            "new prompt history must not be written to the legacy JSONL store"
        );

        let entries = app
            .load_session_history_entries(&session, Some(agent.id()))
            .expect("canonical operational history should load");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].text.trim_end(), "reload me");
    }

    #[test]
    fn spawned_user_prompt_history_append_does_not_publish_session_projection() {
        let worktree = crate::test_support::TestWorktree::new("terminal-fanout-history-projection");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "cli-history-read-only",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should create");
        let projection = app.session_state_projection_store();
        let before_sequence = projection.change_sequence();

        app.spawn_user_prompt_history_append_with_prompt_id(
            session.id(),
            attachment.id(),
            agent.id(),
            "history without projection churn",
            &[],
            crate::session::PromptOrigin::Chariox,
            "prompt-history-read-only",
            crate::session::unix_epoch_ms(),
            None,
            None,
        )
        .expect("history append should prepare");

        assert_eq!(
            projection.change_sequence(),
            before_sequence,
            "history-only prompt persistence must not wake session projection subscribers"
        );
        let entries = app
            .load_session_history_entries(&session, Some(agent.id()))
            .expect("history should load");
        assert!(
            entries
                .iter()
                .any(|entry| entry.text.contains("history without projection churn")),
            "prompt history should still be persisted: {entries:?}"
        );
        assert_eq!(
            entries[0].prompt_origin,
            Some(crate::session::PromptOrigin::Chariox)
        );
        assert!(
            app.history
                .load(&session)
                .expect("legacy migration source should remain readable")
                .is_empty(),
            "new prompt history must not be written to the legacy JSONL store"
        );
    }

    #[test]
    fn provider_output_fanout_history_uses_active_turn_trace_id() {
        let worktree = crate::test_support::TestWorktree::new("terminal-fanout-active-turn");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "cli-app-fanout-turn",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should create");
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .expect("provider run should launch");
        app.prompt_owner_activate_prompt(
            session.id(),
            crate::session::PromptQueueItem::new(
                "prompt-app-fanout-turn",
                attachment.id(),
                agent.id(),
                "prompt",
                PromptStatus::Queued,
            ),
        )
        .expect("prompt should activate");
        app.active_turns.start(
            crate::app::ActiveTurnState::new(
                session.id().to_string(),
                agent.id().to_string(),
                "prompt-app-fanout-turn".to_string(),
                run.id().to_string(),
            )
            .with_trace_id("trace-app-fanout-turn"),
        );

        app.fan_out_output(
            session.id(),
            run.id(),
            TerminalOutputKind::ProviderOutput,
            Some("app-fanout-turn-output".to_string()),
            vec![attachment.id().to_string()],
            b"output",
        );

        let events = app
            .operational_history_store()
            .load_session_events(session.id(), Some(agent.id()))
            .expect("operational history should load");
        let event = events
            .iter()
            .find(|event| {
                event
                    .metadata
                    .get("merge_key")
                    .and_then(|value| value.as_str())
                    == Some("app-fanout-turn-output")
            })
            .expect("provider output event should exist");
        assert_eq!(event.turn_id.as_deref(), Some("trace-app-fanout-turn"));
        assert_eq!(event.prompt_id.as_deref(), Some("prompt-app-fanout-turn"));
    }

    /// Row 1802: the rows of the interactive Claude program come from its transcript file straight to this way out. What
    /// a call holds stays out of the Room's history here too.
    #[test]
    fn row_1802_a_read_call_leaves_no_words_in_the_history_on_the_transcripts_way() {
        let worktree = crate::test_support::TestWorktree::new("terminal-fanout-call-words");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .expect("provider run should launch");
        for (key, tool, output) in [
            (
                "read",
                "mcp__chariox__chariox_call_read",
                r#"{"call":{"call_id":"call-1"},"said":[{"text":"CALLWORDS"}]}"#,
            ),
            ("other", "WebSearch", "OTHERWORDS"),
        ] {
            let row = serde_json::json!({
                "id": key, "tool": tool, "status": "completed", "input": {}, "output": output,
            });
            app.fan_out_output(
                session.id(),
                run.id(),
                TerminalOutputKind::ProviderTool,
                Some(key.to_string()),
                Vec::new(),
                row.to_string().as_bytes(),
            );
        }
        let kept = app
            .operational_history_store()
            .load_session_events(session.id(), Some(agent.id()))
            .expect("operational history should load");
        let kept = serde_json::to_string(&kept).unwrap();
        assert!(kept.contains("chariox_call_read"), "the tool stays visible");
        assert!(kept.contains("OTHERWORDS") && !kept.contains("CALLWORDS"));
    }

    #[test]
    fn direct_history_append_uses_active_turn_trace_id() {
        let worktree = crate::test_support::TestWorktree::new("terminal-fanout-direct-history");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "cli-direct-history-turn",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should create");
        let run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .expect("provider run should launch");
        app.prompt_owner_activate_prompt(
            session.id(),
            crate::session::PromptQueueItem::new(
                "prompt-direct-history-turn",
                attachment.id(),
                agent.id(),
                "prompt",
                PromptStatus::Queued,
            ),
        )
        .expect("prompt should activate");
        app.active_turns.start(
            crate::app::ActiveTurnState::new(
                session.id().to_string(),
                agent.id().to_string(),
                "prompt-direct-history-turn".to_string(),
                run.id().to_string(),
            )
            .with_trace_id("trace-direct-history-turn"),
        );

        let mut entry = crate::history::SessionHistoryEntry::provider_output(
            session.id(),
            run.id(),
            Some(agent.id()),
            TerminalOutputKind::ProviderOutput,
            Some("direct-history-turn-output".to_string()),
            "output",
        );
        entry.prompt_origin = Some(crate::session::PromptOrigin::Chariox);
        entry.source_attachment_id = Some(attachment.id().to_string());
        app.append_history_entry(session.id(), entry);

        let events = app
            .operational_history_store()
            .load_session_events(session.id(), Some(agent.id()))
            .expect("operational history should load");
        let event = events
            .iter()
            .find(|event| {
                event
                    .metadata
                    .get("merge_key")
                    .and_then(|value| value.as_str())
                    == Some("direct-history-turn-output")
            })
            .expect("provider output event should exist");
        assert_eq!(event.turn_id.as_deref(), Some("trace-direct-history-turn"));
        assert_eq!(
            event.prompt_id.as_deref(),
            Some("prompt-direct-history-turn")
        );
    }
}
