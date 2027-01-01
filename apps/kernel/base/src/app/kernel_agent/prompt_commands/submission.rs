// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::super::KernelAgentService;
use crate::app::prompt_lifecycle::{KernelPromptAdmission, KernelPromptOwnerSubmission};
use crate::app::{
    KernelPreparedPromptSubmission, KernelPromptDispatch, KernelPromptSubmission,
    KernelRemotePromptDispatch,
};
use crate::error::DaemonError;
use crate::provider::ProviderRunState;
use crate::session::{
    PromptAttachment, PromptOrigin, PromptQueueItem, PromptStatus, PromptSubmissionOutcome,
};

#[cfg(any(test, feature = "test-support"))]
type QueueCommitHook = Box<dyn FnOnce(&str)>;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    /// Runs once between the look at the provider run and the prompt's place in the queue.
    pub static BEFORE_QUEUE_COMMIT: std::cell::RefCell<Option<QueueCommitHook>> = const { std::cell::RefCell::new(None) };
}

fn remote_workspace_live_sync_mode_for_submission(
    app: &crate::app::DaemonApp,
    session_id: &str,
    agent_id: &str,
) -> Option<crate::config::WorkspaceLiveSyncMode> {
    let session = app.sessions().get_session(session_id).ok()?;
    let agent = app.agents().get_agent(agent_id).ok()?;
    Some(
        crate::provider::provider_workspace_live_sync_mode_for_session(
            agent.provider(),
            app.config(),
            Some(&session),
        ),
    )
}

impl<'a> KernelAgentService<'a> {
    pub fn submit_prepared_prompt_for_kernel(
        &mut self,
        prepared: KernelPreparedPromptSubmission,
    ) -> Result<KernelPromptSubmission, DaemonError> {
        let admission = self.prepare_prompt_admission(prepared)?;
        let submitted = self.submit_admitted_prompt_to_owner(admission)?;
        if let PromptSubmissionOutcome::Started { prompt } = &submitted.outcome {
            self.spawn_prompt_history_append(
                &submitted.admission,
                None,
                prompt.id(),
                prompt.prompt(),
                prompt.attachments(),
            )?;
        }
        let (dispatch, remote_dispatch) = self.prepare_prompt_submission_effects(&submitted)?;
        let session = crate::app::KernelSessionReadService::new(self.app)
            .session_snapshot(&submitted.admission.session_id)?;
        Ok(KernelPromptSubmission {
            outcome: submitted.outcome,
            session,
            dispatch,
            remote_dispatch,
        })
    }

    pub fn submit_prompt(
        &mut self,
        session_id: &str,
        attachment_id: &str,
        target_agent_id: Option<&str>,
        prompt: &str,
        attachments: Vec<PromptAttachment>,
    ) -> Result<PromptSubmissionOutcome, DaemonError> {
        self.submit_prompt_with_hidden_system_context(
            session_id,
            attachment_id,
            target_agent_id,
            prompt,
            "",
            attachments,
        )
    }

    pub fn submit_prompt_with_hidden_system_context(
        &mut self,
        session_id: &str,
        attachment_id: &str,
        target_agent_id: Option<&str>,
        prompt: &str,
        hidden_system_context: &str,
        attachments: Vec<PromptAttachment>,
    ) -> Result<PromptSubmissionOutcome, DaemonError> {
        let (outcome, dispatch) = self.submit_prompt_holding_dispatch(
            session_id,
            attachment_id,
            target_agent_id,
            prompt,
            hidden_system_context,
            PromptOrigin::Chariox,
            attachments,
            Default::default(),
            None,
            false,
        )?;
        self.finish_compat_prompt_dispatch(dispatch)?;
        crate::app::KernelSessionReadService::new(self.app).session_snapshot(session_id)?;
        Ok(outcome)
    }

    /// Admits a prompt like `submit_prompt_with_hidden_system_context`, but
    /// returns its local provider dispatch instead of sending it. The admitted
    /// origin must survive queueing so provider policy follows the home turn.
    // Keep the shared prompt admission contract used by local and leased dispatchers.
    #[allow(clippy::too_many_arguments)]
    pub fn submit_prompt_holding_dispatch(
        &mut self,
        session_id: &str,
        attachment_id: &str,
        target_agent_id: Option<&str>,
        prompt: &str,
        hidden_system_context: &str,
        prompt_origin: PromptOrigin,
        attachments: Vec<PromptAttachment>,
        native_skills: crate::transport::relay_peer::LeasedNativeSkills,
        skill_context: Option<crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext>,
        for_a_guest: bool,
    ) -> Result<(PromptSubmissionOutcome, Option<KernelPromptDispatch>), DaemonError> {
        crate::app::KernelSessionReadService::new(self.app)
            .ensure_attachment_in_session(session_id, attachment_id)?;
        let target_agent_id = match target_agent_id {
            Some(target_agent_id) => target_agent_id.to_string(),
            None => self
                .app
                .sessions()
                .get_session(session_id)?
                .focused_agent_id()
                .ok_or_else(|| DaemonError::AgentNotFound {
                    agent_id: "no focused agent".to_string(),
                })?
                .to_string(),
        };
        let mut prepared_prompt = PromptQueueItem::new(
            "pending-draft:compat-submit",
            attachment_id,
            &target_agent_id,
            prompt,
            PromptStatus::Queued,
        )
        .with_attachments(attachments)
        .with_hidden_system_context(hidden_system_context)
        .with_prompt_origin(prompt_origin)
        .with_leased_skills(native_skills, skill_context);
        if for_a_guest {
            prepared_prompt.mark_written_by(
                crate::session::PromptWriter::Guest,
                crate::session::unix_epoch_ms(),
            );
        }
        let submitted = self.submit_prepared_prompt_for_kernel(KernelPreparedPromptSubmission {
            session_id: session_id.to_string(),
            prompt: prepared_prompt,
            force_queue: false,
            refresh_projection: true,
        })?;
        self.defer_compat_remote_prompt_dispatch(submitted.remote_dispatch)?;
        Ok((submitted.outcome, submitted.dispatch))
    }

    pub fn finish_compat_prompt_submission_dispatches(
        &mut self,
        dispatch: Option<KernelPromptDispatch>,
        remote_dispatch: Option<KernelRemotePromptDispatch>,
    ) -> Result<(), DaemonError> {
        self.finish_compat_prompt_dispatch(dispatch)?;
        self.defer_compat_remote_prompt_dispatch(remote_dispatch)
    }

    pub fn record_native_prompt_started(
        &mut self,
        session_id: &str,
        attachment_id: &str,
        history_source_attachment_id: &str,
        target_agent_id: &str,
        prompt: &str,
        attachments: Vec<PromptAttachment>,
    ) -> Result<PromptSubmissionOutcome, DaemonError> {
        crate::app::KernelSessionReadService::new(self.app)
            .ensure_attachment_in_session(session_id, attachment_id)?;
        let prepared_prompt = PromptQueueItem::new(
            "pending-draft:native-record",
            attachment_id,
            target_agent_id,
            prompt,
            PromptStatus::Queued,
        )
        .with_attachments(attachments)
        // Text typed in a native composer is the user's own `$name` syntax; only the
        // kernel that owns the catalog can resolve it.
        .with_user_skill_syntax(self.app.durable_state_store().owns_skill_catalog());
        let admission = self.prepare_prompt_admission(KernelPreparedPromptSubmission {
            session_id: session_id.to_string(),
            prompt: prepared_prompt,
            force_queue: false,
            refresh_projection: true,
        })?;
        if admission.remote_execution.is_some() {
            return Err(DaemonError::LocalTransport {
                operation: "record native prompt",
                message: "native provider prompt recording requires a local provider run"
                    .to_string(),
            });
        }
        let submitted = self.submit_admitted_prompt_to_owner(admission)?;
        if let PromptSubmissionOutcome::Started { prompt } = &submitted.outcome {
            self.spawn_prompt_history_append(
                &submitted.admission,
                Some(history_source_attachment_id),
                prompt.id(),
                prompt.prompt(),
                prompt.attachments(),
            )?;
        }
        let provider_run_id = submitted.admission.provider_run_id.clone();
        let (dispatch, _) = self.prepare_local_prompt_submission_effects(&submitted)?;
        if matches!(submitted.outcome, PromptSubmissionOutcome::Started { .. }) {
            if let Some(provider_run_id) = provider_run_id.or_else(|| {
                dispatch
                    .as_ref()
                    .map(|dispatch| dispatch.provider_run_id.clone())
            }) {
                crate::transport::flow_control::note_prompt_started(self.app, &provider_run_id);
            }
        }
        let _ = crate::app::KernelSessionReadService::new(self.app)
            .session_snapshot(&submitted.admission.session_id)?;
        Ok(submitted.outcome)
    }

    pub fn finish_compat_prompt_dispatch(
        &mut self,
        dispatch: Option<KernelPromptDispatch>,
    ) -> Result<(), DaemonError> {
        let Some(dispatch) = dispatch else {
            return Ok(());
        };
        if let Err(error) = crate::app::ProviderPromptDispatcher::new(self.app)
            .dispatch_prompt_to_provider(
                &dispatch.session_id,
                &dispatch.provider_run_id,
                &dispatch.prompt_id,
                &dispatch.source_attachment_id,
                &dispatch.prompt,
                &dispatch.hidden_system_context,
                &dispatch.attachments,
            )
        {
            let adapter = self
                .app
                .providers
                .get_run(&dispatch.provider_run_id)
                .map(|run| run.adapter_key().to_string())
                .unwrap_or_default();
            let failure = crate::terminal::provider_dispatch_failure(&adapter, &error);
            crate::app::KernelAgentService::new(self.app).cancel_active_after_prompt_start_failure(
                &dispatch.session_id,
                &dispatch.agent_id,
                &dispatch.provider_run_id,
            );
            let _ = crate::app::KernelSessionReadService::new(self.app)
                .session_snapshot(&dispatch.session_id);
            crate::logging::warn_with_fields(
                "daemon.prompt_delivery",
                "compat prompt dispatch failed",
                serde_json::json!({
                    "session_id": dispatch.session_id,
                    "agent_id": dispatch.agent_id,
                    "prompt_id": dispatch.prompt_id,
                    "provider_run_id": dispatch.provider_run_id,
                }),
            );
            self.app.record_error_notice(
                &dispatch.session_id,
                Some(&dispatch.provider_run_id),
                self.app
                    .attachments
                    .list_session_attachment_ids(&dispatch.session_id),
                crate::terminal::dispatch_failure_owner_notice(failure.as_ref(), &error),
            );
            return Err(error);
        }
        crate::transport::flow_control::note_prompt_started(self.app, &dispatch.provider_run_id);
        Ok(())
    }

    fn prepare_prompt_admission(
        &mut self,
        mut prepared: KernelPreparedPromptSubmission,
    ) -> Result<KernelPromptAdmission, DaemonError> {
        if self.app.config().room_agent_tools {
            prepared.prepare_task_prompt_identity(|| self.app.sessions().reserve_prompt_id())?;
        }
        let session_id = prepared.session_id;
        let attachment_id = prepared.prompt.source_attachment_id().to_string();
        let target_agent_id = prepared.prompt.target_agent_id().to_string();
        let source_attachment = crate::app::KernelSessionReadService::new(self.app)
            .ensure_attachment_in_session(&session_id, &attachment_id)?;
        let prompt = prepared.prompt.with_source_attachment(&source_attachment);

        let target_agent = self.app.agents.get_agent(&target_agent_id)?;
        if target_agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.clone(),
                agent_id: target_agent_id,
            });
        }
        let remote_execution = target_agent.remote_execution().cloned();
        if remote_execution.is_none()
            && self
                .app
                .reusable_leased_claude_run_for_agent(&session_id, &target_agent)?
                .is_none()
        {
            let account_owner = self
                .app
                .provider_account_authority_owner_for_agent(&target_agent)?;
            self.app
                .require_agent_admitted(&account_owner, &target_agent, "submit prompt")?;
        }
        let (provider_run_id, provider_run_is_starting) = if remote_execution.is_some() {
            (None, false)
        } else {
            let queued_while_active = self
                .app
                .prompt_owner_active_prompt_for_agent(&session_id, &target_agent_id)?
                .is_some();
            let provider_run_id = if queued_while_active {
                self.app
                    .providers
                    .get_run_for_agent(&session_id, &target_agent_id)
                    .map(|run| run.id().to_string())
            } else {
                Some(self.app.ensure_prompt_provider_run_for_turn(
                    &session_id,
                    &target_agent_id,
                    prompt.id(),
                )?)
            };
            let provider_run_is_starting = provider_run_id
                .as_deref()
                .and_then(|provider_run_id| self.app.providers.get_run(provider_run_id).ok())
                .is_some_and(|run| run.state() == ProviderRunState::Starting);
            (provider_run_id, provider_run_is_starting)
        };

        Ok(KernelPromptAdmission {
            session_id,
            attachment_id,
            target_agent_id,
            prompt,
            force_queue: prepared.force_queue,
            provider_run_id,
            remote_execution,
            provider_run_is_starting,
        })
    }

    fn spawn_prompt_history_append(
        &self,
        admission: &KernelPromptAdmission,
        history_source_attachment_id: Option<&str>,
        prompt_id: &str,
        prompt: &str,
        attachments: &[PromptAttachment],
    ) -> Result<(), DaemonError> {
        self.app.spawn_user_prompt_history_append_with_prompt_id(
            &admission.session_id,
            history_source_attachment_id.unwrap_or(&admission.attachment_id),
            &admission.target_agent_id,
            prompt,
            attachments,
            admission.prompt.prompt_origin(),
            prompt_id,
            admission.prompt.created_at_ms(),
            admission.prompt.workflow_run_id(),
            admission.prompt.workflow_node_run_id(),
        )
    }

    fn submit_admitted_prompt_to_owner(
        &mut self,
        admission: KernelPromptAdmission,
    ) -> Result<KernelPromptOwnerSubmission, DaemonError> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hook) = BEFORE_QUEUE_COMMIT.with(|hook| hook.borrow_mut().take()) {
            hook(admission.provider_run_id.as_deref().unwrap_or_default());
        }

        self.prune_non_runnable_queued_workflow_prompts(
            &admission.session_id,
            &admission.target_agent_id,
        )?;
        let outcome = self.app.prompt_owner_submit_prepared_prompt(
            &admission.session_id,
            admission.prompt.clone(),
            admission.force_queue || admission.provider_run_is_starting,
        )?;
        if let PromptSubmissionOutcome::Started { prompt } = &outcome {
            if prompt.id() != admission.prompt.id() {
                if let Some(run_id) = admission.provider_run_id.as_deref() {
                    let rebound = self
                        .app
                        .providers
                        .write()
                        .bind_turn_substitute_to_admitted_prompt(
                            run_id,
                            &admission.session_id,
                            &admission.target_agent_id,
                            admission.prompt.id(),
                            prompt.id(),
                        )?;
                    if let Some(run) = rebound {
                        self.app.update_provider_run_projection(run);
                    }
                }
            }
        }
        if admission.remote_execution.is_none() {
            self.app
                .agents
                .clear_local_prompt_error(&admission.target_agent_id)?;
        }
        Ok(KernelPromptOwnerSubmission { admission, outcome })
    }

    fn prepare_prompt_submission_effects(
        &mut self,
        submitted: &KernelPromptOwnerSubmission,
    ) -> Result<
        (
            Option<KernelPromptDispatch>,
            Option<KernelRemotePromptDispatch>,
        ),
        DaemonError,
    > {
        if submitted.admission.remote_execution.is_some() {
            return self.prepare_remote_prompt_submission_effects(submitted);
        }
        self.prepare_local_prompt_submission_effects(submitted)
    }

    fn prepare_remote_prompt_submission_effects(
        &mut self,
        submitted: &KernelPromptOwnerSubmission,
    ) -> Result<
        (
            Option<KernelPromptDispatch>,
            Option<KernelRemotePromptDispatch>,
        ),
        DaemonError,
    > {
        let mut remote_dispatch = None;
        match &submitted.outcome {
            PromptSubmissionOutcome::Started { prompt } => {
                let Some(remote_execution) = submitted.admission.remote_execution.as_ref() else {
                    return Ok((None, None));
                };
                remote_dispatch = Some(KernelRemotePromptDispatch {
                    session_id: submitted.admission.session_id.clone(),
                    agent_id: submitted.admission.target_agent_id.clone(),
                    prompt_id: prompt.id().to_string(),
                    worker_kernel_id: remote_execution.worker_kernel_id.clone(),
                    leased_agent_id: remote_execution.leased_agent_id.clone(),
                    relay_url: remote_execution.relay_url.clone(),
                    relay_token: remote_execution.relay_token.clone(),
                    source_attachment_id: prompt.source_attachment_id().to_string(),
                    prompt: prompt.prompt().to_string(),
                    hidden_system_context: prompt.hidden_system_context().to_string(),
                    attachments: prompt.attachments().to_vec(),
                    workspace_live_sync_mode: remote_workspace_live_sync_mode_for_submission(
                        self.app,
                        &submitted.admission.session_id,
                        &submitted.admission.target_agent_id,
                    ),
                    prompt_origin: prompt.prompt_origin(),
                    external_provider: prompt.external_provider().map(str::to_string),
                    external_provider_session_id: prompt
                        .external_provider_session_id()
                        .map(str::to_string),
                    external_provider_turn_id: prompt
                        .external_provider_turn_id()
                        .map(str::to_string),
                    workflow_context: None,
                });
            }
            PromptSubmissionOutcome::Queued { prompt } => {
                self.record_queued_prompt_notice(submitted, prompt, None);
            }
        }
        Ok((None, remote_dispatch))
    }

    fn prepare_local_prompt_submission_effects(
        &mut self,
        submitted: &KernelPromptOwnerSubmission,
    ) -> Result<
        (
            Option<KernelPromptDispatch>,
            Option<KernelRemotePromptDispatch>,
        ),
        DaemonError,
    > {
        let mut dispatch = None;
        match &submitted.outcome {
            PromptSubmissionOutcome::Started { prompt } => {
                let provider_run_id =
                    submitted
                        .admission
                        .provider_run_id
                        .as_deref()
                        .ok_or_else(|| DaemonError::NoActiveProviderRun {
                            session_id: submitted.admission.session_id.clone(),
                        })?;
                self.app.echo_prompt_to_other_attachments(
                    &submitted.admission.session_id,
                    provider_run_id,
                    prompt.id(),
                    prompt.source_attachment_id(),
                    prompt.prompt(),
                    prompt.attachments(),
                );
                dispatch = Some(KernelPromptDispatch {
                    session_id: submitted.admission.session_id.clone(),
                    provider_run_id: provider_run_id.to_string(),
                    agent_id: submitted.admission.target_agent_id.clone(),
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
            }
            PromptSubmissionOutcome::Queued { prompt } => {
                self.record_queued_prompt_notice(
                    submitted,
                    prompt,
                    submitted.admission.provider_run_id.as_deref(),
                );
            }
        }
        Ok((dispatch, None))
    }

    fn record_queued_prompt_notice(
        &mut self,
        submitted: &KernelPromptOwnerSubmission,
        prompt: &PromptQueueItem,
        provider_run_id: Option<&str>,
    ) {
        // Kernel instructions queued behind a running turn are agent-only.
        if crate::session::is_internal_prompt_echo_id(prompt.id()) {
            return;
        }
        let recipient_attachment_ids = self.app.other_attachment_ids(
            &submitted.admission.session_id,
            prompt.source_attachment_id(),
        );
        self.app.record_internal_notice_for_agent(
            &submitted.admission.session_id,
            provider_run_id,
            Some(&submitted.admission.target_agent_id),
            recipient_attachment_ids,
            format!(
                "Attachment `{}` queued prompt `{}` for agent `{}`.",
                prompt.source_attachment_id(),
                prompt.id(),
                submitted.admission.target_agent_id
            ),
        );
    }
}

#[cfg(test)]
mod tests {
    use crate::agent::RemoteAgentBinding;
    use crate::app::{DaemonApp, KernelSessionService};
    use crate::attachment::{AttachRequest, ClientCapabilityLevel};
    use crate::config::DaemonConfig;
    use crate::session::{CreateSessionRequest, PromptSubmissionOutcome};

    #[test]
    fn compatibility_remote_submit_defers_one_dispatch_for_post_lock_delivery() {
        let mut app =
            DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should bootstrap");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .expect("session should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "compat-remote-submit",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should create");
        app.agents
            .bind_remote_execution(
                agent.id(),
                RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel-1".to_string(),
                    worker_machine_id: "worker-machine-1".to_string(),
                    execution_lease_id: "lease-1".to_string(),
                    leased_agent_id: "leased-agent-1".to_string(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("agent should bind to remote execution");

        let outcome = app
            .submit_prompt(
                session.id(),
                attachment.id(),
                Some(agent.id()),
                "remote prompt",
                Vec::new(),
            )
            .expect("compatibility submit should not perform relay I/O under the app lock");
        assert!(matches!(outcome, PromptSubmissionOutcome::Started { .. }));

        let deferred = app.take_deferred_workflow_remote_prompt_dispatches();
        assert_eq!(
            deferred.len(),
            1,
            "one prepared dispatch should be handed off"
        );
        assert_eq!(deferred[0].worker_kernel_id, "worker-kernel-1");
        assert_eq!(deferred[0].leased_agent_id, "leased-agent-1");
        assert_eq!(deferred[0].prompt, "remote prompt");
        assert!(
            app.take_deferred_workflow_remote_prompt_dispatches()
                .is_empty(),
            "the existing post-lock drain must consume the prepared dispatch once"
        );
    }
}
