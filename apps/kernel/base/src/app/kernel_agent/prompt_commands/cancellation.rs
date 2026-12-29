// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use crate::error::DaemonError;
use crate::session::{PromptCancellation, PromptStatus};
use crate::transport::flow_control;

use super::super::KernelAgentService;

impl<'a> KernelAgentService<'a> {
    pub fn cancel_active_after_prompt_start_failure(
        &mut self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: &str,
    ) {
        let _ = self
            .app
            .prompt_owner_cancel_active_prompt_only(session_id, agent_id);
        flow_control::clear_prompt_activity(self.app, provider_run_id);
    }

    pub fn cancel_active_prompt(
        &mut self,
        session_id: &str,
        attachment_id: &str,
    ) -> Result<PromptCancellation, DaemonError> {
        crate::app::KernelSessionReadService::new(self.app)
            .ensure_attachment_in_session(session_id, attachment_id)?;
        let target_agent_id = self
            .app
            .prompt_owner_active_prompt_agent_id(session_id)?
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        self.cancel_active_prompt_internal(session_id, &target_agent_id, Some(attachment_id))
    }

    pub fn cancel_active_prompt_internal(
        &mut self,
        session_id: &str,
        agent_id: &str,
        attachment_id: Option<&str>,
    ) -> Result<PromptCancellation, DaemonError> {
        let target_agent = self.app.agents.get_agent(agent_id)?;
        if target_agent.session_id() != session_id {
            return Err(DaemonError::AgentNotInSession {
                session_id: session_id.to_string(),
                agent_id: agent_id.to_string(),
            });
        }
        let active_prompt = self
            .app
            .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
            .ok_or_else(|| DaemonError::NoActivePrompt {
                session_id: session_id.to_string(),
            })?;
        if active_prompt.status() == PromptStatus::Cancelling {
            if target_agent.remote_execution().is_some() {
                return self.finalize_active_prompt_cancellation(session_id, agent_id, None);
            }
            return Ok(PromptCancellation {
                prompt: active_prompt,
                started_next: None,
            });
        }
        if let Some(remote_execution) = target_agent.remote_execution().cloned() {
            return self.cancel_remote_active_prompt(
                session_id,
                agent_id,
                attachment_id,
                &active_prompt,
                remote_execution,
            );
        }
        let provider_run_id = self
            .app
            .providers
            .get_run_for_agent(session_id, agent_id)
            .map(|run| run.id().to_string())
            .ok_or_else(|| DaemonError::NoActiveProviderRun {
                session_id: session_id.to_string(),
            })?;
        let provider_run = crate::app::ProviderRunReadService::new(self.app)
            .ensure_provider_run_in_session(session_id, &provider_run_id)?;

        let uses_structured_prompt_io = self
            .app
            .providers
            .run_uses_structured_prompt_io(&provider_run);
        let terminate_unacknowledged_claude = active_prompt.delivery_pending()
            && crate::provider::provider_run_is_claude_headless(&provider_run);
        if !uses_structured_prompt_io {
            if terminate_unacknowledged_claude {
                // Before UserPromptSubmit acknowledges delivery, Claude may still
                // be in startup/onboarding UI. Ctrl-C has no prompt lifecycle hook
                // to settle through in that state, so terminate the owned process;
                // normal liveness reconciliation finalizes this cancellation,
                // including a reap still pending after the kill.
                if let Err(error) =
                    crate::app::provider_runtime::ProviderProcessTracker::new(self.app)
                        .remove_run(&provider_run_id)
                {
                    if !crate::pty::cleanup_retained_for_retry(&error) {
                        return Err(error);
                    }
                }
            } else {
                let input = if active_prompt.delivery_pending() {
                    crate::app::provider_output_claude_native::claude_native_pending_prompt_cancel_input(
                        &provider_run,
                        active_prompt.id(),
                    )
                } else {
                    b"\x03".as_slice()
                };
                crate::app::terminal_input::ProviderTerminalInput::new(self.app)
                    .send_provider_input(
                        session_id,
                        &provider_run_id,
                        attachment_id.unwrap_or(active_prompt.source_attachment_id()),
                        input,
                    )?;
            }
        }

        let prompt = self
            .app
            .prompt_owner_begin_cancelling_active_prompt(session_id, agent_id)?;
        flow_control::note_prompt_settlement_requested(self.app, &provider_run_id);
        if uses_structured_prompt_io {
            self.app.providers.enqueue_structured_prompt_abort(
                session_id.to_string(),
                provider_run_id.clone(),
                prompt.id().to_string(),
            )?;
        }
        let recipients = match attachment_id {
            Some(attachment_id) => self.app.other_attachment_ids(session_id, attachment_id),
            None => self.app.attachments.list_session_attachment_ids(session_id),
        };
        let message = match attachment_id {
            Some(attachment_id) => format!(
                "Attachment `{attachment_id}` requested cancellation of active prompt `{}` on provider run `{}`.",
                active_prompt.id(),
                provider_run.id()
            ),
            None => format!(
                "Chariox requested cancellation of active prompt `{}` on provider run `{}`.",
                active_prompt.id(),
                provider_run.id()
            ),
        };
        self.app
            .record_internal_notice(session_id, Some(&provider_run_id), recipients, message);
        crate::app::KernelSessionReadService::new(self.app).session_snapshot(session_id)?;

        Ok(PromptCancellation {
            prompt,
            started_next: None,
        })
    }

    pub fn finalize_active_prompt_cancellation(
        &mut self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
    ) -> Result<PromptCancellation, DaemonError> {
        let prompt = self.app.prompt_owner_finalize_cancellation_of_run(
            session_id,
            agent_id,
            provider_run_id,
        )?;
        let workflow_settlement = crate::app::workflow_runtime::cancel_workflow_prompt_from_runtime(
            self.app, session_id, &prompt,
        );
        let cancellation_provider_run_id = provider_run_id.map(str::to_string).or_else(|| {
            self.app
                .providers
                .get_run_for_agent(session_id, agent_id)
                .map(|run| run.id().to_string())
        });
        if let Some(provider_run_id) = cancellation_provider_run_id.as_deref() {
            // An acknowledged abort can produce no assistant item/output. Still
            // release this prompt through the ordinary remote completion path.
            let recipients = self.app.attachments.list_session_attachment_ids(session_id);
            self.record_assistant_message_completion(
                session_id,
                provider_run_id,
                recipients,
                &format!("prompt-complete:{}", prompt.id()),
                crate::session::unix_epoch_ms(),
            );
            self.end_open_provider_tools_of_run(
                session_id,
                agent_id,
                provider_run_id,
                crate::app::ProviderToolEnding::Cancelled,
            );
            flow_control::clear_prompt_activity(self.app, provider_run_id);
        }
        // The prompt owner is already finalized. A failed workflow callback must
        // remain visible, but must not strand a live/settling activity record.
        workflow_settlement?;
        let started_next = if self
            .app
            .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
            .is_none()
        {
            self.advance_next_queued_prompt(session_id, agent_id, None)?
        } else {
            None
        };
        if started_next.is_none() {
            self.app.sync_focused_provider_run_if_idle(session_id)?;
        }
        crate::app::KernelSessionReadService::new(self.app).session_snapshot(session_id)?;

        Ok(PromptCancellation {
            prompt,
            started_next,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_unacknowledged_claude_headless_prompt_terminates_provider() {
        let mut app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-cancellation-claude-headless",
                "worktree-cancellation-claude-headless",
            ))
            .expect("session should exist");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-cancellation-claude-headless",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let request = crate::provider::LaunchProviderRequest::new(
            session.id(),
            "claude",
            "claude-headless",
            "default",
            "claude-opus",
        )
        .with_agent_id(agent.id());
        let mut run = crate::provider::RuntimeProviderRun::new(
            "provider-run-cancellation-claude-headless",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "claude:headless".to_string(),
                pty_target: None,
                pty_program: Some("/bin/sh".to_string()),
                pty_args: vec![
                    "-lc".to_string(),
                    "trap '' INT; while :; do sleep 60; done".to_string(),
                ],
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        run.mark_running();
        app.providers_mut().insert_run_for_test(run.clone());
        app.sessions
            .set_active_provider_run(session.id(), Some(run.id().to_string()))
            .expect("active provider run should be set");
        app.pty
            .spawn_for_run(&run)
            .expect("test provider PTY should start");
        crate::app::provider_runtime::ProviderProcessTracker::new(&mut app)
            .register_managed_run(&run)
            .expect("test provider process should be tracked");
        let mut prompt = crate::session::PromptQueueItem::new(
            "prompt-cancellation-claude-headless",
            attachment.id(),
            agent.id(),
            "cancel before Claude accepts this prompt",
            PromptStatus::Dispatching,
        );
        prompt.set_durable_delivery(
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            Some(run.id().to_string()),
            None,
        );
        app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("dispatching prompt should become active");

        app.cancel_active_prompt(session.id(), attachment.id())
            .expect("cancellation should be acknowledged");

        // Removal never blocks on the reap: the killed process may still await it.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.pty.has_process(run.id())
            && !app
                .pty
                .poll_process_state(run.id())
                .is_ok_and(|state| state.is_exited())
        {
            assert!(
                std::time::Instant::now() < deadline,
                "Claude must be terminated when cancellation precedes UserPromptSubmit acknowledgement"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            app.prompt_owner_active_prompt_for_agent(session.id(), agent.id())
                .expect("prompt owner should remain available")
                .map(|prompt| prompt.status()),
            Some(PromptStatus::Cancelling),
            "process-exit reconciliation owns final cancellation settlement"
        );
        app.pty.remove_process_retrying(run.id()).unwrap();
    }

    #[test]
    fn workflow_cancellation_error_does_not_leave_a_settling_turn() {
        let mut app = crate::DaemonApp::bootstrap(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-cancellation-cleanup",
                "worktree-cancellation-cleanup",
            ))
            .expect("session should exist");
        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("cancellation-cleanup".to_string()))
            .expect("workflow should exist");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent.id())
            .expect("node should exist");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(session.id(), workflow.id(), node.id(), None)
            .expect("endpoint should exist");
        let run = app
            .sessions_mut()
            .invoke_workflow_endpoint(session.id(), workflow.id(), endpoint.id(), None)
            .expect("workflow should start");
        let prompt = crate::session::PromptQueueItem::new(
            "cancelled-prompt",
            crate::scheduler::runtime::workflow_prompt_source_attachment_id(run.id()),
            agent.id(),
            "cancel me",
            PromptStatus::Queued,
        )
        .with_workflow_context(run.id(), run.node_runs()[0].id());
        app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("prompt should start");
        app.prompt_owner_begin_cancelling_active_prompt(session.id(), agent.id())
            .expect("prompt should be cancelling");
        app.active_turns.start(crate::app::ActiveTurnState::new(
            session.id().to_string(),
            agent.id().to_string(),
            "cancelled-prompt".to_string(),
            "cancelled-provider".to_string(),
        ));
        flow_control::note_prompt_settlement_requested(&mut app, "cancelled-provider");
        app.sessions_mut()
            .cancel_workflow_run(session.id(), run.id())
            .expect("workflow should stop");
        // Reproduce archival between the prompt-owner cancellation and its workflow
        // callback: another snapshot observer has already seen the empty mirror.
        app.sessions
            .mirror_agent_prompt_state(
                session.id(),
                agent.id(),
                None,
                std::collections::VecDeque::new(),
            )
            .expect("settled prompt mirror should publish");
        app.sessions_mut()
            .archive_terminal_workflow_runs(session.id())
            .expect("terminal workflow should leave the hot session");

        let result = app.finalize_active_prompt_cancellation(
            session.id(),
            agent.id(),
            Some("cancelled-provider"),
        );
        assert!(
            matches!(result, Err(DaemonError::WorkflowRunNotFound { .. })),
            "the archived-run error remains visible: {result:?}"
        );
        assert!(app
            .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
            .expect("session should exist")
            .is_none());
        assert!(
            app.active_turns.get("cancelled-provider").is_none(),
            "a finalized cancellation must clear activity even if workflow settlement fails"
        );
        assert!(!app
            .prompt_activity
            .read()
            .contains_key("cancelled-provider"));
    }
}
