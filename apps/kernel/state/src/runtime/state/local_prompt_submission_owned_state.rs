// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Local prompt admission and queueing mutations.
//!
//! This module owns admitting a prepared prompt onto a local agent/provider run and producing the
//! prompt dispatch envelope when the prompt starts immediately.

use super::*;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Runs once on a submission's thread after it read whether the agent has a turn, before it
    /// looks at the agent's run.
    pub static AFTER_ACTIVE_TURN_READ: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = Default::default();
}

impl KernelRuntimeOwnedState {
    pub fn submit_local_prepared_prompt(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
    ) -> Result<Option<crate::app::KernelPromptSubmission>, DaemonError> {
        self.submit_local_prepared_prompt_with_queue_policy(prepared, true)
    }

    pub fn submit_local_prepared_prompt_with_queue_policy(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
        allow_queue: bool,
    ) -> Result<Option<crate::app::KernelPromptSubmission>, DaemonError> {
        self.submit_local_prepared_prompt_for_provider_run_with_queue_policy(
            prepared,
            None,
            allow_queue,
            false,
            None,
        )
    }

    /// Queues a prompt whose start waits for the Vault unlock, with or without a provider run.
    pub fn queue_local_prepared_prompt_for_vault(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
    ) -> Result<crate::app::KernelPromptSubmission, DaemonError> {
        self.submit_local_prepared_prompt_for_provider_run_with_queue_policy(
            prepared, None, true, true, None,
        )?
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "queue prompt for the Vault unlock",
            message: "only a local agent's prompt waits for the Vault in its queue".into(),
        })
    }

    /// The prompt whose agent was stopped before its start was through becomes the agent's turn
    /// without a provider run, for that Stop to end it (row 1527).
    pub fn admit_prompt_of_stopped_start(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
    ) -> Result<crate::app::KernelPromptSubmission, DaemonError> {
        let session_id = prepared.session_id.as_str();
        let session = self.session_store.get_session(session_id)?;
        let mut prompt = prepared.prompt.clone();
        if !crate::scheduler::runtime::is_workflow_prompt_attachment(prompt.source_attachment_id())
        {
            let source =
                self.ensure_attachment_in_session(session_id, prompt.source_attachment_id())?;
            prompt = prompt.with_source_attachment(&source);
        }
        let prompt = self.with_admitted_prompt_id(prompt);
        let _admission = self.begin_managed_activity_admission()?;
        let outcome = self
            .prompt_state_owner
            .submit_prompt_of_stopped_start(&session, prompt)?;
        if let crate::session::PromptSubmissionOutcome::Started { prompt } = &outcome {
            let started_at_ms = crate::session::unix_epoch_ms();
            let agent_id = prompt.target_agent_id();
            self.note_started_prompt_sent_at(session_id, agent_id, started_at_ms)?;
            self.mirror_prompt_owner_agent_state(session_id, agent_id)?;
            self.append_started_user_prompt_history(
                session_id,
                prompt.source_attachment_id(),
                prompt,
                started_at_ms,
            )?;
        }
        Ok(crate::app::KernelPromptSubmission {
            outcome,
            session: self.session_snapshot(session_id)?,
            dispatch: None,
            remote_dispatch: None,
        })
    }

    /// Kernel-owned wake and correction turns keep the id their receipts name.
    fn with_admitted_prompt_id(
        &self,
        prompt: crate::session::PromptQueueItem,
    ) -> crate::session::PromptQueueItem {
        if self.config_projection.snapshot().room_agent_tools
            || prompt.prompt_author().is_some()
            || crate::session::is_internal_prompt_echo_id(prompt.id())
            || prompt.is_visitor_request()
        {
            prompt
        } else {
            prompt.with_id(self.session_store.reserve_prompt_id())
        }
    }

    pub fn submit_local_prepared_prompt_for_provider_run(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
        expected_provider_run_id: Option<&str>,
        launch_wait: Option<String>,
    ) -> Result<Option<crate::app::KernelPromptSubmission>, DaemonError> {
        self.submit_local_prepared_prompt_for_provider_run_with_queue_policy(
            prepared,
            expected_provider_run_id,
            true,
            false,
            launch_wait,
        )
    }

    fn submit_local_prepared_prompt_for_provider_run_with_queue_policy(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
        expected_provider_run_id: Option<&str>,
        allow_queue: bool,
        awaiting_vault: bool,
        launch_wait: Option<String>,
    ) -> Result<Option<crate::app::KernelPromptSubmission>, DaemonError> {
        let mut timing = crate::runtime::perf_timing::Phases::new();
        let session_id = prepared.session_id.clone();
        let attachment_id = prepared.prompt.source_attachment_id().to_string();
        let source_attachment =
            if crate::scheduler::runtime::is_workflow_prompt_attachment(&attachment_id) {
                None
            } else {
                Some(self.ensure_attachment_in_session(&session_id, &attachment_id)?)
            };
        let target_agent_id = prepared.prompt.target_agent_id().to_string();
        let target_agent = self.agent_store.get_agent(&target_agent_id)?;
        if target_agent.archived() {
            return Err(DaemonError::LocalTransport {
                operation: "submit prompt",
                message: "Unarchive this agent before sending it work.".into(),
            });
        }

        if target_agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id,
                agent_id: target_agent_id,
            });
        }
        if target_agent.remote_execution().is_some() {
            return Ok(None);
        }
        self.prune_non_runnable_queued_workflow_prompts(&session_id, &target_agent_id)?;
        let session = self.session_store.get_session(&session_id)?;
        let queued_while_active = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, &target_agent_id)
            .is_some();
        #[cfg(any(test, feature = "test-support"))]
        AFTER_ACTIVE_TURN_READ.with(|hook| {
            if let Some(hook) = hook.borrow_mut().take() {
                hook();
            }
        });
        let has_queued = self
            .prompt_state_owner
            .peek_next_queued_prompt(&session, &target_agent_id)
            .is_some();
        let backlog_parked = session
            .metaagent_task(&target_agent_id)
            .is_some_and(|task| task.status() == crate::session::MetaagentTaskStatus::Paused);
        let sudo_bypasses_backlog = self
            .prompt_state_owner
            .sudo_work_held(&session, &target_agent_id)
            && self.admit_sudo_work_prompt(&session, &target_agent_id, prepared.prompt.id());
        let mut provider_run_id = match expected_provider_run_id {
            Some(provider_run_id) => {
                let run = self.ensure_provider_run_in_session(&session_id, provider_run_id)?;
                if run.agent_instance_id() != Some(target_agent_id.as_str())
                    || run.state() == crate::provider::ProviderRunState::Ended
                {
                    return Err(DaemonError::InvalidProviderRunState {
                        provider_run_id: provider_run_id.to_string(),
                        state: run.state(),
                        operation: "submit prompt to selected provider run",
                    });
                }
                Some(provider_run_id.to_string())
            }
            None => {
                let candidate = self
                    .provider_store
                    .get_run_for_agent(&session_id, &target_agent_id)
                    .map(|run| run.id().to_string());
                if let Some(id) = candidate.as_deref() {
                    // A turn seen above may have ended since. This prompt then starts at once and
                    // needs a run to start on: it takes the dead one, and its dispatch replaces it.
                    if !queued_while_active
                        && self.provider_store.provider_child_exited_while_idle(id)
                        && !self.end_runs_whose_idle_process_exited(Some(id)).is_empty()
                    {
                        None
                    } else {
                        candidate
                    }
                } else {
                    None
                }
            }
        };
        let mut selected_run = provider_run_id
            .as_deref()
            .map(|id| self.ensure_provider_run_in_session(&session_id, id))
            .transpose()?;
        // Never bind a fresh turn to an idle run whose settings went stale (e.g. a deferred
        // --at-turn-end change applied just as the previous turn ended): let the caller retire it
        // and launch a run on the agent's new profile instead.
        if !queued_while_active
            && (!has_queued || backlog_parked || sudo_bypasses_backlog)
            && expected_provider_run_id.is_none()
            && !prepared.force_queue
            && selected_run.as_ref().is_some_and(|run| {
                super::agent_settings_change::run_profile_is_stale_for_agent(run, &target_agent)
            })
            && !selected_run
                .as_ref()
                .map(|run| self.run_has_running_background_calls(&session_id, run.id()))
                .transpose()?
                .unwrap_or(false)
        {
            provider_run_id = None;
            selected_run = None;
        }
        self.require_agent_account_authenticated(
            &target_agent,
            selected_run.as_ref(),
            "submit prompt",
        )?;
        let move_pending = self
            .agent_moves
            .dispatch_fenced(&session_id, &target_agent_id);
        let launch_wait = launch_wait
            .or_else(|| prepared.prompt.launch_wait().map(str::to_string))
            .or_else(|| {
                (!prepared.force_queue && !move_pending && !awaiting_vault)
                    .then(|| self.prompt_state_owner.provider_launch_wait())
                    .flatten()
            });
        let waiting_for_launch = launch_wait.is_some();
        if !queued_while_active
            && provider_run_id.is_none()
            && !prepared.force_queue
            && !move_pending
            && !awaiting_vault
            && !waiting_for_launch
        {
            return Ok(None);
        }
        if !queued_while_active && !move_pending && !awaiting_vault && !waiting_for_launch {
            if let Some(run_id) = provider_run_id.as_deref() {
                let provider_run = self.ensure_provider_run_in_session(&session_id, run_id)?;
                if provider_run.state() == crate::provider::ProviderRunState::Parked {
                    match self.provider_store.resume_run_detached(run_id) {
                        Ok(resumed) => {
                            self.provider_run_projection.update(resumed);
                        }
                        Err(DaemonError::InvalidProviderRunState {
                            state: crate::provider::ProviderRunState::Running,
                            ..
                        }) => {}
                        Err(DaemonError::InvalidProviderRunState {
                            state: crate::provider::ProviderRunState::Ended,
                            ..
                        }) if expected_provider_run_id.is_none() => {
                            provider_run_id = None;
                        }
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        let provider_run_is_starting = provider_run_id
            .as_deref()
            .and_then(|provider_run_id| self.provider_store.get_run(provider_run_id).ok())
            .is_some_and(|run| run.state() == crate::provider::ProviderRunState::Starting);

        let force_queue = prepared.force_queue
            || provider_run_is_starting
            || move_pending
            || awaiting_vault
            || waiting_for_launch;
        let will_queue = force_queue || queued_while_active;
        let mut prompt = if let Some(source_attachment) = source_attachment.as_ref() {
            prepared
                .prompt
                .clone()
                .with_source_attachment(source_attachment)
        } else {
            prepared.prompt.clone()
        };
        prompt.set_launch_wait(launch_wait);
        let prompt = if will_queue {
            prompt
        } else {
            self.with_admitted_prompt_id(prompt)
        };
        let sudo_deferred = self.sudo_work_defers(&session, &target_agent_id, prompt.id());
        let _admission = self.begin_managed_activity_admission()?;
        let outcome = match self
            .prompt_state_owner
            .admit_prepared_prompt_with_queue_policy(
                &session,
                prompt,
                force_queue,
                allow_queue,
                provider_run_id.is_some(),
            )? {
            crate::runtime::prompt_state::PromptAdmissionOutcome::NeedsProviderRun => {
                return Ok(None);
            }
            crate::runtime::prompt_state::PromptAdmissionOutcome::Replayed(outcome)
                if expected_provider_run_id.is_none() && provider_run_id.is_none() =>
            {
                let session = if prepared.refresh_projection {
                    self.session_snapshot(&session_id)?
                } else {
                    self.session_snapshot_without_projection_update(&session_id)?
                };
                timing.mark("projection");
                timing.finish("prompt_admission", &target_agent_id);
                return Ok(Some(crate::app::KernelPromptSubmission {
                    outcome,
                    session,
                    dispatch: None,
                    remote_dispatch: None,
                }));
            }
            crate::runtime::prompt_state::PromptAdmissionOutcome::Replayed(outcome) => outcome,
            crate::runtime::prompt_state::PromptAdmissionOutcome::Started { prompt } => {
                crate::session::PromptSubmissionOutcome::Started { prompt }
            }
            crate::runtime::prompt_state::PromptAdmissionOutcome::Queued { prompt } => {
                crate::session::PromptSubmissionOutcome::Queued { prompt }
            }
        };
        if let crate::session::PromptSubmissionOutcome::Started { prompt } = &outcome {
            if prompt.id() != prepared.prompt.id() {
                if let Some(run_id) = provider_run_id.as_deref() {
                    let rebound = self
                        .provider_store
                        .write()
                        .bind_turn_substitute_to_admitted_prompt(
                            run_id,
                            &session_id,
                            &target_agent_id,
                            prepared.prompt.id(),
                            prompt.id(),
                        )?;
                    if let Some(run) = rebound {
                        self.provider_run_projection.update(run);
                    }
                }
            }
        }
        self.note_sudo_deferred_prompt(sudo_deferred, &outcome, &session_id, &target_agent_id);
        if let crate::session::PromptSubmissionOutcome::Queued { prompt } = &outcome {
            let current_state = provider_run_id
                .as_deref()
                .and_then(|id| self.provider_store.get_run(id).ok())
                .map(|run| format!("{:?}", run.state()));
            crate::logging::debug_with_fields(
                "daemon.prompt_queue",
                "local prompt queued admission trace",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": target_agent_id,
                    "prompt_id": prompt.id(),
                    "provider_run_id": provider_run_id,
                    "starting_observed": provider_run_is_starting,
                    "current_provider_state": current_state,
                }),
            );
        }
        self.agent_store
            .clear_local_prompt_error(&target_agent_id)?;
        let outcome_agent_id = match &outcome {
            crate::session::PromptSubmissionOutcome::Started { prompt }
            | crate::session::PromptSubmissionOutcome::Queued { prompt } => {
                prompt.target_agent_id().to_string()
            }
        };
        // One prompt-state commit carries the started prompt and its start time.
        let started_at_ms = crate::session::unix_epoch_ms();
        if let crate::session::PromptSubmissionOutcome::Started { .. } = &outcome {
            self.note_started_prompt_sent_at(&session_id, &outcome_agent_id, started_at_ms)?;
        }
        timing.mark("validate_and_mutate");
        self.mirror_prompt_owner_agent_state(&session_id, &outcome_agent_id)?;

        timing.mark("durable_commit");
        let prompt_sent_at_ms =
            if let crate::session::PromptSubmissionOutcome::Started { prompt } = &outcome {
                self.append_started_user_prompt_history(
                    &session_id,
                    prompt.source_attachment_id(),
                    prompt,
                    started_at_ms,
                )?;
                timing.mark("history");
                // MP-08 / MP-10: admission persists and echoes the prompt;
                // the dispatch owner captures Git on its blocking lane before
                // provider input. Repository I/O must not delay other clients.
                Some(started_at_ms)
            } else {
                None
            };
        timing.mark("git_snapshot");
        let mut dispatch = None;
        match &outcome {
            crate::session::PromptSubmissionOutcome::Started { prompt } => {
                let provider_run_id =
                    provider_run_id
                        .as_deref()
                        .ok_or_else(|| DaemonError::NoActiveProviderRun {
                            session_id: session_id.clone(),
                        })?;
                self.echo_prompt_to_other_attachments(
                    &session_id,
                    provider_run_id,
                    prompt.id(),
                    prompt.source_attachment_id(),
                    prompt.prompt(),
                    prompt.attachments(),
                );
                dispatch = Some(crate::app::KernelPromptDispatch {
                    session_id: session_id.clone(),
                    provider_run_id: provider_run_id.to_string(),
                    agent_id: target_agent_id.clone(),
                    prompt_id: prompt.id().to_string(),
                    target_active_prompt_id: None,
                    source_attachment_id: prompt.source_attachment_id().to_string(),
                    prompt: prompt.prompt().to_string(),
                    hidden_system_context: prompt.hidden_system_context().to_string(),
                    attachments: prompt.attachments().to_vec(),
                    prompt_origin: prompt.prompt_origin(),
                    external_provider: prompt.external_provider().map(str::to_string),
                    external_provider_session_id: prompt
                        .external_provider_session_id()
                        .map(str::to_string),
                    external_provider_turn_id: prompt
                        .external_provider_turn_id()
                        .map(str::to_string),
                    steering: false,
                });
                debug_assert!(prompt_sent_at_ms.is_some());
            }
            // Kernel instructions queued behind a running turn are agent-only.
            crate::session::PromptSubmissionOutcome::Queued { prompt }
                if !crate::session::is_internal_prompt_echo_id(prompt.id()) =>
            {
                self.record_internal_notice_for_agent(
                    &session_id,
                    provider_run_id.as_deref(),
                    Some(&target_agent_id),
                    self.other_attachment_ids(&session_id, prompt.source_attachment_id()),
                    format!(
                        "Attachment `{}` queued prompt `{}` for agent `{}`.",
                        prompt.source_attachment_id(),
                        prompt.id(),
                        target_agent_id
                    ),
                );
            }
            crate::session::PromptSubmissionOutcome::Queued { .. } => {}
        }
        let session = if prepared.refresh_projection {
            self.session_snapshot(&session_id)?
        } else {
            self.session_snapshot_without_projection_update(&session_id)?
        };
        timing.mark("projection");
        timing.finish("prompt_admission", &outcome_agent_id);
        Ok(Some(crate::app::KernelPromptSubmission {
            outcome,
            session,
            dispatch,
            remote_dispatch: None,
        }))
    }

    pub fn capture_git_turn_snapshot_for_started_prompt(
        &self,
        session: &crate::session::RuntimeSession,
        agent_id: &str,
        provider_run: &crate::provider::RuntimeProviderRun,
        prompt: &crate::session::PromptQueueItem,
        started_at_ms: Option<u64>,
    ) {
        if self
            .git_turn_snapshots
            .get(provider_run.id(), prompt.id())
            .is_some()
        {
            return;
        }
        let worktree_path = provider_run
            .working_directory()
            .cloned()
            .unwrap_or_else(|| std::path::PathBuf::from(session.worktree_id()));
        let context = crate::git_observer::GitTurnContext {
            session_id: session.id().to_string(),
            agent_id: agent_id.to_string(),
            provider: provider_run.provider().to_string(),
            model: provider_run.model().to_string(),
            provider_run_id: provider_run.id().to_string(),
            provider_session_id: provider_run.provider_session_id().map(str::to_string),
            prompt_id: prompt.id().to_string(),
            turn_id: prompt.id().to_string(),
            source_attachment_id: Some(prompt.source_attachment_id().to_string()),
            prompt_origin: Some(prompt.prompt_origin()),
            external_provider: prompt.external_provider().map(str::to_string),
            external_provider_session_id: prompt.external_provider_session_id().map(str::to_string),
            external_provider_turn_id: prompt.external_provider_turn_id().map(str::to_string),
            started_at_ms,
            worktree_path,
            workspace_live_sync_tracked: provider_run.tracks_workspace_live_sync(),
            machine_id: None,
            prompt_summary: crate::prompt_transcript::render_prompt_transcript(
                prompt.prompt(),
                prompt.attachments(),
            ),
        };
        if let Some(snapshot) = crate::git_observer::capture_turn_snapshot(context) {
            self.git_turn_snapshots.insert(snapshot);
        }
    }
}

impl KernelRuntimeOwnedState {
    /// A04 causal fence, for local and leased agents alike (A10): a held agent
    /// starts only its sudo work's kernel-correlated prompts; anything else
    /// queues visibly.
    pub fn sudo_work_defers(
        &self,
        session: &crate::session::RuntimeSession,
        agent: &str,
        prompt: &str,
    ) -> bool {
        self.prompt_state_owner.sudo_work_held(session, agent)
            && !self.admit_sudo_work_prompt(session, agent, prompt)
    }

    pub fn note_sudo_deferred_prompt(
        &self,
        deferred: bool,
        outcome: &crate::session::PromptSubmissionOutcome,
        session_id: &str,
        agent: &str,
    ) {
        if deferred
            && matches!(
                outcome,
                crate::session::PromptSubmissionOutcome::Queued { .. }
            )
        {
            self.record_internal_notice_for_agent(
                session_id,
                None,
                Some(agent),
                self.attachment_store.list_session_attachment_ids(session_id),
                format!("Deferred prompt for agent {agent}: it is running sudo-bound work for its owner. The prompt stays queued and runs as a regular turn once that work ends, its window expires or it is revoked."),
            );
        }
    }
}
