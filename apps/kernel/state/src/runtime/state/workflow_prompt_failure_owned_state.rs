// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Workflow prompt cancellation and provider-failure transitions.

use super::*;

pub(super) struct WorkflowPromptFailureRollback {
    workflow_run: crate::session::WorkflowRun,
    runtime_instance: Option<crate::session::WorkflowEndpointRuntimeInstance>,
}

/// The step's end is already decided: its run was paused or has ended, or the step completed.
/// Whatever ends its turn afterwards changes nothing of it.
fn workflow_step_is_settled(
    workflow_run: &crate::session::WorkflowRun,
    workflow_node_run_id: &str,
) -> bool {
    workflow_run.status() == crate::session::WorkflowRunStatus::Paused
        || workflow_run.status().is_terminal()
        || workflow_run.node_runs().iter().any(|node_run| {
            node_run.id() == workflow_node_run_id
                && node_run.status() == crate::session::WorkflowNodeRunStatus::Completed
        })
}

impl KernelRuntimeOwnedState {
    pub(super) fn workflow_run_before_prompt_failure(
        &self,
        session_id: &str,
        workflow_run_id: &str,
    ) -> Result<WorkflowPromptFailureRollback, DaemonError> {
        let session = self.session_store.get_session(session_id)?;
        let workflow_run = session
            .workflow_run(workflow_run_id)
            .cloned()
            .ok_or_else(|| DaemonError::WorkflowRunNotFound {
                session_id: session_id.to_string(),
                workflow_run_id: workflow_run_id.to_string(),
            })?;
        let runtime_instance = workflow_run
            .runtime_instance_id()
            .and_then(|instance_id| session.workflow_runtime_instance(instance_id))
            .cloned();
        Ok(WorkflowPromptFailureRollback {
            workflow_run,
            runtime_instance,
        })
    }

    pub(super) fn restore_workflow_run_after_prompt_failure(
        &self,
        session_id: &str,
        rollback: WorkflowPromptFailureRollback,
    ) {
        let restore: Result<(), DaemonError> = (|| {
            let mut session_store = self.session_store.write();
            let session = session_store.get_session(session_id)?;
            let mut workflow_runs = session.workflow_runs().to_vec();
            if let Some(current) = workflow_runs
                .iter_mut()
                .find(|current| current.id() == rollback.workflow_run.id())
            {
                *current = rollback.workflow_run;
            } else {
                workflow_runs.push(rollback.workflow_run);
            }
            session_store.restore_active_workflow_runs(session_id, workflow_runs)?;
            if let Some(runtime_instance) = rollback.runtime_instance {
                let _ = session_store
                    .remove_workflow_runtime_instance(session_id, runtime_instance.id())?;
                session_store.register_workflow_runtime_instance(session_id, runtime_instance)?;
            }
            Ok(())
        })();
        if let Err(error) = restore {
            crate::logging::error_with_fields(
                "daemon.workflow",
                "failed to restore workflow prompt failure after durable append failure",
                serde_json::json!({
                    "session_id": session_id,
                    "error": error.to_string(),
                }),
            );
        }
    }

    pub fn workflow_cancel_prompt(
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
        let (workflow_run_before, workflow_run, answered) = {
            let mut session_store = self.session_store.write();
            let session = session_store.get_session(session_id)?;
            let (active, queued) = self
                .prompt_state_owner
                .state_parts(&session, prompt.target_agent_id());
            let prompts = active.into_iter().chain(queued).collect::<Vec<_>>();
            // MP-08/MP-10/MP-11: Check the invocation and mutate its workflow
            // under one session boundary, including the resume/admission gap.
            if prompts.iter().any(|current| {
                current.id() != prompt.id()
                    && current.workflow_run_id() == Some(workflow_run_id)
                    && current.workflow_node_run_id() == Some(workflow_node_run_id)
            }) {
                return Ok(());
            }
            let run = session_store.resolve_workflow_run_ref(session_id, workflow_run_id)?;
            if workflow_step_is_settled(&run, workflow_node_run_id) {
                let terminal = run.status().is_terminal();
                self.release_workflow_node_workspace_claim(
                    session_id,
                    workflow_run_id,
                    workflow_node_run_id,
                );
                drop(session_store);
                drop(activity_mutation);
                let archived = if terminal {
                    self.archive_and_publish_terminal_workflow_runs(session_id)?
                } else {
                    Vec::new()
                };
                if archived.is_empty() {
                    let _ = self.session_snapshot(session_id)?;
                }
                return Ok(());
            }
            // The turn is still its agent's, or its ended record (held until this step's end and
            // its settlement are written) names it.
            if !prompts.iter().any(|current| current.id() == prompt.id())
                && self
                    .prompt_state_owner
                    .held_ended_turn(session_id, prompt.target_agent_id())
                    .is_none_or(|ended_turn| ended_turn.prompt.id() != prompt.id())
            {
                return Ok(());
            }
            let workflow_run = run.clone();
            let runtime_instance = workflow_run
                .runtime_instance_id()
                .and_then(|instance_id| session.workflow_runtime_instance(instance_id))
                .cloned();
            let rollback = WorkflowPromptFailureRollback {
                workflow_run,
                runtime_instance,
            };
            let completed = session_store
                .complete_workflow_run_from_accepted_answer(session_id, workflow_run_id);
            let answered = matches!(completed, Ok(Some(_)));
            let ended = completed.and_then(|completed| match completed {
                Some(completed) => Ok(completed),
                None => session_store.stop_workflow_node_run(
                    session_id,
                    workflow_run_id,
                    workflow_node_run_id,
                ),
            });
            (rollback, ended, answered)
        };
        let workflow_run = match workflow_run {
            Ok(workflow_run) => workflow_run,
            Err(error) => {
                self.restore_workflow_run_after_prompt_failure(session_id, workflow_run_before);
                return Err(error);
            }
        };
        if !answered {
            self.workflow_record_failure(
                session_id,
                workflow_run_id,
                &crate::session::WorkflowFailureEvent::new(
                    crate::session::WorkflowFailureKind::RunStopped,
                    workflow_node_run_id,
                    Vec::new(),
                    "workflow node run was stopped before validated completion",
                ),
            );
        }
        self.persist_workflow_runtime_session_with_activity_mutation_and_rollback(
            session_id,
            if answered {
                "workflow_prompt_completed"
            } else {
                "workflow_prompt_cancelled"
            },
            activity_mutation,
            || {
                self.restore_workflow_run_after_prompt_failure(session_id, workflow_run_before);
            },
        )?;
        let _ = self.release_workflow_node_workspace_claim(
            session_id,
            workflow_run_id,
            workflow_node_run_id,
        );
        self.record_internal_notice(
            session_id,
            None,
            self.attachment_store
                .list_session_attachment_ids(session_id),
            format!(
                "Workflow run `{}` {}.",
                workflow_run.id(),
                if answered { "completed" } else { "was stopped" }
            ),
        );
        self.workflow_maybe_start_next_queued_prompt(session_id);
        Ok(())
    }

    pub fn workflow_fail_provider_prompt(
        &self,
        session_id: &str,
        prompt: &crate::session::PromptQueueItem,
        provider_run_id: Option<&str>,
        message: &str,
    ) -> Result<WorkflowPromptDispatches, DaemonError> {
        if prompt.workflow_run_id().is_none() || prompt.workflow_node_run_id().is_none() {
            return Ok(WorkflowPromptDispatches::default());
        }
        self.workflow_fail_prompt_transition(
            session_id,
            prompt,
            provider_run_id,
            crate::session::WorkflowFailureKind::ProviderFailure,
            message,
        )?;
        let dispatches = self.workflow_maybe_start_next_queued_prompt(session_id);
        Ok(dispatches)
    }

    /// Ends a run's step because its agent cannot go on without someone: the run fails with
    /// the agent's reason and the workflow's queue moves on. A step whose run already ended
    /// changes nothing.
    pub fn workflow_fail_prompt_needing_help(
        &self,
        session_id: &str,
        prompt: &crate::session::PromptQueueItem,
        reason: &str,
    ) -> Result<WorkflowPromptDispatches, DaemonError> {
        if prompt.workflow_run_id().is_none() || prompt.workflow_node_run_id().is_none() {
            return Ok(WorkflowPromptDispatches::default());
        }
        self.workflow_fail_prompt_transition(
            session_id,
            prompt,
            None,
            crate::session::WorkflowFailureKind::StepNeedsHelp,
            reason,
        )?;
        Ok(self.workflow_maybe_start_next_queued_prompt(session_id))
    }

    /// Ends a run's step because its worker refused the turn: the step fails with the refusal
    /// and the workflow's queue moves on. A failed write restores the run, so a retry fails the
    /// step again; a step whose run already ended changes nothing.
    pub fn workflow_fail_refused_prompt(
        &self,
        session_id: &str,
        prompt: &crate::session::PromptQueueItem,
        error: &str,
    ) -> Result<WorkflowPromptDispatches, DaemonError> {
        if prompt.workflow_run_id().is_none() || prompt.workflow_node_run_id().is_none() {
            return Ok(WorkflowPromptDispatches::default());
        }
        self.workflow_fail_prompt_transition(
            session_id,
            prompt,
            None,
            crate::session::WorkflowFailureKind::TransportFailure,
            error,
        )?;
        Ok(self.workflow_maybe_start_next_queued_prompt(session_id))
    }

    pub fn workflow_fail_provider_prompt_without_queue_advance(
        &self,
        session_id: &str,
        prompt: &crate::session::PromptQueueItem,
        provider_run_id: Option<&str>,
        message: &str,
    ) -> Result<bool, DaemonError> {
        if prompt.workflow_run_id().is_none() || prompt.workflow_node_run_id().is_none() {
            return Ok(false);
        }
        self.workflow_fail_prompt_transition(
            session_id,
            prompt,
            provider_run_id,
            crate::session::WorkflowFailureKind::ProviderFailure,
            message,
        )
    }

    fn workflow_fail_prompt_transition(
        &self,
        session_id: &str,
        prompt: &crate::session::PromptQueueItem,
        provider_run_id: Option<&str>,
        kind: crate::session::WorkflowFailureKind,
        message: &str,
    ) -> Result<bool, DaemonError> {
        let (Some(workflow_run_id), Some(workflow_node_run_id)) =
            (prompt.workflow_run_id(), prompt.workflow_node_run_id())
        else {
            return Ok(false);
        };
        // MP-08/MP-10: a native startup abort can report a dispatch failure
        // after the user's pause/stop committed. Acknowledge that settled
        // interrupt just as the cancellation path does; retain resumable state.
        // A completed run stays completed the same way, whatever ends the turn.
        let settled_status = self
            .session_store
            .read()
            .resolve_workflow_run_ref(session_id, workflow_run_id)
            .ok()
            .filter(|run| workflow_step_is_settled(run, workflow_node_run_id))
            .map(|run| run.status());
        if let Some(status) = settled_status {
            let released_claim = self.release_workflow_node_workspace_claim(
                session_id,
                workflow_run_id,
                workflow_node_run_id,
            );
            let archived = if status.is_terminal() {
                self.archive_and_publish_terminal_workflow_runs(session_id)?
            } else {
                Vec::new()
            };
            if archived.is_empty() {
                let _ = self.session_snapshot(session_id)?;
            }
            return Ok(released_claim);
        }
        let activity_mutation = self.begin_managed_activity_mutation();
        let workflow_run_before =
            self.workflow_run_before_prompt_failure(session_id, workflow_run_id)?;
        let completed = self
            .session_store
            .write()
            .complete_workflow_run_from_accepted_answer(session_id, workflow_run_id);
        let answered = matches!(completed, Ok(Some(_)));
        let ended = completed.and_then(|completed| match completed {
            Some(completed) => Ok(completed),
            None => {
                self.workflow_record_failure(
                    session_id,
                    workflow_run_id,
                    &crate::session::WorkflowFailureEvent::new(
                        kind,
                        workflow_node_run_id,
                        Vec::new(),
                        message,
                    ),
                );
                let ran_on = self.workflow_node_ran_on(provider_run_id);
                self.session_store.write().fail_workflow_node_run(
                    session_id,
                    workflow_run_id,
                    workflow_node_run_id,
                    ran_on,
                )
            }
        });
        if let Err(error) = ended {
            self.restore_workflow_run_after_prompt_failure(session_id, workflow_run_before);
            return Err(error);
        }
        self.persist_workflow_runtime_session_with_activity_mutation_and_rollback(
            session_id,
            if answered {
                "workflow_prompt_completed"
            } else {
                "workflow_provider_prompt_failed"
            },
            activity_mutation,
            || {
                self.restore_workflow_run_after_prompt_failure(session_id, workflow_run_before);
            },
        )?;
        let released_claim = self.release_workflow_node_workspace_claim(
            session_id,
            workflow_run_id,
            workflow_node_run_id,
        );
        // A step that needs help is told through the run's outcome, not a notice.
        if !answered && kind == crate::session::WorkflowFailureKind::ProviderFailure {
            self.record_error_notice(
                session_id,
                provider_run_id,
                self.attachment_store
                    .list_session_attachment_ids(session_id),
                format!("Workflow failed after a turn error: {message}"),
            );
        }
        Ok(released_claim)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::KernelSessionService;
    use crate::config::DaemonConfig;
    use crate::session::{CreateSessionRequest, PromptQueueItem, PromptStatus};
    use std::sync::Arc;
    use tokio::sync::Mutex;

    mod finished_step;

    struct TestWorktree(std::path::PathBuf);

    impl Drop for TestWorktree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct WorkflowFailureFixture {
        runtime: KernelRuntimeState,
        session_id: String,
        host_daemon_id: String,
        attachment_id: String,
        workflow_run_id: String,
        workflow_node_run_id: String,
        prompt: PromptQueueItem,
        claim_id: String,
        config: DaemonConfig,
        _worktree: TestWorktree,
    }

    async fn owned_runtime_state(app: &Arc<Mutex<DaemonApp>>) -> KernelRuntimeState {
        let (
            config_projection,
            session_store,
            agent_store,
            attachment_store,
            provider_store,
            provider_process_tracking,
            slice_store,
            session_projection,
            provider_run_projection,
            operational_history_store,
            durable_state_store,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        ) = {
            let app = app.lock().await;
            (
                app.config_projection_store(),
                app.session_state_store(),
                app.agents().clone(),
                app.attachments().clone(),
                app.providers().clone(),
                app.provider_process_tracking_store(),
                app.slices(),
                app.session_state_projection_store(),
                app.provider_run_projection_store(),
                app.operational_history_store(),
                app.durable_state_store(),
                app.prompt_state_owner(),
                app.active_turn_store(),
                app.prompt_activity_store(),
                app.prompt_workspace_claim_store(),
                app.structured_output_record_store(),
                app.terminal_stream_store(),
                app.workflow_design_event_store(),
                app.metaagent_event_store(),
                app.workspace_coordinator(),
            )
        };
        KernelRuntimeState::new_with_owned_state(
            Arc::clone(app),
            config_projection,
            session_store,
            agent_store,
            attachment_store,
            provider_store,
            provider_process_tracking,
            slice_store,
            session_projection,
            provider_run_projection,
            operational_history_store,
            durable_state_store,
            prompt_state_owner,
            active_turns,
            prompt_activity,
            prompt_workspace_claims,
            structured_output_records,
            terminal_stream,
            workflow_design_events,
            metaagent_events,
            workspace_coordinator,
        )
    }

    async fn running_workflow_fixture(label: &str) -> WorkflowFailureFixture {
        running_workflow_fixture_with(label, DaemonConfig::for_tests()).await
    }

    async fn running_workflow_fixture_with(
        label: &str,
        config: DaemonConfig,
    ) -> WorkflowFailureFixture {
        let worktree = TestWorktree(crate::test_support::test_workspace_root().join(format!(
            "chariox-workflow-{label}-{}-{:032x}",
            std::process::id(),
            rand::random::<u128>()
        )));
        std::fs::create_dir_all(&worktree.0).expect("workflow test worktree should exist");
        let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                format!("workspace-{label}"),
                worktree.0.to_string_lossy(),
            ))
            .expect("session should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                format!("client-{label}"),
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("test client should attach");
        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some(format!("workflow-{label}")))
            .expect("workflow should create");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent.id())
            .expect("node should create");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("endpoint should create");
        let workflow_run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some(format!("run {label}")),
            )
            .expect("workflow run should create");
        let workflow_node_run_id = workflow_run.node_runs()[0].id().to_string();
        app.sessions_mut()
            .prepare_workflow_turn(
                session.id(),
                workflow_run.id(),
                &workflow_node_run_id,
                format!("workflow-ack:{workflow_node_run_id}"),
                format!("run {label}"),
                None,
                None,
            )
            .expect("workflow turn should prepare");
        app.sessions_mut()
            .start_workflow_node_run(session.id(), workflow_run.id(), &workflow_node_run_id)
            .expect("workflow node should start");
        let prompt = PromptQueueItem::new(
            format!("prompt-{label}"),
            attachment.id(),
            agent.id(),
            format!("run {label}"),
            PromptStatus::Running,
        )
        .with_workflow_context(workflow_run.id(), &workflow_node_run_id);
        let session_id = session.id().to_string();
        let host_daemon_id = session.host_daemon_id().to_string();
        let agent_id = agent.id().to_string();
        let attachment_id = attachment.id().to_string();
        let workflow_run_id = workflow_run.id().to_string();
        let config = app.config().clone();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let claim_id = runtime.owned.workflow_dispatch_claim_id(
            &session_id,
            &workflow_run_id,
            &workflow_node_run_id,
        );
        runtime
            .owned
            .acquire_workflow_node_workspace_claim(
                &session_id,
                &claim_id,
                &agent_id,
                &workflow_run_id,
                &workflow_node_run_id,
            )
            .expect("workflow node should own its workspace claim");
        runtime
            .ensure_managed_activity_tracking(&format!("kernel-{label}"))
            .expect("managed activity tracking should activate");
        runtime
            .owned
            .session_snapshot(&session_id)
            .expect("running workflow should publish a baseline projection");
        WorkflowFailureFixture {
            runtime,
            session_id,
            host_daemon_id,
            attachment_id,
            workflow_run_id,
            workflow_node_run_id,
            prompt,
            claim_id,
            config,
            _worktree: worktree,
        }
    }

    /// The kernel exits and starts again over the same durable state.
    async fn restarted(fixture: WorkflowFailureFixture) -> WorkflowFailureFixture {
        let WorkflowFailureFixture {
            runtime,
            session_id,
            host_daemon_id,
            attachment_id,
            workflow_run_id,
            workflow_node_run_id,
            prompt,
            claim_id,
            config,
            _worktree,
        } = fixture;
        drop(runtime);
        let app = crate::test_support::bootstrap_after_test_owner_exit(config.clone()).await;
        let runtime = owned_runtime_state(&Arc::new(Mutex::new(app))).await;
        WorkflowFailureFixture {
            runtime,
            session_id,
            host_daemon_id,
            attachment_id,
            workflow_run_id,
            workflow_node_run_id,
            prompt,
            claim_id,
            config,
            _worktree,
        }
    }

    #[tokio::test]
    async fn resumed_workflow_survives_previous_cancellation_cases() {
        // MP-08/MP-10: an abort during native provider startup can surface as a
        // dispatch error after the user's workflow interrupt already committed.
        // MP-08/MP-10/MP-11: delayed settlement belongs to the cancelled invocation,
        // even when the user has resumed the same workflow node in the meantime.
        {
            eprintln!("case: resumed_workflow_survives_previous_prompt_cancellation");
            assert_resumed_workflow_survives_previous_cancellation(false).await;
        }
        {
            eprintln!("case: queued_resumed_workflow_survives_previous_prompt_cancellation");
            assert_resumed_workflow_survives_previous_cancellation(true).await;
        }
    }

    async fn assert_resumed_workflow_survives_previous_cancellation(queued: bool) {
        let fixture = running_workflow_fixture("resumed-late-cancellation").await;
        let agent_id = fixture.prompt.target_agent_id();
        {
            let mut app = fixture.runtime.app.lock().await;
            app.prompt_owner_submit_prepared_prompt(
                &fixture.session_id,
                fixture.prompt.clone(),
                false,
            )
            .expect("original invocation should be admitted");
        }
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let old_prompt = fixture
            .runtime
            .owned
            .prompt_state_owner
            .begin_cancelling_active_prompt(&session, agent_id)
            .expect("original invocation should cancel");
        fixture
            .runtime
            .owned
            .session_store
            .write()
            .pause_workflow_run(&fixture.session_id, &fixture.workflow_run_id)
            .unwrap();
        fixture
            .runtime
            .owned
            .workflow_cancel_prompt(&fixture.session_id, &old_prompt)
            .unwrap();
        fixture
            .runtime
            .owned
            .finalize_local_prompt_cancellation_with_queued_advance(
                &fixture.session_id,
                agent_id,
                old_prompt.id(),
                None,
            )
            .unwrap();
        fixture
            .runtime
            .owned
            .session_store
            .write()
            .resume_workflow_run(&fixture.session_id, &fixture.workflow_run_id)
            .unwrap();
        {
            let mut app = fixture.runtime.app.lock().await;
            if queued {
                app.prompt_owner_submit_prepared_prompt(
                    &fixture.session_id,
                    PromptQueueItem::new(
                        "ordinary",
                        &fixture.attachment_id,
                        agent_id,
                        "ordinary turn",
                        PromptStatus::Queued,
                    ),
                    false,
                )
                .unwrap();
            }
            let resumed = PromptQueueItem::new(
                "resume",
                &fixture.attachment_id,
                agent_id,
                "resumed turn",
                PromptStatus::Queued,
            )
            .with_workflow_context(&fixture.workflow_run_id, &fixture.workflow_node_run_id);
            let admitted = app
                .prompt_owner_submit_prepared_prompt(&fixture.session_id, resumed, queued)
                .unwrap();
            match admitted {
                crate::session::PromptSubmissionOutcome::Started { prompt, .. }
                | crate::session::PromptSubmissionOutcome::Queued { prompt, .. } => {
                    assert_ne!(prompt.id(), old_prompt.id());
                }
            }
        }
        fixture
            .runtime
            .owned
            .session_store
            .write()
            .start_workflow_node_run(
                &fixture.session_id,
                &fixture.workflow_run_id,
                &fixture.workflow_node_run_id,
            )
            .unwrap();
        fixture
            .runtime
            .owned
            .acquire_workflow_node_workspace_claim(
                &fixture.session_id,
                &fixture.claim_id,
                agent_id,
                &fixture.workflow_run_id,
                &fixture.workflow_node_run_id,
            )
            .unwrap();
        let events_before = committed_workflow_event_count(&fixture, "workflow_prompt_cancelled");
        fixture
            .runtime
            .owned
            .workflow_cancel_prompt(&fixture.session_id, &old_prompt)
            .unwrap();
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let run = session.workflow_run(&fixture.workflow_run_id).unwrap();
        assert_eq!(
            run.status(),
            crate::session::WorkflowRunStatus::Running,
            "settlement of the previous invocation must not stop resumed work"
        );
        assert!(run.failure_events().is_empty());
        assert!(
            fixture
                .runtime
                .owned
                .prompt_workspace_claims
                .contains(&fixture.claim_id),
            "the resumed invocation must retain its workspace claim"
        );
        assert_eq!(
            committed_workflow_event_count(&fixture, "workflow_prompt_cancelled"),
            events_before
        );
    }

    // MP-08/MP-10/MP-11: Resume commits before its replacement prompt is admitted.
    #[tokio::test]
    async fn resumed_workflow_survives_cancellation_before_prompt_readmission() {
        let fixture = running_workflow_fixture("resume-admission-gap").await;
        let agent_id = fixture.prompt.target_agent_id();
        fixture
            .runtime
            .app
            .lock()
            .await
            .prompt_owner_submit_prepared_prompt(&fixture.session_id, fixture.prompt.clone(), false)
            .unwrap();
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let old = fixture
            .runtime
            .owned
            .prompt_state_owner
            .begin_cancelling_active_prompt(&session, agent_id)
            .unwrap();
        fixture
            .runtime
            .owned
            .session_store
            .write()
            .pause_workflow_run(&fixture.session_id, &fixture.workflow_run_id)
            .unwrap();
        fixture
            .runtime
            .owned
            .workflow_cancel_prompt(&fixture.session_id, &old)
            .unwrap();
        fixture
            .runtime
            .owned
            .finalize_local_prompt_cancellation_with_queued_advance(
                &fixture.session_id,
                agent_id,
                old.id(),
                None,
            )
            .unwrap();
        fixture
            .runtime
            .owned
            .session_store
            .write()
            .resume_workflow_run(&fixture.session_id, &fixture.workflow_run_id)
            .unwrap();
        let resumed_status = fixture
            .runtime
            .owned
            .session_store
            .read()
            .resolve_workflow_run_ref(&fixture.session_id, &fixture.workflow_run_id)
            .unwrap()
            .status();
        let events_before = committed_workflow_event_count(&fixture, "workflow_prompt_cancelled");
        fixture
            .runtime
            .owned
            .workflow_cancel_prompt(&fixture.session_id, &old)
            .unwrap();
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let run = session
            .workflow_run(&fixture.workflow_run_id)
            .cloned()
            .or_else(|| {
                fixture
                    .runtime
                    .owned
                    .durable_state_store
                    .resolve_workflow_run(
                        &fixture.host_daemon_id,
                        &fixture.session_id,
                        &fixture.workflow_run_id,
                    )
                    .unwrap()
            })
            .expect("resumed run must remain resolvable");
        assert_eq!(
            run.status(),
            resumed_status,
            "old cancellation must not stop a durable resume before replacement prompt admission"
        );
        assert!(run.failure_events().is_empty());
        assert_eq!(
            committed_workflow_event_count(&fixture, "workflow_prompt_cancelled"),
            events_before
        );
    }

    #[tokio::test]
    async fn stale_abort_finalization_preserves_newer_cancelling_prompt() {
        let fixture = running_workflow_fixture("stale-abort-finalization").await;
        let agent_id = fixture.prompt.target_agent_id();
        fixture
            .runtime
            .app
            .lock()
            .await
            .prompt_owner_submit_prepared_prompt(&fixture.session_id, fixture.prompt.clone(), false)
            .unwrap();
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let old = fixture
            .runtime
            .owned
            .prompt_state_owner
            .begin_cancelling_active_prompt(&session, agent_id)
            .unwrap();
        fixture
            .runtime
            .owned
            .session_store
            .write()
            .pause_workflow_run(&fixture.session_id, &fixture.workflow_run_id)
            .unwrap();
        fixture
            .runtime
            .owned
            .workflow_cancel_prompt(&fixture.session_id, &old)
            .unwrap();
        fixture
            .runtime
            .owned
            .finalize_local_prompt_cancellation_with_queued_advance(
                &fixture.session_id,
                agent_id,
                old.id(),
                None,
            )
            .unwrap();
        fixture
            .runtime
            .owned
            .session_store
            .write()
            .resume_workflow_run(&fixture.session_id, &fixture.workflow_run_id)
            .unwrap();
        fixture
            .runtime
            .app
            .lock()
            .await
            .prompt_owner_submit_prepared_prompt(
                &fixture.session_id,
                PromptQueueItem::new(
                    "new",
                    &fixture.attachment_id,
                    agent_id,
                    "resumed request",
                    PromptStatus::Queued,
                )
                .with_workflow_context(&fixture.workflow_run_id, &fixture.workflow_node_run_id),
                false,
            )
            .unwrap();
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let newer = fixture
            .runtime
            .owned
            .prompt_state_owner
            .begin_cancelling_active_prompt(&session, agent_id)
            .unwrap();
        assert_ne!(old.id(), newer.id());
        // An old callback already selected `old`; finalization must remain tied to it.
        let _ = fixture
            .runtime
            .owned
            .finalize_local_prompt_cancellation_with_queued_advance(
                &fixture.session_id,
                agent_id,
                old.id(),
                None,
            );
        let current = fixture
            .runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
            .expect("old abort finalization must preserve the newer cancellation");
        assert_eq!(current.id(), newer.id());
        assert_eq!(current.status(), PromptStatus::Cancelling);
    }

    // Review P2 on #1849: the owner cancelled a running workflow step before its provider refused
    // the stale resume, and the refusal is settled before the abort receipt. The step stops as
    // the owner's cancellation stops it; it does not fail with a provider failure.
    // Review P1 on #1849: while the stop cannot be written the turn stays with the owner's
    // cancellation, and the abort receipt stops the step once storage recovers.
    #[tokio::test]
    async fn an_owner_cancellation_before_a_resume_refusal_stops_the_workflow_step() {
        let fixture = running_workflow_fixture("cancel-before-refusal").await;
        let owned = &fixture.runtime.owned;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let prompt_id = fixture.prompt.id().to_string();
        let run_id = "provider-run-refused-resume";
        fixture
            .runtime
            .app
            .lock()
            .await
            .providers_mut()
            .insert_run_for_test(
                crate::provider::RuntimeProviderRun::from_control_capability_inference(
                    run_id,
                    fixture.session_id.clone(),
                    Some(agent_id.clone()),
                    "codex".to_string(),
                ),
            );
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, fixture.prompt.clone(), false)
            .expect("the workflow prompt becomes active");
        owned
            .mark_active_prompt_delivery(
                &fixture.session_id,
                &agent_id,
                &prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                Some(run_id.to_string()),
                Some("stale-thread".to_string()),
            )
            .expect("the dispatch is durable");
        owned
            .prompt_state_owner
            .begin_cancelling_prompt_if_matches(&session, &agent_id, Some(&prompt_id))
            .expect("the owner's cancellation marks the dispatching prompt");
        owned
            .compare_and_mark_active_prompt_delivery_failure(
                &fixture.session_id,
                &agent_id,
                &prompt_id,
                run_id,
                "stale-thread",
                (PromptStatus::Cancelling, PromptStatus::Cancelling),
                "Provider prompt dispatch failed: no rollout found",
            )
            .unwrap()
            .expect("the refusal marks the delivery failure");
        let connection = install_workflow_append_failure(&fixture, "workflow_prompt_cancelled");
        owned
            .provider_store
            .push_finished_structured_prompt_submit_for_test(
                fixture.session_id.clone(),
                run_id.to_string(),
                agent_id.clone(),
                prompt_id.clone(),
                Err(crate::error::DaemonError::ProviderRefusal {
                    message: "no rollout found for thread id stale-thread".to_string(),
                }),
            );
        owned.reap_structured_prompt_jobs();
        assert_cancelled_workflow_turn_held(&fixture, &agent_id, &prompt_id);

        // The reaper ended the refusing run, so a second Stop during the fault reaches the
        // providerless cancellation. It cannot end the turn before its stop is written either.
        let second_stop = fixture
            .runtime
            .cancel_agent_prompt_if_matches_with_external_authority(
                &fixture.session_id,
                &agent_id,
                &fixture.attachment_id,
                None,
                None,
            )
            .await;
        assert!(
            second_stop.is_err(),
            "the second Stop reports the stop it could not write"
        );
        assert_cancelled_workflow_turn_held(&fixture, &agent_id, &prompt_id);

        connection
            .execute_batch("DROP TRIGGER fail_workflow_prompt_failure_append;")
            .expect("failure trigger should clear");
        settled_by_retry(&fixture, &agent_id, &prompt_id).await;
        assert!(
            !owned.prompt_workspace_claims.contains(&fixture.claim_id),
            "the stopped step releases its workspace claim"
        );

        // A stopped run with no turn left moves to the archive.
        let run = workflow_run_of(&fixture).expect("the workflow run remains");
        let node = run
            .node_runs()
            .iter()
            .find(|node| node.id() == fixture.workflow_node_run_id)
            .expect("the workflow step remains");
        assert_eq!(
            node.status(),
            crate::session::WorkflowNodeRunStatus::Stopped,
            "the owner's cancellation stops the step"
        );
        // The abort path records the step as stopped, never as a provider failure.
        assert_eq!(
            run.failure_events()
                .iter()
                .map(|event| event.kind())
                .collect::<Vec<_>>(),
            vec![crate::session::WorkflowFailureKind::RunStopped],
            "the owner's cancellation is not a provider failure"
        );
        let settlement = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(event) = owned
                    .operational_history_store
                    .load_prompt_settlement_event(&fixture.session_id, &agent_id, &prompt_id)
                    .unwrap()
                {
                    break event;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the turn's settlement is recorded");
        assert_eq!(
            settlement
                .metadata
                .get(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
                .and_then(serde_json::Value::as_str),
            Some(crate::git_observer::CompletedTurnSettlementStatus::Cancelled.as_str()),
            "the owner's cancellation owns the turn's end: {settlement:?}"
        );
    }

    /// The Stop's removal is stored with its step's stop in the turn's record, and the step's
    /// stop is not written yet: the turn is held, its step runs on with its claim, and nothing
    /// announced the turn's end.
    fn assert_cancelled_workflow_turn_held(
        fixture: &WorkflowFailureFixture,
        agent_id: &str,
        prompt_id: &str,
    ) {
        let owned = &fixture.runtime.owned;
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert!(
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
                .is_none(),
            "the Stop's removal is stored"
        );
        let held = owned
            .prompt_state_owner
            .held_ended_turn(&fixture.session_id, agent_id)
            .expect("the turn is held while its step's stop is not durable");
        assert_eq!(held.prompt.id(), prompt_id);
        assert_eq!(
            held.workflow_step,
            Some(crate::durable_prompt_state::EndedWorkflowStep::Stopped),
            "the turn's record stops its step"
        );
        assert_eq!(
            workflow_step_status(fixture),
            Some(crate::session::WorkflowNodeRunStatus::Running),
            "the step stays running until its stop is written"
        );
        assert!(owned.prompt_workspace_claims.contains(&fixture.claim_id));
        assert!(
            owned
                .operational_history_store
                .load_prompt_settlement_event(&fixture.session_id, agent_id, prompt_id)
                .unwrap()
                .is_none(),
            "nothing announced the turn's end"
        );
    }

    /// The step's run, in the Room or, once it ended with no turn left, in the stored archive.
    fn workflow_run_of(fixture: &WorkflowFailureFixture) -> Option<crate::session::WorkflowRun> {
        let owned = &fixture.runtime.owned;
        owned
            .session_store
            .read()
            .resolve_workflow_run_ref(&fixture.session_id, &fixture.workflow_run_id)
            .ok()
            .or_else(|| {
                [&fixture.host_daemon_id, &fixture.config.daemon_id]
                    .into_iter()
                    .find_map(|owner| {
                        owned
                            .durable_state_store
                            .resolve_workflow_run(
                                owner,
                                &fixture.session_id,
                                &fixture.workflow_run_id,
                            )
                            .ok()
                            .flatten()
                    })
            })
    }

    fn workflow_step_status(
        fixture: &WorkflowFailureFixture,
    ) -> Option<crate::session::WorkflowNodeRunStatus> {
        workflow_run_of(fixture).and_then(|run| {
            run.node_runs()
                .iter()
                .find(|node| node.id() == fixture.workflow_node_run_id)
                .map(|node| node.status())
        })
    }

    /// A running workflow step whose turn the owner's Stop has marked Cancelling on a live
    /// provider run, with the step's stop failing to append.
    async fn cancelling_workflow_turn_with_failing_stop(
        label: &str,
    ) -> (
        WorkflowFailureFixture,
        crate::app::KernelPromptAbortDispatch,
        rusqlite::Connection,
    ) {
        let fixture = running_workflow_fixture(label).await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let run_id = format!("provider-run-{label}");
        fixture
            .runtime
            .app
            .lock()
            .await
            .providers_mut()
            .insert_run_for_test(
                crate::provider::RuntimeProviderRun::from_control_capability_inference(
                    &run_id,
                    fixture.session_id.clone(),
                    Some(agent_id.clone()),
                    "codex".to_string(),
                ),
            );
        let owned = &fixture.runtime.owned;
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        owned
            .prompt_state_owner
            .submit_prepared_prompt(&session, fixture.prompt.clone(), false)
            .expect("the workflow prompt becomes active");
        owned
            .prompt_state_owner
            .begin_cancelling_prompt_if_matches(&session, &agent_id, Some(fixture.prompt.id()))
            .expect("the owner's Stop marks the turn");
        owned
            .mirror_prompt_owner_agent_state(&fixture.session_id, &agent_id)
            .expect("the Room records the cancelling turn");
        let connection = install_workflow_append_failure(&fixture, "workflow_prompt_cancelled");
        let dispatch = crate::app::KernelPromptAbortDispatch {
            session_id: fixture.session_id.clone(),
            provider_run_id: run_id,
            prompt_id: fixture.prompt.id().to_string(),
            source_attachment_id: fixture.attachment_id.clone(),
            pty_input: b"\x03",
        };
        (fixture, dispatch, connection)
    }

    fn assert_cancelled_workflow_step_stopped(fixture: &WorkflowFailureFixture, agent_id: &str) {
        let owned = &fixture.runtime.owned;
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert!(
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
                .is_none(),
            "the turn ends once its step's stop is written"
        );
        assert_eq!(
            workflow_step_status(fixture),
            Some(crate::session::WorkflowNodeRunStatus::Stopped)
        );
        assert!(
            !owned.prompt_workspace_claims.contains(&fixture.claim_id),
            "the stopped step releases its workspace claim"
        );
    }

    // Review P1 on #1849: the provider's confirmed Stop ends a workflow turn only once its step's
    // stop is written; until then the turn and its claim stay, and the next settlement stops it.
    #[tokio::test]
    async fn a_native_stop_keeps_the_workflow_turn_until_its_stop_is_written() {
        let (fixture, dispatch, connection) =
            cancelling_workflow_turn_with_failing_stop("native-stop-held").await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        fixture
            .runtime
            .settle_stopped_native_prompt(&dispatch)
            .await;
        assert_cancelled_workflow_turn_held(&fixture, &agent_id, &dispatch.prompt_id);

        connection
            .execute_batch("DROP TRIGGER fail_workflow_prompt_failure_append;")
            .expect("failure trigger should clear");
        settled_by_retry(&fixture, &agent_id, &dispatch.prompt_id).await;
        assert_cancelled_workflow_step_stopped(&fixture, &agent_id);
    }

    // Review P1 on #1849: the fallback a failed delivery settlement uses to end its turn cannot
    // end a cancelled workflow turn before its step's stop is written.
    #[tokio::test]
    async fn a_fallback_end_keeps_the_cancelled_workflow_turn_until_its_stop_is_written() {
        let (fixture, dispatch, connection) =
            cancelling_workflow_turn_with_failing_stop("fallback-end-held").await;
        let owned = &fixture.runtime.owned;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        assert!(
            owned
                .cancel_active_prompt_only(&fixture.session_id, &agent_id)
                .is_err(),
            "the end reports the stop it could not write"
        );
        assert_cancelled_workflow_turn_held(&fixture, &agent_id, &dispatch.prompt_id);

        connection
            .execute_batch("DROP TRIGGER fail_workflow_prompt_failure_append;")
            .expect("failure trigger should clear");
        settled_by_retry(&fixture, &agent_id, &dispatch.prompt_id).await;
        assert_cancelled_workflow_step_stopped(&fixture, &agent_id);
    }

    // Review P1 on #1849 (r9): a Stop with no provider cancels its task before its step's stop is
    // written. The turn is stored Cancelling by its person first, so restart recovery finishes the
    // stop instead of handing the settled task off with its step still running.
    #[tokio::test]
    async fn a_providerless_stop_whose_step_stop_fails_is_finished_by_restart_recovery() {
        use crate::durable_state::agent_lifecycle::{CancelInitiator, ExecutionState};
        let fixture = running_workflow_fixture("providerless-stop-restart").await;
        let owned = &fixture.runtime.owned;
        let task = running_step_task(&fixture).await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let prompt_id = admitted_step(&fixture).id().to_string();
        let connection = install_workflow_append_failure(&fixture, "workflow_prompt_cancelled");
        assert!(
            fixture
                .runtime
                .cancel_local_prompt_without_provider(
                    &fixture.session_id,
                    &agent_id,
                    &prompt_id,
                    CancelInitiator::Owner,
                )
                .await
                .is_err(),
            "the Stop reports the stop it could not write"
        );
        let stored_task = owned
            .durable_state_store
            .agent_tasks(Some(&fixture.session_id), None)
            .unwrap()
            .into_iter()
            .find(|stored| stored.task_id == task.task_id)
            .expect("the step's task is stored");
        assert_eq!(stored_task.state, ExecutionState::Cancelled);
        let stored = stored_prompt_state(&fixture, &agent_id);
        assert_eq!(
            stored["ended_turn"]["prompt"]["id"].as_str(),
            Some(prompt_id.as_str()),
            "the stored state holds the Stop's turn"
        );
        assert_eq!(
            stored["ended_turn"]["workflow_step"]["kind"].as_str(),
            Some("stopped"),
            "a person's Stop stops the step"
        );

        connection
            .execute_batch("DROP TRIGGER fail_workflow_prompt_failure_append;")
            .expect("failure trigger should clear");
        fixture
            .runtime
            .recover_durable_runtime_after_restart()
            .await;
        settled_by_retry(&fixture, &agent_id, &prompt_id).await;
        assert_cancelled_workflow_step_stopped(&fixture, &agent_id);
    }

    // Review P2 on #1849 (r9): a refused resume the owner never stopped is marked Cancelling by the
    // kernel. When the write that blocks its task fails, the step and the turn still settle with
    // the refusal, and the step is never recorded as stopped by its owner.
    #[tokio::test]
    async fn a_refused_resume_whose_task_write_fails_is_not_an_owner_stop() {
        let fixture = running_workflow_fixture("refusal-task-write-fails").await;
        let owned = &fixture.runtime.owned;
        // A failed delivery blocks its task only where agents keep tasks.
        let mut config = owned.config_projection.snapshot();
        config.room_agent_tools = true;
        owned.config_projection.update(config);
        running_step_task(&fixture).await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let prompt_id = admitted_step(&fixture).id().to_string();
        let run_id = "provider-run-refused-uncancelled";
        fixture
            .runtime
            .app
            .lock()
            .await
            .providers_mut()
            .insert_run_for_test(
                crate::provider::RuntimeProviderRun::from_control_capability_inference(
                    run_id,
                    fixture.session_id.clone(),
                    Some(agent_id.clone()),
                    "codex".to_string(),
                ),
            );
        owned
            .mark_active_prompt_delivery(
                &fixture.session_id,
                &agent_id,
                &prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                Some(run_id.to_string()),
                Some("stale-thread".to_string()),
            )
            .expect("the dispatch is durable");
        let connection = rusqlite::Connection::open(owned.durable_state_store.path()).unwrap();
        connection
            .execute_batch(
                "CREATE TRIGGER fail_blocked_task_insert BEFORE INSERT ON agent_tasks WHEN json_extract(NEW.payload,'$.state')='blocked' BEGIN SELECT RAISE(ABORT,'task write failed'); END;
                 CREATE TRIGGER fail_blocked_task_update BEFORE UPDATE ON agent_tasks WHEN json_extract(NEW.payload,'$.state')='blocked' BEGIN SELECT RAISE(ABORT,'task write failed'); END;",
            )
            .expect("task write failure should install");
        owned
            .provider_store
            .push_finished_structured_prompt_submit_for_test(
                fixture.session_id.clone(),
                run_id.to_string(),
                agent_id.clone(),
                prompt_id.clone(),
                Err(crate::error::DaemonError::ProviderRefusal {
                    message: "no rollout found for thread id stale-thread".to_string(),
                }),
            );
        owned.reap_structured_prompt_jobs();

        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let run = session
            .workflow_run(&fixture.workflow_run_id)
            .expect("the workflow run remains");
        assert!(
            !run.failure_events()
                .iter()
                .any(|event| event.kind() == crate::session::WorkflowFailureKind::RunStopped),
            "the refusal is not recorded as the owner's stop: {:?}",
            run.failure_events()
        );
        assert_eq!(
            recorded_settlement_status(&fixture, &agent_id, &prompt_id)
                .await
                .as_deref(),
            Some(crate::git_observer::CompletedTurnSettlementStatus::Failed.as_str()),
            "the refused turn keeps its failure, not a cancellation"
        );
        // Review P1 on #1849 (r10): the turn is removed only after its step's failure is written.
        assert_refused_workflow_step_failed(
            &fixture,
            &agent_id,
            "no rollout found for thread id stale-thread",
        );
    }

    /// The kernel's failed-delivery mark is settled: the step failed with the refusal's reason,
    /// its workspace claim is released and the turn is gone.
    fn assert_refused_workflow_step_failed(
        fixture: &WorkflowFailureFixture,
        agent_id: &str,
        reason: &str,
    ) {
        let owned = &fixture.runtime.owned;
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert!(
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, agent_id)
                .is_none(),
            "the refused turn ends"
        );
        assert_eq!(
            workflow_step_status(fixture),
            Some(crate::session::WorkflowNodeRunStatus::Failed),
            "the refused step fails"
        );
        let run = session
            .workflow_run(&fixture.workflow_run_id)
            .expect("the workflow run remains");
        assert!(
            run.failure_events().iter().any(|event| {
                event.kind() == crate::session::WorkflowFailureKind::ProviderFailure
                    && event.message().contains(reason)
            }),
            "the step's failure names the refusal: {:?}",
            run.failure_events()
        );
        assert!(
            !owned.prompt_workspace_claims.contains(&fixture.claim_id),
            "the failed step releases its workspace claim"
        );
    }

    /// The status the turn's settlement event records, once the settlement is written.
    async fn recorded_settlement_status(
        fixture: &WorkflowFailureFixture,
        agent_id: &str,
        prompt_id: &str,
    ) -> Option<String> {
        let settlement = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if let Some(event) = fixture
                    .runtime
                    .owned
                    .operational_history_store
                    .load_prompt_settlement_event(&fixture.session_id, agent_id, prompt_id)
                    .unwrap()
                {
                    break event;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the turn's settlement is recorded");
        settlement
            .metadata
            .get(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    }

    // Review P1 on #1849 (r10): the kernel exits after its failed-delivery mark is durable and
    // before the step's failure is written. Restart recovery fails the step with the stored
    // reason, releases its claim and ends the turn failed, not as a person's stop.
    #[tokio::test]
    async fn a_refused_resume_marked_before_a_restart_fails_its_workflow_step() {
        let fixture = running_workflow_fixture("refusal-marked-restart").await;
        let owned = &fixture.runtime.owned;
        running_step_task(&fixture).await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let prompt_id = admitted_step(&fixture).id().to_string();
        let run_id = "provider-run-refusal-marked";
        fixture
            .runtime
            .app
            .lock()
            .await
            .providers_mut()
            .insert_run_for_test(
                crate::provider::RuntimeProviderRun::from_control_capability_inference(
                    run_id,
                    fixture.session_id.clone(),
                    Some(agent_id.clone()),
                    "codex".to_string(),
                ),
            );
        owned
            .mark_active_prompt_delivery(
                &fixture.session_id,
                &agent_id,
                &prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                Some(run_id.to_string()),
                Some("stale-thread".to_string()),
            )
            .expect("the dispatch is durable");
        let reason = "Provider prompt dispatch failed: no rollout found for thread id stale-thread";
        owned
            .compare_and_mark_active_prompt_delivery_failure(
                &fixture.session_id,
                &agent_id,
                &prompt_id,
                run_id,
                "stale-thread",
                (admitted_step(&fixture).status(), PromptStatus::Cancelling),
                reason,
            )
            .unwrap()
            .expect("the refusal marks the delivery failure");
        let stored = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap()
            .active_prompt_for_agent(&agent_id)
            .cloned()
            .expect("the stored Room keeps the turn");
        assert_eq!(stored.status(), PromptStatus::Cancelling);
        assert_eq!(
            stored.delivery_failure_reason(),
            Some(reason),
            "the stored turn carries the kernel's failure"
        );
        assert_eq!(
            workflow_step_status(&fixture),
            Some(crate::session::WorkflowNodeRunStatus::Running)
        );

        fixture
            .runtime
            .recover_durable_runtime_after_restart()
            .await;
        assert_refused_workflow_step_failed(
            &fixture,
            &agent_id,
            "no rollout found for thread id stale-thread",
        );
        assert_eq!(
            recorded_settlement_status(&fixture, &agent_id, &prompt_id)
                .await
                .as_deref(),
            Some(crate::git_observer::CompletedTurnSettlementStatus::Failed.as_str()),
            "the turn ends with the refusal, not as a cancellation"
        );
    }

    /// Pumps the reaper, as the runtime does on each provider completion, until the agent's turn
    /// is gone; returns the follow-ups its passes handed to the dispatcher.
    async fn retry_settlement_until_turn_ends(
        fixture: &WorkflowFailureFixture,
        agent_id: &str,
    ) -> WorkflowPromptDispatches {
        let owned = &fixture.runtime.owned;
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let mut follow_ups = WorkflowPromptDispatches::default();
            loop {
                follow_ups.extend(owned.reap_structured_prompt_jobs());
                let session = owned
                    .session_store
                    .get_session(&fixture.session_id)
                    .unwrap();
                // Off its agent, and no longer held for its settlement.
                if owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, agent_id)
                    .is_none()
                    && owned
                        .prompt_state_owner
                        .held_ended_turn(&fixture.session_id, agent_id)
                        .is_none()
                {
                    break follow_ups;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the settlement's retry ends the turn without a Stop or restart")
    }

    /// Admits a running workflow step (with one prompt accepted behind it when `queue_next`) and
    /// durably dispatches it onto Codex's gone thread `stale-thread`. Returns the step's prompt
    /// id, the queued prompt's id and the run's id.
    async fn step_dispatched_onto_gone_codex_thread(
        fixture: &WorkflowFailureFixture,
        queue_next: bool,
    ) -> (String, Option<String>, String) {
        let owned = &fixture.runtime.owned;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let run_id = format!("provider-run-{}", fixture.prompt.id());
        let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            &run_id,
            fixture.session_id.clone(),
            Some(agent_id.clone()),
            "codex".to_string(),
        );
        // Use a required native session so the refusal fails the workflow step closed rather than
        // triggering Row 1091's automatic history rebuild; these tests exercise workflow failure
        // settlement and crash-retry paths.
        run.set_resume_state(
            crate::provider::ProviderResumeState::from_codex_thread_id("stale-thread")
                .requiring_native_session("codex", "stale-thread", None),
        );
        {
            let mut app = fixture.runtime.app.lock().await;
            app.providers_mut().insert_run_for_test(run);
            app.prompt_owner_submit_prepared_prompt(
                &fixture.session_id,
                fixture.prompt.clone(),
                false,
            )
            .expect("the step is admitted");
            if queue_next {
                let next = PromptQueueItem::new(
                    format!("next-{}", fixture.prompt.id()),
                    &fixture.attachment_id,
                    &agent_id,
                    "the next accepted prompt",
                    PromptStatus::Queued,
                );
                app.prompt_owner_submit_prepared_prompt(&fixture.session_id, next, false)
                    .expect("the next prompt is accepted");
            }
        }
        // The Room names the prompt it accepted.
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let next_id = owned
            .prompt_state_owner
            .peek_next_queued_prompt(&session, &agent_id)
            .map(|prompt| prompt.id().to_string());
        assert_eq!(
            next_id.is_some(),
            queue_next,
            "the next prompt waits in the queue"
        );
        let prompt_id = admitted_step(fixture).id().to_string();
        owned
            .mark_active_prompt_delivery(
                &fixture.session_id,
                &agent_id,
                &prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                Some(run_id.clone()),
                Some("stale-thread".to_string()),
            )
            .expect("the dispatch is durable");
        (prompt_id, next_id, run_id)
    }

    /// Codex refuses the resume of the step's dispatch on `run_id`; the job waits for the reaper.
    fn push_resume_refusal(fixture: &WorkflowFailureFixture, run_id: &str, prompt_id: &str) {
        fixture
            .runtime
            .owned
            .provider_store
            .push_finished_structured_prompt_submit_for_test(
                fixture.session_id.clone(),
                run_id.to_string(),
                fixture.prompt.target_agent_id().to_string(),
                prompt_id.to_string(),
                Err(crate::error::DaemonError::ProviderRefusal {
                    message: "no rollout found for thread id stale-thread".to_string(),
                }),
            );
    }

    /// A step dispatched onto Codex's gone thread (`step_dispatched_onto_gone_codex_thread`).
    /// Codex refuses the resume while every append of the step's failure fails, so the first
    /// settlement cannot be written. Returns the step's prompt id, the queued prompt's id and the
    /// trigger's connection.
    async fn refused_resume_whose_step_failure_cannot_be_written(
        fixture: &WorkflowFailureFixture,
        queue_next: bool,
    ) -> (String, Option<String>, rusqlite::Connection) {
        let owned = &fixture.runtime.owned;
        let (prompt_id, next_id, run_id) =
            step_dispatched_onto_gone_codex_thread(fixture, queue_next).await;
        let connection =
            install_workflow_append_failure(fixture, "workflow_provider_prompt_failed");
        push_resume_refusal(fixture, &run_id, &prompt_id);
        let first = owned.reap_structured_prompt_jobs();
        let held = owned
            .prompt_state_owner
            .held_ended_turn(&fixture.session_id, fixture.prompt.target_agent_id())
            .expect("the turn is held while its step cannot fail");
        assert_eq!(held.prompt.id(), prompt_id);
        assert!(
            matches!(
                held.workflow_step,
                Some(crate::durable_prompt_state::EndedWorkflowStep::Failed { .. })
            ),
            "the turn's record fails its step"
        );
        assert_eq!(
            workflow_step_status(fixture),
            Some(crate::session::WorkflowNodeRunStatus::Running)
        );
        assert!(owned.prompt_workspace_claims.contains(&fixture.claim_id));
        assert_eq!(
            owned.provider_store.get_run(&run_id).unwrap().state(),
            crate::provider::ProviderRunState::Ended,
            "the refusing run is retired in the first pass"
        );
        assert!(
            first.project_queue_promotions.is_empty(),
            "nothing is promoted behind an unsettled turn"
        );
        (prompt_id, next_id, connection)
    }

    // Review P1 on #1849 (r8x): the step's failure append stays unavailable through the whole
    // first settlement of a refused resume. The turn keeps its prompt and claim, and once the
    // append works the settlement's own retry fails the step with the refusal and ends the turn
    // failed, with no Stop or restart.
    #[tokio::test]
    async fn a_refused_resume_whose_step_failure_append_fails_is_settled_by_its_retry() {
        let fixture = running_workflow_fixture("refusal-append-retry").await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, _, connection) =
            refused_resume_whose_step_failure_cannot_be_written(&fixture, false).await;

        connection
            .execute_batch("DROP TRIGGER fail_workflow_prompt_failure_append;")
            .expect("failure trigger should clear");
        retry_settlement_until_turn_ends(&fixture, &agent_id).await;
        assert_refused_workflow_step_failed(
            &fixture,
            &agent_id,
            "no rollout found for thread id stale-thread",
        );
        assert_eq!(
            recorded_settlement_status(&fixture, &agent_id, &prompt_id)
                .await
                .as_deref(),
            Some(crate::git_observer::CompletedTurnSettlementStatus::Failed.as_str()),
            "the retried settlement ends the turn with the refusal"
        );
    }

    // Review P2 on #1849 (r8x): the retried settlement of a refused resume hands the prompt
    // accepted behind the turn to the queue, as a first-pass settlement does.
    #[tokio::test]
    async fn a_retried_refusal_settlement_promotes_the_accepted_queue() {
        let fixture = running_workflow_fixture("refusal-retry-queue").await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (_, next_id, connection) =
            refused_resume_whose_step_failure_cannot_be_written(&fixture, true).await;

        connection
            .execute_batch("DROP TRIGGER fail_workflow_prompt_failure_append;")
            .expect("failure trigger should clear");
        let follow_ups = retry_settlement_until_turn_ends(&fixture, &agent_id).await;
        assert_eq!(
            follow_ups.project_queue_promotions,
            vec![(fixture.session_id.clone(), agent_id.clone())],
            "the settled turn's queue is promoted once"
        );
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert_eq!(
            fixture
                .runtime
                .owned
                .prompt_state_owner
                .peek_next_queued_prompt(&session, &agent_id)
                .map(|prompt| prompt.id().to_string()),
            next_id,
            "the accepted prompt waits for that promotion"
        );
    }

    // Review P1 on #1849 (r8x, second pass): the refused step's failure commits, but the append
    // that takes the turn off the Room fails. The turn stays with its owner and nothing announces
    // its end; once the append works the settlement's retry removes it durably, ends it failed
    // and promotes the prompt accepted behind it, with no Stop or restart.
    #[tokio::test]
    async fn a_refused_turn_whose_removal_cannot_be_written_is_ended_by_its_retry() {
        let fixture = running_workflow_fixture("refusal-removal-retry").await;
        let owned = &fixture.runtime.owned;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, next_id, run_id) =
            step_dispatched_onto_gone_codex_thread(&fixture, true).await;
        let connection = install_turn_removal_failure(&fixture, &agent_id);
        push_resume_refusal(&fixture, &run_id, &prompt_id);
        let first = owned.reap_structured_prompt_jobs();
        assert_eq!(
            workflow_step_status(&fixture),
            Some(crate::session::WorkflowNodeRunStatus::Running),
            "the step's failure is part of the turn's end, which is not written yet"
        );
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert_eq!(
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .map(|prompt| prompt.id().to_string()),
            Some(prompt_id.clone()),
            "the turn stays with its owner while its removal cannot be written"
        );
        assert_eq!(
            session
                .active_prompt_for_agent(&agent_id)
                .map(|prompt| prompt.id().to_string()),
            Some(prompt_id.clone()),
            "the Room still shows the turn"
        );
        assert!(
            owned
                .operational_history_store
                .load_prompt_settlement_event(&fixture.session_id, &agent_id, &prompt_id)
                .unwrap()
                .is_none(),
            "nothing announces the turn's end before its removal is durable"
        );
        assert!(
            first.project_queue_promotions.is_empty(),
            "nothing is promoted behind a turn that is still held"
        );

        connection
            .execute_batch("DROP TRIGGER fail_turn_removal_append;")
            .expect("turn removal failure trigger should clear");
        let follow_ups = retry_settlement_until_turn_ends(&fixture, &agent_id).await;
        assert_refused_workflow_step_failed(
            &fixture,
            &agent_id,
            "no rollout found for thread id stale-thread",
        );
        assert_eq!(
            recorded_settlement_status(&fixture, &agent_id, &prompt_id)
                .await
                .as_deref(),
            Some(crate::git_observer::CompletedTurnSettlementStatus::Failed.as_str()),
            "the retried settlement ends the turn with the refusal"
        );
        assert_eq!(
            follow_ups.project_queue_promotions,
            vec![(fixture.session_id.clone(), agent_id.clone())],
            "the ended turn's queue is promoted once"
        );
        let stored = owned
            .durable_state_store
            .load_events_by_kind(crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND)
            .unwrap()
            .into_iter()
            .rev()
            .find(|event| event.payload["agent_id"] == agent_id.as_str())
            .expect("the agent's prompt state is stored");
        assert!(
            stored.payload["active_prompt"].is_null(),
            "the turn's removal is durable"
        );
        assert_eq!(
            stored.payload["queued_prompts"][0]["id"].as_str(),
            next_id.as_deref(),
            "the accepted prompt waits for that promotion"
        );
    }

    /// The local dispatch of the step's turn onto `run_id`, as the dispatcher hands it out.
    fn local_dispatch_of(
        fixture: &WorkflowFailureFixture,
        prompt_id: &str,
        run_id: &str,
    ) -> crate::app::KernelPromptDispatch {
        crate::app::KernelPromptDispatch {
            session_id: fixture.session_id.clone(),
            provider_run_id: run_id.to_string(),
            agent_id: fixture.prompt.target_agent_id().to_string(),
            prompt_id: prompt_id.to_string(),
            target_active_prompt_id: None,
            source_attachment_id: fixture.attachment_id.clone(),
            prompt: fixture.prompt.prompt().to_string(),
            hidden_system_context: String::new(),
            attachments: Vec::new(),
            prompt_origin: crate::session::PromptOrigin::Chariox,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            steering: false,
        }
    }

    /// Row 853: a local delivery failure whose turn cannot be ended keeps the turn, and nothing
    /// is promoted behind it; once the write can land, the failure's own retry ends the turn and
    /// its step failed and promotes the agent's queue once, with no Stop or restart.
    async fn assert_unwritten_local_failure_is_ended_by_its_retry(
        label: &str,
        fail: impl AsyncFnOnce(
            &KernelRuntimeState,
            crate::app::KernelPromptDispatch,
        ) -> Result<(), DaemonError>,
    ) {
        let fixture = running_workflow_fixture(label).await;
        let owned = &fixture.runtime.owned;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, next_id, run_id) =
            step_dispatched_onto_gone_codex_thread(&fixture, true).await;
        let run_state = || {
            owned
                .provider_store
                .get_run(&run_id)
                .map(|run| run.state())
                .ok()
        };
        let run_state_before = run_state();
        let connection = install_turn_removal_failure(&fixture, &agent_id);
        fail(
            &fixture.runtime,
            local_dispatch_of(&fixture, &prompt_id, &run_id),
        )
        .await
        .expect_err("the dispatch failure is returned");
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert_eq!(
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .map(|prompt| prompt.id().to_string()),
            Some(prompt_id.clone()),
            "the turn stays with its owner while its end cannot be written"
        );
        assert_eq!(
            workflow_step_status(&fixture),
            Some(crate::session::WorkflowNodeRunStatus::Running),
            "the step's failure is part of the turn's end, which is not written yet"
        );
        assert_eq!(
            owned
                .prompt_state_owner
                .peek_next_queued_prompt(&session, &agent_id)
                .map(|prompt| prompt.id().to_string()),
            next_id,
            "nothing is promoted behind a turn that is still held"
        );

        connection
            .execute_batch("DROP TRIGGER fail_turn_removal_append;")
            .expect("turn removal failure trigger should clear");
        let follow_ups = retry_settlement_until_turn_ends(&fixture, &agent_id).await;
        assert_eq!(
            workflow_step_status(&fixture),
            Some(crate::session::WorkflowNodeRunStatus::Failed),
            "the retry fails the step with the turn"
        );
        assert!(
            recorded_settlement_status(&fixture, &agent_id, &prompt_id)
                .await
                .is_some(),
            "the retried settlement records the turn's end"
        );
        assert_eq!(
            follow_ups.project_queue_promotions,
            vec![(fixture.session_id.clone(), agent_id.clone())],
            "the ended turn's queue is promoted once"
        );
        assert_eq!(
            run_state(),
            run_state_before,
            "a local delivery failure's retry leaves the provider run as the dispatch left it"
        );
    }

    #[tokio::test]
    async fn a_local_delivery_failure_whose_turn_cannot_be_ended_is_ended_by_its_retry() {
        assert_unwritten_local_failure_is_ended_by_its_retry(
            "local-failure-retry",
            async |runtime, dispatch| {
                runtime
                    .fail_prompt_dispatch(
                        dispatch.clone(),
                        DaemonError::ProviderProtocol {
                            provider_run_id: dispatch.provider_run_id,
                            operation: "session_prompt",
                            message: "the provider closed the prompt stream".into(),
                        },
                    )
                    .await
            },
        )
        .await;
    }

    #[tokio::test]
    async fn an_unprepared_turn_whose_end_cannot_be_written_is_ended_by_its_retry() {
        assert_unwritten_local_failure_is_ended_by_its_retry(
            "unprepared-failure-retry",
            async |runtime, dispatch| {
                runtime
                    .fail_unprepared_prompt(
                        dispatch,
                        DaemonError::MachineRequest {
                            code: "skill_unavailable".into(),
                            message: "the turn's skill was turned off".into(),
                        },
                    )
                    .await
            },
        )
        .await;
    }

    // Review P1 on #1849 (r10c): a checkpoint taken while a turn's removal waits on its append,
    // which is then rejected, stores the Room as that append left it: the turn still active and
    // no held settlement, so a restart from it neither drops the turn nor ends it.
    #[tokio::test]
    async fn a_checkpoint_during_a_rejected_turn_removal_keeps_the_turn_on_the_room() {
        let fixture = running_workflow_fixture("removal-checkpoint").await;
        let owned = fixture.runtime.owned.clone();
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, _, run_id) = step_dispatched_onto_gone_codex_thread(&fixture, false).await;
        let _rejection = install_turn_removal_failure(&fixture, &agent_id);
        let scheduler = crate::durable_snapshot::DurableSnapshotScheduler::new(
            fixture.config.daemon_id.clone(),
            crate::durable_snapshot::DurableSnapshotSources {
                durable_state: owned.durable_state_store.clone(),
                sessions: owned.session_store.clone(),
                agents: owned.agent_store.clone(),
                slices: owned.slice_store.clone(),
                metaagent_events: owned.metaagent_events.clone(),
                prompts: owned.prompt_state_owner.clone(),
            },
            1,
        );
        // Another writer holds the database, so the removal's append waits.
        let pause = rusqlite::Connection::open(owned.durable_state_store.path())
            .expect("durable database should open to pause the removal");
        pause
            .execute_batch("BEGIN IMMEDIATE;")
            .expect("the pause takes the write lock");
        let removal = {
            let owned = owned.clone();
            let (session_id, agent_id) = (session_id.clone(), agent_id.clone());
            std::thread::spawn(move || {
                owned.end_active_prompt_only_for_provider_run(
                    &session_id,
                    &agent_id,
                    Some(&run_id),
                    Some(crate::provider::TurnOutcome::settled(
                        crate::git_observer::CompletedTurnSettlementStatus::Failed,
                        None,
                    )),
                )
            })
        };
        let waiting = std::time::Instant::now() + std::time::Duration::from_secs(3);
        // The removal took the turn and waits in its append.
        while owned
            .prompt_state_owner
            .active_prompt_for_agent(
                &owned.session_store.get_session(&session_id).unwrap(),
                &agent_id,
            )
            .is_some()
        {
            assert!(
                std::time::Instant::now() < waiting,
                "the removal reaches its append"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let checkpoint = std::thread::spawn(move || scheduler.tick_once());
        std::thread::sleep(std::time::Duration::from_millis(200));
        pause
            .execute_batch("ROLLBACK;")
            .expect("the pause lets the append go");
        assert!(
            removal.join().unwrap().is_err(),
            "the removal's append is rejected"
        );
        assert!(
            checkpoint
                .join()
                .unwrap()
                .expect("the checkpoint is written")
                .wrote_snapshot,
            "a checkpoint replaces the events before it"
        );
        drop((pause, owned));

        let fixture = restarted(fixture).await;
        let owned = &fixture.runtime.owned;
        let session = owned.session_store.get_session(&session_id).unwrap();
        assert!(
            owned
                .prompt_state_owner
                .held_ended_turn(&session_id, &agent_id)
                .is_none(),
            "the checkpoint holds no settlement of a removal that never committed"
        );
        assert_eq!(
            session
                .active_prompt_for_agent(&agent_id)
                .map(|prompt| prompt.id().to_string()),
            Some(prompt_id.clone()),
            "the Room still shows the turn"
        );
        assert!(
            owned
                .operational_history_store
                .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
                .unwrap()
                .is_none(),
            "nothing announced the turn's end"
        );
    }

    /// Runs `work` while a prompt is accepted through the ordinary submission path in its middle:
    /// `work` waits on the activity lock it takes, the prompt is submitted and stored, then `work`
    /// goes on. Returns `work`'s result and the accepted prompt's id.
    async fn accepted_during<R: Send + 'static>(
        fixture: &WorkflowFailureFixture,
        work: impl FnOnce() -> R + Send + 'static,
    ) -> (R, String) {
        let owned = fixture.runtime.owned.clone();
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let activity = owned.begin_managed_activity_mutation();
        let (attempted, work_waits) = std::sync::mpsc::sync_channel(1);
        let (acquired, _acquisitions) = std::sync::mpsc::sync_channel(1);
        fixture
            .runtime
            .probe_next_managed_activity_lock_for_test(attempted, acquired);
        let worker = std::thread::spawn(work);
        work_waits
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("the work reaches the activity lock");
        let accepted = fixture
            .runtime
            .app
            .lock()
            .await
            .prompt_owner_submit_prepared_prompt(
                &fixture.session_id,
                PromptQueueItem::new(
                    format!("accepted-{}", fixture.prompt.id()),
                    &fixture.attachment_id,
                    &agent_id,
                    "accepted meanwhile",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("the prompt is accepted and stored");
        // A queued prompt takes the id the Room gives it.
        let accepted_id = match accepted {
            crate::session::PromptSubmissionOutcome::Started { prompt }
            | crate::session::PromptSubmissionOutcome::Queued { prompt } => prompt.id().to_string(),
        };
        drop(activity);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !worker.is_finished() {
            assert!(std::time::Instant::now() < deadline, "the work finishes");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        (worker.join().unwrap(), accepted_id)
    }

    /// Ends the step's turn (a refusal) while a prompt is accepted in the middle of that removal
    /// (`accepted_during`). Returns the removal's result, the accepted prompt's id and the step's
    /// prompt id.
    async fn turn_removal_racing_a_submission(
        fixture: &WorkflowFailureFixture,
    ) -> (Result<PromptQueueItem, DaemonError>, String, String) {
        let owned = fixture.runtime.owned.clone();
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, _, run_id) = step_dispatched_onto_gone_codex_thread(fixture, false).await;
        let session_id = fixture.session_id.clone();
        let (removed, accepted_id) = accepted_during(fixture, move || {
            owned.end_active_prompt_only_for_provider_run(
                &session_id,
                &agent_id,
                Some(&run_id),
                Some(crate::provider::TurnOutcome::settled(
                    crate::git_observer::CompletedTurnSettlementStatus::Failed,
                    None,
                )),
            )
        })
        .await;
        (removed, accepted_id, prompt_id)
    }

    // Review r10d sibling on #1849: a mirror reads the agent's state where it stores it, so a
    // prompt accepted while a delivery mark waits to be stored is in what that mark stores.
    #[tokio::test]
    async fn a_prompt_accepted_while_a_delivery_mark_is_stored_stays_queued() {
        let fixture = running_workflow_fixture("mark-races-submission").await;
        let owned = fixture.runtime.owned.clone();
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, _, run_id) = step_dispatched_onto_gone_codex_thread(&fixture, false).await;
        let (session_id, agent, marked_id) = (
            fixture.session_id.clone(),
            agent_id.clone(),
            prompt_id.clone(),
        );
        let (marked, accepted_id) = accepted_during(&fixture, move || {
            owned.mark_active_prompt_delivery(
                &session_id,
                &agent,
                &marked_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(run_id),
                Some("stale-thread".to_string()),
            )
        })
        .await;
        marked.expect("the delivery mark is stored");
        let stored = stored_prompt_state(&fixture, &agent_id);
        assert_eq!(
            stored["active_prompt"]["id"].as_str(),
            Some(prompt_id.as_str())
        );
        assert_eq!(
            stored["queued_prompts"][0]["id"].as_str(),
            Some(accepted_id.as_str()),
            "the last stored state keeps the prompt accepted meanwhile"
        );
    }

    // Review P1 on #1849 (r10d): a prompt accepted and stored while a refused turn's removal is
    // under way is in the removal's stored state too, so a restart still has it.
    #[tokio::test]
    async fn a_prompt_accepted_during_a_turn_removal_is_still_queued_after_a_restart() {
        let fixture = running_workflow_fixture("removal-races-submission").await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (removed, accepted_id, prompt_id) = turn_removal_racing_a_submission(&fixture).await;
        assert_eq!(
            removed.expect("the removal is written").id(),
            prompt_id,
            "the refused turn is removed"
        );
        let fixture = restarted(fixture).await;
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let kept: Vec<_> = session
            .active_prompt_for_agent(&agent_id)
            .into_iter()
            .chain(
                session
                    .queued_prompts_for_agent(&agent_id)
                    .into_iter()
                    .flatten(),
            )
            .map(|prompt| prompt.id().to_string())
            .collect();
        assert_eq!(
            kept,
            vec![accepted_id],
            "the accepted prompt survives the restart, and the refused turn does not"
        );
    }

    // Review P1 on #1849 (r10d): a removal whose write is rejected puts its turn back without
    // dropping a prompt accepted meanwhile.
    #[tokio::test]
    async fn a_rejected_turn_removal_puts_its_turn_back_ahead_of_a_prompt_accepted_meanwhile() {
        let fixture = running_workflow_fixture("rejected-removal-races-submission").await;
        let owned = fixture.runtime.owned.clone();
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let _rejection = install_turn_removal_failure(&fixture, &agent_id);
        let (removed, accepted_id, prompt_id) = turn_removal_racing_a_submission(&fixture).await;
        assert!(removed.is_err(), "the removal's append is rejected");
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let (active, queued) = owned.prompt_state_owner.state_parts(&session, &agent_id);
        assert_eq!(
            active.map(|prompt| prompt.id().to_string()),
            Some(prompt_id.clone()),
            "the refused turn is back in its slot"
        );
        assert_eq!(
            queued
                .iter()
                .map(|prompt| prompt.id().to_string())
                .collect::<Vec<_>>(),
            vec![accepted_id.clone()],
            "the accepted prompt waits behind it"
        );
        assert_eq!(
            session
                .active_prompt_for_agent(&agent_id)
                .map(|prompt| prompt.id().to_string()),
            Some(prompt_id),
            "the Room shows the turn again"
        );
        assert_eq!(
            stored_prompt_state(&fixture, &agent_id)["queued_prompts"][0]["id"].as_str(),
            Some(accepted_id.as_str()),
            "the stored state keeps the accepted prompt"
        );
    }

    // Review r10d sibling on #1849: a person's Stop whose removal cannot be stored leaves the
    // turn with its agent and on the Room, and announces no end for it.
    #[tokio::test]
    async fn a_stop_whose_removal_cannot_be_stored_keeps_the_turn_and_announces_nothing() {
        let fixture = running_workflow_fixture("app-stop-removal-rejected").await;
        let owned = fixture.runtime.owned.clone();
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, _, _) = step_dispatched_onto_gone_codex_thread(&fixture, false).await;
        let _rejection = install_turn_removal_failure(&fixture, &agent_id);
        let stopped = fixture
            .runtime
            .app
            .lock()
            .await
            .prompt_owner_cancel_active_prompt_only(&fixture.session_id, &agent_id);
        assert!(stopped.is_err(), "the Stop's removal is rejected");
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert_eq!(
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .map(|prompt| prompt.id().to_string()),
            Some(prompt_id.clone()),
            "the turn is still the agent's"
        );
        assert_eq!(
            session
                .active_prompt_for_agent(&agent_id)
                .map(|prompt| prompt.id().to_string()),
            Some(prompt_id.clone()),
            "the Room shows it"
        );
        assert!(
            owned
                .operational_history_store
                .load_prompt_settlement_event(&fixture.session_id, &agent_id, &prompt_id)
                .unwrap()
                .is_none(),
            "nothing announced the turn's end"
        );
    }

    // Review P1 on #1849 (r10c): with history capture off nothing stores the refused turn's
    // outcome, so it is let go once its removal is durable. Its successor starts, and after a
    // restart the refused prompt is neither run again nor shown queued or active, and its step
    // stays failed.
    #[tokio::test]
    async fn with_history_capture_off_a_refused_turn_is_not_run_again_after_a_restart() {
        let mut config = DaemonConfig::for_tests();
        config.user_config.history.operational.enabled = false;
        let fixture = running_workflow_fixture_with("refusal-history-off", config).await;
        let owned = &fixture.runtime.owned;
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, next_id, run_id) =
            step_dispatched_onto_gone_codex_thread(&fixture, true).await;
        let next_id = next_id.expect("a prompt waits behind the step");
        push_resume_refusal(&fixture, &run_id, &prompt_id);
        let first = owned.reap_structured_prompt_jobs();
        assert_eq!(
            workflow_step_status(&fixture),
            Some(crate::session::WorkflowNodeRunStatus::Failed),
            "the step's failure commits"
        );
        assert_eq!(
            first.project_queue_promotions,
            vec![(session_id.clone(), agent_id.clone())],
            "the refused turn's queue moves on"
        );
        let session = owned.session_store.get_session(&session_id).unwrap();
        assert_eq!(
            owned
                .prompt_state_owner
                .activate_next_queued_prompt_for_dispatch(&session, &agent_id, None)
                .unwrap()
                .map(|prompt| prompt.id().to_string()),
            Some(next_id.clone()),
            "the successor starts"
        );
        owned
            .mark_active_prompt_delivery(
                &session_id,
                &agent_id,
                &next_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                Some(format!("provider-run-{next_id}")),
                None,
            )
            .expect("the successor's dispatch is durable");
        let stored = stored_prompt_state(&fixture, &agent_id);
        assert_eq!(
            stored["active_prompt"]["id"].as_str(),
            Some(next_id.as_str()),
            "the successor's start is durable"
        );
        assert!(
            stored.get("ended_turn").is_none(),
            "no stored state keeps the refused turn"
        );

        let fixture = restarted(fixture).await;
        let owned = &fixture.runtime.owned;
        let _recovery = fixture.runtime.spawn_durable_restart_recovery();
        let passes = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while tokio::time::Instant::now() < passes {
            owned.reap_structured_prompt_jobs();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let session = owned.session_store.get_session(&session_id).unwrap();
        let (active, queued) = owned.prompt_state_owner.state_parts(&session, &agent_id);
        let shown = session
            .active_prompt_for_agent(&agent_id)
            .into_iter()
            .chain(
                session
                    .queued_prompts_for_agent(&agent_id)
                    .into_iter()
                    .flatten(),
            )
            .chain(active.iter())
            .chain(queued.iter())
            .map(|prompt| prompt.id().to_string())
            .collect::<Vec<_>>();
        assert!(
            !shown.contains(&prompt_id),
            "the refused prompt is neither active nor queued after the restart: {shown:?}"
        );
        assert!(
            owned
                .prompt_state_owner
                .held_ended_turn(&session_id, &agent_id)
                .is_none(),
            "nothing settles the refused turn again"
        );
        assert_eq!(
            workflow_step_status(&fixture),
            Some(crate::session::WorkflowNodeRunStatus::Failed),
            "the step's failure survives the restart"
        );
    }

    /// Runs the reaper until the settlement's retry has recorded `prompt_id`'s outcome; returns
    /// what those passes asked the dispatcher to do.
    async fn settled_by_retry(
        fixture: &WorkflowFailureFixture,
        agent_id: &str,
        prompt_id: &str,
    ) -> WorkflowPromptDispatches {
        let owned = &fixture.runtime.owned;
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            let mut follow_ups = WorkflowPromptDispatches::default();
            loop {
                follow_ups.extend(owned.reap_structured_prompt_jobs());
                if owned
                    .operational_history_store
                    .load_prompt_settlement_event(&fixture.session_id, agent_id, prompt_id)
                    .unwrap()
                    .is_some()
                {
                    follow_ups.extend(owned.reap_structured_prompt_jobs());
                    break follow_ups;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the settlement's retry ends the turn")
    }

    /// Fails every append that takes `agent_id`'s turn off the Room (its stored prompt state
    /// with no active prompt) until the returned connection drops the trigger.
    fn install_turn_removal_failure(
        fixture: &WorkflowFailureFixture,
        agent_id: &str,
    ) -> rusqlite::Connection {
        let connection =
            rusqlite::Connection::open(fixture.runtime.owned.durable_state_store.path())
                .expect("durable database should open for failure injection");
        connection
            .execute_batch(&format!(
                "CREATE TRIGGER fail_turn_removal_append
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = '{}'
                   AND json_extract(NEW.payload_json, '$.agent_id') = '{agent_id}'
                   AND json_type(NEW.payload_json, '$.active_prompt') = 'null'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected turn removal append');
                 END;",
                crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND
            ))
            .expect("turn removal failure trigger should install");
        connection
    }

    /// Stages a model change for the agent's next turn, which ending its turn writes after the
    /// turn's removal, and fails every write of that change until the returned connection drops
    /// the trigger.
    fn install_staged_profile_failure(
        fixture: &WorkflowFailureFixture,
        agent_id: &str,
    ) -> rusqlite::Connection {
        {
            let mut agents = fixture.runtime.owned.agent_store.write();
            let mut agent = agents.get_agent(agent_id).unwrap();
            let account_profile = agent.provider_account_profile().to_string();
            agent.set_pending_profile(Some(crate::agent::PendingAgentProfile {
                provider: agent.provider().to_string(),
                model: Some("staged-model".to_string()),
                effort: None,
                service_tier: None,
                account_profile,
            }));
            agents.restore_agent(agent);
        }
        let connection =
            rusqlite::Connection::open(fixture.runtime.owned.durable_state_store.path())
                .expect("durable database should open for failure injection");
        connection
            .execute_batch(&format!(
                "CREATE TRIGGER fail_staged_profile_append
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'agent.updated' AND NEW.subject_id = '{agent_id}'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected staged profile append');
                 END;"
            ))
            .expect("staged profile failure trigger should install");
        connection
    }

    /// The agent's last stored prompt state.
    fn stored_prompt_state(fixture: &WorkflowFailureFixture, agent_id: &str) -> serde_json::Value {
        fixture
            .runtime
            .owned
            .durable_state_store
            .load_events_by_kind(crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND)
            .unwrap()
            .into_iter()
            .rev()
            .find(|event| event.payload["agent_id"] == agent_id)
            .expect("the agent's prompt state is stored")
            .payload
    }

    /// The settlement events the history holds for `prompt_id`.
    fn settlement_event_count(
        fixture: &WorkflowFailureFixture,
        agent_id: &str,
        prompt_id: &str,
    ) -> usize {
        let (events, _) = fixture
            .runtime
            .owned
            .operational_history_store
            .load_newest_agent_events(&fixture.session_id, agent_id, 16 * 1024 * 1024)
            .unwrap();
        events
            .iter()
            .filter(|event| {
                event.prompt_id.as_deref() == Some(prompt_id)
                    && event
                        .metadata
                        .contains_key(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
            })
            .count()
    }

    /// A step dispatched onto Codex's gone thread with a prompt accepted behind it, whose refusal
    /// fails the step and writes the turn's removal, while the staged model change written after
    /// that removal fails. Returns the step's prompt id, the queued prompt's id and the trigger's
    /// connection.
    async fn refused_turn_whose_settlement_fails_after_its_removal(
        fixture: &WorkflowFailureFixture,
    ) -> (String, Option<String>, rusqlite::Connection) {
        let owned = &fixture.runtime.owned;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, next_id, run_id) =
            step_dispatched_onto_gone_codex_thread(fixture, true).await;
        let connection = install_staged_profile_failure(fixture, &agent_id);
        push_resume_refusal(fixture, &run_id, &prompt_id);
        let first = owned.reap_structured_prompt_jobs();
        assert_eq!(
            workflow_step_status(fixture),
            Some(crate::session::WorkflowNodeRunStatus::Failed),
            "the step's failure commits"
        );
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert!(
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_none()
                && session.active_prompt_for_agent(&agent_id).is_none(),
            "the kernel does not hold a turn its stored state removed"
        );
        let stored = stored_prompt_state(fixture, &agent_id);
        assert!(
            stored["active_prompt"].is_null(),
            "the turn's removal is durable"
        );
        assert_eq!(
            stored["ended_turn"]["prompt"]["id"].as_str(),
            Some(prompt_id.as_str()),
            "the removal carries the turn's settlement"
        );
        assert!(
            owned
                .operational_history_store
                .load_prompt_settlement_event(&fixture.session_id, &agent_id, &prompt_id)
                .unwrap()
                .is_none(),
            "the turn's outcome waits for the rest of its settlement"
        );
        assert!(
            first.project_queue_promotions.is_empty(),
            "nothing is promoted before the turn is settled"
        );
        (prompt_id, next_id, connection)
    }

    // Review P1 on #1849 (r9x): the refused turn's removal commits, then the staged model change
    // its end writes fails. The settlement's retry finishes from the removal's record: the turn
    // ends failed with its completion, the change applies and the accepted prompt is promoted,
    // once.
    #[tokio::test]
    async fn a_refused_turn_whose_settlement_fails_after_its_removal_is_settled_by_its_retry() {
        let fixture = running_workflow_fixture("refusal-after-removal-retry").await;
        let owned = &fixture.runtime.owned;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, next_id, connection) =
            refused_turn_whose_settlement_fails_after_its_removal(&fixture).await;

        connection
            .execute_batch("DROP TRIGGER fail_staged_profile_append;")
            .expect("staged profile failure trigger should clear");
        let follow_ups = settled_by_retry(&fixture, &agent_id, &prompt_id).await;
        assert_eq!(
            recorded_settlement_status(&fixture, &agent_id, &prompt_id)
                .await
                .as_deref(),
            Some(crate::git_observer::CompletedTurnSettlementStatus::Failed.as_str()),
            "the turn ends with the refusal"
        );
        assert_eq!(settlement_event_count(&fixture, &agent_id, &prompt_id), 1);
        let completion = format!("prompt-complete:{prompt_id}");
        assert!(
            owned
                .terminal_stream
                .drain_completion_records(&fixture.session_id, &fixture.attachment_id)
                .iter()
                .any(|record| record.message_id == completion),
            "the turn's completion reaches the Room"
        );
        assert_eq!(
            follow_ups.project_queue_promotions,
            vec![(fixture.session_id.clone(), agent_id.clone())],
            "the ended turn's queue is promoted once"
        );
        let agent = owned.agent_store.get_agent(&agent_id).unwrap();
        assert!(agent.pending_profile().is_none());
        assert_eq!(
            agent.model(),
            Some("staged-model"),
            "the staged change applies once the turn ended"
        );
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert_eq!(
            owned
                .prompt_state_owner
                .peek_next_queued_prompt(&session, &agent_id)
                .map(|prompt| prompt.id().to_string()),
            next_id,
            "the accepted prompt waits for that promotion"
        );
    }

    // Review P1 on #1849 (r9x, r10a): the kernel exits after the refused turn's removal commits
    // and before its outcome is published, and a prompt accepted in between writes the agent's
    // state again. Startup settles the turn from the stored record: it ends failed with its
    // completion, once, before the queue moves.
    #[tokio::test]
    async fn a_refused_turn_removed_before_a_restart_is_settled_once_by_startup() {
        let fixture = running_workflow_fixture("refusal-removal-restart").await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, next_id, connection) =
            refused_turn_whose_settlement_fails_after_its_removal(&fixture).await;
        let outcome = fixture
            .runtime
            .app
            .lock()
            .await
            .prompt_owner_submit_prepared_prompt(
                &fixture.session_id,
                PromptQueueItem::new(
                    format!("later-{prompt_id}"),
                    &fixture.attachment_id,
                    &agent_id,
                    "a prompt accepted after the removal",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("a prompt is accepted after the removal");
        let crate::session::PromptSubmissionOutcome::Queued { prompt: later } = outcome else {
            panic!("the accepted prompt waits behind the held turn")
        };
        let later_id = later.id().to_string();
        assert!(
            stored_prompt_state(&fixture, &agent_id)["queued_prompts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|prompt| prompt["id"] == later_id.as_str()),
            "the accepted prompt is durable"
        );
        connection
            .execute_batch("DROP TRIGGER fail_staged_profile_append;")
            .expect("staged profile failure trigger should clear");
        drop(connection);

        let fixture = restarted(fixture).await;
        let owned = &fixture.runtime.owned;
        let attachment_id = {
            let mut app = fixture.runtime.app.lock().await;
            KernelSessionService::new(&mut app)
                .attach(crate::attachment::AttachRequest::new(
                    &fixture.session_id,
                    "client-after-restart",
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ))
                .expect("a client attaches again after the restart")
                .id()
                .to_string()
        };
        let _recovery = fixture.runtime.spawn_durable_restart_recovery();
        settled_by_retry(&fixture, &agent_id, &prompt_id).await;
        assert_eq!(
            recorded_settlement_status(&fixture, &agent_id, &prompt_id)
                .await
                .as_deref(),
            Some(crate::git_observer::CompletedTurnSettlementStatus::Failed.as_str()),
            "startup ends the turn with the refusal"
        );
        let completion = format!("prompt-complete:{prompt_id}");
        assert!(
            owned
                .terminal_stream
                .drain_completion_records(&fixture.session_id, &attachment_id)
                .iter()
                .any(|record| record.message_id == completion),
            "the turn's completion reaches the Room"
        );
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert!(
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_none(),
            "the settled turn leaves the agent idle"
        );
        assert_eq!(
            owned
                .prompt_state_owner
                .peek_next_queued_prompt(&session, &agent_id)
                .map(|prompt| prompt.id().to_string()),
            next_id,
            "the accepted prompt heads the queue startup promotes"
        );
        assert_eq!(settlement_event_count(&fixture, &agent_id, &prompt_id), 1);
        assert!(
            stored_prompt_state(&fixture, &agent_id)
                .get("ended_turn")
                .is_none(),
            "a later start does not settle the turn again"
        );
    }

    // Review P1 on #1849 (r10a): history cannot store the refused turn's outcome when the kernel
    // starts again. The turn stays held and its queue waits; once history recovers, without
    // another restart, the settlement's retry stores the refusal once and only then promotes the
    // queue.
    #[tokio::test]
    async fn a_refused_turn_whose_outcome_history_refuses_at_startup_is_stored_once_by_its_retry() {
        let fixture = running_workflow_fixture("refusal-restart-history-fault").await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, next_id, connection) =
            refused_turn_whose_settlement_fails_after_its_removal(&fixture).await;
        connection
            .execute_batch("DROP TRIGGER fail_staged_profile_append;")
            .expect("staged profile failure trigger should clear");
        drop(connection);

        let fixture = restarted(fixture).await;
        let connection = install_settlement_history_failure(&fixture, &prompt_id);
        let _recovery = fixture.runtime.spawn_durable_restart_recovery();
        assert_turn_waits_for_its_settlement(&fixture, &agent_id, &prompt_id, &next_id).await;

        connection
            .execute_batch("DROP TRIGGER fail_settlement_history;")
            .expect("settlement history failure trigger should clear");
        let follow_ups = settled_by_retry(&fixture, &agent_id, &prompt_id).await;
        assert_settled_once_then_promoted(&fixture, &agent_id, &prompt_id, &next_id, follow_ups)
            .await;
    }

    // Review P1 on #1849 (r10a): the staged model change that ends the refused turn still cannot
    // be written when the kernel starts again. Startup hands the turn to its settlement's retry
    // and the queue waits; once storage recovers, without another restart, the retry ends the
    // turn failed, once, applies the change and only then promotes the queue.
    #[tokio::test]
    async fn a_refused_turn_whose_settlement_still_fails_at_startup_is_settled_by_its_retry() {
        let fixture = running_workflow_fixture("refusal-restart-profile-fault").await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, next_id, connection) =
            refused_turn_whose_settlement_fails_after_its_removal(&fixture).await;
        connection
            .execute_batch("DROP TRIGGER fail_staged_profile_append;")
            .expect("staged profile failure trigger should clear");
        drop(connection);

        let fixture = restarted(fixture).await;
        // The change is staged again, and its write still fails through startup.
        let connection = install_staged_profile_failure(&fixture, &agent_id);
        let _recovery = fixture.runtime.spawn_durable_restart_recovery();
        assert_turn_waits_for_its_settlement(&fixture, &agent_id, &prompt_id, &next_id).await;

        connection
            .execute_batch("DROP TRIGGER fail_staged_profile_append;")
            .expect("staged profile failure trigger should clear");
        let follow_ups = settled_by_retry(&fixture, &agent_id, &prompt_id).await;
        assert_eq!(
            fixture
                .runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .unwrap()
                .model(),
            Some("staged-model"),
            "the staged change applies once the turn ended"
        );
        assert_settled_once_then_promoted(&fixture, &agent_id, &prompt_id, &next_id, follow_ups)
            .await;
    }

    /// Startup handed the held turn to its settlement's retry, which cannot finish yet: through
    /// startup and the retry's first attempts the turn stays held and stored, history has no
    /// outcome for it and the agent's queue does not move.
    async fn assert_turn_waits_for_its_settlement(
        fixture: &WorkflowFailureFixture,
        agent_id: &str,
        prompt_id: &str,
        next_id: &Option<String>,
    ) {
        let owned = &fixture.runtime.owned;
        let mut follow_ups = WorkflowPromptDispatches::default();
        let attempts = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while tokio::time::Instant::now() < attempts {
            follow_ups.extend(owned.reap_structured_prompt_jobs());
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(
            owned
                .operational_history_store
                .load_prompt_settlement_event(&fixture.session_id, agent_id, prompt_id)
                .unwrap()
                .is_none(),
            "the turn's outcome waits for storage"
        );
        assert_eq!(
            stored_prompt_state(fixture, agent_id)["ended_turn"]["prompt"]["id"].as_str(),
            Some(prompt_id),
            "the stored state still carries the turn's settlement"
        );
        assert!(
            follow_ups.project_queue_promotions.is_empty(),
            "nothing is promoted before the turn is settled"
        );
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert_eq!(
            owned
                .prompt_state_owner
                .activate_next_queued_prompt_for_dispatch(&session, agent_id, None)
                .unwrap()
                .map(|prompt| prompt.id().to_string()),
            None,
            "the agent's queue waits for the turn's outcome"
        );
        assert_eq!(
            owned
                .prompt_state_owner
                .peek_next_queued_prompt(&session, agent_id)
                .map(|prompt| prompt.id().to_string()),
            *next_id,
            "the accepted prompt is still queued"
        );
    }

    /// The retry recorded the refusal once, promoted the queue once, and the head may start now.
    async fn assert_settled_once_then_promoted(
        fixture: &WorkflowFailureFixture,
        agent_id: &str,
        prompt_id: &str,
        next_id: &Option<String>,
        follow_ups: WorkflowPromptDispatches,
    ) {
        assert_eq!(
            recorded_settlement_status(fixture, agent_id, prompt_id)
                .await
                .as_deref(),
            Some(crate::git_observer::CompletedTurnSettlementStatus::Failed.as_str()),
            "the turn ends with the refusal"
        );
        assert_eq!(settlement_event_count(fixture, agent_id, prompt_id), 1);
        assert_eq!(
            follow_ups.project_queue_promotions,
            vec![(fixture.session_id.clone(), agent_id.to_string())],
            "the ended turn's queue is promoted once, after its outcome"
        );
        let owned = &fixture.runtime.owned;
        assert!(
            stored_prompt_state(fixture, agent_id)
                .get("ended_turn")
                .is_none(),
            "a later start does not settle the turn again"
        );
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert_eq!(
            owned
                .prompt_state_owner
                .activate_next_queued_prompt_for_dispatch(&session, agent_id, None)
                .unwrap()
                .map(|prompt| prompt.id().to_string()),
            *next_id,
            "the queue head starts once the turn is settled"
        );
    }

    /// Fails every history write of `prompt_id`'s settlement until the returned connection drops
    /// the trigger.
    fn install_settlement_history_failure(
        fixture: &WorkflowFailureFixture,
        prompt_id: &str,
    ) -> rusqlite::Connection {
        let connection =
            rusqlite::Connection::open(fixture.runtime.owned.operational_history_store.path())
                .expect("history database should open for failure injection");
        connection
            .execute_batch(&format!(
                "CREATE TRIGGER fail_settlement_history
                 BEFORE INSERT ON history_events
                 WHEN NEW.prompt_id = '{prompt_id}'
                   AND json_extract(NEW.event_json, '$.metadata.{}') IS NOT NULL
                 BEGIN
                   SELECT RAISE(ABORT, 'injected settlement history append');
                 END;",
                crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY
            ))
            .expect("settlement history failure trigger should install");
        connection
    }

    // #1849 (lead, after r8x): the refused step's failure commits and releases its workspace
    // claim in the first pass, whose turn removal then fails. A second workflow refused for that
    // claim starts through the kernel's contended-claim wake, and the retried settlement still
    // ends the turn.
    #[tokio::test]
    async fn a_workflow_blocked_on_a_refused_steps_claim_starts_when_its_settlement_is_retried() {
        let fixture = running_workflow_fixture("refusal-removal-blocked").await;
        let owned = &fixture.runtime.owned;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, _, run_id) = step_dispatched_onto_gone_codex_thread(&fixture, false).await;
        let (workflow_id, endpoint_id) = {
            let mut app = fixture.runtime.app.lock().await;
            // Another agent on the step's worktree, so its node needs the step's claim.
            let waiting_agent = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    crate::agent::CreateAgentRequest::new(&fixture.session_id, "dev-stub")
                        .with_alias("waits-for-the-worktree")
                        .with_worktree(fixture._worktree.0.to_string_lossy().into_owned()),
                )
                .expect("a second agent on the worktree should spawn");
            let workflow = app
                .sessions_mut()
                .create_workflow(&fixture.session_id, Some("blocked-behind".to_string()))
                .expect("the second workflow should create");
            let node = app
                .sessions_mut()
                .add_workflow_node(&fixture.session_id, workflow.id(), waiting_agent.id())
                .expect("its node should create");
            let endpoint = app
                .sessions_mut()
                .create_workflow_endpoint(
                    &fixture.session_id,
                    workflow.id(),
                    node.id(),
                    Some("entry".to_string()),
                )
                .expect("its endpoint should create");
            (workflow.id().to_string(), endpoint.id().to_string())
        };
        let (outcome, _) = owned
            .workflow_enqueue_prompt_and_maybe_start(
                &fixture.session_id,
                &workflow_id,
                &endpoint_id,
                Some("waits for the step's worktree".to_string()),
                None,
                None,
            )
            .expect("the second workflow is accepted");
        let crate::app::workflow_runtime::WorkflowLaunchOutcome::Started {
            workflow_run: blocked_run,
            ..
        } = outcome
        else {
            panic!("the second workflow should start its run")
        };
        assert_eq!(
            blocked_run.node_runs()[0].status(),
            crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim,
            "the second workflow waits for the step's claim"
        );
        let retries = tokio::spawn({
            let runtime = fixture.runtime.clone();
            async move { runtime.run_contended_claim_retries().await }
        });

        let connection = install_turn_removal_failure(&fixture, &agent_id);
        push_resume_refusal(&fixture, &run_id, &prompt_id);
        owned.reap_structured_prompt_jobs();
        assert!(
            owned.prompt_workspace_claims.contains(&fixture.claim_id),
            "a turn whose end is not written keeps its step's claim"
        );
        assert_eq!(
            admitted_step(&fixture).id(),
            prompt_id,
            "the turn is still its agent's"
        );
        connection
            .execute_batch("DROP TRIGGER fail_turn_removal_append;")
            .expect("turn removal failure trigger should clear");
        retry_settlement_until_turn_ends(&fixture, &agent_id).await;
        let started = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while !owned
                .workflow_entry_intent(&fixture.session_id, blocked_run.id())
                .unwrap()
                .is_some_and(|intent| intent.submitted)
            {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await;
        retries.abort();
        assert!(
            started.is_ok(),
            "the workflow blocked on the step's claim starts once that claim is released"
        );
        assert_refused_workflow_step_failed(
            &fixture,
            &agent_id,
            "no rollout found for thread id stale-thread",
        );
    }

    #[tokio::test]
    async fn interrupted_workflow_survives_dispatch_failure_cases() {
        {
            eprintln!("case: paused_workflow_survives_late_provider_dispatch_failure");
            assert_interrupted_workflow_survives_dispatch_failure(true).await;
        }
        {
            eprintln!("case: stopped_workflow_survives_late_provider_dispatch_failure");
            assert_interrupted_workflow_survives_dispatch_failure(false).await;
        }
    }

    async fn assert_interrupted_workflow_survives_dispatch_failure(pause: bool) {
        let fixture = running_workflow_fixture(if pause {
            "paused-dispatch-failure"
        } else {
            "stopped-dispatch-failure"
        })
        .await;
        {
            let mut sessions = fixture.runtime.owned.session_store.write();
            if pause {
                sessions.pause_workflow_run(&fixture.session_id, &fixture.workflow_run_id)
            } else {
                sessions.cancel_workflow_run(&fixture.session_id, &fixture.workflow_run_id)
            }
            .expect("user interrupt should commit");
        }
        fixture
            .runtime
            .owned
            .workflow_fail_provider_prompt_without_queue_advance(
                &fixture.session_id,
                &fixture.prompt,
                None,
                "Provider prompt dispatch failed: prompt cancelled during provider startup",
            )
            .expect("late dispatch settlement should acknowledge the interrupt");
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .expect("session should remain available");
        let run = session
            .workflow_run(&fixture.workflow_run_id)
            .expect("interrupted workflow should remain available");
        assert_eq!(
            run.status(),
            if pause {
                crate::session::WorkflowRunStatus::Paused
            } else {
                crate::session::WorkflowRunStatus::Stopped
            }
        );
        assert!(
            run.failure_events().is_empty(),
            "an intentional interrupt must not become a provider failure"
        );
        assert!(
            !fixture
                .runtime
                .owned
                .prompt_workspace_claims
                .contains(&fixture.claim_id),
            "settlement must release this run's workspace claim"
        );
    }

    fn install_workflow_append_failure(
        fixture: &WorkflowFailureFixture,
        reason: &str,
    ) -> rusqlite::Connection {
        let connection =
            rusqlite::Connection::open(fixture.runtime.owned.durable_state_store.path())
                .expect("durable database should open for failure injection");
        connection
            .execute_batch(&format!(
                "CREATE TRIGGER fail_workflow_prompt_failure_append
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'workflow.runtime.updated'
                   AND json_extract(NEW.payload_json, '$.reason') = '{reason}'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected workflow prompt failure append');
                 END;"
            ))
            .expect("workflow prompt failure trigger should install");
        connection
    }

    fn assert_failed_transition_remains_retryable(
        fixture: &WorkflowFailureFixture,
        projection_sequence: u64,
        activity_sequence: u64,
        notice_count: usize,
    ) {
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .expect("session should remain available");
        let workflow_run = session
            .workflow_run(&fixture.workflow_run_id)
            .expect("failed append must retain the workflow run");
        assert_eq!(
            workflow_run.status(),
            crate::session::WorkflowRunStatus::Running
        );
        assert_eq!(
            workflow_run
                .node_runs()
                .iter()
                .find(|node| node.id() == fixture.workflow_node_run_id.as_str())
                .expect("workflow node should remain available")
                .status(),
            crate::session::WorkflowNodeRunStatus::Running
        );
        assert!(workflow_run.failure_events().is_empty());
        assert!(fixture
            .runtime
            .owned
            .prompt_workspace_claims
            .contains(&fixture.claim_id));
        assert_eq!(
            fixture.runtime.owned.session_projection.change_sequence(),
            projection_sequence,
            "a rejected workflow transition must not publish a terminal projection"
        );
        assert_eq!(
            fixture
                .runtime
                .owned
                .session_projection
                .get(&fixture.session_id)
                .expect("baseline projection should remain available")
                .workflow_run(&fixture.workflow_run_id)
                .expect("projected workflow should remain active")
                .status(),
            crate::session::WorkflowRunStatus::Running
        );
        assert_eq!(
            fixture.runtime.managed_activity_change_sequence(),
            activity_sequence,
            "a rejected workflow transition must not publish activity"
        );
        assert_eq!(
            fixture.runtime.owned.terminal_stream.notice_records().len(),
            notice_count,
            "a rejected workflow transition must not emit its failure notice"
        );
        let later_projection = fixture
            .runtime
            .owned
            .session_snapshot(&fixture.session_id)
            .expect("a later session projection should succeed");
        assert_eq!(
            later_projection
                .workflow_run(&fixture.workflow_run_id)
                .expect("later projection should retain the workflow run")
                .status(),
            crate::session::WorkflowRunStatus::Running,
            "a later snapshot must not leak the rejected terminal transition"
        );
        assert_eq!(
            fixture.runtime.owned.session_projection.change_sequence(),
            projection_sequence
        );
    }

    fn committed_workflow_event_count(fixture: &WorkflowFailureFixture, reason: &str) -> usize {
        fixture
            .runtime
            .owned
            .durable_state_store
            .load_events_by_kind("workflow.runtime.updated")
            .expect("workflow events should load")
            .into_iter()
            .filter(|event| event.payload["reason"] == reason)
            .count()
    }

    #[tokio::test]
    async fn workflow_cancellation_append_failure_retains_run_claim_and_notice_for_retry() {
        let mut fixture = running_workflow_fixture("cancel-append-retry").await;
        fixture
            .runtime
            .app
            .lock()
            .await
            .prompt_owner_submit_prepared_prompt(&fixture.session_id, fixture.prompt.clone(), false)
            .unwrap();
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        fixture.prompt = fixture
            .runtime
            .owned
            .prompt_state_owner
            .begin_cancelling_active_prompt(&session, fixture.prompt.target_agent_id())
            .unwrap();
        fixture
            .runtime
            .owned
            .mirror_prompt_owner_agent_state(&fixture.session_id, fixture.prompt.target_agent_id())
            .unwrap();
        let projection_sequence = fixture.runtime.owned.session_projection.change_sequence();
        let activity_sequence = fixture.runtime.managed_activity_change_sequence();
        let notice_count = fixture.runtime.owned.terminal_stream.notice_records().len();
        let connection = install_workflow_append_failure(&fixture, "workflow_prompt_cancelled");

        let error = fixture
            .runtime
            .owned
            .workflow_cancel_prompt(&fixture.session_id, &fixture.prompt)
            .expect_err("failed append must reject workflow cancellation");
        assert!(
            error
                .to_string()
                .contains("injected workflow prompt failure append"),
            "{error}"
        );
        assert_failed_transition_remains_retryable(
            &fixture,
            projection_sequence,
            activity_sequence,
            notice_count,
        );
        assert!(fixture
            .runtime
            .owned
            .terminal_stream
            .drain_workflow_run_updates(&fixture.session_id, &fixture.attachment_id)
            .is_empty());
        assert_eq!(
            committed_workflow_event_count(&fixture, "workflow_prompt_cancelled"),
            0
        );

        connection
            .execute_batch("DROP TRIGGER fail_workflow_prompt_failure_append;")
            .expect("failure trigger should clear");
        fixture
            .runtime
            .owned
            .workflow_cancel_prompt(&fixture.session_id, &fixture.prompt)
            .expect("retained cancellation should retry after storage recovery");
        assert!(!fixture
            .runtime
            .owned
            .prompt_workspace_claims
            .contains(&fixture.claim_id));
        assert_eq!(
            fixture.runtime.owned.terminal_stream.notice_records().len(),
            notice_count + 1
        );
        assert_eq!(
            committed_workflow_event_count(&fixture, "workflow_prompt_cancelled"),
            1
        );
        let durable_run = fixture
            .runtime
            .owned
            .durable_state_store
            .resolve_workflow_run(
                &fixture.host_daemon_id,
                &fixture.session_id,
                &fixture.workflow_run_id,
            )
            .expect("durable workflow run should load")
            .expect("durable workflow run should exist");
        assert_eq!(
            durable_run.status(),
            crate::session::WorkflowRunStatus::Stopped
        );
    }

    #[tokio::test]
    async fn workflow_provider_failure_append_failure_retains_run_claim_and_notice_for_retry() {
        let fixture = running_workflow_fixture("provider-failure-append-retry").await;
        let projection_sequence = fixture.runtime.owned.session_projection.change_sequence();
        let activity_sequence = fixture.runtime.managed_activity_change_sequence();
        let notice_count = fixture.runtime.owned.terminal_stream.notice_records().len();
        let connection =
            install_workflow_append_failure(&fixture, "workflow_provider_prompt_failed");

        let error = fixture
            .runtime
            .owned
            .workflow_fail_provider_prompt_without_queue_advance(
                &fixture.session_id,
                &fixture.prompt,
                None,
                "provider unavailable",
            )
            .expect_err("failed append must reject workflow provider failure");
        assert!(
            error
                .to_string()
                .contains("injected workflow prompt failure append"),
            "{error}"
        );
        assert_failed_transition_remains_retryable(
            &fixture,
            projection_sequence,
            activity_sequence,
            notice_count,
        );
        assert!(fixture
            .runtime
            .owned
            .terminal_stream
            .drain_workflow_run_updates(&fixture.session_id, &fixture.attachment_id)
            .is_empty());
        assert_eq!(
            committed_workflow_event_count(&fixture, "workflow_provider_prompt_failed"),
            0
        );

        connection
            .execute_batch("DROP TRIGGER fail_workflow_prompt_failure_append;")
            .expect("failure trigger should clear");
        assert!(fixture
            .runtime
            .owned
            .workflow_fail_provider_prompt_without_queue_advance(
                &fixture.session_id,
                &fixture.prompt,
                None,
                "provider unavailable",
            )
            .expect("retained provider failure should retry after storage recovery"));
        assert!(!fixture
            .runtime
            .owned
            .prompt_workspace_claims
            .contains(&fixture.claim_id));
        assert_eq!(
            fixture.runtime.owned.terminal_stream.notice_records().len(),
            notice_count + 1
        );
        assert_eq!(
            committed_workflow_event_count(&fixture, "workflow_provider_prompt_failed"),
            1
        );
        let durable_run = fixture
            .runtime
            .owned
            .durable_state_store
            .resolve_workflow_run(
                &fixture.host_daemon_id,
                &fixture.session_id,
                &fixture.workflow_run_id,
            )
            .expect("durable workflow run should load")
            .expect("durable workflow run should exist");
        assert_eq!(
            durable_run.status(),
            crate::session::WorkflowRunStatus::Failed
        );
    }

    #[tokio::test]
    async fn workflow_provider_failure_persists_terminal_run_state_for_restart() {
        let worktree = TestWorktree(crate::test_support::test_workspace_root().join(format!(
            "chariox-workflow-failure-{}-{:032x}",
            std::process::id(),
            rand::random::<u128>()
        )));
        std::fs::create_dir_all(&worktree.0).expect("workflow test worktree should exist");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(
                CreateSessionRequest::new(
                    "workspace-workflow-failure",
                    worktree.0.to_string_lossy(),
                )
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
            )
            .expect("session should create");
        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("failure-test".to_string()))
            .expect("workflow should create");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent.id())
            .expect("node should create");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("endpoint should create");
        let workflow_run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("fail visibly".to_string()),
            )
            .expect("workflow run should create");
        let node_run_id = workflow_run.node_runs()[0].id().to_string();
        let prompt = PromptQueueItem::new(
            "prompt-failure",
            "attachment-failure",
            agent.id(),
            "fail visibly",
            PromptStatus::Running,
        )
        .with_workflow_context(workflow_run.id(), &node_run_id);
        app.sessions_mut()
            .enqueue_workflow_prompt(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("review the next exact revision".to_string()),
                None,
                crate::session::WorkflowQueuedPromptSource::Manual,
                None,
            )
            .expect("a subsequent workflow invocation should queue");
        let session_id = session.id().to_string();
        let workflow_run_id = workflow_run.id().to_string();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let activity_lock = Arc::clone(&runtime.owned.managed_activity_mutation_lock);
        super::super::workflow_completion_owned_state::
            set_before_workflow_activity_persistence_hook(move || {
                assert!(matches!(
                    activity_lock.try_lock(),
                    Err(std::sync::TryLockError::WouldBlock)
                ));
            });

        let dispatches = runtime
            .owned
            .workflow_fail_provider_prompt(&session_id, &prompt, None, "provider unavailable")
            .expect("provider failure should settle workflow");
        assert!(
            !dispatches.is_empty(),
            "the failure transition must return the queued invocation's provider launch to its runtime caller: local={}, remote={}, starting_runs={}, starting_meta={}, admitted={}",
            dispatches.local.len(),
            dispatches.remote.len(),
            dispatches.starting_provider_runs.len(),
            dispatches.starting_metaagent_tasks.len(),
            dispatches.admitted_workflow_prompt,
        );
        assert_eq!(dispatches.starting_provider_runs.len(), 1);

        runtime
            .owned
            .durable_state_store
            .load_events_by_kind("workflow.runtime.updated")
            .expect("durable workflow events should load")
            .into_iter()
            .rev()
            .find(|event| {
                event.subject_id.as_deref() == Some(session_id.as_str())
                    && event
                        .payload
                        .get("reason")
                        .and_then(serde_json::Value::as_str)
                        == Some("workflow_provider_prompt_failed")
            })
            .expect("workflow provider failure should persist a bounded transition");
        let durable_run = runtime
            .owned
            .durable_state_store
            .resolve_workflow_run(session.host_daemon_id(), &session_id, &workflow_run_id)
            .expect("durable workflow run should load")
            .expect("durable workflow run should exist");
        assert_eq!(
            durable_run.status(),
            crate::session::WorkflowRunStatus::Failed,
        );
        // Row 723 C4: no provider run served this step, so none is named.
        assert_eq!(durable_run.node_runs()[0].ran_on(), None);
    }

    /// The step as the Room admitted it.
    fn admitted_step(fixture: &WorkflowFailureFixture) -> PromptQueueItem {
        let room = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        fixture
            .runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&room, fixture.prompt.target_agent_id())
            .expect("the step is the agent's active prompt")
    }

    /// The agent's step is the active prompt of its Room, and it has a task of its own.
    async fn running_step_task(
        fixture: &WorkflowFailureFixture,
    ) -> crate::durable_state::agent_lifecycle::AgentTaskExecution {
        use crate::durable_state::agent_lifecycle::Operation;
        {
            let mut app = fixture.runtime.app.lock().await;
            app.prompt_owner_submit_prepared_prompt(
                &fixture.session_id,
                fixture.prompt.clone(),
                false,
            )
            .expect("the step is admitted");
        }
        assert!(
            admitted_step(fixture).workflow_run_id().is_some(),
            "the step is a workflow step"
        );
        let store = &fixture.runtime.owned.durable_state_store;
        store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: fixture.session_id.clone(),
                agent: fixture.prompt.target_agent_id().into(),
                prompt: admitted_step(fixture).id().into(),
                run: None,
                now: 1,
            })
            .expect("the step has a task");
        store
            .agent_tasks(Some(&fixture.session_id), None)
            .unwrap()
            .pop()
            .expect("the task exists")
    }

    fn run_json(fixture: &WorkflowFailureFixture) -> serde_json::Value {
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        serde_json::to_value(session.workflow_run(&fixture.workflow_run_id).unwrap()).unwrap()
    }

    // A run's agent that blocks needs someone, but it raises no card and shows no Blocked row:
    // the run fails with the agent's own reason and the person is told through the run.
    #[tokio::test]
    async fn a_blocked_step_ends_the_run_without_a_card() {
        use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome};
        let fixture = running_workflow_fixture("blocked-step").await;
        let task = running_step_task(&fixture).await;
        let Outcome::Task(blocked) = fixture
            .runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::BlockForQuestion {
                task: task.task_id.clone(),
                prompt: task.prompt_id.clone(),
                reason: "Which branch should I release from?".into(),
                reply: None,
            })
            .unwrap()
        else {
            panic!("a task");
        };
        assert!(
            fixture.runtime.owned.run_prompt_of_task(&blocked).is_some(),
            "the blocked task belongs to the step: {blocked:?}"
        );
        fixture
            .runtime
            .ensure_task_owner_interaction(blocked)
            .await
            .unwrap();

        let session = fixture
            .runtime
            .owned
            .session_snapshot(&fixture.session_id)
            .unwrap();
        assert!(
            session.active_interactions().is_empty(),
            "no card: {:?}",
            session.active_interactions()
        );
        assert!(
            session
                .agent_tasks()
                .iter()
                .all(|task| task.state != ExecutionState::Blocked),
            "no Blocked row: {:?}",
            session.agent_tasks()
        );
        let run = run_json(&fixture);
        assert_eq!(run["status"], "Failed");
        assert_eq!(run["failure_events"][0]["kind"], "step_needs_help");
        assert_eq!(
            run["failure_events"][0]["message"],
            "Which branch should I release from?"
        );
        assert_eq!(run["attention"], true);
        assert_eq!(run["number"], 1);
        assert_eq!(
            run["outcome"],
            serde_json::json!({"kind": "failed", "reason": "step_needs_help", "detail": "Which branch should I release from?"})
        );
        let cancelled = fixture
            .runtime
            .owned
            .durable_state_store
            .agent_task(&task.task_id)
            .unwrap()
            .unwrap();
        assert_eq!(cancelled.state, ExecutionState::Cancelled);
        assert!(!cancelled.stopped_by_owner(), "the agent's own stop");
    }

    // The same step asking for a permission is refused at once and ends the run.
    #[tokio::test]
    async fn a_permission_asked_by_a_step_is_refused_and_ends_the_run() {
        let fixture = running_workflow_fixture("permission-step").await;
        running_step_task(&fixture).await;
        let agent_id = fixture.prompt.target_agent_id().to_owned();
        let interaction = crate::session::RuntimeInteraction::new(
            "permission-1",
            &agent_id,
            crate::session::RuntimeInteractionKind::Permission,
            crate::session::RuntimeInteractionLevel::Warning,
            Some("Bash".into()),
            "Run `git push`?",
            Vec::<crate::session::RuntimeInteractionChoice>::new(),
            None,
            Some(300),
            None,
        );
        let answer = fixture
            .runtime
            .create_runtime_interaction_with_forwarding(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                &fixture.session_id,
                interaction,
                None,
            )
            .await
            .unwrap()
            .await
            .unwrap();
        assert_eq!(
            answer.status, "timed_out",
            "the provider is refused at once"
        );
        let session = fixture
            .runtime
            .owned
            .session_snapshot(&fixture.session_id)
            .unwrap();
        assert!(session.active_interactions().is_empty());
        let run = run_json(&fixture);
        assert_eq!(run["status"], "Failed");
        assert_eq!(run["failure_events"][0]["kind"], "step_needs_help");
        assert_eq!(
            run["failure_events"][0]["message"],
            "needs permission: Bash"
        );
    }

    // An agent outside any run keeps its card: only workflow steps stop raising them.
    #[tokio::test]
    async fn an_agent_outside_a_run_keeps_its_permission_card() {
        let fixture = running_workflow_fixture("card-outside-run").await;
        let other = {
            let mut app = fixture.runtime.app.lock().await;
            let other = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    crate::agent::CreateAgentRequest::new(&fixture.session_id, "dev-stub")
                        .with_alias("outsider"),
                )
                .unwrap();
            app.prompt_owner_submit_prepared_prompt(
                &fixture.session_id,
                PromptQueueItem::new(
                    "ordinary",
                    &fixture.attachment_id,
                    other.id(),
                    "ordinary turn",
                    PromptStatus::Queued,
                ),
                false,
            )
            .unwrap();
            other
        };
        let interaction = crate::session::RuntimeInteraction::new(
            "permission-2",
            other.id(),
            crate::session::RuntimeInteractionKind::Permission,
            crate::session::RuntimeInteractionLevel::Warning,
            Some("Bash".into()),
            "Run `git push`?",
            Vec::<crate::session::RuntimeInteractionChoice>::new(),
            None,
            Some(300),
            None,
        );
        let _pending = fixture
            .runtime
            .create_runtime_interaction_with_forwarding(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                &fixture.session_id,
                interaction,
                None,
            )
            .await
            .unwrap();
        let session = fixture
            .runtime
            .owned
            .session_snapshot(&fixture.session_id)
            .unwrap();
        assert_eq!(session.active_interactions().len(), 1, "the card stays");
        assert_eq!(run_json(&fixture)["status"], "Running");
    }

    /// An agent of the Room that answers for the fixture's workflow.
    async fn make_responsible(fixture: &WorkflowFailureFixture) -> crate::agent::AgentInstance {
        let responder = {
            let mut app = fixture.runtime.app.lock().await;
            crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(
                    crate::agent::CreateAgentRequest::new(&fixture.session_id, "dev-stub")
                        .with_alias("responder"),
                )
                .unwrap()
        };
        fixture
            .runtime
            .owned
            .persist_workflow_runtime_session(&fixture.session_id, "workflow_saved")
            .unwrap();
        let room = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let workflow = room.workflows()[0].clone();
        fixture
            .runtime
            .change_workflow_responsible(
                &room,
                &workflow,
                crate::local::WorkflowResponsibleTarget::Agent {
                    kernel_id: fixture.host_daemon_id.clone(),
                    room_id: fixture.session_id.clone(),
                    agent_id: responder.id().into(),
                },
                None,
                true,
            )
            .await
            .unwrap();
        responder
    }

    /// Every prompt text the agent holds, running or queued.
    fn prompts_of(fixture: &WorkflowFailureFixture, agent: &str) -> Vec<String> {
        let room = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        room.active_prompt_for_agent(agent)
            .into_iter()
            .chain(room.queued_prompts_for_agent(agent).into_iter().flatten())
            .map(|prompt| prompt.prompt().to_owned())
            .collect()
    }

    async fn pump_notifications(fixture: &WorkflowFailureFixture) {
        for _ in 0..3 {
            fixture.runtime.owned.route_workflow_notifications();
            fixture.runtime.route_agent_notifications().await;
        }
    }

    // The run's needs reach its responsible agent as one prompt of its own Room, written by the
    // kernel from the typed outcome; nothing the run produced is quoted into it.
    #[tokio::test]
    async fn a_run_that_needs_help_puts_one_prompt_in_its_responsible_agents_room() {
        use crate::durable_state::agent_lifecycle::{Operation, Outcome};
        let fixture = running_workflow_fixture("responsible-prompt").await;
        let responder = make_responsible(&fixture).await;
        let task = running_step_task(&fixture).await;
        let Outcome::Task(blocked) = fixture
            .runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::BlockForQuestion {
                prompt: task.prompt_id.clone(),
                task: task.task_id,
                reason: "resend the diff".into(),
                reply: None,
            })
            .unwrap()
        else {
            panic!("a task");
        };
        fixture
            .runtime
            .ensure_task_owner_interaction(blocked)
            .await
            .unwrap();
        pump_notifications(&fixture).await;
        pump_notifications(&fixture).await;

        let prompts = prompts_of(&fixture, responder.id());
        assert_eq!(prompts.len(), 1, "{prompts:?}");
        assert!(
            prompts[0].starts_with(&format!("workflow-responsible-prompt · Run #1 ({}) failed — a step needs help: resend the diff. You are responsible for this workflow.", fixture.workflow_run_id)),
            "{}",
            prompts[0]
        );
        assert!(
            !prompts[0].contains("run responsible-prompt"),
            "the run's own input is not quoted: {}",
            prompts[0]
        );
        // The person, not responsible, is not alerted twice over: the agent's workflow raises no
        // owner alert.
        let session = fixture
            .runtime
            .owned
            .session_snapshot(&fixture.session_id)
            .unwrap();
        assert!(session.active_interactions().is_empty());
    }

    // A run held on a provider limit reaches the responsible once, however often it is saved.
    #[tokio::test]
    async fn a_run_waiting_on_a_provider_limit_reaches_its_responsible_once() {
        let fixture = running_workflow_fixture("responsible-wait").await;
        let responder = make_responsible(&fixture).await;
        let room = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let workflow = room.workflows()[0].clone();
        let run = {
            let app = fixture.runtime.app.lock().await;
            let run = app
                .sessions_mut()
                .invoke_workflow_endpoint(
                    &fixture.session_id,
                    workflow.id(),
                    workflow.endpoints()[0].id(),
                    Some("again".into()),
                )
                .unwrap();
            run
        };
        fixture
            .runtime
            .owned
            .session_store
            .write()
            .hold_workflow_node_run(
                &fixture.session_id,
                run.id(),
                run.node_runs()[0].id(),
                crate::session::WorkflowNodeWaitingReason::ProviderProfileUsageExhausted,
            )
            .unwrap();
        for _ in 0..2 {
            fixture
                .runtime
                .owned
                .persist_workflow_runtime_session(&fixture.session_id, "workflow_entry_waiting")
                .unwrap();
        }
        pump_notifications(&fixture).await;
        pump_notifications(&fixture).await;

        let prompts = prompts_of(&fixture, responder.id());
        assert_eq!(prompts.len(), 1, "{prompts:?}");
        assert!(
            prompts[0].starts_with(&format!(
                "workflow-responsible-wait · Run #2 ({}) is waiting on a provider usage limit.",
                run.id()
            )),
            "{}",
            prompts[0]
        );
    }

    /// Every prompt id the agent has, active or queued, on the Room and in its owner.
    fn agent_prompt_ids(fixture: &WorkflowFailureFixture, agent_id: &str) -> Vec<String> {
        let owned = &fixture.runtime.owned;
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let (active, queued) = owned.prompt_state_owner.state_parts(&session, agent_id);
        let mut ids = active
            .iter()
            .chain(queued.iter())
            .map(|prompt| prompt.id().to_string())
            .collect::<Vec<_>>();
        ids.extend(
            session
                .active_prompt_for_agent(agent_id)
                .into_iter()
                .chain(
                    session
                        .queued_prompts_for_agent(agent_id)
                        .into_iter()
                        .flatten(),
                )
                .map(|prompt| format!("room:{}", prompt.id())),
        );
        ids
    }

    /// Stores the running workflow, as its start would, so a restart still has its step.
    fn store_running_workflow(fixture: &WorkflowFailureFixture) {
        fixture
            .runtime
            .owned
            .persist_workflow_runtime_session(&fixture.session_id, "workflow_test_started")
            .expect("the running workflow is stored");
    }

    /// Runs the reaper over `window`, so a retry that would settle a turn again gets its chance.
    async fn reaper_passes(fixture: &WorkflowFailureFixture, window: std::time::Duration) {
        let passes = tokio::time::Instant::now() + window;
        while tokio::time::Instant::now() < passes {
            fixture.runtime.owned.reap_structured_prompt_jobs();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    }

    // Review P1 on #1849 (r10e): a prompt state stored while a turn's removal waits for the
    // prompt-state writes (its slot already fenced) does not carry the turn's ended record. The
    // removal's append is then rejected, and after a restart the turn is still active, nothing
    // holds it and nothing announced its end.
    #[tokio::test]
    async fn a_state_stored_while_a_removal_waits_never_carries_its_ended_turn() {
        let fixture = running_workflow_fixture("removal-fence-gap").await;
        let owned = fixture.runtime.owned.clone();
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, _, run_id) = step_dispatched_onto_gone_codex_thread(&fixture, false).await;
        let rejection = install_turn_removal_failure(&fixture, &agent_id);
        // A submission's mirror holds the writes from reading the agent's prompts to storing them.
        let writes = owned.prompt_state_owner.lock_prompt_state_writes();
        let removal = {
            let owned = owned.clone();
            let (session_id, agent_id) = (session_id.clone(), agent_id.clone());
            std::thread::spawn(move || {
                owned.end_active_prompt_only_for_provider_run(
                    &session_id,
                    &agent_id,
                    Some(&run_id),
                    Some(crate::provider::TurnOutcome::settled(
                        crate::git_observer::CompletedTurnSettlementStatus::Failed,
                        None,
                    )),
                )
            })
        };
        let fenced = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !owned.prompt_state_owner.turn_removal_open() {
            assert!(
                std::time::Instant::now() < fenced,
                "the removal fences the slot"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let session = owned.session_store.get_session(&session_id).unwrap();
        owned
            .prompt_state_owner
            .submit_prepared_prompt(
                &session,
                PromptQueueItem::new(
                    format!("accepted-{prompt_id}"),
                    &fixture.attachment_id,
                    &agent_id,
                    "accepted while the removal waits",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("the prompt is accepted");
        let (active, queued) = owned.prompt_state_owner.state_parts(&session, &agent_id);
        let mirrored = owned
            .session_store
            .mirror_agent_prompt_state(&session_id, &agent_id, active, queued)
            .unwrap();
        crate::durable_prompt_state::append_durable_prompt_state_event(
            &owned.durable_state_store,
            &owned.prompt_state_owner,
            &mirrored,
            &agent_id,
        )
        .expect("the submission's state is stored");
        drop(writes);
        assert!(
            removal.join().unwrap().is_err(),
            "the removal's append is rejected"
        );
        rejection
            .execute_batch("DROP TRIGGER fail_turn_removal_append;")
            .expect("turn removal failure trigger should clear");
        drop((rejection, owned));

        let fixture = restarted(fixture).await;
        let owned = &fixture.runtime.owned;
        reaper_passes(&fixture, std::time::Duration::from_secs(1)).await;
        assert!(
            owned
                .prompt_state_owner
                .held_ended_turn(&session_id, &agent_id)
                .is_none(),
            "no stored state holds the ended record of a removal that never committed"
        );
        assert!(
            owned
                .operational_history_store
                .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
                .unwrap()
                .is_none(),
            "nothing announced the turn's end"
        );
        assert_eq!(
            owned
                .session_store
                .get_session(&session_id)
                .unwrap()
                .active_prompt_for_agent(&agent_id)
                .map(|prompt| prompt.id().to_string()),
            Some(prompt_id),
            "the turn is still active after the restart"
        );
    }

    // Review P1 on #1849 (r10e): a workflow step's polling refusal on a gone thread whose step
    // failure cannot be written, then a restart: the step ends failed, the turn ends failed
    // once, and the queue moves on.
    #[tokio::test]
    async fn a_workflow_polling_refusal_whose_step_failure_fails_ends_its_step_after_a_restart() {
        let fixture = running_workflow_fixture("polling-refusal-step-fault").await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, next_id, run_id) =
            step_dispatched_onto_gone_codex_thread(&fixture, true).await;
        let next_id = next_id.expect("a prompt waits behind the step");
        store_running_workflow(&fixture);
        let fault = install_workflow_append_failure(&fixture, "workflow_provider_prompt_failed");
        refuse_polling_on_gone_thread(&fixture, &run_id, &prompt_id).await;
        assert_ne!(
            workflow_step_status(&fixture),
            Some(crate::session::WorkflowNodeRunStatus::Failed),
            "the step's failure is not written yet"
        );
        fault
            .execute_batch("DROP TRIGGER fail_workflow_prompt_failure_append;")
            .expect("workflow failure trigger should clear");
        drop(fault);

        let fixture = restarted(fixture).await;
        let _recovery = fixture.runtime.spawn_durable_restart_recovery();
        settled_by_retry(&fixture, &agent_id, &prompt_id).await;
        reaper_passes(&fixture, std::time::Duration::from_millis(300)).await;
        assert_eq!(
            workflow_step_status(&fixture),
            Some(crate::session::WorkflowNodeRunStatus::Failed),
            "the step ends failed after the restart"
        );
        assert_eq!(settlement_event_count(&fixture, &agent_id, &prompt_id), 1);
        assert_eq!(
            recorded_settlement_status(&fixture, &agent_id, &prompt_id)
                .await
                .as_deref(),
            Some(crate::git_observer::CompletedTurnSettlementStatus::Failed.as_str()),
            "the turn ends failed"
        );
        let ids = agent_prompt_ids(&fixture, &agent_id);
        assert!(
            !ids.iter()
                .any(|id| id.trim_start_matches("room:") == prompt_id),
            "{ids:?}"
        );
        assert_eq!(
            ids.iter().filter(|id| *id == &next_id).count(),
            1,
            "the next prompt waits once, free to start: {ids:?}"
        );
        assert!(fixture
            .runtime
            .owned
            .prompt_state_owner
            .held_ended_turn(&fixture.session_id, &agent_id)
            .is_none());
    }

    /// Codex's running server refuses the step's turn listing because its thread lost its
    /// rollout (a polling refusal on a gone thread).
    async fn refuse_polling_on_gone_thread(
        fixture: &WorkflowFailureFixture,
        run_id: &str,
        prompt_id: &str,
    ) {
        let _ = fixture
            .runtime
            .settle_repeated_structured_poll_failure_if_matches(
                &fixture.session_id,
                run_id,
                Some(prompt_id),
                &crate::error::DaemonError::ProviderProtocol {
                    provider_run_id: run_id.to_string(),
                    operation: "thread/turns/list",
                    message:
                        "invalid paginated history lineage for stale-thread: missing source rollout"
                            .to_string(),
                },
            )
            .await;
    }

    /// The turn-ending paths the crash table drives.
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum EndingPath {
        /// A person's Stop through the app.
        PersonStop,
        /// The kernel's own cancellation of a turn the person's Stop marked.
        OwnedStop,
        /// A failed delivery ended by its stored mark (a workflow step's refusal).
        FailedDelivery,
        /// Codex's running server refuses the thread the step ran on.
        PollingRefusal,
        /// The provider fails the turn locally.
        ProviderFailure,
        /// Codex refuses the resume of the step's dispatch, which blocked the step's task.
        RefusedResume,
    }

    /// The write that fails, so the kernel stops after the write before it.
    #[derive(Debug, Clone, Copy)]
    enum CrashBefore {
        StepEnd(&'static str),
        ThreadRetirement,
        Settlement,
        /// Nothing fails: the kernel stops after the turn's last write.
        Nothing,
    }

    // #1849 (r10e root fix): every turn-ending path, stopped after each durable write it makes
    // and restarted from the store, finishes every part exactly once: the turn ends once with
    // its reason, its workflow step is in the right state, a retired thread stays retired, the
    // queue moves on once and nothing runs again.
    #[tokio::test]
    async fn every_turn_ending_path_stopped_after_each_write_finishes_once_after_a_restart() {
        // The queue may start the next turn after a restart: never with this machine's own tools,
        // which take as long as they take.
        crate::test_support::isolated_env_test!(std::time::Duration::from_secs(600));
        std::env::set_var("CHARIOX_OPENCODE_BIN", "/nonexistent/no-opencode");
        std::env::set_var("CHARIOX_CODEX_BIN", "/nonexistent/no-codex");
        use CrashBefore::*;
        use EndingPath::*;
        const STEP_FAILED: &str = "workflow_provider_prompt_failed";
        let table: [(EndingPath, &[CrashBefore]); 6] = [
            (PersonStop, &[Settlement, Nothing]),
            (
                OwnedStop,
                &[StepEnd("workflow_prompt_cancelled"), Settlement, Nothing],
            ),
            (FailedDelivery, &[StepEnd(STEP_FAILED), Settlement, Nothing]),
            (
                PollingRefusal,
                &[StepEnd(STEP_FAILED), ThreadRetirement, Settlement, Nothing],
            ),
            (
                ProviderFailure,
                &[StepEnd(STEP_FAILED), Settlement, Nothing],
            ),
            (RefusedResume, &[StepEnd(STEP_FAILED), Settlement, Nothing]),
        ];
        for (path, crashes) in table {
            for crash in crashes {
                crash_and_restart(path, *crash).await;
            }
        }
    }

    async fn crash_and_restart(path: EndingPath, crash: CrashBefore) {
        let case = format!("{path:?}/{crash:?}");
        let fixture = running_workflow_fixture(&format!(
            "crash-{}",
            case.replace(['/', '(', ')', '"'], "-").to_lowercase()
        ))
        .await;
        let owned = fixture.runtime.owned.clone();
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, next_id, run_id) =
            step_dispatched_onto_gone_codex_thread(&fixture, true).await;
        let next_id = next_id.expect("a prompt waits behind the step");
        store_running_workflow(&fixture);
        if path == EndingPath::PollingRefusal {
            let app = fixture.runtime.app.lock().await;
            let mut polling_run =
                crate::provider::RuntimeProviderRun::from_control_capability_inference(
                    &run_id,
                    session_id.clone(),
                    Some(agent_id.clone()),
                    "codex".to_string(),
                );
            polling_run.set_resume_state(
                crate::provider::ProviderResumeState::from_codex_thread_id("stale-thread"),
            );
            app.providers_mut().insert_run_for_test(polling_run);
            app.agents
                .set_agent_runtime_profile(
                    &agent_id,
                    "codex",
                    Some("gpt-5.5".to_string()),
                    Some("default".to_string()),
                    crate::provider::ProviderResumeState::from_codex_thread_id("stale-thread"),
                )
                .expect("the agent resumes the stale thread");
        }
        let (fault, trigger) = match crash {
            CrashBefore::StepEnd(reason) => (
                Some(install_workflow_append_failure(&fixture, reason)),
                "fail_workflow_prompt_failure_append",
            ),
            CrashBefore::ThreadRetirement => {
                let connection = rusqlite::Connection::open(owned.durable_state_store.path())
                    .expect("durable database should open for failure injection");
                connection
                    .execute_batch(
                        "CREATE TRIGGER fail_thread_retirement
                         BEFORE INSERT ON durable_state_events
                         WHEN NEW.kind = 'agent.runtime_profile_updated'
                         BEGIN
                           SELECT RAISE(FAIL, 'injected thread retirement failure');
                         END;",
                    )
                    .expect("thread retirement failure trigger should install");
                (Some(connection), "fail_thread_retirement")
            }
            CrashBefore::Settlement => (
                Some(install_settlement_history_failure(&fixture, &prompt_id)),
                "fail_settlement_history",
            ),
            CrashBefore::Nothing => (None, ""),
        };
        let failure = || {
            crate::provider::TurnOutcome::settled(
                crate::git_observer::CompletedTurnSettlementStatus::Failed,
                None,
            )
        };
        // The refusal blocks the step's task.
        let task =
            (path == EndingPath::RefusedResume).then(|| begin_step_task(&fixture, &prompt_id));
        match path {
            EndingPath::PersonStop => {
                let _ = fixture
                    .runtime
                    .app
                    .lock()
                    .await
                    .prompt_owner_cancel_active_prompt_only(&session_id, &agent_id);
            }
            EndingPath::OwnedStop => {
                let session = owned.session_store.get_session(&session_id).unwrap();
                owned
                    .prompt_state_owner
                    .begin_cancelling_prompt_if_matches(&session, &agent_id, Some(&prompt_id))
                    .expect("the person's Stop marks the turn");
                owned
                    .mirror_prompt_owner_agent_state(&session_id, &agent_id)
                    .expect("the Room records the cancelling turn");
                let _ = owned.cancel_active_prompt_only(&session_id, &agent_id);
            }
            EndingPath::FailedDelivery => {
                let _ = owned.settle_failed_local_prompt_without_advance(
                    &session_id,
                    &agent_id,
                    &prompt_id,
                    &run_id,
                    "the step's delivery failed",
                    Some(super::prompt::FailedDeliveryOutcome {
                        failure: failure(),
                        provider_termination: None,
                    }),
                );
            }
            EndingPath::PollingRefusal => {
                refuse_polling_on_gone_thread(&fixture, &run_id, &prompt_id).await;
            }
            EndingPath::ProviderFailure => {
                let _ = fixture
                    .runtime
                    .fail_owned_provider_prompt(
                        &session_id,
                        &run_id,
                        "the provider process crashed",
                        false,
                    )
                    .await;
            }
            EndingPath::RefusedResume => {
                push_resume_refusal(&fixture, &run_id, &prompt_id);
                owned.reap_structured_prompt_jobs();
            }
        }
        if let Some(fault) = fault {
            fault
                .execute_batch(&format!("DROP TRIGGER IF EXISTS {trigger};"))
                .expect("the failure trigger clears");
        }
        drop(owned);

        let fixture = restarted(fixture).await;
        let owned = &fixture.runtime.owned;
        let _recovery = fixture.runtime.spawn_durable_restart_recovery();
        let finishing = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        while owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .unwrap()
            .is_none()
        {
            assert!(
                tokio::time::Instant::now() < finishing,
                "{case}: the turn's end is finished; held {:?}, step {:?}",
                owned
                    .prompt_state_owner
                    .held_ended_turn(&session_id, &agent_id)
                    .map(|held| held.workflow_step),
                workflow_step_status(&fixture)
            );
            owned.reap_structured_prompt_jobs();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        reaper_passes(&fixture, std::time::Duration::from_millis(300)).await;
        let (status, step) = match path {
            // The app's Stop leaves the step to its caller; a restart then finds the step with
            // no turn and stops it.
            EndingPath::PersonStop => (
                crate::git_observer::CompletedTurnSettlementStatus::Cancelled,
                crate::session::WorkflowNodeRunStatus::Stopped,
            ),
            EndingPath::OwnedStop => (
                crate::git_observer::CompletedTurnSettlementStatus::Cancelled,
                crate::session::WorkflowNodeRunStatus::Stopped,
            ),
            _ => (
                crate::git_observer::CompletedTurnSettlementStatus::Failed,
                crate::session::WorkflowNodeRunStatus::Failed,
            ),
        };
        assert_eq!(
            settlement_event_count(&fixture, &agent_id, &prompt_id),
            1,
            "{case}: the turn ends once"
        );
        assert_eq!(
            recorded_settlement_status(&fixture, &agent_id, &prompt_id)
                .await
                .as_deref(),
            Some(status.as_str()),
            "{case}: the turn ends with its reason"
        );
        assert_eq!(
            workflow_step_status(&fixture),
            Some(step),
            "{case}: the step's state"
        );
        if path == EndingPath::PollingRefusal {
            assert_eq!(
                owned
                    .agent_store
                    .get_agent(&agent_id)
                    .unwrap()
                    .provider_resume_state()
                    .codex_thread_id(),
                None,
                "{case}: the thread stays retired"
            );
        }
        if let Some(task) = task {
            assert_step_task_ended(&fixture, &task, &case);
        }
        assert!(
            owned
                .prompt_state_owner
                .held_ended_turn(&session_id, &agent_id)
                .is_none(),
            "{case}: nothing holds the turn"
        );
        let ids = agent_prompt_ids(&fixture, &agent_id);
        assert!(
            !ids.iter()
                .any(|id| id.trim_start_matches("room:") == prompt_id),
            "{case}: the ended turn does not run again: {ids:?}"
        );
        assert_eq!(
            ids.iter().filter(|id| *id == &next_id).count(),
            1,
            "{case}: the queue moves on once: {ids:?}"
        );
    }

    // L21.1 r9: after a restart the queue started the next turn's provider at once, while the turn
    // before it was still waiting for its settlement.
    #[tokio::test]
    async fn after_a_restart_the_next_turn_starts_once_and_only_after_the_ended_one_is_settled() {
        // Never this machine's own tools: the next turn runs on the stand-in set below.
        crate::test_support::isolated_env_test!();
        std::env::set_var("CHARIOX_OPENCODE_BIN", "/nonexistent/no-opencode");
        std::env::set_var("CHARIOX_CODEX_BIN", "/nonexistent/no-codex");
        let fixture = running_workflow_fixture("restart-queue-order").await;
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, next_id, _) = step_dispatched_onto_gone_codex_thread(&fixture, true).await;
        let next_id = next_id.expect("a prompt waits behind the step");
        store_running_workflow(&fixture);
        let fault = install_settlement_history_failure(&fixture, &prompt_id);
        let _ = fixture
            .runtime
            .app
            .lock()
            .await
            .prompt_owner_cancel_active_prompt_only(&session_id, &agent_id);
        fault
            .execute_batch("DROP TRIGGER IF EXISTS fail_settlement_history;")
            .expect("the failure trigger clears");

        let fixture = restarted(fixture).await;
        // The restart reads the stored agent, so the stand-in is set on the restarted kernel.
        fixture
            .runtime
            .app
            .lock()
            .await
            .agents
            .set_agent_runtime_profile(
                &agent_id,
                "dev-stub",
                Some("dev-stub".to_string()),
                Some("default".to_string()),
                crate::provider::ProviderResumeState::default(),
            )
            .expect("the agent runs on the stand-in provider");
        let owned = &fixture.runtime.owned;
        let agent_runs = || {
            owned
                .provider_store
                .list_runs()
                .into_iter()
                .filter(|run| run.agent_instance_id() == Some(agent_id.as_str()))
                .map(|run| run.id().to_string())
                .collect::<Vec<_>>()
        };
        let settled = || {
            owned
                .operational_history_store
                .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
                .unwrap()
                .is_some()
        };
        let active = || {
            let session = owned.session_store.get_session(&session_id).unwrap();
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
        };
        // Nothing runs the settlement's retry yet, so the turn stays held for the whole recovery.
        let mut recovery = fixture.runtime.spawn_durable_restart_recovery();
        recovery.wait().await;
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        assert!(!settled(), "the ended turn is not settled yet");
        assert_eq!(
            agent_runs(),
            Vec::<String>::new(),
            "no provider starts for the next turn before the ended one is settled"
        );
        // Row 1525: nor when a queued prompt is recovered, or when the task sweep finds it.
        fixture
            .runtime
            .recover_queue_head_after_restart(&session_id, &agent_id)
            .expect("the queue head waits");
        assert_eq!(
            agent_runs(),
            Vec::<String>::new(),
            "a recovered queue head starts no provider before the ended turn is settled"
        );
        assert!(
            fixture
                .runtime
                .advance_project_queued_prompt_after_settlement(&session_id, &agent_id)
                .await
                .is_none(),
            "the queue is not promoted yet"
        );
        assert_eq!(
            agent_runs(),
            Vec::<String>::new(),
            "a promotion starts no provider before the ended turn is settled"
        );
        assert!(
            agent_prompt_ids(&fixture, &agent_id).contains(&next_id),
            "the next prompt still waits"
        );

        let start = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while active().is_none() {
                fixture.runtime.reap_structured_prompt_jobs_and_dispatch();
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(
            start.is_ok(),
            "the settlement starts the queue: settled {}, runs {:?}, prompts {:?}",
            settled(),
            agent_runs(),
            agent_prompt_ids(&fixture, &agent_id)
        );
        assert!(settled(), "the ended turn was settled first");
        let started = active().expect("the next turn runs");
        assert_eq!(started.prompt(), "the next accepted prompt");
        let runs = agent_runs();
        assert_eq!(runs.len(), 1, "one provider run serves the next turn");
        assert_eq!(
            owned.provider_store.get_run(&runs[0]).unwrap().provider(),
            "dev-stub",
            "the next turn runs on the stand-in"
        );

        let passes = tokio::time::Instant::now() + std::time::Duration::from_millis(300);
        while tokio::time::Instant::now() < passes {
            fixture.runtime.reap_structured_prompt_jobs_and_dispatch();
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(agent_runs(), runs, "it starts once");
        let session = owned.session_store.get_session(&session_id).unwrap();
        assert!(
            owned
                .prompt_state_owner
                .peek_next_queued_prompt(&session, &agent_id)
                .is_none(),
            "nothing is left in the queue"
        );
        assert_eq!(settlement_event_count(&fixture, &agent_id, &prompt_id), 1);
        let _ = fixture
            .runtime
            .app
            .lock()
            .await
            .end_agent_provider_run(&session_id, &agent_id);
    }

    /// Gives the admitted step `prompt_id` a working task, in a Room whose agents keep tasks, so
    /// a failed delivery blocks it.
    fn begin_step_task(
        fixture: &WorkflowFailureFixture,
        prompt_id: &str,
    ) -> crate::durable_state::agent_lifecycle::AgentTaskExecution {
        use crate::durable_state::agent_lifecycle::Operation;
        let owned = &fixture.runtime.owned;
        let mut config = owned.config_projection.snapshot();
        config.room_agent_tools = true;
        owned.config_projection.update(config);
        owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: fixture.session_id.clone(),
                agent: fixture.prompt.target_agent_id().into(),
                prompt: prompt_id.into(),
                run: None,
                now: 1,
            })
            .expect("the step has a task");
        owned
            .durable_state_store
            .agent_tasks(Some(&fixture.session_id), None)
            .unwrap()
            .into_iter()
            .find(|task| task.prompt_id == prompt_id)
            .expect("the step's task exists")
    }

    /// The failed step's task ended as the agent's own: no Blocked row waits on a step that ended.
    fn assert_step_task_ended(
        fixture: &WorkflowFailureFixture,
        task: &crate::durable_state::agent_lifecycle::AgentTaskExecution,
        case: &str,
    ) {
        let ended = fixture
            .runtime
            .owned
            .durable_state_store
            .agent_task(&task.task_id)
            .unwrap()
            .expect("the task is kept");
        assert_eq!(
            ended.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
            "{case}: the failed step's task ends, not Blocked"
        );
        assert!(!ended.stopped_by_owner(), "{case}: the agent's own stop");
    }

    // Review P2 on #1849 (r10f): the history write that announces a refused step's turn fails
    // after the turn's removal commits. The settlement's retry finishes the turn, and with it ends
    // the step's task the refusal blocked.
    #[tokio::test]
    async fn a_failed_steps_task_ends_when_the_retry_finishes_its_turn() {
        let fixture = running_workflow_fixture("failed-step-task-retry").await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let (prompt_id, _, run_id) = step_dispatched_onto_gone_codex_thread(&fixture, false).await;
        store_running_workflow(&fixture);
        let task = begin_step_task(&fixture, &prompt_id);
        let fault = install_settlement_history_failure(&fixture, &prompt_id);
        push_resume_refusal(&fixture, &run_id, &prompt_id);
        fixture.runtime.owned.reap_structured_prompt_jobs();
        assert!(
            fixture
                .runtime
                .owned
                .prompt_state_owner
                .held_ended_turn(&fixture.session_id, &agent_id)
                .is_some(),
            "the turn waits for its settlement"
        );
        fault
            .execute_batch("DROP TRIGGER fail_settlement_history;")
            .expect("settlement history failure trigger should clear");
        settled_by_retry(&fixture, &agent_id, &prompt_id).await;
        assert_step_task_ended(&fixture, &task, "retry");
    }

    #[tokio::test]
    async fn row2187_stopping_workflow_run_archives_and_records_update_when_cancelled_prompt_settles(
    ) {
        let fixture = running_workflow_fixture("row2187-cancel-settle").await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let owned = &fixture.runtime.owned;
        {
            let mut app = fixture.runtime.app.lock().await;
            app.prompt_owner_submit_prepared_prompt(
                &fixture.session_id,
                fixture.prompt.clone(),
                false,
            )
            .expect("workflow prompt should start");
        }
        // Stop marks the run Stopped and persists it durably while its active prompt is still
        // running, so archival holds it back until the prompt finishes winding down.
        let archived_before_settlement = {
            let mut sessions = owned.session_store.write();
            sessions
                .cancel_workflow_run(&fixture.session_id, &fixture.workflow_run_id)
                .expect("workflow run should cancel");
            let durable_session = sessions.get_session(&fixture.session_id).unwrap();
            owned
                .durable_state_store
                .persist_workflow_runtime_transition(&durable_session, "workflow_run_cancelled")
                .expect("stopped workflow run should persist");
            sessions
                .archive_terminal_workflow_runs(&fixture.session_id)
                .expect("archival check should succeed")
        };
        assert!(
            archived_before_settlement.is_empty(),
            "terminal run stays in hot session while its active prompt is still unwinding"
        );
        assert!(owned
            .terminal_stream
            .drain_workflow_run_updates(&fixture.session_id, &fixture.attachment_id)
            .is_empty());

        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let cancelling = owned
            .prompt_state_owner
            .begin_cancelling_active_prompt(&session, &agent_id)
            .expect("active prompt should enter cancelling");
        owned
            .finalize_local_prompt_cancellation_with_queued_advance(
                &fixture.session_id,
                &agent_id,
                cancelling.id(),
                None,
            )
            .expect("prompt cancellation should settle");

        assert!(
            owned
                .session_store
                .get_session(&fixture.session_id)
                .unwrap()
                .workflow_run(&fixture.workflow_run_id)
                .is_none(),
            "settled Stopped run must leave the hot session"
        );
        let updates = owned
            .terminal_stream
            .drain_workflow_run_updates(&fixture.session_id, &fixture.attachment_id);
        assert_eq!(updates.len(), 1, "must record exactly one Stopped update");
        assert_eq!(updates[0].id(), fixture.workflow_run_id);
        assert_eq!(
            updates[0].status(),
            crate::session::WorkflowRunStatus::Stopped
        );
        assert!(
            owned
                .archive_and_publish_terminal_workflow_runs(&fixture.session_id)
                .unwrap()
                .is_empty(),
            "re-running archival must not duplicate the terminal update"
        );
    }

    #[tokio::test]
    async fn row2187_stopping_workflow_run_archives_and_records_update_when_failed_prompt_settles()
    {
        let fixture = running_workflow_fixture("row2187-fail-settle").await;
        let agent_id = fixture.prompt.target_agent_id().to_string();
        let owned = &fixture.runtime.owned;
        {
            let mut app = fixture.runtime.app.lock().await;
            app.prompt_owner_submit_prepared_prompt(
                &fixture.session_id,
                fixture.prompt.clone(),
                false,
            )
            .expect("workflow prompt should start");
        }
        {
            let mut sessions = owned.session_store.write();
            sessions
                .cancel_workflow_run(&fixture.session_id, &fixture.workflow_run_id)
                .expect("workflow run should cancel");
            let durable_session = sessions.get_session(&fixture.session_id).unwrap();
            owned
                .durable_state_store
                .persist_workflow_runtime_transition(&durable_session, "workflow_run_cancelled")
                .expect("stopped workflow run should persist");
            assert!(sessions
                .archive_terminal_workflow_runs(&fixture.session_id)
                .unwrap()
                .is_empty());
        }
        // Prompt removal commits first (clearing prompt_runtime), then the failure callback sees
        // the already-Stopped run and must archive and publish its terminal update.
        owned
            .session_store
            .mirror_agent_prompt_state(
                &fixture.session_id,
                &agent_id,
                None,
                std::collections::VecDeque::new(),
            )
            .expect("prompt mirror should clear");
        owned
            .workflow_fail_provider_prompt_without_queue_advance(
                &fixture.session_id,
                &fixture.prompt,
                None,
                "provider aborted during stop",
            )
            .expect("already-stopped failure callback should succeed");

        let updates = owned
            .terminal_stream
            .drain_workflow_run_updates(&fixture.session_id, &fixture.attachment_id);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].id(), fixture.workflow_run_id);
        assert_eq!(
            updates[0].status(),
            crate::session::WorkflowRunStatus::Stopped
        );
    }

    #[tokio::test]
    async fn row2187_stopping_workflow_run_during_post_provider_settlement_archives_when_settling_clears(
    ) {
        let fixture = running_workflow_fixture("row2187-settling-clear").await;
        let owned = &fixture.runtime.owned;
        {
            let mut sessions = owned.session_store.write();
            assert!(sessions
                .mark_workflow_run_settling(&fixture.session_id, &fixture.workflow_run_id)
                .unwrap());
            sessions
                .cancel_workflow_run(&fixture.session_id, &fixture.workflow_run_id)
                .expect("workflow run should cancel while settling");
            let durable_session = sessions.get_session(&fixture.session_id).unwrap();
            owned
                .durable_state_store
                .persist_workflow_runtime_transition(&durable_session, "workflow_run_cancelled")
                .expect("stopped workflow run should persist");
            assert!(
                sessions
                    .archive_terminal_workflow_runs(&fixture.session_id)
                    .unwrap()
                    .is_empty(),
                "archival must hold back the Stopped run while post-provider settlement is active"
            );
        }
        assert!(owned
            .terminal_stream
            .drain_workflow_run_updates(&fixture.session_id, &fixture.attachment_id)
            .is_empty());

        owned
            .clear_workflow_run_settling_and_archive(&fixture.session_id, &fixture.workflow_run_id)
            .expect("clearing settlement should archive and publish the Stopped run");

        assert!(owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap()
            .workflow_run(&fixture.workflow_run_id)
            .is_none());
        let updates = owned
            .terminal_stream
            .drain_workflow_run_updates(&fixture.session_id, &fixture.attachment_id);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].id(), fixture.workflow_run_id);
        assert_eq!(
            updates[0].status(),
            crate::session::WorkflowRunStatus::Stopped
        );
    }

    // Row 2182 (#1120): a running workflow node's workspace write claim must be restored during
    // startup BEFORE any blocked/waiting workflow run can retry in the same folder, and once the
    // running node ends the waiting run starts on its own.
    #[tokio::test]
    async fn row_2182_restart_restores_active_workflow_claim_before_retrying_blocked_run() {
        let fixture = running_workflow_fixture("row2182-blocked-restart").await;
        let _task = running_step_task(&fixture).await;
        let _active = admitted_step(&fixture);
        let second_agent_id = {
            let mut app = fixture.runtime.app.lock().await;
            let second_agent = app
                .spawn_agent(crate::agent::CreateAgentRequest::new(
                    &fixture.session_id,
                    "dev-stub",
                ))
                .expect("second agent in same worktree should spawn");
            let second_agent_id = second_agent.id().to_string();
            let second_workflow = app
                .sessions_mut()
                .create_workflow(&fixture.session_id, Some("wf-second".to_string()))
                .expect("second workflow should create");
            let second_node = app
                .sessions_mut()
                .add_workflow_node(&fixture.session_id, second_workflow.id(), &second_agent_id)
                .expect("second node should add");
            let second_endpoint = app
                .sessions_mut()
                .create_workflow_endpoint(
                    &fixture.session_id,
                    second_workflow.id(),
                    second_node.id(),
                    Some("entry".to_string()),
                )
                .expect("second endpoint should create");
            let second_run = app
                .sessions_mut()
                .invoke_workflow_endpoint(
                    &fixture.session_id,
                    second_workflow.id(),
                    second_endpoint.id(),
                    Some("waiting run".to_string()),
                )
                .expect("second run should create");
            let second_node_run_id = second_run.node_runs()[0].id().to_string();
            app.sessions_mut()
                .prepare_workflow_turn(
                    &fixture.session_id,
                    second_run.id(),
                    &second_node_run_id,
                    format!("workflow-ack:{second_node_run_id}"),
                    "waiting run".to_string(),
                    None,
                    None,
                )
                .expect("second turn should prepare");
            let conflict = app
                .acquire_workflow_node_workspace_claim(
                    &fixture.session_id,
                    &crate::app::workflow_workspace_claims::workflow_node_workspace_claim_id(
                        &fixture.session_id,
                        second_run.id(),
                        &second_node_run_id,
                    ),
                    &second_agent_id,
                    second_run.id(),
                    &second_node_run_id,
                )
                .expect_err("second run must conflict with running first run");
            app.sessions_mut()
                .block_workflow_node_on_workspace_claim(
                    &fixture.session_id,
                    second_run.id(),
                    &second_node_run_id,
                    conflict.workspace_claim_holding_run_id(),
                )
                .expect("second node should record BlockedOnWorkspaceClaim");
            (
                second_agent_id,
                second_run.id().to_string(),
                second_node_run_id,
            )
        };
        let (second_agent_id, second_run_id, second_node_run_id) = second_agent_id;
        fixture
            .runtime
            .owned
            .persist_workflow_runtime_session(&fixture.session_id, "row2182_before_restart")
            .expect("workflow state should persist");
        fixture
            .runtime
            .app
            .lock()
            .await
            .save_durable_state_snapshot()
            .expect("snapshot should save before restart");

        // Restart the kernel over the exact durable state (fresh empty WorkspaceCoordinator).
        let fixture = restarted(fixture).await;
        let owned = &fixture.runtime.owned;

        // 1. Immediately after bootstrap/restore_durable_state, the first run's claim is already held.
        assert!(
            owned.prompt_workspace_claims.contains(&fixture.claim_id),
            "first run's workspace write claim must be restored during startup before recovery"
        );

        // 2. Retrying blocked claims while the first run is still active must NOT start the second run.
        let blocked_retry = owned.workflow_retry_blocked_claims();
        assert!(
            blocked_retry.local.is_empty() && blocked_retry.starting_provider_runs.is_empty(),
            "waiting run must not start beside the running run after restart"
        );
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let second_node_status = session
            .workflow_run(&second_run_id)
            .and_then(|run| {
                run.node_runs()
                    .iter()
                    .find(|n| n.id() == second_node_run_id)
            })
            .map(|node| node.status());
        assert_eq!(
            second_node_status,
            Some(crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim),
            "second run must remain BlockedOnWorkspaceClaim while first run holds the folder"
        );
        assert!(
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &second_agent_id)
                .is_none(),
            "second agent must have no active prompt while first run still holds the folder"
        );

        // 3. Once the first run releases its restored claim, the waiting run unblocks and starts.
        assert!(
            owned.release_workflow_node_workspace_claim(
                &fixture.session_id,
                &fixture.workflow_run_id,
                &fixture.workflow_node_run_id,
            ),
            "releasing the restored claim by (session, run, node) must succeed"
        );
        let unblocked = owned.workflow_retry_blocked_claims();
        assert!(
            !unblocked.starting_provider_runs.is_empty() || !unblocked.local.is_empty(),
            "waiting run must start automatically once the first run releases the folder"
        );
        let session_after = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let second_node_status_after = session_after
            .workflow_run(&second_run_id)
            .and_then(|run| {
                run.node_runs()
                    .iter()
                    .find(|n| n.id() == second_node_run_id)
            })
            .map(|node| node.status());
        assert_ne!(
            second_node_status_after,
            Some(crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim),
            "waiting run must leave BlockedOnWorkspaceClaim once the first run releases the folder"
        );
        let (second_active, second_queued) = owned
            .prompt_state_owner
            .state_parts(&session_after, &second_agent_id);
        assert!(
            second_active.is_some() || !second_queued.is_empty(),
            "waiting run prompt must be admitted to the second agent once the folder is released"
        );
    }

    // Row 2182 (#1120): if the holding workflow run was Cancelling before restart, startup still
    // restores its claim first, and once restart recovery finalizes that cancellation the waiting
    // run is unblocked instead of staying parked forever.
    #[tokio::test]
    async fn row_2182_restart_cancelling_holder_releases_restored_claim_and_unblocks_waiting_run() {
        let fixture = running_workflow_fixture("row2182-cancelling-restart").await;
        let _task = running_step_task(&fixture).await;
        let active_prompt = admitted_step(&fixture);
        let first_agent_id = fixture.prompt.target_agent_id().to_string();
        let (second_agent_id, second_run_id, second_node_run_id) = {
            let mut app = fixture.runtime.app.lock().await;
            let second_agent = app
                .spawn_agent(crate::agent::CreateAgentRequest::new(
                    &fixture.session_id,
                    "dev-stub",
                ))
                .expect("second agent should spawn");
            let second_agent_id = second_agent.id().to_string();
            let second_workflow = app
                .sessions_mut()
                .create_workflow(&fixture.session_id, Some("wf-second-cancel".to_string()))
                .expect("second workflow should create");
            let second_node = app
                .sessions_mut()
                .add_workflow_node(&fixture.session_id, second_workflow.id(), &second_agent_id)
                .expect("second node should add");
            let second_endpoint = app
                .sessions_mut()
                .create_workflow_endpoint(
                    &fixture.session_id,
                    second_workflow.id(),
                    second_node.id(),
                    Some("entry".to_string()),
                )
                .expect("second endpoint should create");
            let second_run = app
                .sessions_mut()
                .invoke_workflow_endpoint(
                    &fixture.session_id,
                    second_workflow.id(),
                    second_endpoint.id(),
                    Some("waiting after cancel".to_string()),
                )
                .expect("second run should create");
            let second_node_run_id = second_run.node_runs()[0].id().to_string();
            app.sessions_mut()
                .prepare_workflow_turn(
                    &fixture.session_id,
                    second_run.id(),
                    &second_node_run_id,
                    format!("workflow-ack:{second_node_run_id}"),
                    "waiting after cancel".to_string(),
                    None,
                    None,
                )
                .expect("second turn should prepare");
            app.sessions_mut()
                .block_workflow_node_on_workspace_claim(
                    &fixture.session_id,
                    second_run.id(),
                    &second_node_run_id,
                    Some(fixture.workflow_run_id.as_str()),
                )
                .expect("second node should block on first run");
            (
                second_agent_id,
                second_run.id().to_string(),
                second_node_run_id,
            )
        };
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert!(
            fixture
                .runtime
                .owned
                .prompt_state_owner
                .begin_cancelling_prompt_if_matches(
                    &session,
                    &first_agent_id,
                    Some(active_prompt.id()),
                )
                .is_some(),
            "first run prompt should enter Cancelling before restart"
        );
        fixture
            .runtime
            .owned
            .mirror_prompt_owner_agent_state(&fixture.session_id, &first_agent_id)
            .expect("cancelling prompt should mirror");
        fixture
            .runtime
            .owned
            .persist_workflow_runtime_session(
                &fixture.session_id,
                "row2182_cancelling_before_restart",
            )
            .expect("workflow state should persist");
        fixture
            .runtime
            .app
            .lock()
            .await
            .save_durable_state_snapshot()
            .expect("snapshot should save before restart");

        let fixture = restarted(fixture).await;
        assert!(
            fixture
                .runtime
                .owned
                .prompt_workspace_claims
                .contains(&fixture.claim_id),
            "cancelling holder keeps its restored claim until recovery settles it"
        );
        fixture
            .runtime
            .recover_durable_runtime_after_restart()
            .await;

        assert!(
            !fixture
                .runtime
                .owned
                .prompt_workspace_claims
                .contains(&fixture.claim_id),
            "cancelled holder releases its restored claim during restart recovery"
        );
        let session_after = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let second_node_status_after = session_after
            .workflow_run(&second_run_id)
            .and_then(|run| {
                run.node_runs()
                    .iter()
                    .find(|n| n.id() == second_node_run_id)
            })
            .map(|node| node.status());
        assert_ne!(
            second_node_status_after,
            Some(crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim),
            "waiting run {second_run_id} must leave BlockedOnWorkspaceClaim once the cancelling holder finishes recovery"
        );
        let (second_active, second_queued) = fixture
            .runtime
            .owned
            .prompt_state_owner
            .state_parts(&session_after, &second_agent_id);
        assert!(
            second_active.is_some() || !second_queued.is_empty(),
            "waiting run {second_run_id} prompt must be admitted once the cancelling holder finishes recovery"
        );
    }
}
