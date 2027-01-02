// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Core workflow prompt setup and validation helpers.
//!
//! This module contains shared workflow mechanics used by admin, dispatch, and tool-facing
//! workflow code: context construction, node validation, and prompt-start preparation.

use super::*;

#[cfg(any(test, feature = "test-support"))]
type WorkflowQueueAdmissionHook = Box<dyn FnOnce(&str)>;

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    pub static AFTER_WORKFLOW_QUEUE_ADMISSION: std::cell::RefCell<Option<WorkflowQueueAdmissionHook>> = std::cell::RefCell::new(None);
}

impl KernelRuntimeOwnedState {
    pub fn retain_pending_provider_launch_credentials(
        &self,
        provider_run_id: &str,
        credentials: crate::provider::ProviderCredentialEnvironment,
    ) {
        if credentials.is_empty() {
            return;
        }
        self.pending_provider_launch_credentials
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(provider_run_id.to_string(), credentials);
    }

    pub fn take_pending_provider_launch_credentials(
        &self,
        provider_run_id: &str,
    ) -> crate::provider::ProviderCredentialEnvironment {
        self.pending_provider_launch_credentials
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(provider_run_id)
            .unwrap_or_default()
    }

    pub fn retain_pending_provider_launch_focus_generation(
        &self,
        provider_run_id: &str,
        focus_generation: u64,
    ) {
        self.pending_provider_launch_focus_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(provider_run_id.to_string(), focus_generation);
    }

    pub fn take_pending_provider_launch_focus_generation(
        &self,
        provider_run_id: &str,
    ) -> Option<u64> {
        self.pending_provider_launch_focus_generations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(provider_run_id)
    }

    pub fn workflow_agent_has_prompt_work(
        &self,
        session_id: &str,
        agent_id: &str,
    ) -> Result<bool, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let (active_prompt, queued_prompts) =
            self.prompt_state_owner.state_parts(&session, agent_id);
        Ok(active_prompt.is_some() || !queued_prompts.is_empty())
    }

    pub fn workflow_start_prompt(
        &self,
        session_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        let (Some(workflow_run_id), Some(workflow_node_run_id)) =
            (prompt.workflow_run_id(), prompt.workflow_node_run_id())
        else {
            return Ok(());
        };
        let activity_mutation = self.begin_managed_activity_mutation();
        let workflow_run = self.session_store.write().start_workflow_node_run(
            session_id,
            workflow_run_id,
            workflow_node_run_id,
        )?;
        let recipients = self
            .attachment_store
            .list_session_attachment_ids(session_id);
        let active_provider_run_id = self
            .session_store
            .get_session(session_id)?
            .active_provider_run_id()
            .map(str::to_string);
        self.record_internal_notice(
            session_id,
            active_provider_run_id.as_deref(),
            recipients,
            format!(
                "Workflow run `{}` started on agent `{}`.",
                workflow_run.id(),
                prompt.target_agent_id()
            ),
        );
        // The workflow node state is part of the restart contract.  The owned prompt
        // dispatcher calls this path for both ordinary and recovered prompts, so merely
        // updating the in-memory session/projection is insufficient: after a restart the
        // provider prompt can be active while its workflow node is still persisted as Ready.
        // Persist the Running transition before the provider can call workflow runtime tools.
        self.persist_workflow_runtime_session_with_activity_mutation(
            session_id,
            "workflow_prompt_started",
            activity_mutation,
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn workflow_ensure_provider_run(
        &self,
        session_id: &str,
        agent_id: &str,
        fresh_context: bool,
        workflow_node_run_id: Option<&str>,
    ) -> Result<(String, Option<String>), DaemonError> {
        // Admission and workflow-tool activation must be one critical section. Two concurrent
        // workflow prompts for the same agent can otherwise both observe the first run while it
        // is still Starting but before workflow tools are enabled, then create two provider
        // processes for one workflow turn.
        let _launch_guard = self
            .workflow_provider_launch_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut existing_run = self.provider_store.get_run_for_agent(session_id, agent_id);
        let previous_run = existing_run.clone();
        let (agent, turn_substitute, admission_notices) = self.admission_launch_profile(
            self.agent_store.get_agent(agent_id)?,
            workflow_node_run_id,
        )?;
        let provider = crate::provider::provider_id_for_launch(agent.provider());
        // Only custom provider variants may reuse an adapter mapping from a prior
        // run. Known providers must always use their official adapter, including
        // when recovering a run created with an inconsistent persisted identity.
        let adapter_key = previous_run
            .as_ref()
            .filter(|run| {
                run.provider() == provider
                    && crate::provider::canonical_provider_family(provider).is_none()
                    && run.state() != crate::provider::ProviderRunState::Ended
            })
            .map(|run| run.adapter_key())
            .unwrap_or_else(|| crate::provider::adapter_key_for_provider(provider));
        // A limit that changed since the agent's last turn applies from this turn on, as for
        // ordinary prompts: an idle run moves to it, in place or by ending its process so this
        // prompt launches at it. A running turn and a backlog keep the run as it is.
        let session = self.session_store.get_session(session_id)?;
        let mut retired_provider_run_id = None;
        if self
            .prompt_state_owner
            .peek_next_queued_prompt(&session, agent_id)
            .is_none()
        {
            retired_provider_run_id = self
                .limit_local_runs(
                    "submit workflow prompt",
                    session_id,
                    &[agent_id.to_string()],
                    "run the workflow again",
                )?
                .terminated_run_ids
                .pop();
            existing_run = self.provider_store.get_run_for_agent(session_id, agent_id);
        }
        let profile_changed = existing_run.as_ref().is_some_and(|run| {
            run.provider() != provider
                || run.adapter_key() != adapter_key
                || run.account_profile() != agent.provider_account_profile()
                || run.model() != agent.model().unwrap_or("default")
                || run.variant() != agent.effort()
                || run.service_tier() != agent.service_tier()
        });
        if fresh_context || profile_changed {
            if let Some(run) = existing_run.as_ref() {
                let session = self.session_store.get_session(session_id)?;
                let has_queued_prompt = run.agent_instance_id().is_some_and(|agent_id| {
                    !self
                        .prompt_state_owner
                        .state_parts(&session, agent_id)
                        .1
                        .is_empty()
                });
                if matches!(
                    run.state(),
                    crate::provider::ProviderRunState::Starting
                        | crate::provider::ProviderRunState::Running
                ) && (self.provider_run_has_active_prompt(session_id, run)?
                    || (run.state() == crate::provider::ProviderRunState::Starting
                        && has_queued_prompt))
                {
                    return Ok((run.id().to_string(), None));
                }
                if run.state() != crate::provider::ProviderRunState::Ended {
                    let ended = self
                        .provider_store
                        .terminate_run_provider_only(session_id, run.id())?
                        .into_run();
                    self.clear_active_provider_run_session_pointer(session_id, ended.id())?;
                    self.provider_run_projection.update(ended.clone());
                    retired_provider_run_id = Some(ended.id().to_string());
                }
            }
            existing_run = None;
        }
        if let Some(run) = existing_run.as_ref() {
            if run.workflow_tools_enabled() {
                if run.state() == crate::provider::ProviderRunState::Parked {
                    let resumed = self.resume_provider_run_for_session(session_id, run.id())?;
                    self.session_store
                        .set_active_provider_run(session_id, Some(resumed.id().to_string()))?;
                    return Ok((resumed.id().to_string(), None));
                }
                if run.state() != crate::provider::ProviderRunState::Ended {
                    self.session_store
                        .set_active_provider_run(session_id, Some(run.id().to_string()))?;
                    return Ok((run.id().to_string(), None));
                }
            } else if matches!(
                run.state(),
                crate::provider::ProviderRunState::Starting
                    | crate::provider::ProviderRunState::Running
            ) && self.provider_run_has_active_prompt(session_id, run)?
            {
                // An ordinary provider with an active prompt owns the session until that
                // prompt settles. The workflow prompt remains FIFO-queued and the normal
                // settlement path will replace this run before it is promoted.
                self.session_store
                    .set_active_provider_run(session_id, Some(run.id().to_string()))?;
                return Ok((run.id().to_string(), None));
            }
            if run.state() != crate::provider::ProviderRunState::Ended {
                // Enabling workflow tools replaces an idle ordinary process even when its
                // conversation is kept. Release its provider writer before resuming it.
                let ended = self
                    .provider_store
                    .terminate_run_provider_only(session_id, run.id())?
                    .into_run();
                self.clear_active_provider_run_session_pointer(session_id, ended.id())?;
                self.provider_run_projection.update(ended.clone());
                retired_provider_run_id = Some(ended.id().to_string());
            }
        }
        let mut request = crate::provider::LaunchProviderRequest::new(
            session_id,
            adapter_key,
            provider,
            agent.provider_account_profile(),
            agent.model().unwrap_or("default"),
        )
        .with_agent_id(agent.id().to_string())
        .with_owner_user_id(agent.owner_user_id().to_string())
        .with_variant(agent.effort().map(str::to_string))
        .with_turn_substitute(
            turn_substitute.map(|turn| (turn, crate::provider::ProviderResumeState::default())),
        );
        if fresh_context || profile_changed {
            request.resume_state = Some(crate::provider::ProviderResumeState::default());
        }
        if let Some(working_directory) = previous_run
            .as_ref()
            .and_then(|run| run.working_directory().cloned())
            .or_else(|| agent.worktree_id().map(std::path::PathBuf::from))
        {
            request = request.with_working_directory(working_directory);
        }
        request = self.prepare_workflow_provider_launch_request(
            request,
            self.config_projection.snapshot().runtime_mcp_url(),
        )?;
        let started = self.start_provider_launch(request)?;
        // Only the admission that launches is the turn's decision: a turn that
        // waits behind another one is admitted when it starts.
        let attachments = self
            .attachment_store
            .list_session_attachment_ids(session_id);
        for notice in admission_notices {
            self.record_internal_notice(session_id, None, attachments.clone(), notice);
        }
        let provider_run_id = started.run.id().to_string();
        let provider_credential_env = started.provider_credential_env;
        let focus_generation = started.focus_generation;
        // The owned workflow admission path is synchronous, so it cannot use the async app
        // launch helper. Enable the workflow tool surface before the detached launch is spawned;
        // otherwise an idle ordinary provider run can be reused and the workflow prompt is
        // dispatched without the workflow tools it needs.
        let run = self
            .provider_store
            .enable_workflow_tools(started.run.id())?;
        let run = if let Some(workflow_node_run_id) = workflow_node_run_id {
            self.provider_store
                .mark_workflow_fresh_context(run.id(), workflow_node_run_id)?
        } else {
            run
        };
        self.provider_run_projection.update(run.clone());
        self.retain_pending_provider_launch_credentials(&provider_run_id, provider_credential_env);
        self.retain_pending_provider_launch_focus_generation(&provider_run_id, focus_generation);
        Ok((provider_run_id, retired_provider_run_id))
    }

    /// The profile a workflow node's cold launch uses: the agent's own, or the
    /// first substitute that can run when the agent's account is refused for a
    /// reason a substitute answers, bound to the node's turn, with the notices
    /// that tell the Room once that launch happens. When none can run, the
    /// refusal is the answer.
    pub fn admission_launch_profile(
        &self,
        agent: crate::agent::AgentInstance,
        workflow_node_run_id: Option<&str>,
    ) -> Result<
        (
            crate::agent::AgentInstance,
            Option<crate::provider::TurnSubstitute>,
            Vec<String>,
        ),
        DaemonError,
    > {
        let Some(node_run_id) = workflow_node_run_id else {
            return Ok((agent, None, Vec::new()));
        };
        if agent.remote_execution().is_some() {
            return Ok((agent, None, Vec::new()));
        }
        let owner = self.provider_account_authority_owner_for_agent(&agent)?;
        let refusal = match self.provider_account_profiles.require_agent_authenticated(
            &owner,
            &agent,
            "admit turn",
        ) {
            Ok(()) => return Ok((agent, None, Vec::new())),
            Err(refusal) => refusal,
        };
        if !crate::substitute_admission::substitute_can_answer(&refusal) {
            return Ok((agent, None, Vec::new()));
        }
        let crate::substitute_admission::SubstituteChoice { index, skipped } =
            crate::substitute_admission::first_usable_substitute(
                &self.provider_account_profiles,
                &self.config_projection.snapshot(),
                &agent,
                &[],
            )?;
        let mut notices = skipped
            .into_iter()
            .map(|(skipped_index, reason)| {
                format!(
                    "Skipping substitute {} for agent `{}`: {reason}.",
                    skipped_index + 1,
                    agent.id()
                )
            })
            .collect::<Vec<_>>();
        // No profile can run: the entry waits for one, with the configured
        // account's own reason, instead of failing at its credentials.
        let Some(index) = index else {
            let attachments = self
                .attachment_store
                .list_session_attachment_ids(agent.session_id());
            for notice in notices {
                self.record_internal_notice(agent.session_id(), None, attachments.clone(), notice);
            }
            return Err(refusal);
        };
        let profile = agent.substitutes()[index].clone();
        let label = if profile.model.trim().is_empty() || profile.model == "default" {
            profile.provider.clone()
        } else {
            profile.model.clone()
        };
        notices.push(format!(
            "This turn runs on {label} because {}.",
            refusal.to_string().trim_end_matches('.')
        ));
        let turn = crate::provider::TurnSubstitute {
            prompt_id: crate::provider::TurnSubstitute::workflow_node_turn(node_run_id),
            tried: vec![profile.clone()],
        };
        Ok((agent.with_substitute_profile(&profile), Some(turn), notices))
    }

    pub fn workflow_prompt_requires_fresh_provider_context(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<bool, DaemonError> {
        let (Some(workflow_run_id), Some(workflow_node_run_id)) =
            (prompt.workflow_run_id(), prompt.workflow_node_run_id())
        else {
            return Ok(false);
        };
        let sessions = self.session_store.read();
        let workflow_run = sessions.resolve_workflow_run_ref(session_id, workflow_run_id)?;
        let workflow = sessions.resolve_workflow_ref(session_id, workflow_run.workflow_id())?;
        if !workflow.flush_agent_context_before_run()
            || !workflow_run.node_runs().iter().any(|node_run| {
                node_run.id() == workflow_node_run_id && node_run.agent_id() == agent_id
            })
        {
            return Ok(false);
        }
        let agent_already_started_in_run = workflow_run.node_runs().iter().any(|node_run| {
            node_run.id() != workflow_node_run_id
                && node_run.agent_id() == agent_id
                && node_run.turn_envelope().is_some_and(|envelope| {
                    envelope.state() != crate::session::WorkflowTurnRuntimeState::Prepared
                })
        });
        if agent_already_started_in_run {
            return Ok(false);
        }
        Ok(!self
            .provider_store
            .get_run_for_agent(session_id, agent_id)
            .is_some_and(|run| {
                run.workflow_tools_enabled()
                    && run.workflow_fresh_context_node_run_id() == Some(workflow_node_run_id)
            }))
    }

    pub fn workflow_dispatch_claim_id(
        &self,
        session_id: &str,
        workflow_run_id: &str,
        workflow_node_run_id: &str,
    ) -> String {
        crate::app::workflow_workspace_claims::workflow_node_workspace_claim_id(
            session_id,
            workflow_run_id,
            workflow_node_run_id,
        )
    }

    /// Promote a workflow prompt that was already admitted to the provider queue.
    ///
    /// Queue promotion can happen outside the normal workflow launch path (for
    /// example after a provider cancellation). Keep the workflow run transition
    /// coupled to that promotion so a Ready node cannot strand the session with
    /// a provider prompt that is already Dispatching.
    pub fn workflow_mark_prompt_started(
        &self,
        session_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<(), DaemonError> {
        let (Some(workflow_run_id), Some(workflow_node_run_id)) =
            (prompt.workflow_run_id(), prompt.workflow_node_run_id())
        else {
            return Ok(());
        };
        self.session_store.write().mark_workflow_turn_dispatched(
            session_id,
            workflow_run_id,
            workflow_node_run_id,
        )?;
        self.workflow_start_prompt(session_id, prompt)
    }

    pub fn room_counts_unmarked_workflow_as_guest(
        &self,
        session: &crate::session::RuntimeSession,
    ) -> bool {
        let owner = session.owner_user_id();
        if session
            .members()
            .iter()
            .any(|member| member.user_id() != owner)
        {
            return true;
        }
        self.agent_store
            .get_session_agents(session.id())
            .into_iter()
            .any(|agent| {
                agent.works_for_a_guest()
                    || agent.answers_visitor()
                    || agent.owner_user_id() != owner
            })
    }

    pub fn workflow_run_is_for_a_guest(
        &self,
        session: &crate::session::RuntimeSession,
        workflow_run_id: &str,
    ) -> bool {
        let legacy_guest = self.room_counts_unmarked_workflow_as_guest(session);
        let Some(run) = session.workflow_run(workflow_run_id) else {
            return false;
        };
        if match run.for_a_guest() {
            Some(true) => true,
            Some(false) => false,
            None => legacy_guest,
        } {
            return true;
        }
        session
            .workflows()
            .iter()
            .find(|wf| wf.id() == run.workflow_id())
            .is_some_and(|wf| wf.prompt_is_marked_for_a_guest(legacy_guest))
    }

    pub fn workflow_step_is_for_a_guest(
        &self,
        session: &crate::session::RuntimeSession,
        workflow_run_id: &str,
        workflow_node_run_id: &str,
    ) -> bool {
        let legacy_guest = self.room_counts_unmarked_workflow_as_guest(session);
        let Some(run) = session.workflow_run(workflow_run_id) else {
            return false;
        };
        if match run.for_a_guest() {
            Some(true) => true,
            Some(false) => false,
            None => legacy_guest,
        } {
            return true;
        }
        let Some(wf) = session
            .workflows()
            .iter()
            .find(|wf| wf.id() == run.workflow_id())
        else {
            return false;
        };
        if let Some(node_run) = run
            .node_runs()
            .iter()
            .find(|nr| nr.id() == workflow_node_run_id)
        {
            wf.step_is_marked_for_a_guest(node_run.node_id(), legacy_guest)
        } else {
            wf.prompt_is_marked_for_a_guest(legacy_guest)
        }
    }

    pub fn workflow_submit_prepared_prompt(
        &self,
        prepared: crate::app::KernelPreparedPromptSubmission,
        _workflow_run_id: &str,
        workflow_node_run_id: &str,
    ) -> Result<WorkflowPromptDispatches, DaemonError> {
        let mut prepared = normalize_workflow_prepared_prompt(prepared);
        if let Ok(session) = self.session_store.get_session(&prepared.session_id) {
            if self.workflow_step_is_for_a_guest(&session, _workflow_run_id, workflow_node_run_id) {
                prepared.prompt.mark_written_by(
                    crate::session::PromptWriter::Guest,
                    crate::session::unix_epoch_ms(),
                );
                let _ = self
                    .session_store
                    .write()
                    .mark_workflow_run_for_a_guest(&prepared.session_id, _workflow_run_id);
            }
        }
        let admitted = self.admit_agent_task(&prepared)?;
        let result =
            self.workflow_submit_admitted_prompt(&prepared, _workflow_run_id, workflow_node_run_id);
        if admitted {
            let session = self.session_store.get_session(&prepared.session_id)?;
            let (active, queued) = self
                .prompt_state_owner
                .state_parts(&session, prepared.prompt.target_agent_id());
            if active.is_none_or(|p| p.id() != prepared.prompt.id())
                && !queued.iter().any(|p| p.id() == prepared.prompt.id())
            {
                // Failed/expired admission never becomes a supervised orphan.
                self.withdraw_agent_task(prepared.prompt.id())?;
            }
        }
        result
    }

    pub fn workflow_run_is_runnable(
        &self,
        session_id: &str,
        workflow_run_id: &str,
    ) -> Result<bool, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        Ok(session
            .workflow_runs()
            .iter()
            .find(|run| run.id() == workflow_run_id)
            .is_some_and(|run| {
                matches!(
                    run.status(),
                    crate::session::WorkflowRunStatus::Created
                        | crate::session::WorkflowRunStatus::Running
                        | crate::session::WorkflowRunStatus::Waiting
                )
            }))
    }

    fn workflow_submit_admitted_prompt(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
        _workflow_run_id: &str,
        workflow_node_run_id: &str,
    ) -> Result<WorkflowPromptDispatches, DaemonError> {
        let mut dispatches = WorkflowPromptDispatches::default();
        if !self.workflow_run_is_runnable(&prepared.session_id, _workflow_run_id)? {
            return Ok(dispatches);
        }
        let target_agent = self
            .agent_store
            .get_agent(prepared.prompt.target_agent_id())?;
        let launch_wait = self.prompt_state_owner.provider_launch_wait();
        let workflow_provider_run_id = if target_agent.remote_execution().is_none()
            && launch_wait.is_none()
        {
            let fresh_context = self.workflow_prompt_requires_fresh_provider_context(
                &prepared.session_id,
                prepared.prompt.target_agent_id(),
                &prepared.prompt,
            )?;
            let (provider_run_id, retired_provider_run_id) = self.workflow_ensure_provider_run(
                &prepared.session_id,
                prepared.prompt.target_agent_id(),
                fresh_context,
                Some(workflow_node_run_id),
            )?;
            if let Some(retired_provider_run_id) = retired_provider_run_id {
                dispatches.retire_provider_before_launch(
                    provider_run_id.clone(),
                    retired_provider_run_id,
                );
            }
            Some(provider_run_id)
        } else {
            None
        };
        if self.workflow_expire_pending_entry(&prepared.session_id, _workflow_run_id)?
            || !self.workflow_run_is_runnable(&prepared.session_id, _workflow_run_id)?
        {
            return Ok(dispatches);
        }
        let mut submission = match self.submit_local_prepared_prompt_for_provider_run(
            prepared,
            workflow_provider_run_id.as_deref(),
            launch_wait,
        )? {
            Some(submission) => submission,
            None => match self.submit_remote_prepared_prompt(prepared)? {
                Some(submission) => submission,
                None => return Ok(dispatches),
            },
        };
        if let crate::session::PromptSubmissionOutcome::Queued { prompt } = &submission.outcome {
            if !self.workflow_run_is_runnable(&prepared.session_id, _workflow_run_id)? {
                let session = self.session_store.get_session(&prepared.session_id)?;
                if let Some(removed) = self.prompt_state_owner.remove_queued_prompt(
                    &session,
                    prompt.target_agent_id(),
                    prompt.id(),
                ) {
                    self.release_unsent_agent_events(
                        &prepared.session_id,
                        std::slice::from_ref(&removed),
                    );
                    self.mirror_prompt_owner_agent_state(
                        &prepared.session_id,
                        prompt.target_agent_id(),
                    )?;
                }
                return Ok(dispatches);
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        if matches!(
            &submission.outcome,
            crate::session::PromptSubmissionOutcome::Queued { .. }
        ) {
            AFTER_WORKFLOW_QUEUE_ADMISSION.with(|hook| {
                if let Some(hook) = hook.borrow_mut().take() {
                    hook(workflow_provider_run_id.as_deref().unwrap_or_default());
                }
            });
        }
        dispatches.mark_workflow_prompt_admitted();
        if matches!(
            &submission.outcome,
            crate::session::PromptSubmissionOutcome::Queued { .. }
        ) {
            dispatches.mark_workflow_prompt_queued();
        }
        if let crate::session::PromptSubmissionOutcome::Started { prompt } = &submission.outcome {
            self.workflow_mark_prompt_started(&prepared.session_id, prompt)?;
        }
        if let Some(dispatch) = submission.dispatch.take() {
            dispatches.local.push(dispatch);
        }
        if let Some(mut dispatch) = submission.remote_dispatch.take() {
            let prompt = match &submission.outcome {
                crate::session::PromptSubmissionOutcome::Started { prompt }
                | crate::session::PromptSubmissionOutcome::Queued { prompt } => prompt,
            };
            dispatch.prompt = prompt.prompt().to_string();
            if dispatch.workflow_context.is_none() {
                dispatch.workflow_context = Some(self.remote_workflow_turn_context_for_prompt(
                    &prepared.session_id,
                    prompt.target_agent_id(),
                    prompt,
                )?);
            }
            dispatches.remote.push(dispatch);
        }
        if matches!(
            submission.outcome,
            crate::session::PromptSubmissionOutcome::Queued { .. }
        ) {
            if let Some(run) = workflow_provider_run_id
                .as_deref()
                .and_then(|provider_run_id| self.provider_store.get_run(provider_run_id).ok())
            {
                if run.state() == crate::provider::ProviderRunState::Starting {
                    dispatches.starting_provider_runs.push(run.id().to_string());
                } else if run.state() == crate::provider::ProviderRunState::Running
                    && !prepared.force_queue
                {
                    // MP-08 / MP-10: launch may have checked the queue before
                    // admission committed it. Recheck after admission and wake
                    // the existing Vault-aware promotion after claim release.
                    let session = self.session_store.get_session(&prepared.session_id)?;
                    if self
                        .prompt_state_owner
                        .active_prompt_for_agent(&session, prepared.prompt.target_agent_id())
                        .is_none()
                    {
                        dispatches.project_queue_promotions.push((
                            prepared.session_id.clone(),
                            prepared.prompt.target_agent_id().to_string(),
                        ));
                    }
                }
            }
        }
        Ok(dispatches)
    }

    pub fn remote_workflow_turn_context_for_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<crate::execution_lease::RemoteWorkflowTurnContext, DaemonError> {
        let workflow_run_id =
            prompt
                .workflow_run_id()
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "dispatch remote workflow prompt",
                    message: "remote workflow prompt is missing workflow run id".to_string(),
                })?;
        let workflow_node_run_id =
            prompt
                .workflow_node_run_id()
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "dispatch remote workflow prompt",
                    message: "remote workflow prompt is missing workflow node run id".to_string(),
                })?;
        let workflow_run = self
            .session_store
            .read()
            .resolve_workflow_run_ref(session_id, workflow_run_id)?;
        let delivery_token = workflow_run
            .node_runs()
            .iter()
            .find(|node_run| node_run.id() == workflow_node_run_id)
            .and_then(|node_run| node_run.turn_envelope())
            .map(|envelope| envelope.delivery_token().to_string())
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "dispatch remote workflow prompt",
                message: format!(
                    "workflow node run `{workflow_node_run_id}` has no prepared turn envelope"
                ),
            })?;
        Ok(crate::execution_lease::RemoteWorkflowTurnContext {
            home_kernel_id: self.config_projection.snapshot().daemon_id,
            home_session_id: session_id.to_string(),
            home_agent_id: target_agent_id.to_string(),
            workflow_run_id: workflow_run.id().to_string(),
            workflow_node_run_id: workflow_node_run_id.to_string(),
            delivery_token,
        })
    }

    pub fn workflow_validate_agents(
        &self,
        session_id: &str,
        workflow: &crate::session::WorkflowDefinition,
    ) -> Result<(), DaemonError> {
        let agents = self.agent_store.get_session_agents(session_id);
        let agent_ids = agents
            .iter()
            .filter(|agent| !agent.archived())
            .map(|agent| agent.id().to_string())
            .collect::<std::collections::BTreeSet<_>>();
        for node in workflow.nodes() {
            if !agent_ids.contains(node.agent_id()) {
                return Err(DaemonError::WorkflowNodeAgentMissing {
                    session_id: session_id.to_string(),
                    workflow_id: workflow.id().to_string(),
                    node_id: node.id().to_string(),
                    agent_id: node.agent_id().to_string(),
                });
            }
            let Some(agent) = agents.iter().find(|agent| agent.id() == node.agent_id()) else {
                continue;
            };
            let capabilities = self
                .provider_store
                .get_run_for_agent(session_id, node.agent_id())
                .unwrap_or_else(|| {
                    let adapter_key = crate::provider::adapter_key_for_provider(agent.provider());
                    crate::provider::RuntimeProviderRun::from_control_capability_inference(
                        format!("inferred-{session_id}-{}", node.agent_id()),
                        session_id.to_string(),
                        Some(node.agent_id().to_string()),
                        adapter_key.to_string(),
                    )
                });
            if !capabilities
                .supports_control_operation(crate::provider::ControlOperation::AckWorkflowTurn)
            {
                return Err(DaemonError::WorkflowNodeControlUnsupported {
                    session_id: session_id.to_string(),
                    workflow_id: workflow.id().to_string(),
                    node_id: node.id().to_string(),
                    agent_id: node.agent_id().to_string(),
                    operation: "ack_workflow_turn",
                });
            }
            let requires_validation = workflow.edges().iter().any(|edge| {
                edge.from_node_id() == node.id() && edge.handoff_schema_ref().is_some()
            });
            if requires_validation
                && !capabilities.supports_control_operation(
                    crate::provider::ControlOperation::ValidateWorkflowHandoff,
                )
            {
                return Err(DaemonError::WorkflowNodeControlUnsupported {
                    session_id: session_id.to_string(),
                    workflow_id: workflow.id().to_string(),
                    node_id: node.id().to_string(),
                    agent_id: node.agent_id().to_string(),
                    operation: "validate_workflow_handoff",
                });
            }
        }
        Ok(())
    }
}

fn normalize_workflow_prepared_prompt(
    prepared: crate::app::KernelPreparedPromptSubmission,
) -> crate::app::KernelPreparedPromptSubmission {
    let (visible_prompt, extracted_hidden_context) =
        crate::prompt_transcript::split_workflow_prompt_for_hidden_context(
            prepared.prompt.prompt().to_string(),
        );
    let visible_prompt = crate::prompt_transcript::workflow_visible_prompt_text(&visible_prompt);
    if extracted_hidden_context.is_empty() {
        return crate::app::KernelPreparedPromptSubmission {
            prompt: prepared.prompt.with_prompt_text(visible_prompt),
            ..prepared
        };
    }
    let hidden_system_context = join_workflow_prompt_context(
        prepared.prompt.hidden_system_context(),
        &extracted_hidden_context,
    );
    crate::app::KernelPreparedPromptSubmission {
        prompt: prepared
            .prompt
            .with_prompt_text(visible_prompt)
            .with_hidden_system_context(hidden_system_context),
        ..prepared
    }
}

fn join_workflow_prompt_context(first: &str, second: &str) -> String {
    match (first.trim(), second.trim()) {
        ("", "") => String::new(),
        (first, "") => first.to_string(),
        ("", second) => second.to_string(),
        (first, second) => format!("{first}\n\n{second}"),
    }
}

#[cfg(test)]
mod workflow_prepared_prompt_tests {
    use super::normalize_workflow_prepared_prompt;
    use crate::session::{PromptQueueItem, PromptStatus};

    #[test]
    fn workflow_admission_separates_visible_prompt_from_private_context() {
        let prepared = crate::app::KernelPreparedPromptSubmission {
            session_id: "session-1".to_string(),
            prompt: PromptQueueItem::new(
                "pending-1",
                "workflow-run:run-1",
                "agent-1",
                "<endpoint-prompt>\nvisible\n</endpoint-prompt>\n\n\
                 <node-level-prompt>\nhidden\n</node-level-prompt>",
                PromptStatus::Queued,
            )
            .with_workflow_context("run-1", "node-run-1"),
            force_queue: false,
            refresh_projection: true,
        };

        let normalized = normalize_workflow_prepared_prompt(prepared);

        assert_eq!(normalized.prompt.prompt().trim(), "visible");
        assert_eq!(
            normalized.prompt.hidden_system_context(),
            "<node-level-prompt>\nhidden\n</node-level-prompt>"
        );
    }
}
