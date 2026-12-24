//! Local provider prompt dispatch and abort execution.
//!
//! This module owns writing admitted prompts or cancellation signals to local provider runtimes,
//! including structured prompt I/O and provider-runtime lane spawning.

use super::structured_prompt_dispatch::SteerReceipt;
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PromptDispatchAcceptance {
    Submitted,
    Dropped,
}

/// The person sees this sentence on the blocked task; the run and prompt ids stay in the log.
/// `screen_line` is the first line of a Claude screen nothing in Chariox answers.
fn prompt_ack_timeout_error(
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
const CLAUDE_HEADLESS_PROMPT_ACK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

#[cfg(test)]
static TEST_PROMPT_TIMER_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `production` unless a test shortened every start and acknowledgement timer.
fn prompt_timer(production: std::time::Duration) -> std::time::Duration {
    #[cfg(test)]
    if let ms @ 1.. = TEST_PROMPT_TIMER_MS.load(std::sync::atomic::Ordering::Relaxed) {
        return std::time::Duration::from_millis(ms);
    }
    production
}

const CLAUDE_HEADLESS_PROMPT_ACK_OPERATION: &str = "acknowledge Claude headless prompt";

struct DetachedWorkflowProviderLaunchClaim {
    provider_run_id: String,
    claims: Arc<std::sync::Mutex<BTreeSet<String>>>,
}

impl Drop for DetachedWorkflowProviderLaunchClaim {
    fn drop(&mut self) {
        self.claims
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.provider_run_id);
    }
}

fn claude_native_dispatch_terminal_failure(
    provider_run: &crate::provider::RuntimeProviderRun,
) -> Option<String> {
    crate::app::claude_native_recent_terminal_failure(provider_run)
}

fn claude_headless_dispatch_failure_requires_provider_retirement(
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

fn claude_headless_dispatch_failure_invalidates_resume(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport {
            operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
            ..
        }
    )
}

fn current_starting_workflow_provider_run(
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

async fn wait_until_starting_workflow_provider_run_retired(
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
fn prompt_dispatch_guard_diagnostics(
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
    pub(super) fn text_for_provider(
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

    pub(super) fn prompt_dispatch_matches_active_prompt(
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

    pub(super) fn ensure_prompt_dispatch_matches_active_prompt(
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
    pub(super) async fn enqueue_prompt_dispatch(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
    ) -> Result<(), DaemonError> {
        self.enqueue_prompt_dispatch_with_acceptance(dispatch)
            .await
            .map(|_| ())
    }

    pub(super) fn enqueue_prompt_dispatch_with_acceptance<'a>(
        &'a self,
        dispatch: &'a crate::app::KernelPromptDispatch,
    ) -> impl std::future::Future<Output = Result<bool, DaemonError>> + 'a {
        self.enqueue_prompt_dispatch_with_receipt(dispatch, SteerReceipt::Awaited)
    }

    pub(super) async fn enqueue_prompt_dispatch_with_receipt(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
        receipt_policy: SteerReceipt,
    ) -> Result<bool, DaemonError> {
        {
            let owned = &self.owned;
            if !owned.ensure_prompt_dispatch_matches_active_prompt(dispatch)? {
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
    async fn dispatch_off_finished_turn_substitute(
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
    async fn dispatch_off_refused_run(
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
                    && prompt.durable_delivery_phase()
                        != Some(crate::session::DurablePromptDeliveryPhase::Delivered)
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
    pub(super) async fn dispatch_off_stale_run(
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
                && prompt.durable_delivery_phase()
                    != Some(crate::session::DurablePromptDeliveryPhase::Delivered)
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
    pub(super) async fn dispatch_off_ended_run(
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
                let phase = if continuation {
                    prompt.durable_recovery_phase()
                } else {
                    prompt.durable_delivery_phase()
                };
                prompt.id() == dispatch.prompt_id
                    && prompt.status() != crate::session::PromptStatus::Cancelling
                    && phase != Some(crate::session::DurablePromptDeliveryPhase::Delivered)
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

    async fn redispatch_on_fresh_run(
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

    pub(super) async fn enqueue_prompt_dispatch_after_liveness(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
        owned: &KernelRuntimeOwnedState,
    ) -> Result<(), DaemonError> {
        self.enqueue_prompt_dispatch_after_liveness_with_acceptance(dispatch, owned)
            .await
            .map(|_| ())
    }

    pub(super) fn enqueue_prompt_dispatch_after_liveness_with_acceptance<'a>(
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

    async fn enqueue_prompt_dispatch_after_liveness_with_receipt(
        &self,
        dispatch: &crate::app::KernelPromptDispatch,
        owned: &KernelRuntimeOwnedState,
        receipt_policy: SteerReceipt,
    ) -> Result<PromptDispatchAcceptance, DaemonError> {
        let mut dispatch = std::borrow::Cow::Borrowed(dispatch);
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
            let acceptance = self
                .send_prompt_dispatch_after_liveness(&dispatch, owned, receipt_policy)
                .await?;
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
    async fn end_withdrawn_prompt(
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

    async fn send_prompt_dispatch_after_liveness(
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
        if !dispatch.steering {
            let provider_run = owned
                .ensure_provider_run_in_session(&dispatch.session_id, &dispatch.provider_run_id)?;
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
        let provider_run = owned
            .ensure_provider_run_in_session(&dispatch.session_id, &dispatch.provider_run_id)?;
        if provider_run.state() != crate::provider::ProviderRunState::Running {
            return Err(DaemonError::InvalidProviderRunState {
                provider_run_id: dispatch.provider_run_id.clone(),
                state: provider_run.state(),
                operation: "submit prompt",
            });
        }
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
        let mut hidden_system_context = owned.context_with_agent_release_note(
            &dispatch.agent_id,
            &dispatch.prompt_id,
            dispatch.prompt_origin,
            dispatch.steering,
            owned.delivered_hidden_context(&dispatch.agent_id, &dispatch.hidden_system_context)?,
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

    pub(crate) async fn fail_prompt_dispatch(
        &self,
        dispatch: crate::app::KernelPromptDispatch,
        error: DaemonError,
    ) -> Result<(), DaemonError> {
        self.fail_prompt_dispatch_with(dispatch, error, None).await
    }

    /// A queued turn that could not be prepared when it started (its selected skill was
    /// turned off, removed or changed after it was queued) fails with that reason.
    pub(super) async fn fail_unprepared_prompt(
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

    async fn fail_prompt_dispatch_with(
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
            let failure = if failed_prompt_matches {
                owned
                    .record_dispatch_failure_output(
                        &dispatch.session_id,
                        &dispatch.provider_run_id,
                        &dispatch.agent_id,
                        &adapter_key,
                        &error,
                    )
                    .or(unprepared)
            } else {
                None
            };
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
            let recipients = owned
                .attachment_store
                .list_session_attachment_ids(&dispatch.session_id);
            owned.record_notice(
                &dispatch.session_id,
                Some(&dispatch.provider_run_id),
                recipients,
                format!("Prompt dispatch failed after acknowledgement: {error}"),
            );
            if released_claim {
                self.spawn_workflow_prompt_dispatches(owned.workflow_retry_blocked_claims());
            }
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

    pub(super) fn spawn_workflow_prompt_dispatches(&self, dispatches: WorkflowPromptDispatches) {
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
                let mut reported_cleanup_failure = false;
                loop {
                    match state.finish_owned_prompt_abort(&dispatch, false).await {
                        Ok(()) => break,
                        Err(error) => {
                            if !reported_cleanup_failure {
                                state.record_prompt_abort_failure(&dispatch, &error);
                                reported_cleanup_failure = true;
                            }
                            // The acknowledgement does not release a still-owned
                            // process or a received batch awaiting publication.
                            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                        }
                    }
                }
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
                    state.owned.record_notice(
                        &session_id,
                        None,
                        state
                            .owned
                            .attachment_store
                            .list_session_attachment_ids(&session_id),
                        format!("Queued Meta task `{}` failed to start: {error}", task.id()),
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

    async fn start_queued_metaagent_task(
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
            self.owned.record_notice(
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

    fn spawn_detached_workflow_provider_launch(&self, provider_run_id: String) {
        self.spawn_detached_workflow_provider_launch_after_retiring(provider_run_id, Vec::new());
    }

    fn spawn_retired_workflow_provider_cleanup(&self, retired_provider_run_ids: Vec<String>) {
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
    pub(super) async fn retire_provider_run_process(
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
    pub(super) async fn finish_provider_process_retirement(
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
    pub(crate) async fn retry_process_retirement<R: Send + 'static>(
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

    fn spawn_detached_workflow_provider_launch_after_retiring(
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

    pub(super) async fn enqueue_prompt_abort(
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

    pub(super) async fn structured_prompt_io_in_flight(&self, provider_run_id: &str) -> bool {
        {
            let owned = &self.owned;
            owned
                .provider_store
                .structured_prompt_io_in_flight(provider_run_id)
        }
    }

    /// Reaps finished structured prompt jobs through the shared follow-up dispatcher.
    pub(crate) fn reap_structured_prompt_jobs_and_dispatch(&self) {
        self.spawn_workflow_prompt_dispatches(self.owned.reap_structured_prompt_jobs());
    }

    pub(crate) fn spawn_prompt_dispatch(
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
    fn submit_refused_steer(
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
                    self.owned.record_notice(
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

    fn spawn_prompt_dispatch_after_retiring(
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

pub(super) fn join_hidden_context(first: &str, second: &str) -> String {
    match (first.trim(), second.trim()) {
        ("", "") => String::new(),
        (first, "") => first.to_string(),
        ("", second) => second.to_string(),
        (first, second) => format!("{first}\n\n{second}"),
    }
}

use super::restart_recovery_runtime::is_internal_recovery_prompt_attachment;

#[cfg(test)]
pub(in crate::runtime::state) mod tests {
    mod brief_dispatch_review;
    #[cfg(unix)]
    mod ended_turn_steer;
    mod inbox_recovery;
    mod native_cancellation;
    mod native_origin_handoff_review;
    mod unknown_start_screen;
    #[cfg(target_os = "linux")]
    mod workflow_retirement;

    use super::*;
    use crate::agent::CreateAgentRequest;
    use crate::app::KernelSessionService;
    use crate::attachment::{AttachRequest, ClientCapabilityLevel};
    use crate::config::DaemonConfig;
    use crate::provider::LaunchProviderRequest;
    use crate::session::{
        CreateSessionRequest, PromptQueueItem, PromptStatus, PromptSubmissionOutcome,
    };
    use std::sync::Arc;
    use tokio::sync::Mutex;

    fn claude_native_run_with_context(
        context_file: &std::path::Path,
    ) -> crate::provider::RuntimeProviderRun {
        let request = LaunchProviderRequest::new(
            "session-claude-native",
            "claude",
            "claude",
            "default",
            "haiku",
        );
        crate::provider::RuntimeProviderRun::new(
            "provider-run-claude-native",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "claude-native-test".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::from([(
                    "CHARIOX_CLAUDE_NATIVE_CONTEXT".to_string(),
                    context_file.display().to_string(),
                )]),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        )
    }

    #[test]
    fn claude_native_dispatch_prefers_classified_terminal_failure() {
        let fixture_root = std::env::temp_dir().join(format!(
            "chariox-claude-native-dispatch-failure-{}",
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&fixture_root).expect("fixture root should create");
        std::fs::write(
            fixture_root.join("permission-recent.txt"),
            "--dangerously-skip-permissions cannot be used with root/sudo privileges for security reasons",
        )
        .expect("terminal failure fixture should write");
        let run = claude_native_run_with_context(&fixture_root.join("context.json"));

        let failure = claude_native_dispatch_terminal_failure(&run)
            .expect("terminal failure should be classified");

        assert_eq!(failure, "Claude cannot run in automatic approval mode as the root user. Run Chariox as a normal user, or update Chariox.");
        let _ = std::fs::remove_dir_all(fixture_root);
    }

    #[test]
    fn claude_native_dispatch_ignores_interactive_permission_request() {
        let fixture_root = std::env::temp_dir().join(format!(
            "chariox-claude-native-dispatch-permission-{}",
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&fixture_root).expect("fixture root should create");
        std::fs::write(
            fixture_root.join("permission-recent.txt"),
            "Claude wants permission to use Bash",
        )
        .expect("permission fixture should write");
        let run = claude_native_run_with_context(&fixture_root.join("context.json"));

        assert_eq!(claude_native_dispatch_terminal_failure(&run), None);
        let _ = std::fs::remove_dir_all(fixture_root);
    }

    #[test]
    fn claude_native_dispatch_detects_compact_model_credit_dialog() {
        let fixture_root = std::env::temp_dir().join(format!(
            "chariox-claude-native-dispatch-credit-{}",
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&fixture_root).expect("fixture root should create");
        std::fs::write(
            fixture_root.join("permission-recent.txt"),
            "Fable5nowusesusagecredits Youdon'thaveusagecreditsyet",
        )
        .expect("credit dialog fixture should write");
        let run = claude_native_run_with_context(&fixture_root.join("context.json"));

        let failure = claude_native_dispatch_terminal_failure(&run)
            .expect("compact model credit dialog should be classified");

        assert!(failure.contains("resource limit"), "{failure}");
        let _ = std::fs::remove_dir_all(fixture_root);
    }

    #[test]
    fn claude_headless_dispatch_allows_slow_cold_start_acknowledgement() {
        assert!(CLAUDE_HEADLESS_PROMPT_ACK_TIMEOUT >= std::time::Duration::from_secs(30));
    }

    #[test]
    fn an_unacknowledged_prompt_reads_plainly_for_the_person() {
        let dispatch = crate::app::KernelPromptDispatch {
            session_id: "session-private".into(),
            provider_run_id: "provider-run-private".into(),
            agent_id: "agent-private".into(),
            prompt_id: "prompt-private".into(),
            target_active_prompt_id: None,
            source_attachment_id: "attachment-private".into(),
            prompt: "hello".into(),
            hidden_system_context: String::new(),
            attachments: Vec::new(),
            prompt_origin: crate::session::PromptOrigin::default(),
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            steering: false,
        };
        let shown = crate::terminal::user_facing_dispatch_failure(&prompt_ack_timeout_error(
            &dispatch, false, None,
        ));
        for internal in [
            "provider-run-private",
            "prompt-private",
            "PTY",
            "provider `",
        ] {
            assert!(!shown.contains(internal), "{internal} in {shown:?}");
        }
    }

    pub(in crate::runtime::state) async fn owned_runtime_state(
        app: &Arc<Mutex<DaemonApp>>,
    ) -> KernelRuntimeState {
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
            let app_locked = app.lock().await;
            (
                app_locked.config_projection_store(),
                app_locked.session_state_store(),
                app_locked.agents().clone(),
                app_locked.attachments().clone(),
                app_locked.providers().clone(),
                app_locked.provider_process_tracking_store(),
                app_locked.slices(),
                app_locked.session_state_projection_store(),
                app_locked.provider_run_projection_store(),
                app_locked.operational_history_store(),
                app_locked.durable_state_store(),
                app_locked.prompt_state_owner(),
                app_locked.active_turn_store(),
                app_locked.prompt_activity_store(),
                app_locked.prompt_workspace_claim_store(),
                app_locked.structured_output_record_store(),
                app_locked.terminal_stream_store(),
                app_locked.workflow_design_event_store(),
                app_locked.metaagent_event_store(),
                app_locked.workspace_coordinator(),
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

    #[tokio::test]
    async fn concurrent_workflow_provider_admission_creates_one_starting_run() {
        const INVOCATION_COUNT: usize = 32;

        let worktree =
            crate::test_support::TestWorktree::new("local-prompt-concurrent-workflow-provider");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let workflow_agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("concurrent-workflow-provider"),
            )
            .expect("workflow agent should create");
        let session_id = session.id().to_string();
        let agent_id = workflow_agent.id().to_string();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let barrier = Arc::new(std::sync::Barrier::new(INVOCATION_COUNT));
        let mut handles = Vec::with_capacity(INVOCATION_COUNT);

        for index in 0..INVOCATION_COUNT {
            let owned = runtime.owned.clone();
            let barrier = Arc::clone(&barrier);
            let session_id = session_id.clone();
            let agent_id = agent_id.clone();
            handles.push(
                std::thread::Builder::new()
                    .name(format!("workflow-provider-admission-{index}"))
                    .spawn(move || {
                        barrier.wait();
                        owned
                            .workflow_ensure_provider_run(&session_id, &agent_id, false, None)
                            .map(|(provider_run_id, _)| provider_run_id)
                    })
                    .expect("workflow provider admission thread should spawn"),
            );
        }

        let run_ids = handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|payload| std::panic::resume_unwind(payload))
                    .expect("concurrent workflow provider admission should succeed")
            })
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(run_ids.len(), 1, "one workflow agent must own one run");
        let run_id = run_ids.iter().next().expect("run id should resolve");
        let run = runtime
            .owned
            .provider_store
            .get_run(run_id)
            .expect("admitted workflow provider should resolve");
        assert_eq!(run.state(), crate::provider::ProviderRunState::Starting);
        assert!(run.workflow_tools_enabled());
        assert_eq!(
            runtime
                .owned
                .provider_store
                .list_runs()
                .into_iter()
                .filter(|candidate| {
                    candidate.session_id() == session_id
                        && candidate.agent_instance_id() == Some(agent_id.as_str())
                        && candidate.state() != crate::provider::ProviderRunState::Ended
                })
                .count(),
            1
        );

        runtime.spawn_detached_workflow_provider_launch(run_id.clone());
        runtime.spawn_detached_workflow_provider_launch(run_id.clone());
        assert_eq!(
            runtime
                .detached_workflow_provider_launches
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .cloned()
                .collect::<Vec<_>>(),
            vec![run_id.clone()],
            "duplicate detached launch must not acquire a second lifecycle claim"
        );
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if runtime
                    .owned
                    .provider_store
                    .get_run(run_id)
                    .is_ok_and(|run| run.state() == crate::provider::ProviderRunState::Running)
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the single detached provider launch should finish");
        assert!(runtime
            .detached_workflow_provider_launches
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty());
        let tracking = runtime.owned.provider_process_tracking.snapshot();
        assert_eq!(tracking.run_processes.len(), 1);
        assert_eq!(tracking.processes.len(), 1);

        runtime
            .finish_provider_process_retirement(run_id)
            .await
            .expect("managed provider process should clean up");
    }

    #[tokio::test]
    async fn workflow_launch_retains_vaulted_environment_until_detached_spawn() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        #[cfg(unix)]
        let _claude = crate::test_support::TestClaudeExecutable::new();
        let root = std::env::temp_dir().join(format!(
            "chariox-workflow-provider-credentials-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("test root should exist");
        std::env::set_var("CHARIOX_HOME", &root);
        // This credential-delivery regression uses the mocked PTY spawn path.
        std::env::set_var("CHARIOX_CLAUDE_BIN", std::env::current_exe().unwrap());
        std::env::set_var("CHARIOX_TEST_CLAUDE_SETUP_TOKEN", "workflow-setup-token");

        let mut app = DaemonApp::bootstrap(
            DaemonConfig::for_tests().with_session_history_root(root.join("session-history")),
        )
        .expect("daemon should boot");
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                root.to_string_lossy(),
                root.to_string_lossy(),
            ))
            .expect("session should create");
        let profile = app
            .provider_account_profile_registry()
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                "Workflow Claude",
            )
            .expect("managed Claude profile should create");
        let credential_id = crate::provider::provider_account_credential_id(
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile.profile_id,
        );
        crate::credential::CharioxCredentialRegistry::user()
            .expect("credential registry should resolve")
            .upsert(crate::config::UserCredentialConfig {
                id: credential_id,
                description: None,
                source: crate::config::UserCredentialSourceConfig::Env {
                    name: "CHARIOX_TEST_CLAUDE_SETUP_TOKEN".to_string(),
                },
                allowed_hosts: Vec::new(),
                allowed_uses: vec![crate::config::UserCredentialUse::Provider],
                injection: crate::config::UserCredentialInjectionConfig::Provider,
                metadata: None,
            })
            .expect("provider credential should register");
        let workflow_agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "claude")
                    .with_model("claude-sonnet")
                    .with_account_profile(profile.profile_id),
            )
            .expect("workflow agent should create");

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let (provider_run_id, retired_provider_run_id) = runtime
            .owned
            .workflow_ensure_provider_run(session.id(), workflow_agent.id(), false, None)
            .expect("workflow provider should start");
        assert!(retired_provider_run_id.is_none());
        let credential_probe = crate::provider::ProviderCredentialDeliveryProbe::install(
            &provider_run_id,
            &[("CLAUDE_CODE_OAUTH_TOKEN", "workflow-setup-token")],
        );
        let mut dispatches = WorkflowPromptDispatches::default();
        dispatches
            .starting_provider_runs
            .push(provider_run_id.clone());
        runtime.spawn_workflow_prompt_dispatches(dispatches);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                if runtime
                    .owned
                    .provider_store
                    .get_run(&provider_run_id)
                    .is_ok_and(|run| run.state() == crate::provider::ProviderRunState::Running)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("detached workflow launch should finish");
        assert!(credential_probe.observed_exactly("pty_spawn"));
        assert!(credential_probe.observed_exactly("runtime_binding"));
        assert!(runtime
            .owned
            .take_pending_provider_launch_credentials(&provider_run_id)
            .is_empty());

        std::env::remove_var("CHARIOX_TEST_CLAUDE_SETUP_TOKEN");
        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        std::env::remove_var("CHARIOX_HOME");
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn retired_workflow_run_does_not_spawn_after_vault_unlock() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        #[cfg(unix)]
        let _claude = crate::test_support::TestClaudeExecutable::new();
        let root = std::env::temp_dir().join(format!(
            "chariox-retired-workflow-vault-unlock-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("test root should exist");
        std::env::set_var("CHARIOX_HOME", &root);
        // This credential-delivery regression uses the mocked PTY spawn path.
        std::env::set_var("CHARIOX_CLAUDE_BIN", std::env::current_exe().unwrap());
        let vault_path = root.join("kernel/credentials.vault");
        let mut config =
            DaemonConfig::for_tests().with_session_history_root(root.join("session-history"));
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path = vault_path.display().to_string();
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        config.user_config.history.operational.path =
            Some(root.join("kernel/operational.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(root.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(root.join("artifacts.db").display().to_string());

        let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                root.to_string_lossy(),
                root.to_string_lossy(),
            ))
            .expect("session should create");
        let profile = app
            .provider_account_profile_registry()
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                "Retired workflow Claude",
            )
            .expect("managed Claude profile should create");
        let workflow_agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "claude")
                    .with_model("claude-sonnet")
                    .with_account_profile(profile.profile_id.clone()),
            )
            .expect("workflow Claude agent should create");
        // The default Argon2id cost takes seconds in a debug build on a small CI
        // runner, and the unlock after the interaction runs it inside the launch.
        crate::secret::create_chariox_encrypted_vault_for_test(
            &vault_path,
            "correct horse battery staple",
        )
        .expect("vault should create");
        crate::secret::unlock_chariox_encrypted_vault(
            &vault_path,
            "correct horse battery staple",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .expect("vault should unlock");
        crate::provider::store_provider_account_credential(
            &config,
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile.profile_id,
            "setup-token-secret",
            false,
        )
        .expect("provider credential should store");
        crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("vault should lock");
        crate::secret::clear_vault_secret_process_cache().expect("secret cache should clear");

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let (provider_run_id, retired_provider_run_id) = runtime
            .owned
            .workflow_ensure_provider_run(session.id(), workflow_agent.id(), false, None)
            .expect("workflow provider should be admitted while vault is locked");
        assert!(retired_provider_run_id.is_none());
        let credential_probe = crate::provider::ProviderCredentialDeliveryProbe::install(
            &provider_run_id,
            &[("CLAUDE_CODE_OAUTH_TOKEN", "setup-token-secret")],
        );
        let mut dispatches = WorkflowPromptDispatches::default();
        dispatches
            .starting_provider_runs
            .push(provider_run_id.clone());
        runtime.spawn_workflow_prompt_dispatches(dispatches);

        let passphrase_interaction =
            tokio::time::timeout(std::time::Duration::from_secs(60), async {
                loop {
                    if let Some(interaction) = runtime
                        .owned
                        .session_store
                        .get_session(session.id())
                        .expect("session should remain available")
                        .active_interaction_for_agent(workflow_agent.id())
                    {
                        break interaction.clone();
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("workflow vault unlock interaction should appear");
        let ended = runtime
            .owned
            .provider_store
            .terminate_run_provider_only(session.id(), &provider_run_id)
            .expect("pending workflow run should retire");
        runtime
            .owned
            .provider_run_projection
            .update(ended.into_run());
        runtime
            .resolve_terminal_runtime_interaction(
                session.id(),
                passphrase_interaction.id(),
                "unlock_kernel",
                Some("correct horse battery staple"),
                Some(crate::session::DEFAULT_LOCAL_USER_ID),
            )
            .await
            .expect("vault passphrase interaction should resolve");
        tokio::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                if !runtime
                    .detached_workflow_provider_launches
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains(&provider_run_id)
                {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("retired workflow launch should settle after vault unlock");

        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(&provider_run_id)
                .expect("retired run should remain represented")
                .state(),
            crate::provider::ProviderRunState::Ended
        );
        assert!(!credential_probe.observed_exactly("pty_spawn"));
        assert!(!credential_probe.observed_exactly("runtime_binding"));
        assert!(!runtime
            .owned
            .provider_process_tracking
            .snapshot()
            .run_processes
            .contains_key(&provider_run_id));

        let _ = crate::secret::lock_chariox_encrypted_vault(&vault_path);
        let _ = crate::secret::clear_vault_secret_process_cache();
        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        std::env::remove_var("CHARIOX_HOME");
        let _ = std::fs::remove_dir_all(root);
    }

    // After a kernel restart a Claude agent has no provider run. The owner's first prompt
    // then launches one with the Vaulted token: the kernel must ask for the Vault unlock
    // and start the run, not refuse the prompt with `credential_vault_locked`.
    #[tokio::test]
    async fn first_prompt_after_restart_asks_for_the_vault_unlock_and_starts() {
        crate::test_support::isolated_env_test!();
        let _env = crate::env_lock::lock();
        #[cfg(unix)]
        let _claude = crate::test_support::TestClaudeExecutable::new();
        let root = std::env::temp_dir().join(format!(
            "chariox-first-prompt-vault-unlock-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("test root should exist");
        std::env::set_var("CHARIOX_HOME", &root);
        std::env::set_var("CHARIOX_CLAUDE_BIN", std::env::current_exe().unwrap());
        let vault_path = root.join("kernel/credentials.vault");
        let mut config =
            DaemonConfig::for_tests().with_session_history_root(root.join("session-history"));
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path = vault_path.display().to_string();
        config.user_config.state.path = Some(root.join("kernel/state.db").display().to_string());
        config.user_config.history.operational.path =
            Some(root.join("kernel/operational.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(root.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(root.join("artifacts.db").display().to_string());

        let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                root.to_string_lossy(),
                root.to_string_lossy(),
            ))
            .expect("session should create");
        let profile = app
            .provider_account_profile_registry()
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                "First prompt Claude",
            )
            .expect("managed Claude profile should create");
        let agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "claude")
                    .with_model("claude-sonnet")
                    .with_account_profile(profile.profile_id.clone()),
            )
            .expect("Claude agent should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "first-prompt-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("test client should attach");
        // The default Argon2id cost takes seconds in a debug build on a small CI
        // runner, and the unlock after the interaction runs it inside the launch.
        crate::secret::create_chariox_encrypted_vault_for_test(
            &vault_path,
            "correct horse battery staple",
        )
        .expect("vault should create");
        crate::secret::unlock_chariox_encrypted_vault(
            &vault_path,
            "correct horse battery staple",
            crate::secret::VaultUnlockLease::KernelShutdown,
        )
        .expect("vault should unlock");
        crate::provider::store_provider_account_credential(
            &config,
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile.profile_id,
            "setup-token-secret",
            false,
        )
        .expect("provider credential should store");
        crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("vault should lock");
        crate::secret::clear_vault_secret_process_cache().expect("secret cache should clear");

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let prompt = crate::session::PromptQueueItem::new(
            runtime.owned.session_store.reserve_prompt_id(),
            attachment.id(),
            agent.id(),
            "hello after the restart",
            crate::session::PromptStatus::Queued,
        );
        // The submit never waits for the person: the prompt waits in the queue on the card.
        let submission = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            runtime.submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: session.id().to_string(),
                prompt,
                force_queue: false,
                refresh_projection: true,
            }),
        )
        .await
        .expect("a submit never waits for the Vault unlock")
        .expect("the first prompt is accepted while the Vault is locked");
        assert!(matches!(
            submission.outcome,
            crate::session::PromptSubmissionOutcome::Queued { .. }
        ));
        let card = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Some(interaction) = runtime
                    .owned
                    .session_store
                    .get_session(session.id())
                    .expect("session should remain available")
                    .active_interaction_for_agent(agent.id())
                {
                    break interaction.id().to_string();
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the locked Vault must raise the unlock popup for the first prompt");
        runtime
            .resolve_terminal_runtime_interaction(
                session.id(),
                &card,
                "unlock_kernel",
                Some("correct horse battery staple"),
                Some(crate::session::DEFAULT_LOCAL_USER_ID),
            )
            .await
            .expect("vault passphrase interaction should resolve");
        // The unlock closes the card and opens the Vault for the queue, which then launches the
        // provider with the Vaulted token (the start itself is proven by the live drill).
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            while !runtime
                .owned
                .session_store
                .get_session(session.id())
                .unwrap()
                .active_interactions()
                .is_empty()
            {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the unlock closes the card");
        assert!(
            crate::secret::chariox_encrypted_vault_status(&vault_path)
                .unwrap()
                .unlocked
        );

        let _ = crate::secret::lock_chariox_encrypted_vault(&vault_path);
        let _ = crate::secret::clear_vault_secret_process_cache();
        std::env::remove_var("CHARIOX_CLAUDE_BIN");
        std::env::remove_var("CHARIOX_HOME");
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn workflow_prompt_stays_bound_to_the_replacement_provider_run() {
        let worktree = crate::test_support::TestWorktree::new("local-prompt-provider-binding");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let workflow_agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("workflow-provider-binding"),
            )
            .expect("workflow agent should create");
        let other_agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("other-provider-binding"),
            )
            .expect("other agent should create");

        let old_running_run = app
            .providers()
            .launch_run_detached(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(workflow_agent.id()),
            )
            .expect("old target run should launch");
        app.update_provider_run_projection(old_running_run.clone());
        let other_running_run = app
            .providers()
            .launch_run_detached(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(other_agent.id()),
            )
            .expect("other agent run should own the session pointer");
        app.sessions_mut()
            .set_active_provider_run(session.id(), Some(other_running_run.id().to_string()))
            .expect("other agent run should become the session pointer");
        app.update_provider_run_projection(other_running_run);

        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("provider-binding".to_string()))
            .expect("workflow should create");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), workflow_agent.id())
            .expect("workflow node should create");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("workflow endpoint should create");
        let workflow_run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("review exact head".to_string()),
            )
            .expect("workflow run should create");
        let node_run_id = workflow_run.node_runs()[0].id().to_string();
        app.sessions_mut()
            .prepare_workflow_turn(
                session.id(),
                workflow_run.id(),
                &node_run_id,
                format!("workflow-ack:{node_run_id}"),
                "review exact head".to_string(),
                None,
                None,
            )
            .expect("workflow turn should prepare");

        let session_id = session.id().to_string();
        let agent_id = workflow_agent.id().to_string();
        let run_id = workflow_run.id().to_string();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let dispatches = runtime
            .owned
            .workflow_submit_prepared_prompt(
                crate::app::KernelPreparedPromptSubmission {
                    session_id: session_id.clone(),
                    prompt: PromptQueueItem::new(
                        "pending-workflow-provider-binding",
                        crate::scheduler::runtime::workflow_prompt_source_attachment_id(&run_id),
                        &agent_id,
                        "review exact head",
                        PromptStatus::Queued,
                    )
                    .with_workflow_context(&run_id, &node_run_id),
                    force_queue: false,
                    refresh_projection: true,
                },
                &run_id,
                &node_run_id,
            )
            .expect("workflow prompt should bind to its replacement run");

        assert!(dispatches.local.is_empty());
        assert_eq!(dispatches.starting_provider_runs.len(), 1);
        assert_ne!(dispatches.starting_provider_runs[0], old_running_run.id());
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(old_running_run.id())
                .expect("old target run should remain represented")
                .state(),
            crate::provider::ProviderRunState::Ended
        );
        let replacement = runtime
            .owned
            .provider_store
            .get_run(&dispatches.starting_provider_runs[0])
            .expect("replacement run should resolve");
        assert_eq!(replacement.agent_instance_id(), Some(agent_id.as_str()));
        assert_eq!(
            replacement.state(),
            crate::provider::ProviderRunState::Starting
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should resolve");
        let (active, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &agent_id);
        assert!(active.is_none());
        assert_eq!(queued.len(), 1);
        assert_eq!(queued[0].workflow_run_id(), Some(run_id.as_str()));
    }

    #[tokio::test]
    async fn failed_launch_settles_all_queued_workflow_nodes_and_advances_once() {
        let worktree =
            crate::test_support::TestWorktree::new("local-prompt-workflow-launch-failure");
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, _default_agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let source = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-workflow-launch-failure",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("source attachment should attach");
        let workflow_agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("workflow-launch-failure"),
            )
            .expect("workflow agent should create");
        let followup_agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("workflow-launch-followup"),
            )
            .expect("followup agent should create");
        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("launch-failure".to_string()))
            .expect("workflow should create");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), workflow_agent.id())
            .expect("workflow node should create");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("workflow endpoint should create");
        let first_workflow_run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("run first queued workflow node".to_string()),
            )
            .expect("first workflow run should create");
        let first_workflow_node_run_id = first_workflow_run.node_runs()[0].id().to_string();
        app.sessions_mut()
            .prepare_workflow_turn(
                session.id(),
                first_workflow_run.id(),
                &first_workflow_node_run_id,
                format!("workflow-ack:{first_workflow_node_run_id}"),
                "run first queued workflow node".to_string(),
                None,
                None,
            )
            .expect("first workflow turn should prepare");
        let second_workflow_run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("run second queued workflow node".to_string()),
            )
            .expect("second workflow run should create");
        let second_workflow_node_run_id = second_workflow_run.node_runs()[0].id().to_string();
        app.sessions_mut()
            .prepare_workflow_turn(
                session.id(),
                second_workflow_run.id(),
                &second_workflow_node_run_id,
                format!("workflow-ack:{second_workflow_node_run_id}"),
                "run second queued workflow node".to_string(),
                None,
                None,
            )
            .expect("second workflow turn should prepare");

        let followup_workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("launch-followup".to_string()))
            .expect("followup workflow should create");
        let followup_node = app
            .sessions_mut()
            .add_workflow_node(session.id(), followup_workflow.id(), followup_agent.id())
            .expect("followup node should create");
        let followup_endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                followup_workflow.id(),
                followup_node.id(),
                Some("entry".to_string()),
            )
            .expect("followup endpoint should create");
        let first_queued_followup = app
            .sessions_mut()
            .enqueue_workflow_prompt(
                session.id(),
                followup_workflow.id(),
                followup_endpoint.id(),
                Some("queued followup one".to_string()),
                None,
                crate::session::WorkflowQueuedPromptSource::Manual,
                None,
            )
            .expect("first followup should queue");
        let second_queued_followup = app
            .sessions_mut()
            .enqueue_workflow_prompt(
                session.id(),
                followup_workflow.id(),
                followup_endpoint.id(),
                Some("queued followup two".to_string()),
                None,
                crate::session::WorkflowQueuedPromptSource::Manual,
                None,
            )
            .expect("second followup should queue");

        let followup_provider_run = app
            .providers()
            .launch_run_detached(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(followup_agent.id()),
            )
            .expect("followup provider should be available without a background launch");
        app.update_provider_run_projection(followup_provider_run);
        let followup_active_prompt_id = app.sessions_mut().reserve_prompt_id();
        let PromptSubmissionOutcome::Started {
            prompt: followup_active_prompt,
        } = app
            .prompt_owner_submit_prepared_prompt(
                session.id(),
                PromptQueueItem::new(
                    followup_active_prompt_id,
                    source.id(),
                    followup_agent.id(),
                    "keep followup agent busy",
                    PromptStatus::Queued,
                ),
                false,
            )
            .expect("followup active prompt should submit")
        else {
            panic!("followup prompt should start");
        };

        let session_id = session.id().to_string();
        let first_workflow_run_id = first_workflow_run.id().to_string();
        let second_workflow_run_id = second_workflow_run.id().to_string();
        let workflow_agent_id = workflow_agent.id().to_string();
        let followup_agent_id = followup_agent.id().to_string();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let first_workflow_prompt = PromptQueueItem::new(
            "pending-workflow-launch-failure-first",
            crate::scheduler::runtime::workflow_prompt_source_attachment_id(&first_workflow_run_id),
            &workflow_agent_id,
            "run first queued workflow node",
            PromptStatus::Queued,
        )
        .with_workflow_context(&first_workflow_run_id, &first_workflow_node_run_id);
        let dispatches = runtime
            .owned
            .workflow_submit_prepared_prompt(
                crate::app::KernelPreparedPromptSubmission {
                    session_id: session_id.clone(),
                    prompt: first_workflow_prompt,
                    force_queue: false,
                    refresh_projection: true,
                },
                &first_workflow_run_id,
                &first_workflow_node_run_id,
            )
            .expect("first workflow prompt should queue while its provider starts");
        assert_eq!(dispatches.starting_provider_runs.len(), 1);
        let provider_run = runtime
            .owned
            .provider_store
            .get_run(&dispatches.starting_provider_runs[0])
            .expect("starting provider run should resolve");
        assert_eq!(
            provider_run.state(),
            crate::provider::ProviderRunState::Starting
        );

        let normal_submission = runtime
            .owned
            .submit_local_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: PromptQueueItem::new(
                    "pending-normal-launch-failure",
                    source.id(),
                    &workflow_agent_id,
                    "preserve normal queued prompt",
                    PromptStatus::Queued,
                ),
                force_queue: true,
                refresh_projection: true,
            })
            .expect("normal prompt should submit locally")
            .expect("normal prompt should use the local provider");
        let PromptSubmissionOutcome::Queued {
            prompt: normal_prompt,
        } = normal_submission.outcome
        else {
            panic!("normal prompt should remain queued while the provider starts");
        };
        let second_workflow_prompt = PromptQueueItem::new(
            "pending-workflow-launch-failure-second",
            crate::scheduler::runtime::workflow_prompt_source_attachment_id(
                &second_workflow_run_id,
            ),
            &workflow_agent_id,
            "run second queued workflow node",
            PromptStatus::Queued,
        )
        .with_workflow_context(&second_workflow_run_id, &second_workflow_node_run_id);
        let second_dispatches = runtime
            .owned
            .workflow_submit_prepared_prompt(
                crate::app::KernelPreparedPromptSubmission {
                    session_id: session_id.clone(),
                    prompt: second_workflow_prompt,
                    force_queue: false,
                    refresh_projection: true,
                },
                &second_workflow_run_id,
                &second_workflow_node_run_id,
            )
            .expect("second workflow prompt should queue while its provider starts");
        assert_eq!(
            second_dispatches.starting_provider_runs,
            vec![provider_run.id().to_string()]
        );

        let queued_before_failure = runtime
            .owned
            .prompt_state_owner
            .state_parts(
                &runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .expect("session should resolve before launch failure"),
                &workflow_agent_id,
            )
            .1;
        assert_eq!(queued_before_failure.len(), 3);
        let mut queued_workflow_run_ids = queued_before_failure
            .iter()
            .filter_map(|prompt| prompt.workflow_run_id())
            .collect::<Vec<_>>();
        queued_workflow_run_ids.sort_unstable();
        let mut expected_workflow_run_ids = vec![
            first_workflow_run_id.as_str(),
            second_workflow_run_id.as_str(),
        ];
        expected_workflow_run_ids.sort_unstable();
        assert_eq!(queued_workflow_run_ids, expected_workflow_run_ids);
        assert_eq!(
            queued_before_failure
                .iter()
                .filter(|prompt| prompt.id() == normal_prompt.id())
                .count(),
            1
        );

        runtime
            .fail_provider_launch(
                &crate::app::StartedProviderLaunch {
                    run: provider_run,
                    previous_active_run_id: None,
                    older_launches: Vec::new(),
                    focus_generation: 0,
                    provider_credential_env: Default::default(),
                },
                &DaemonError::LocalTransport {
                    operation: "initialize workflow provider runtime",
                    message: "provider health check failed".to_string(),
                },
            )
            .await;

        let failed_session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("failed workflow session should resolve");
        for workflow_run_id in [&first_workflow_run_id, &second_workflow_run_id] {
            let failed_run = runtime
                .owned
                .durable_state_store
                .resolve_workflow_run(
                    failed_session.host_daemon_id(),
                    failed_session.id(),
                    workflow_run_id,
                )
                .expect("failed workflow run lookup should succeed")
                .expect("failed workflow run should resolve from durable history");
            assert_eq!(
                failed_run.status(),
                crate::session::WorkflowRunStatus::Failed
            );
            assert_eq!(
                failed_run.node_runs()[0].status(),
                crate::session::WorkflowNodeRunStatus::Failed
            );
            assert!(failed_run.failure_events().iter().any(|event| {
                event.kind() == crate::session::WorkflowFailureKind::ProviderFailure
            }));
        }

        let (active_prompt, queued_after_failure) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&failed_session, &workflow_agent_id);
        assert!(active_prompt.is_none());
        assert_eq!(queued_after_failure.len(), 1);
        assert_eq!(queued_after_failure[0].id(), normal_prompt.id());
        assert!(queued_after_failure[0].workflow_run_id().is_none());

        let advanced_runs = failed_session
            .workflow_runs()
            .iter()
            .filter(|run| run.invocation_prompt() == Some("queued followup one"))
            .collect::<Vec<_>>();
        assert_eq!(
            advanced_runs.len(),
            1,
            "launch failure should advance exactly one queued workflow invocation"
        );
        assert_eq!(failed_session.workflow_queued_prompts().len(), 1);
        assert_eq!(
            failed_session.workflow_queued_prompts()[0].id(),
            second_queued_followup.id()
        );
        assert_ne!(
            failed_session.workflow_queued_prompts()[0].id(),
            first_queued_followup.id()
        );
        let (followup_active, followup_queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&failed_session, &followup_agent_id);
        assert_eq!(
            followup_active.as_ref().map(|prompt| prompt.id()),
            Some(followup_active_prompt.id())
        );
        assert_eq!(
            followup_queued
                .iter()
                .filter_map(|prompt| prompt.workflow_run_id())
                .collect::<Vec<_>>(),
            vec![advanced_runs[0].id()]
        );
    }

    pub(in crate::runtime::state) async fn runtime_with_active_prompt() -> (
        crate::test_support::TestWorktree,
        KernelRuntimeState,
        String,
        String,
        String,
        String,
        String,
    ) {
        runtime_with_active_prompt_and_history(None).await
    }

    async fn runtime_with_active_prompt_and_history(
        prior: Option<&str>,
    ) -> (
        crate::test_support::TestWorktree,
        KernelRuntimeState,
        String,
        String,
        String,
        String,
        String,
    ) {
        runtime_with_active_prompt_and_prior_prompts(prior.as_slice()).await
    }

    async fn runtime_with_active_prompt_and_prior_prompts(
        prior: &[&str],
    ) -> (
        crate::test_support::TestWorktree,
        KernelRuntimeState,
        String,
        String,
        String,
        String,
        String,
    ) {
        runtime_with_active_prompt_and_config(DaemonConfig::for_tests(), prior).await
    }

    pub(in crate::runtime::state) async fn runtime_with_active_prompt_and_config(
        config: DaemonConfig,
        prior: &[&str],
    ) -> (
        crate::test_support::TestWorktree,
        KernelRuntimeState,
        String,
        String,
        String,
        String,
        String,
    ) {
        let worktree = crate::test_support::TestWorktree::new("local-prompt-active");
        let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-steering-dispatch",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let provider_run = app
            .launch_provider(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .expect("provider launch should succeed");
        app.update_provider_run_projection(provider_run.clone());
        let prompt = PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            attachment.id(),
            agent.id(),
            "active prompt",
            PromptStatus::Queued,
        );
        let history_timestamp_ms = crate::session::unix_epoch_ms();
        for (index, prior) in prior.iter().enumerate() {
            let prior_id = if index == 0 {
                "prior".into()
            } else {
                format!("prior-{index}")
            };
            let mut entry = crate::history::SessionHistoryEntry::user_prompt(
                session.id(),
                &prior_id,
                agent.id(),
                *prior,
            );
            // Fast fixture writes can share a clock tick. Their identity must
            // come from the history allocator, as it does for real transcripts.
            entry.timestamp_ms = history_timestamp_ms;
            app.operational_history_store()
                .append_transcript(
                    &entry,
                    crate::history::HistoryEventTurnContext {
                        prompt_id: Some(prior_id),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("active prompt should submit")
        else {
            panic!("prompt should start");
        };
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let attachment_id = attachment.id().to_string();
        let active_prompt_id = prompt.id().to_string();
        let provider_run_id = provider_run.id().to_string();
        let app = Arc::new(Mutex::new(app));
        (
            worktree,
            owned_runtime_state(&app).await,
            session_id,
            agent_id,
            attachment_id,
            active_prompt_id,
            provider_run_id,
        )
    }

    async fn runtime_with_admitted_prompt() -> (
        crate::test_support::TestWorktree,
        KernelRuntimeState,
        String,
        String,
        String,
        String,
        crate::app::KernelPromptDispatch,
    ) {
        runtime_with_admitted_prompt_in_git(false).await
    }

    async fn runtime_with_admitted_prompt_in_git(
        git_worktree: bool,
    ) -> (
        crate::test_support::TestWorktree,
        KernelRuntimeState,
        String,
        String,
        String,
        String,
        crate::app::KernelPromptDispatch,
    ) {
        let worktree = crate::test_support::TestWorktree::new("local-prompt-admitted");
        if git_worktree {
            let status = crate::process_spawn::command("git")
                .args(["init", "--quiet"])
                .current_dir(worktree.path())
                .status()
                .expect("git should initialize the real test workspace");
            assert!(status.success());
        }
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let source = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-prompt-source",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("source attachment should attach");
        let observer = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-prompt-observer",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("observer attachment should attach");
        let provider_run = app
            .launch_provider(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent.id()),
            )
            .expect("provider launch should succeed");
        app.update_provider_run_projection(provider_run.clone());
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let source_id = source.id().to_string();
        let observer_id = observer.id().to_string();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let submission = runtime
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: PromptQueueItem::new(
                    "pending-prompt-dispatch",
                    &source_id,
                    &agent_id,
                    "active prompt",
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .await
            .expect("prompt should be admitted");
        let dispatch = submission.dispatch.expect("prompt should require dispatch");
        (
            worktree,
            runtime,
            session_id,
            agent_id,
            observer_id,
            provider_run.id().to_string(),
            dispatch,
        )
    }

    async fn runtime_with_claude_headless_active_prompt() -> (
        crate::test_support::TestWorktree,
        KernelRuntimeState,
        String,
        String,
        String,
        crate::provider::RuntimeProviderRun,
        crate::app::KernelPromptDispatch,
    ) {
        runtime_with_claude_headless_cli(
            "#!/bin/sh\nprintf '❯ '\nwhile IFS= read -r line; do printf '❯ '; done\n",
            Some("claude-session-poisoned"),
        )
        .await
    }

    /// The same fixture with a chosen Claude CLI script and the provider session its first
    /// delivery was made against (none on a fresh start).
    async fn runtime_with_claude_headless_cli(
        cli_script: &str,
        delivery_provider_session_id: Option<&str>,
    ) -> (
        crate::test_support::TestWorktree,
        KernelRuntimeState,
        String,
        String,
        String,
        crate::provider::RuntimeProviderRun,
        crate::app::KernelPromptDispatch,
    ) {
        assert!(
            crate::test_support::environment_test_isolated(),
            "Claude lifecycle fixtures require a private test environment"
        );
        let worktree = crate::test_support::TestWorktree::new("local-prompt-claude-headless");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let executable = worktree.path().join("claude-fixture");
            std::fs::write(&executable, cli_script).expect("Claude lifecycle fixture should write");
            std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))
                .expect("Claude lifecycle fixture should be executable");
            std::env::set_var("CHARIOX_CLAUDE_BIN", executable);
            let profile =
                std::path::PathBuf::from(std::env::var_os("HOME").unwrap()).join(".claude");
            std::fs::create_dir_all(&profile).unwrap();
            // Synthetic refresh data satisfies launch preflight. The fixture
            // CLI never contacts a provider or reads real account credentials.
            std::fs::write(
                profile.join(".credentials.json"),
                br#"{"claudeAiOauth":{"refreshToken":"synthetic-lifecycle-fixture"}}"#,
            )
            .unwrap();
        }
        let mut app = crate::test_support::bootstrap_authenticated_app(DaemonConfig::for_tests())
            .expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let source = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "attachment-claude-ack-failure",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("source attachment should attach");
        let resume_state =
            crate::provider::ProviderResumeState::from_claude_session_id("claude-session-poisoned");
        // Unattended Claude launches (the queued-prompt replacement) need a vault setup
        // token or, on Linux, a portable login in the account's config dir. Use an isolated
        // account with a fixture login instead of the host's default ~/.claude.
        let registry = app.provider_account_profile_registry();
        let claude_profile = registry
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "claude",
                "Headless ack fixture",
            )
            .expect("isolated Claude account should create");
        crate::test_support::authenticate_provider_account(
            &registry,
            crate::session::DEFAULT_LOCAL_USER_ID,
            "claude",
            &claude_profile.profile_id,
        )
        .expect("isolated Claude account should authenticate");
        let claude_config_dir = std::path::PathBuf::from(
            registry
                .resolve_environment(
                    crate::session::DEFAULT_LOCAL_USER_ID,
                    "claude",
                    &claude_profile.profile_id,
                )
                .expect("Claude environment should resolve")["CLAUDE_CONFIG_DIR"]
                .clone(),
        );
        std::fs::write(
            claude_config_dir.join(".credentials.json"),
            br#"{"claudeAiOauth":{"refreshToken":"fixture-refresh"}}"#,
        )
        .expect("portable Claude login fixture should write");
        let configured_agent = app
            .agents_mut()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "claude-headless",
                Some("claude-opus-5".to_string()),
                None,
                Some(claude_profile.profile_id.clone()),
                resume_state.clone(),
            )
            .expect("Claude resume state should be configured");
        app.durable_state_store()
            .append_event(
                "agent.runtime_profile_updated",
                Some(configured_agent.id().to_string()),
                serde_json::json!({
                    "agent": &configured_agent,
                    "reason": "test_claude_resume_seeded",
                }),
            )
            .expect("Claude resume state should persist");
        let provider_run = app
            .providers()
            .launch_run_detached(
                LaunchProviderRequest::new(
                    session.id(),
                    "claude",
                    "claude-headless",
                    &claude_profile.profile_id,
                    "claude-opus-5",
                )
                .with_agent_id(agent.id())
                .with_resume_state(resume_state),
            )
            .expect("Claude headless run should launch");
        app.sessions_mut()
            .set_active_provider_run(session.id(), Some(provider_run.id().to_string()))
            .expect("Claude headless run should become active");
        app.update_provider_run_projection(provider_run.clone());
        let process_key = format!("test-process-{}", provider_run.id());
        {
            let tracking_store = app.provider_process_tracking_store();
            let mut tracking = tracking_store.write();
            tracking
                .run_processes
                .insert(provider_run.id().to_string(), process_key.clone());
            tracking.processes.insert(
                process_key,
                crate::app::TrackedProviderProcess {
                    process_id: "managed:claude:test-process".to_string(),
                    pid: None,
                    identity: None,
                    endpoint_identity: None,
                    endpoint_mode: provider_run.endpoint_mode(),
                    process_label: provider_run.process_label().to_string(),
                    started_at_ms: provider_run.started_at_ms(),
                    owner_provider_run_ids: vec![provider_run.id().to_string()],
                },
            );
        }
        let prompt = PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            source.id(),
            agent.id(),
            "review exact head",
            PromptStatus::Queued,
        );
        let PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("prompt should start")
        else {
            panic!("prompt should be active");
        };
        let prompt_dispatch = dispatch(
            session.id(),
            agent.id(),
            source.id(),
            provider_run.id(),
            prompt.id(),
            prompt.prompt(),
            None,
            false,
        );
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            Some(provider_run.id().to_string()),
            delivery_provider_session_id.map(str::to_string),
        )
        .expect("dispatch-time Claude resume identity should persist");
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let source_id = source.id().to_string();
        let app = Arc::new(Mutex::new(app));
        (
            worktree,
            owned_runtime_state(&app).await,
            session_id,
            agent_id,
            source_id,
            provider_run,
            prompt_dispatch,
        )
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing dispatch operation signature and explicit context arguments"
    )]
    fn dispatch(
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        provider_run_id: &str,
        prompt_id: &str,
        prompt: &str,
        target_active_prompt_id: Option<String>,
        steering: bool,
    ) -> crate::app::KernelPromptDispatch {
        crate::app::KernelPromptDispatch {
            session_id: session_id.to_string(),
            provider_run_id: provider_run_id.to_string(),
            agent_id: agent_id.to_string(),
            prompt_id: prompt_id.to_string(),
            target_active_prompt_id,
            source_attachment_id: attachment_id.to_string(),
            prompt: prompt.to_string(),
            hidden_system_context: String::new(),
            attachments: Vec::new(),
            prompt_origin: crate::session::PromptOrigin::Chariox,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            steering,
        }
    }

    // MP-08 / MP-10 / MP-11: the output pump can settle a turn while native
    // dispatch waits for the app lock. A stale writer must not invent a failure
    // for that settled turn, or send its text to a replacement turn.
    #[tokio::test]
    async fn mp08_claude_native_dispatch_skips_settled_and_replaced_prompts() {
        crate::test_support::isolated_env_test!();
        for replace in [false, true] {
            let (_worktree, mut runtime, session_id, agent_id, source_id, run, dispatch) =
                runtime_with_claude_headless_active_prompt().await;
            let reached_native_attempt = Arc::new(tokio::sync::Notify::new());
            runtime.observe_app_lock_wait_for_test(reached_native_attempt.clone());
            let app = Arc::clone(&runtime.app);
            let held = app.lock().await;
            let writer = runtime.clone();
            let task = tokio::spawn(async move {
                writer
                    .enqueue_prompt_dispatch_after_liveness_with_acceptance(
                        &dispatch,
                        &writer.owned,
                    )
                    .await
            });
            tokio::time::timeout(
                std::time::Duration::from_secs(10),
                reached_native_attempt.notified(),
            )
            .await
            .expect("native attempt should wait for app ownership");
            if replace {
                runtime
                    .owned
                    .cancel_active_prompt_only(&session_id, &agent_id)
                    .expect("a real user cancellation should settle the old turn");
            } else {
                runtime
                    .owned
                    .complete_local_prompt_without_advance(&session_id, &agent_id, Some(run.id()))
                    .expect("the independent output pump should settle the first turn");
            }
            if replace {
                let session = runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .unwrap();
                runtime
                    .owned
                    .prompt_state_owner
                    .submit_prepared_prompt(
                        &session,
                        PromptQueueItem::new(
                            "replacement-after-edit",
                            &source_id,
                            &agent_id,
                            "replacement task",
                            PromptStatus::Queued,
                        ),
                        false,
                    )
                    .expect("a replacement prompt should be admitted");
            }
            drop(held);
            assert_eq!(
                task.await
                    .unwrap()
                    .expect("settled prompt is a stale dispatch, not a provider failure"),
                PromptDispatchAcceptance::Dropped
            );
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap();
            let active = runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id);
            assert_eq!(
                active.as_ref().map(|prompt| prompt.id()),
                replace.then_some("replacement-after-edit")
            );
        }
    }

    #[tokio::test]
    async fn mp08_native_dispatch_diagnostics_identify_fields_without_content() {
        crate::test_support::isolated_env_test!();
        let (_root, runtime, session_id, agent_id, _source, _run, dispatch) =
            runtime_with_claude_headless_active_prompt().await;
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .unwrap();
        let mut stale = dispatch.clone();
        stale.prompt = "private prompt text must not be logged".into();
        stale
            .attachments
            .push(crate::session::PromptAttachment::new(
                "private-file-url",
                "text/plain",
                Some("private-file-name".into()),
            ));
        let fields = prompt_dispatch_guard_diagnostics(&stale, Some(&active));
        assert_eq!(fields["text_changed"], true);
        assert_eq!(fields["attachments_changed"], true);
        assert_eq!(fields["prompt_id_changed"], false);
        assert_eq!(fields["ownership_changed"], false);
        assert_eq!(fields["content_revision_guard"], false);
        let output = fields.to_string();
        for private in [
            stale.prompt.as_str(),
            "private-file-url",
            "private-file-name",
        ] {
            assert!(!output.contains(private));
        }
        assert_eq!(
            prompt_dispatch_guard_diagnostics(&dispatch, None)["active_prompt_present"],
            false
        );
    }

    #[tokio::test]
    async fn steering_dispatch_matches_target_active_prompt() {
        let (
            _worktree,
            runtime,
            session_id,
            agent_id,
            attachment_id,
            active_prompt_id,
            provider_run_id,
        ) = runtime_with_active_prompt().await;
        let steering_dispatch = dispatch(
            &session_id,
            &agent_id,
            &attachment_id,
            &provider_run_id,
            "queued-steering-prompt",
            "steer now",
            Some(active_prompt_id),
            true,
        );

        assert!(runtime
            .owned
            .prompt_dispatch_matches_active_prompt(&steering_dispatch)
            .expect("dispatch match should evaluate"));
    }

    #[tokio::test]
    async fn cancellation_before_pty_write_drops_the_pending_dispatch() {
        let (_worktree, mut runtime, session_id, agent_id, attachment_id, prompt_id, run_id) =
            runtime_with_active_prompt().await;
        let dispatch = dispatch(
            &session_id,
            &agent_id,
            &attachment_id,
            &run_id,
            &prompt_id,
            "active prompt",
            None,
            false,
        );
        let writer_requested = Arc::new(tokio::sync::Notify::new());
        runtime.observe_app_lock_wait_for_test(Arc::clone(&writer_requested));
        let app = Arc::clone(&runtime.app);
        let app_guard = app.lock().await;
        let task_runtime = runtime.clone();
        let pending = tokio::spawn(async move {
            task_runtime
                .enqueue_prompt_dispatch_after_liveness_with_acceptance(
                    &dispatch,
                    &task_runtime.owned,
                )
                .await
        });
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            writer_requested.notified(),
        )
        .await
        .expect("dispatch should reach its PTY writer lookup");
        // Hold the writer lookup after admission so cancellation wins before
        // the blocking write rechecks ownership, without relying on scheduling.
        let cancellation = runtime
            .owned
            .cancel_local_prompt(&session_id, &agent_id, &attachment_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            cancellation.cancellation.prompt.status(),
            PromptStatus::Cancelling
        );
        drop(app_guard);
        let result = pending.await.unwrap();
        assert!(
            matches!(result, Ok(PromptDispatchAcceptance::Dropped)),
            "cancelled dispatch should be dropped: {result:?}"
        );
        let writer = runtime
            .with_app_side_effect(|app| app.provider_pty_input_writer_for_runtime(&run_id))
            .await
            .unwrap();
        writer.write_input(b"cancelled-dispatch-barrier\n").unwrap();
        // Audit input records admission intent. Wait for a later wire marker
        // instead so the PTY proves the cancelled prompt was never written.
        let mut output = Vec::new();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let chunks = runtime
                    .with_app_side_effect(|app| app.pty_mut().drain_output(&run_id))
                    .await
                    .unwrap();
                output.extend(chunks.into_iter().flat_map(|chunk| chunk.bytes));
                if String::from_utf8_lossy(&output).contains("cancelled-dispatch-barrier") {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the live PTY should acknowledge the barrier");
        assert!(!String::from_utf8_lossy(&output).contains("active prompt"));
        assert!(failed_requests(&runtime, &agent_id).is_empty());
    }

    #[tokio::test]
    async fn local_dispatch_persists_delivered_phase_after_provider_write() {
        let (
            _worktree,
            runtime,
            session_id,
            agent_id,
            attachment_id,
            active_prompt_id,
            provider_run_id,
        ) = runtime_with_active_prompt().await;
        let prompt_dispatch = dispatch(
            &session_id,
            &agent_id,
            &attachment_id,
            &provider_run_id,
            &active_prompt_id,
            "active prompt",
            None,
            false,
        );

        runtime
            .enqueue_prompt_dispatch(&prompt_dispatch)
            .await
            .expect("prompt should reach the provider");
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should load");
        let prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("active prompt should remain");

        assert_eq!(
            prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        );
        assert_eq!(
            prompt.durable_delivery_provider_run_id(),
            Some(provider_run_id.as_str())
        );
    }

    #[tokio::test]
    async fn dispatch_match_uses_prompt_owner_when_session_mirror_is_stale() {
        let (
            _worktree,
            runtime,
            session_id,
            agent_id,
            attachment_id,
            active_prompt_id,
            provider_run_id,
        ) = runtime_with_active_prompt().await;
        runtime
            .owned
            .session_store
            .mirror_agent_prompt_state(
                &session_id,
                &agent_id,
                None,
                std::collections::VecDeque::new(),
            )
            .expect("test drift should clear stale session prompt mirror");
        assert!(
            runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session should load")
                .active_prompt_for_agent(&agent_id)
                .is_none(),
            "session mirror should not expose the active prompt"
        );
        let steering_dispatch = dispatch(
            &session_id,
            &agent_id,
            &attachment_id,
            &provider_run_id,
            "queued-steering-prompt",
            "steer now",
            Some(active_prompt_id),
            true,
        );

        assert!(runtime
            .owned
            .prompt_dispatch_matches_active_prompt(&steering_dispatch)
            .expect("dispatch match should use prompt owner"));
    }

    #[tokio::test]
    async fn stale_steering_dispatch_is_rejected() {
        let (_worktree, runtime, session_id, agent_id, attachment_id, _, provider_run_id) =
            runtime_with_active_prompt().await;
        let steering_dispatch = dispatch(
            &session_id,
            &agent_id,
            &attachment_id,
            &provider_run_id,
            "queued-steering-prompt",
            "steer now",
            Some("stale-active-prompt".to_string()),
            true,
        );

        let error = runtime
            .owned
            .ensure_prompt_dispatch_matches_active_prompt(&steering_dispatch)
            .expect_err("stale steering dispatch should fail");
        assert!(
            error.to_string().contains(
                "steer queued-steering-prompt was not sent: turn stale-active-prompt it steers is no longer running"
            ),
            "{error}"
        );
    }

    #[tokio::test]
    async fn steering_dispatch_records_provider_input() {
        let (
            _worktree,
            runtime,
            session_id,
            agent_id,
            attachment_id,
            active_prompt_id,
            provider_run_id,
        ) = runtime_with_active_prompt().await;
        let steering_text = "STEERING_DELIVERY_PROOF";
        let steering_dispatch = dispatch(
            &session_id,
            &agent_id,
            &attachment_id,
            &provider_run_id,
            "queued-steering-prompt",
            steering_text,
            Some(active_prompt_id),
            true,
        );

        runtime
            .enqueue_prompt_dispatch(&steering_dispatch)
            .await
            .expect("steering dispatch should deliver");

        let input_records = runtime.owned.terminal_stream.input_records();
        assert!(
            input_records.iter().any(|record| {
                record.provider_run_id == provider_run_id
                    && String::from_utf8_lossy(&record.bytes).contains(steering_text)
            }),
            "steering prompt should be recorded as provider input: {input_records:?}"
        );
    }

    #[tokio::test]
    /// C-FALLBACK: a rebuilt handoff never holds the turn on its brief. The
    /// turn goes out with the stored brief and the newest history while the
    /// brief is folded in the background, and the fold is stored after.
    async fn a_rebuilt_handoff_goes_out_while_its_brief_folds_in_the_background() {
        let (root, runtime, session_id, agent_id, attachment_id, prompt_id, _) =
            runtime_with_active_prompt_and_history(Some(&format!(
                "remember amber {}",
                "notes ".repeat(2_000)
            )))
            .await;
        let started = root.path().join("brief-started");
        let release = root.path().join("brief-release");
        let finished = root.path().join("brief-finished");
        let submitted = root.path().join("submitted");
        let brief = "## Goal\nRemember amber\n## Constraints & Preferences\nNone\n## Progress\nDone\n## Key Decisions\nNone\n## Next Steps\nRecall\n## Critical Context\namber";
        let answer = serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":brief}]}}).to_string();
        let script = format!(
            "while IFS= read -r line; do u=$(printf '%s' \"$line\" | sed -n 's/.*\"uuid\":\"\\([^\"]*\\)\".*/\\1/p'); case \"$line\" in *'Update the handoff brief'*) touch '{}'; n=0; while [ ! -f '{}' ] && [ $n -lt 200 ]; do sleep .01; n=$((n+1)); done; printf '%s\\n' '{}'; touch '{}' ;; *) touch '{}' ;; esac; printf '%s\\n' '{{\"type\":\"result\",\"subtype\":\"success\",\"user_message_uuids\":[\"'\"$u\"'\"]}}'; done",
            started.display(), release.display(), answer, finished.display(), submitted.display()
        );
        let executable = root.path().join("brief-cli-fixture");
        std::fs::write(&executable, format!("#!/bin/sh\n{script}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let request =
            LaunchProviderRequest::new(&session_id, "claude", "claude", "default", "sonnet")
                .with_agent_id(&agent_id);
        let mut run = crate::provider::RuntimeProviderRun::new(
            "cancel-brief-run",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "fixture".into(),
                pty_target: None,
                pty_program: Some(executable.display().to_string()),
                pty_args: vec![],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        run.mark_running();
        runtime
            .owned
            .provider_store
            .write()
            .insert_run_for_test(run.clone());
        runtime
            .owned
            .provider_store
            .initialize_runtime(&run)
            .unwrap();
        runtime.owned.provider_run_projection.update(run.clone());
        let dispatch = dispatch(
            &session_id,
            &agent_id,
            &attachment_id,
            run.id(),
            &prompt_id,
            "next request",
            None,
            false,
        );
        runtime.enqueue_prompt_dispatch(&dispatch).await.unwrap();
        for _ in 0..200 {
            if started.exists() && submitted.exists() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(started.exists(), "the brief is folded by the real utility");
        assert!(
            submitted.exists(),
            "the turn must reach the provider while its brief still folds"
        );
        assert!(!finished.exists(), "the fold is still held");
        std::fs::write(&release, "").unwrap();
        let mut stored = None;
        for _ in 0..200 {
            stored = runtime
                .owned
                .operational_history_store
                .load_agent_handoff_brief(&session_id, &agent_id)
                .unwrap();
            if stored.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        runtime
            .owned
            .provider_store
            .terminate_run_provider_only(&session_id, run.id())
            .unwrap();
        assert!(stored.is_some(), "the background fold is stored");
    }

    #[tokio::test]
    async fn a_handoff_dispatch_reads_the_history_once_and_a_slow_read_still_yields_a_brief() {
        let mut config = DaemonConfig::for_tests();
        config.operational_history_read_delay_ms = 1_500;
        let prior = format!("remember amber {}", "notes ".repeat(2_000));
        let (root, runtime, session_id, agent_id, attachment_id, prompt_id, _) =
            runtime_with_active_prompt_and_config(config, &[prior.as_str()]).await;
        let _deadline = super::super::context_handoff::brief_refresh::ShortBriefDeadline::new(
            std::time::Duration::from_secs(1),
        );
        let briefed = root.path().join("brief-called");
        let submitted = root.path().join("submitted");
        let brief = "## Goal\nRemember amber\n## Constraints & Preferences\nNone\n## Progress\nDone\n## Key Decisions\nNone\n## Next Steps\nRecall\n## Critical Context\namber";
        let answer = serde_json::json!({"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":brief}]}}).to_string();
        let script = format!(
            "while IFS= read -r line; do u=$(printf '%s' \"$line\" | sed -n 's/.*\"uuid\":\"\\([^\"]*\\)\".*/\\1/p'); case \"$line\" in *'Update the handoff brief'*) touch '{}'; printf '%s\\n' '{}' ;; *) touch '{}' ;; esac; printf '%s\\n' '{{\"type\":\"result\",\"subtype\":\"success\",\"user_message_uuids\":[\"'\"$u\"'\"]}}'; done",
            briefed.display(), answer, submitted.display()
        );
        let executable = root.path().join("brief-cli-fixture");
        std::fs::write(&executable, format!("#!/bin/sh\n{script}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let request =
            LaunchProviderRequest::new(&session_id, "claude", "claude", "default", "sonnet")
                .with_agent_id(&agent_id);
        let mut run = crate::provider::RuntimeProviderRun::new(
            "slow-history-brief-run",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "fixture".into(),
                pty_target: None,
                pty_program: Some(executable.display().to_string()),
                pty_args: vec![],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        run.mark_running();
        runtime
            .owned
            .provider_store
            .write()
            .insert_run_for_test(run.clone());
        runtime
            .owned
            .provider_store
            .initialize_runtime(&run)
            .unwrap();
        runtime.owned.provider_run_projection.update(run.clone());
        let dispatch = dispatch(
            &session_id,
            &agent_id,
            &attachment_id,
            run.id(),
            &prompt_id,
            "next request",
            None,
            false,
        );
        let history = runtime.owned.operational_history_store.clone();
        let loads_before = history.agent_history_loads();
        runtime.enqueue_prompt_dispatch(&dispatch).await.unwrap();
        let mut stored = None;
        for _ in 0..600 {
            stored = history
                .load_agent_handoff_brief(&session_id, &agent_id)
                .unwrap();
            if submitted.exists() && stored.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let loads = history.agent_history_loads() - loads_before;
        runtime
            .owned
            .provider_store
            .terminate_run_provider_only(&session_id, run.id())
            .unwrap();
        assert!(submitted.exists(), "the prompt must reach the provider");
        assert!(
            briefed.exists(),
            "a slow history read must not use up the brief deadline"
        );
        assert!(
            stored.is_some(),
            "the brief must be stored for the next dispatch"
        );
        assert_eq!(loads, 1, "the agent's history is read once per dispatch");
    }

    /// A Claude run whose fixture program is `script`, started as the kernel starts one.
    fn start_fixture_claude_run(
        runtime: &KernelRuntimeState,
        root: &std::path::Path,
        session_id: &str,
        agent_id: &str,
        run_id: &str,
        script: &str,
        resume: Option<&str>,
    ) -> crate::provider::RuntimeProviderRun {
        let executable = root.join(format!("{run_id}-fixture"));
        std::fs::write(&executable, format!("#!/bin/sh\n{script}\n")).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut request =
            LaunchProviderRequest::new(session_id, "claude", "claude", "default", "sonnet")
                .with_agent_id(agent_id);
        if let Some(resume) = resume {
            let resume = crate::provider::ProviderResumeState::from_claude_session_id(resume);
            request = request.with_resume_state(resume.clone());
            runtime
                .owned
                .agent_store
                .write()
                .set_agent_provider_resume_state(agent_id, resume)
                .unwrap();
        }
        let mut run = crate::provider::RuntimeProviderRun::new(
            run_id,
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "fixture".into(),
                pty_target: None,
                pty_program: Some(executable.display().to_string()),
                pty_args: vec![],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: None,
                structured_endpoint: None,
            },
        );
        run.mark_running();
        runtime
            .owned
            .provider_store
            .write()
            .insert_run_for_test(run.clone());
        runtime
            .owned
            .provider_store
            .initialize_runtime(&run)
            .unwrap();
        runtime.owned.provider_run_projection.update(run.clone());
        run
    }

    fn wait_for_pid(path: &std::path::Path) -> u32 {
        for _ in 0..100 {
            if let Some(pid) = std::fs::read_to_string(path)
                .ok()
                .and_then(|pid| pid.trim().parse().ok())
            {
                return pid;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("the fixture never wrote its pid");
    }

    fn is_zombie_or_running(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok()
    }

    /// The provider process sweep notices a Claude process that ended while its
    /// agent was idle: the run ends and the process is reaped, not left a zombie.
    /// It ended before any turn, so it could not open the session it was started
    /// to resume: the agent's next run starts a new one instead of looping.
    #[tokio::test]
    async fn the_process_sweep_ends_a_run_whose_claude_process_exited_while_idle() {
        let (root, runtime, session_id, agent_id, _attachment_id, _prompt_id, _) =
            runtime_with_active_prompt_and_history(Some("earlier work")).await;
        let pid_file = root.path().join("idle-exit.pid");
        let run = start_fixture_claude_run(
            &runtime,
            root.path(),
            &session_id,
            &agent_id,
            "idle-exit-run",
            &format!("echo $$ > '{}'; exit 1", pid_file.display()),
            Some("session-the-cli-cannot-open"),
        );
        let pid = wait_for_pid(&pid_file);
        std::thread::sleep(std::time::Duration::from_millis(300));
        runtime
            .reap_idle_provider_processes(crate::session::unix_epoch_ms())
            .await
            .unwrap();
        let state = runtime
            .owned
            .provider_store
            .get_run(run.id())
            .unwrap()
            .state();
        assert_eq!(state, crate::provider::ProviderRunState::Ended);
        assert!(
            !is_zombie_or_running(pid),
            "the exited process must be reaped"
        );
        let agent = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
        assert_eq!(
            agent.provider_resume_state().provider_session_id("claude"),
            None,
            "the next run must not resume a session the CLI could not open"
        );
    }

    /// An idle Claude CLI process that exceeds `provider_process_idle_ttl_ms`
    /// parks cleanly via `park_run_provider_only` (even while a client is
    /// attached), terminates the resident OS process, survives subsequent sweeps
    /// without losing its session ID, and respawns with `--resume` on the next
    /// prompt.
    #[tokio::test]
    async fn the_process_sweep_parks_idle_claude_cli_after_ttl_and_resumes_seamlessly_on_next_turn()
    {
        let root = crate::test_support::TestTempDir::new("claude-idle-park-resume");
        let mut config = DaemonConfig::for_tests();
        config.provider_process_idle_ttl_ms = 60_000;
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
        let (session_id, agent_id, attachment_id) = {
            let mut app = app.lock().await;
            let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    root.path().display().to_string(),
                    root.path().display().to_string(),
                ))
                .unwrap();
            let agent = crate::app::KernelSessionService::new(&mut app)
                .spawn_agent(CreateAgentRequest::new(session.id(), "claude").with_model("sonnet"))
                .unwrap();
            let attachment = crate::app::KernelSessionService::new(&mut app)
                .attach(AttachRequest::new(
                    session.id(),
                    "kiosk-attached-client",
                    ClientCapabilityLevel::FullTerminal,
                ))
                .unwrap();
            (
                session.id().to_string(),
                agent.id().to_string(),
                attachment.id().to_string(),
            )
        };
        let runtime = owned_runtime_state(&app).await;
        let pid_log = root.path().join("pids.log");
        let args_log = root.path().join("args.log");
        let script = format!(
            "echo $$ >> '{}'; printf '%s\\n' \"$*\" >> '{}'; exec cat >/dev/null",
            pid_log.display(),
            args_log.display()
        );
        let run = start_fixture_claude_run(
            &runtime,
            root.path(),
            &session_id,
            &agent_id,
            "idle-park-run",
            &script,
            Some("claude-sess-park-resume"),
        );
        runtime
            .owned
            .session_store
            .set_active_provider_run(&session_id, Some(run.id().to_string()))
            .unwrap();
        let pid1 = wait_for_pid(&pid_log);
        assert!(is_zombie_or_running(pid1), "fixture child must be alive");

        // Before TTL elapses: the process must remain running.
        let before_ttl = runtime
            .reap_idle_provider_processes(run.last_activity_at_ms().saturating_add(30_000))
            .await
            .unwrap();
        assert_eq!(before_ttl.idle_runs_parked, 0);
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(run.id())
                .unwrap()
                .state(),
            crate::provider::ProviderRunState::Running
        );
        assert!(is_zombie_or_running(pid1));

        // After TTL elapses: idle Claude CLI parks cleanly and OS child exits.
        let after_ttl = runtime
            .reap_idle_provider_processes(run.last_activity_at_ms().saturating_add(60_001))
            .await
            .unwrap();
        assert_eq!(after_ttl.idle_runs_parked, 1);
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(run.id())
                .unwrap()
                .state(),
            crate::provider::ProviderRunState::Parked
        );
        assert_eq!(
            runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap()
                .active_provider_run_id(),
            None
        );
        for _ in 0..50 {
            if !is_zombie_or_running(pid1) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(
            !is_zombie_or_running(pid1),
            "parked Claude CLI process {pid1} must be terminated and reaped"
        );

        // Subsequent sweep is idempotent and never falsely ends the parked run.
        let second_sweep = runtime
            .reap_idle_provider_processes(run.last_activity_at_ms().saturating_add(120_000))
            .await
            .unwrap();
        assert_eq!(second_sweep.idle_runs_parked, 0);
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(run.id())
                .unwrap()
                .state(),
            crate::provider::ProviderRunState::Parked
        );
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .unwrap()
                .provider_resume_state()
                .provider_session_id("claude"),
            Some("claude-sess-park-resume")
        );

        // Next prompt resumes the parked run seamlessly and spawns a fresh child
        // with `--resume claude-sess-park-resume`.
        let resumed = runtime
            .owned
            .resume_provider_run_for_session(&session_id, run.id())
            .unwrap();
        assert_eq!(resumed.state(), crate::provider::ProviderRunState::Running);
        let prompt = PromptQueueItem::new(
            "prompt-after-park",
            &attachment_id,
            &agent_id,
            "continue our conversation",
            PromptStatus::Queued,
        );
        let _ = runtime
            .owned
            .prompt_state_owner
            .submit_prepared_prompt_with_queue_policy(
                &runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .unwrap(),
                prompt,
                false,
                true,
            )
            .unwrap();
        runtime
            .enqueue_prompt_dispatch(&dispatch(
                &session_id,
                &agent_id,
                &attachment_id,
                run.id(),
                "prompt-after-park",
                "continue our conversation",
                None,
                false,
            ))
            .await
            .unwrap();

        let mut pids = Vec::new();
        for _ in 0..100 {
            pids = std::fs::read_to_string(&pid_log)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| line.trim().parse::<u32>().ok())
                .collect();
            if pids.len() >= 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        assert!(
            pids.len() >= 2,
            "resumed prompt must spawn a fresh Claude process; pids={pids:?}"
        );
        let pid2 = pids[1];
        assert_ne!(pid2, pid1);
        let args = std::fs::read_to_string(&args_log).unwrap_or_default();
        let resumed_line = args.lines().nth(1).unwrap_or_default();
        assert!(
            resumed_line.contains("--resume claude-sess-park-resume"),
            "resumed Claude CLI must carry --resume session id, got: {resumed_line:?}"
        );

        // Clean up the resumed fixture child before TestTempDir drops.
        let _ = runtime
            .owned
            .provider_store
            .terminate_run_provider_only(&session_id, run.id());
        runtime.owned.provider_store.clear_runtime(run.id());
        for _ in 0..50 {
            if !is_zombie_or_running(pid2) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// A Claude CLI process whose session currently has an active prompt must
    /// never be parked by the idle reaper, even if `now_ms` is past TTL.
    #[tokio::test]
    async fn the_process_sweep_does_not_park_claude_cli_while_prompt_is_active() {
        let (root, runtime, session_id, agent_id, _attachment_id, _prompt_id, _) =
            runtime_with_active_prompt_and_history(Some("active work")).await;
        let pid_file = root.path().join("active-no-park.pid");
        let run = start_fixture_claude_run(
            &runtime,
            root.path(),
            &session_id,
            &agent_id,
            "active-no-park-run",
            &format!("echo $$ > '{}'; exec cat >/dev/null", pid_file.display()),
            Some("claude-sess-active"),
        );
        let pid = wait_for_pid(&pid_file);
        let summary = runtime
            .reap_idle_provider_processes(run.last_activity_at_ms().saturating_add(600_000))
            .await
            .unwrap();
        assert_eq!(summary.idle_runs_parked, 0);
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(run.id())
                .unwrap()
                .state(),
            crate::provider::ProviderRunState::Running
        );
        assert!(is_zombie_or_running(pid));

        let _ = runtime
            .owned
            .provider_store
            .terminate_run_provider_only(&session_id, run.id());
        runtime.owned.provider_store.clear_runtime(run.id());
        for _ in 0..50 {
            if !is_zombie_or_running(pid) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// A prompt dispatched to a run whose Claude process died while idle moves
    /// to a fresh run before any handoff is prepared, so the agent's history is
    /// read once, for the run that takes the prompt.
    #[tokio::test]
    async fn a_dispatch_to_a_run_whose_idle_process_died_moves_to_a_fresh_run_once() {
        let (root, runtime, session_id, agent_id, attachment_id, prompt_id, _) =
            runtime_with_active_prompt_and_history(Some("earlier work")).await;
        let pid_file = root.path().join("dead-run.pid");
        let run = start_fixture_claude_run(
            &runtime,
            root.path(),
            &session_id,
            &agent_id,
            "dead-idle-run",
            &format!("echo $$ > '{}'; exit 0", pid_file.display()),
            None,
        );
        wait_for_pid(&pid_file);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let history = runtime.owned.operational_history_store.clone();
        let loads_before = history.agent_history_loads();
        runtime
            .enqueue_prompt_dispatch(&dispatch(
                &session_id,
                &agent_id,
                &attachment_id,
                run.id(),
                &prompt_id,
                "next request",
                None,
                false,
            ))
            .await
            .unwrap();
        let old = runtime.owned.provider_store.get_run(run.id()).unwrap();
        let current = runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
            .expect("the agent has a run again");
        assert_eq!(old.state(), crate::provider::ProviderRunState::Ended);
        assert_ne!(current.id(), run.id(), "the prompt moved to a fresh run");
        assert!(
            history.agent_history_loads() - loads_before <= 1,
            "the handoff is prepared once"
        );
    }

    #[tokio::test]
    async fn local_prompt_admission_echo_does_not_wait_for_git_observation() {
        let (_worktree, runtime, session_id, _, observer_id, provider_run_id, dispatch) =
            runtime_with_admitted_prompt_in_git(true).await;
        let echoes = runtime
            .owned
            .terminal_stream
            .drain_output_records(&session_id, &observer_id);
        assert!(
            echoes.iter().any(|record| {
                record.kind == crate::terminal::TerminalOutputKind::PromptEcho
                    && record.prompt_id.as_deref() == Some(dispatch.prompt_id.as_str())
                    && record.sequence.is_some()
            }),
            "the durable prompt must be visible before provider dispatch"
        );
        assert!(runtime.owned.git_turn_snapshots.get(&provider_run_id, &dispatch.prompt_id).is_none(),
            "admission must not wait for repository observation; the dispatch owner captures it before provider input");
        runtime
            .enqueue_prompt_dispatch(&dispatch)
            .await
            .expect("provider dispatch should succeed");
        assert!(
            runtime
                .owned
                .git_turn_snapshots
                .get(&provider_run_id, &dispatch.prompt_id)
                .is_some(),
            "the dispatch owner must still capture the real repository before provider input"
        );
    }

    #[tokio::test]
    async fn local_prompt_is_echoed_once_across_admission_and_dispatch() {
        let (_worktree, runtime, session_id, _, observer_id, _, dispatch) =
            runtime_with_admitted_prompt().await;
        let prompt_id = dispatch.prompt_id.clone();

        runtime
            .enqueue_prompt_dispatch(&dispatch)
            .await
            .expect("prompt should reach the provider");

        let prompt_echoes = runtime
            .owned
            .terminal_stream
            .drain_output_records(&session_id, &observer_id)
            .into_iter()
            .filter(|record| {
                record.kind == crate::terminal::TerminalOutputKind::PromptEcho
                    && record.prompt_id.as_deref() == Some(prompt_id.as_str())
            })
            .count();
        assert_eq!(
            prompt_echoes, 1,
            "one admitted prompt must have one prompt echo"
        );
    }

    #[tokio::test]
    async fn local_prompt_admission_clears_prior_agent_error() {
        let (_worktree, runtime, session_id, agent_id, _, provider_run_id, first_dispatch) =
            runtime_with_admitted_prompt().await;
        runtime
            .owned
            .complete_local_prompt_without_advance(&session_id, &agent_id, Some(&provider_run_id))
            .expect("first prompt should settle");
        runtime
            .owned
            .agent_store
            .set_agent_state(&agent_id, crate::agent::AgentState::Error)
            .expect("error state should seed");

        let submission = runtime
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: PromptQueueItem::new(
                    "pending-recovery-prompt",
                    &first_dispatch.source_attachment_id,
                    &agent_id,
                    "recover after provider failure",
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .await
            .expect("recovery prompt should be admitted");

        assert!(matches!(
            submission.outcome,
            PromptSubmissionOutcome::Started { .. }
        ));
        assert_ne!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .expect("agent should remain available")
                .state(),
            crate::agent::AgentState::Error,
        );
    }

    #[tokio::test]
    async fn amfix_r19_dispatch_failure_blocks_exact_durable_task_immediately() {
        use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
        let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
            runtime_with_admitted_prompt().await;
        let mut config = runtime.owned.config_projection.snapshot();
        config.room_agent_tools = true;
        runtime.owned.config_projection.update(config);
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .unwrap()
                    .owner_user_id()
                    .into(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: dispatch.prompt_id.clone(),
                run: Some(provider_run_id.clone()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        runtime
            .fail_prompt_dispatch(
                dispatch.clone(),
                DaemonError::ProviderProtocol {
                    provider_run_id: provider_run_id.clone(),
                    operation: "provider_catalog",
                    message: "Resource temporarily unavailable (os error 11)".into(),
                },
            )
            .await
            .expect_err("failed dispatch must retain its error");
        let tasks = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&session_id), Some(&agent_id))
            .unwrap();
        let task = tasks
            .iter()
            .find(|t| t.task_id == dispatch.prompt_id)
            .unwrap();
        assert_eq!(
            task.state,
            ExecutionState::Blocked,
            "failed dispatch must not wait for the lost-executor sweep"
        );
        assert!(task.reason.contains("model list"));
        assert!(!task.reason.contains("provider_catalog"));
        assert!(!task.reason.contains("provider protocol"));
        assert!(task.reason.contains("Resume"));
        assert!(!task.reason.contains("Interrupted before it finished"));
        // The failed dispatch is status on the agent's row, with what unblocks it: no card.
        let row = runtime
            .owned
            .session_snapshot(&session_id)
            .unwrap()
            .agent_tasks()
            .iter()
            .find(|t| t.task_id == dispatch.prompt_id)
            .cloned()
            .expect("the row shows the failed dispatch");
        assert!(
            row.unblock.is_some(),
            "the failed dispatch names what unblocks it without the periodic sweep"
        );
        assert!(runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap()
            .active_interactions()
            .iter()
            .all(|i| !i.id().starts_with("work-blocked-")));
        assert!(runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(
                &runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .unwrap(),
                &agent_id
            )
            .is_none());
        let told: Vec<_> = runtime
            .owned
            .terminal_stream
            .drain_output_records(&session_id, &observer_id)
            .into_iter()
            .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
            .map(|record| String::from_utf8(record.bytes).unwrap())
            .collect();
        assert_eq!(
            told,
            ["The provider stopped responding, so Chariox stopped this reply. Send the request again."],
            "the person reads one sentence and no kernel dispatch diagnostics"
        );
        let revision = task.revision;
        runtime
            .fail_prompt_dispatch(
                dispatch,
                DaemonError::ProviderProtocol {
                    provider_run_id,
                    operation: "session_prompt",
                    message: "late duplicate".into(),
                },
            )
            .await
            .expect_err("duplicate failure still returns its error");
        let tasks = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&session_id), Some(&agent_id))
            .unwrap();
        assert_eq!(tasks[0].revision, revision);
        assert!(!tasks[0].reason.contains("late duplicate"));
    }

    #[tokio::test]
    async fn a_later_owner_prompt_retires_the_blocked_task_of_a_failed_dispatch() {
        use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
        let (_worktree, runtime, session_id, agent_id, _, provider_run_id, dispatch) =
            runtime_with_admitted_prompt().await;
        let mut config = runtime.owned.config_projection.snapshot();
        config.room_agent_tools = true;
        runtime.owned.config_projection.update(config);
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .unwrap()
                    .owner_user_id()
                    .into(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: dispatch.prompt_id.clone(),
                run: Some(provider_run_id.clone()),
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        let failed_prompt_id = dispatch.prompt_id.clone();
        let source_attachment_id = dispatch.source_attachment_id.clone();
        let unacknowledged = prompt_ack_timeout_error(&dispatch, false, None);
        runtime
            .fail_prompt_dispatch(dispatch, unacknowledged)
            .await
            .expect_err("failed dispatch must retain its error");
        // A blocked task is status the owner settles with `agent resume`, never a card.
        let blocked_task = |runtime: &KernelRuntimeState| {
            runtime
                .owned
                .blocked_task_for_command(&session_id, &agent_id)
                .unwrap()
                .is_some()
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !blocked_task(&runtime) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the failed dispatch leaves the task blocked for the owner to settle");

        let attachment = runtime
            .owned
            .attachment_store
            .get_attachment(&source_attachment_id)
            .unwrap();
        runtime
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: PromptQueueItem::new(
                    "next-owner-prompt",
                    &source_attachment_id,
                    &agent_id,
                    "try again",
                    PromptStatus::Queued,
                )
                .with_source_attachment(&attachment),
                force_queue: false,
                refresh_projection: true,
            })
            .await
            .expect("the next prompt is accepted");

        let task = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&session_id), Some(&agent_id))
            .unwrap()
            .into_iter()
            .find(|task| task.prompt_id == failed_prompt_id)
            .unwrap();
        assert_eq!(
            task.state,
            ExecutionState::Cancelled,
            "the failed attempt is superseded by the owner's next turn"
        );
        assert!(
            !blocked_task(&runtime),
            "the stale blocked task must no longer wait for the owner"
        );
    }

    /// What a room agent's owner sees after the dispatch fails with `error`:
    /// the provider-error transcript and the failure recorded on the settlement.
    async fn owner_view_of_failed_dispatch(
        error: DaemonError,
    ) -> (String, Vec<String>, Option<serde_json::Value>) {
        let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
            runtime_with_admitted_prompt().await;
        let mut config = runtime.owned.config_projection.snapshot();
        config.room_agent_tools = true;
        runtime.owned.config_projection.update(config);
        let adapter_key = runtime
            .owned
            .provider_store
            .get_run(&provider_run_id)
            .unwrap()
            .adapter_key()
            .to_string();
        let prompt_id = dispatch.prompt_id.clone();

        runtime
            .fail_prompt_dispatch(dispatch, error)
            .await
            .expect_err("dispatch failure should be returned");

        let transcript = runtime
            .owned
            .terminal_stream
            .drain_output_records(&session_id, &observer_id)
            .into_iter()
            .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
            .map(|record| String::from_utf8_lossy(&record.bytes).into_owned())
            .collect::<Vec<_>>();
        let visible_history = runtime
            .owned
            .operational_history_store
            .load_session_events(&session_id, Some(&agent_id))
            .unwrap()
            .into_iter()
            .filter(|event| !event.is_internal_dispatch_diagnostic())
            .filter_map(|event| event.content)
            .collect::<Vec<_>>();
        let settlement = runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .unwrap()
            .expect("the refused turn settles");
        let failure = settlement
            .metadata
            .get(crate::history::TURN_OUTCOME_METADATA_KEY)
            .cloned();
        (adapter_key, [transcript, visible_history].concat(), failure)
    }

    #[tokio::test]
    async fn a_refused_dispatch_shows_a_room_agent_owner_the_providers_reason() {
        const REFUSAL: &str = "Codex error [server_overloaded]: Selected model is at capacity. \
             Please try a different model.";
        let (adapter_key, visible, failure) =
            owner_view_of_failed_dispatch(DaemonError::ProviderRefusal {
                message: REFUSAL.to_string(),
            })
            .await;
        let expected = crate::provider::TurnOutcome::classify(&adapter_key, REFUSAL);
        assert_eq!(expected.kind, crate::provider::TurnOutcomeKind::Overloaded);
        assert!(visible.contains(&expected.notice()));
        assert!(expected.notice().contains("Selected model is at capacity"));
        assert!(visible
            .iter()
            .all(|text| !text.contains("Codex error [server_overloaded]")));
        assert_eq!(failure, Some(serde_json::to_value(&expected).unwrap()));
    }

    #[tokio::test]
    async fn a_kernel_dispatch_error_stays_hidden_from_a_room_agent_owner() {
        for message in [
            "provider process for `run-1` was not ready",
            "provider run actor queue rejected command for `run-1`: queue is full",
        ] {
            let (_, visible, failure) =
                owner_view_of_failed_dispatch(DaemonError::LocalTransport {
                    operation: "submit Claude headless prompt",
                    message: message.to_string(),
                })
                .await;
            assert!(
                !visible.iter().any(|text| text.contains(message)),
                "{message} reached the owner: {visible:?}"
            );
            assert_eq!(
                failure,
                Some(serde_json::to_value(crate::provider::TurnOutcome::cancelled()).unwrap()),
                "the cancelled dispatch has one outcome without a provider error"
            );
        }
    }

    #[tokio::test]
    async fn failed_local_dispatch_emits_completion_and_marks_agent_error() {
        let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
            runtime_with_admitted_prompt().await;

        runtime
            .fail_prompt_dispatch(
                dispatch,
                DaemonError::LocalTransport {
                    operation: "test prompt dispatch",
                    message: "rejected".to_string(),
                },
            )
            .await
            .expect_err("dispatch failure should be returned");

        let session = runtime
            .owned
            .session_snapshot(&session_id)
            .expect("settled session should project");
        assert!(runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .is_none());
        let agent = session
            .agents()
            .iter()
            .find(|agent| agent.id() == agent_id)
            .expect("agent should remain in session");
        assert!(!agent.is_processing());
        assert_eq!(agent.state(), crate::agent::AgentState::Error);

        let provider_errors = runtime
            .owned
            .terminal_stream
            .drain_output_records(&session_id, &observer_id)
            .into_iter()
            .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
            .collect::<Vec<_>>();
        // The dispatch error, then the failed turn's "not carried out" entry.
        assert_eq!(provider_errors.len(), 2);
        assert!(String::from_utf8_lossy(&provider_errors[0].bytes)
            .contains("Provider prompt dispatch failed"));
        assert!(String::from_utf8_lossy(&provider_errors[1].bytes)
            .starts_with("Request not carried out: "));

        let completions = runtime
            .owned
            .terminal_stream
            .drain_completion_records(&session_id, &observer_id);
        assert_eq!(
            completions.len(),
            1,
            "failed dispatch must emit one completion"
        );
        assert_eq!(completions[0].provider_run_id, provider_run_id);
        assert_eq!(completions[0].agent_id.as_deref(), Some(agent_id.as_str()));
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(&provider_run_id)
                .expect("unrelated dispatch failure should retain provider run")
                .state(),
            crate::provider::ProviderRunState::Running,
        );
    }

    #[tokio::test]
    async fn failed_local_settlement_ended_provider_emits_one_completion() {
        let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
            runtime_with_admitted_prompt().await;
        runtime
            .owned
            .provider_store
            .mark_run_ended_provider_only(&session_id, &provider_run_id)
            .expect("failed provider should retire");
        assert!(runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
            .is_none());
        assert!(runtime
            .owned
            .settle_failed_local_prompt_without_advance(
                &session_id,
                &agent_id,
                &dispatch.prompt_id,
                &provider_run_id,
                "provider retired before settlement",
                None,
            )
            .expect("failed prompt should settle")
            .is_some());
        let completions = runtime
            .owned
            .terminal_stream
            .drain_completion_records(&session_id, &observer_id);
        assert_eq!(completions.len(), 1);
        assert_eq!(completions[0].provider_run_id, provider_run_id);
        assert_eq!(completions[0].agent_id.as_deref(), Some(agent_id.as_str()));
        assert!(runtime
            .owned
            .settle_failed_local_prompt_without_advance(
                &session_id,
                &agent_id,
                &dispatch.prompt_id,
                &provider_run_id,
                "duplicate failed settlement",
                None,
            )
            .expect("duplicate settlement should be harmless")
            .is_none());
        assert!(runtime
            .owned
            .terminal_stream
            .drain_completion_records(&session_id, &observer_id)
            .is_empty());
    }

    const FAILED_REQUEST_NOTE: &str = "Your previous request (\"active prompt\") failed";

    async fn submit_and_dispatch(
        runtime: &KernelRuntimeState,
        session_id: &str,
        agent_id: &str,
        source_id: &str,
        prompt: &str,
    ) {
        let submission = runtime
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.to_string(),
                prompt: PromptQueueItem::new(
                    format!("pending-{}", prompt.replace(' ', "-")),
                    source_id,
                    agent_id,
                    prompt,
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .await
            .expect("prompt should be admitted");
        runtime
            .enqueue_prompt_dispatch(&submission.dispatch.expect("prompt should need dispatch"))
            .await
            .expect("prompt should reach the provider");
    }

    fn provider_inputs_containing(runtime: &KernelRuntimeState, text: &str) -> Vec<String> {
        runtime
            .owned
            .terminal_stream
            .input_records()
            .iter()
            .map(|record| String::from_utf8_lossy(&record.bytes).into_owned())
            .filter(|input| input.contains(text))
            .collect()
    }

    fn not_carried_out_entries(
        runtime: &KernelRuntimeState,
        session_id: &str,
        observer_id: &str,
    ) -> Vec<String> {
        runtime
            .owned
            .terminal_stream
            .drain_output_records(session_id, observer_id)
            .into_iter()
            .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
            .map(|record| String::from_utf8_lossy(&record.bytes).into_owned())
            .filter(|text| text.starts_with("Request not carried out: "))
            .collect()
    }

    fn failed_requests(
        runtime: &KernelRuntimeState,
        agent_id: &str,
    ) -> Vec<crate::agent::FailedRequest> {
        runtime
            .owned
            .agent_store
            .get_agent(agent_id)
            .expect("agent should remain available")
            .failed_requests()
            .to_vec()
    }

    fn last_durable_failed_requests(runtime: &KernelRuntimeState) -> serde_json::Value {
        runtime
            .owned
            .durable_state_store
            .load_events_by_kind("agent.updated")
            .expect("agent updates should load")
            .last()
            .expect("the failed request should be recorded durably")
            .payload["agent"]["failed_requests"]
            .clone()
    }

    #[tokio::test]
    async fn failed_turn_is_marked_and_noted_to_the_next_turn_once() {
        let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
            runtime_with_admitted_prompt().await;
        let source_id = dispatch.source_attachment_id.clone();
        runtime
            .fail_prompt_dispatch(
                dispatch,
                DaemonError::LocalTransport {
                    operation: "test prompt dispatch",
                    message: "rejected".to_string(),
                },
            )
            .await
            .expect_err("dispatch failure should be returned");

        let entries = not_carried_out_entries(&runtime, &session_id, &observer_id);
        assert_eq!(entries.len(), 1, "{entries:?}");
        assert!(
            entries[0].contains("The provider could not complete this request"),
            "{entries:?}"
        );
        assert!(entries[0].ends_with("It was dropped; send it again to retry."));
        let failed = failed_requests(&runtime, &agent_id);
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].excerpt, "active prompt");
        assert_eq!(
            last_durable_failed_requests(&runtime)[0]["excerpt"],
            "active prompt",
            "the note must survive a kernel restart"
        );

        submit_and_dispatch(
            &runtime,
            &session_id,
            &agent_id,
            &source_id,
            "second prompt",
        )
        .await;
        let second = provider_inputs_containing(&runtime, "second prompt");
        assert_eq!(second.len(), 1);
        assert!(second[0].contains(FAILED_REQUEST_NOTE), "{second:?}");
        assert!(failed_requests(&runtime, &agent_id).is_empty());
        assert_eq!(
            last_durable_failed_requests(&runtime),
            serde_json::Value::Null
        );

        runtime
            .owned
            .complete_local_prompt_without_advance(&session_id, &agent_id, Some(&provider_run_id))
            .expect("second prompt should settle");
        submit_and_dispatch(&runtime, &session_id, &agent_id, &source_id, "third prompt").await;
        assert_eq!(
            provider_inputs_containing(&runtime, "third prompt").len(),
            1
        );
        assert_eq!(
            provider_inputs_containing(&runtime, FAILED_REQUEST_NOTE).len(),
            1,
            "the note is delivered exactly once"
        );
    }

    async fn runtime_with_finished_structured_submit(
        accepted: bool,
    ) -> (
        crate::test_support::TestWorktree,
        KernelRuntimeState,
        String,
        String,
        String,
        String,
        crate::app::KernelPromptDispatch,
        crate::provider::FinishedProviderPromptSubmitJob,
    ) {
        let (worktree, runtime, session_id, agent_id, observer_id, run_id, dispatch) =
            runtime_with_admitted_prompt().await;
        let request = LaunchProviderRequest::new(
            &session_id,
            if accepted { "dev-stub" } else { "codex" },
            if accepted { "slow-structured" } else { "codex" },
            "default",
            "model",
        )
        .with_agent_id(&agent_id);
        let mut run = crate::provider::RuntimeProviderRun::new(
            &run_id,
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "failed-note-submit".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("test".to_string()),
            },
        );
        run.mark_running();
        runtime
            .owned
            .provider_store
            .write()
            .insert_run_for_test(run.clone());
        runtime
            .owned
            .agent_store
            .record_failed_request_durably(
                &runtime.owned.durable_state_store,
                &agent_id,
                crate::agent::FailedRequest::new(
                    "earlier-failure",
                    "earlier request",
                    "rejected".to_string(),
                ),
            )
            .expect("prior failure should persist");
        runtime
            .enqueue_prompt_dispatch_after_liveness(&dispatch, &runtime.owned)
            .await
            .expect("mailbox enqueue should succeed");
        assert_eq!(
            failed_requests(&runtime, &agent_id).len(),
            1,
            "enqueue is not provider acceptance"
        );
        let finished = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let jobs = runtime
                    .owned
                    .provider_store
                    .drain_finished_structured_prompt_submit_jobs();
                if let Some(finished) = jobs.into_iter().next() {
                    break finished;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("actor should return its provider result");
        assert_eq!(
            finished.result.is_ok(),
            accepted,
            "actual provider submit result: {:?}",
            finished.result
        );
        (
            worktree,
            runtime,
            session_id,
            agent_id,
            observer_id,
            run_id,
            dispatch,
            finished,
        )
    }

    async fn reap_finished_submit(
        runtime: &KernelRuntimeState,
        app_reaper: bool,
        finished: crate::provider::FinishedProviderPromptSubmitJob,
    ) {
        runtime
            .owned
            .provider_store
            .push_finished_structured_prompt_submit_for_test(
                finished.session_id,
                finished.provider_run_id,
                finished.agent_id,
                finished.prompt_id,
                finished.result,
            );
        if app_reaper {
            runtime
                .with_app_side_effect(|app| app.reap_structured_prompt_jobs())
                .await;
        } else {
            runtime.owned.reap_structured_prompt_jobs();
        }
    }

    #[tokio::test]
    async fn failed_request_note_survives_mailbox_enqueue_until_provider_acceptance() {
        for accepted in [false, true] {
            let (_worktree, runtime, _, agent_id, _, _, _, finished) =
                runtime_with_finished_structured_submit(accepted).await;
            reap_finished_submit(&runtime, false, finished).await;
            let failed = failed_requests(&runtime, &agent_id);
            if accepted {
                assert!(
                    failed.is_empty(),
                    "accepted context must be consumed: {failed:?}"
                );
            } else {
                assert!(
                    failed
                        .iter()
                        .any(|note| note.prompt_id == "earlier-failure"),
                    "provider rejection must preserve undelivered note: {failed:?}"
                );
            }
        }
    }

    async fn assert_async_rejection_settlement(app_reaper: bool, stale: bool) {
        let (_worktree, runtime, session_id, agent_id, observer_id, run_id, dispatch, finished) =
            runtime_with_finished_structured_submit(false).await;
        let mut successor = None;
        if stale {
            runtime
                .owned
                .complete_local_prompt_without_advance(&session_id, &agent_id, Some(&run_id))
                .expect("B should settle before its late result");
            let run = runtime
                .owned
                .provider_store
                .get_run(&run_id)
                .expect("successor reuses the live provider");
            runtime
                .owned
                .session_store
                .set_active_provider_run(&session_id, Some(run.id().to_string()))
                .expect("successor provider should attach");
            let admitted = runtime
                .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                    session_id: session_id.clone(),
                    prompt: PromptQueueItem::new(
                        "successor-prompt",
                        &dispatch.source_attachment_id,
                        &agent_id,
                        "current successor request",
                        PromptStatus::Queued,
                    ),
                    force_queue: false,
                    refresh_projection: true,
                })
                .await
                .expect("successor prompt should admit");
            let PromptSubmissionOutcome::Started { prompt } = admitted.outcome else {
                panic!("successor should start");
            };
            runtime
                .owned
                .mark_active_prompt_delivery(
                    &session_id,
                    &agent_id,
                    prompt.id(),
                    crate::session::DurablePromptDeliveryPhase::Dispatching,
                    Some(run.id().to_string()),
                    None,
                )
                .expect("successor should own delivery");
            let agent_state = runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .unwrap()
                .state();
            successor = Some((prompt, run, agent_state));
        }
        reap_finished_submit(&runtime, app_reaper, finished).await;
        let failed = failed_requests(&runtime, &agent_id);
        assert!(
            failed
                .iter()
                .any(|note| note.prompt_id == "earlier-failure"),
            "earlier undelivered warning must survive"
        );
        if let Some((prompt, run, agent_state)) = successor {
            assert_eq!(
                failed.len(),
                1,
                "late B cannot mark successor request failed"
            );
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap();
            assert_eq!(
                runtime
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &agent_id)
                    .unwrap()
                    .id(),
                prompt.id()
            );
            assert_eq!(session.active_provider_run_id(), Some(run.id()));
            assert_eq!(
                runtime
                    .owned
                    .provider_store
                    .get_run(run.id())
                    .unwrap()
                    .state(),
                crate::provider::ProviderRunState::Running
            );
            assert_eq!(
                runtime
                    .owned
                    .agent_store
                    .get_agent(&agent_id)
                    .unwrap()
                    .state(),
                agent_state
            );
            assert!(not_carried_out_entries(&runtime, &session_id, &observer_id).is_empty());
        } else {
            assert_eq!(
                failed.len(),
                2,
                "rejected B must also be remembered: {failed:?}"
            );
            assert_eq!(failed[1].prompt_id, dispatch.prompt_id);
            assert_eq!(failed[1].excerpt, dispatch.prompt);
            assert_eq!(
                last_durable_failed_requests(&runtime)
                    .as_array()
                    .unwrap()
                    .len(),
                2
            );
            assert_eq!(
                not_carried_out_entries(&runtime, &session_id, &observer_id).len(),
                1
            );
        }
    }

    #[tokio::test]
    async fn async_rejection_settlement_cases() {
        {
            eprintln!("case: owned_async_rejection_records_current_failed_request");
            assert_async_rejection_settlement(false, false).await;
        }
        {
            eprintln!("case: owned_async_rejection_preserves_successor_prompt");
            assert_async_rejection_settlement(false, true).await;
        }
        {
            eprintln!("case: app_async_rejection_records_current_failed_request");
            assert_async_rejection_settlement(true, false).await;
        }
        {
            eprintln!("case: app_async_rejection_preserves_successor_prompt");
            assert_async_rejection_settlement(true, true).await;
        }
    }

    #[tokio::test]
    async fn claude_native_cancel_before_acknowledgement_settles_as_cancelled() {
        crate::test_support::isolated_env_test!();
        let (_worktree, runtime, session_id, agent_id, source_id, run, dispatch) =
            runtime_with_claude_headless_active_prompt().await;
        // The retirement fixture normally creates metadata only. This test
        // needs a live fake PTY for the native dispatch and abort paths.
        runtime
            .with_app_side_effect(|app| {
                crate::app::ProviderLaunchProcessRuntime::new(app).spawn_for_launch(&run)
            })
            .await
            .unwrap();
        let prompt_id = dispatch.prompt_id.clone();
        let marker = std::path::Path::new(&run.pty_env()["CHARIOX_CLAUDE_NATIVE_CONTEXT"])
            .with_file_name("active-prompt-id");
        // Seed the state after PTY injection, before UserPromptSubmit. This
        // fixture exercises acknowledgement/cancellation, not cold-start UI.
        std::fs::write(&marker, format!("injected:{prompt_id}")).unwrap();
        let origin = std::path::PathBuf::from(format!(
            "{}.approval-origin",
            run.pty_env()["CHARIOX_CLAUDE_NATIVE_CONTEXT"]
        ));
        runtime.spawn_prompt_dispatch(dispatch, runtime.provider_runtime_lanes.clone());
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if std::fs::read_to_string(&origin).ok().as_deref() == Some(prompt_id.as_str()) {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "dispatch must reach the native acknowledgement wait; failed={:?}",
                failed_requests(&runtime, &agent_id)
            )
        });
        let cancellation = runtime
            .owned
            .cancel_local_prompt(&session_id, &agent_id, &source_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            cancellation.cancellation.prompt.status(),
            PromptStatus::Cancelling
        );
        runtime.spawn_prompt_abort(
            cancellation.dispatch.unwrap(),
            runtime.provider_runtime_lanes.clone(),
        );
        // Stop owns the native process and must settle even if Claude never
        // acknowledges the exact prompt that was being dispatched.
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let session = runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .unwrap();
                if runtime
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &agent_id)
                    .is_none()
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the cancellation must settle without a provider acknowledgement");
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(run.id())
                .unwrap()
                .state(),
            crate::provider::ProviderRunState::Ended,
            "the unacknowledged turn's owned run is retired before settlement",
        );
        assert!(
            failed_requests(&runtime, &agent_id).is_empty(),
            "a cancelled native request must not be remembered as failed"
        );
        assert_ne!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .unwrap()
                .state(),
            crate::agent::AgentState::Error
        );
        let settlement = runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .unwrap()
            .unwrap();
        assert_eq!(
            settlement.metadata[crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY],
            "cancelled"
        );
        let history = runtime
            .owned
            .operational_history_store
            .load_session_events(&session_id, Some(&agent_id))
            .unwrap();
        assert!(!history.iter().any(|event| event
            .content
            .as_deref()
            .is_some_and(|text| text.contains("Provider prompt dispatch failed")
                || text.contains("Request not carried out"))));
    }

    #[tokio::test]
    async fn mp08_mp10_owned_cancellation_emits_completion_without_provider_output() {
        let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
            runtime_with_admitted_prompt().await;
        let source_id = dispatch.source_attachment_id.clone();
        runtime
            .enqueue_prompt_dispatch(&dispatch)
            .await
            .expect("prompt should reach the provider");
        runtime
            .owned
            .complete_local_prompt_without_advance(&session_id, &agent_id, Some(&provider_run_id))
            .expect("prompt should complete");
        submit_and_dispatch(
            &runtime,
            &session_id,
            &agent_id,
            &source_id,
            "after success",
        )
        .await;
        let cancelled = runtime
            .owned
            .cancel_local_prompt(&session_id, &agent_id, &source_id)
            .expect("cancellation should succeed")
            .expect("local cancellation should be owned");
        runtime
            .owned
            .finalize_local_prompt_cancellation_with_queued_advance(
                &session_id,
                &agent_id,
                cancelled.cancellation.prompt.id(),
                Some(&provider_run_id),
            )
            .expect("cancellation should finalize");
        let completion_id = format!("prompt-complete:{}", cancelled.cancellation.prompt.id());
        let records = runtime
            .owned
            .terminal_stream
            .drain_completion_records(&session_id, &observer_id);
        assert_eq!(records.iter().filter(|record| record.message_id == completion_id
            && record.provider_run_id == provider_run_id).count(), 1,
            "MP-08/MP-10: the actual owned-state worker path must project the cancelled prompt even when its provider emits no assistant completion");
        assert!(
            runtime
                .owned
                .finalize_local_prompt_cancellation_with_queued_advance(
                    &session_id,
                    &agent_id,
                    cancelled.cancellation.prompt.id(),
                    Some(&provider_run_id)
                )
                .is_err(),
            "retired cancellation cannot publish twice"
        );
        assert!(runtime
            .owned
            .terminal_stream
            .drain_completion_records(&session_id, &observer_id)
            .is_empty());
        submit_and_dispatch(&runtime, &session_id, &agent_id, &source_id, "after cancel").await;

        assert!(failed_requests(&runtime, &agent_id).is_empty());
        assert!(not_carried_out_entries(&runtime, &session_id, &observer_id).is_empty());
        assert!(provider_inputs_containing(&runtime, "Your previous request").is_empty());
    }

    async fn assert_provider_limit_records_failed_request(
        adapter: &str,
        provider: &str,
        message: &str,
        reason: &str,
    ) {
        let worktree =
            crate::test_support::TestWorktree::new(&format!("failed-request-{provider}"));
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should create");
        let observer = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "failed-request-observer",
                ClientCapabilityLevel::FullTerminal,
            ))
            .expect("observer should attach");
        let request =
            LaunchProviderRequest::new(session.id(), adapter, provider, "default", "model")
                .with_agent_id(agent.id());
        let mut run = crate::provider::RuntimeProviderRun::new(
            format!("failed-request-{provider}-run"),
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: format!("failed-request-{provider}"),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: (adapter != "claude")
                    .then(|| "ws://failed-request-test".to_string()),
            },
        );
        run.mark_running();
        app.providers_mut().insert_run_for_test(run.clone());
        app.sessions_mut()
            .set_active_provider_run(session.id(), Some(run.id().to_string()))
            .expect("run should become active");
        app.update_provider_run_projection(run.clone());
        let prompt = PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            observer.id(),
            agent.id(),
            "record r372-mcp-1, then r372-mcp-2",
            PromptStatus::Queued,
        );
        app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("prompt should start");
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;

        runtime
            .fail_owned_provider_prompt(session.id(), run.id(), message, false)
            .await
            .expect("provider failure should settle");

        let failed = failed_requests(&runtime, agent.id());
        assert_eq!(failed.len(), 1, "{provider}");
        assert_eq!(failed[0].excerpt, "record r372-mcp-1, then r372-mcp-2");
        assert_eq!(failed[0].reason, reason, "{provider}");
        assert_eq!(
            not_carried_out_entries(&runtime, session.id(), observer.id()),
            vec![format!(
                "Request not carried out: {reason}. It was dropped; send it again to retry."
            )],
            "{provider}"
        );
        assert!(runtime
            .owned
            .agent_store
            .delivered_hidden_context(&runtime.owned.durable_state_store, agent.id(), "")
            .unwrap()
            .starts_with(&format!(
                "Your previous request (\"record r372-mcp-1, then r372-mcp-2\") failed ({reason})"
            )));
    }

    #[tokio::test]
    async fn provider_limit_failures_record_the_failed_request_for_each_provider() {
        assert_provider_limit_records_failed_request(
            "claude",
            "claude-headless",
            "Provider prompt dispatch failed: You've hit your session limit · resets 8:30am",
            "You've hit your session limit · resets 8:30am",
        )
        .await;
        assert_provider_limit_records_failed_request(
            "codex",
            "codex",
            "Provider prompt dispatch failed: You exceeded your current quota, please check your plan and billing details.",
            "You exceeded your current quota, please check your plan and billing details",
        )
        .await;
        assert_provider_limit_records_failed_request(
            "opencode",
            "opencode",
            "Provider prompt dispatch failed: insufficient_quota",
            "insufficient_quota",
        )
        .await;
    }

    // The replacement is an unattended Claude launch. Without a vault setup token it
    // needs a portable login file, which the credential gate reads only on Linux.
    #[cfg_attr(
        not(target_os = "linux"),
        ignore = "unattended Claude launch needs a vault token or a Linux portable login"
    )]
    #[tokio::test]
    async fn claude_headless_ack_failure_retires_poisoned_provider_run() {
        crate::test_support::isolated_env_test!();
        if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
            eprintln!("SKIP claude_headless_ack_failure_retires_poisoned_provider_run: claude binary is absent");
            return;
        }
        let (_worktree, runtime, session_id, agent_id, source_id, provider_run, dispatch) =
            runtime_with_claude_headless_active_prompt().await;
        let PromptSubmissionOutcome::Queued {
            prompt: queued_prompt,
        } = runtime
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: PromptQueueItem::new(
                    "queued-after-poisoned-provider",
                    &source_id,
                    &agent_id,
                    "continue review on a fresh provider",
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .await
            .expect("replacement prompt should queue")
            .outcome
        else {
            panic!("replacement prompt should remain queued until failure settlement");
        };

        runtime
            .fail_prompt_dispatch(
                dispatch,
                DaemonError::LocalTransport {
                    operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                    message: "provider did not acknowledge prompt after PTY injection".to_string(),
                },
            )
            .await
            .expect_err("acknowledgement failure should remain observable");

        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(provider_run.id())
                .expect("poisoned provider run should remain represented")
                .state(),
            crate::provider::ProviderRunState::Ended,
        );
        let replacement_run = runtime
            .owned
            .provider_store
            .get_run_for_agent(&session_id, &agent_id)
            .expect("queued prompt should launch a replacement provider");
        assert_ne!(replacement_run.id(), provider_run.id());
        assert_eq!(
            replacement_run.state(),
            crate::provider::ProviderRunState::Running
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should resolve");
        assert_eq!(session.active_provider_run_id(), Some(replacement_run.id()));
        let active_prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("queued prompt should become active");
        assert_eq!(active_prompt.prompt(), queued_prompt.prompt());
        let agent = runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("agent should remain available");
        assert_eq!(
            agent.provider_resume_state().claude_session_id(),
            None,
            "the replacement must not reuse an unresponsive Claude resume session",
        );
        assert_eq!(
            replacement_run.resume_state().claude_session_id(),
            None,
            "the queued replacement must launch without the poisoned Claude session",
        );
        let tracking = runtime.owned.provider_process_tracking.snapshot();
        assert!(!tracking.run_processes.contains_key(provider_run.id()));
        assert!(tracking.processes.values().all(|process| !process
            .owner_provider_run_ids
            .iter()
            .any(|id| id == provider_run.id())));
    }

    #[tokio::test]
    async fn claude_headless_ack_failure_intent_finishes_resume_clear_after_restart() {
        crate::test_support::isolated_env_test!();
        if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
            eprintln!("SKIP claude_headless_ack_failure_intent_finishes_resume_clear_after_restart: claude binary is absent");
            return;
        }
        let (_worktree, runtime, session_id, agent_id, _, provider_run, dispatch) =
            runtime_with_claude_headless_active_prompt().await;
        let durable_path = runtime.owned.durable_state_store.path().to_path_buf();
        let connection = rusqlite::Connection::open(&durable_path)
            .expect("durable database should open for failure injection");
        connection
            .execute_batch(
                "CREATE TRIGGER fail_claude_resume_clear
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'agent.runtime_profile_updated'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected Claude resume clear persistence failure');
                 END;",
            )
            .expect("failure trigger should install");

        let result = runtime
            .fail_prompt_dispatch(
                dispatch,
                DaemonError::LocalTransport {
                    operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                    message: "provider did not acknowledge prompt after PTY injection".to_string(),
                },
            )
            .await;

        connection
            .execute_batch("DROP TRIGGER fail_claude_resume_clear;")
            .expect("failure trigger should be removed");
        let error = result.expect_err("durable failure must stop replacement admission");
        assert!(
            error
                .to_string()
                .contains("injected Claude resume clear persistence failure"),
            "{error}"
        );
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .expect("agent should remain available")
                .provider_resume_state()
                .claude_session_id(),
            Some("claude-session-poisoned"),
            "failed persistence must roll the in-memory resume clear back",
        );
        let durable_events = runtime
            .owned
            .durable_state_store
            .load_subject_events(&agent_id, 20)
            .expect("durable agent state should remain readable");
        assert_eq!(
            durable_events
                .last()
                .and_then(|event| event
                    .payload
                    .pointer("/agent/provider_resume_state/claude_session_id"))
                .and_then(serde_json::Value::as_str),
            Some("claude-session-poisoned"),
            "failed persistence must leave the prior durable resume state authoritative",
        );
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(provider_run.id())
                .expect("provider run should remain available")
                .state(),
            crate::provider::ProviderRunState::Running,
            "replacement admission must not retire the provider after a non-durable clear",
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available");
        let prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("the durable failure intent should retain the active prompt");
        assert_eq!(prompt.status(), crate::session::PromptStatus::Cancelling);
        assert!(
            prompt.durable_delivery_failure_pending(),
            "restart must be able to identify the exact failed delivery",
        );

        runtime
            .finalize_cancelled_local_prompt_after_restart(
                &session_id,
                &agent_id,
                &prompt,
                super::prompt_cancellation_owned_state::PromptEnding::Cancelled,
            )
            .await
            .expect("restart recovery should finish the durable failure intent");
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .expect("agent should remain available")
                .provider_resume_state()
                .claude_session_id(),
            None,
            "restart recovery must clear the poisoned resume before advancing",
        );
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(provider_run.id())
                .expect("failed provider run should remain auditable")
                .state(),
            crate::provider::ProviderRunState::Ended,
            "restart recovery must retire the poisoned provider run",
        );
    }

    #[tokio::test]
    async fn claude_headless_ack_failure_does_not_clear_resume_without_durable_intent() {
        crate::test_support::isolated_env_test!();
        if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
            eprintln!("SKIP claude_headless_ack_failure_does_not_clear_resume_without_durable_intent: claude binary is absent");
            return;
        }
        let (_worktree, runtime, session_id, agent_id, _, provider_run, dispatch) =
            runtime_with_claude_headless_active_prompt().await;
        let durable_path = runtime.owned.durable_state_store.path().to_path_buf();
        let connection = rusqlite::Connection::open(&durable_path)
            .expect("durable database should open for failure injection");
        connection
            .execute_batch(
                "CREATE TRIGGER fail_claude_prompt_cancellation
                 BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'session.prompt_state.updated'
                 BEGIN
                   SELECT RAISE(FAIL, 'injected prompt cancellation persistence failure');
                 END;",
            )
            .expect("failure trigger should install");

        let result = runtime
            .fail_prompt_dispatch(
                dispatch,
                DaemonError::LocalTransport {
                    operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                    message: "provider did not acknowledge prompt after PTY injection".to_string(),
                },
            )
            .await;

        connection
            .execute_batch("DROP TRIGGER fail_claude_prompt_cancellation;")
            .expect("failure trigger should be removed");
        let error = result.expect_err("non-durable cancellation must stop provider retirement");
        assert!(
            error
                .to_string()
                .contains("injected prompt cancellation persistence failure"),
            "{error}"
        );
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .expect("agent should remain available")
                .provider_resume_state()
                .claude_session_id(),
            Some("claude-session-poisoned"),
            "resume invalidation must not begin before the failure intent is durable",
        );
        let durable_agent_events = runtime
            .owned
            .durable_state_store
            .load_subject_events(&agent_id, 20)
            .expect("durable agent state should remain readable");
        assert_eq!(
            durable_agent_events
                .last()
                .and_then(|event| {
                    event
                        .payload
                        .pointer("/agent/provider_resume_state/claude_session_id")
                })
                .and_then(serde_json::Value::as_str),
            Some("claude-session-poisoned"),
            "the failed intent write must leave the prior durable resume authoritative",
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available");
        let prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("failed cancellation should leave the prompt retryable");
        assert_ne!(prompt.status(), crate::session::PromptStatus::Cancelling);
        assert_eq!(
            prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
        );
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(provider_run.id())
                .expect("provider should not retire before cancellation is durable")
                .state(),
            crate::provider::ProviderRunState::Running,
        );
        let durable_prompt_events = runtime
            .owned
            .durable_state_store
            .load_subject_events(&session_id, 20)
            .expect("durable prompt state should remain readable");
        assert_eq!(
            durable_prompt_events
                .iter()
                .rev()
                .find(|event| {
                    event.kind == crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND
                })
                .and_then(|event| event.payload.pointer("/private_states/0/delivery_phase"))
                .and_then(serde_json::Value::as_str),
            Some("dispatching"),
            "restart must recover a dispatching prompt with the poisoned resume already cleared",
        );
    }

    #[tokio::test]
    async fn claude_headless_late_resume_update_wins_before_delivery_phase_commit() {
        crate::test_support::isolated_env_test!();
        if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
            eprintln!("SKIP claude_headless_late_resume_update_wins_before_delivery_phase_commit: claude binary is absent");
            return;
        }
        let (_worktree, runtime, session_id, agent_id, _, provider_run, dispatch) =
            runtime_with_claude_headless_active_prompt().await;
        let current_resume_state =
            crate::provider::ProviderResumeState::from_claude_session_id("claude-session-current");
        runtime
            .owned
            .provider_store
            .apply_prompt_submit_acknowledgement(
                provider_run.id(),
                &crate::provider::ProviderPromptSubmitAcknowledgement {
                    resume_state: current_resume_state.clone(),
                },
            )
            .expect("late provider acknowledgement should update the run");
        runtime
            .owned
            .agent_store
            .set_agent_runtime_profile_durably(
                &runtime.owned.durable_state_store,
                &agent_id,
                "claude-headless",
                Some("claude-opus-5".to_string()),
                None,
                None,
                current_resume_state,
                Some(provider_run.id()),
                Some("prompt_delivery_acknowledged"),
            )
            .expect("late provider acknowledgement should persist atomically");

        runtime
            .fail_prompt_dispatch(
                dispatch,
                DaemonError::LocalTransport {
                    operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                    message: "provider did not acknowledge prompt after PTY injection".to_string(),
                },
            )
            .await
            .expect_err("the stale timeout should remain observable");

        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(provider_run.id())
                .expect("current provider should remain available")
                .state(),
            crate::provider::ProviderRunState::Running,
        );
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .expect("current agent should remain available")
                .provider_resume_state()
                .claude_session_id(),
            Some("claude-session-current"),
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available");
        let prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("the same active prompt must survive a superseded timeout");
        assert_eq!(prompt.status(), crate::session::PromptStatus::Dispatching);
        assert_eq!(
            prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
        );
        assert_eq!(
            prompt.durable_delivery_provider_session_id(),
            Some("claude-session-current"),
        );
        assert!(!prompt.durable_delivery_failure_pending());
        let durable_events = runtime
            .owned
            .durable_state_store
            .load_subject_events(&agent_id, 20)
            .expect("durable agent state should load");
        assert_eq!(
            durable_events
                .last()
                .and_then(|event| event
                    .payload
                    .pointer("/agent/provider_resume_state/claude_session_id"))
                .and_then(serde_json::Value::as_str),
            Some("claude-session-current"),
            "memory and the last durable event must agree after the late acknowledgement",
        );
    }

    #[tokio::test]
    async fn claude_headless_delivered_phase_wins_over_late_timeout() {
        crate::test_support::isolated_env_test!();
        if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
            eprintln!("SKIP claude_headless_delivered_phase_wins_over_late_timeout: claude binary is absent");
            return;
        }
        let (_worktree, runtime, session_id, agent_id, _, provider_run, dispatch) =
            runtime_with_claude_headless_active_prompt().await;
        runtime
            .owned
            .mark_active_prompt_delivery(
                &session_id,
                &agent_id,
                &dispatch.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(provider_run.id().to_string()),
                Some("claude-session-poisoned".to_string()),
            )
            .expect("late delivery acknowledgement should commit");

        runtime
            .fail_prompt_dispatch(
                dispatch,
                DaemonError::LocalTransport {
                    operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                    message: "provider did not acknowledge prompt after PTY injection".to_string(),
                },
            )
            .await
            .expect_err("the stale timeout should remain observable");

        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(provider_run.id())
                .expect("delivered provider should remain available")
                .state(),
            crate::provider::ProviderRunState::Running,
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available");
        assert_eq!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .expect("delivered prompt should remain active")
                .durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered),
        );
    }

    #[tokio::test]
    async fn claude_headless_delivery_settlement_claim_blocks_timeout_retirement() {
        crate::test_support::isolated_env_test!();
        if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
            eprintln!("SKIP claude_headless_delivery_settlement_claim_blocks_timeout_retirement: claude binary is absent");
            return;
        }
        let (_worktree, runtime, session_id, agent_id, _, provider_run, dispatch) =
            runtime_with_claude_headless_active_prompt().await;
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available");
        let acknowledgement_claim = runtime
            .owned
            .prompt_state_owner
            .try_claim_active_prompt_delivery_settlement(
                &session,
                &agent_id,
                &dispatch.prompt_id,
                provider_run.id(),
            )
            .expect("acknowledgement should claim the dispatch settlement");
        let prompt_id = dispatch.prompt_id.clone();

        runtime
            .fail_prompt_dispatch(
                dispatch,
                DaemonError::LocalTransport {
                    operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                    message: "provider did not acknowledge prompt after PTY injection".to_string(),
                },
            )
            .await
            .expect_err("the losing timeout should remain observable");

        runtime
            .owned
            .mark_active_prompt_delivery(
                &session_id,
                &agent_id,
                &prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(provider_run.id().to_string()),
                Some("claude-session-poisoned".to_string()),
            )
            .expect("the acknowledgement claim owner should commit delivery");
        drop(acknowledgement_claim);

        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(provider_run.id())
                .expect("acknowledged provider should remain available")
                .state(),
            crate::provider::ProviderRunState::Running,
        );
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .expect("acknowledged agent should remain available")
                .provider_resume_state()
                .claude_session_id(),
            Some("claude-session-poisoned"),
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available");
        assert_eq!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .expect("acknowledged prompt should remain active")
                .durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered),
        );
    }

    #[tokio::test]
    async fn stale_claude_headless_ack_failure_preserves_replacement_prompt_and_provider() {
        crate::test_support::isolated_env_test!();
        if cfg!(not(unix)) && crate::provider::resolve_claude_executable().is_err() {
            eprintln!("SKIP stale_claude_headless_ack_failure_preserves_replacement_prompt_and_provider: claude binary is absent");
            return;
        }
        let (_worktree, runtime, session_id, agent_id, source_id, provider_run, stale_dispatch) =
            runtime_with_claude_headless_active_prompt().await;
        runtime
            .owned
            .complete_local_prompt_without_advance(&session_id, &agent_id, Some(provider_run.id()))
            .expect("original prompt should settle");
        let replacement = runtime
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: PromptQueueItem::new(
                    "replacement-after-stale-claude-dispatch",
                    &source_id,
                    &agent_id,
                    "replacement prompt",
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .await
            .expect("replacement prompt should be admitted");
        let PromptSubmissionOutcome::Started { prompt } = replacement.outcome else {
            panic!("replacement prompt should start");
        };
        let replacement_resume_state =
            crate::provider::ProviderResumeState::from_claude_session_id("claude-session-current");
        runtime
            .owned
            .provider_store
            .apply_prompt_submit_acknowledgement(
                provider_run.id(),
                &crate::provider::ProviderPromptSubmitAcknowledgement {
                    resume_state: replacement_resume_state.clone(),
                },
            )
            .expect("replacement provider resume state should update");
        runtime
            .owned
            .agent_store
            .set_agent_runtime_profile_durably(
                &runtime.owned.durable_state_store,
                &agent_id,
                "claude-headless",
                Some("claude-opus-5".to_string()),
                None,
                None,
                replacement_resume_state,
                Some(provider_run.id()),
                Some("prompt_delivery_acknowledged"),
            )
            .expect("replacement resume state should persist atomically");

        runtime
            .fail_prompt_dispatch(
                stale_dispatch,
                DaemonError::LocalTransport {
                    operation: CLAUDE_HEADLESS_PROMPT_ACK_OPERATION,
                    message: "provider did not acknowledge prompt after PTY injection".to_string(),
                },
            )
            .await
            .expect_err("stale failure should remain observable");

        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(provider_run.id())
                .expect("replacement prompt provider should remain available")
                .state(),
            crate::provider::ProviderRunState::Running,
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .expect("session should remain available");
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("replacement prompt should remain active");
        assert_eq!(active.id(), prompt.id());
        let current_run = runtime
            .owned
            .provider_store
            .get_run(provider_run.id())
            .expect("replacement prompt provider should remain available");
        assert_eq!(
            current_run.resume_state().claude_session_id(),
            Some("claude-session-current"),
        );
        let current_agent = runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("replacement agent should remain available");
        assert_eq!(
            current_agent.provider_resume_state().claude_session_id(),
            Some("claude-session-current"),
        );
        let durable_events = runtime
            .owned
            .durable_state_store
            .load_subject_events(&agent_id, 20)
            .expect("replacement durable state should load");
        assert_eq!(
            durable_events
                .last()
                .and_then(|event| event
                    .payload
                    .pointer("/agent/provider_resume_state/claude_session_id"))
                .and_then(serde_json::Value::as_str),
            Some("claude-session-current"),
            "a stale acknowledgement failure must not replace the durable current session",
        );
        assert!(runtime
            .owned
            .provider_process_tracking
            .snapshot()
            .run_processes
            .contains_key(provider_run.id()));
    }

    #[tokio::test]
    async fn stale_dispatch_failure_does_not_settle_the_current_prompt() {
        let (_worktree, runtime, session_id, agent_id, observer_id, provider_run_id, dispatch) =
            runtime_with_admitted_prompt().await;

        let settlement = runtime
            .owned
            .settle_failed_local_prompt_without_advance(
                &session_id,
                &agent_id,
                "stale-prompt-id",
                &provider_run_id,
                "late dispatch failure",
                None,
            )
            .expect("stale failure should be ignored");
        assert!(settlement.is_none());

        let session = runtime
            .owned
            .session_snapshot(&session_id)
            .expect("current session should project");
        let active_prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("current prompt must remain active");
        assert_eq!(active_prompt.id(), dispatch.prompt_id);
        assert!(runtime
            .owned
            .terminal_stream
            .drain_completion_records(&session_id, &observer_id)
            .is_empty());
    }

    #[tokio::test]
    async fn stale_dispatch_failure_does_not_cancel_replacement_prompt() {
        let (
            _worktree,
            runtime,
            session_id,
            agent_id,
            _observer_id,
            provider_run_id,
            stale_dispatch,
        ) = runtime_with_admitted_prompt().await;

        runtime
            .owned
            .complete_local_prompt_without_advance(&session_id, &agent_id, Some(&provider_run_id))
            .expect("the original prompt should settle");
        let replacement = runtime
            .submit_prepared_prompt(crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: PromptQueueItem::new(
                    "replacement-prompt",
                    &stale_dispatch.source_attachment_id,
                    &agent_id,
                    "replacement prompt",
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .await
            .expect("replacement prompt should be admitted");
        let PromptSubmissionOutcome::Started { prompt } = replacement.outcome else {
            panic!("replacement prompt should start");
        };

        runtime
            .fail_prompt_dispatch(
                stale_dispatch,
                DaemonError::LocalTransport {
                    operation: "stale dispatch",
                    message: "late provider failure".to_string(),
                },
            )
            .await
            .expect_err("the original dispatch failure remains observable");

        let session = runtime
            .owned
            .session_snapshot(&session_id)
            .expect("session should remain available");
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("replacement prompt should remain active");
        assert_eq!(active.id(), prompt.id());
    }
    async fn mp11_retirement_launch_fixture(during_delay: bool) {
        crate::test_support::isolated_env_test!();
        let worktree = crate::test_support::TestWorktree::new("mp11-launch-retirement");
        let mut config = DaemonConfig::for_tests();
        config.provider_runtime_init_delay_ms = 300;
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, _) = KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), "dev-stub").with_alias("mp11-workflow"),
            )
            .unwrap();
        let app = Arc::new(Mutex::new(app));
        let mut runtime = owned_runtime_state(&app).await;
        let (run_id, _) = runtime
            .owned
            .workflow_ensure_provider_run(session.id(), agent.id(), false, None)
            .unwrap();
        let probe = crate::provider::ProviderCredentialDeliveryProbe::install(
            &run_id,
            &[("SYNTHETIC_CREDENTIAL", "synthetic")],
        );
        let mut credential = crate::provider::ProviderCredentialEnvironment::default();
        credential.insert(
            "SYNTHETIC_CREDENTIAL",
            zeroize::Zeroizing::new("synthetic".to_string()),
        );
        runtime
            .owned
            .retain_pending_provider_launch_credentials(&run_id, credential);
        if during_delay {
            runtime.spawn_detached_workflow_provider_launch(run_id.clone());
            tokio::time::timeout(std::time::Duration::from_secs(3), async {
                while !probe.observed_exactly("pty_spawn") {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            runtime
                .owned
                .provider_store
                .terminate_run_provider_only(session.id(), &run_id)
                .unwrap();
        } else {
            let wait = Arc::new(tokio::sync::Notify::new());
            runtime.observe_app_lock_wait_for_test(wait.clone());
            let held = app.lock().await;
            runtime.spawn_detached_workflow_provider_launch(run_id.clone());
            tokio::time::timeout(std::time::Duration::from_secs(3), wait.notified())
                .await
                .unwrap();
            runtime
                .owned
                .provider_store
                .terminate_run_provider_only(session.id(), &run_id)
                .unwrap();
            drop(held);
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while runtime
                .detached_workflow_provider_launches
                .lock()
                .unwrap()
                .contains(&run_id)
            {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        if !during_delay {
            assert!(
                !probe.observed_exactly("pty_spawn"),
                "retired run received spawn credentials"
            );
        }
        assert!(
            !probe.observed_exactly("runtime_binding"),
            "retired run received delayed binding credentials"
        );
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(&run_id)
                .unwrap()
                .state(),
            crate::provider::ProviderRunState::Ended
        );
    }
    #[tokio::test]
    async fn mp11_retirement_while_app_admission_waits_prevents_credential_spawn() {
        mp11_retirement_launch_fixture(false).await;
    }

    #[tokio::test]
    async fn mp11_retirement_during_init_delay_prevents_credential_binding() {
        mp11_retirement_launch_fixture(true).await;
    }
}
