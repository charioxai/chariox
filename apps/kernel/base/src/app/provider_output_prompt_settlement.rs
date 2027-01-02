// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::time::{Duration, Instant};

use crate::app::{ActivePromptState, ActiveTurnStore, DaemonApp, PromptActivityStore};
use crate::error::DaemonError;
use crate::provider::ProviderProcessServiceStore;
use crate::runtime::projection::AgentRuntimeProjectionStore;
use crate::session::{PromptQueueItem, PromptStatus};

const PTY_PROMPT_SETTLE_QUIET_FOR: Duration = Duration::from_millis(50);
const STRUCTURED_PROMPT_SETTLE_QUIET_FOR: Duration = Duration::from_millis(50);
const WORKFLOW_MISSING_OUTPUT_SETTLE_QUIET_FOR: Duration = Duration::from_millis(
    crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 50,
);

pub struct ProviderOutputPromptSettlement<'a> {
    app: &'a mut DaemonApp,
    provider_store: ProviderProcessServiceStore,
    active_turns: ActiveTurnStore,
    prompt_activity: PromptActivityStore,
    agent_runtime_projection: AgentRuntimeProjectionStore,
}

impl<'a> ProviderOutputPromptSettlement<'a> {
    pub fn new(
        app: &'a mut DaemonApp,
        provider_store: ProviderProcessServiceStore,
        active_turns: ActiveTurnStore,
        prompt_activity: PromptActivityStore,
        agent_runtime_projection: AgentRuntimeProjectionStore,
    ) -> Self {
        Self {
            app,
            provider_store,
            active_turns,
            prompt_activity,
            agent_runtime_projection,
        }
    }

    pub fn settle_structured_completion(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        prompt_completed: bool,
        saw_settlement_blocking_activity: bool,
    ) -> Result<(), DaemonError> {
        let Some(active_prompt) = self.active_prompt_for_settlement(session_id, provider_run_id)?
        else {
            return Ok(());
        };
        if active_prompt.delivery_pending() {
            return Ok(());
        }
        let active_prompt_status = active_prompt.status();
        if prompt_completed {
            crate::transport::flow_control::mark_prompt_completion_recorded(
                self.app,
                provider_run_id,
            );
        }
        let completion_recorded =
            crate::transport::flow_control::prompt_completion_recorded(self.app, provider_run_id);
        let mut settlement_pending =
            crate::transport::flow_control::prompt_completion_settlement_pending(
                self.app,
                provider_run_id,
            );
        if prompt_completed || settlement_pending {
            let quiet_after_response =
                crate::transport::flow_control::prompt_output_quiet_after_response(
                    self.app,
                    provider_run_id,
                    STRUCTURED_PROMPT_SETTLE_QUIET_FOR,
                );
            if !settlement_pending || saw_settlement_blocking_activity || !quiet_after_response {
                self.note_prompt_settlement_requested(provider_run_id);
                return Ok(());
            }
        }
        if !prompt_completed && !settlement_pending && completion_recorded {
            self.note_prompt_settlement_requested(provider_run_id);
            let _ =
                crate::app::KernelSessionReadService::new(self.app).session_snapshot(session_id);
            if saw_settlement_blocking_activity {
                return Ok(());
            }
            settlement_pending = true;
        }
        if active_prompt_status == PromptStatus::Cancelling {
            if (prompt_completed || settlement_pending) && !saw_settlement_blocking_activity {
                let agent_id = self.provider_run_agent_id(provider_run_id)?;
                let _ = self.app.finalize_active_prompt_cancellation(
                    session_id,
                    &agent_id,
                    Some(provider_run_id),
                )?;
                self.clear_active_turn(provider_run_id);
            }
        } else if prompt_completed || settlement_pending {
            if self.workflow_prompt_is_waiting_for_completion_output(session_id, provider_run_id)? {
                if !crate::transport::flow_control::prompt_output_quiet_after_response(
                    self.app,
                    provider_run_id,
                    WORKFLOW_MISSING_OUTPUT_SETTLE_QUIET_FOR,
                ) {
                    self.note_prompt_settlement_requested(provider_run_id);
                    return Ok(());
                }
                self.fail_for_missing_workflow_output(
                    session_id,
                    provider_run_id,
                    "provider completed workflow turn without a validated workflow output",
                )?;
                return Ok(());
            }
            self.settle_prompt_by_status(session_id, provider_run_id)?;
        }
        Ok(())
    }

    pub fn settle_pty_if_quiet(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        let provider_run = self.provider_store.get_run(provider_run_id)?;
        if crate::provider::provider_run_uses_claude_native_bridge(&provider_run) {
            return Ok(());
        }
        if !crate::transport::flow_control::prompt_output_quiet_after_response(
            self.app,
            provider_run_id,
            PTY_PROMPT_SETTLE_QUIET_FOR,
        ) {
            return Ok(());
        }
        let Some(prompt) = self.active_prompt_for_settlement(session_id, provider_run_id)? else {
            return Ok(());
        };
        // Runtime MCP handlers may still be using this prompt after provider output
        // becomes quiet. Share the same activity guard as the runtime-owned path.
        if prompt.status() != PromptStatus::Cancelling
            && self
                .app
                .runtime_tool_call_activity
                .active_count(provider_run_id)
                > 0
        {
            return Ok(());
        }
        if prompt.status() != PromptStatus::Cancelling && prompt.delivery_pending() {
            return Ok(());
        }
        if prompt.status() != PromptStatus::Cancelling
            && self.workflow_prompt_is_waiting_for_completion_output(session_id, provider_run_id)?
        {
            return Ok(());
        }
        self.settle_prompt_by_status(session_id, provider_run_id)
    }

    pub fn fail_for_terminal_failure(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        message: &str,
    ) -> Result<(), DaemonError> {
        self.fail_for_terminal_failure_if_matches(session_id, provider_run_id, None, None, message)
            .map(|_| ())
    }

    pub fn fail_for_terminal_failure_if_matches(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        expected_prompt_id: Option<&str>,
        provider_termination: Option<crate::provider::ProviderRunTermination>,
        message: &str,
    ) -> Result<bool, DaemonError> {
        let Some(prompt) = self.active_prompt_for_settlement(session_id, provider_run_id)? else {
            if expected_prompt_id.is_none() {
                self.clear_prompt_activity(provider_run_id);
            }
            return Ok(false);
        };
        if expected_prompt_id.is_some_and(|expected_prompt_id| prompt.id() != expected_prompt_id) {
            return Ok(false);
        };
        let run = self.provider_store.get_run(provider_run_id)?;
        let failure = provider_termination
            .as_ref()
            .and_then(|termination| termination.failure.clone())
            .unwrap_or_else(|| crate::provider::TurnOutcome::classify(run.adapter_key(), message));
        if provider_termination.is_some() || failure.is_error() {
            let reason = provider_termination
                .as_ref()
                .map_or(&failure.reason, |termination| &termination.reason);
            super::provider_output_fanout::ProviderOutputFanout::new(self.app).fail_pending_tools(
                &self.prompt_activity,
                session_id,
                provider_run_id,
                reason,
            );
        }
        let diagnosed = self
            .provider_store
            .record_terminal_diagnostic(provider_run_id, message.to_string())?;
        self.app.update_provider_run_projection(diagnosed);
        if let Ok(outcome) = self
            .provider_store
            .terminate_run_provider_only(session_id, provider_run_id)
        {
            let ended = outcome.into_run();
            let _ = super::provider_liveness::clear_active_provider_run_session_pointer(
                self.app,
                session_id,
                ended.id(),
            );
            let _ = super::provider_runtime::ProviderProcessTracker::new(self.app)
                .remove_run(ended.id());
            self.app.update_provider_run_projection(ended);
        }
        let agent_id = self.provider_run_agent_id(provider_run_id)?;
        if let (Some(workflow_run_id), Some(workflow_node_run_id)) =
            (prompt.workflow_run_id(), prompt.workflow_node_run_id())
        {
            let failure = crate::session::WorkflowFailureEvent::new(
                crate::session::WorkflowFailureKind::ProviderFailure,
                workflow_node_run_id,
                Vec::new(),
                message,
            );
            let _ = self.app.sessions_mut().record_workflow_failure_event(
                session_id,
                workflow_run_id,
                failure,
            );
            self.app.sessions_mut().fail_workflow_node_run(
                session_id,
                workflow_run_id,
                workflow_node_run_id,
                Some((&run).into()),
            )?;
            self.app.record_error_notice(
                session_id,
                Some(provider_run_id),
                self.app.attachments.list_session_attachment_ids(session_id),
                format!("Workflow failed after a turn error: {message}"),
            );
            let _ =
                crate::app::KernelSessionReadService::new(self.app).session_snapshot(session_id);
        }
        let _ = self.app.fail_active_prompt_with_termination(
            session_id,
            &agent_id,
            Some(provider_run_id),
            provider_termination,
            Some(failure),
        )?;
        self.clear_active_turn(provider_run_id);
        Ok(true)
    }

    fn fail_for_missing_workflow_output(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
        message: &str,
    ) -> Result<(), DaemonError> {
        let Some(prompt) = self.active_prompt_for_settlement(session_id, provider_run_id)? else {
            self.clear_prompt_activity(provider_run_id);
            return Ok(());
        };
        if prompt.delivery_pending() {
            return Ok(());
        }
        if self
            .app
            .follow_up_missing_workflow_output(session_id, provider_run_id, &prompt)?
        {
            return Ok(());
        }
        let agent_id = self.provider_run_agent_id(provider_run_id)?;
        if let (Some(workflow_run_id), Some(workflow_node_run_id)) =
            (prompt.workflow_run_id(), prompt.workflow_node_run_id())
        {
            let failure = crate::session::WorkflowFailureEvent::new(
                crate::session::WorkflowFailureKind::MissingStructuredOutput,
                workflow_node_run_id,
                Vec::new(),
                message,
            );
            let _ = self.app.sessions_mut().record_workflow_failure_event(
                session_id,
                workflow_run_id,
                failure,
            );
            let ran_on = self.provider_store.get_run(provider_run_id)?;
            self.app.sessions_mut().fail_workflow_node_run(
                session_id,
                workflow_run_id,
                workflow_node_run_id,
                Some((&ran_on).into()),
            )?;
            let _ = self.app.release_workflow_node_workspace_claim(
                session_id,
                workflow_run_id,
                workflow_node_run_id,
            );
            self.app.record_error_notice(
                session_id,
                Some(provider_run_id),
                self.app.attachments.list_session_attachment_ids(session_id),
                format!("Workflow failed: {message}."),
            );
            let _ =
                crate::app::KernelSessionReadService::new(self.app).session_snapshot(session_id);
        } else {
            let diagnosed = self
                .provider_store
                .record_terminal_diagnostic(provider_run_id, message.to_string())?;
            self.app.update_provider_run_projection(diagnosed);
        }
        let _ = self
            .app
            .fail_active_prompt(session_id, &agent_id, Some(provider_run_id))?;
        self.clear_active_turn(provider_run_id);
        Ok(())
    }

    fn workflow_prompt_is_waiting_for_completion_output(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        let Some(prompt) = self.active_prompt_for_settlement(session_id, provider_run_id)? else {
            return Ok(false);
        };
        if prompt.workflow_run_id().is_none() || prompt.workflow_node_run_id().is_none() {
            return Ok(false);
        }
        if !crate::app::workflow_output_follow_up::missing_output_is_final(
            &self.app.durable_state_store(),
            session_id,
            &prompt,
            self.provider_store
                .get_run(provider_run_id)?
                .terminal_diagnostic()
                .is_some(),
        )? {
            return Ok(false);
        }
        Ok(
            !crate::app::workflow_runtime::workflow_prompt_has_completion_output_from_runtime(
                self.app,
                session_id,
                &prompt,
                Some(provider_run_id),
            ),
        )
    }

    fn note_prompt_settlement_requested(&self, provider_run_id: &str) {
        self.active_turns.mark_settling(provider_run_id);
        self.prompt_activity
            .write()
            .entry(provider_run_id.to_string())
            .and_modify(|state| {
                state.request_settlement();
            })
            .or_insert(ActivePromptState {
                prompt_id: None,
                last_output_at: Some(Instant::now()),
                saw_response_content: true,
                completion_recorded: false,
                settlement_requested: true,
                active_tools: Default::default(),
                active_tool_started_at_ms: Default::default(),
                active_tool_output: Default::default(),
                active_background_tools: Default::default(),
            });
    }

    fn settle_prompt_by_status(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<(), DaemonError> {
        let Some(prompt) = self.active_prompt_for_settlement(session_id, provider_run_id)? else {
            self.clear_prompt_activity(provider_run_id);
            return Ok(());
        };
        if prompt.status() == PromptStatus::Dispatching
            || prompt.durable_delivery_phase()
                == Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
        {
            return Ok(());
        }
        let agent_id = self.provider_run_agent_id(provider_run_id)?;
        if prompt.status() == PromptStatus::Cancelling {
            let _ = self.app.finalize_active_prompt_cancellation(
                session_id,
                &agent_id,
                Some(provider_run_id),
            )?;
        } else {
            if prompt.workflow_run_id().is_some() && prompt.workflow_node_run_id().is_some() {
                match self.app.evaluate_workflow_proof_checks_before_completion(
                    session_id,
                    provider_run_id,
                    &prompt,
                )? {
                    crate::app::workflow_output_follow_up::ProofCheckFollowUpOutcome::Passed
                    | crate::app::workflow_output_follow_up::ProofCheckFollowUpOutcome::Skip
                    | crate::app::workflow_output_follow_up::ProofCheckFollowUpOutcome::DeferredToWait => {}
                    crate::app::workflow_output_follow_up::ProofCheckFollowUpOutcome::Shutdown => {
                        return Ok(());
                    }
                    crate::app::workflow_output_follow_up::ProofCheckFollowUpOutcome::HoldAndRemind {
                        ..
                    } => {
                        return Ok(());
                    }
                    crate::app::workflow_output_follow_up::ProofCheckFollowUpOutcome::Exhausted {
                        reason,
                    } => {
                        if let (Some(workflow_run_id), Some(workflow_node_run_id)) =
                            (prompt.workflow_run_id(), prompt.workflow_node_run_id())
                        {
                            let failure = crate::session::WorkflowFailureEvent::new(
                                crate::session::WorkflowFailureKind::ProofCheckFailed,
                                workflow_node_run_id,
                                Vec::new(),
                                reason.clone(),
                            );
                            let _ = self.app.sessions_mut().record_workflow_failure_event(
                                session_id,
                                workflow_run_id,
                                failure,
                            );
                            let ran_on = self.provider_store.get_run(provider_run_id)?;
                            self.app.sessions_mut().fail_workflow_node_run(
                                session_id,
                                workflow_run_id,
                                workflow_node_run_id,
                                Some((&ran_on).into()),
                            )?;
                            let _ = self.app.release_workflow_node_workspace_claim(
                                session_id,
                                workflow_run_id,
                                workflow_node_run_id,
                            );
                            self.app.record_error_notice(
                                session_id,
                                Some(provider_run_id),
                                self.app.attachments.list_session_attachment_ids(session_id),
                                format!("The workflow stopped: {reason}"),
                            );
                            let _ = crate::app::KernelSessionReadService::new(self.app)
                                .session_snapshot(session_id);
                        }
                        let _ = self.app.fail_active_prompt(
                            session_id,
                            &agent_id,
                            Some(provider_run_id),
                        )?;
                        self.clear_active_turn(provider_run_id);
                        return Ok(());
                    }
                }
            }
            let _ =
                self.app
                    .complete_active_prompt(session_id, &agent_id, Some(provider_run_id))?;
        }
        self.clear_active_turn(provider_run_id);
        Ok(())
    }

    pub fn active_prompt_for_settlement(
        &mut self,
        session_id: &str,
        provider_run_id: &str,
    ) -> Result<Option<PromptQueueItem>, DaemonError> {
        let agent_id = self.provider_run_agent_id(provider_run_id)?;
        if let Some(prompt) = self
            .app
            .prompt_owner_active_prompt_for_agent(session_id, &agent_id)?
        {
            if prompt.is_external() {
                return Ok(None);
            }
            return Ok(Some(prompt));
        }
        let active = self
            .agent_runtime_projection
            .get(&agent_id)
            .filter(|projection| projection.session_id == session_id)
            .and_then(|projection| projection.active_prompt);
        if active.as_ref().is_some_and(|prompt| prompt.is_external()) {
            return Ok(None);
        }
        Ok(active)
    }

    fn provider_run_agent_id(&self, provider_run_id: &str) -> Result<String, DaemonError> {
        self.provider_store
            .get_run(provider_run_id)?
            .agent_instance_id()
            .map(str::to_string)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: "provider run has no agent".to_string(),
            })
    }

    fn clear_prompt_activity(&mut self, provider_run_id: &str) {
        crate::transport::flow_control::clear_prompt_activity(self.app, provider_run_id);
    }

    fn clear_active_turn(&self, provider_run_id: &str) {
        self.active_turns.clear(provider_run_id);
    }
}
