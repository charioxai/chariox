//! Workflow handoff validation and submission runtime-tool handlers.

use super::*;

impl KernelRuntimeOwnedState {
    pub fn workflow_validate_handoff_tool_result(
        &self,
        arguments: &serde_json::Value,
        context: &crate::transport::runtime_tools::WorkflowRuntimeToolContext,
    ) -> Result<crate::transport::runtime_tools::RuntimeToolResult, DaemonError> {
        let args = serde_json::from_value::<
            crate::transport::runtime_tools::ValidateWorkflowHandoffArgs,
        >(arguments.clone())
        .map_err(|error| DaemonError::LocalTransport {
            operation: "runtime_tool_validate_workflow_handoff",
            message: format!("invalid tool arguments: {error}"),
        })?;
        if !context.allowed_handoff_schema_refs.is_empty()
            && !context
                .allowed_handoff_schema_refs
                .iter()
                .any(|schema_ref| schema_ref == &args.handoff_schema_ref)
        {
            return Err(DaemonError::LocalTransport {
                operation: "runtime_tool_validate_workflow_handoff",
                message: format!(
                    "schema ref `{}` is not allowed for workflow node run `{}`",
                    args.handoff_schema_ref, context.workflow_node_run_id
                ),
            });
        }
        let warning = self
            .validate_workflow_runtime_schema_ref(
                context,
                &args.handoff_schema_ref,
                &args.handoff_json,
            )
            .err();
        Ok(crate::transport::runtime_tools::RuntimeToolResult {
            ok: true,
            payload: serde_json::json!({
                "valid": warning.is_none(),
                "warning": warning,
                "next_action": if warning.is_none() {
                    crate::prompt_assembly::render_configured_prompt(
                        "workflow/handoff-validation-passed",
                        crate::prompt_assembly::bundled_prompt_template("workflow/handoff-validation-passed")
                            .expect("workflow handoff validation prompt must be registered"),
                        &[],
                    )
                } else {
                    crate::prompt_assembly::render_configured_prompt(
                        "workflow/handoff-validation-failed",
                        crate::prompt_assembly::bundled_prompt_template("workflow/handoff-validation-failed")
                            .expect("workflow handoff validation prompt must be registered"),
                        &[],
                    )
                },
            }),
        })
    }

    pub fn workflow_submit_output_tool_result(
        &self,
        arguments: &serde_json::Value,
        context: &crate::transport::runtime_tools::WorkflowRuntimeToolContext,
        is_final: bool,
        defer_prompt_settlement: bool,
    ) -> Result<
        (
            crate::transport::runtime_tools::RuntimeToolResult,
            WorkflowPromptDispatches,
        ),
        DaemonError,
    > {
        if is_final && !context.can_complete_workflow_run {
            return Err(DaemonError::LocalTransport {
                operation: "runtime_tool_validate_and_submit_workflow_run_output",
                message: "current workflow node run is not allowed to complete the workflow run"
                    .to_string(),
            });
        }
        if !is_final && !context.can_emit_intermediate_workflow_run_output {
            return Err(DaemonError::LocalTransport {
                operation: "runtime_tool_validate_and_submit_intermediate_workflow_run_output",
                message:
                    "current workflow node run is not allowed to emit intermediate workflow run output"
                        .to_string(),
            });
        }
        let args = serde_json::from_value::<
            crate::transport::runtime_tools::ValidateAndSubmitWorkflowRunOutputArgs,
        >(arguments.clone())
        .map_err(|error| DaemonError::LocalTransport {
            operation: if is_final {
                "runtime_tool_validate_and_submit_workflow_run_output"
            } else {
                "runtime_tool_validate_and_submit_intermediate_workflow_run_output"
            },
            message: format!("invalid tool arguments: {error}"),
        })?;
        let workflow_run_id = self
            .session_store
            .read()
            .resolve_workflow_run_ref(&context.session_id, &context.workflow_run_ref)?
            .id()
            .to_string();
        let schema_ref = if is_final {
            context.workflow_run_output_schema_ref.as_deref()
        } else {
            context.workflow_intermediate_output_schema_ref.as_deref()
        };
        let mut warning = schema_ref.and_then(|schema_ref| {
            self.validate_workflow_runtime_schema_ref(
                context,
                schema_ref,
                &args.workflow_output_json,
            )
            .err()
        });
        // Row 3019: Evaluate step proof checks outside sessions / prompt_state_owner locks before
        // accepting final output or completing the run.
        if is_final && warning.is_none() {
            let proof_snapshot = {
                let store = self.session_store.read();
                store
                    .get_session(&context.session_id)
                    .ok()
                    .and_then(|session| {
                        let run = session.workflow_run(&workflow_run_id)?;
                        let node_run = run
                            .node_runs()
                            .iter()
                            .find(|node| node.id() == context.workflow_node_run_id)?;
                        let node = session
                            .workflow(run.workflow_id())
                            .and_then(|workflow| workflow.node(node_run.node_id()));
                        let checks = node
                            .map(|node| node.proof_checks().to_vec())
                            .unwrap_or_default();
                        if checks.is_empty() {
                            return None;
                        }
                        let step_label = node.map(|node| node.public_label().to_string());
                        if self
                            .agent_store
                            .get_agent(node_run.agent_id())
                            .ok()
                            .is_some_and(|agent| agent.remote_execution().is_some())
                        {
                            return Some(Err(
                                crate::session::remote_proof_checks_unsupported_message(
                                    step_label.as_deref(),
                                ),
                            ));
                        }
                        let run_context = crate::session::WorkflowProofRunContext {
                            run_id: run.id().to_string(),
                            workflow_id: run.workflow_id().to_string(),
                            created_at_ms: run.created_at_ms(),
                            invocation_prompt: run.invocation_prompt().map(str::to_string),
                            publication_input: run
                                .publication_invocation()
                                .map(|inv| inv.input.clone()),
                        };
                        let active_prompt_id = self
                            .prompt_state_owner
                            .active_prompt_for_agent(&session, node_run.agent_id())
                            .map(|prompt| prompt.id().to_string());
                        Some(Ok((
                            std::path::PathBuf::from(session.worktree_id()),
                            run_context,
                            checks,
                            node_run.agent_id().to_string(),
                            active_prompt_id,
                        )))
                    })
            };
            match proof_snapshot {
                Some(Err(remote_reason)) => {
                    warning = Some(remote_reason);
                }
                Some(Ok((
                    workspace_root,
                    run_context,
                    checks,
                    step_agent_id,
                    active_prompt_id,
                ))) => {
                    let _proof_in_flight = if let Some(prompt_id) = active_prompt_id.as_deref() {
                        match self.acquire_workflow_proof_in_flight(&context.session_id, prompt_id)
                        {
                            Some(guard) => Some(guard),
                            None => {
                                return Err(DaemonError::LocalTransport {
                                    operation: "workflow_proof_check_in_flight",
                                    message:
                                        "workflow proof checks are already running for this turn"
                                            .to_string(),
                                });
                            }
                        }
                    } else {
                        None
                    };
                    let runner =
                        super::workflow_proof_command::KernelWorkflowProofCommandRunner::new(
                            self,
                            &context.session_id,
                            &workflow_run_id,
                            &context.workflow_node_run_id,
                            &step_agent_id,
                            None,
                        );
                    let evaluation = crate::session::evaluate_node_proof_checks_with_commands(
                        &workspace_root,
                        &run_context,
                        &checks,
                        Some(&runner),
                    );
                    if evaluation.interrupted_by_shutdown {
                        return Err(DaemonError::LocalTransport {
                            operation: "workflow_proof_check_shutdown",
                            message: "kernel is shutting down; workflow proof check interrupted"
                                .to_string(),
                        });
                    }
                    let failure_summary =
                        (!evaluation.passed).then(|| evaluation.failure_summary());
                    let mut sessions_write = self.session_store.write();
                    if let Ok(session) = sessions_write.get_session(&context.session_id) {
                        if let Some(node_run) = session
                            .workflow_run(&workflow_run_id)
                            .filter(|run| {
                                matches!(
                                    run.status(),
                                    crate::session::WorkflowRunStatus::Running
                                        | crate::session::WorkflowRunStatus::Waiting
                                )
                            })
                            .and_then(|run| {
                                run.node_runs().iter().find(|node| {
                                    node.id() == context.workflow_node_run_id
                                        && matches!(
                                            node.status(),
                                            crate::session::WorkflowNodeRunStatus::Running
                                                | crate::session::WorkflowNodeRunStatus::Waiting
                                        )
                                })
                            })
                        {
                            let prev_state = node_run.proof_check_state().cloned();
                            if evaluation.passed {
                                let next_state = crate::session::WorkflowNodeProofCheckState {
                                    passed: true,
                                    outcomes: evaluation.outcomes,
                                    best_failed_count: 0,
                                    stalled_rounds: prev_state
                                        .as_ref()
                                        .map_or(0, |s| s.stalled_rounds),
                                    reminder_count: prev_state
                                        .as_ref()
                                        .map_or(0, |s| s.reminder_count),
                                    last_counted_prompt_id: active_prompt_id.or_else(|| {
                                        prev_state.and_then(|s| s.last_counted_prompt_id)
                                    }),
                                    evaluated_at_ms: evaluation.evaluated_at_ms,
                                };
                                let _ = sessions_write.set_workflow_node_run_proof_check_state(
                                    &context.session_id,
                                    &workflow_run_id,
                                    &context.workflow_node_run_id,
                                    Some(next_state),
                                );
                            } else if let Some(prev) = prev_state {
                                // Turn-end settlement is the sole round counter: never stamp
                                // last_counted_prompt_id on a failing tool check or synthesize
                                // prev_state from None, so stalled_rounds still increments cleanly.
                                let last_counted_prompt_id =
                                    if prev.last_counted_prompt_id.as_deref()
                                        == active_prompt_id.as_deref()
                                    {
                                        None
                                    } else {
                                        prev.last_counted_prompt_id
                                    };
                                let next_state = crate::session::WorkflowNodeProofCheckState {
                                    passed: false,
                                    outcomes: evaluation.outcomes,
                                    best_failed_count: prev.best_failed_count,
                                    stalled_rounds: prev.stalled_rounds,
                                    reminder_count: prev.reminder_count,
                                    last_counted_prompt_id,
                                    evaluated_at_ms: evaluation.evaluated_at_ms,
                                };
                                let _ = sessions_write.set_workflow_node_run_proof_check_state(
                                    &context.session_id,
                                    &workflow_run_id,
                                    &context.workflow_node_run_id,
                                    Some(next_state),
                                );
                            }
                        }
                    }
                    if let Some(reason) = failure_summary {
                        warning = Some(reason);
                    }
                }
                None => {}
            }
        }
        let workflow_output_json = args.workflow_output_json.clone();
        let output = crate::session::WorkflowOutputPayload::new(
            workflow_output_json.clone(),
            Vec::<crate::session::WorkflowArtifactRef>::new(),
        );
        let workflow_run = if is_final {
            self.session_store
                .write()
                .submit_workflow_run_final_output(
                    &context.session_id,
                    &workflow_run_id,
                    &context.workflow_node_run_id,
                    output,
                    warning.is_none(),
                    warning.clone(),
                )?
        } else {
            self.session_store
                .write()
                .submit_workflow_run_intermediate_output(
                    &context.session_id,
                    &workflow_run_id,
                    &context.workflow_node_run_id,
                    output,
                    warning.is_none(),
                    warning.clone(),
                )?
        };
        let mut dispatches = WorkflowPromptDispatches::default();
        let event_kind = if is_final {
            "workflow.output.final"
        } else {
            "workflow.output.intermediate"
        };
        let output_preview = workflow_output_json.chars().take(500).collect::<String>();
        let source_agent_id = workflow_run
            .node_runs()
            .iter()
            .find(|node_run| node_run.id() == context.workflow_node_run_id)
            .map(|node_run| node_run.agent_id().to_string());
        let source_attachment_id =
            crate::scheduler::runtime::workflow_prompt_source_attachment_id(&workflow_run_id);
        dispatches.extend(self.metaagent_workflow_event_prompt_dispatches(
            &context.session_id,
            event_kind,
            source_agent_id.as_deref(),
            &source_attachment_id,
            if is_final {
                format!("Workflow run `{workflow_run_id}` submitted final output")
            } else {
                format!("Workflow run `{workflow_run_id}` submitted intermediate output")
            },
            if output_preview.trim().is_empty() {
                format!("Workflow run `{workflow_run_id}` submitted an empty output.")
            } else {
                format!(
                    "Workflow run `{workflow_run_id}` submitted output: {}",
                    output_preview.trim()
                )
            },
            serde_json::json!({
                "workflow_run_id": workflow_run.id(),
                "workflow_node_run_id": context.workflow_node_run_id,
                "kind": event_kind,
                "valid": warning.is_none(),
                "warning": warning.clone(),
                "output": workflow_output_json,
            }),
        ));
        if is_final
            && warning.is_none()
            && workflow_run.publication_invocation().is_some()
            && !defer_prompt_settlement
        {
            let max_turns = self.workflow_max_turns(&context.session_id);
            // The provider run executing this node's turn is the one calling the output tool:
            // the node run names it in the same write that completes it, whether or not the
            // provider turn's own settlement follows.
            let ran_on = source_agent_id
                .as_deref()
                .and_then(|agent_id| {
                    self.provider_store
                        .get_run_for_agent(&context.session_id, agent_id)
                })
                .map(|run| crate::session::WorkflowNodeRunProvider::from(&run));
            let activity_mutation = self.begin_managed_activity_mutation();
            let update = self
                .session_store
                .write()
                .complete_workflow_node_run_from_output(
                    &context.session_id,
                    &workflow_run_id,
                    &context.workflow_node_run_id,
                    max_turns,
                    ran_on,
                )?;
            self.persist_workflow_runtime_session_with_activity_mutation(
                &context.session_id,
                "workflow_runtime_output_completed",
                activity_mutation,
            )?;
            dispatches.extend(self.workflow_prepare_dispatches(
                &context.session_id,
                &workflow_run_id,
                &update.dispatches,
            )?);
            if !self.workflow_publication_prompt_waits_for_provider_completion(
                &context.session_id,
                &workflow_run_id,
                &context.workflow_node_run_id,
            )? {
                dispatches.extend(self.workflow_settle_completed_publication_prompt(
                    &context.session_id,
                    &workflow_run_id,
                    &context.workflow_node_run_id,
                )?);
            }
        }
        if !is_final && warning.is_none() {
            self.session_store
                .write()
                .record_workflow_intermediate_output_event(
                    &context.session_id,
                    &workflow_run_id,
                    &context.workflow_node_run_id,
                )?;
        }
        let output_valid = warning.is_none();
        Ok((
            crate::transport::runtime_tools::RuntimeToolResult {
                ok: true,
                payload: serde_json::json!({
                    "submitted": true,
                    "valid": output_valid,
                    "warning": warning,
                    "workflow_run_id": workflow_run.id(),
                    "workflow_node_run_id": context.workflow_node_run_id,
                    "next_action": workflow_output_submission_next_action(
                        is_final,
                        output_valid,
                    ),
                }),
            },
            dispatches,
        ))
    }

    fn validate_workflow_runtime_schema_ref(
        &self,
        context: &crate::transport::runtime_tools::WorkflowRuntimeToolContext,
        schema_ref: &str,
        output_json: &str,
    ) -> Result<(), String> {
        let workflow_schema = {
            let store = self.session_store.read();
            store
                .resolve_workflow_run_ref(&context.session_id, &context.workflow_run_ref)
                .ok()
                .and_then(|workflow_run| {
                    store
                        .resolve_workflow_ref(&context.session_id, workflow_run.workflow_id())
                        .ok()
                })
                .and_then(|workflow| {
                    workflow
                        .schema(schema_ref)
                        .map(|schema| schema.schema().clone())
                })
        };
        if let Some(schema) = workflow_schema {
            crate::transport::runtime_tools::validate_json_output_schema(
                schema_ref,
                &schema,
                output_json,
            )
        } else {
            crate::transport::runtime_tools::validate_workflow_handoff_schema(
                schema_ref,
                output_json,
            )
        }
    }

    fn workflow_publication_prompt_waits_for_provider_completion(
        &self,
        session_id: &str,
        workflow_run_id: &str,
        workflow_node_run_id: &str,
    ) -> Result<bool, DaemonError> {
        let workflow_run = self
            .session_store
            .read()
            .resolve_workflow_run_ref(session_id, workflow_run_id)?;
        let Some(node_run) = workflow_run
            .node_runs()
            .iter()
            .find(|node_run| node_run.id() == workflow_node_run_id)
        else {
            return Ok(false);
        };
        let Some(run) = self
            .provider_store
            .get_run_for_agent(session_id, node_run.agent_id())
        else {
            return Ok(false);
        };
        if !crate::provider::provider_run_waits_for_workflow_publication_completion(&run) {
            return Ok(false);
        }
        let agent_id = node_run.agent_id().to_string();
        let session = self.session_store.get_session(session_id)?;
        let active_prompt_matches = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .is_some_and(|prompt| {
                prompt.workflow_run_id() == Some(workflow_run_id)
                    && prompt.workflow_node_run_id() == Some(workflow_node_run_id)
            });
        if !active_prompt_matches {
            return Ok(false);
        }
        Ok(true)
    }

    fn workflow_settle_completed_publication_prompt(
        &self,
        session_id: &str,
        workflow_run_id: &str,
        workflow_node_run_id: &str,
    ) -> Result<WorkflowPromptDispatches, DaemonError> {
        let workflow_run = self
            .session_store
            .read()
            .resolve_workflow_run_ref(session_id, workflow_run_id)?;
        if workflow_run.publication_invocation().is_none()
            || !matches!(
                workflow_run.status(),
                crate::session::WorkflowRunStatus::Completed
                    | crate::session::WorkflowRunStatus::Failed
                    | crate::session::WorkflowRunStatus::Stopped
            )
        {
            return Ok(WorkflowPromptDispatches::default());
        }
        let Some(node_run) = workflow_run
            .node_runs()
            .iter()
            .find(|node_run| node_run.id() == workflow_node_run_id)
        else {
            return Ok(WorkflowPromptDispatches::default());
        };
        let released_workflow_claims =
            self.release_completed_workflow_write_claims(session_id, &workflow_run);
        let agent_id = node_run.agent_id().to_string();
        let session = self.session_store.get_session(session_id)?;
        let Some(active_prompt) = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
        else {
            let mut dispatches = WorkflowPromptDispatches::default();
            if released_workflow_claims > 0 {
                dispatches.extend(self.workflow_retry_blocked_claims());
            }
            return Ok(dispatches);
        };
        if active_prompt.workflow_run_id() != Some(workflow_run_id)
            || active_prompt.workflow_node_run_id() != Some(workflow_node_run_id)
        {
            let mut dispatches = WorkflowPromptDispatches::default();
            if released_workflow_claims > 0 {
                dispatches.extend(self.workflow_retry_blocked_claims());
            }
            return Ok(dispatches);
        }
        let provider_run_id = self
            .provider_store
            .get_run_for_agent(session_id, &agent_id)
            .map(|run| run.id().to_string());
        let next_queued_prompt = provider_run_id
            .as_deref()
            .and_then(|provider_run_id| self.provider_store.get_run(provider_run_id).ok())
            .filter(|run| run.state() == crate::provider::ProviderRunState::Running)
            .and_then(|_| {
                self.prompt_state_owner
                    .peek_next_queued_prompt(&session, &agent_id)
            });
        let completion = if let Some(next_queued_prompt) = next_queued_prompt.as_ref() {
            self.complete_local_prompt_with_queued_advance(
                session_id,
                &agent_id,
                provider_run_id.as_deref(),
                next_queued_prompt,
            )?
        } else {
            self.complete_local_prompt_without_advance(
                session_id,
                &agent_id,
                provider_run_id.as_deref(),
            )?
        };
        let mut dispatches = WorkflowPromptDispatches::default();
        if let Some(mut completion) = completion {
            if completion.completion.started_next.is_none()
                && next_queued_prompt.is_some()
                && provider_run_id
                    .as_deref()
                    .and_then(|id| self.provider_store.get_run(id).ok())
                    .is_some_and(|run| {
                        self.project_prompt_provider_requires_resolution(&session, &run)
                    })
            {
                dispatches
                    .project_queue_promotions
                    .push((session_id.to_string(), agent_id.clone()));
            }
            match completion.dispatch.take() {
                Some(super::owned::NextPromptDispatch::Submit(dispatch)) => {
                    dispatches.local.push(dispatch)
                }
                Some(super::owned::NextPromptDispatch::Failed(dispatch, error)) => {
                    dispatches.failed_local.push((dispatch, error))
                }
                None => {}
            }
            if completion.released_claim || released_workflow_claims > 0 {
                dispatches.extend(self.workflow_retry_blocked_claims());
            }
        } else if released_workflow_claims > 0 {
            dispatches.extend(self.workflow_retry_blocked_claims());
        }
        dispatches.extend(self.workflow_maybe_start_next_queued_prompt(session_id));
        Ok(dispatches)
    }
}

fn workflow_output_submission_next_action(is_final: bool, valid: bool) -> String {
    match (is_final, valid) {
        (true, true) => crate::prompt_assembly::render_configured_prompt(
            "workflow/output-submission-final-valid",
            crate::prompt_assembly::bundled_prompt_template(
                "workflow/output-submission-final-valid",
            )
            .expect("workflow final-valid prompt must be registered"),
            &[],
        ),
        (true, false) => crate::prompt_assembly::render_configured_prompt(
            "workflow/output-submission-final-invalid",
            crate::prompt_assembly::bundled_prompt_template(
                "workflow/output-submission-final-invalid",
            )
            .expect("workflow final-invalid prompt must be registered"),
            &[],
        ),
        (false, _) => crate::prompt_assembly::render_configured_prompt(
            "workflow/output-submission-intermediate",
            crate::prompt_assembly::bundled_prompt_template(
                "workflow/output-submission-intermediate",
            )
            .expect("workflow intermediate-output prompt must be registered"),
            &[],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::workflow_output_submission_next_action;

    #[test]
    fn workflow_output_submission_next_action_cases() {
        {
            eprintln!("case: invalid_final_output_submission_requires_revision");
            let action = workflow_output_submission_next_action(true, false);
            assert!(action.contains("failed validation"));
            assert!(action.contains("call validate_and_submit_workflow_run_output again"));
            assert!(action.contains("Do not finish"));
        }
        {
            eprintln!("case: valid_final_output_submission_allows_turn_completion");
            let action = workflow_output_submission_next_action(true, true);
            assert!(action.contains("submitted and validated"));
            assert!(action.contains("Finish this same workflow turn"));
        }
    }
}
