// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Local provider prompt dispatch and abort execution.
//!
//! This module owns writing admitted prompts or cancellation signals to local provider runtimes,
//! including structured prompt I/O and provider-runtime lane spawning.

use super::structured_prompt_dispatch::SteerReceipt;
use super::*;

fn phase_allows_reroute_for_run(
    prompt: &crate::session::PromptQueueItem,
    run: &crate::provider::RuntimeProviderRun,
    continuation: bool,
) -> bool {
    if continuation {
        return prompt.durable_recovery_phase()
            != Some(crate::session::DurablePromptDeliveryPhase::Delivered);
    }
    match prompt.durable_delivery_phase() {
        Some(crate::session::DurablePromptDeliveryPhase::Delivered) => false,
        Some(crate::session::DurablePromptDeliveryPhase::Dispatching) => {
            if run.unwritten_prompt_to_redispatch() == Some(prompt.id()) {
                return true;
            }
            // A prompt bound to a *different* earlier run has not written to `run`.
            prompt
                .durable_delivery_provider_run_id()
                .is_some_and(|bound| bound != run.id())
        }
        _ => true,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptDispatchAcceptance {
    Submitted,
    Dropped,
}

/// The person sees this sentence on the blocked task; the run and prompt ids stay in the log.
/// `screen_line` is the first line of a Claude screen nothing in Chariox answers.
pub fn prompt_ack_timeout_error(
    dispatch: &crate::app::KernelPromptDispatch,
    start_phase: bool,
    screen_line: Option<&str>,
) -> DaemonError {
    crate::logging::warn_with_fields(
        "daemon.prompt_dispatch",
        "provider did not acknowledge the prompt after PTY injection",
        serde_json::json!({
            "session_id": dispatch.session_id,
            "provider_run_id": dispatch.provider_run_id,
            "prompt_id": dispatch.prompt_id,
        }),
    );
    let message = match (start_phase, screen_line) {
        (true, Some(line)) => format!(
            "Claude Code did not finish starting within {} s: its screen shows \"{line}\". \
             The turn was stopped; open the agent's terminal to answer it, then send the request again.",
            crate::provider::CLAUDE_START_BUDGET.as_secs()
        ),
        (true, None) => format!(
            "Claude Code did not finish starting within {} s. \
             The turn was stopped; send the request again.",
            crate::provider::CLAUDE_START_BUDGET.as_secs()
        ),
        (false, Some(line)) => format!(
            "Claude Code stopped at its own screen (\"{line}\") and did not take your message. \
             Open the agent's terminal to answer it, then send the message again."
        ),
        (false, None) => "The agent did not respond to your message.".to_string(),
    };
    DaemonError::LocalTransport {
        operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
        message,
    }
}

/// How long Claude has to acknowledge a prompt once it is written to its terminal. The clock
/// starts there; until then the start phase has its own single bound, CLAUDE_START_BUDGET.
pub const CLAUDE_HEADLESS_PROMPT_ACK_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(30);

#[cfg(any(test, feature = "test-support"))]
pub static TEST_PROMPT_TIMER_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// `production` unless a test shortened every start and acknowledgement timer.
pub fn prompt_timer(production: std::time::Duration) -> std::time::Duration {
    #[cfg(any(test, feature = "test-support"))]
    if let ms @ 1.. = TEST_PROMPT_TIMER_MS.load(std::sync::atomic::Ordering::Relaxed) {
        return std::time::Duration::from_millis(ms);
    }
    production
}

pub const CLAUDE_HEADLESS_PROMPT_ACK_OPERATION: &str = "acknowledge Claude headless prompt";

pub struct DetachedWorkflowProviderLaunchClaim {
    pub provider_run_id: String,
    pub claims: Arc<std::sync::Mutex<BTreeSet<String>>>,
}

impl Drop for DetachedWorkflowProviderLaunchClaim {
    fn drop(&mut self) {
        self.claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.provider_run_id);
    }
}

pub fn claude_native_dispatch_terminal_failure(
    provider_run: &crate::provider::RuntimeProviderRun,
) -> Option<String> {
    crate::app::claude_native_recent_terminal_failure(provider_run)
}

pub fn claude_headless_dispatch_failure_requires_provider_retirement(
    provider_run: &crate::provider::RuntimeProviderRun,
    error: &DaemonError,
) -> bool {
    if !crate::provider::provider_run_is_claude_headless(provider_run) {
        return false;
    }
    matches!(
        error,
        DaemonError::LocalTransport {
            operation: "submit Claude headless prompt",
            ..
        } | DaemonError::LocalTransport {
            operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
            ..
        } | DaemonError::ProviderProtocol {
            operation: "submit Claude headless prompt",
            ..
        } | DaemonError::ProviderRefusal { .. }
    )
}

pub fn claude_headless_dispatch_failure_invalidates_resume(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport {
            operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
            ..
        }
    )
}

pub fn current_starting_workflow_provider_run(
    provider_store: &crate::provider::ProviderProcessServiceStore,
    provider_run_id: &str,
) -> Option<crate::provider::RuntimeProviderRun> {
    let run = provider_store.get_run(provider_run_id).ok()?;
    if run.state() != crate::provider::ProviderRunState::Starting {
        return None;
    }
    let agent_id = run.agent_instance_id()?;
    provider_store
        .get_run_for_agent(run.session_id(), agent_id)
        .filter(|current| current.id() == provider_run_id)
}

pub async fn wait_until_starting_workflow_provider_run_retired(
    state: &KernelRuntimeState,
    provider_run_id: &str,
    started_at_ms: u64,
) {
    loop {
        let notified = state.owned.provider_run_projection.run_change_notified();
        if current_starting_workflow_provider_run(&state.owned.provider_store, provider_run_id)
            .is_none_or(|current| current.started_at_ms() != started_at_ms)
        {
            return;
        }
        notified.await;
    }
}

/// MP-08 / MP-11: content-free facts at the actual native-dispatch guard.
/// There is no content revision guard here: ownership and prompt identity fence writes.
pub fn prompt_dispatch_guard_diagnostics(
    dispatch: &crate::app::KernelPromptDispatch,
    active: Option<&crate::session::PromptQueueItem>,
) -> serde_json::Value {
    serde_json::json!({
        "session_id": dispatch.session_id, "agent_id": dispatch.agent_id,
        "provider_run_id": dispatch.provider_run_id, "dispatch_prompt_id": dispatch.prompt_id,
        "target_active_prompt_id": dispatch.target_active_prompt_id, "steering": dispatch.steering,
        "active_prompt_present": active.is_some(), "active_prompt_id": active.map(|p| p.id()),
        "ownership_changed": active.map(|p| !p.is_chariox_owned()),
        "prompt_id_changed": active.map(|p| p.id() != dispatch.target_active_prompt_id.as_deref().unwrap_or(&dispatch.prompt_id)),
        "text_changed": active.map(|p| p.prompt() != dispatch.prompt),
        "attachments_changed": active.map(|p| p.attachments() != dispatch.attachments.as_slice()),
        "source_attachment_changed": active.map(|p| p.source_attachment_id() != dispatch.source_attachment_id),
        "status": active.map(|p| p.status()), "delivery_phase": active.and_then(|p| p.durable_delivery_phase()),
        "delivery_provider_run_changed": active.map(|p| p.durable_delivery_provider_run_id() != Some(dispatch.provider_run_id.as_str())),
        "prompt_updated_at_ms": active.map(|p| p.updated_at_ms()),
        "content_revision_guard": false,
    })
}

impl KernelRuntimeOwnedState {
    /// What the agent is sent for this prompt, which can be more than the Room keeps of it.
    pub fn text_for_provider(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) -> Result<String, DaemonError> {
        let session = self.session_store.get_session(&dispatch.session_id)?;
        let private = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, &dispatch.agent_id)
            .filter(|prompt| !dispatch.steering && prompt.id() == dispatch.prompt_id)
            .filter(|prompt| prompt.text_for_provider() != prompt.prompt())
            .map(|prompt| prompt.text_for_provider().to_owned());
        Ok(private.unwrap_or_else(|| dispatch.prompt.clone()))
    }

    pub fn prompt_dispatch_matches_active_prompt(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) -> Result<bool, DaemonError> {
        let session = self.session_store.get_session(&dispatch.session_id)?;
        let prompt_is_dispatch_prompt = |prompt: &crate::session::PromptQueueItem| {
            if !prompt.is_chariox_owned() {
                return false;
            }
            if dispatch.steering {
                return dispatch.target_active_prompt_id.as_deref().is_some_and(
                    |target_prompt_id| {
                        target_prompt_id == prompt.id()
                            && prompt.status() == crate::session::PromptStatus::Running
                    },
                );
            }
            prompt.id() == dispatch.prompt_id
                && prompt.status() != crate::session::PromptStatus::Cancelling
        };
        let active = self
            .prompt_state_owner
            .active_prompt_for_agent(&session, &dispatch.agent_id);
        let matches = active.as_ref().is_some_and(prompt_is_dispatch_prompt);
        if !matches {
            crate::logging::warn_with_fields(
                "runtime.prompt_dispatch",
                "stale provider dispatch skipped before native write",
                prompt_dispatch_guard_diagnostics(dispatch, active.as_ref()),
            );
        }
        Ok(matches)
    }

    pub fn ensure_prompt_dispatch_matches_active_prompt(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) -> Result<bool, DaemonError> {
        if dispatch.steering {
            let session = self.session_store.get_session(&dispatch.session_id)?;
            if dispatch
                .target_active_prompt_id
                .as_deref()
                .is_some_and(|prompt| {
                    self.prompt_state_owner.prompt_is_sudo_bound(
                        &session,
                        &dispatch.agent_id,
                        prompt,
                    )
                })
            {
                return Err(DaemonError::LocalTransport {
                    operation: "steer prompt",
                    message: "a human-authorized sudo turn cannot receive steering input".into(),
                });
            }
        }
        let matches = self.prompt_dispatch_matches_active_prompt(dispatch)?;
        if matches {
            // Every send to a provider passes here last, after admission and any awaited
            // preparation: time can cross the deadline in between, ahead of the tick.
            self.ensure_agent_before_deadline(&dispatch.session_id, &dispatch.agent_id)?;
        }
        if matches || !dispatch.steering {
            return Ok(matches);
        }
        Err(DaemonError::LocalTransport {
            operation: "steer prompt",
            message: format!(
                "steer {} was not sent: turn {} it steers is no longer running. Send it again as a new prompt",
                dispatch.prompt_id,
                dispatch.target_active_prompt_id.as_deref().unwrap_or("(none)"),
            ),
        }
        .steer_not_submitted(true))
    }
}

impl KernelRuntimeState {
    pub async fn enqueue_prompt_dispatch(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) -> Result<(), DaemonError> {
        self.enqueue_prompt_dispatch_with_acceptance(dispatch)
            .await
            .map(|_| ())
    }

    pub fn enqueue_prompt_dispatch_with_acceptance<'a>(
        &'a self,
        dispatch: &'a crate::app::KernelPromptDispatch,
    ) -> impl std::future::Future<Output = Result<bool, DaemonError>> + 'a {
        self.enqueue_prompt_dispatch_with_receipt(dispatch, SteerReceipt::Awaited)
    }

    pub async fn enqueue_prompt_dispatch_with_receipt(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
        receipt_policy: SteerReceipt,
    ) -> Result<bool, DaemonError> {
        {
            let owned = &self.owned;
            let leased_backing_created_at_ms = (!dispatch.steering
                && owned
                    .session_store
                    .is_ephemeral_session(&dispatch.session_id))
            .then(|| {
                owned
                    .session_store
                    .get_session(&dispatch.session_id)
                    .ok()
                    .and_then(|session| {
                        owned
                            .prompt_state_owner
                            .active_prompt_for_agent(&session, &dispatch.agent_id)
                            .filter(|prompt| prompt.id() == dispatch.prompt_id)
                            .map(|prompt| prompt.created_at_ms())
                    })
            })
            .flatten();
            if !owned.ensure_prompt_dispatch_matches_active_prompt(dispatch)? {
                if !dispatch.steering
                    && owned
                        .session_store
                        .is_ephemeral_session(&dispatch.session_id)
                {
                    let _ = self
                        .with_app_side_effect(|app| {
                            crate::app::RemoteLeaseRuntime::new(app)
                                .settle_queued_leased_prompt_steers_for_backing_agent(
                                    &dispatch.session_id,
                                    &dispatch.agent_id,
                                    &dispatch.prompt_id,
                                    leased_backing_created_at_ms,
                                    false,
                                )
                        })
                        .await;
                }
                return Ok(false);
            }
            let has_managed_process = owned
                .provider_process_tracking
                .read()
                .run_processes
                .contains_key(&dispatch.provider_run_id);
            if has_managed_process
                && owned
                    .provider_store
                    .get_run(&dispatch.provider_run_id)
                    .is_ok_and(|run| run.state() != crate::provider::ProviderRunState::Ended)
            {
                let recipients = owned
                    .attachment_store
                    .list_session_attachment_ids(&dispatch.session_id);
                let _ = self
                    .pump_owned_provider_output(
                        &dispatch.session_id,
                        &dispatch.provider_run_id,
                        recipients,
                        false,
                    )
                    .await?;
                if !owned.ensure_prompt_dispatch_matches_active_prompt(dispatch)? {
                    if !dispatch.steering
                        && owned
                            .session_store
                            .is_ephemeral_session(&dispatch.session_id)
                    {
                        let _ = self
                            .with_app_side_effect(|app| {
                                crate::app::RemoteLeaseRuntime::new(app)
                                    .settle_queued_leased_prompt_steers_for_backing_agent(
                                        &dispatch.session_id,
                                        &dispatch.agent_id,
                                        &dispatch.prompt_id,
                                        leased_backing_created_at_ms,
                                        false,
                                    )
                            })
                            .await;
                    }
                    return Ok(false);
                }
            }
            let result = self
                .enqueue_prompt_dispatch_after_liveness_with_receipt(
                    dispatch,
                    owned,
                    receipt_policy,
                )
                .await;
            if !dispatch.steering
                && owned
                    .session_store
                    .is_ephemeral_session(&dispatch.session_id)
            {
                let accepted = result
                    .as_ref()
                    .is_ok_and(|acceptance| *acceptance == PromptDispatchAcceptance::Submitted);
                let _ = self
                    .with_app_side_effect(|app| {
                        crate::app::RemoteLeaseRuntime::new(app)
                            .settle_queued_leased_prompt_steers_for_backing_agent(
                                &dispatch.session_id,
                                &dispatch.agent_id,
                                &dispatch.prompt_id,
                                leased_backing_created_at_ms,
                                accepted,
                            )
                    })
                    .await;
            }
            if result
                .as_ref()
                .is_ok_and(|accepted| *accepted == PromptDispatchAcceptance::Submitted)
            {
                owned.update_metaagent_event_prompt_delivery_for_prompt(
                    &dispatch.prompt_id,
                    crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus::Delivered,
                    None,
                );
                // Cold launches admit a queued turn before provider readiness.
                // Retire its predecessor only after the promoted turn was submitted.
                if !dispatch.steering {
                    if let Ok(session) = owned.session_store.get_session(&dispatch.session_id) {
                        if let Some(prompt) = owned
                            .prompt_state_owner
                            .active_prompt_for_agent(&session, &dispatch.agent_id)
                            .filter(|prompt| prompt.id() == dispatch.prompt_id)
                        {
                            if let Err(error) = self
                                .retire_superseded_restart_task(&dispatch.session_id, &prompt)
                                .await
                            {
                                tracing::warn!(%error, "Restart owner-decision cleanup failed after queued dispatch");
                            }
                        }
                    }
                }
            }
            let result = result.map(|acceptance| acceptance != PromptDispatchAcceptance::Dropped);
            if let Err(error) = self.record_agent_event_dispatch_result(dispatch, &result) {
                let sent = dispatch.steering
                    && receipt_policy.tells_unsent()
                    && !super::structured_prompt_dispatch::steer_was_not_sent(&result);
                return Err(if sent {
                    DaemonError::ProviderPromptSteerUnconfirmed {
                        provider_run_id: dispatch.provider_run_id.clone(),
                    }
                } else {
                    error
                });
            }
            result
        }
    }

    /// A substitute run serves only the turn it reruns. A later turn bound to
    /// it moves to a fresh run of the agent's configured profile.
    pub async fn dispatch_off_finished_turn_substitute(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) -> Result<Option<crate::app::KernelPromptDispatch>, DaemonError> {
        if dispatch.steering {
            return Ok(None);
        }
        let Ok(run) = self.owned.provider_store.get_run(&dispatch.provider_run_id) else {
            return Ok(None);
        };
        let Some(turn) = run.turn_substitute() else {
            return Ok(None);
        };
        let session = self.owned.session_store.get_session(&dispatch.session_id)?;
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &dispatch.agent_id)
            .filter(|prompt| prompt.id() == dispatch.prompt_id && !turn.serves(prompt))
        else {
            return Ok(None);
        };
        self.retire_owned_provider_run_after_terminal_failure(&dispatch.session_id, run.id())
            .await;
        self.redispatch_on_fresh_run(dispatch, &prompt)
            .await
            .map(Some)
    }

    /// A turn bound to a live run of the agent's configured profile whose account has been
    /// refused since: the run is retired and the turn starts on a substitute, as it does when
    /// the turn arrives with no run at all.
    pub async fn dispatch_off_refused_run(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) -> Result<Option<crate::app::KernelPromptDispatch>, DaemonError> {
        if dispatch.steering {
            return Ok(None);
        }
        let Ok(run) = self.owned.provider_store.get_run(&dispatch.provider_run_id) else {
            return Ok(None);
        };
        let agent = self.owned.agent_store.get_agent(&dispatch.agent_id)?;
        if !self.owned.run_refused_for_substitute(&agent, &run) {
            return Ok(None);
        }
        let session = self.owned.session_store.get_session(&dispatch.session_id)?;
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &dispatch.agent_id)
            .filter(|prompt| {
                prompt.id() == dispatch.prompt_id
                    && phase_allows_reroute_for_run(prompt, &run, false)
            })
        else {
            return Ok(None);
        };
        self.retire_owned_provider_run_after_terminal_failure(&dispatch.session_id, run.id())
            .await;
        self.redispatch_on_fresh_run(dispatch, &prompt)
            .await
            .map(Some)
    }

    /// A non-steering turn bound to a local run whose profile went stale before delivery
    /// (for example, a concurrent `UpdateAgentProfile`) retires the stale process and moves
    /// to a fresh run on the agent's current profile.
    pub async fn dispatch_off_stale_run(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) -> Result<Option<crate::app::KernelPromptDispatch>, DaemonError> {
        if dispatch.steering
            || is_internal_recovery_prompt_attachment(&dispatch.source_attachment_id)
        {
            return Ok(None);
        }
        let Ok(run) = self.owned.provider_store.get_run(&dispatch.provider_run_id) else {
            return Ok(None);
        };
        let agent = self.owned.agent_store.get_agent(&dispatch.agent_id)?;
        if agent.remote_execution().is_some()
            || self
                .owned
                .provider_run_projection
                .is_leased_provider_run(run.id())
            || !super::agent_settings_change::run_profile_is_stale_for_agent(&run, &agent)
        {
            return Ok(None);
        }
        let prompt_still_reroutable = |prompt: &crate::session::PromptQueueItem| {
            prompt.id() == dispatch.prompt_id
                && prompt.status() != crate::session::PromptStatus::Cancelling
                && phase_allows_reroute_for_run(prompt, &run, false)
                && prompt.durable_recovery_operation_id().is_none()
        };
        let session = self.owned.session_store.get_session(&dispatch.session_id)?;
        if !self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &dispatch.agent_id)
            .is_some_and(|prompt| prompt_still_reroutable(&prompt))
        {
            return Ok(None);
        }
        self.flush_provider_history(run.id()).await?;
        if self
            .owned
            .run_has_running_background_calls(&dispatch.session_id, run.id())?
        {
            return Ok(None);
        }
        let session = self.owned.session_store.get_session(&dispatch.session_id)?;
        let Some(ended_run_id) = self.owned.prompt_state_owner.with_active_prompt(
            &session,
            &dispatch.agent_id,
            |active| {
                if !active.is_some_and(prompt_still_reroutable) {
                    return Ok(None);
                }
                let agent = self.owned.agent_store.get_agent(&dispatch.agent_id)?;
                if agent.remote_execution().is_some()
                    || self
                        .owned
                        .provider_run_projection
                        .is_leased_provider_run(&dispatch.provider_run_id)
                {
                    return Ok(None);
                }
                let Ok(current_run) = self.owned.provider_store.get_run(&dispatch.provider_run_id)
                else {
                    return Ok(None);
                };
                if !super::agent_settings_change::run_profile_is_stale_for_agent(
                    &current_run,
                    &agent,
                ) {
                    return Ok(None);
                }
                let ended = self.owned.provider_store.retire_run_before_prompt_write(
                    &dispatch.session_id,
                    current_run.id(),
                    &dispatch.prompt_id,
                )?;
                let ended_id = ended.id().to_string();
                self.owned.provider_run_projection.update(ended);
                Ok(Some(ended_id))
            },
        )?
        else {
            return Ok(None);
        };
        self.owned
            .clear_active_provider_run_session_pointer(&dispatch.session_id, &ended_run_id)?;
        if let Err(error) = self.retire_provider_run_process(&ended_run_id).await {
            crate::logging::warn_with_fields(
                "daemon.provider",
                "stale provider process retirement remains pending during dispatch reroute",
                serde_json::json!({
                    "session_id": dispatch.session_id,
                    "agent_id": dispatch.agent_id,
                    "provider_run_id": ended_run_id,
                    "error": error.to_string(),
                }),
            );
        }
        let session = self.owned.session_store.get_session(&dispatch.session_id)?;
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &dispatch.agent_id)
            .filter(|prompt| prompt_still_reroutable(prompt))
        else {
            return Ok(None);
        };
        self.redispatch_on_fresh_run(dispatch, &prompt)
            .await
            .map(Some)
    }

    /// A run that ended before this dispatch reached it (its provider exited
    /// between turns) never received the prompt: it goes to a fresh run.
    pub async fn dispatch_off_ended_run(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) -> Result<Option<crate::app::KernelPromptDispatch>, DaemonError> {
        if dispatch.steering {
            return Ok(None);
        }
        let Ok(run) = self.owned.provider_store.get_run(&dispatch.provider_run_id) else {
            return Ok(None);
        };
        if run.state() != crate::provider::ProviderRunState::Ended {
            return Ok(None);
        }
        let session = self.owned.session_store.get_session(&dispatch.session_id)?;
        // A continuation of a turn delivered before a restart is its own send: the turn's
        // delivery says nothing about whether the continuation reached a provider.
        let continuation = is_internal_recovery_prompt_attachment(&dispatch.source_attachment_id);
        let Some(prompt) = self
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &dispatch.agent_id)
            .filter(|prompt| {
                prompt.id() == dispatch.prompt_id
                    && prompt.status() != crate::session::PromptStatus::Cancelling
                    && phase_allows_reroute_for_run(prompt, &run, continuation)
            })
        else {
            return Ok(None);
        };
        // A leased agent's process carries the lease's MCP servers and tools: its replacement
        // is launched from the lease, never as an ordinary local run that has neither.
        let leased = if prompt.workflow_run_id().is_none() {
            self.relaunch_leased_turn_provider(&dispatch.session_id, &dispatch.agent_id)
                .await?
        } else {
            None
        };
        let rerouted = match leased {
            Some(provider_run_id) => crate::app::KernelPromptDispatch {
                provider_run_id,
                ..dispatch.clone()
            },
            None => self.redispatch_on_fresh_run(dispatch, &prompt).await?,
        };
        Ok((rerouted.provider_run_id != run.id()).then_some(rerouted))
    }

    pub async fn redispatch_on_fresh_run(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
        prompt: &crate::session::PromptQueueItem,
    ) -> Result<crate::app::KernelPromptDispatch, DaemonError> {
        let (session_id, agent_id) = (dispatch.session_id.as_str(), dispatch.agent_id.as_str());
        let provider_run_id = if prompt.workflow_run_id().is_some() {
            self.launch_provider_without_app(
                |app| {
                    crate::app::workflow_runtime::start_workflow_provider_run_for_prompt_from_runtime(
                        app, session_id, agent_id, prompt,
                    )
                },
                |app, provider_run_id, fresh_context| {
                    crate::app::workflow_runtime::bind_workflow_prompt_provider_run(
                        app,
                        session_id,
                        agent_id,
                        prompt,
                        fresh_context,
                        provider_run_id,
                    )
                },
            )
            .await?
        } else {
            self.launch_provider_without_app(
                |app| {
                    let run = app.start_prompt_provider_run_for_agent(session_id, agent_id)?;
                    Ok((run, ()))
                },
                |_, provider_run_id, ()| Ok(provider_run_id),
            )
            .await?
        };
        Ok(crate::app::KernelPromptDispatch {
            provider_run_id,
            ..dispatch.clone()
        })
    }

    pub async fn enqueue_prompt_dispatch_after_liveness(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
        owned: &KernelRuntimeOwnedState,
    ) -> Result<(), DaemonError> {
        self.enqueue_prompt_dispatch_after_liveness_with_acceptance(dispatch, owned)
            .await
            .map(|_| ())
    }

    pub fn enqueue_prompt_dispatch_after_liveness_with_acceptance<'a>(
        &'a self,
        dispatch: &'a crate::app::KernelPromptDispatch,
        owned: &'a KernelRuntimeOwnedState,
    ) -> impl std::future::Future<Output = Result<PromptDispatchAcceptance, DaemonError>> + 'a {
        self.enqueue_prompt_dispatch_after_liveness_with_receipt(
            dispatch,
            owned,
            SteerReceipt::Awaited,
        )
    }

    pub async fn enqueue_prompt_dispatch_after_liveness_with_receipt(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
        owned: &KernelRuntimeOwnedState,
        receipt_policy: SteerReceipt,
    ) -> Result<PromptDispatchAcceptance, DaemonError> {
        let mut dispatch = std::borrow::Cow::Borrowed(dispatch);
        let mut ended_reroutes = 0usize;
        loop {
            // The send boundary cut retired fires out of this prompt's batch (now or before a
            // restart): what is sent is rendered from the rows it still carries.
            if !dispatch.steering {
                if let Some(wake) = self.cut_wake_batch(
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    &dispatch.prompt_id,
                )? {
                    if wake.text != dispatch.prompt {
                        dispatch.to_mut().prompt = wake.text;
                    }
                }
            }
            let sent = dispatch.prompt.clone();
            let acceptance = match self
                .send_prompt_dispatch_after_liveness(&dispatch, owned, receipt_policy)
                .await
            {
                Ok(acceptance) => acceptance,
                Err(DaemonError::InvalidProviderRunState {
                    provider_run_id,
                    state: crate::provider::ProviderRunState::Ended,
                    operation,
                }) if !dispatch.steering && ended_reroutes < 1 => {
                    let probe = crate::app::KernelPromptDispatch {
                        provider_run_id: provider_run_id.clone(),
                        ..dispatch.as_ref().clone()
                    };
                    if let Some(rerouted) = self.dispatch_off_ended_run(&probe).await? {
                        ended_reroutes += 1;
                        dispatch = std::borrow::Cow::Owned(rerouted);
                        continue;
                    }
                    return Err(DaemonError::InvalidProviderRunState {
                        provider_run_id,
                        state: crate::provider::ProviderRunState::Ended,
                        operation,
                    });
                }
                Err(error) => return Err(error),
            };
            if acceptance == PromptDispatchAcceptance::Dropped && !dispatch.steering {
                if owned.prompt_withdrawn_at_send(&dispatch)? {
                    self.end_withdrawn_prompt(&dispatch).await?;
                } else if self
                    .cut_wake_batch(
                        &dispatch.session_id,
                        &dispatch.agent_id,
                        &dispatch.prompt_id,
                    )?
                    .is_some_and(|wake| wake.text != sent)
                {
                    // This send's boundary cut a fire out: send the rest again.
                    continue;
                }
            }
            return Ok(acceptance);
        }
    }

    /// The send boundary withdrew this prompt (`bind_agent_event_submission`): its timers'
    /// cancels retired every fire it carried before anything reached the provider. The prompt
    /// ends here, never sent: the task its admission opened is withdrawn, the prompt ends
    /// cancelled and the agent's queue moves on.
    pub async fn end_withdrawn_prompt(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) -> Result<(), DaemonError> {
        let (room, agent) = (&dispatch.session_id, &dispatch.agent_id);
        let owned = &self.owned;
        let session = owned.session_store.get_session(room)?;
        let active = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent)
            .is_some_and(|prompt| prompt.id() == dispatch.prompt_id);
        if !active {
            return Ok(());
        }
        if owned
            .durable_state_store
            .agent_task(&dispatch.prompt_id)?
            .is_some()
        {
            owned.withdraw_agent_task(&dispatch.prompt_id)?;
        }
        let Some(prompt) = owned.prompt_state_owner.begin_cancelling_prompt_if_matches(
            &session,
            agent,
            Some(&dispatch.prompt_id),
        ) else {
            return Ok(());
        };
        owned.mirror_prompt_owner_agent_state(room, agent)?;
        let cancellation = self
            .finalize_cancelled_prompt(room, agent, prompt.id(), Some(&dispatch.provider_run_id))
            .await?;
        self.start_queue_head_after_cancellation(room, agent, cancellation)
            .await;
        Ok(())
    }

    pub async fn send_prompt_dispatch_after_liveness(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
        owned: &KernelRuntimeOwnedState,
        receipt_policy: SteerReceipt,
    ) -> Result<PromptDispatchAcceptance, DaemonError> {
        // A fresh run whose provider dies before it takes the prompt is replaced a bounded
        // number of times; then the dispatch goes to that run and fails there, once.
        const MAX_REROUTES: usize = 3;
        let mut current = dispatch.clone();
        for reroutes in 0.. {
            self.authorize_current_external_command()?;
            if !owned.ensure_prompt_dispatch_matches_active_prompt(&current)? {
                return Ok(PromptDispatchAcceptance::Dropped);
            }
            if !current.steering {
                // A run whose process died while idle cannot take the prompt: end it
                // now, so the dispatch below moves to a fresh run and prepares its
                // handoff once, for that run.
                owned.end_runs_whose_idle_process_exited(Some(&current.provider_run_id));
            }
            if reroutes == MAX_REROUTES {
                break;
            }
            let rerouted = match self.dispatch_off_finished_turn_substitute(&current).await? {
                Some(rerouted) => Some(rerouted),
                None => match self.dispatch_off_refused_run(&current).await? {
                    Some(rerouted) => Some(rerouted),
                    None => match self.dispatch_off_stale_run(&current).await? {
                        Some(rerouted) => Some(rerouted),
                        None => self.dispatch_off_ended_run(&current).await?,
                    },
                },
            };
            match rerouted {
                Some(rerouted) => current = rerouted,
                None => break,
            }
        }
        let dispatch = &current;
        if !owned.ensure_prompt_dispatch_matches_active_prompt(dispatch)? {
            return Ok(PromptDispatchAcceptance::Dropped);
        }
        let provider_run = owned
            .ensure_provider_run_in_session(&dispatch.session_id, &dispatch.provider_run_id)?;
        if provider_run.state() != crate::provider::ProviderRunState::Running {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id: dispatch.provider_run_id.clone(),
                state: provider_run.state(),
                operation: "submit prompt",
            });
        }
        if !dispatch.steering {
            // A structured submit crosses into Dispatching where it enters the provider's
            // mailbox, after its awaited preparation (row 741).
            if !owned
                .provider_store
                .run_uses_structured_prompt_io(&provider_run)
            {
                owned.mark_active_prompt_delivery(
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    &dispatch.prompt_id,
                    crate::session::DurablePromptDeliveryPhase::Dispatching,
                    Some(dispatch.provider_run_id.clone()),
                    provider_run.provider_session_id().map(str::to_string),
                )?;
            }
        }
        let internal_recovery =
            is_internal_recovery_prompt_attachment(&dispatch.source_attachment_id);
        if dispatch.prompt_origin == crate::session::PromptOrigin::CompletionCheck
            && !owned
                .provider_store
                .run_uses_structured_prompt_io(&provider_run)
        {
            return Err(DaemonError::LocalTransport {
                operation: "completion assessment",
                message: "provider has no tool-free structured assessment path".into(),
            });
        }
        let assistant_owner_name = if provider_run.is_assistant()
            && dispatch.prompt_origin != crate::session::PromptOrigin::CompletionCheck
        {
            self.resolve_assistant_owner_display_name().await
        } else {
            None
        };
        let mut hidden_system_context = owned.context_with_agent_release_note(
            &dispatch.agent_id,
            &dispatch.prompt_id,
            dispatch.prompt_origin,
            dispatch.steering,
            owned.delivered_hidden_context(&dispatch.agent_id, &dispatch.hidden_system_context)?,
        );
        hidden_system_context = owned.with_assistant_owner_profile_context(
            &dispatch.agent_id,
            dispatch.prompt_origin,
            hidden_system_context,
            assistant_owner_name,
        );
        if owned.config_projection.snapshot().room_agent_tools
            && !owned
                .provider_run_projection
                .is_leased_provider_run(&dispatch.provider_run_id)
        {
            if !dispatch.steering {
                owned.bind_agent_task_run(
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    &dispatch.prompt_id,
                    &dispatch.provider_run_id,
                )?;
            }
            if let Some(hint) = owned.agent_task_context_hint(
                &dispatch.session_id,
                &dispatch.agent_id,
                &dispatch.prompt_id,
            )? {
                hidden_system_context = join_hidden_context(&hidden_system_context, &hint);
            }
        }
        if owned
            .provider_store
            .run_uses_structured_prompt_io(&provider_run)
        {
            if !internal_recovery {
                self.observe_git_before_prompt_dispatch(dispatch, &provider_run)
                    .await;
            }
            if !dispatch.steering {
                owned.note_prompt_started(&dispatch.provider_run_id);
            }
            // Reading and protecting a long history is blocking work: keep it
            // off the async workers every other dispatch and the pump share.
            let handoff = {
                let (owned, dispatch, run) =
                    (owned.clone(), dispatch.clone(), provider_run.clone());
                tokio::task::spawn_blocking(move || {
                    owned.context_handoff_for_dispatch(
                        &dispatch.session_id,
                        &dispatch.agent_id,
                        &run,
                        &dispatch.prompt_id,
                        dispatch.steering,
                    )
                })
                .await
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "prepare context handoff",
                    message: error.to_string(),
                })??
            };
            if let Some(handoff) = handoff.as_ref().filter(|handoff| {
                handoff.needs_brief()
                    && super::context_handoff::brief_refresh::writes_handoff_briefs(&provider_run)
            }) {
                self.spawn_handoff_brief_fold(dispatch, provider_run.clone(), handoff.clone());
            }
            return self
                .submit_structured_prompt_with_handoff(
                    dispatch,
                    &provider_run,
                    handoff,
                    &hidden_system_context,
                    receipt_policy,
                    !dispatch.steering,
                )
                .await
                .map(|submitted| {
                    if submitted {
                        PromptDispatchAcceptance::Submitted
                    } else {
                        PromptDispatchAcceptance::Dropped
                    }
                });
        }
        if !internal_recovery
            && !crate::scheduler::runtime::is_workflow_prompt_attachment(
                &dispatch.source_attachment_id,
            )
        {
            match owned
                .attachment_store
                .get_attachment(&dispatch.source_attachment_id)
            {
                Ok(attachment) if attachment.session_id() != dispatch.session_id => {
                    return Err(DaemonError::AttachmentNotInSession {
                        session_id: dispatch.session_id.clone(),
                        attachment_id: dispatch.source_attachment_id.clone(),
                    });
                }
                Ok(_) | Err(DaemonError::AttachmentNotFound { .. }) => {}
                Err(error) => return Err(error),
            }
        }
        let uses_claude_native_bridge =
            crate::provider::provider_run_uses_claude_native_bridge(&provider_run);
        let context_handoff = owned.context_handoff_for_dispatch(
            &dispatch.session_id,
            &dispatch.agent_id,
            &provider_run,
            &dispatch.prompt_id,
            dispatch.steering,
        )?;
        let prompt_text = owned.text_for_provider(dispatch)?;
        // Claude native turns carry the handoff as hidden context, sized to
        // the room the turn's other hidden context leaves.
        let prompt_with_handoff = match &context_handoff {
            Some(handoff) if !uses_claude_native_bridge => {
                super::context_handoff::inject_context_handoff(&prompt_text, handoff)
            }
            _ => prompt_text.clone(),
        };
        let prompt_with_hidden_context =
            join_hidden_context(&hidden_system_context, &prompt_with_handoff);
        let provider_prompt = prompt_with_hidden_context;
        let provider_pty_input =
            crate::app::terminal_input::provider_prompt_input(&provider_prompt);
        if !internal_recovery {
            self.observe_git_before_prompt_dispatch(dispatch, &provider_run)
                .await;
        }
        // The terminal shows what the provider is sent: recorded once the send boundary let
        // this dispatch through, never for one it withdrew or cut (row 619), nor the words of a call.
        let terminal_input = (!internal_recovery && prompt_text == dispatch.prompt).then(|| {
            if uses_claude_native_bridge {
                provider_prompt.as_bytes().to_vec()
            } else {
                provider_pty_input.clone()
            }
        });
        let record_terminal_input = |owned: &KernelRuntimeOwnedState| {
            if let Some(input) = &terminal_input {
                owned.terminal_stream.record_input(
                    &dispatch.session_id,
                    &dispatch.provider_run_id,
                    &dispatch.source_attachment_id,
                    input,
                );
            }
        };
        let mut has_managed_process = owned
            .provider_process_tracking
            .read()
            .run_processes
            .contains_key(&dispatch.provider_run_id);
        if crate::provider::provider_run_is_claude_headless(&provider_run) && !has_managed_process {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(10_000);
            while tokio::time::Instant::now() < deadline {
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                has_managed_process = owned
                    .provider_process_tracking
                    .read()
                    .run_processes
                    .contains_key(&dispatch.provider_run_id);
                if has_managed_process {
                    break;
                }
            }
            if !has_managed_process {
                return Err(DaemonError::LocalTransport {
                    operation: "submit Claude headless prompt",
                    message: format!(
                        "provider process for `{}` was not ready",
                        dispatch.provider_run_id
                    ),
                });
            }
        }
        if !has_managed_process {
            if dispatch.steering {
                return Ok(PromptDispatchAcceptance::Dropped);
            }
            if !dispatch.steering {
                let session = owned.session_store.get_session(&dispatch.session_id)?;
                let Some(_settlement_claim) = owned
                    .prompt_state_owner
                    .try_claim_active_prompt_delivery_settlement(
                        &session,
                        &dispatch.agent_id,
                        &dispatch.prompt_id,
                        &dispatch.provider_run_id,
                    )
                else {
                    return Ok(PromptDispatchAcceptance::Dropped);
                };
                if !owned.bind_agent_event_submission(dispatch)? {
                    return Ok(PromptDispatchAcceptance::Dropped);
                }
                record_terminal_input(owned);
                owned.note_prompt_started(&dispatch.provider_run_id);
                owned.mark_active_prompt_delivery(
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    &dispatch.prompt_id,
                    crate::session::DurablePromptDeliveryPhase::Delivered,
                    Some(dispatch.provider_run_id.clone()),
                    provider_run.provider_session_id().map(str::to_string),
                )?;
                owned.consume_failed_requests(&dispatch.agent_id, &dispatch.prompt_id);
            }
            return Ok(PromptDispatchAcceptance::Submitted);
        }
        if uses_claude_native_bridge {
            let native_dispatch = crate::app::KernelPromptDispatch {
                session_id: dispatch.session_id.clone(),
                provider_run_id: dispatch.provider_run_id.clone(),
                agent_id: dispatch.agent_id.clone(),
                prompt_id: dispatch.prompt_id.clone(),
                target_active_prompt_id: dispatch.target_active_prompt_id.clone(),
                source_attachment_id: dispatch.source_attachment_id.clone(),
                prompt: prompt_text.clone(),
                hidden_system_context: hidden_system_context.clone(),
                attachments: dispatch.attachments.clone(),
                prompt_origin: dispatch.prompt_origin,
                external_provider: dispatch.external_provider.clone(),
                external_provider_session_id: dispatch.external_provider_session_id.clone(),
                external_provider_turn_id: dispatch.external_provider_turn_id.clone(),
                steering: dispatch.steering,
            };
            let mut provider_run = provider_run.clone();
            let mut context_handoff = context_handoff;
            // Claude-headless confirms injection asynchronously via the
            // context-file marker; retry with the app lock released between
            // attempts so a slow provider cannot stall the whole daemon.
            // Claude's first interactive composer can take longer than the
            // normal warm-start path while it restores local state. Keep the
            // dispatch pending until UserPromptSubmit proves the provider
            // accepted it; the retry loop releases the app lock between
            // attempts, so this grace period does not block other sessions.
            // One deadline: the start budget until the prompt is written, then the
            // acknowledgement timeout. A person's card holds the start for as long as it is open.
            let mut prompt_written = false;
            let mut injection_attempted = false;
            // A message from the queue may be with Claude from its first typed text on, not
            // while an attempt only waits: until then it stays queued, whatever happens.
            let write_started = std::sync::atomic::AtomicBool::new(false);
            let from_queue = receipt_policy == SteerReceipt::AwaitedFromQueue;
            let tells_unsent = receipt_policy.tells_unsent();
            let before_prompt_write = || {
                if from_queue {
                    owned.hold_local_queued_prompt_steer(dispatch, true)?;
                }
                write_started.store(true, std::sync::atomic::Ordering::Relaxed);
                Ok(())
            };
            let may_have_arrived =
                || !tells_unsent || write_started.load(std::sync::atomic::Ordering::Relaxed);
            let unconfirmed = || DaemonError::ProviderPromptSteerUnconfirmed {
                provider_run_id: dispatch.provider_run_id.clone(),
            };
            let mut input_recorded = false;
            let mut deadline =
                tokio::time::Instant::now() + prompt_timer(crate::provider::CLAUDE_START_BUDGET);
            loop {
                if self.is_shutting_down() {
                    if tells_unsent && may_have_arrived() {
                        return Err(unconfirmed());
                    }
                    return Ok(PromptDispatchAcceptance::Dropped);
                }
                let room_guard = owned
                    .room_secret_observations
                    .barrier(&dispatch.session_id)?
                    .read_owned()
                    .await;
                // Text typed by an earlier attempt stays typed, whatever fails after it. The
                // attempt that starts the write fails only when nothing went out.
                let typed_before = tells_unsent && may_have_arrived();
                let attempt = self
                    .with_app_side_effect(|app| {
                        match owned.ensure_prompt_dispatch_matches_active_prompt(dispatch) {
                            Ok(true) => {}
                            Ok(false) => return Ok(None),
                            Err(DaemonError::ProviderPromptSteerRejected { .. })
                                if injection_attempted && may_have_arrived() =>
                            {
                                // A previous pass may have written the steer and still be
                                // waiting for its hook acknowledgement.
                                return Err(DaemonError::ProviderPromptSteerUnconfirmed {
                                    provider_run_id: dispatch.provider_run_id.clone(),
                                });
                            }
                            Err(error) => return Err(error),
                        }
                        // SessionStart can reset the native session before its
                        // first transcript row exists. Refresh its official hook
                        // metadata before preparing hidden context or PTY input.
                        let current = app
                            .refresh_claude_native_session_for_runtime(&dispatch.provider_run_id)?;
                        if super::context_handoff::native_session_id(&current)
                            != super::context_handoff::native_session_id(&provider_run)
                        {
                            context_handoff = owned.context_handoff_for_dispatch(
                                &dispatch.session_id,
                                &dispatch.agent_id,
                                &current,
                                &dispatch.prompt_id,
                                dispatch.steering,
                            )?;
                        }
                        provider_run = current;
                        let (protected_dispatch, protected_handoff) = owned
                            .protect_native_dispatch(&native_dispatch, context_handoff.clone())?;
                        context_handoff = protected_handoff;
                        if !owned.bind_agent_event_submission(dispatch)? {
                            return Ok(None);
                        }
                        if !input_recorded {
                            input_recorded = true;
                            record_terminal_input(owned);
                        }
                        app.process_claude_native_prompt_dispatch_attempt_for_runtime(
                            &dispatch.session_id,
                            &dispatch.provider_run_id,
                            &provider_run,
                            &protected_dispatch,
                            &|room| {
                                context_handoff
                                    .as_ref()
                                    .map(|handoff| handoff.render_switch_hidden(room))
                                    .unwrap_or_default()
                            },
                            &before_prompt_write,
                        )
                        .map(Some)
                    })
                    .await;
                drop(room_guard);
                if typed_before && !matches!(&attempt, Ok(Some(_))) {
                    return Err(unconfirmed());
                }
                let Some(attempt) = attempt? else {
                    // Cancellation owns the prompt now, or the send boundary withdrew it.
                    // Release the run lane
                    // so its abort can clear a still-unacknowledged composer.
                    return Ok(PromptDispatchAcceptance::Dropped);
                };
                match attempt {
                    crate::app::ClaudeNativeDispatchAttempt::Completed => break,
                    crate::app::ClaudeNativeDispatchAttempt::AwaitingInjection => {
                        injection_attempted = true;
                        // Workflow/native dispatch must service the same official
                        // hook bridge even with no terminal client polling output.
                        // The bridge writes the fresh response and waits for its
                        // delivery receipt; PTY injection is not acceptance.
                        if provider_run
                            .pty_env()
                            .get("CHARIOX_CLAUDE_NATIVE_CONTEXT_RECEIPTS")
                            .is_some_and(|v| v == "1")
                        {
                            let pumped = Box::pin(self.pump_owned_provider_output(
                                &dispatch.session_id,
                                &dispatch.provider_run_id,
                                Vec::new(),
                                true,
                            ))
                            .await;
                            if pumped.is_err() && tells_unsent && may_have_arrived() {
                                return Err(unconfirmed());
                            }
                            pumped?;
                        }

                        if let Some(message) =
                            claude_native_dispatch_terminal_failure(&provider_run)
                        {
                            return Err(DaemonError::ProviderRefusal { message });
                        }
                        // Claude answers the turn it is on before the prompt it queued, so
                        // its silence is not a failure to respond while that turn runs.
                        let now = tokio::time::Instant::now();
                        if !prompt_written
                            && crate::app::claude_headless_prompt_written(
                                &provider_run,
                                &dispatch.prompt_id,
                            )
                        {
                            prompt_written = true;
                            deadline = now + prompt_timer(CLAUDE_HEADLESS_PROMPT_ACK_TIMEOUT);
                        } else if !prompt_written
                            && crate::app::claude_headless_owner_decision_pending(&provider_run)
                        {
                            deadline = now + prompt_timer(crate::provider::CLAUDE_START_BUDGET);
                        }
                        if now >= deadline
                            && !crate::app::claude_headless_prompt_queued_behind_running_turn(
                                &provider_run,
                                &dispatch.prompt_id,
                            )
                        {
                            // Claude may still take what is written: it is not sent again.
                            if tells_unsent && may_have_arrived() {
                                return Err(unconfirmed());
                            }
                            return Err(prompt_ack_timeout_error(
                                dispatch,
                                !prompt_written,
                                crate::app::claude_headless_stuck_screen_line(&provider_run)
                                    .as_deref(),
                            ));
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    }
                }
            }
            // Claude's hook acknowledgement consumes the failure note. PTY
            // injection alone does not prove the provider accepted its context.
            owned.consume_pending_context_handoff(
                &dispatch.session_id,
                &dispatch.agent_id,
                &provider_run,
            );
            if !dispatch.steering {
                let session = owned.session_store.get_session(&dispatch.session_id)?;
                let Some(_settlement_claim) = owned
                    .prompt_state_owner
                    .try_claim_active_prompt_delivery_settlement(
                        &session,
                        &dispatch.agent_id,
                        &dispatch.prompt_id,
                        &dispatch.provider_run_id,
                    )
                else {
                    return Ok(PromptDispatchAcceptance::Dropped);
                };
                owned.note_prompt_started(&dispatch.provider_run_id);
                owned.mark_active_prompt_delivery(
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    &dispatch.prompt_id,
                    crate::session::DurablePromptDeliveryPhase::Delivered,
                    Some(dispatch.provider_run_id.clone()),
                    provider_run.provider_session_id().map(str::to_string),
                )?;
            }
            return Ok(PromptDispatchAcceptance::Submitted);
        }
        let provider_run_id = dispatch.provider_run_id.clone();
        let writer = self
            .with_app_side_effect(|app| app.provider_pty_input_writer_for_runtime(&provider_run_id))
            .await?;
        let provider_run_id = dispatch.provider_run_id.clone();
        let owned_for_write = owned.clone();
        let dispatch_for_write = dispatch.clone();
        let terminal_input_for_write = terminal_input.clone();
        let write_task = tokio::task::spawn_blocking(move || {
            if !owned_for_write.ensure_prompt_dispatch_matches_active_prompt(&dispatch_for_write)? {
                return Ok(PromptDispatchAcceptance::Dropped);
            }
            if !owned_for_write.bind_agent_event_submission(&dispatch_for_write)? {
                return Ok(PromptDispatchAcceptance::Dropped);
            }
            if receipt_policy == SteerReceipt::AwaitedFromQueue {
                owned_for_write.hold_local_queued_prompt_steer(&dispatch_for_write, true)?;
            }
            if let Some(input) = &terminal_input_for_write {
                owned_for_write.terminal_stream.record_input(
                    &dispatch_for_write.session_id,
                    &dispatch_for_write.provider_run_id,
                    &dispatch_for_write.source_attachment_id,
                    input,
                );
            }
            writer
                .write_input(&provider_pty_input)
                .map(|()| PromptDispatchAcceptance::Submitted)
        });
        let acceptance =
            match tokio::time::timeout(std::time::Duration::from_secs(15), write_task).await {
                Ok(result) => result.map_err(|error| DaemonError::LocalTransport {
                    operation: "write provider PTY input",
                    message: error.to_string(),
                })??,
                // The blocked write may still go through: this message is not sent again.
                Err(_) if receipt_policy.tells_unsent() => {
                    return Err(DaemonError::ProviderPromptSteerUnconfirmed { provider_run_id });
                }
                Err(_) => {
                    return Err(DaemonError::PtyWrite {
                        provider_run_id,
                        message: "timed out after 15 seconds of provider backpressure".to_string(),
                    });
                }
            };
        if acceptance == PromptDispatchAcceptance::Dropped {
            return Ok(acceptance);
        }
        owned.consume_delivered_turn_context(
            &dispatch.session_id,
            &dispatch.agent_id,
            &dispatch.prompt_id,
            &provider_run,
        );
        if !dispatch.steering {
            let session = owned.session_store.get_session(&dispatch.session_id)?;
            let Some(_settlement_claim) = owned
                .prompt_state_owner
                .try_claim_active_prompt_delivery_settlement(
                    &session,
                    &dispatch.agent_id,
                    &dispatch.prompt_id,
                    &dispatch.provider_run_id,
                )
            else {
                return Ok(PromptDispatchAcceptance::Dropped);
            };
            owned.note_prompt_started(&dispatch.provider_run_id);
            owned.mark_active_prompt_delivery(
                &dispatch.session_id,
                &dispatch.agent_id,
                &dispatch.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(dispatch.provider_run_id.clone()),
                provider_run.provider_session_id().map(str::to_string),
            )?;
        }
        Ok(PromptDispatchAcceptance::Submitted)
    }

    pub async fn fail_prompt_dispatch(
        &self,
        dispatch: crate::app::KernelPromptDispatch,
        error: DaemonError,
    ) -> Result<(), DaemonError> {
        self.fail_prompt_dispatch_with(dispatch, error, None).await
    }

    /// A queued turn that could not be prepared when it started (its selected skill was
    /// turned off, removed or changed after it was queued) fails with that reason.
    pub async fn fail_unprepared_prompt(
        &self,
        dispatch: crate::app::KernelPromptDispatch,
        error: DaemonError,
    ) -> Result<(), DaemonError> {
        let unprepared = crate::provider::TurnOutcome::new(
            crate::provider::TurnOutcomeKind::Other,
            true,
            &crate::terminal::user_facing_dispatch_failure(&error),
        );
        self.fail_prompt_dispatch_with(dispatch, error, Some(unprepared))
            .await
    }

    pub async fn fail_prompt_dispatch_with(
        &self,
        dispatch: crate::app::KernelPromptDispatch,
        error: DaemonError,
        unprepared: Option<crate::provider::TurnOutcome>,
    ) -> Result<(), DaemonError> {
        if self.is_shutting_down() {
            return Ok(());
        }
        let dispatch_owns_active_prompt = self
            .owned
            .prompt_dispatch_matches_active_prompt(&dispatch)?;
        // Row 741: the reload's closed admission refused this submit; it waits for the reload.
        #[cfg(unix)]
        if dispatch_owns_active_prompt
            && !dispatch.steering
            && crate::hot_reload::refused_for_reload(&error)
        {
            self.hold_prompt_refused_for_reload(&dispatch);
            return Ok(());
        }
        if dispatch_owns_active_prompt
            && matches!(&error, DaemonError::ProviderProtocol { message, .. }
                if crate::app::claude_workspace_trust_declined(message))
        {
            return self
                .stop_turn_after_declined_workspace_trust(
                    &dispatch.session_id,
                    &dispatch.provider_run_id,
                )
                .await;
        }
        if dispatch_owns_active_prompt {
            let run = self
                .owned
                .provider_store
                .get_run(&dispatch.provider_run_id)?;
            let message = error.to_string();
            let failure = crate::provider::TurnOutcome::classify(run.adapter_key(), &message);
            if self
                .try_provider_auth_recovery(&run, &message, failure, Some(&dispatch.prompt_id))
                .await?
            {
                return Ok(());
            }
        }
        let failed_provider_run = dispatch_owns_active_prompt
            .then(|| {
                self.owned
                    .provider_store
                    .get_run(&dispatch.provider_run_id)
                    .ok()
            })
            .flatten()
            .filter(|run| {
                claude_headless_dispatch_failure_requires_provider_retirement(run, &error)
                    || crate::provider::is_unresponsive_provider_error(&error)
            });
        let retire_failed_provider = failed_provider_run.is_some();
        let mut _delivery_settlement_claim = None;
        if retire_failed_provider {
            if let Some(provider_run) = failed_provider_run.as_ref().filter(|run| {
                crate::provider::provider_run_is_claude_headless(run)
                    && claude_headless_dispatch_failure_invalidates_resume(&error)
            }) {
                let session = self.owned.session_store.get_session(&dispatch.session_id)?;
                let Some(settlement_claim) = self
                    .owned
                    .prompt_state_owner
                    .try_claim_active_prompt_delivery_settlement(
                        &session,
                        &dispatch.agent_id,
                        &dispatch.prompt_id,
                        &dispatch.provider_run_id,
                    )
                else {
                    return Err(error);
                };
                let Some(active_prompt) = self
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &dispatch.agent_id)
                else {
                    return Err(error);
                };
                // A start that never reached Claude has no provider session to forget; it still
                // fails the prompt below instead of leaving it active.
                if let Some(expected_provider_session_id) = active_prompt
                    .durable_delivery_provider_session_id()
                    .map(str::to_string)
                {
                    let dispatching_status = active_prompt.status();
                    if self
                        .owned
                        .compare_and_mark_active_prompt_delivery_failure(
                            &dispatch.session_id,
                            &dispatch.agent_id,
                            &dispatch.prompt_id,
                            &dispatch.provider_run_id,
                            &expected_provider_session_id,
                            (dispatching_status, crate::session::PromptStatus::Cancelling),
                            &crate::terminal::user_facing_dispatch_failure(&error),
                        )?
                        .is_none()
                    {
                        return Err(error);
                    }
                    match self.clear_unresponsive_provider_resume_state(
                        provider_run,
                        &expected_provider_session_id,
                    ) {
                        Ok(
                            crate::agent::ProviderResumeClearOutcome::Cleared
                            | crate::agent::ProviderResumeClearOutcome::AlreadyAbsent,
                        ) => {}
                        Ok(crate::agent::ProviderResumeClearOutcome::Superseded {
                            current_provider_session_id,
                        }) => {
                            self.owned.restore_active_prompt_after_resume_superseded(
                                &dispatch.session_id,
                                &dispatch.agent_id,
                                &dispatch.prompt_id,
                                &dispatch.provider_run_id,
                                &expected_provider_session_id,
                                &current_provider_session_id,
                            )?;
                            return Err(error);
                        }
                        Ok(crate::agent::ProviderResumeClearOutcome::Required) => {
                            return Err(crate::provider::NativeCheckpointFailure::ResumeFailed
                                .into_daemon_error())
                        }
                        Err(clear_error) => return Err(clear_error),
                    }
                }
                _delivery_settlement_claim = Some(settlement_claim);
            }
            if let Ok(outcome) = self
                .owned
                .provider_store
                .terminate_run_provider_only(&dispatch.session_id, &dispatch.provider_run_id)
            {
                let _ = self.owned.clear_active_provider_run_session_pointer(
                    &dispatch.session_id,
                    outcome.run().id(),
                );
                self.owned
                    .provider_run_projection
                    .update(outcome.into_run());
            }
            let provider_run_id = dispatch.provider_run_id.clone();
            let _ = self.retire_provider_run_process(&provider_run_id).await;
            self.owned
                .connector_adapter_processes
                .shutdown_run(&dispatch.provider_run_id)
                .await;
        }
        let advance_queued_prompt_after_failure;
        let mut interrupted_handover_reason: Option<String> = None;
        {
            let owned = &self.owned;
            owned.update_metaagent_event_prompt_delivery_for_prompt(
                &dispatch.prompt_id,
                crate::runtime::metaagent_event::MetaagentEventPromptDeliveryStatus::Failed,
                Some(error.to_string()),
            );
            let failed_prompt = owned.prompt_state_owner.active_prompt_for_agent(
                &owned.session_store.get_session(&dispatch.session_id)?,
                &dispatch.agent_id,
            );
            if let Some(failed_prompt) = failed_prompt
                .as_ref()
                .filter(|prompt| prompt.id() == dispatch.prompt_id)
            {
                let _ = self.inject_metaagent_turn_failure_event(
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    failed_prompt,
                    Some(&dispatch.provider_run_id),
                    &error.to_string(),
                );
            }
            // A dispatch completion can arrive after the prompt has already been
            // settled and the next queued prompt has become active.  Only the
            // exact dispatch prompt may be failed or cancelled; treating any
            // active prompt as a match lets a stale provider error cancel the
            // replacement prompt and strand the queue.
            let failed_prompt_matches = failed_prompt
                .as_ref()
                .is_some_and(|prompt| prompt.id() == dispatch.prompt_id);
            let adapter_key = owned
                .provider_store
                .get_run(&dispatch.provider_run_id)
                .map(|run| run.adapter_key().to_string())
                .unwrap_or_default();
            // A kernel-side error has no provider outcome and stays an internal
            // diagnostic, except a turn that could not be prepared: its reason is
            // written for the person, so the turn fails with it.
            let mut provider_output_failure = if failed_prompt_matches {
                owned.record_dispatch_failure_output(
                    &dispatch.session_id,
                    &dispatch.provider_run_id,
                    &dispatch.agent_id,
                    &adapter_key,
                    &error,
                )
            } else {
                None
            };
            let handover_ended_outcome = if failed_prompt_matches
                && provider_output_failure.is_none()
                && unprepared.is_none()
            {
                match &error {
                    DaemonError::InvalidProviderRunState {
                        provider_run_id,
                        state: crate::provider::ProviderRunState::Ended,
                        ..
                    } => {
                        let ended_run = owned.provider_store.get_run(provider_run_id).ok();
                        let outcome = ended_run
                            .as_ref()
                            .and_then(|run| run.terminal_diagnostic())
                            .map(|diag| {
                                let scrubbed = owned.scrub_room_provider_diagnostic(
                                    &dispatch.session_id,
                                    diag.to_string(),
                                );
                                crate::provider::TurnOutcome::classify(
                                    ended_run
                                        .as_ref()
                                        .map(|run| run.adapter_key())
                                        .unwrap_or(&adapter_key),
                                    &scrubbed,
                                )
                            })
                            .unwrap_or_else(|| {
                                let reason = if ended_run
                                    .as_ref()
                                    .is_some_and(|run| run.ended_for_profile_change())
                                {
                                    "The agent's provider restarted while handing over your message, so it did not run."
                                } else {
                                    "The agent's provider stopped while handing over your message, so it did not run."
                                };
                                crate::provider::TurnOutcome::new(
                                    crate::provider::TurnOutcomeKind::InterruptedByRestart,
                                    false,
                                    reason,
                                )
                            });
                        owned.record_provider_failure_notice(
                            &dispatch.session_id,
                            provider_run_id,
                            &dispatch.agent_id,
                            outcome.notice(),
                        );
                        provider_output_failure = Some(outcome.clone());
                        Some(outcome)
                    }
                    _ => None,
                }
            } else {
                None
            };
            let failure = provider_output_failure.clone().or(unprepared);
            let shown_failure = crate::terminal::user_facing_dispatch_failure(&error);
            let provider_name = owned
                .provider_store
                .get_run(&dispatch.provider_run_id)
                .map(|run| run.provider().to_string())
                .unwrap_or_else(|_| adapter_key.clone());
            let provider_termination = crate::provider::is_unresponsive_provider_error(&error)
                .then(|| {
                    let reason = owned.scrub_room_provider_diagnostic(
                        &dispatch.session_id,
                        format!("Provider prompt dispatch failed: {error}"),
                    );
                    crate::provider::ProviderRunTermination::unresponsive_provider(
                        &provider_name,
                        &reason,
                        crate::session::unix_epoch_ms(),
                    )
                });
            let (should_advance, released_claim) = match owned
                .settle_failed_local_prompt_without_advance(
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    &dispatch.prompt_id,
                    &dispatch.provider_run_id,
                    &shown_failure,
                    failure
                        .clone()
                        .map(|failure| super::prompt::FailedDeliveryOutcome {
                            failure,
                            provider_termination: provider_termination.clone(),
                        }),
                ) {
                Ok(Some(released_claim)) => (true, released_claim),
                Ok(None) => (false, false),
                Err(settlement_error) => {
                    crate::logging::warn_with_fields(
                        "daemon.prompt_delivery",
                        "failed to settle prompt after dispatch failure",
                        serde_json::json!({
                            "session_id": dispatch.session_id,
                            "agent_id": dispatch.agent_id,
                            "prompt_id": dispatch.prompt_id,
                            "provider_run_id": dispatch.provider_run_id,
                            "error": settlement_error.to_string(),
                        }),
                    );
                    // One owner finishes it: a turn whose removal is durable by its held turn's
                    // retry, any other by this delivery's own retry once its writes land. Both end
                    // the turn and promote the agent's queue; until then the turn keeps its prompt.
                    if let Some(failed_prompt) =
                        failed_prompt.as_ref().filter(|_| failed_prompt_matches)
                    {
                        if owned.retry_held_turn_settlement(
                            &dispatch.session_id,
                            &dispatch.agent_id,
                            &dispatch.prompt_id,
                            &dispatch.provider_run_id,
                            0,
                        ) {
                            owned.record_failed_request(
                                &dispatch.session_id,
                                &dispatch.provider_run_id,
                                &dispatch.agent_id,
                                failed_prompt,
                                failure.as_ref(),
                            );
                        } else {
                            owned.retry_failed_local_delivery(
                                crate::provider::FinishedProviderPromptSubmitJob {
                                    session_id: dispatch.session_id.clone(),
                                    provider_run_id: dispatch.provider_run_id.clone(),
                                    agent_id: dispatch.agent_id.clone(),
                                    prompt_id: dispatch.prompt_id.clone(),
                                    result: Err(DaemonError::LocalTransport {
                                        operation: "durable_state.settle_failed_delivery",
                                        message: settlement_error.to_string(),
                                    }),
                                    settlement_retry_attempt: 0,
                                    failure: crate::provider::DeliveryFailureReport::Local(
                                        Box::new(crate::provider::LocalDeliveryFailure {
                                            reason: shown_failure.clone(),
                                            outcome: failure.clone(),
                                            provider_termination,
                                        }),
                                    ),
                                },
                                &settlement_error,
                            );
                        }
                    }
                    (false, false)
                }
            };
            if let Some(failed_prompt) = failed_prompt
                .as_ref()
                .filter(|_| should_advance && failed_prompt_matches)
            {
                owned.record_failed_request(
                    &dispatch.session_id,
                    &dispatch.provider_run_id,
                    &dispatch.agent_id,
                    failed_prompt,
                    failure.as_ref(),
                );
            }
            if should_advance && failed_prompt_matches {
                if let Some(outcome) = handover_ended_outcome.as_ref() {
                    interrupted_handover_reason = Some(outcome.reason.clone());
                }
                if let Ok(run) = owned.provider_store.get_run(&dispatch.provider_run_id) {
                    let call_failure = failure.clone().unwrap_or_else(|| {
                        let scrubbed = owned.scrub_room_provider_diagnostic(
                            &dispatch.session_id,
                            error.to_string(),
                        );
                        crate::provider::TurnOutcome::classify(run.adapter_key(), &scrubbed)
                    });
                    self.call_agent_turn_failed(
                        &dispatch.session_id,
                        &dispatch.agent_id,
                        &call_failure,
                        &run,
                    );
                }
            }
            advance_queued_prompt_after_failure = should_advance;
            let _ = owned.session_snapshot(&dispatch.session_id);
            crate::logging::warn_with_fields(
                "daemon.prompt_delivery",
                "prompt dispatch failed",
                serde_json::json!({
                    "session_id": dispatch.session_id,
                    "agent_id": dispatch.agent_id,
                    "prompt_id": dispatch.prompt_id,
                    "provider_run_id": dispatch.provider_run_id,
                }),
            );
            // When `record_dispatch_failure_output` already wrote the classified provider outcome,
            // do not append a second notice line for the same failure.
            if provider_output_failure.is_none() {
                let recipients = owned
                    .attachment_store
                    .list_session_attachment_ids(&dispatch.session_id);
                owned.record_error_notice(
                    &dispatch.session_id,
                    Some(&dispatch.provider_run_id),
                    recipients,
                    crate::terminal::dispatch_failure_owner_notice(failure.as_ref(), &error),
                );
            }
            if released_claim {
                self.spawn_workflow_prompt_dispatches(owned.workflow_retry_blocked_claims());
            }
        }
        if let Some(reason) = interrupted_handover_reason {
            let _ = self
                .settle_interrupted_inbox_delivery_after_restart_with_reason(
                    &dispatch.session_id,
                    &dispatch.agent_id,
                    &dispatch.prompt_id,
                    Some(&reason),
                )
                .await;
        }
        if dispatch_owns_active_prompt {
            // MP-08/MP-10/MP-11: offer owner retry/cancel now, rather than
            // waiting for the periodic lifecycle sweep after a failed request.
            let restored_wait = self
                .owned
                .durable_state_store
                .agent_tasks(Some(&dispatch.session_id), Some(&dispatch.agent_id))?
                .iter()
                .any(|task| {
                    task.prompt_id == dispatch.prompt_id
                        && task.state
                            == crate::durable_state::agent_lifecycle::ExecutionState::Waiting
                });
            // A proven refusal retries on the periodic sweep. Rescheduling
            // from every failed retry would spin until the provider recovers.
            if !restored_wait {
                self.schedule_agent_lifecycle_sweep();
            }
        }
        if advance_queued_prompt_after_failure {
            self.retire_stale_local_run_after_turn_end(&dispatch.session_id, &dispatch.agent_id)
                .await;
            // The queue head starts the way it does after any settlement: a workflow node gets
            // its workflow-capable run, an ordinary prompt a plain one.
            Box::pin(self.advance_project_queued_prompt_after_settlement(
                &dispatch.session_id,
                &dispatch.agent_id,
            ))
            .await;
        }
        Err(error)
    }

    pub fn spawn_workflow_prompt_dispatches(&self, dispatches: WorkflowPromptDispatches) {
        for call_failure in dispatches.call_agent_turn_failures {
            self.call_agent_turn_failed(
                &call_failure.session_id,
                &call_failure.agent_id,
                &call_failure.failure,
                &call_failure.provider_run,
            );
        }
        self.spawn_retired_workflow_provider_cleanup(dispatches.retired_provider_runs);
        if self
            .owned
            .durable_state_store
            .require_writer_healthy()
            .is_err()
        {
            // Accepted prompts and their entry receipts remain for authoritative
            // restart. A failed writer cannot authorize new provider dispatch.
            return;
        }
        for finished in dispatches.provider_auth_failures {
            self.spawn_structured_prompt_auth_recovery(finished);
        }
        for dispatch in dispatches.completed_prompt_aborts {
            let state = self.clone();
            tokio::spawn(async move {
                // The acknowledgement does not release a still-owned
                // process or a received batch awaiting publication.
                state
                    .finish_owned_prompt_abort_until_cleaned(&dispatch, false)
                    .await;
            });
        }
        for (session_id, agent_id, prompt_id, detail) in dispatches.interrupted_inbox_deliveries {
            let state = self.clone();
            tokio::spawn(async move {
                let _ = state
                    .settle_interrupted_inbox_delivery_after_restart_with_reason(
                        &session_id,
                        &agent_id,
                        &prompt_id,
                        Some(&detail),
                    )
                    .await;
            });
        }
        for (session_id, agent_id) in dispatches.project_queue_promotions {
            let state = self.clone();
            tokio::spawn(async move {
                state
                    .advance_project_queued_prompt_after_settlement(&session_id, &agent_id)
                    .await;
            });
        }
        for (settlement, prompt) in dispatches.stopped_task_settlements {
            self.spawn_stopped_task_settlement(settlement, prompt, None);
        }
        for task in dispatches.starting_metaagent_tasks {
            let state = self.clone();
            tokio::spawn(async move {
                if let Err(error) = state.start_queued_metaagent_task(task.clone()).await {
                    let session_id = state
                        .owned
                        .agent_store
                        .get_agent(task.metaagent_id())
                        .map(|agent| agent.session_id().to_string())
                        .unwrap_or_default();
                    if !session_id.is_empty() {
                        let mut sessions = state.owned.session_store.write();
                        let _ = sessions.block_metaagent_task(
                            &session_id,
                            task.metaagent_id(),
                            format!("queued Meta task failed to start: {error}"),
                        );
                        let _ = sessions.requeue_metaagent_task_front(&session_id, task.clone());
                        drop(sessions);
                        let _ = state.owned.persist_workflow_runtime_session(
                            &session_id,
                            "metaagent_task_start_failed",
                        );
                    }
                    state.owned.record_error_notice(
                        &session_id,
                        None,
                        state
                            .owned
                            .attachment_store
                            .list_session_attachment_ids(&session_id),
                        format!(
                            "Could not start a waiting task: {}",
                            crate::error::person_error_message(&error)
                        ),
                    );
                }
            });
        }
        let mut provider_run_retirements = dispatches.provider_run_retirements;
        for provider_run_id in dispatches.starting_provider_runs {
            let retired_provider_run_ids = provider_run_retirements
                .remove(&provider_run_id)
                .unwrap_or_default();
            if retired_provider_run_ids.is_empty() {
                self.spawn_detached_workflow_provider_launch(provider_run_id);
            } else {
                self.spawn_detached_workflow_provider_launch_after_retiring(
                    provider_run_id,
                    retired_provider_run_ids,
                );
            }
        }
        for dispatch in dispatches.local {
            let retired_provider_run_ids = provider_run_retirements
                .remove(&dispatch.provider_run_id)
                .unwrap_or_default();
            if retired_provider_run_ids.is_empty() {
                self.spawn_prompt_dispatch(dispatch, self.provider_runtime_lanes.clone());
            } else {
                self.spawn_prompt_dispatch_after_retiring(
                    dispatch,
                    retired_provider_run_ids,
                    self.provider_runtime_lanes.clone(),
                );
            }
        }
        for retired_provider_run_ids in provider_run_retirements.into_values() {
            self.spawn_retired_workflow_provider_cleanup(retired_provider_run_ids);
        }
        for (dispatch, error) in dispatches.failed_local {
            let state = self.clone();
            tokio::spawn(async move {
                let _ = state.fail_unprepared_prompt(dispatch, error).await;
            });
        }
        for dispatch in dispatches.remote {
            self.spawn_remote_prompt_dispatch(dispatch);
        }
    }

    pub async fn start_queued_metaagent_task(
        &self,
        task: crate::session::QueuedMetaagentTask,
    ) -> Result<(), DaemonError> {
        let agent = self.owned.agent_store.get_agent(task.metaagent_id())?;
        let session_id = agent.session_id().to_string();
        self.activate_meta_mode_for_prompt(&session_id, agent.id(), task.task_markdown())
            .await?;
        let task_attachment_id = self.ensure_metaagent_task_attachment(&session_id, &agent)?;
        let mut prompt = crate::session::PromptQueueItem::new(
            format!("pending-draft:{}", task.id()),
            task_attachment_id,
            agent.id(),
            task.task_markdown(),
            crate::session::PromptStatus::Queued,
        )
        .with_hidden_system_context(Self::meta_mode_entered_hidden_context()?)
        .with_attachments(task.attachments().to_vec());
        if task.for_a_guest() {
            let guest = crate::session::PromptWriter::Guest;
            prompt.mark_written_by(guest, crate::session::unix_epoch_ms());
        }
        let mut submission = self
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt,
                force_queue: false,
                refresh_projection: true,
            })
            .await?;
        if let (crate::session::PromptSubmissionOutcome::Started { prompt }, Some(dispatch)) =
            (&submission.outcome, submission.dispatch.as_ref())
        {
            self.start_active_turn_with_trace_id(
                &dispatch.session_id,
                &dispatch.agent_id,
                prompt.id(),
                &dispatch.provider_run_id,
                task.id(),
            );
        }
        if let Some(dispatch) = submission.dispatch.take() {
            self.spawn_prompt_dispatch(dispatch, self.provider_runtime_lanes.clone());
        }
        if let Some(dispatch) = submission.remote_dispatch.take() {
            self.spawn_remote_prompt_dispatch(dispatch);
        }
        if let Err(error) = self
            .owned
            .persist_workflow_runtime_session(&session_id, "metaagent_task_started")
        {
            self.owned.record_internal_notice(
                &session_id,
                None,
                self.owned
                    .attachment_store
                    .list_session_attachment_ids(&session_id),
                format!(
                    "Meta task started, but its session snapshot could not be persisted: {error}"
                ),
            );
        }
        Ok(())
    }

    pub fn spawn_detached_workflow_provider_launch(&self, provider_run_id: String) {
        self.spawn_detached_workflow_provider_launch_after_retiring(provider_run_id, Vec::new());
    }

    pub fn spawn_retired_workflow_provider_cleanup(&self, retired_provider_run_ids: Vec<String>) {
        if retired_provider_run_ids.is_empty() {
            return;
        }
        let state = self.clone();
        tokio::spawn(async move {
            for retired_provider_run_id in retired_provider_run_ids {
                if let Err(error) = state
                    .retire_provider_run_process(&retired_provider_run_id)
                    .await
                {
                    crate::logging::warn_with_fields(
                        "daemon.provider",
                        "failed to retire workflow provider process",
                        serde_json::json!({ "provider_run_id": retired_provider_run_id, "error": error.to_string() }),
                    );
                }
            }
        });
    }

    /// Retires a run's managed process, shuts down any warm connector adapters
    /// for the run, and drops process tracking only once retirement succeeds; a
    /// failed or retained retirement keeps tracking so kernel maintenance finishes it.
    pub async fn retire_provider_run_process(
        &self,
        provider_run_id: &str,
    ) -> Result<bool, DaemonError> {
        self.owned
            .workspace_identity_monitor
            .remove_provider_run(provider_run_id);
        let result = self
            .finish_provider_process_retirement(provider_run_id)
            .await;
        self.owned
            .connector_adapter_processes
            .shutdown_run(provider_run_id)
            .await;
        let (removed, process_key) = result?;
        self.owned
            .remove_provider_process_tracking_for_run(provider_run_id, process_key);
        Ok(removed)
    }

    /// Removes a retired run's process, retrying while the PTY manager keeps it
    /// for a pending reap. A retiring target refuses new aliases until this ends.
    pub async fn finish_provider_process_retirement(
        &self,
        provider_run_id: &str,
    ) -> Result<(bool, Option<String>), DaemonError> {
        let id = provider_run_id.to_owned();
        self.retry_process_retirement(move |app| {
            crate::app::ProviderLaunchProcessRuntime::new(app).remove_run(&id)
        })
        .await
    }

    /// Runs a teardown again while it fails only on a process the PTY manager
    /// keeps for a pending reap, bounded so a stuck reap still reports its error.
    pub async fn retry_process_retirement<R: Send + 'static>(
        &self,
        attempt: impl Fn(&mut DaemonApp) -> Result<R, DaemonError> + Clone + Send + 'static,
    ) -> Result<R, DaemonError> {
        // Boxed: many teardown paths await this, so it must not grow their futures.
        Box::pin(async move {
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut reported_pending = false;
            loop {
                let next = attempt.clone();
                match self
                    .with_app_side_effect_blocking(move |app| next(app))
                    .await
                {
                    Err(error)
                        if crate::pty::cleanup_retained_for_retry(&error)
                            && Instant::now() < deadline =>
                    {
                        if !reported_pending {
                            crate::logging::warn_with_fields(
                                "daemon.provider",
                                "provider process retirement retained for retry",
                                serde_json::json!({ "error": error.to_string() }),
                            );
                            reported_pending = true;
                        }
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                    result => return result,
                }
            }
        })
        .await
    }

    pub fn spawn_detached_workflow_provider_launch_after_retiring(
        &self,
        provider_run_id: String,
        retired_provider_run_ids: Vec<String>,
    ) {
        let claim = {
            let mut claims = self
                .detached_workflow_provider_launches
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !claims.insert(provider_run_id.clone()) {
                return;
            }
            DetachedWorkflowProviderLaunchClaim {
                provider_run_id: provider_run_id.clone(),
                claims: Arc::clone(&self.detached_workflow_provider_launches),
            }
        };
        let state = self.clone();
        tokio::spawn(async move {
            let _claim = claim;
            let mut provider_credential_env = state
                .owned
                .take_pending_provider_launch_credentials(&provider_run_id);
            let launch_run = current_starting_workflow_provider_run(
                &state.owned.provider_store,
                &provider_run_id,
            );
            let focus_generation = state
                .owned
                .take_pending_provider_launch_focus_generation(&provider_run_id)
                .unwrap_or_else(|| {
                    launch_run
                        .as_ref()
                        .and_then(|run| {
                            state
                                .owned
                                .session_store
                                .active_provider_run_and_focus_generation(run.session_id())
                                .ok()
                                .map(|(_, generation)| generation)
                        })
                        .unwrap_or(0)
                });
            for retired_provider_run_id in retired_provider_run_ids {
                if let Err(error) = state
                    .retire_provider_run_process(&retired_provider_run_id)
                    .await
                {
                    crate::logging::warn_with_fields(
                        "daemon.provider",
                        "failed to retire workflow provider process",
                        serde_json::json!({ "provider_run_id": retired_provider_run_id, "error": error.to_string() }),
                    );
                    if let Some(launch_run) = launch_run {
                        if current_starting_workflow_provider_run(
                            &state.owned.provider_store,
                            &provider_run_id,
                        )
                        .is_some_and(|current| {
                            current.started_at_ms() == launch_run.started_at_ms()
                        }) {
                            state
                                .fail_provider_launch(
                                    &crate::app::StartedProviderLaunch {
                                        run: launch_run,
                                        previous_active_run_id: None,
                                        older_launches: Vec::new(),
                                        focus_generation,
                                        provider_credential_env,
                                    },
                                    &error,
                                )
                                .await;
                        }
                    }
                    return;
                }
            }
            let Some(launch_run) = launch_run else {
                return;
            };
            let run = match current_starting_workflow_provider_run(
                &state.owned.provider_store,
                &provider_run_id,
            )
            .filter(|current| current.started_at_ms() == launch_run.started_at_ms())
            {
                Some(run) => run,
                None => return,
            };
            let resolved_launch_env = tokio::select! {
                biased;
                () = wait_until_starting_workflow_provider_run_retired(
                    &state,
                    &provider_run_id,
                    launch_run.started_at_ms(),
                ) => return,
                result = state.resolve_workflow_provider_launch_environment_with_vault(
                    &run,
                    &mut provider_credential_env,
                ) => result,
            };
            let run = match current_starting_workflow_provider_run(
                &state.owned.provider_store,
                &provider_run_id,
            )
            .filter(|current| current.started_at_ms() == launch_run.started_at_ms())
            {
                Some(run) => run,
                None => return,
            };
            let run = match resolved_launch_env {
                Ok(Some(updated)) => updated,
                Ok(None) => run,
                Err(error) => {
                    let started = crate::app::StartedProviderLaunch {
                        run,
                        previous_active_run_id: None,
                        older_launches: Vec::new(),
                        focus_generation,
                        provider_credential_env,
                    };
                    state.fail_provider_launch(&started, &error).await;
                    return;
                }
            };
            let started = crate::app::StartedProviderLaunch {
                run: run.clone(),
                previous_active_run_id: None,
                older_launches: Vec::new(),
                focus_generation,
                provider_credential_env,
            };
            // A target still retiring is waited for, bounded; a launch it outlasts fails while
            // the old process stays fenced.
            let spawn_run = run.clone();
            let spawn_credentials = started.provider_credential_env.clone();
            let store = state.owned.provider_store.clone();
            let generation = launch_run.started_at_ms();
            let spawn_result = match state
                .retry_process_retirement(move |app| {
                    if current_starting_workflow_provider_run(&store, spawn_run.id())
                        .is_none_or(|current| current.started_at_ms() != generation)
                    {
                        return Ok(None);
                    }
                    crate::app::ProviderLaunchProcessRuntime::new(app)
                        .spawn_for_launch_with_credentials(&spawn_run, &spawn_credentials)
                        .map(Some)
                })
                .await
            {
                Ok(None) => return,
                result => result,
            };
            if let Err(error) = spawn_result {
                state.fail_provider_launch(&started, &error).await;
                return;
            }
            state.owned.provider_run_projection.update(run.clone());
            let runtime_init_delay_ms = state
                .owned
                .config_projection
                .snapshot()
                .provider_runtime_init_delay_ms;
            if runtime_init_delay_ms > 0 {
                tokio::time::sleep(std::time::Duration::from_millis(runtime_init_delay_ms)).await;
            }
            let initialization_permit =
                state.provider_runtime_lanes.acquire(&provider_run_id).await;
            if current_starting_workflow_provider_run(&state.owned.provider_store, &provider_run_id)
                .is_none_or(|current| current.started_at_ms() != started.run.started_at_ms())
            {
                drop(initialization_permit);
                let _ = state.retire_provider_run_process(&provider_run_id).await;
                return;
            }
            let provider_credential_env = started.provider_credential_env.clone();
            let binding_state = state.clone();
            let binding = tokio::task::spawn_blocking(move || {
                binding_state.initialize_provider_runtime_binding(&run, &provider_credential_env)
            })
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "initialize workflow provider runtime",
                message: error.to_string(),
            });
            drop(initialization_permit);
            match binding {
                Ok(Ok(binding)) => state.finish_provider_launch(&started, binding).await,
                Ok(Err(error)) | Err(error) => {
                    state.fail_provider_launch(&started, &error).await;
                }
            }
        });
    }

    pub async fn enqueue_prompt_abort(
        &self,
        dispatch: &crate::app::KernelPromptAbortDispatch,
    ) -> Result<(), DaemonError> {
        {
            let owned = &self.owned;
            self.reap_structured_prompt_jobs_and_dispatch();
            self.reconcile_provider_run_exit(&dispatch.session_id, &dispatch.provider_run_id)
                .await?;
            let provider_run = owned
                .ensure_provider_run_in_session(&dispatch.session_id, &dispatch.provider_run_id)?;
            if owned
                .cancelling_prompt_for_abort(
                    &dispatch.session_id,
                    &dispatch.provider_run_id,
                    &dispatch.prompt_id,
                )
                .is_none()
                && !owned.settled_native_abort_has_no_successor(&provider_run)
            {
                return Ok(());
            }
            if provider_run.state() != crate::provider::ProviderRunState::Running {
                return Err(DaemonError::InvalidProviderRunState {
                    provider_run_id: dispatch.provider_run_id.clone(),
                    state: provider_run.state(),
                    operation: "submit prompt",
                });
            }
            if owned
                .provider_store
                .run_uses_structured_prompt_io(&provider_run)
            {
                return owned.provider_store.enqueue_structured_prompt_abort(
                    dispatch.session_id.clone(),
                    dispatch.provider_run_id.clone(),
                    dispatch.prompt_id.clone(),
                );
            }
            let input = dispatch.pty_input;
            if crate::provider::provider_run_uses_claude_native_bridge(&provider_run) {
                crate::app::fence_cancelled_claude_turn(&provider_run, &dispatch.prompt_id);
            }
            owned.terminal_stream.record_input(
                &dispatch.session_id,
                &dispatch.provider_run_id,
                &dispatch.source_attachment_id,
                input,
            );
            self.with_app_side_effect(|app| {
                // Detach only this run's alias; the other owner keeps its input.
                if app.pty().process_is_shared(&dispatch.provider_run_id) {
                    return Ok(());
                }
                app.abort_provider_pty_input_for_runtime(&dispatch.provider_run_id, input)
            })
            .await?;
            Ok(())
        }
    }

    pub async fn structured_prompt_io_in_flight(&self, provider_run_id: &str) -> bool {
        {
            let owned = &self.owned;
            owned
                .provider_store
                .structured_prompt_io_in_flight(provider_run_id)
        }
    }

    /// Reaps finished structured prompt jobs through the shared follow-up dispatcher.
    pub fn reap_structured_prompt_jobs_and_dispatch(&self) {
        self.spawn_workflow_prompt_dispatches(self.owned.reap_structured_prompt_jobs());
    }

    pub fn spawn_prompt_dispatch(
        &self,
        dispatch: crate::app::KernelPromptDispatch,
        provider_runtime_lanes: ProviderRunOperationLanes,
    ) {
        let state = self.clone();
        tokio::spawn(async move {
            let permit = provider_runtime_lanes
                .acquire(&dispatch.provider_run_id)
                .await;
            let receipt = if dispatch.steering {
                SteerReceipt::AwaitedForInstruction
            } else {
                SteerReceipt::Awaited
            };
            let sent = state
                .enqueue_prompt_dispatch_with_receipt(&dispatch, receipt)
                .await;
            if dispatch.steering {
                if super::structured_prompt_dispatch::steer_was_not_sent(&sent) {
                    if let Err(error) = &sent {
                        tracing::info!(%error, steer_id = dispatch.prompt_id, "instruction not sent into the running turn; it becomes the next one");
                    }
                    drop(permit);
                    state.submit_refused_steer(dispatch).await;
                    return;
                }
                if let Err(error) = state.owned.record_spawned_steer(&dispatch) {
                    tracing::warn!(%error, steer_id = dispatch.prompt_id, "steer sent but not shown in the history");
                }
            }
            if let Err(error) = sent {
                let _ = state.fail_prompt_dispatch(dispatch, error).await;
            }
        });
    }

    /// Row 1788: the turn this instruction was to join did not take it (it is over, runs with
    /// sudo, or the provider refused), and nobody waits for the answer to it. It runs as the
    /// agent's next turn, as a person's refused steer does. It was allowed when it was given, so
    /// the kernel submits it even if the giver's own turn is over by now.
    pub fn submit_refused_steer(
        &self,
        dispatch: crate::app::KernelPromptDispatch,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + '_>> {
        Box::pin(async move {
            let prompt = crate::session::PromptQueueItem::new(
                &dispatch.prompt_id,
                &dispatch.source_attachment_id,
                &dispatch.agent_id,
                &dispatch.prompt,
                crate::session::PromptStatus::Queued,
            )
            .with_hidden_system_context(&dispatch.hidden_system_context)
            .with_attachments(dispatch.attachments.clone())
            .with_prompt_origin(dispatch.prompt_origin);
            let prepared = || crate::app::KernelPreparedPromptSubmission {
                session_id: dispatch.session_id.clone(),
                prompt: prompt.clone(),
                force_queue: false,
                refresh_projection: true,
            };
            let giver = self.delegated_prompt_parent().unwrap_or_default();
            // Sent by the kernel too: the send checks once more who gives it.
            let kernel = self.as_kernel();
            let submitted = match self.outside_right_withdrawn() {
                Some(error) => Err(error),
                None => kernel.submit_prepared_prompt(prepared()).await,
            };
            let mut submission = match submitted {
                Ok(submission) => {
                    self.reconcile_delegated_prompt(giver, &prepared());
                    submission
                }
                Err(error) => {
                    let error = crate::terminal::user_facing_dispatch_failure(&error);
                    self.owned.record_error_notice(
                        &dispatch.session_id,
                        Some(&dispatch.provider_run_id),
                        self.owned
                            .attachment_store
                            .list_session_attachment_ids(&dispatch.session_id),
                        format!("An instruction for this agent was not delivered: {error}"),
                    );
                    return;
                }
            };
            if let (crate::session::PromptSubmissionOutcome::Started { prompt }, Some(started)) =
                (&submission.outcome, submission.dispatch.as_ref())
            {
                self.start_active_turn_with_trace_id(
                    &started.session_id,
                    &started.agent_id,
                    prompt.id(),
                    &started.provider_run_id,
                    "refused-steer",
                );
            }
            if let Some(dispatch) = submission.dispatch.take() {
                kernel.spawn_prompt_dispatch(dispatch, self.provider_runtime_lanes.clone());
            }
            if let Some(dispatch) = submission.remote_dispatch.take() {
                kernel.spawn_remote_prompt_dispatch(dispatch);
            }
        })
    }

    pub fn spawn_prompt_dispatch_after_retiring(
        &self,
        dispatch: crate::app::KernelPromptDispatch,
        retired_provider_run_ids: Vec<String>,
        provider_runtime_lanes: ProviderRunOperationLanes,
    ) {
        let state = self.clone();
        tokio::spawn(async move {
            let _permit = provider_runtime_lanes
                .acquire(&dispatch.provider_run_id)
                .await;
            for retired_provider_run_id in retired_provider_run_ids {
                if let Err(error) = state
                    .retire_provider_run_process(&retired_provider_run_id)
                    .await
                {
                    crate::logging::warn_with_fields(
                        "daemon.provider",
                        "failed to retire provider process before prompt redispatch",
                        serde_json::json!({
                            "provider_run_id": retired_provider_run_id,
                            "prompt_id": dispatch.prompt_id,
                            "error": error.to_string(),
                        }),
                    );
                    let _ = state.fail_prompt_dispatch(dispatch, error).await;
                    return;
                }
            }
            if let Err(error) = state.enqueue_prompt_dispatch(&dispatch).await {
                let _ = state.fail_prompt_dispatch(dispatch, error).await;
            }
        });
    }

    // MP-08/MP-10/MP-11: the waiter holds the provider operation lane until this
    // exact cancelled invocation has settled, including settlement by another pump.
}

pub fn join_hidden_context(first: &str, second: &str) -> String {
    match (first.trim(), second.trim()) {
        ("", "") => String::new(),
        (first, "") => first.to_string(),
        ("", second) => second.to_string(),
        (first, second) => format!("{first}\n\n{second}"),
    }
}

use super::restart_recovery_runtime::is_internal_recovery_prompt_attachment;
