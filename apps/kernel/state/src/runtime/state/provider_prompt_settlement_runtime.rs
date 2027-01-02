// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

const STRUCTURED_PROMPT_SETTLE_QUIET_FOR: std::time::Duration =
    std::time::Duration::from_millis(50);
/// Row 1477: maximum time a turn may remain in `ActiveTurnPhase::Settling` with zero in-flight
/// runtime tool calls before the kernel resolves it (completes with recorded output or fails).
pub const DEFAULT_SETTLING_DEADLINE_MS: u64 = 8_000;
const WORKFLOW_MISSING_OUTPUT_SETTLE_QUIET_FOR: std::time::Duration =
    std::time::Duration::from_millis(
        crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 50,
    );

impl KernelRuntimeState {
    pub async fn settle_owned_provider_prompt(
        &self,
        session_id: &str,
        provider_run_id: &str,
        prompt_completed: bool,
        saw_settlement_blocking_activity: bool,
        force: bool,
    ) -> Result<crate::app::ProviderRunExitSessionSummary, DaemonError> {
        let completed = prompt_completed
            || self
                .owned
                .prompt_completion_settlement_pending(provider_run_id);
        let settled = self
            .settle_owned_provider_prompt_once(
                session_id,
                provider_run_id,
                prompt_completed,
                saw_settlement_blocking_activity,
                force,
            )
            .await;
        let refused_write = matches!(
            &settled,
            Err(DaemonError::LocalTransport { operation, .. }) if operation.starts_with("agent.lifecycle")
        );
        if refused_write && completed {
            // G18: the provider's completion signal is consumed; retry this
            // settlement so a refused durable write does not leave the agent
            // busy after the writer recovers.
            self.owned.retry_failed_prompt_settlement(provider_run_id);
        }
        if settled.is_ok() {
            if let Err(error) = self.adopt_pending_provider_turn(session_id, provider_run_id) {
                // The prompt is settled; the own turn stays pending and the next batch that
                // still reports it adopts it.
                crate::logging::warn_with_fields(
                    "runtime.agent_lifecycle",
                    "adopting the provider's own turn after a settlement failed",
                    serde_json::json!({
                        "session_id": session_id,
                        "provider_run_id": provider_run_id,
                        "error": error.to_string(),
                    }),
                );
            }
        }
        settled
    }

    async fn settle_owned_provider_prompt_once(
        &self,
        session_id: &str,
        provider_run_id: &str,
        prompt_completed: bool,
        saw_settlement_blocking_activity: bool,
        force: bool,
    ) -> Result<crate::app::ProviderRunExitSessionSummary, DaemonError> {
        let mut history_flush_failed = false;
        if force
            || prompt_completed
            || self
                .owned
                .prompt_completion_settlement_pending(provider_run_id)
        {
            if let Err(error) = self.flush_provider_history(provider_run_id).await {
                if matches!(error, DaemonError::StorageFull { .. }) {
                    return Err(error);
                }
                history_flush_failed = true;
                crate::logging::warn_with_fields(
                    "daemon.provider_output",
                    "history flush failed during prompt settlement; will fail the matched turn",
                    serde_json::json!({
                        "session_id": session_id,
                        "provider_run_id": provider_run_id,
                        "prompt_completed": prompt_completed,
                        "force": force,
                        "error": error.to_string(),
                    }),
                );
            }
        }
        let owned = &self.owned;
        let provider_run = owned.ensure_provider_run_in_session(session_id, provider_run_id)?;
        let agent_id = provider_run
            .agent_instance_id()
            .map(str::to_string)
            .ok_or_else(|| DaemonError::AgentNotFound {
                agent_id: "provider run has no agent".to_string(),
            })?;
        if owned
            .provider_store
            .get_run_for_agent(session_id, &agent_id)
            .is_some_and(|current| {
                current.id() != provider_run_id
                    && current.state() != crate::provider::ProviderRunState::Ended
            })
        {
            if owned.clear_prompt_activity(provider_run_id) {
                self.spawn_workflow_prompt_dispatches(owned.workflow_retry_blocked_claims());
            }
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: false,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        }
        let session = owned.session_store.get_session(session_id)?;
        // An ended run settles only the prompt that held it: forcing a newer
        // prompt closed here would report a turn the provider never ran as
        // completed (m3h).
        let active_prompt = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .filter(|prompt| {
                provider_run.state() != crate::provider::ProviderRunState::Ended
                    || crate::runtime::prompt_state::prompt_holds_provider_run(
                        prompt,
                        &provider_run,
                        &session,
                        &owned.provider_store,
                    )
            });
        let Some(mut active_prompt) = active_prompt else {
            if !force && !prompt_completed {
                crate::logging::debug_with_fields(
                    "daemon.provider",
                    "settle provider prompt skipped without completion signal",
                    serde_json::json!({
                        "session_id": session_id,
                        "provider_run_id": provider_run_id,
                        "agent_id": agent_id,
                        "prompt_completed": prompt_completed,
                        "force": force,
                    }),
                );
                return Ok(crate::app::ProviderRunExitSessionSummary {
                    had_active_prompt: false,
                    cancelled_prompt: false,
                    started_next_prompt: false,
                });
            }
            crate::logging::debug_with_fields(
                "daemon.provider",
                "settle provider prompt found no active prompt",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "agent_id": agent_id,
                    "prompt_completed": prompt_completed,
                    "force": force,
                }),
            );
            if owned.clear_prompt_activity(provider_run_id) {
                self.spawn_workflow_prompt_dispatches(owned.workflow_retry_blocked_claims());
            }
            if prompt_completed {
                self.release_tasks_held_for_notification(session_id, &agent_id, provider_run_id)
                    .await?;
            }
            self.observe_git_after_provider_activity_if_pending(provider_run_id)
                .await;
            let _ = owned.sync_focused_provider_run_if_idle(session_id);
            let _ = owned.session_snapshot(session_id);
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: false,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        };
        if active_prompt.is_external() {
            crate::logging::debug_with_fields(
                "daemon.provider",
                "settle provider prompt ignored external active prompt",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "agent_id": agent_id,
                    "prompt_id": active_prompt.id(),
                    "prompt_completed": prompt_completed,
                    "force": force,
                }),
            );
            if owned.clear_prompt_activity(provider_run_id) {
                self.spawn_workflow_prompt_dispatches(owned.workflow_retry_blocked_claims());
            }
            self.observe_git_after_provider_activity_if_pending(provider_run_id)
                .await;
            let _ = owned.sync_focused_provider_run_if_idle(session_id);
            let _ = owned.session_snapshot(session_id);
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: false,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        }
        if history_flush_failed {
            let reason = if prompt_completed {
                super::structured_provider_output_runtime::HISTORY_WRITE_FAILED_TURN_ENDED
            } else {
                super::structured_provider_output_runtime::HISTORY_WRITE_FAILED_TURN_UNFINISHED
            };
            let outcome =
                super::structured_provider_output_runtime::history_write_failure_outcome(reason);
            let had_active_prompt = self
                .fail_owned_provider_prompt_with_termination_if_matches(
                    session_id,
                    provider_run_id,
                    reason,
                    false,
                    Some(active_prompt.id()),
                    None,
                    Some(outcome),
                )
                .await?;
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        }
        if prompt_completed {
            owned.mark_prompt_completion_recorded(provider_run_id);
        }
        if !force && active_prompt.delivery_pending() {
            owned.schedule_provider_output_check_after(
                provider_run_id,
                STRUCTURED_PROMPT_SETTLE_QUIET_FOR,
            );
            crate::logging::debug_with_fields(
                "daemon.provider",
                "provider settlement ignored before prompt delivery acknowledgement",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "agent_id": agent_id,
                    "prompt_id": active_prompt.id(),
                    "prompt_completed": prompt_completed,
                }),
            );
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: true,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        }

        let completion_recorded = owned.prompt_completion_recorded(provider_run_id);
        let settlement_pending = owned.prompt_completion_settlement_pending(provider_run_id);
        let requires_authoritative_turn_completion =
            crate::provider::provider_run_requires_authoritative_turn_completion(&provider_run);
        let active_turn_state = owned
            .active_turns
            .get(provider_run_id)
            .filter(|turn| turn.prompt_id == active_prompt.id());
        let completion_retry_observed_at_ms = active_turn_state
            .as_ref()
            .and_then(|turn| turn.completion_retry_observed_at_ms);
        let settling_since_ms = active_turn_state
            .as_ref()
            .filter(|turn| turn.phase == crate::app::ActiveTurnPhase::Settling)
            .and_then(|turn| turn.settling_since_ms);
        // An adapter that requires authoritative turn completion does not
        // record assistant-message completions in `completion_recorded`. This
        // flag retains the authoritative turn signal from `prompt_completed`; the
        // retry timestamp preserves the same signal after a durable-write
        // failure. Record it before the in-flight tool guard so a deferred
        // completion can finish when the tool handler returns.
        let authoritative_completion_observed = requires_authoritative_turn_completion
            && (completion_recorded || completion_retry_observed_at_ms.is_some());
        // A provider can report turn completion while an MCP HTTP request from
        // that turn is still executing. Keep the prompt (and its origin) live
        // until the handler returns; its guard schedules the next output check.
        // Only enter `Settling` when a completion/settlement signal actually arrived;
        // mid-turn output batches during an MCP tool call must keep phase Running.
        if !force
            && active_prompt.status() != crate::session::PromptStatus::Cancelling
            && owned
                .runtime_tool_call_activity
                .active_count(provider_run_id)
                > 0
        {
            if prompt_completed
                || authoritative_completion_observed
                || settlement_pending
                || completion_recorded
            {
                owned.note_prompt_settlement_requested(provider_run_id);
            }
            crate::logging::debug_with_fields(
                "daemon.provider",
                "provider completion awaits in-flight runtime tools",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "agent_id": agent_id,
                    "prompt_id": active_prompt.id(),
                    "in_flight_tool_calls": owned.runtime_tool_call_activity.active_count(provider_run_id),
                }),
            );
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: true,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        }
        // Row 1477: bound how long a turn may sit in `Settling` with zero in-flight runtime tools.
        // Once the deadline expires, complete if completion or response output arrived, else fail
        // cleanly so a turn can never remain stuck in `phase=settling` for hours.
        let settling_deadline_ms = owned
            .settling_deadline_ms
            .load(std::sync::atomic::Ordering::Relaxed);
        let settling_elapsed_ms =
            settling_since_ms.map(|since| crate::session::unix_epoch_ms().saturating_sub(since));
        let settling_deadline_reached =
            !force && settling_elapsed_ms.is_some_and(|elapsed| elapsed >= settling_deadline_ms);
        if settling_deadline_reached {
            let has_completion_or_output = prompt_completed
                || completion_recorded
                || authoritative_completion_observed
                || owned.prompt_has_response_content(provider_run_id);
            crate::logging::warn_with_fields(
                "daemon.provider",
                "provider settling deadline reached; forcing turn resolution",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "agent_id": agent_id,
                    "prompt_id": active_prompt.id(),
                    "settling_elapsed_ms": settling_elapsed_ms,
                    "settling_deadline_ms": settling_deadline_ms,
                    "has_completion_or_output": has_completion_or_output,
                }),
            );
            if !has_completion_or_output {
                let _ = self
                    .fail_owned_provider_prompt_with_termination_if_matches(
                        session_id,
                        provider_run_id,
                        "Provider turn stalled while settling",
                        false,
                        Some(active_prompt.id()),
                        None,
                        Some(crate::provider::TurnOutcome::new(
                            crate::provider::TurnOutcomeKind::StreamEnded,
                            true,
                            "Provider turn stalled while settling",
                        )),
                    )
                    .await?;
                return Ok(crate::app::ProviderRunExitSessionSummary {
                    had_active_prompt: true,
                    cancelled_prompt: true,
                    started_next_prompt: false,
                });
            }
        }
        let effective_force = force || settling_deadline_reached;
        if !effective_force
            && requires_authoritative_turn_completion
            && !prompt_completed
            && !authoritative_completion_observed
        {
            let recheck = settling_elapsed_ms
                .map(|elapsed| {
                    std::time::Duration::from_millis(
                        settling_deadline_ms
                            .saturating_sub(elapsed)
                            .clamp(50, 1_000),
                    )
                })
                .unwrap_or(STRUCTURED_PROMPT_SETTLE_QUIET_FOR);
            owned.schedule_provider_output_check_after(provider_run_id, recheck);
            crate::logging::debug_with_fields(
                "daemon.provider",
                "provider prompt settlement waits for authoritative turn completion",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "agent_id": agent_id,
                    "prompt_id": active_prompt.id(),
                    "completion_recorded": completion_recorded,
                    "settlement_pending": settlement_pending,
                }),
            );
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: true,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        }
        if !effective_force
            && !requires_authoritative_turn_completion
            && (prompt_completed || settlement_pending)
        {
            let quiet_after_response = owned.prompt_output_quiet_after_response(
                provider_run_id,
                STRUCTURED_PROMPT_SETTLE_QUIET_FOR,
            );
            if !settlement_pending || saw_settlement_blocking_activity || !quiet_after_response {
                owned.note_prompt_settlement_requested(provider_run_id);
                let _ = owned.session_snapshot(session_id);
                crate::logging::debug_with_fields(
                    "daemon.provider",
                    "provider completion is draining final output",
                    serde_json::json!({
                        "session_id": session_id,
                        "provider_run_id": provider_run_id,
                        "agent_id": agent_id,
                        "prompt_id": active_prompt.id(),
                        "settlement_pending": settlement_pending,
                        "saw_settlement_blocking_activity": saw_settlement_blocking_activity,
                        "quiet_after_response": quiet_after_response,
                    }),
                );
                return Ok(crate::app::ProviderRunExitSessionSummary {
                    had_active_prompt: true,
                    cancelled_prompt: false,
                    started_next_prompt: false,
                });
            }
        }
        let is_workflow_prompt = active_prompt.workflow_run_id().is_some();
        if is_workflow_prompt && !effective_force && !prompt_completed && !settlement_pending {
            if completion_recorded {
                owned.note_prompt_settlement_requested(provider_run_id);
                let _ = owned.session_snapshot(session_id);
            }
            crate::logging::debug_with_fields(
                "daemon.provider",
                "workflow provider prompt settlement skipped until provider completion",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "agent_id": agent_id,
                    "prompt_id": active_prompt.id(),
                    "settlement_pending": settlement_pending,
                    "saw_settlement_blocking_activity": saw_settlement_blocking_activity,
                    "completion_recorded": completion_recorded,
                }),
            );
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: true,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        }
        if !effective_force && !prompt_completed && !settlement_pending && completion_recorded {
            owned.note_prompt_settlement_requested(provider_run_id);
            let _ = owned.session_snapshot(session_id);
            if saw_settlement_blocking_activity {
                crate::logging::debug_with_fields(
                    "daemon.provider",
                    "provider completion is draining final output",
                    serde_json::json!({
                        "session_id": session_id,
                        "provider_run_id": provider_run_id,
                        "agent_id": agent_id,
                        "prompt_id": active_prompt.id(),
                    }),
                );
                return Ok(crate::app::ProviderRunExitSessionSummary {
                    had_active_prompt: true,
                    cancelled_prompt: false,
                    started_next_prompt: false,
                });
            }
        }
        if !effective_force && !prompt_completed && !settlement_pending && !completion_recorded {
            crate::logging::debug_with_fields(
                "daemon.provider",
                "settle provider prompt skipped until provider completion",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "agent_id": agent_id,
                    "active_prompt_status": active_prompt.status(),
                }),
            );
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: true,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        }

        if !effective_force
            && !prompt_completed
            && completion_recorded
            && saw_settlement_blocking_activity
        {
            owned.note_prompt_settlement_requested(provider_run_id);
            let _ = owned.session_snapshot(session_id);
            crate::logging::debug_with_fields(
                "daemon.provider",
                "provider completion is draining final output",
                serde_json::json!({
                    "session_id": session_id,
                    "provider_run_id": provider_run_id,
                    "agent_id": agent_id,
                    "prompt_id": active_prompt.id(),
                }),
            );
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: true,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        }

        if owned.config_projection.snapshot().room_agent_tools {
            self.observe_git_after_prompt_completion(provider_run_id, &active_prompt)
                .await;
            // Git observation yields to cancellation and run replacement. Revalidate
            // before crediting progress or settling the captured turn.
            let current = owned
                .prompt_state_owner
                .active_prompt_for_agent(&owned.session_store.get_session(session_id)?, &agent_id);
            let same_run = owned
                .provider_store
                .get_latest_run_for_agent(session_id, &agent_id)
                .is_some_and(|run| run.id() == provider_run_id);
            let Some(current) = current.filter(|p| p.id() == active_prompt.id() && same_run) else {
                return Ok(crate::app::ProviderRunExitSessionSummary {
                    had_active_prompt: false,
                    cancelled_prompt: false,
                    started_next_prompt: false,
                });
            };
            active_prompt = current;
            if active_prompt.status() != crate::session::PromptStatus::Cancelling {
                owned.record_agent_artifact_progress(
                    session_id,
                    &agent_id,
                    &active_prompt,
                    provider_run_id,
                )?;
            }
        }

        if active_prompt.status() == crate::session::PromptStatus::Cancelling {
            if !force && completion_recorded && saw_settlement_blocking_activity {
                owned.note_prompt_settlement_requested(provider_run_id);
                let _ = owned.session_snapshot(session_id);
                return Ok(crate::app::ProviderRunExitSessionSummary {
                    had_active_prompt: true,
                    cancelled_prompt: false,
                    started_next_prompt: false,
                });
            }
            if owned
                .provider_store
                .run_uses_structured_prompt_io(&provider_run)
            {
                self.finish_owned_prompt_abort(
                    &crate::app::KernelPromptAbortDispatch {
                        session_id: session_id.into(),
                        provider_run_id: provider_run_id.into(),
                        prompt_id: active_prompt.id().into(),
                        source_attachment_id: active_prompt.source_attachment_id().into(),
                        pty_input: b"\x03",
                    },
                    false,
                )
                .await?;
                return Ok(crate::app::ProviderRunExitSessionSummary {
                    had_active_prompt: true,
                    cancelled_prompt: true,
                    started_next_prompt: owned
                        .prompt_state_owner
                        .active_prompt_for_agent(
                            &owned.session_store.get_session(session_id)?,
                            &agent_id,
                        )
                        .is_some(),
                });
            }
            let task_settlement = owned.settle_agent_task(
                session_id,
                &agent_id,
                &active_prompt,
                provider_run_id,
                true,
            )?;
            // MP-08/MP-10/MP-11: Resume waits for the cancelling prompt to
            // disappear; finalizing stops its workflow step before that disappearance,
            // so settlement cannot stop the resumed invocation.
            let cancellation = self
                .finalize_cancelled_prompt(
                    session_id,
                    &agent_id,
                    active_prompt.id(),
                    Some(provider_run_id),
                )
                .await?;
            if let Err(error) = Box::pin(
                self.finish_agent_task_settlement_outside_lanes(task_settlement, &active_prompt),
            )
            .await
            {
                // Prompt completion is already committed. Ledger supervision
                // errors cannot strand a promoted prompt or skip run retirement.
                crate::logging::warn_with_fields(
                    "daemon.agent_task",
                    "task outcome supervision failed after prompt settlement",
                    serde_json::json!({"session_id":session_id,"agent_id":agent_id,"error":error.to_string()}),
                );
            }
            if cancellation.released_claim {
                self.spawn_workflow_prompt_dispatches(owned.workflow_retry_blocked_claims());
            }
            if let Some(dispatch) = cancellation.dispatch {
                if let Err(error) = self
                    .enqueue_prompt_dispatch_after_liveness(&dispatch, owned)
                    .await
                {
                    let _ = self.fail_prompt_dispatch(dispatch, error).await;
                }
            } else {
                self.retire_stale_local_run_after_turn_end(session_id, &agent_id)
                    .await;
            }
            if cancellation.queue_head_deferred {
                Box::pin(
                    self.advance_project_queued_prompt_after_settlement(session_id, &agent_id),
                )
                .await;
            }
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt: true,
                cancelled_prompt: true,
                started_next_prompt: cancellation.cancellation.started_next.is_some(),
            });
        }

        if !force
            && !requires_authoritative_turn_completion
            && (prompt_completed || settlement_pending)
        {
            if let (Some(workflow_run_id), Some(workflow_node_run_id)) = (
                active_prompt.workflow_run_id(),
                active_prompt.workflow_node_run_id(),
            ) {
                if !owned.workflow_prompt_has_completion_output(
                    session_id,
                    workflow_run_id,
                    workflow_node_run_id,
                    provider_run_id,
                ) && !owned.prompt_output_quiet_after_response(
                    provider_run_id,
                    WORKFLOW_MISSING_OUTPUT_SETTLE_QUIET_FOR,
                ) {
                    owned.note_prompt_settlement_requested(provider_run_id);
                    owned.schedule_provider_output_check_when_quiet(
                        provider_run_id,
                        WORKFLOW_MISSING_OUTPUT_SETTLE_QUIET_FOR,
                    );
                    let _ = owned.session_snapshot(session_id);
                    return Ok(crate::app::ProviderRunExitSessionSummary {
                        had_active_prompt: true,
                        cancelled_prompt: false,
                        started_next_prompt: false,
                    });
                }
            }
        }
        let mut proof_check_failure: Option<String> = None;
        let mut skip_workflow_completion = false;
        let mut proof_deferred_to_wait = false;
        let mut _workflow_proof_in_flight_guard = None;
        if let (Some(workflow_run_id), Some(workflow_node_run_id)) = (
            active_prompt.workflow_run_id(),
            active_prompt.workflow_node_run_id(),
        ) {
            let provider_healthy = provider_run.state()
                == crate::provider::ProviderRunState::Running
                && owned
                    .provider_run_terminal_diagnostic(provider_run_id)
                    .is_none();
            if !force
                && provider_healthy
                && !owned.workflow_prompt_has_completion_output(
                    session_id,
                    workflow_run_id,
                    workflow_node_run_id,
                    provider_run_id,
                )
            {
                if owned.config_projection.snapshot().room_agent_tools {
                    owned.ensure_agent_task(
                        session_id,
                        &agent_id,
                        &active_prompt,
                        Some(provider_run_id),
                    )?;
                }
                let activity = owned.begin_managed_activity_mutation();
                let follow_up = crate::app::workflow_output_follow_up::prepare_follow_up(
                    &owned.session_store,
                    &owned.prompt_state_owner,
                    &owned.durable_state_store,
                    session_id,
                    &active_prompt,
                )?;
                if follow_up.is_some() {
                    activity.record();
                } else {
                    drop(activity);
                }
                if let Some(prompt) = follow_up {
                    owned.clear_prompt_activity(provider_run_id);
                    let _ = owned.session_snapshot(session_id)?;
                    self.spawn_prompt_dispatch(
                        crate::app::workflow_output_follow_up::local_dispatch(
                            session_id,
                            provider_run_id,
                            &prompt,
                        ),
                        self.provider_runtime_lanes.clone(),
                    );
                    return Ok(crate::app::ProviderRunExitSessionSummary {
                        had_active_prompt: true,
                        cancelled_prompt: false,
                        started_next_prompt: false,
                    });
                }
            }
            let step_has_proof_checks =
                crate::app::workflow_output_follow_up::workflow_step_has_proof_checks(
                    &owned.session_store,
                    session_id,
                    workflow_run_id,
                    workflow_node_run_id,
                )?;
            if step_has_proof_checks {
                // Row 3019: Always evaluate deterministic proof checks before completing a step,
                // outside sessions / prompt_state_owner locks, regardless of output shape or `force`.
                // Hold a per-(session, prompt) in-flight guard across the entire async proof evaluation
                // and settlement so concurrent settle triggers never run the same command twice.
                // An ordinary clean provider exit (`Ended` without a terminal diagnostic) still holds
                // and reminds by starting a replacement workflow run; only a real failure ends the step.
                let Some(guard) =
                    owned.acquire_workflow_proof_in_flight(session_id, active_prompt.id())
                else {
                    return Ok(crate::app::ProviderRunExitSessionSummary {
                        had_active_prompt: true,
                        cancelled_prompt: false,
                        started_next_prompt: false,
                    });
                };
                _workflow_proof_in_flight_guard = Some(guard);
                let has_terminal_diagnostic = owned
                    .provider_run_terminal_diagnostic(provider_run_id)
                    .is_some();
                let provider_can_remind = !has_terminal_diagnostic
                    && matches!(
                        provider_run.state(),
                        crate::provider::ProviderRunState::Running
                            | crate::provider::ProviderRunState::Ended
                    );
                if provider_can_remind {
                    if owned.config_projection.snapshot().room_agent_tools {
                        owned.ensure_agent_task(
                            session_id,
                            &agent_id,
                            &active_prompt,
                            Some(provider_run_id),
                        )?;
                    }
                    let owned_for_proof = owned.clone();
                    let session_id_for_proof = session_id.to_string();
                    let agent_id_for_proof = agent_id.clone();
                    let provider_run_id_for_proof = provider_run_id.to_string();
                    let active_prompt_for_proof = active_prompt.clone();
                    let proof_outcome = tokio::task::spawn_blocking(move || {
                        let runner =
                            super::workflow_proof_command::KernelWorkflowProofCommandRunner::for_prompt(
                                &owned_for_proof,
                                &session_id_for_proof,
                                &active_prompt_for_proof,
                                &agent_id_for_proof,
                                Some(provider_run_id_for_proof),
                            );
                        crate::app::workflow_output_follow_up::prepare_proof_follow_up_with_commands(
                            &owned_for_proof.session_store,
                            &owned_for_proof.agent_store,
                            &owned_for_proof.prompt_state_owner,
                            &owned_for_proof.durable_state_store,
                            &session_id_for_proof,
                            &active_prompt_for_proof,
                            runner
                                .as_ref()
                                .map(|r| r as &dyn crate::session::WorkflowProofCommandRunner),
                        )
                    })
                    .await
                    .map_err(|error| DaemonError::LocalTransport {
                        operation: "workflow_proof_follow_up_join",
                        message: format!("workflow proof check task failed: {error}"),
                    })??;
                    match proof_outcome {
                        crate::app::workflow_output_follow_up::ProofCheckFollowUpOutcome::Passed => {}
                        crate::app::workflow_output_follow_up::ProofCheckFollowUpOutcome::Skip => {
                            skip_workflow_completion = true;
                        }
                        crate::app::workflow_output_follow_up::ProofCheckFollowUpOutcome::DeferredToWait => {
                            proof_deferred_to_wait = true;
                        }
                        crate::app::workflow_output_follow_up::ProofCheckFollowUpOutcome::Shutdown => {
                            owned.clear_prompt_activity(provider_run_id);
                            return Ok(crate::app::ProviderRunExitSessionSummary {
                                had_active_prompt: true,
                                cancelled_prompt: false,
                                started_next_prompt: false,
                            });
                        }
                        crate::app::workflow_output_follow_up::ProofCheckFollowUpOutcome::HoldAndRemind {
                            prompt,
                            summary,
                        } => {
                            owned.begin_managed_activity_mutation().record();
                            owned.clear_prompt_activity(provider_run_id);
                            let target_provider_run_id = if provider_run.state()
                                == crate::provider::ProviderRunState::Ended
                            {
                                let started = self
                                    .with_app_side_effect(|app| {
                                        crate::scheduler::runtime::start_workflow_provider_run_for_agent(
                                            app,
                                            session_id,
                                            &agent_id,
                                        )
                                    })
                                    .await;
                                match started {
                                    Ok(started_run) => {
                                        match self.finish_prompt_provider_start(started_run).await {
                                            Ok(PromptProviderStart::Live(new_run_id)) => {
                                                owned.clear_prompt_activity(&new_run_id);
                                                Some(new_run_id)
                                            }
                                            Ok(PromptProviderStart::Stopped(_)) => {
                                                let _ = owned.session_snapshot(session_id)?;
                                                return Ok(
                                                    crate::app::ProviderRunExitSessionSummary {
                                                        had_active_prompt: true,
                                                        cancelled_prompt: true,
                                                        started_next_prompt: false,
                                                    },
                                                );
                                            }
                                            Err(error) => {
                                                active_prompt = prompt.clone();
                                                proof_check_failure = Some(format!(
                                                    "{summary}\nCould not restart the step agent for a reminder: {error}"
                                                ));
                                                None
                                            }
                                        }
                                    }
                                    Err(error) => {
                                        active_prompt = prompt.clone();
                                        proof_check_failure = Some(format!(
                                            "{summary}\nCould not restart the step agent for a reminder: {error}"
                                        ));
                                        None
                                    }
                                }
                            } else {
                                Some(provider_run_id.to_string())
                            };
                            if let Some(dispatch_run_id) = target_provider_run_id {
                                let _ = owned.session_snapshot(session_id)?;
                                self.spawn_prompt_dispatch(
                                    crate::app::workflow_output_follow_up::local_dispatch(
                                        session_id,
                                        &dispatch_run_id,
                                        &prompt,
                                    ),
                                    self.provider_runtime_lanes.clone(),
                                );
                                return Ok(crate::app::ProviderRunExitSessionSummary {
                                    had_active_prompt: true,
                                    cancelled_prompt: false,
                                    started_next_prompt: false,
                                });
                            }
                        }
                        crate::app::workflow_output_follow_up::ProofCheckFollowUpOutcome::Exhausted {
                            reason,
                        } => {
                            proof_check_failure = Some(reason);
                        }
                    }
                } else {
                    // Provider ended with a real failure/diagnostic: never bypass proof checks.
                    let owned_for_proof = owned.clone();
                    let session_id_for_proof = session_id.to_string();
                    let agent_id_for_proof = agent_id.clone();
                    let provider_run_id_for_proof = provider_run_id.to_string();
                    let active_prompt_for_proof = active_prompt.clone();
                    let read_only = tokio::task::spawn_blocking(move || {
                        let runner =
                            super::workflow_proof_command::KernelWorkflowProofCommandRunner::for_prompt(
                                &owned_for_proof,
                                &session_id_for_proof,
                                &active_prompt_for_proof,
                                &agent_id_for_proof,
                                Some(provider_run_id_for_proof),
                            );
                        crate::app::workflow_output_follow_up::evaluate_proof_checks_read_only_with_commands(
                            &owned_for_proof.session_store,
                            &owned_for_proof.agent_store,
                            &session_id_for_proof,
                            &active_prompt_for_proof,
                            runner
                                .as_ref()
                                .map(|r| r as &dyn crate::session::WorkflowProofCommandRunner),
                        )
                    })
                    .await
                    .map_err(|error| DaemonError::LocalTransport {
                        operation: "workflow_proof_read_only_join",
                        message: format!("workflow proof check task failed: {error}"),
                    })??;
                    match read_only {
                        crate::app::workflow_output_follow_up::ProofCheckReadOnlyOutcome::Passed => {}
                        crate::app::workflow_output_follow_up::ProofCheckReadOnlyOutcome::Skip => {
                            skip_workflow_completion = true;
                        }
                        crate::app::workflow_output_follow_up::ProofCheckReadOnlyOutcome::Shutdown => {
                            owned.clear_prompt_activity(provider_run_id);
                            return Ok(crate::app::ProviderRunExitSessionSummary {
                                had_active_prompt: true,
                                cancelled_prompt: false,
                                started_next_prompt: false,
                            });
                        }
                        crate::app::workflow_output_follow_up::ProofCheckReadOnlyOutcome::Failed(
                            reason,
                        ) => {
                            proof_check_failure = Some(reason);
                        }
                    }
                }
            }
        }
        if owned
            .structured_output_records
            .take_lost_history_write(provider_run_id, &Some(active_prompt.id().to_string()))
        {
            let reason = super::structured_provider_output_runtime::HISTORY_WRITE_FAILED_TURN_ENDED;
            let outcome =
                super::structured_provider_output_runtime::history_write_failure_outcome(reason);
            let had_active_prompt = self
                .fail_owned_provider_prompt_with_termination_if_matches(
                    session_id,
                    provider_run_id,
                    reason,
                    false,
                    Some(active_prompt.id()),
                    None,
                    Some(outcome),
                )
                .await?;
            return Ok(crate::app::ProviderRunExitSessionSummary {
                had_active_prompt,
                cancelled_prompt: false,
                started_next_prompt: false,
            });
        }
        // A provider can terminate at the same time that it reports the active prompt as
        // complete (for example, when a managed provider socket is replaced during recovery).
        // Keep this fact so the common completion path can create a replacement run for queued
        // work instead of leaving the queue parked behind the ended run.
        let output_follow_up_exhausted =
            owned.output_follow_up_exhausted(session_id, &active_prompt, Some(provider_run_id))?;
        let task_settlement = if output_follow_up_exhausted {
            owned.end_failed_agent_task_with_reason(
                session_id,
                &agent_id,
                &active_prompt,
                provider_run_id,
                crate::app::workflow_output_follow_up::EXHAUSTED_REASON,
            )?
        } else if let Some(reason) = proof_check_failure.as_deref() {
            owned.end_failed_agent_task_with_reason(
                session_id,
                &agent_id,
                &active_prompt,
                provider_run_id,
                reason,
            )?
        } else {
            owned.clear_unresponsive_turn_retries(&agent_id);
            let settled = owned.settle_agent_task(
                session_id,
                &agent_id,
                &active_prompt,
                provider_run_id,
                false,
            )?;
            if let Some((task, _)) = settled.as_ref() {
                owned.clear_goal_continuation_retries(&task.task_id);
            }
            settled
        };
        let workflow_task_pending = !output_follow_up_exhausted
            && proof_check_failure.is_none()
            && task_settlement.as_ref().is_some_and(|(task, _)| {
                !matches!(
                    task.state,
                    crate::durable_state::agent_lifecycle::ExecutionState::Done
                        | crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
                )
            });
        if proof_deferred_to_wait && !workflow_task_pending && proof_check_failure.is_none() {
            let owned_for_proof = owned.clone();
            let session_id_for_proof = session_id.to_string();
            let agent_id_for_proof = agent_id.clone();
            let provider_run_id_for_proof = provider_run_id.to_string();
            let active_prompt_for_proof = active_prompt.clone();
            let read_only = tokio::task::spawn_blocking(move || {
                let runner =
                    super::workflow_proof_command::KernelWorkflowProofCommandRunner::for_prompt(
                        &owned_for_proof,
                        &session_id_for_proof,
                        &active_prompt_for_proof,
                        &agent_id_for_proof,
                        Some(provider_run_id_for_proof),
                    );
                crate::app::workflow_output_follow_up::evaluate_proof_checks_read_only_with_commands(
                    &owned_for_proof.session_store,
                    &owned_for_proof.agent_store,
                    &session_id_for_proof,
                    &active_prompt_for_proof,
                    runner
                        .as_ref()
                        .map(|r| r as &dyn crate::session::WorkflowProofCommandRunner),
                )
            })
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "workflow_proof_read_only_join",
                message: format!("workflow proof check task failed: {error}"),
            })??;
            match read_only {
                crate::app::workflow_output_follow_up::ProofCheckReadOnlyOutcome::Passed => {}
                crate::app::workflow_output_follow_up::ProofCheckReadOnlyOutcome::Skip => {
                    skip_workflow_completion = true;
                }
                crate::app::workflow_output_follow_up::ProofCheckReadOnlyOutcome::Shutdown => {
                    owned.clear_prompt_activity(provider_run_id);
                    return Ok(crate::app::ProviderRunExitSessionSummary {
                        had_active_prompt: true,
                        cancelled_prompt: false,
                        started_next_prompt: false,
                    });
                }
                crate::app::workflow_output_follow_up::ProofCheckReadOnlyOutcome::Failed(
                    reason,
                ) => {
                    proof_check_failure = Some(reason);
                }
            }
        }
        let provider_run_was_running =
            provider_run.state() == crate::provider::ProviderRunState::Running;
        let next_queued_prompt_candidate = if provider_run_was_running {
            owned
                .prompt_state_owner
                .peek_next_queued_prompt(&owned.session_store.get_session(session_id)?, &agent_id)
        } else {
            None
        };
        // An ordinary provider has already discovered the reduced MCP surface.
        // Do not promote a workflow prompt onto it: complete the current turn
        // first, then the app-level queue path will replace the provider with a
        // workflow-scoped run before dispatching the queued prompt.
        let next_queued_workflow_requires_fresh_context = next_queued_prompt_candidate
            .as_ref()
            .filter(|prompt| {
                crate::scheduler::runtime::is_workflow_prompt_attachment(
                    prompt.source_attachment_id(),
                )
            })
            .map(|prompt| {
                owned.workflow_prompt_requires_fresh_provider_context(session_id, &agent_id, prompt)
            })
            .transpose()?
            .unwrap_or(false);
        // A deferred settings change belongs to the next turn. Route a queued
        // prompt through provider selection instead of promoting it on this run.
        let provider_run_stale = owned.agent_store.get_agent(&agent_id).ok().map_or_else(
            || provider_run.settings_stale() && provider_run.client_interface().is_chariox(),
            |agent| {
                super::agent_settings_change::run_profile_is_stale_for_agent(&provider_run, &agent)
            },
        );
        let defer_queued_prompt = is_workflow_prompt
            || owned.agent_store.has_pending_profile(&agent_id)
            || provider_run_stale
            || next_queued_prompt_candidate.as_ref().is_some_and(|prompt| {
                crate::scheduler::runtime::is_workflow_prompt_attachment(
                    prompt.source_attachment_id(),
                ) && (next_queued_workflow_requires_fresh_context
                    || !provider_run.workflow_tools_enabled())
            });
        let next_queued_prompt = (!defer_queued_prompt)
            .then_some(next_queued_prompt_candidate)
            .flatten();
        // Removing the active prompt is not the end of workflow settlement: the
        // path below still performs asynchronous post-provider work before it
        // records the workflow completion. Mark the run first so live orphan
        // reconciliation cannot stop a real run during that gap.
        let settling_workflow_run_id = active_prompt.workflow_run_id().map(str::to_string);
        if let Some(workflow_run_id) = settling_workflow_run_id.as_deref() {
            owned
                .session_store
                .write()
                .mark_workflow_run_settling(session_id, workflow_run_id)?;
        }
        let settlement_observed_at_ms =
            completion_retry_observed_at_ms.unwrap_or_else(crate::session::unix_epoch_ms);
        let (completion, workflow_dispatches) = if is_workflow_prompt {
            let activity_mutation = owned.begin_managed_activity_mutation();
            let reservation = owned.reserve_local_workflow_prompt_completion_if_matches(
                session_id,
                &agent_id,
                active_prompt.id(),
            );
            let reservation = match reservation {
                Ok(reservation) => reservation,
                Err(error) => {
                    if let Some(workflow_run_id) = settling_workflow_run_id.as_deref() {
                        owned
                            .clear_workflow_run_settling_and_archive(session_id, workflow_run_id)?;
                    }
                    return Err(error);
                }
            };
            let Some((reserved_prompt, queued_prompts)) = reservation else {
                if let Some(workflow_run_id) = settling_workflow_run_id.as_deref() {
                    owned.clear_workflow_run_settling_and_archive(session_id, workflow_run_id)?;
                }
                return Ok(crate::app::ProviderRunExitSessionSummary {
                    had_active_prompt: true,
                    cancelled_prompt: false,
                    started_next_prompt: false,
                });
            };
            let reserved_prompt_for_rollback = active_prompt.clone();
            let queued_prompts_for_rollback = queued_prompts.clone();
            let workflow_dispatches = match owned
                .workflow_complete_prompt_with_activity_mutation_and_rollback(
                    session_id,
                    &reserved_prompt,
                    super::workflow_completion_owned_state::EndedProviderTurn {
                        provider_run_id: Some(provider_run_id),
                        output_follow_up_exhausted,
                        proof_check_failure,
                        skip_workflow_completion,
                    },
                    Some(&agent_id),
                    activity_mutation,
                    || {
                        if let Err(error) = owned.restore_reserved_local_workflow_prompt(
                            session_id,
                            &agent_id,
                            reserved_prompt_for_rollback,
                            queued_prompts_for_rollback,
                        ) {
                            crate::logging::error_with_fields(
                                "daemon.provider",
                                "failed to restore provider prompt after workflow append failure",
                                serde_json::json!({
                                    "session_id": session_id,
                                    "provider_run_id": provider_run_id,
                                    "agent_id": agent_id,
                                    "error": error.to_string(),
                                }),
                            );
                        }
                    },
                ) {
                Ok(dispatches) => dispatches,
                Err(error) => {
                    if let Some(workflow_run_id) = settling_workflow_run_id.as_deref() {
                        owned
                            .clear_workflow_run_settling_and_archive(session_id, workflow_run_id)?;
                    }
                    if crate::durable_state::is_retryable_durable_write_error(&error) {
                        if let Some(delay_ms) = owned.active_turns.mark_completion_retry(
                            provider_run_id,
                            active_prompt.id(),
                            settlement_observed_at_ms,
                        ) {
                            owned.note_prompt_settlement_requested(provider_run_id);
                            owned.schedule_provider_output_check_after(
                                provider_run_id,
                                std::time::Duration::from_millis(delay_ms),
                            );
                        }
                    }
                    return Err(error);
                }
            };
            if let Some(workflow_run_id) = settling_workflow_run_id.as_deref() {
                owned.clear_workflow_run_settling_and_archive(session_id, workflow_run_id)?;
            }
            let completion = owned.finalize_reserved_local_workflow_prompt_completion(
                session_id,
                &agent_id,
                provider_run_id,
                reserved_prompt,
                settlement_observed_at_ms,
            )?;
            (completion, Some(workflow_dispatches))
        } else {
            let completion = if let Some(next_queued_prompt) = next_queued_prompt.as_ref() {
                // Keep the Vault-aware promotion future off the settlement caller's stack.
                Box::pin(self.complete_local_prompt_with_queued_advance_if_matches(
                    session_id,
                    &agent_id,
                    Some(provider_run_id),
                    next_queued_prompt,
                    Some(active_prompt.id()),
                ))
                .await
            } else {
                owned.complete_local_prompt_without_advance_if_matches(
                    session_id,
                    &agent_id,
                    Some(provider_run_id),
                    Some(active_prompt.id()),
                )
            };
            let completion = match completion {
                Ok(completion) => completion,
                Err(error) => {
                    if let Some(workflow_run_id) = settling_workflow_run_id.as_deref() {
                        owned
                            .clear_workflow_run_settling_and_archive(session_id, workflow_run_id)?;
                    }
                    return Err(error);
                }
            };
            let Some(completion) = completion else {
                if let Some(workflow_run_id) = settling_workflow_run_id.as_deref() {
                    owned.clear_workflow_run_settling_and_archive(session_id, workflow_run_id)?;
                }
                crate::logging::debug_with_fields(
                    "daemon.provider",
                    "ignored stale provider settlement after active prompt changed",
                    serde_json::json!({
                        "session_id": session_id,
                        "provider_run_id": provider_run_id,
                        "agent_id": agent_id,
                        "expected_prompt_id": active_prompt.id(),
                    }),
                );
                return Ok(crate::app::ProviderRunExitSessionSummary {
                    had_active_prompt: true,
                    cancelled_prompt: false,
                    started_next_prompt: false,
                });
            };
            (completion, None)
        };
        if let Err(error) = Box::pin(
            self.finish_agent_task_settlement_outside_lanes(task_settlement, &active_prompt),
        )
        .await
        {
            // Prompt completion is already committed. Ledger supervision
            // errors cannot strand a promoted prompt or skip run retirement.
            crate::logging::warn_with_fields(
                "daemon.agent_task",
                "task outcome supervision failed after prompt settlement",
                serde_json::json!({"session_id":session_id,"agent_id":agent_id,"error":error.to_string()}),
            );
        }
        self.observe_git_after_prompt_completion(provider_run_id, &completion.completion.completed)
            .await;
        crate::logging::debug_with_fields(
            "daemon.provider",
            "settled provider prompt",
            serde_json::json!({
                "session_id": session_id,
                "provider_run_id": provider_run_id,
                "agent_id": agent_id,
                "prompt_completed": prompt_completed,
                "force": force,
                "started_next": completion.completion.started_next.is_some(),
                "released_claim": completion.released_claim,
            }),
        );
        if let Some(started_next) = completion.completion.started_next.as_ref() {
            if crate::scheduler::runtime::is_workflow_prompt_attachment(
                started_next.source_attachment_id(),
            ) {
                // The promoted prompt may follow an ordinary user turn. Start its
                // workflow node before dispatch regardless of the completed prompt's origin.
                owned.workflow_mark_prompt_started(session_id, started_next)?;
            }
        }
        if completion.completion.completed.workflow_run_id().is_some() {
            let mut dispatches = workflow_dispatches
                .expect("workflow prompt completion should prepare workflow dispatches");
            // Completion persisted while the settlement reservation still held
            // the terminal run. Archive only after its claim cleanup has ended.
            owned
                .persist_workflow_runtime_session(session_id, "workflow_provider_prompt_settled")?;
            if completion.released_claim {
                dispatches.extend(owned.workflow_retry_blocked_claims());
            }
            let reuses_provider_run = dispatches
                .local
                .iter()
                .any(|dispatch| dispatch.provider_run_id == provider_run_id);
            if completion.completion.started_next.is_none()
                && !reuses_provider_run
                && !workflow_task_pending
            {
                if let Ok(outcome) = owned
                    .provider_store
                    .terminate_run_provider_only(session_id, provider_run_id)
                {
                    let retired_provider_run_id = outcome.run().id().to_string();
                    let _ = owned.clear_active_provider_run_session_pointer(
                        session_id,
                        &retired_provider_run_id,
                    );
                    owned.provider_run_projection.update(outcome.into_run());
                    let removal = self
                        .with_app_side_effect(|app| {
                            crate::app::ProviderLaunchProcessRuntime::new(app)
                                .remove_run(&retired_provider_run_id)
                        })
                        .await;
                    match removal {
                        Ok((_, process_key)) => {
                            owned.remove_provider_process_tracking_for_run(
                                &retired_provider_run_id,
                                process_key,
                            );
                        }
                        Err(error) if crate::pty::cleanup_retained_for_retry(&error) => {
                            // A pending reap keeps the shared PTY target retiring; finish it so the
                            // next workflow turn launches a fresh process instead of waiting on it.
                            let state = self.clone();
                            let retired = retired_provider_run_id.clone();
                            tokio::spawn(async move {
                                let _ = state.retire_provider_run_process(&retired).await;
                            });
                        }
                        Err(_) => {}
                    }
                    owned
                        .connector_adapter_processes
                        .shutdown_run(&retired_provider_run_id)
                        .await;
                }
            }
            self.spawn_workflow_prompt_dispatches(dispatches);
        }
        if completion.released_claim && completion.completion.completed.workflow_run_id().is_none()
        {
            self.spawn_workflow_prompt_dispatches(owned.workflow_retry_blocked_claims());
        }
        self.inject_metaagent_turn_completion_event(session_id, &agent_id, &completion.completion)?;
        self.inject_orphaned_metaagent_task_event_after_turn(
            session_id,
            &agent_id,
            &completion.completion,
        )?;
        if provider_run.turn_substitute().is_some()
            && completion.completion.completed.workflow_run_id().is_none()
        {
            // The configured profile never saw this turn; its next turn gets it.
            owned.prepare_turn_substitute_return_handoff(&provider_run);
        }
        let started_next_on_run = completion.completion.started_next.is_some();
        if let Some(next) = completion.dispatch {
            match next {
                super::owned::NextPromptDispatch::Submit(dispatch) => {
                    if let Err(error) = self
                        .enqueue_prompt_dispatch_after_liveness(&dispatch, owned)
                        .await
                    {
                        let _ = self.fail_prompt_dispatch(dispatch, error).await;
                    }
                }
                super::owned::NextPromptDispatch::Failed(dispatch, error) => {
                    let _ = self.fail_unprepared_prompt(dispatch, error).await;
                }
            }
        } else if let Some(workflow_run_id) = settling_workflow_run_id.as_deref() {
            owned.clear_workflow_run_settling_and_archive(session_id, workflow_run_id)?;
        }
        if provider_run.turn_substitute().is_some() && !started_next_on_run {
            // The substitute served only this turn; the next starts on the agent's profile.
            self.retire_owned_provider_run_after_terminal_failure(session_id, provider_run_id)
                .await;
        }
        if !started_next_on_run {
            self.retire_stale_local_run_after_turn_end(session_id, &agent_id)
                .await;
        }
        if defer_queued_prompt
            || (completion.completion.started_next.is_none() && !provider_run_was_running)
        {
            Box::pin(self.advance_project_queued_prompt_after_settlement(session_id, &agent_id))
                .await;
        }
        self.spawn_workflow_prompt_dispatches(
            owned.workflow_maybe_start_next_queued_prompt(session_id),
        );
        let state = self.clone();
        let session_id_for_continuation = session_id.to_string();
        let agent_id_for_continuation = agent_id.clone();
        let provider_run_id_for_continuation = provider_run_id.to_string();
        let continuation: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> =
            Box::pin(async move {
                if let Err(error) = state
                    .run_pending_mcp_continuation_after_completion(
                        &session_id_for_continuation,
                        &agent_id_for_continuation,
                    )
                    .await
                {
                    crate::logging::warn_with_fields(
                        "daemon.provider",
                        "pending MCP continuation failed",
                        serde_json::json!({
                            "session_id": session_id_for_continuation,
                            "agent_id": agent_id_for_continuation,
                            "error": error.to_string(),
                        }),
                    );
                }
                state.kick_pending_provider_reload(
                    &session_id_for_continuation,
                    &agent_id_for_continuation,
                );
                if let Err(error) = state
                    .owned
                    .park_detached_idle_provider_run(&session_id_for_continuation)
                {
                    crate::logging::warn_with_fields(
                        "daemon.session",
                        "failed to park detached provider after prompt completion",
                        serde_json::json!({
                            "session_id": session_id_for_continuation,
                            "provider_run_id": provider_run_id_for_continuation,
                            "error": error.to_string(),
                        }),
                    );
                }
            });
        tokio::spawn(continuation);
        Ok(crate::app::ProviderRunExitSessionSummary {
            had_active_prompt: true,
            cancelled_prompt: false,
            started_next_prompt: completion.completion.started_next.is_some(),
        })
    }
}
