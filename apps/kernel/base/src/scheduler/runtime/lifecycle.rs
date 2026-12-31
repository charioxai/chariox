// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

fn persist_workflow_session_state(
    app: &DaemonApp,
    session_id: &str,
    reason: &'static str,
) -> Result<(), DaemonError> {
    let durable_state = app.durable_state_store();
    durable_state.with_workflow_runtime_transition_lock(|| {
        let session =
            crate::app::KernelSessionReadService::new(app).session_snapshot(session_id)?;
        durable_state.persist_workflow_runtime_transition(&session, reason)?;
        let archived = app
            .sessions_mut()
            .archive_terminal_workflow_runs(session_id)?;
        if !archived.is_empty() {
            // Terminal runs leave the hot snapshot after this point, so push
            // one authoritative update per run before the projection change
            // wakes subscribers; otherwise diffing never observes the
            // terminal status.
            let recipient_attachment_ids =
                app.attachments().list_session_attachment_ids(session_id);
            for workflow_run in archived {
                app.terminal().record_workflow_run_update(
                    session_id,
                    recipient_attachment_ids.clone(),
                    workflow_run,
                );
            }
        }
        if let Ok(hot_session) = app.sessions().get_session(session_id) {
            app.update_session_projection(hot_session);
        }
        Ok(())
    })
}

pub fn on_workflow_prompt_started(
    app: &mut DaemonApp,
    session_id: &str,
    prompt: &PromptQueueItem,
) -> Result<(), DaemonError> {
    let (Some(workflow_run_id), Some(workflow_node_run_id)) =
        (prompt.workflow_run_id(), prompt.workflow_node_run_id())
    else {
        return Ok(());
    };
    let workflow_run = app.sessions_mut().start_workflow_node_run(
        session_id,
        workflow_run_id,
        workflow_node_run_id,
    )?;
    app.record_internal_notice(
        session_id,
        app.sessions()
            .get_session(session_id)?
            .active_provider_run_id(),
        app.attachments().list_session_attachment_ids(session_id),
        format!(
            "Workflow run `{}` started on agent `{}`.",
            workflow_run.id(),
            prompt.target_agent_id()
        ),
    );
    persist_workflow_session_state(app, session_id, "workflow_prompt_started")?;
    Ok(())
}

pub fn on_workflow_prompt_completed(
    app: &mut DaemonApp,
    session_id: &str,
    prompt: &PromptQueueItem,
    provider_run_id: Option<&str>,
) -> Result<(), DaemonError> {
    if crate::app::workflow_runtime::workflow_prompt_run_is_archived_terminal(
        app, session_id, prompt,
    )? {
        if release_settled_workflow_claims(app, session_id, prompt, provider_run_id) {
            let _ = retry_blocked_workflow_claims(app);
        }
        return Ok(());
    }
    let (Some(workflow_run_id), Some(workflow_node_run_id)) =
        (prompt.workflow_run_id(), prompt.workflow_node_run_id())
    else {
        return Ok(());
    };
    if let Some(task) = crate::app::workflow_output_follow_up::supervised_task(
        &app.durable_state_store(),
        session_id,
        prompt,
    )? {
        if provider_run_id
            .and_then(|run| provider_run_terminal_diagnostic(app, run))
            .is_none()
        {
            if let Some(run) = provider_run_id {
                app.durable_state_store().agent_lifecycle(
                    crate::durable_state::agent_lifecycle::Operation::Settle {
                        room: session_id.into(),
                        agent: prompt.target_agent_id().into(),
                        prompt: prompt.id().into(),
                        run: run.into(),
                        has_answer: false,
                        cancelled: false,
                        now: crate::session::unix_epoch_ms(),
                    },
                )?;
            } else if task.state == crate::durable_state::agent_lifecycle::ExecutionState::Working {
                return Err(DaemonError::LocalTransport {
                    operation: "settle supervised workflow turn",
                    message: "provider run identity is required to settle a waiting task".into(),
                });
            }
            persist_workflow_session_state(app, session_id, "workflow_task_waiting")?;
            // The ended turn held the node's worktree claim. A task that waits
            // for its owner or a wake holds nothing; its next turn claims again.
            if release_settled_workflow_claims(app, session_id, prompt, provider_run_id) {
                let _ = retry_blocked_workflow_claims(app);
            }
            return Ok(());
        }
    }
    let completion_snapshot = build_workflow_completion_snapshot(
        app,
        session_id,
        workflow_run_id,
        workflow_node_run_id,
        provider_run_id,
    );
    let has_valid_pending_final_output = workflow_node_run_has_valid_pending_final_output(
        app,
        session_id,
        workflow_run_id,
        workflow_node_run_id,
    );
    if completion_snapshot.is_none() && !has_valid_pending_final_output {
        if let Some(provider_diagnostic) =
            provider_run_id.and_then(|run_id| provider_run_terminal_diagnostic(app, run_id))
        {
            let ran_on = workflow_node_ran_on(app, provider_run_id);
            app.sessions_mut().fail_workflow_node_run(
                session_id,
                workflow_run_id,
                workflow_node_run_id,
                ran_on,
            )?;
            record_and_route_workflow_failure(
                app,
                session_id,
                workflow_run_id,
                &WorkflowFailureEvent::new(
                    WorkflowFailureKind::ProviderFailure,
                    workflow_node_run_id,
                    Vec::new(),
                    provider_diagnostic.clone(),
                ),
            );
            app.record_error_notice(
                session_id,
                provider_run_id,
                app.attachments().list_session_attachment_ids(session_id),
                format!("Workflow failed after a turn error: {provider_diagnostic}"),
            );
            if release_settled_workflow_claims(app, session_id, prompt, provider_run_id) {
                let _ = retry_blocked_workflow_claims(app);
            }
            maybe_start_next_queued_workflow_prompt(app, session_id);
            persist_workflow_session_state(app, session_id, "workflow_prompt_completed")?;
            return Ok(());
        }
    }
    let max_turns = workflow_max_turns(app, session_id);
    let ran_on = workflow_node_ran_on(app, provider_run_id);
    let completion_result = {
        app.sessions_mut()
            .complete_workflow_node_run_after_provider_turn(
                session_id,
                workflow_run_id,
                workflow_node_run_id,
                completion_snapshot.clone(),
                max_turns,
                ran_on,
            )
    };
    let WorkflowCompletionUpdate {
        workflow_run,
        dispatches,
        validation_warnings,
        handoff_validation_failure,
        missing_output_failure,
        run_output_validation_failure,
    } = completion_result?;
    if !validation_warnings.is_empty() {
        for warning in &validation_warnings {
            let failure = WorkflowFailureEvent::new(
                crate::session::classify_workflow_failure_kind(
                    &completion_snapshot,
                    &warning.message,
                ),
                workflow_node_run_id,
                vec![warning.edge_id.clone()],
                warning.message.clone(),
            );
            record_and_route_workflow_failure(app, session_id, workflow_run_id, &failure);
            app.record_internal_notice(
                session_id,
                None,
                app.attachments().list_session_attachment_ids(session_id),
                format!(
                    "Workflow handoff validation warning on edge `{}`: {}",
                    warning.edge_id, warning.message
                ),
            );
        }
    }
    if workflow_run.status() == WorkflowRunStatus::Stopped
        && workflow_run.final_output().is_none()
        && workflow_run
            .failure_events()
            .iter()
            .all(|event| event.kind() != WorkflowFailureKind::NodeTurnBudgetExhausted)
    {
        record_and_route_workflow_failure(
            app,
            session_id,
            workflow_run_id,
            &WorkflowFailureEvent::new(
                WorkflowFailureKind::NodeTurnBudgetExhausted,
                workflow_node_run_id,
                Vec::new(),
                "workflow run stopped after a node exhausted its turn budget",
            ),
        );
    }
    if let Some(failure) = handoff_validation_failure.as_ref() {
        record_and_route_workflow_failure(
            app,
            session_id,
            workflow_run_id,
            &WorkflowFailureEvent::new(
                WorkflowFailureKind::OutputValidationFailed,
                workflow_node_run_id,
                vec![failure.edge_id.clone()],
                failure.message.clone(),
            ),
        );
        app.record_error_notice(
            session_id,
            provider_run_id,
            app.attachments().list_session_attachment_ids(session_id),
            format!(
                "The workflow stopped: a step's result could not be passed on: {}",
                failure.message
            ),
        );
    }
    if let Some(failure) = run_output_validation_failure.as_ref() {
        record_and_route_workflow_failure(
            app,
            session_id,
            workflow_run_id,
            &WorkflowFailureEvent::new(
                WorkflowFailureKind::WorkflowRunOutputValidationFailed,
                workflow_node_run_id,
                Vec::new(),
                failure.message.clone(),
            ),
        );
        app.record_error_notice(
            session_id,
            provider_run_id,
            app.attachments().list_session_attachment_ids(session_id),
            format!(
                "The workflow stopped: the final result was not usable: {}",
                failure.message
            ),
        );
    }
    if let Some(failure) = missing_output_failure.as_ref() {
        record_and_route_workflow_failure(
            app,
            session_id,
            workflow_run_id,
            &WorkflowFailureEvent::new(
                WorkflowFailureKind::MissingStructuredOutput,
                workflow_node_run_id,
                Vec::new(),
                failure.message.clone(),
            ),
        );
        app.record_error_notice(
            session_id,
            provider_run_id,
            app.attachments().list_session_attachment_ids(session_id),
            "The workflow stopped: a step gave no usable result.",
        );
    }
    if validation_warnings.is_empty()
        && handoff_validation_failure.is_none()
        && missing_output_failure.is_none()
        && run_output_validation_failure.is_none()
    {
        let updated = app.sessions_mut().mark_workflow_turn_validated_completed(
            session_id,
            workflow_run_id,
            workflow_node_run_id,
        )?;
        if updated
            .node_runs()
            .iter()
            .find(|node_run| node_run.id() == workflow_node_run_id)
            .and_then(|node_run| node_run.turn_envelope())
            .is_some_and(|envelope| {
                envelope.state() == crate::session::WorkflowTurnRuntimeState::ValidatedCompleted
            })
        {
            clear_workflow_control_mailbox(
                app,
                session_id,
                workflow_run_id,
                workflow_node_run_id,
                &updated,
            );
        }
    }
    let released_claim = release_settled_workflow_claims(app, session_id, prompt, provider_run_id);
    schedule_workflow_dispatches(app, session_id, workflow_run.id(), &dispatches);
    let workflow_run = current_workflow_run_for_notice(app, session_id, workflow_run);
    if released_claim {
        let _ = retry_blocked_workflow_claims(app);
    }
    let state_suffix = workflow_run.status_notice_suffix();
    let run_notice_kind = if workflow_run.status() == WorkflowRunStatus::Failed {
        crate::history::RuntimeNoticeKind::Error
    } else {
        crate::history::RuntimeNoticeKind::Internal
    };
    app.record_notice_with_kind(
        session_id,
        None,
        app.attachments().list_session_attachment_ids(session_id),
        run_notice_kind,
        format!("Workflow run `{}` {state_suffix}.", workflow_run.id()),
    );
    if matches!(
        workflow_run.status(),
        WorkflowRunStatus::Completed | WorkflowRunStatus::Failed | WorkflowRunStatus::Stopped
    ) {
        maybe_start_next_queued_workflow_prompt(app, session_id);
    }
    persist_workflow_session_state(app, session_id, "workflow_prompt_completed")?;
    Ok(())
}

pub fn current_workflow_run_for_notice(
    app: &DaemonApp,
    session_id: &str,
    workflow_run: WorkflowRun,
) -> WorkflowRun {
    app.sessions()
        .resolve_workflow_run_ref(session_id, workflow_run.id())
        .unwrap_or(workflow_run)
}

/// Ends the turn of a step whose work is done: its run was completed, or completes now from the
/// final answer the kernel accepted. Returns whether it was, so the caller fails or stops only
/// unfinished work.
pub fn finish_answered_workflow_step(
    app: &mut DaemonApp,
    session_id: &str,
    prompt: &PromptQueueItem,
    provider_run_id: Option<&str>,
) -> Result<bool, DaemonError> {
    let Some(workflow_run_id) = prompt.workflow_run_id() else {
        return Ok(false);
    };
    let Ok(workflow_run) = app
        .sessions()
        .resolve_workflow_run_ref(session_id, workflow_run_id)
    else {
        return Ok(false);
    };
    if workflow_run.status() != WorkflowRunStatus::Completed
        && app
            .sessions_mut()
            .complete_workflow_run_from_accepted_answer(session_id, workflow_run_id)?
            .is_none()
    {
        return Ok(false);
    }
    if release_settled_workflow_claims(app, session_id, prompt, provider_run_id) {
        let _ = retry_blocked_workflow_claims(app);
    }
    maybe_start_next_queued_workflow_prompt(app, session_id);
    persist_workflow_session_state(app, session_id, "workflow_prompt_completed")?;
    Ok(true)
}

pub fn on_workflow_provider_failure(
    app: &mut DaemonApp,
    session_id: &str,
    prompt: &PromptQueueItem,
    provider_run_id: Option<&str>,
    message: &str,
) -> Result<(), DaemonError> {
    let (Some(workflow_run_id), Some(workflow_node_run_id)) =
        (prompt.workflow_run_id(), prompt.workflow_node_run_id())
    else {
        return Ok(());
    };
    if finish_answered_workflow_step(app, session_id, prompt, provider_run_id)? {
        return Ok(());
    }
    record_and_route_workflow_failure(
        app,
        session_id,
        workflow_run_id,
        &WorkflowFailureEvent::new(
            WorkflowFailureKind::ProviderFailure,
            workflow_node_run_id,
            Vec::new(),
            message,
        ),
    );
    let ran_on = workflow_node_ran_on(app, provider_run_id);
    app.sessions_mut().fail_workflow_node_run(
        session_id,
        workflow_run_id,
        workflow_node_run_id,
        ran_on,
    )?;
    app.record_error_notice(
        session_id,
        provider_run_id,
        app.attachments().list_session_attachment_ids(session_id),
        format!("Workflow failed after a turn error: {message}"),
    );
    maybe_start_next_queued_workflow_prompt(app, session_id);
    persist_workflow_session_state(app, session_id, "workflow_provider_failed")?;
    Ok(())
}

pub fn on_workflow_prompt_cancelled(
    app: &mut DaemonApp,
    session_id: &str,
    prompt: &PromptQueueItem,
) -> Result<(), DaemonError> {
    let (Some(workflow_run_id), Some(workflow_node_run_id)) =
        (prompt.workflow_run_id(), prompt.workflow_node_run_id())
    else {
        return Ok(());
    };
    if finish_answered_workflow_step(app, session_id, prompt, None)? {
        return Ok(());
    }
    let already_interrupted = app
        .sessions()
        .resolve_workflow_run_ref(session_id, workflow_run_id)
        .is_ok_and(|run| {
            matches!(
                run.status(),
                crate::session::WorkflowRunStatus::Paused
                    | crate::session::WorkflowRunStatus::Stopped
            )
        });
    if already_interrupted {
        if release_settled_workflow_claims(app, session_id, prompt, None) {
            let _ = retry_blocked_workflow_claims(app);
        }
        persist_workflow_session_state(
            app,
            session_id,
            "workflow_prompt_interruption_acknowledged",
        )?;
        return Ok(());
    }
    let workflow_run = app.sessions_mut().stop_workflow_node_run(
        session_id,
        workflow_run_id,
        workflow_node_run_id,
    )?;
    record_and_route_workflow_failure(
        app,
        session_id,
        workflow_run_id,
        &WorkflowFailureEvent::new(
            WorkflowFailureKind::RunStopped,
            workflow_node_run_id,
            Vec::new(),
            "workflow node run was stopped before validated completion",
        ),
    );
    app.record_internal_notice(
        session_id,
        None,
        app.attachments().list_session_attachment_ids(session_id),
        format!("Workflow run `{}` was stopped.", workflow_run.id()),
    );
    if release_settled_workflow_claims(app, session_id, prompt, None) {
        let _ = retry_blocked_workflow_claims(app);
    }
    maybe_start_next_queued_workflow_prompt(app, session_id);
    persist_workflow_session_state(app, session_id, "workflow_prompt_cancelled")?;
    Ok(())
}

fn release_settled_workflow_claims(
    app: &mut DaemonApp,
    session_id: &str,
    prompt: &PromptQueueItem,
    provider_run_id: Option<&str>,
) -> bool {
    let Some(workflow_run_id) = prompt.workflow_run_id() else {
        return false;
    };
    let Some(workflow_node_run_id) = prompt.workflow_node_run_id() else {
        return false;
    };
    let claim_provider_run_id = provider_run_id.map(str::to_string).or_else(|| {
        app.providers()
            .get_run_for_agent(session_id, prompt.target_agent_id())
            .map(|run| run.id().to_string())
    });
    let released_prompt_claim = claim_provider_run_id
        .as_deref()
        .map(|provider_run_id| app.release_prompt_workspace_claim(provider_run_id))
        .unwrap_or(false);
    let released_workflow_claim = app.release_workflow_node_workspace_claim(
        session_id,
        workflow_run_id,
        workflow_node_run_id,
    );
    released_prompt_claim || released_workflow_claim
}

fn workflow_node_run_has_valid_pending_final_output(
    app: &DaemonApp,
    session_id: &str,
    workflow_run_id: &str,
    workflow_node_run_id: &str,
) -> bool {
    app.sessions()
        .get_session(session_id)
        .ok()
        .and_then(|session| {
            session
                .workflow_run(workflow_run_id)
                .and_then(|workflow_run| {
                    workflow_run
                        .node_runs()
                        .iter()
                        .find(|node_run| node_run.id() == workflow_node_run_id)
                })
                .map(|node_run| node_run.has_valid_pending_final_output())
        })
        .unwrap_or(false)
}

fn maybe_start_next_queued_workflow_prompt(app: &mut DaemonApp, session_id: &str) {
    match app.start_next_queued_workflow_prompt(session_id) {
        Ok(Some(crate::app::workflow_runtime::WorkflowLaunchOutcome::Started {
            workflow_run,
            workflow,
            endpoint,
        })) => {
            app.record_internal_notice(
                session_id,
                None,
                app.attachments().list_session_attachment_ids(session_id),
                format!(
                    "Started queued workflow run `{}` for workflow `{}` endpoint `{}`.",
                    workflow_run.id(),
                    workflow.id(),
                    endpoint.id()
                ),
            );
        }
        Ok(Some(
            crate::app::workflow_runtime::WorkflowLaunchOutcome::Entry { .. }
            | crate::app::workflow_runtime::WorkflowLaunchOutcome::Enqueued { .. },
        )) => {}
        Ok(None) => {}
        Err(error) => {
            app.record_error_notice(
                session_id,
                None,
                app.attachments().list_session_attachment_ids(session_id),
                format!("Could not start a waiting workflow message: {error}"),
            );
        }
    }
}
