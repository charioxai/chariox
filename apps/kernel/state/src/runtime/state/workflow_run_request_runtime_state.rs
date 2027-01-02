// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Runtime request handlers for workflow run invoke, cancel, and resume operations.

use super::workflow_request_runtime_state::workflow_response_session;

use super::*;

impl KernelRuntimeState {
    pub async fn execute_workflow_invoke_endpoint_request(
        &self,
        request: crate::local::InvokeWorkflowEndpointRequest,
        caller_user_id: &str,
        caller_agent_id: Option<&str>,
        new_workflow_code: Option<&crate::workflow_code::WorkflowCodeCompileAndApplyResult>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<crate::session::RuntimeSession>,
    ) {
        self.execute_workflow_invoke_endpoint_request_with_dedupe(
            request,
            caller_user_id,
            caller_agent_id,
            new_workflow_code,
            None,
        )
        .await
    }

    pub async fn execute_workflow_invoke_endpoint_request_with_dedupe(
        &self,
        request: crate::local::InvokeWorkflowEndpointRequest,
        caller_user_id: &str,
        caller_agent_id: Option<&str>,
        new_workflow_code: Option<&crate::workflow_code::WorkflowCodeCompileAndApplyResult>,
        peer_start_key: Option<&str>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<crate::session::RuntimeSession>,
    ) {
        let owned = &self.owned;
        let before_admission_error = |error| {
            owned.workflow_code_dispatch_refusal(&request.session_id, new_workflow_code, error)
        };
        if let Err(error) = self.authorize_current_external_command() {
            return (Err(before_admission_error(error)), None);
        }
        let result = match owned.ensure_workflow_endpoint_owner(
            &request.session_id,
            &request.workflow_ref,
            &request.endpoint_ref,
            caller_user_id,
            "invoke workflow endpoint",
        ) {
            Ok(authorized_endpoint) => {
                if let Err(error) = owned.require_linked_workflow_owner(&request.session_id) {
                    return (Err(error), None);
                }
                if let Err(error) = self
                    .resolve_workflow_agent_selections(&request.session_id, &request.workflow_ref)
                    .await
                {
                    return (Err(before_admission_error(error)), None);
                }
                let obligation = match caller_agent_id
                    .map(|id| {
                        let actor = self.owned.agent_store.get_agent(id)?;
                        self.register_room_dispatch_obligation(
                            &actor,
                            "workflow_run",
                            Some(&request.workflow_ref),
                        )
                    })
                    .transpose()
                {
                    Ok(id) => id.flatten(),
                    Err(error) => return (Err(before_admission_error(error)), None),
                };
                let for_a_guest =
                    self.workflow_caller_withholds_user_scope(caller_user_id, caller_agent_id);
                let (outcome, dispatches) = match owned
                    .workflow_enqueue_prompt_by_agent_and_maybe_start_with_dedupe_and_origin(
                        &request.session_id,
                        &request.workflow_ref,
                        &request.endpoint_ref,
                        request.prompt.clone(),
                        request.queue_ref.as_deref(),
                        request.publication_invocation.clone(),
                        caller_agent_id,
                        caller_agent_id.is_none().then_some(caller_user_id),
                        obligation.as_deref(),
                        new_workflow_code,
                        peer_start_key,
                        Some(for_a_guest),
                    ) {
                    Ok(outcome) => outcome,
                    Err(error) => return (Err(error), None),
                };
                self.clear_workflow_start_alerts(&request.session_id, authorized_endpoint.id());
                if let crate::app::workflow_runtime::WorkflowLaunchOutcome::Entry {
                    entry, ..
                } = &outcome
                {
                    if let Err(error) = self.finish_room_dispatch(
                        obligation.as_deref(),
                        Some(&entry.entry_id),
                        || {},
                    ) {
                        return (Err(error), None);
                    }
                    return (
                        Ok(LocalDaemonResponse::WorkflowEntryAccepted {
                            entry: entry.clone(),
                        }),
                        self.owned.session_snapshot(&request.session_id).ok(),
                    );
                }
                let dev_stub_workflow_run_id = match &outcome {
                    crate::app::workflow_runtime::WorkflowLaunchOutcome::Started {
                        workflow_run,
                        ..
                    } if self.workflow_dispatches_start_only_dev_stub_providers(&dispatches) => {
                        Some(workflow_run.id().to_string())
                    }
                    _ => None,
                };
                let resource_id = match &outcome {
                    crate::app::workflow_runtime::WorkflowLaunchOutcome::Entry {
                        entry, ..
                    } => &entry.entry_id,
                    crate::app::workflow_runtime::WorkflowLaunchOutcome::Started {
                        workflow_run,
                        ..
                    } => workflow_run.id(),
                    crate::app::workflow_runtime::WorkflowLaunchOutcome::Enqueued {
                        queued_prompt,
                        ..
                    } => queued_prompt.id(),
                };
                // Admission already committed: receipt failure must not discard dispatches.
                if let Err(error) =
                    self.finish_room_dispatch(obligation.as_deref(), Some(resource_id), || {
                        self.spawn_workflow_prompt_dispatches(dispatches)
                    })
                {
                    return (Err(error), None);
                }
                let refreshed_workflow_run = match dev_stub_workflow_run_id.as_deref() {
                    Some(workflow_run_id) => {
                        self.wait_for_dev_stub_workflow_run_start(
                            &request.session_id,
                            workflow_run_id,
                        )
                        .await
                    }
                    None => None,
                };
                let session = match owned.session_snapshot(&request.session_id) {
                    Ok(session) => session,
                    Err(error) => return (Err(error), None),
                };
                match outcome {
                    crate::app::workflow_runtime::WorkflowLaunchOutcome::Entry {
                        entry, ..
                    } => Ok(LocalDaemonResponse::WorkflowEntryAccepted { entry }),
                    crate::app::workflow_runtime::WorkflowLaunchOutcome::Started {
                        mut workflow_run,
                        workflow,
                        endpoint,
                    } => {
                        if let Some(refreshed) = refreshed_workflow_run {
                            *workflow_run = refreshed;
                        }
                        Ok(LocalDaemonResponse::WorkflowRunInvoked {
                            workflow_run: *workflow_run,
                            workflow,
                            endpoint,
                            session,
                        })
                    }
                    crate::app::workflow_runtime::WorkflowLaunchOutcome::Enqueued {
                        queued_prompt,
                        workflow,
                        endpoint,
                    } => Ok(LocalDaemonResponse::WorkflowPromptEnqueued {
                        queued_prompt: *queued_prompt,
                        workflow,
                        endpoint,
                        session,
                    }),
                }
            }
            Err(error @ DaemonError::OwnershipAccessDenied { .. }) => Err(before_admission_error(
                self.report_workflow_start_refusal(&request, caller_user_id, error),
            )),
            Err(error) => Err(before_admission_error(error)),
        };
        let session = result.as_ref().ok().and_then(workflow_response_session);
        (result, session)
    }

    pub fn workflow_dispatches_start_only_dev_stub_providers(
        &self,
        dispatches: &WorkflowPromptDispatches,
    ) -> bool {
        !dispatches.starting_provider_runs.is_empty()
            && dispatches.starting_provider_runs.iter().all(|run_id| {
                self.owned
                    .provider_store
                    .get_run(run_id)
                    .is_ok_and(|run| run.adapter_key() == "dev-stub")
            })
    }

    pub async fn wait_for_dev_stub_workflow_run_start(
        &self,
        session_id: &str,
        workflow_run_id: &str,
    ) -> Option<crate::session::WorkflowRun> {
        for _ in 0..50 {
            if let Ok(workflow_run) = self
                .owned
                .session_store
                .read()
                .resolve_workflow_run_ref(session_id, workflow_run_id)
            {
                if workflow_run.status() == crate::session::WorkflowRunStatus::Running {
                    return Some(workflow_run);
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        self.owned
            .session_store
            .read()
            .resolve_workflow_run_ref(session_id, workflow_run_id)
            .ok()
    }

    pub async fn execute_workflow_cancel_run_request(
        &self,
        request: crate::local::CancelWorkflowRunRequest,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<crate::session::RuntimeSession>,
    ) {
        self.execute_workflow_cancel_run_request_for_user(request, None)
            .await
    }

    pub async fn execute_workflow_cancel_run_request_for_user(
        &self,
        request: crate::local::CancelWorkflowRunRequest,
        stop_user: Option<&str>,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<crate::session::RuntimeSession>,
    ) {
        let result = self
            .execute_workflow_interrupt_run_for_user(
                &request.session_id,
                &request.workflow_run_ref,
                false,
                stop_user,
            )
            .await
            .map(
                |(workflow_run, session)| LocalDaemonResponse::WorkflowRunCancelled {
                    workflow_run,
                    session,
                },
            );
        let session = result.as_ref().ok().and_then(workflow_response_session);
        (result, session)
    }

    pub async fn execute_workflow_pause_run_request(
        &self,
        request: crate::local::PauseWorkflowRunRequest,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<crate::session::RuntimeSession>,
    ) {
        let result = self
            .execute_workflow_interrupt_run(&request.session_id, &request.workflow_run_ref, true)
            .await
            .map(
                |(workflow_run, session)| LocalDaemonResponse::WorkflowRunPaused {
                    workflow_run,
                    session,
                },
            );
        let session = result.as_ref().ok().and_then(workflow_response_session);
        (result, session)
    }

    pub async fn execute_workflow_interrupt_run(
        &self,
        session_id: &str,
        workflow_run_ref: &str,
        pause: bool,
    ) -> Result<(crate::session::WorkflowRun, crate::session::RuntimeSession), DaemonError> {
        self.execute_workflow_interrupt_run_for_user(session_id, workflow_run_ref, pause, None)
            .await
    }

    pub async fn execute_workflow_interrupt_run_for_user(
        &self,
        session_id: &str,
        workflow_run_ref: &str,
        pause: bool,
        stop_user: Option<&str>,
    ) -> Result<(crate::session::WorkflowRun, crate::session::RuntimeSession), DaemonError> {
        self.authorize_current_external_command()?;
        let owned = &self.owned;
        let session = owned.session_store.get_session(session_id)?;
        let resolved_workflow_run = owned
            .session_store
            .read()
            .resolve_workflow_run_ref(session_id, workflow_run_ref)
            .ok()
            .or(owned.durable_state_store.resolve_workflow_run(
                session.host_daemon_id(),
                session.id(),
                workflow_run_ref,
            )?)
            .ok_or_else(|| DaemonError::WorkflowRunNotFound {
                session_id: session_id.to_string(),
                workflow_run_id: workflow_run_ref.to_string(),
            })?;
        owned.ensure_workflow_run_interrupt_allowed(
            &session,
            &resolved_workflow_run,
            pause,
            stop_user,
        )?;
        let workflow_run_id = resolved_workflow_run.id().to_string();
        let expected_status = if pause {
            crate::session::WorkflowRunStatus::Paused
        } else {
            crate::session::WorkflowRunStatus::Stopped
        };
        let mut provider_run_ids = owned
            .agent_store
            .get_session_agents(session_id)
            .into_iter()
            .filter_map(|agent| {
                owned
                    .provider_store
                    .get_run_for_agent(session_id, agent.id())
                    .map(|run| run.id().to_string())
            })
            .collect::<Vec<_>>();
        provider_run_ids.sort();
        provider_run_ids.dedup();
        let mut provider_run_permits = Vec::with_capacity(provider_run_ids.len());
        for provider_run_id in provider_run_ids {
            provider_run_permits.push(self.provider_runtime_lanes.acquire(&provider_run_id).await);
            self.authorize_current_external_command()?;
        }
        self.authorize_current_external_command()?;
        let activity_mutation = owned.begin_managed_activity_mutation();
        let durable_state_store = owned.durable_state_store.clone();
        let mut unsent_prompts = Vec::new();
        let (workflow_run, archived_runs) = durable_state_store
            .with_workflow_runtime_transition_lock(|| {
                self.authorize_current_external_command()?;
                let mut sessions = owned.session_store.write();
                let session_before_interrupt = sessions.get_session(session_id)?;
                let current_run = sessions
                    .resolve_workflow_run_ref(session_id, &workflow_run_id)
                    .ok()
                    .or(durable_state_store.resolve_workflow_run(
                        session_before_interrupt.host_daemon_id(),
                        session_id,
                        &workflow_run_id,
                    )?)
                    .ok_or_else(|| DaemonError::WorkflowRunNotFound {
                        session_id: session_id.into(),
                        workflow_run_id: workflow_run_id.clone(),
                    })?;
                owned.ensure_workflow_run_interrupt_allowed(
                    &session_before_interrupt,
                    &current_run,
                    pause,
                    stop_user,
                )?;
                // A previous stop may have committed before live cleanup failed.
                // Skip the durable append but finish cancellation and queue advancement.
                if current_run.status() == expected_status {
                    return Ok((current_run, Vec::new()));
                }
                // Prompt records of every agent holding this run's queued prompts commit in
                // the interrupt's SQLite transaction; the live prompt owner is untouched
                // until that write succeeds, so a rejected write needs no owner restore.
                let affected_prompt_agent_ids = session_before_interrupt
                    .prompt_states()
                    .iter()
                    .filter(|(_, state)| {
                        state.queued_prompts().iter().any(|prompt| {
                            prompt.workflow_run_id() == Some(workflow_run_id.as_str())
                        })
                    })
                    .map(|(agent_id, _)| agent_id.clone())
                    .collect::<Vec<_>>();
                unsent_prompts = session_before_interrupt
                    .prompt_states()
                    .values()
                    .flat_map(|state| state.queued_prompts().iter())
                    .filter(|prompt| prompt.workflow_run_id() == Some(workflow_run_id.as_str()))
                    .cloned()
                    .collect();
                let workflow_run = if pause {
                    sessions.pause_workflow_run(session_id, workflow_run_ref)
                } else {
                    sessions.cancel_workflow_run(session_id, workflow_run_ref)
                };
                let workflow_run = match workflow_run {
                    Ok(workflow_run) => workflow_run,
                    Err(error) => {
                        sessions.restore_session(session_before_interrupt);
                        return Err(error);
                    }
                };
                let durable_session = sessions.get_session(session_id)?;
                if let Err(error) = durable_state_store.persist_workflow_prompt_transitions(
                    &owned.prompt_state_owner,
                    &durable_session,
                    &affected_prompt_agent_ids,
                    if pause {
                        "workflow_run_paused"
                    } else {
                        "workflow_run_cancelled"
                    },
                ) {
                    // Restore before releasing the write guard, so unrelated session mutations
                    // cannot be overwritten by a stale pre-interrupt value.
                    sessions.restore_session(session_before_interrupt);
                    return Err(error);
                }
                let archived_runs = sessions.archive_terminal_workflow_runs(session_id)?;
                Ok((workflow_run, archived_runs))
            })?;
        let committed_session = owned.session_store.get_session(session_id)?;
        let removed = owned
            .prompt_state_owner
            .remove_queued_prompts_by_workflow_run(&committed_session, &workflow_run_id);
        let mut removed_prompt_agent_ids = removed
            .iter()
            .map(|prompt| prompt.target_agent_id().to_string())
            .collect::<Vec<_>>();
        removed_prompt_agent_ids.sort();
        removed_prompt_agent_ids.dedup();
        for prompt in removed {
            if !unsent_prompts
                .iter()
                .any(|unsent| unsent.id() == prompt.id())
            {
                unsent_prompts.push(prompt);
            }
        }
        if !pause {
            owned.release_unsent_agent_events(session_id, &unsent_prompts);
        }
        // If interrupting this workflow run drained the last queued prompt of an idle Starting
        // workflow provider run (for instance one waiting on a locked Vault), retire it now so a
        // later unlock does not spawn a provider for a cancelled or paused run.
        let mut drained_agent_ids: Vec<String> = unsent_prompts
            .iter()
            .map(|prompt| prompt.target_agent_id().to_string())
            .chain(
                workflow_run
                    .node_runs()
                    .iter()
                    .map(|node| node.agent_id().to_string()),
            )
            .collect();
        drained_agent_ids.sort();
        drained_agent_ids.dedup();
        if !drained_agent_ids.is_empty() {
            let current_session = owned.session_store.get_session(session_id)?;
            for agent_id in drained_agent_ids {
                if owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&current_session, &agent_id)
                    .is_some()
                    || owned
                        .prompt_state_owner
                        .peek_next_queued_prompt(&current_session, &agent_id)
                        .is_some()
                {
                    continue;
                }
                if let Some(starting_run) = owned
                    .provider_store
                    .get_run_for_agent(session_id, &agent_id)
                    .filter(|run| {
                        run.state() == crate::provider::ProviderRunState::Starting
                            && run.workflow_tools_enabled()
                    })
                {
                    if let Ok(outcome) = owned
                        .provider_store
                        .terminate_run_provider_only(session_id, starting_run.id())
                    {
                        let ended = outcome.into_run();
                        let _ =
                            owned.clear_active_provider_run_session_pointer(session_id, ended.id());
                        owned.provider_run_projection.update(ended);
                    }
                }
            }
        }
        if !archived_runs.is_empty() {
            let recipient_attachment_ids = owned
                .attachment_store
                .list_session_attachment_ids(session_id);
            for archived_run in archived_runs {
                owned.terminal_stream.record_workflow_run_update(
                    session_id,
                    recipient_attachment_ids.clone(),
                    archived_run,
                );
            }
        }
        activity_mutation.record();
        for agent_id in &removed_prompt_agent_ids {
            owned.mirror_prompt_owner_agent_state(session_id, agent_id)?;
        }
        let workflow_claim_owner_prefix = format!("{workflow_run_id}:");
        let _ = owned.prompt_workspace_claims.remove_matching(|claim| {
            claim.session_id == session_id
                && claim
                    .attachment_id
                    .as_deref()
                    .is_some_and(|owner| owner.starts_with(&workflow_claim_owner_prefix))
                && claim.operation == "workflow_node_dispatch"
        });
        let session = owned.session_store.get_session(session_id)?;
        let active_agents = owned
            .agent_store
            .get_session_agents(session_id)
            .into_iter()
            .filter_map(|agent| {
                owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent.id())
                    .filter(|prompt| prompt.workflow_run_id() == Some(workflow_run_id.as_str()))
                    .map(|prompt| {
                        (
                            agent.id().to_string(),
                            prompt.source_attachment_id().to_string(),
                            prompt.id().to_string(),
                        )
                    })
            })
            .collect::<Vec<_>>();
        for (agent_id, attachment_id, prompt_id) in active_agents {
            let cancellation = match self
                .cancel_agent_prompt_if_matches_with_external_authority(
                    session_id,
                    &agent_id,
                    &attachment_id,
                    Some(&prompt_id),
                    // The interrupt and queued-prompt removal already committed atomically.
                    // Cancellation is required kernel settlement of that transition.
                    None,
                )
                .await
            {
                Ok(cancellation) => cancellation,
                Err(DaemonError::NoActivePrompt { .. }) => continue,
                // A kernel restart left the prompt without a provider run. The interrupt has
                // already ended the run, so the prompt only needs settling here.
                Err(DaemonError::NoActiveProviderRun { .. }) => {
                    self.settle_prompt_without_provider_run(session_id, &agent_id, &prompt_id)
                        .await?;
                    continue;
                }
                Err(error) => return Err(error),
            };
            if let Some(dispatch) = cancellation.dispatch {
                self.spawn_prompt_abort(dispatch, self.provider_runtime_lanes.clone());
            }
        }
        // The run's prompts are cancelled. Its tasks' owned work, other workflow runs
        // among it, takes every run lane in the Room again.
        drop(provider_run_permits);
        if !pause {
            owned.archive_and_publish_terminal_workflow_runs(session_id)?;
            self.cancel_workflow_agent_tasks(session_id, &workflow_run_id)
                .await?;
        }
        // Capture cancellation against the interrupted turn's provider before
        // promotion can prepare a replacement provider for the shared agent.
        // A cancelling prompt keeps its successor queued until abort settlement.
        let mut workflow_dispatches = owned.workflow_maybe_start_next_queued_prompt(session_id);
        workflow_dispatches.extend(owned.workflow_retry_blocked_claims());
        if !removed_prompt_agent_ids.is_empty() {
            let current_session = owned.session_store.get_session(session_id)?;
            for agent_id in removed_prompt_agent_ids {
                if owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&current_session, &agent_id)
                    .is_none()
                    && owned
                        .prompt_state_owner
                        .peek_next_queued_prompt(&current_session, &agent_id)
                        .is_some()
                {
                    workflow_dispatches
                        .project_queue_promotions
                        .push((session_id.to_string(), agent_id));
                }
            }
        }
        self.spawn_workflow_prompt_dispatches(workflow_dispatches);
        Ok((workflow_run, owned.session_snapshot(session_id)?))
    }

    pub async fn settle_prompt_without_provider_run(
        &self,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
    ) -> Result<(), DaemonError> {
        let session = self.owned.session_store.get_session(session_id)?;
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .begin_cancelling_prompt_if_matches(&session, agent_id, Some(prompt_id))
        else {
            return Ok(());
        };
        self.release_cancelled_local_prompt_after_restart(
            session_id,
            agent_id,
            &prompt,
            None,
            super::prompt_cancellation_owned_state::PromptEnding::Cancelled,
        )
        .await?;
        // Without a provider run the release has nothing to advance the queue with.
        self.recover_queue_head_after_restart(session_id, agent_id)
    }

    pub async fn execute_workflow_resume_run_request(
        &self,
        request: crate::local::ResumeWorkflowRunRequest,
    ) -> (
        Result<LocalDaemonResponse, DaemonError>,
        Option<crate::session::RuntimeSession>,
    ) {
        let owned = &self.owned;
        let session_id = request.session_id.clone();
        let admitted = (|| -> Result<String, DaemonError> {
            let session = owned.session_store.get_session(&request.session_id)?;
            // MP-08/MP-10/MP-11: history may already be pruned from hot state.
            // Resolve the same durable archive used by reads before classifying control.
            let run = owned
                .session_store
                .read()
                .resolve_workflow_run_ref(&request.session_id, &request.workflow_run_ref)
                .ok()
                .or(owned.durable_state_store.resolve_workflow_run(
                    session.host_daemon_id(),
                    session.id(),
                    &request.workflow_run_ref,
                )?)
                .ok_or_else(|| DaemonError::WorkflowRunNotFound {
                    session_id: request.session_id.clone(),
                    workflow_run_id: request.workflow_run_ref.clone(),
                })?;
            owned.ensure_workflow_run_has_control_provenance(&session, &run)?;
            Ok(run.workflow_id().to_string())
        })();
        let workflow_id = match admitted {
            Ok(workflow_id) => workflow_id,
            Err(error) => return (Err(error), None),
        };
        if let Err(error) = owned.require_publication_activation() {
            return (Err(error), owned.session_snapshot(&session_id).ok());
        }
        if let Err(error) = self
            .wait_for_workflow_prompt_cancellation_settlement(
                &request.session_id,
                &request.workflow_run_ref,
            )
            .await
        {
            return (Err(error), owned.session_snapshot(&session_id).ok());
        }
        if let Err(error) = self.authorize_current_external_command() {
            return (Err(error), None);
        }
        if let Err(error) = owned.require_linked_workflow_owner(&session_id) {
            return (Err(error), None);
        }
        if let Err(error) = self
            .resolve_workflow_agent_selections(&session_id, &workflow_id)
            .await
        {
            return (Err(error), None);
        }
        let result = match owned.workflow_resume_run(&request.session_id, &request.workflow_run_ref)
        {
            Ok((workflow_run, dispatches)) => {
                self.spawn_workflow_prompt_dispatches(dispatches);
                owned.workflow_session(&request.session_id).map(|session| {
                    LocalDaemonResponse::WorkflowRunResumed {
                        workflow_run,
                        session,
                    }
                })
            }
            Err(error) => return (Err(error), None),
        };
        let session = result.as_ref().ok().and_then(workflow_response_session);
        (result, session)
    }

    pub async fn wait_for_workflow_prompt_cancellation_settlement(
        &self,
        session_id: &str,
        workflow_run_ref: &str,
    ) -> Result<(), DaemonError> {
        let Ok(workflow_run) = self
            .owned
            .session_store
            .read()
            .resolve_workflow_run_ref(session_id, workflow_run_ref)
        else {
            // An archived terminal run already finished prompt settlement before leaving hot state.
            return Ok(());
        };
        if workflow_run.status() != crate::session::WorkflowRunStatus::Paused {
            return Ok(());
        }
        let workflow_run_id = workflow_run.id().to_string();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(25);
        loop {
            self.authorize_current_external_command()?;
            self.reap_structured_prompt_jobs_and_dispatch();
            let session = self.owned.session_store.get_session(session_id)?;
            // Paused is published before cancellation admission. Its preceding
            // prompt must settle even if it has not entered Cancelling yet.
            let settling = self
                .owned
                .agent_store
                .get_session_agents(session_id)
                .into_iter()
                .any(|agent| {
                    let prompts = &self.owned.prompt_state_owner;
                    prompts
                        .active_prompt_for_agent(&session, agent.id())
                        .is_some_and(|prompt| {
                            prompt.workflow_run_id() == Some(workflow_run_id.as_str())
                        })
                        // The turn leaves its agent before its end stops the step: resumed in
                        // between, the run would be stopped by the turn it was paused with.
                        || (workflow_run
                            .node_runs()
                            .iter()
                            .any(|node_run| node_run.agent_id() == agent.id())
                            && prompts.holds_ended_turn(session_id, agent.id()))
                });
            if !settling {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(DaemonError::LocalTransport {
                    operation: "resume workflow run",
                    message: format!(
                        "workflow run `{workflow_run_id}` is still settling its paused provider turn"
                    ),
                });
            }
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }
}
