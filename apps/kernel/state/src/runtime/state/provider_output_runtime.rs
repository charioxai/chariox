// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Provider output pumping and terminal snapshot orchestration.
//!
//! These methods bridge owned runtime state with provider processes/endpoints and translate
//! provider runtime events back into prompt/session mutations.

use super::*;

const PTY_PROMPT_SETTLE_QUIET_FOR: std::time::Duration = std::time::Duration::from_millis(50);
/// Claude's hooks and transcript are files: while its terminal is quiet (an
/// approval, a question or a long tool call) nothing else wakes the pump.
const CLAUDE_NATIVE_TURN_POLL: std::time::Duration = std::time::Duration::from_millis(250);

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Runs once after a pump took output from its program, before it looks for the turn to store
    /// it in.
    pub static AFTER_PTY_OUTPUT_TAKEN: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}

impl KernelRuntimeState {
    /// The last pump of an ended run. Its actor may have queued closing output while terminating
    /// (a compaction the run was cut off in is settled as failed): that output is applied to
    /// history like any live batch before the run stops being polled. Only its chunks are applied;
    /// a finished prompt or failure of an ended run is settled elsewhere.
    async fn close_ended_provider_run_output(
        &self,
        session_id: &str,
        provider_run_id: &str,
        recipient_attachment_ids: Vec<String>,
    ) -> Result<Vec<crate::terminal::TerminalOutputRecord>, DaemonError> {
        let owned = &self.owned;
        let mut records = Vec::new();
        let mut published_closing_output = false;
        for finished in owned
            .provider_store
            .drain_finished_structured_output_poll_jobs_for_run(provider_run_id)
        {
            let Ok(Some(batch)) = finished.result else {
                continue;
            };
            if batch.chunks.is_empty() {
                continue;
            }
            let closing = crate::provider::ProviderPromptSignalBatch {
                chunks: batch.chunks,
                ..Default::default()
            };
            let run_session_id = owned
                .provider_store
                .get_run(provider_run_id)
                .map(|run| run.session_id().to_string())
                .unwrap_or_else(|_| session_id.to_string());
            let prepared = self.prepare_owned_structured_output_batch(
                &run_session_id,
                provider_run_id,
                closing,
            )?;
            records.extend(
                self.publish_prepared_owned_structured_output_batch(
                    &run_session_id,
                    provider_run_id,
                    recipient_attachment_ids.clone(),
                    prepared,
                    &mut None,
                    false,
                )
                .await?,
            );
            published_closing_output = true;
        }
        // Closing batches carry only chunks, so publish_prepared_owned_structured_output_batch
        // does not flush on prompt/terminal settlement. Flush before the ended run stops polling.
        if published_closing_output {
            if let Err(error) = self.flush_provider_history(provider_run_id).await {
                crate::logging::warn_with_fields(
                    "daemon.provider_output",
                    "history flush failed while closing ended provider run output; stopping polling cleanly",
                    serde_json::json!({
                        "session_id": session_id,
                        "provider_run_id": provider_run_id,
                        "error": error.to_string(),
                    }),
                );
            }
        }
        records.extend(
            owned
                .structured_output_records
                .take_and_stop_polling(provider_run_id),
        );
        Ok(records)
    }

    pub async fn pump_owned_provider_output(
        &self,
        session_id: &str,
        provider_run_id: &str,
        recipient_attachment_ids: Vec<String>,
        initial_liveness_already_checked: bool,
    ) -> Result<Vec<crate::terminal::TerminalOutputRecord>, DaemonError> {
        self.publish_credential_copy_notices(session_id).await;
        let owned = &self.owned;
        self.reap_structured_prompt_jobs_and_dispatch();
        let mut provider_run = owned.ensure_provider_run_in_session(session_id, provider_run_id)?;
        let uses_structured_prompt_io = provider_run_uses_structured_output_pump(&provider_run);
        if !initial_liveness_already_checked
            && uses_structured_prompt_io
            && self
                .reconcile_provider_run_exit_for_output(session_id, provider_run_id)
                .await?
        {
            return self
                .close_ended_provider_run_output(
                    session_id,
                    provider_run_id,
                    recipient_attachment_ids,
                )
                .await;
        }
        if provider_run.state() == crate::provider::ProviderRunState::Ended {
            return self
                .close_ended_provider_run_output(
                    session_id,
                    provider_run_id,
                    recipient_attachment_ids,
                )
                .await;
        }
        if provider_run.state() == crate::provider::ProviderRunState::Parked {
            if !owned.provider_run_has_active_prompt(session_id, &provider_run)?
                && !owned.background_holds.holds_run(provider_run_id)
            {
                return Ok(owned
                    .structured_output_records
                    .take_and_stop_polling(provider_run_id));
            }
            provider_run = owned.provider_store.resume_run_detached(provider_run_id)?;
            owned.provider_run_projection.update(provider_run.clone());
            crate::logging::warn_with_fields(
                "daemon.provider",
                "resumed parked provider run with unfinished work",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "agent_id": provider_run.agent_instance_id(),
                }),
            );
        }

        if uses_structured_prompt_io {
            return self
                .pump_owned_structured_provider_output(
                    session_id,
                    provider_run_id,
                    recipient_attachment_ids,
                )
                .await;
        }

        if crate::provider::provider_run_uses_claude_native_bridge(&provider_run) {
            let provider_run = provider_run.clone();
            // Remember the admitted turn before the bridge can start and Stop it in one pass.
            self.settle_finished_native_bridge_turn(session_id, &provider_run)
                .await;
            // Keep registration/retirement out of the final protected hook replay.
            let room_guard = owned
                .room_secret_observations
                .barrier(session_id)?
                .read_owned()
                .await;
            let outcome = self
                .with_app_side_effect(|app| {
                    app.process_claude_native_bridge_with_handoff_for_runtime(
                        session_id,
                        provider_run_id,
                        &provider_run,
                        owned,
                    )
                })
                .await?;
            drop(room_guard);
            if owned.provider_run_has_active_prompt(session_id, &provider_run)? {
                owned.schedule_provider_output_check_within(
                    provider_run_id,
                    CLAUDE_NATIVE_TURN_POLL,
                );
            }
            if !outcome.rejected_prompts.is_empty() {
                if let Some(agent_id) = provider_run.agent_instance_id() {
                    for prompt in &outcome.rejected_prompts {
                        self.inject_metaagent_turn_failure_event(
                            session_id,
                            agent_id,
                            prompt,
                            Some(provider_run_id),
                            crate::app::CLAUDE_NATIVE_CONTEXT_REJECTION_MESSAGE,
                        )?;
                    }
                    Box::pin(
                        self.advance_project_queued_prompt_after_settlement(session_id, agent_id),
                    )
                    .await;
                }
                self.spawn_workflow_prompt_dispatches(
                    owned.workflow_maybe_start_next_queued_prompt(session_id),
                );
                self.spawn_workflow_prompt_dispatches(owned.workflow_retry_blocked_claims());
            }
            if let Some(message) = outcome.terminal_failure {
                let run = owned
                    .provider_store
                    .record_terminal_diagnostic(provider_run_id, message.clone())?;
                owned.provider_run_projection.update(run);
                if crate::app::claude_workspace_trust_declined(&message) {
                    self.stop_turn_after_declined_workspace_trust(session_id, provider_run_id)
                        .await?;
                    return Ok(Vec::new());
                }
                self.fail_owned_provider_prompt(session_id, provider_run_id, &message, true)
                    .await?;
                return Ok(Vec::new());
            }
            if outcome.needs_deferred_transcript_drain {
                // The final Claude transcript flush can trail the Stop event;
                // wait for it off the app lock so the whole daemon stays
                // responsive, then drain once more before settling.
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                self.with_app_side_effect(|app| {
                    app.finish_deferred_claude_native_stop_for_runtime(
                        session_id,
                        provider_run_id,
                        &provider_run,
                        owned,
                    )
                })
                .await?;
            }
            if outcome.stopped_without_active_prompt {
                self.release_held_turn_after_native_stop(session_id, &provider_run)
                    .await?;
            }
            self.settle_finished_native_bridge_turn(session_id, &provider_run)
                .await;
        }

        let (mut chunks, being_stored) = match self
            .with_app_side_effect(|app| {
                let chunks = app.drain_provider_pty_output_for_runtime(provider_run_id)?;
                let being_stored = (!chunks.is_empty())
                    .then(|| owned.prompt_activity.store_output(provider_run_id));
                Ok((chunks, being_stored))
            })
            .await
        {
            Ok(taken) => taken,
            Err(error) => {
                if provider_run.state() == crate::provider::ProviderRunState::Starting
                    && matches!(error, DaemonError::PtyProcessNotFound { .. })
                {
                    return Ok(Vec::new());
                }
                if self
                    .reconcile_provider_run_exit_for_output(session_id, provider_run_id)
                    .await?
                {
                    return Ok(owned
                        .structured_output_records
                        .take_and_stop_polling(provider_run_id));
                }
                return Err(error);
            }
        };
        if crate::provider::provider_run_is_claude_headless(&provider_run) && !chunks.is_empty() {
            let terminal_bytes = chunks
                .iter()
                .flat_map(|chunk| chunk.bytes.iter().copied())
                .collect::<Vec<u8>>();
            self.with_app_side_effect(|app| {
                app.stream_claude_reply_for_runtime(
                    session_id,
                    provider_run_id,
                    &provider_run,
                    &terminal_bytes,
                )
            })
            .await?;
        }
        if crate::provider::provider_run_uses_claude_native_bridge(&provider_run) {
            let rendered = chunks
                .iter()
                .map(|chunk| String::from_utf8_lossy(&chunk.bytes))
                .collect::<String>();
            if let Some(update) =
                crate::app::claude_native_trust_dialog_update(&provider_run, &rendered)
            {
                self.follow_claude_trust_dialog(session_id, &provider_run, update)
                    .await;
            }
            if !rendered.is_empty() {
                let provider_run = provider_run.clone();
                self.with_app_side_effect(|app| {
                    app.process_claude_native_terminal_output_bridge_for_runtime(
                        session_id,
                        provider_run_id,
                        &provider_run,
                        &rendered,
                    )
                })
                .await?;
            }
        }
        let uses_transient_native_terminal =
            provider_run_uses_transient_native_terminal(&provider_run);
        if !chunks.is_empty() {
            if crate::provider::provider_run_is_claude_headless(&provider_run)
                || uses_transient_native_terminal
            {
                owned.note_prompt_output(provider_run_id);
            } else {
                owned.note_prompt_response_content(provider_run_id);
            }
            owned
                .schedule_provider_output_check_after(provider_run_id, PTY_PROMPT_SETTLE_QUIET_FOR);
            #[cfg(any(test, feature = "test-support"))]
            AFTER_PTY_OUTPUT_TAKEN.with(|hook| {
                if let Some(hook) = hook.borrow_mut().take() {
                    hook();
                }
            });
        }
        let pty_output = chunks
            .iter()
            .map(|chunk| String::from_utf8_lossy(&chunk.bytes))
            .collect::<String>();
        let classified = crate::provider::find_provider_terminal_failure_output(
            provider_run.adapter_key(),
            &pty_output,
        );
        let diagnostic = classified
            .as_ref()
            .map(|(line, _)| (*line).to_owned())
            .or_else(|| crate::provider::provider_error_frame(&pty_output));
        let has_terminal_diagnostic = diagnostic.is_some();
        if let Some(diagnostic) = diagnostic {
            let diagnostic = owned.scrub_room_provider_diagnostic(session_id, diagnostic);
            crate::logging::warn_with_fields(
                "daemon.provider_output",
                "provider terminal reported a failure",
                serde_json::json!({
                    "provider_run_id": provider_run_id,
                    "diagnostic": crate::provider::sanitize_provider_diagnostic(&diagnostic),
                }),
            );
        }
        let terminal_failure = classified.map(|(_, message)| message);
        let terminal_failure = terminal_failure.or_else(|| {
            crate::provider::provider_run_uses_claude_native_bridge(&provider_run)
                .then(|| crate::app::claude_native_recent_terminal_failure(&provider_run))
                .flatten()
        });
        let has_active_prompt = owned.provider_run_has_active_prompt(session_id, &provider_run)?;
        if !crate::app::provider_output::should_project_pty_output(
            has_active_prompt,
            has_terminal_diagnostic || terminal_failure.is_some(),
            uses_transient_native_terminal,
        ) {
            chunks.clear();
        }
        let records = if crate::provider::provider_run_is_claude_headless(&provider_run) {
            Vec::new()
        } else {
            let agent_id = provider_run.agent_instance_id().map(str::to_string);
            // A program that only writes to its terminal: the words of a phone call stay out of the Room (row 1967).
            if !uses_transient_native_terminal {
                let session = owned.session_store.get_session(session_id)?;
                if agent_id.as_deref().is_some_and(|agent_id| {
                    let prompt = owned
                        .prompt_state_owner
                        .active_prompt_for_agent(&session, agent_id);
                    self.turn_holds_call_words(session_id, agent_id, prompt.as_ref())
                }) {
                    chunks.clear();
                }
            }
            let prompt_metadata =
                owned.active_prompt_transcript_metadata_for_agent(session_id, agent_id.as_deref());
            let terminal_outputs = chunks
                .into_iter()
                .map(|chunk| {
                    let history_entry = (!uses_transient_native_terminal).then(|| {
                        crate::history::SessionHistoryEntry::provider_output(
                            session_id,
                            provider_run_id,
                            agent_id.as_deref(),
                            crate::terminal::TerminalOutputKind::ProviderOutput,
                            None,
                            String::from_utf8_lossy(&chunk.bytes).into_owned(),
                        )
                        .with_prompt_origin(prompt_metadata.prompt_origin)
                        .with_source_attachment_id(prompt_metadata.source_attachment_id.clone())
                    });
                    let output = super::prompt_transcript_owned_state::TerminalOutputBatchAppend {
                        provider_run_id: provider_run_id.to_string(),
                        agent_id: agent_id.clone(),
                        kind: if uses_transient_native_terminal {
                            crate::terminal::TerminalOutputKind::ProviderTerminal
                        } else {
                            crate::terminal::TerminalOutputKind::ProviderOutput
                        },
                        merge_key: None,
                        sequence: None,
                        prompt: None,
                        bytes: chunk.bytes,
                    };
                    (output, history_entry)
                })
                .collect::<Vec<_>>();
            owned.append_history_and_fan_out(session_id, None, terminal_outputs)
        };
        drop(being_stored);
        if let Some(message) = terminal_failure {
            let run = owned
                .provider_store
                .record_terminal_diagnostic(provider_run_id, message.clone())?;
            owned.provider_run_projection.update(run);
            self.fail_owned_provider_prompt(session_id, provider_run_id, &message, true)
                .await?;
            return Ok(records);
        }
        // Settlement can include cancellation, queue advancement, and remote
        // substitute reconciliation. Keep that future off enclosing
        // launch/dispatch/output stack frames.
        if !Box::pin(self.reconcile_provider_run_exit_for_output(session_id, provider_run_id))
            .await?
            && records.is_empty()
        {
            let _ = self
                .settle_owned_pty_prompt_if_quiet(session_id, provider_run_id)
                .await?;
            owned.ensure_quiet_provider_recheck_scheduled(provider_run_id);
        }
        Ok(records)
    }

    /// A native Stop with no active prompt ends a child's notification turn: once the final
    /// transcript flush is drained, its held task finishes with the turn's answer. On a worker
    /// the held task is at the home, which hears of the end as a completion record.
    async fn release_held_turn_after_native_stop(
        &self,
        session_id: &str,
        provider_run: &crate::provider::RuntimeProviderRun,
    ) -> Result<(), DaemonError> {
        let Some(agent_id) = provider_run.agent_instance_id() else {
            return Ok(());
        };
        let provider_run_id = provider_run.id();
        // A worker holds no task: its home does, and learns from the turn's completion record.
        let leased = self
            .owned
            .provider_run_projection
            .is_leased_provider_run(provider_run_id);
        if !leased
            && self
                .owned
                .held_tasks_after_notification(session_id, agent_id, provider_run_id)?
                .is_empty()
        {
            return Ok(());
        }
        // The final transcript flush can trail the Stop event.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        self.with_app_side_effect(|app| {
            app.drain_claude_native_transcripts_after_stop_for_runtime(
                session_id,
                provider_run_id,
                provider_run,
            )
        })
        .await?;
        self.flush_provider_history(provider_run_id).await?;
        self.release_tasks_held_for_notification(session_id, agent_id, provider_run_id)
            .await
    }

    async fn settle_owned_pty_prompt_if_quiet(
        &self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<crate::app::ProviderRunExitSessionSummary, DaemonError> {
        let owned = &self.owned;
        let provider_run = owned.ensure_provider_run_in_session(session_id, provider_run_id)?;
        if !provider_run_allows_quiet_pty_settlement(&provider_run) {
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: false,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        }
        if !owned.prompt_output_quiet_after_response(provider_run_id, PTY_PROMPT_SETTLE_QUIET_FOR) {
            // If an early wake or sub-millisecond timer jitter popped the quiet
            // deadline before `PTY_PROMPT_SETTLE_QUIET_FOR` elapsed, reschedule
            // for the remaining quiet window instead of falling through to the
            // 10-minute `QUIET_PROVIDER_RECHECK_MS` idle recheck.
            if owned.prompt_has_response_content(provider_run_id) {
                owned.schedule_provider_output_check_when_quiet(
                    provider_run_id,
                    PTY_PROMPT_SETTLE_QUIET_FOR,
                );
            }
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: false,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        }
        let Some(agent_id) = provider_run.agent_instance_id() else {
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: false,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        };
        let session = owned.session_store.get_session(session_id)?;
        let Some(active_prompt) = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        else {
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: false,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        };
        if active_prompt.status() != crate::session::PromptStatus::Cancelling {
            if let (Some(workflow_run_id), Some(workflow_node_run_id)) = (
                active_prompt.workflow_run_id(),
                active_prompt.workflow_node_run_id(),
            ) {
                if !owned.workflow_prompt_has_completion_output(
                    session_id,
                    workflow_run_id,
                    workflow_node_run_id,
                    provider_run_id,
                ) {
                    return Ok(crate::app::ProviderRunExitSessionSummary {
                        had_active_prompt: true,
                        cancelled_prompt: false,
                        started_next_prompt: false,
                    });
                }
            }
        }
        self.settle_owned_provider_prompt(session_id, provider_run_id, true, false, false)
            .await
    }

    pub async fn pump_terminal_output_with_snapshot(
        &self,
        session_id: &str,
        attachment_id: &str,
    ) -> Result<
        (
            Vec<crate::terminal::TerminalOutputRecord>,
            Option<crate::session::RuntimeSession>,
        ),
        DaemonError,
    > {
        let owned = &self.owned;
        let projected_session = owned.session_projection.get(session_id);
        self.reap_structured_prompt_jobs_and_dispatch();
        owned.ensure_attachment_in_session(session_id, attachment_id)?;
        self.spawn_workflow_prompt_dispatches(owned.workflow_retry_blocked_claims());
        let session = owned.session_store.get_session(session_id)?;
        let provider_run_ids = provider_run_ids_for_owned_output_pump(owned, &session);
        let recipient_attachment_ids = owned
            .attachment_store
            .list_session_attachment_ids(session_id);
        for provider_run_id in &provider_run_ids {
            let result = self
                .pump_owned_provider_output(
                    session_id,
                    provider_run_id,
                    recipient_attachment_ids.clone(),
                    false,
                )
                .await;
            if let Err(error) = result {
                if matches!(error, DaemonError::ProviderRunNotFound { .. })
                    && owned
                        .provider_run_projection
                        .get(provider_run_id)
                        .is_some_and(|run| run.session_id() == session_id)
                {
                    continue;
                }
                return Err(error);
            }
            self.observe_git_after_provider_activity_if_pending(provider_run_id)
                .await;
        }
        self.drain_active_remote_prompt_projections_for_session(&session)
            .await?;
        let records = owned
            .terminal_stream
            .drain_output_records(session_id, attachment_id);
        let session = owned
            .session_snapshot_without_projection_update(session_id)
            .ok()
            .filter(|session| projected_session.as_ref() != Some(session));
        for provider_run_id in &provider_run_ids {
            self.observe_git_after_provider_activity_if_pending(provider_run_id)
                .await;
        }
        Ok((records, session))
    }
}

fn provider_run_uses_transient_native_terminal(
    provider_run: &crate::provider::RuntimeProviderRun,
) -> bool {
    crate::provider::provider_run_uses_claude_native_bridge(provider_run)
        && !crate::provider::provider_run_is_claude_headless(provider_run)
}

pub fn provider_run_allows_quiet_pty_settlement(
    provider_run: &crate::provider::RuntimeProviderRun,
) -> bool {
    // The private MCP fixture writes a terminal answer for each request in
    // the same turn. Silence between those answers cannot end the turn.
    let private_mcp_fixture =
        provider_run.adapter_key() == "dev-stub" && provider_run.model() == "runtime-mcp-fixture";
    !private_mcp_fixture
        && !provider_run_uses_structured_output_pump(provider_run)
        && !crate::provider::provider_run_uses_claude_native_bridge(provider_run)
}

pub fn provider_run_uses_structured_output_pump(
    provider_run: &crate::provider::RuntimeProviderRun,
) -> bool {
    crate::provider::provider_run_uses_structured_prompt_io(provider_run)
}

pub fn provider_run_ids_for_owned_output_pump(
    owned: &KernelRuntimeOwnedState,
    session: &crate::session::RuntimeSession,
) -> BTreeSet<String> {
    let held_background_runs = owned
        .background_holds
        .provider_run_ids_for_session(session.id());
    let mut provider_run_ids = BTreeSet::new();
    if let Some(provider_run_id) = session.active_provider_run_id().filter(|run_id| {
        owned
            .provider_store
            .get_run(run_id)
            .is_ok_and(|run| provider_run_requires_owned_output_pump(owned, session, &run))
    }) {
        provider_run_ids.insert(provider_run_id.to_string());
    }
    for agent_id in owned.prompt_state_owner.active_prompt_agent_ids(session) {
        if let Some(provider_run_id) = owned
            .provider_store
            .get_run_for_agent(session.id(), &agent_id)
            .map(|run| run.id().to_string())
        {
            provider_run_ids.insert(provider_run_id);
        }
    }
    provider_run_ids.extend(
        owned
            .provider_store
            .list_runs()
            .into_iter()
            .filter(|run| run.session_id() == session.id())
            .filter(|run| {
                (!run.client_interface().is_chariox()
                    || crate::provider::provider_run_uses_claude_native_bridge(run))
                    && matches!(
                        run.state(),
                        crate::provider::ProviderRunState::Starting
                            | crate::provider::ProviderRunState::Running
                    )
            })
            .map(|run| run.id().to_string()),
    );
    provider_run_ids.extend(held_background_runs);
    provider_run_ids.extend(
        owned
            .git_turn_snapshots
            .provider_run_ids_for_session(session.id()),
    );
    provider_run_ids
}

fn provider_run_requires_owned_output_pump(
    owned: &KernelRuntimeOwnedState,
    session: &crate::session::RuntimeSession,
    run: &crate::provider::RuntimeProviderRun,
) -> bool {
    if run.state() == crate::provider::ProviderRunState::Starting {
        return true;
    }
    if (!run.client_interface().is_chariox()
        || crate::provider::provider_run_uses_claude_native_bridge(run))
        && matches!(
            run.state(),
            crate::provider::ProviderRunState::Starting
                | crate::provider::ProviderRunState::Running
        )
    {
        return true;
    }
    run.agent_instance_id().is_some_and(|agent_id| {
        owned
            .prompt_state_owner
            .active_prompt_for_agent_snapshot(session, agent_id)
            .is_some()
    })
}
