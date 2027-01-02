// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Async direct-prompt dispatch entry points.
//!
//! This layer validates runtime state, starts or queues prompts, and hands provider-specific
//! submission work to the provider runtime without exposing owned-state internals to transports.

use super::prompt_queue_owned_state::RemoteQueuedPromptSteerPreparation;
use super::structured_prompt_dispatch::SteerReceipt;
use super::*;

pub const PRE_START_HISTORY_FLUSH_TIMEOUT: Duration = Duration::from_secs(30);
pub const PRE_START_APP_LOCK_TIMEOUT: Duration = Duration::from_secs(30);
pub const PRE_START_HISTORY_FLUSH_TIMEOUT_OP: &str = "pre_start_history_flush_timeout";
pub const PRE_START_APP_LOCK_TIMEOUT_OP: &str = "pre_start_app_lock_timeout";
pub const PRE_START_HISTORY_FLUSH_TIMEOUT_REASON: &str =
    "Starting this turn waited too long for the previous run's messages to finish saving, so Chariox ended the start. Use Resume to send the message once it clears.";
pub const PRE_START_APP_LOCK_TIMEOUT_REASON: &str =
    "Starting this turn waited too long for the kernel to become free, so Chariox ended the start. Use Resume to send the message once it clears.";
pub const PRE_START_QUEUED_HISTORY_FLUSH_TIMEOUT_NOTICE: &str =
    "This queued message is still waiting for the previous run's messages to finish saving and will start by itself once it clears.";
pub const PRE_START_QUEUED_APP_LOCK_TIMEOUT_NOTICE: &str =
    "This queued message is still waiting for the kernel to become free and will start by itself once it clears.";

#[cfg(any(test, feature = "test-support"))]
static PRE_START_HISTORY_FLUSH_TIMEOUT_OVERRIDE_MS: AtomicU64 = AtomicU64::new(0);
#[cfg(any(test, feature = "test-support"))]
static PRE_START_APP_LOCK_TIMEOUT_OVERRIDE_MS: AtomicU64 = AtomicU64::new(0);

#[cfg(any(test, feature = "test-support"))]
pub struct PreStartTimeoutOverrideGuard {
    slot: &'static AtomicU64,
    previous: u64,
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for PreStartTimeoutOverrideGuard {
    fn drop(&mut self) {
        self.slot.store(self.previous, Ordering::SeqCst);
    }
}

#[cfg(any(test, feature = "test-support"))]
fn install_pre_start_timeout_override(
    slot: &'static AtomicU64,
    duration: Duration,
) -> PreStartTimeoutOverrideGuard {
    let millis = duration.as_millis().clamp(1, u128::from(u64::MAX)) as u64;
    let previous = slot.swap(millis, Ordering::SeqCst);
    PreStartTimeoutOverrideGuard { slot, previous }
}

#[cfg(any(test, feature = "test-support"))]
pub fn override_pre_start_history_flush_timeout_for_test(
    duration: Duration,
) -> PreStartTimeoutOverrideGuard {
    install_pre_start_timeout_override(&PRE_START_HISTORY_FLUSH_TIMEOUT_OVERRIDE_MS, duration)
}

#[cfg(any(test, feature = "test-support"))]
pub fn override_pre_start_app_lock_timeout_for_test(
    duration: Duration,
) -> PreStartTimeoutOverrideGuard {
    install_pre_start_timeout_override(&PRE_START_APP_LOCK_TIMEOUT_OVERRIDE_MS, duration)
}

pub(super) fn pre_start_history_flush_timeout() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    {
        let override_ms = PRE_START_HISTORY_FLUSH_TIMEOUT_OVERRIDE_MS.load(Ordering::SeqCst);
        if override_ms > 0 {
            return Duration::from_millis(override_ms);
        }
    }
    PRE_START_HISTORY_FLUSH_TIMEOUT
}

pub(super) fn pre_start_app_lock_timeout() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    {
        let override_ms = PRE_START_APP_LOCK_TIMEOUT_OVERRIDE_MS.load(Ordering::SeqCst);
        if override_ms > 0 {
            return Duration::from_millis(override_ms);
        }
    }
    PRE_START_APP_LOCK_TIMEOUT
}

fn pre_start_timeout_reason(error: &DaemonError) -> Option<&str> {
    match error {
        DaemonError::LocalTransport { operation, message }
            if matches!(
                *operation,
                PRE_START_HISTORY_FLUSH_TIMEOUT_OP | PRE_START_APP_LOCK_TIMEOUT_OP
            ) =>
        {
            Some(message.as_str())
        }
        _ => None,
    }
}

pub(super) fn queued_pre_start_timeout_notice(error: &DaemonError) -> Option<&'static str> {
    match error {
        DaemonError::LocalTransport { operation, .. } => match *operation {
            PRE_START_HISTORY_FLUSH_TIMEOUT_OP => {
                Some(PRE_START_QUEUED_HISTORY_FLUSH_TIMEOUT_NOTICE)
            }
            PRE_START_APP_LOCK_TIMEOUT_OP => Some(PRE_START_QUEUED_APP_LOCK_TIMEOUT_NOTICE),
            _ => None,
        },
        _ => None,
    }
}

fn pre_start_timeout_without_resume_hint(error: DaemonError) -> DaemonError {
    match error {
        DaemonError::LocalTransport {
            operation: PRE_START_HISTORY_FLUSH_TIMEOUT_OP,
            ..
        } => DaemonError::LocalTransport {
            operation: PRE_START_HISTORY_FLUSH_TIMEOUT_OP,
            message: "Starting this turn waited too long for the previous run's messages to finish saving."
                .to_string(),
        },
        DaemonError::LocalTransport {
            operation: PRE_START_APP_LOCK_TIMEOUT_OP,
            ..
        } => DaemonError::LocalTransport {
            operation: PRE_START_APP_LOCK_TIMEOUT_OP,
            message: "Starting this turn waited too long for the kernel to become free.".to_string(),
        },
        other => other,
    }
}

/// Whether the provider confirmed a trigger's steer. `Unconfirmed` firings are
/// consumed, never replayed, because the provider may already hold them.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TriggerSteerDelivery {
    Confirmed,
    Unconfirmed,
}

pub struct RemoteQueuedPromptSteerReservation {
    prompt: crate::session::PromptQueueItem,
    id: u64,
}

impl RemoteQueuedPromptSteerReservation {
    pub fn new(prompt: crate::session::PromptQueueItem, id: u64) -> Self {
        Self { prompt, id }
    }

    fn id(&self) -> u64 {
        self.id
    }
}

impl Drop for RemoteQueuedPromptSteerReservation {
    fn drop(&mut self) {
        let _ = self.prompt.release_remote_steer(self.id);
    }
}

fn advance_next_remote_prompt_if_idle(
    app: &mut crate::app::DaemonApp,
    session_id: &str,
    agent_id: &str,
) -> Result<Option<crate::session::PromptQueueItem>, DaemonError> {
    if app
        .prompt_owner_active_prompt_for_agent(session_id, agent_id)?
        .is_some()
    {
        return Ok(None);
    }
    // The queue itself, never its shown copy: that one may still name a message that left.
    let Some(next) = app.prompt_owner_peek_next_queued_prompt(session_id, agent_id)? else {
        return Ok(None);
    };
    let agent = app.agents().get_agent(agent_id)?;
    let remote = agent
        .remote_execution()
        .cloned()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "advance remote queued prompt",
            message: format!("agent `{agent_id}` lost its remote binding"),
        })?;
    app.advance_next_queued_prompt_remote_with_workflow_dispatch(
        session_id,
        agent_id,
        &remote.worker_kernel_id,
        &remote.leased_agent_id,
        remote.relay_url.as_deref(),
        remote.relay_token.as_deref(),
        Some(&next),
    )
}

impl KernelRuntimeState {
    async fn release_failed_remote_steer_and_advance_if_idle(
        &self,
        session_id: &str,
        agent_id: &str,
        reservation: RemoteQueuedPromptSteerReservation,
    ) {
        let prompt_id = reservation.prompt.id().to_string();
        let reservation_id = reservation.id();
        let reserved_prompt = reservation.prompt.clone();
        let owned = &self.owned;
        let admitted = self
            .with_app_side_effect(|app| {
                if reserved_prompt.remote_steer_outcome_uncertainty().is_some() {
                    owned.clear_remote_queued_prompt_steer_uncertainty(
                        session_id,
                        agent_id,
                        &reserved_prompt,
                        reservation_id,
                    )?;
                }
                if !reserved_prompt.release_remote_steer(reservation_id) {
                    return Err(DaemonError::LocalTransport {
                        operation: "release rejected remote queued prompt steer",
                        message: format!(
                            "queued prompt `{prompt_id}` no longer matches its steer reservation"
                        ),
                    });
                }
                advance_next_remote_prompt_if_idle(app, session_id, agent_id)
            })
            .await;
        drop(reservation);
        self.start_what_waits_after_hold(session_id, agent_id);
        match admitted {
            Ok(_) => {}
            Err(error) => crate::logging::warn_with_fields(
                "daemon.remote_prompt_dispatch",
                "failed to advance queued prompt after rejected remote steer",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "error": error.to_string(),
                }),
            ),
        }
    }

    async fn uncertain_remote_steer_error(
        &self,
        session_id: &str,
        agent_id: &str,
        prepared: &RemoteQueuedPromptSteerPreparation,
        remote_execution: &crate::agent::RemoteAgentBinding,
        reservation: &RemoteQueuedPromptSteerReservation,
        cause: DaemonError,
    ) -> DaemonError {
        let target_home_prompt_id = prepared.target_active_prompt_id.clone();
        let worker_provider_run_id = remote_execution.active_worker_provider_run_id.clone();
        let worker_kernel_id = remote_execution.worker_kernel_id.clone();
        let worker_machine_id = remote_execution.worker_machine_id.clone();
        let execution_lease_id = remote_execution.execution_lease_id.clone();
        let leased_agent_id = remote_execution.leased_agent_id.clone();
        let queued_prompt = reservation.prompt.clone();
        let reservation_id = reservation.id();
        let owned = &self.owned;
        let persisted = self
            .with_app_side_effect(|_| {
                owned.mark_remote_queued_prompt_steer_uncertain(
                    session_id,
                    agent_id,
                    &queued_prompt,
                    reservation_id,
                    target_home_prompt_id.clone(),
                    worker_provider_run_id.clone(),
                    worker_kernel_id.clone(),
                    worker_machine_id.clone(),
                    execution_lease_id.clone(),
                    leased_agent_id.clone(),
                )
            })
            .await;
        let held = persisted.is_ok();
        // The person reads one plain sentence; the ids and both causes stay in the log.
        crate::logging::warn_with_fields(
            "daemon.remote_prompt_dispatch",
            "the worker did not confirm a queued steer",
            serde_json::json!({
                "session_id": session_id,
                "agent_id": agent_id,
                "queued_prompt_id": prepared.prompt.id(),
                "home_prompt_id": target_home_prompt_id,
                "worker_kernel_id": worker_kernel_id,
                "worker_provider_run_id": worker_provider_run_id,
                "held": held,
                "hold_error": persisted.err().map(|error| error.to_string()),
                "relay_result": cause.to_string(),
            }),
        );
        if held {
            self.spawn_remote_queued_steer_receipt_reconciliation(
                session_id.to_string(),
                agent_id.to_string(),
                queued_prompt.id().to_string(),
            );
        }
        DaemonError::RemoteQueuedSteerUnconfirmed {
            held,
            cause: Box::new(cause),
        }
    }

    pub fn spawn_remote_queued_steer_receipt_reconciliation(
        &self,
        session_id: String,
        agent_id: String,
        queued_prompt_id: String,
    ) {
        let key = (
            session_id.clone(),
            agent_id.clone(),
            queued_prompt_id.clone(),
        );
        let inserted = self
            .owned
            .remote_steer_receipt_reconciliations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(key.clone());
        if !inserted {
            return;
        }
        let state = self.clone();
        tokio::spawn(async move {
            let answered = super::held_remote_steer::ask_until_settled(
                "queued steer",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "queued_prompt_id": queued_prompt_id,
                }),
                || {
                    state.owned.held_remote_steer_turn_runs(
                        &session_id,
                        &agent_id,
                        &queued_prompt_id,
                    )
                },
                || async {
                    use super::prompt_queue_owned_state::RemoteQueuedPromptSteerReceiptSettlement::Pending;
                    state
                        .reconcile_remote_queued_steer_receipt_once(
                            &session_id,
                            &agent_id,
                            &queued_prompt_id,
                        )
                        .await
                        .map(|settlement| !matches!(settlement, Pending))
                },
            )
            .await;
            if !answered {
                state
                    .end_unanswered_remote_queued_steer(&session_id, &agent_id, &queued_prompt_id)
                    .await;
            }
            state
                .owned
                .remote_steer_receipt_reconciliations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&key);
            state.start_what_waits_after_hold(&session_id, &agent_id);
            state
                .end_task_of_late_steer(&session_id, &agent_id, &queued_prompt_id)
                .await;
        });
    }

    /// The turn is over and the other machine gave no exact answer: the message counts as maybe
    /// sent, and what waits behind it goes on.
    async fn end_unanswered_remote_queued_steer(
        &self,
        session_id: &str,
        agent_id: &str,
        queued_prompt_id: &str,
    ) {
        let owned = &self.owned;
        loop {
            let ended = self
                .with_app_side_effect(|app| {
                    owned.settle_held_remote_steer_unconfirmed(
                        session_id,
                        agent_id,
                        queued_prompt_id,
                    )?;
                    let remote = owned
                        .agent_store
                        .get_agent(agent_id)?
                        .remote_execution()
                        .is_some();
                    if remote {
                        advance_next_remote_prompt_if_idle(app, session_id, agent_id)?;
                    }
                    Ok::<_, DaemonError>(remote)
                })
                .await;
            let error = match ended {
                Ok(true) => return,
                // The agent moved to this machine meanwhile.
                Ok(false) => {
                    match self.spawn_idle_local_prompt_queue_promotion(session_id, agent_id) {
                        Ok(()) => return,
                        Err(error) => error,
                    }
                }
                Err(error) => error,
            };
            crate::logging::warn_with_fields(
                "daemon.remote_prompt_dispatch",
                "a held queued steer could not be ended yet; it is tried again",
                serde_json::json!({
                    "session_id": session_id,
                    "agent_id": agent_id,
                    "queued_prompt_id": queued_prompt_id,
                    "error": error.to_string(),
                }),
            );
            if owned.session_store.get_session(session_id).is_err()
                || owned.agent_store.get_agent(agent_id).is_err()
            {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        }
    }

    async fn reconcile_remote_queued_steer_receipt_once(
        &self,
        session_id: &str,
        agent_id: &str,
        queued_prompt_id: &str,
    ) -> Result<
        super::prompt_queue_owned_state::RemoteQueuedPromptSteerReceiptSettlement,
        DaemonError,
    > {
        let Some(query) = self.owned.remote_queued_prompt_steer_receipt_query(
            session_id,
            agent_id,
            queued_prompt_id,
        )?
        else {
            return Ok(super::prompt_queue_owned_state::RemoteQueuedPromptSteerReceiptSettlement::AlreadySettled);
        };
        let Some(receipt) =
            super::remote_prompt_worker_submission_runtime::query_remote_queued_steer_receipt(
                self,
                agent_id,
                queued_prompt_id,
                &query.worker_kernel_id,
                &query.worker_machine_id,
                &query.leased_agent_id,
                &query.target_home_prompt_id,
                &query.worker_provider_run_id,
                &query.execution_lease_id,
            )
            .await?
        else {
            // A conforming worker returns an exact accepted, dispatching, or
            // rejection-tombstone receipt. A missing response is not evidence
            // that the original relay request was never accepted.
            return Ok(
                super::prompt_queue_owned_state::RemoteQueuedPromptSteerReceiptSettlement::Pending,
            );
        };
        if receipt.worker_provider_run_id != query.worker_provider_run_id
            || receipt.target_home_prompt_id.as_deref()
                != Some(query.target_home_prompt_id.as_str())
            || receipt.execution_lease_id.as_deref() != Some(query.execution_lease_id.as_str())
        {
            return Err(DaemonError::LocalTransport {
                operation: "reconcile remote queued prompt steer",
                message: format!(
                    "worker receipt for queued prompt `{queued_prompt_id}` did not match its durable run, target, and lease"
                ),
            });
        }
        let owned = &self.owned;
        let settlement = self
            .with_app_side_effect(|app| {
                let settlement = owned.reconcile_remote_queued_prompt_steer_receipt(
                    session_id,
                    agent_id,
                    queued_prompt_id,
                    &receipt,
                )?;
                if !matches!(
                    &settlement,
                    super::prompt_queue_owned_state::RemoteQueuedPromptSteerReceiptSettlement::Pending
                ) {
                    // The hold may have outlived its turn: what waits now goes out.
                    advance_next_remote_prompt_if_idle(app, session_id, agent_id)?;
                }
                Ok::<_, DaemonError>(settlement)
            })
            .await?;
        Ok(settlement)
    }

    pub async fn steer_remote_agent_message(
        &self,
        session_id: &str,
        prompt: &crate::session::PromptQueueItem,
        expected_active_prompt_id: Option<&str>,
        allow_home_turn_change: bool,
    ) -> Result<Option<String>, DaemonError> {
        self.steer_remote_agent_message_for_turn(
            session_id,
            prompt,
            expected_active_prompt_id,
            None,
            allow_home_turn_change,
        )
        .await
    }

    pub async fn steer_remote_agent_message_for_turn(
        &self,
        session_id: &str,
        prompt: &crate::session::PromptQueueItem,
        expected_active_prompt: Option<&str>,
        expected_remote: Option<&crate::agent::RemoteAgentBinding>,
        allow_home_turn_change: bool,
    ) -> Result<Option<String>, DaemonError> {
        let owned = &self.owned;
        let agent_id = prompt.target_agent_id();
        let agent = owned.agent_store.get_agent(agent_id)?;
        let Some(remote_execution) = agent.remote_execution() else {
            return Ok(None);
        };
        if expected_remote.is_some_and(|expected| {
            !remote_steer_binding_identity_matches(Some(remote_execution), Some(expected))
                || remote_execution.active_worker_provider_run_id
                    != expected.active_worker_provider_run_id
        }) {
            return Err(DaemonError::LocalTransport {
                operation: "steer notification",
                message: "original remote binding changed before delivery".into(),
            });
        }
        let session = owned.session_store.get_session(session_id)?;
        let Some(active_prompt) = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent_id)
        else {
            return Ok(None);
        };
        if expected_active_prompt.is_some_and(|expected| expected != active_prompt.id()) {
            return Ok(None);
        }
        if active_prompt.status() != crate::session::PromptStatus::Running {
            if allow_home_turn_change {
                return Ok(None);
            }
            return Err(DaemonError::LocalTransport {
                operation: "steer agent message",
                message: "target agent is stopping; message was not delivered".to_string(),
            });
        }
        if active_prompt.is_external() {
            return Err(DaemonError::LocalTransport {
                operation: "steer agent message",
                message: "agent messages cannot steer an externally started provider turn"
                    .to_string(),
            });
        }
        if let Some(projected) = owned
            .provider_run_projection
            .get_for_agent(session_id, agent_id)
        {
            if !matches!(
                projected.state(),
                crate::provider::ProviderRunState::Starting
                    | crate::provider::ProviderRunState::Running
            ) {
                return Err(DaemonError::InvalidProviderRunState {
                    provider_run_id: projected.id().to_string(),
                    state: projected.state(),
                    operation: "steer agent message",
                });
            }
        }
        let worker_provider_run_id = remote_execution
            .active_worker_provider_run_id
            .clone()
            .ok_or_else(|| DaemonError::NoActiveProviderRun {
                session_id: session_id.to_string(),
            })?;
        let remote_prompt = prompt.prompt().to_string();
        let prompt_attachments = prompt.attachments().to_vec();
        let attachments = tokio::task::spawn_blocking(move || {
            crate::app::serialize_remote_prompt_attachments(&prompt_attachments)
        })
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "serialize remote agent message attachments",
            message: error.to_string(),
        })??;
        let payload = RemoteQueuedPromptSteerPayload {
            steer_id: prompt.id().to_string(),
            target_home_prompt_id: active_prompt.id().to_string(),
            prompt: remote_prompt,
            hidden_system_context: owned
                .hidden_context_with_instructions(agent_id, prompt.hidden_system_context())?,
            attachments,
        };
        let prepared = self
            .with_app_side_effect(|app| {
                let current_agent = owned.agent_store.get_agent(agent_id)?;
                let remote_execution =
                    current_agent.remote_execution().cloned().ok_or_else(|| {
                        DaemonError::LocalTransport {
                            operation: "steer agent message",
                            message: format!("agent `{agent_id}` is no longer remote"),
                        }
                    })?;
                let current_session = owned.session_store.get_session(session_id)?;
                let current_active = owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&current_session, agent_id);
                let Some(current_active) = current_active else {
                    if allow_home_turn_change {
                        return Ok(None);
                    }
                    return Err(DaemonError::NoActivePrompt {
                        session_id: session_id.to_string(),
                    });
                };
                if expected_remote.is_some_and(|expected| {
                    !remote_steer_binding_identity_matches(Some(&remote_execution), Some(expected))
                }) || current_active.id() != payload.target_home_prompt_id
                    || current_active.status() != crate::session::PromptStatus::Running
                    || remote_execution.active_worker_provider_run_id.as_deref()
                        != Some(worker_provider_run_id.as_str())
                {
                    if allow_home_turn_change {
                        return Ok(None);
                    }
                    return Err(DaemonError::LocalTransport {
                        operation: "steer agent message",
                        message: "active remote provider turn changed before delivery".to_string(),
                    });
                }
                Ok(Some((
                    remote_execution.clone(),
                    app.relay_config_for_remote_execution(&remote_execution),
                )))
            })
            .await?;
        let Some((remote_execution, relay_config)) = prepared else {
            return Ok(None);
        };
        let mut response =
            send_remote_queued_prompt_steer(&relay_config, &remote_execution, &payload, self, None)
                .await;
        if expected_active_prompt.is_none() {
            response = response.map_err(lost_turn_when_worker_forgot_the_lease);
        }
        let provider_run_id = match response? {
            RelayPeerResponse::LeasedPromptSteered {
                provider_run_id,
                steer_id,
                ..
            } if steer_id == payload.steer_id && provider_run_id == worker_provider_run_id => {
                provider_run_id
            }
            other => {
                return Err(DaemonError::LocalTransport {
                    operation: "read remote agent message steer response",
                    message: format!("unexpected remote message response: {other:?}"),
                });
            }
        };
        let projected_provider_run_id = crate::provider::projected_leased_provider_run_id(
            &remote_execution.leased_agent_id,
            &provider_run_id,
        );
        // The worker has accepted the steer. Ordinary steering can record its
        // history against that turn even if the home has already moved on.
        self.with_app_side_effect(|_app| {
            let current_agent = owned.agent_store.get_agent(agent_id)?;
            if !remote_steer_binding_identity_matches(
                current_agent.remote_execution(),
                Some(&remote_execution),
            ) {
                return Err(DaemonError::LocalTransport {
                    operation: "commit remote agent message steer",
                    message: "remote binding changed while the agent message was in flight"
                        .to_string(),
                });
            }
            let current_session = owned.session_store.get_session(session_id)?;
            let current_active = owned
                .prompt_state_owner
                .active_prompt_for_agent(&current_session, agent_id);
            if !allow_home_turn_change
                && (current_active.as_ref().is_none_or(|active| {
                    active.id() != payload.target_home_prompt_id
                        || active.status() != crate::session::PromptStatus::Running
                }) || current_agent
                    .remote_execution()
                    .and_then(|binding| binding.active_worker_provider_run_id.as_deref())
                    != Some(worker_provider_run_id.as_str()))
            {
                return Err(DaemonError::LocalTransport {
                    operation: "commit remote agent message steer",
                    message:
                        "active remote provider turn changed while the agent message was in flight"
                            .to_string(),
                });
            }
            let sequence = owned.append_steering_prompt_history(
                session_id,
                &provider_run_id,
                &payload.target_home_prompt_id,
                prompt.source_attachment_id(),
                agent_id,
                prompt.id(),
                prompt.prompt(),
                prompt.attachments(),
                prompt.prompt_origin(),
            )?;
            owned.echo_steering_prompt_to_other_attachments(
                session_id,
                &projected_provider_run_id,
                agent_id,
                prompt.id(),
                prompt.source_attachment_id(),
                prompt.source_attachment_id(),
                prompt.prompt(),
                prompt.attachments(),
                prompt.prompt_origin(),
                Some(sequence),
            );
            Ok(Some(projected_provider_run_id))
        })
        .await
    }

    pub async fn submit_prepared_prompt(
        &self,
        prepared: crate::app::KernelPreparedPromptSubmission,
    ) -> Result<crate::app::KernelPromptSubmission, DaemonError> {
        self.submit_prepared_prompt_with_queue_policy(prepared, true)
            .await
    }

    pub async fn submit_prepared_prompt_with_external_authority(
        &self,
        prepared: crate::app::KernelPreparedPromptSubmission,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
        agent_user: Option<&str>,
    ) -> Result<crate::app::KernelPromptSubmission, DaemonError> {
        self.submit_prepared_prompt_authorized(prepared, true, authority, None, agent_user)
            .await
    }

    pub async fn submit_prepared_prompt_with_queue_policy(
        &self,
        prepared: crate::app::KernelPreparedPromptSubmission,
        allow_queue: bool,
    ) -> Result<crate::app::KernelPromptSubmission, DaemonError> {
        self.submit_prepared_prompt_authorized(prepared, allow_queue, None, None, None)
            .await
    }

    pub async fn submit_prepared_agent_trigger_prompt(
        &self,
        prepared: crate::app::KernelPreparedPromptSubmission,
        claim: Option<&crate::session::AgentTriggerDispatch>,
    ) -> Result<crate::app::KernelPromptSubmission, DaemonError> {
        self.submit_prepared_prompt_authorized(prepared, true, None, claim, None)
            .await
    }

    pub fn resolve_app_prompt_target(
        &self,
        owner: &str,
        target_id: &str,
        room_id: Option<&str>,
    ) -> Result<(String, String, String), (&'static str, &'static str)> {
        let agent = self
            .owned
            .agent_store
            .get_agent(target_id)
            .map_err(|_| ("AGENT_NOT_FOUND", "Target agent not found"))?;
        if agent.archived() {
            return Err(("AGENT_UNAVAILABLE", "Target agent is archived"));
        }
        if agent.hidden() || agent.parent_agent_id().is_some() {
            return Err(("AGENT_NOT_FOUND", "Target agent not found"));
        }
        let session = self
            .owned
            .session_store
            .get_session(agent.session_id())
            .map_err(|_| ("AGENT_NOT_FOUND", "Target Room not found"))?;
        if session.status() == crate::session::SessionStatus::Ended
            || (session.is_hidden() && session.assistant().is_none())
            || !self.acts_for_room_owner(&session, owner)
        {
            return Err(("AGENT_NOT_FOUND", "Target agent not found"));
        }
        if let Some(requested_room_id) = room_id.map(str::trim).filter(|room| !room.is_empty()) {
            if requested_room_id != session.id() {
                return Err((
                    "INVALID_ARGUMENT",
                    "roomId does not match the target agent's Room",
                ));
            }
        }
        let source_attachment_id = self
            .owned
            .ensure_agent_trigger_attachment(session.id())
            .map_err(|_| ("PROMPT_FAILED", "Could not attach prompt source to Room"))?;
        let prompt_id = self.owned.session_store.reserve_prompt_id();
        Ok((session.id().to_owned(), source_attachment_id, prompt_id))
    }

    pub async fn submit_app_agent_prompt(
        &self,
        session_id: String,
        prompt: crate::session::PromptQueueItem,
    ) -> Result<String, DaemonError> {
        let mut submission = self
            .submit_prepared_agent_trigger_prompt(
                crate::app::KernelPreparedPromptSubmission {
                    session_id,
                    prompt,
                    force_queue: false,
                    refresh_projection: true,
                },
                None,
            )
            .await?;
        let prompt_id = match &submission.outcome {
            crate::session::PromptSubmissionOutcome::Started { prompt } => {
                if let Some(runtime_dispatch) = submission.dispatch.as_ref() {
                    self.start_active_turn_with_trace_id(
                        &runtime_dispatch.session_id,
                        &runtime_dispatch.agent_id,
                        prompt.id(),
                        &runtime_dispatch.provider_run_id,
                        "app-agent-prompt",
                    );
                }
                prompt.id().to_owned()
            }
            crate::session::PromptSubmissionOutcome::Queued { prompt } => prompt.id().to_owned(),
        };
        if let Some(runtime_dispatch) = submission.dispatch.take() {
            self.spawn_prompt_dispatch(runtime_dispatch, self.provider_runtime_lanes.clone());
        }
        if let Some(remote_dispatch) = submission.remote_dispatch.take() {
            self.spawn_remote_prompt_dispatch(remote_dispatch);
        }
        Ok(prompt_id)
    }

    async fn submit_prepared_prompt_authorized(
        &self,
        mut prepared: crate::app::KernelPreparedPromptSubmission,
        allow_queue: bool,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
        trigger_claim: Option<&crate::session::AgentTriggerDispatch>,
        agent_user: Option<&str>,
    ) -> Result<crate::app::KernelPromptSubmission, DaemonError> {
        // MP-08 / MP-11: delegated prompts also retain the room caller's epoch
        // and typed authority, including after waiting to launch a cold peer.
        let authorize = || -> Result<(), DaemonError> {
            self.authorize_current_external_command()?;
            self.authorize_prompt_command(authority)?;
            if let Some(claim) = trigger_claim {
                self.owned.ensure_current_agent_trigger_claim(claim)?;
            }
            Ok(())
        };
        authorize()?;
        self.owned.require_publication_activation()?;
        if self
            .owned
            .agent_store
            .get_agent(prepared.prompt.target_agent_id())?
            .archived()
        {
            return Err(DaemonError::LocalTransport {
                operation: "submit prompt",
                message: "Unarchive this agent before sending it work.".into(),
            });
        }

        if self.owned.config_projection.snapshot().room_agent_tools {
            prepared
                .prepare_task_prompt_identity(|| self.owned.session_store.reserve_prompt_id())?;
        }
        {
            let owned = &self.owned;
            let session = owned.session_store.get_session(&prepared.session_id)?;
            if let Some(outcome) = owned
                .prompt_state_owner
                .replay_durable_submission(&session, &prepared.prompt)?
            {
                return Ok(crate::app::KernelPromptSubmission {
                    outcome,
                    session: owned.session_snapshot(&prepared.session_id)?,
                    dispatch: None,
                    remote_dispatch: None,
                });
            }
            owned.ensure_agent_before_deadline(
                &prepared.session_id,
                prepared.prompt.target_agent_id(),
            )?;
            owned.validate_goal_prompt(&prepared, agent_user)?;
            let delegated_parent = self.delegated_prompt_parent()?;
            // Admit the prompt's task before pre-start preparation so an early Stop cancels the
            // task and returns AgentWorkUpdated (matching Stop during provider startup) instead of
            // NothingToStop. A02 below withdraws the task if preparation or submission fails.
            let admitted = self.owned.admit_agent_task(&prepared)?;
            // Boxed: keeps the outer submission future small on deep call stacks.
            let submission = Box::pin(async {
                // Row 2058: track pre-start prompt preparation so a Stop arriving while account or
                // model discovery runs cancels promptly instead of waiting behind the whole start.
                let mut prep_guard = (!prepared.force_queue
                    && !self.agent_has_active_prompt(
                        &prepared.session_id,
                        prepared.prompt.target_agent_id(),
                    )?)
                .then(|| {
                    self.owned.provider_store.begin_preparing_prompt_start(
                        &prepared.session_id,
                        prepared.prompt.target_agent_id(),
                    )
                });
                let prep_cancel = prep_guard
                    .as_ref()
                    .map(|guard| guard.cancellation().clone());
                let mut stopped_start = None;
                let pre_start_result = async {
                    self.refresh_unknown_prompt_account(
                        &prepared.session_id,
                        prepared.prompt.target_agent_id(),
                    )
                    .await?;
                    self.resolve_prompt_agent_selection(
                        &prepared.session_id,
                        prepared.prompt.target_agent_id(),
                    )
                    .await
                };
                if let Some(cancel) = prep_cancel.as_ref() {
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => {
                            stopped_start = prep_guard.as_ref().and_then(|guard| guard.stopped_by());
                        }
                        result = pre_start_result => {
                            result?;
                        }
                    }
                } else {
                    pre_start_result.await?;
                }
                if stopped_start.is_none() {
                    stopped_start = prep_guard.as_ref().and_then(|guard| guard.stopped_by());
                }
                authorize()?;
                // A submit that may queue never waits for a person: when the Vault is locked the
                // prompt waits in the queue on the Room's unlock card.
                let vault_use = if allow_queue {
                    super::runtime_vault_unlock_state::VAULT_ADMIT_PROMPT
                } else {
                    "launch provider run"
                };
                let launch_wait = self
                    .owned
                    .prompt_state_owner
                    .provider_launch_wait()
                    .filter(|_| {
                        !prepared.force_queue
                            && self
                                .owned
                                .agent_store
                                .get_agent(prepared.prompt.target_agent_id())
                                .is_ok_and(|agent| agent.remote_execution().is_none())
                    });
                let awaiting_vault = if stopped_start.is_some() {
                    false
                } else if launch_wait.is_some() {
                    prepared.prompt.set_launch_wait(launch_wait);
                    false
                } else {
                    let prep_maintenance = async {
                        self.limit_local_run_for_next_turn(
                            &prepared.session_id,
                            prepared.prompt.target_agent_id(),
                        )
                        .await?;
                        if !prepared.force_queue {
                            self.retire_stale_local_run_for_next_turn(
                                &prepared.session_id,
                                prepared.prompt.target_agent_id(),
                                true,
                            )
                            .await?;
                        }
                        Ok::<(), DaemonError>(())
                    };
                    if let Some(cancel) = prep_cancel.as_ref() {
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => {
                                stopped_start = prep_guard.as_ref().and_then(|guard| guard.stopped_by());
                            }
                            result = prep_maintenance => {
                                result?;
                            }
                        }
                    } else {
                        prep_maintenance.await?;
                    }
                    if stopped_start.is_none() {
                        stopped_start = prep_guard.as_ref().and_then(|guard| guard.stopped_by());
                    }
                    if stopped_start.is_some() {
                        false
                    } else {
                        let start_authority = self.with_external_command_authority(authority);
                        let refresh_future = start_authority.refresh_project_prompt_provider(
                            &prepared.session_id,
                            prepared.prompt.target_agent_id(),
                            vault_use,
                        );
                        let refreshed = if let Some(cancel) = prep_cancel.as_ref() {
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => {
                                    stopped_start = prep_guard.as_ref().and_then(|guard| guard.stopped_by());
                                    Ok(None)
                                }
                                refreshed = refresh_future => refreshed,
                            }
                        } else {
                            refresh_future.await
                        };
                        if stopped_start.is_some() {
                            false
                        } else {
                            match refreshed {
                                Err(error)
                                    if allow_queue
                                        && super::runtime_vault_unlock_state::is_vault_unlock_card_open(
                                            &error,
                                        ) =>
                                {
                                    true
                                }
                                refreshed => {
                                    if let Some(PromptProviderStart::Stopped(by)) = refreshed? {
                                        stopped_start = Some(by);
                                    }
                                    false
                                }
                            }
                        }
                    }
                };
                authorize()?;
                let goal_waits = self.owned.goal_prompt_waits_in_queue(
                    &prepared,
                    awaiting_vault || prepared.prompt.launch_wait().is_some(),
                )?;
                // Until this submission ends, a Resume of the goal it starts must wait for it.
                let _first_message = self.owned.goal_first_messages.send(prepared.prompt.id());
                self.owned
                    .admit_goal_prompt(&mut prepared, goal_waits, agent_user)?;
                authorize()?;
                if let Some(stopped_by) = stopped_start
                    .or_else(|| prep_guard.as_ref().and_then(|guard| guard.stopped_by()))
                {
                    return self.settle_prompt_of_stopped_start(&prepared, stopped_by);
                }
                if awaiting_vault {
                    return self.queue_prompt_for_vault_unlock(&prepared).await;
                }
                if let Some(mut submission) =
                    owned.submit_local_prepared_prompt_with_queue_policy(&prepared, allow_queue)?
                {
                    self.finish_owned_prompt_submission(&mut submission, prepared.force_queue)
                        .await?;
                    return Ok(submission);
                }
                authorize()?;
                if let Some(mut submission) =
                    owned.submit_remote_prepared_prompt_with_queue_policy(&prepared, allow_queue)?
                {
                    self.finish_owned_prompt_submission(&mut submission, prepared.force_queue)
                        .await?;
                    self.spawn_remote_prompt_projection_drain_if_needed(&submission);
                    return Ok(submission);
                }
                let session_id = prepared.session_id.clone();
                let target_agent_id = prepared.prompt.target_agent_id().to_string();
                let attachment_id = prepared.prompt.source_attachment_id().to_string();
                let mut has_active = owned
                    .prompt_state_owner
                    .active_prompt_for_agent(
                        &owned.session_store.get_session(&session_id)?,
                        &target_agent_id,
                    )
                    .is_some();
                if !has_active
                    && !prepared.force_queue
                    && owned
                        .local_run_settings_stale_for_next_turn(&session_id, &target_agent_id)?
                {
                    let retire =
                        self.retire_stale_local_run_for_next_turn(&session_id, &target_agent_id, false);
                    if let Some(cancel) = prep_cancel.as_ref() {
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => {
                                if let Some(stopped_by) =
                                    prep_guard.as_ref().and_then(|guard| guard.stopped_by())
                                {
                                    authorize()?;
                                    return self.settle_prompt_of_stopped_start(&prepared, stopped_by);
                                }
                            }
                            result = retire => {
                                result?;
                            }
                        }
                    } else {
                        retire.await?;
                    }
                    has_active = owned
                        .prompt_state_owner
                        .active_prompt_for_agent(
                            &owned.session_store.get_session(&session_id)?,
                            &target_agent_id,
                        )
                        .is_some();
                }
                let has_run = owned
                    .provider_store
                    .get_run_for_agent(&session_id, &target_agent_id)
                    .is_some();
                if has_active || has_run {
                    authorize()?;
                    if let Some(mut submission) = owned
                        .submit_local_prepared_prompt_with_queue_policy(&prepared, allow_queue)?
                    {
                        self.finish_owned_prompt_submission(&mut submission, prepared.force_queue)
                            .await?;
                        return Ok(submission);
                    }
                } else {
                    let is_remote_agent = owned
                        .agent_store
                        .get_agent(&target_agent_id)?
                        .remote_execution()
                        .is_some();
                    authorize()?;
                    let mut starting_workflow_run = None;
                    let mut workflow_run_retirement = None;
                    let mut _starting_prompt_guard = None;
                    if crate::scheduler::runtime::is_workflow_prompt_attachment(&attachment_id) {
                        let fresh_context = owned.workflow_prompt_requires_fresh_provider_context(
                            &session_id,
                            &target_agent_id,
                            &prepared.prompt,
                        )?;
                        let (provider_run_id, retired_provider_run_id) = owned
                            .workflow_ensure_provider_run(
                                &session_id,
                                &target_agent_id,
                                fresh_context,
                                prepared.prompt.workflow_node_run_id(),
                            )?;
                        if let Some(retired) = retired_provider_run_id {
                            workflow_run_retirement = Some((provider_run_id.clone(), retired));
                        }
                        // A workflow prompt waits in the queue for the cold process it just
                        // asked for, and the detached launch below starts it.
                        starting_workflow_run = owned
                            .provider_store
                            .get_run(&provider_run_id)
                            .ok()
                            .filter(|run| {
                                run.state() == crate::provider::ProviderRunState::Starting
                            })
                            .map(|run| run.id().to_string());
                    } else if is_remote_agent {
                        if let Some(mut submission) = owned
                            .submit_remote_prepared_prompt_with_queue_policy(
                                &prepared,
                                allow_queue,
                            )?
                        {
                            self.finish_owned_prompt_submission(
                                &mut submission,
                                prepared.force_queue,
                            )
                            .await?;
                            self.spawn_remote_prompt_projection_drain_if_needed(&submission);
                            return Ok(submission);
                        }
                    } else {
                        // A cold launch (first prompt after a restart) may need the
                        // locked Vault, e.g. for a Claude token: the card opens in the
                        // Room and the prompt waits for it in the queue (`vault_use`).
                        enum ColdLaunchAttempt {
                            Started(Box<crate::app::PromptProviderRun>),
                            Stopped(crate::durable_state::agent_lifecycle::CancelInitiator),
                        }
                        let (launch_cancelled, started) = {
                            let launch_future = self.with_project_prompt_environment(
                                &session_id,
                                &target_agent_id,
                                vault_use,
                                |app| {
                                    // The app mutex can outlive the grant. Reauthorize only
                                    // after acquiring it, before launching a cold provider.
                                    authorize()?;
                                    if let Some(stopped_by) =
                                        prep_guard.as_ref().and_then(|guard| guard.stopped_by())
                                    {
                                        return Ok(ColdLaunchAttempt::Stopped(stopped_by));
                                    }
                                    let run = app.start_prompt_provider_run_for_turn(
                                        &session_id,
                                        &target_agent_id,
                                        prepared.prompt.id(),
                                    )?;
                                    // Hand off atomically from pre-start preparation to the now-registered
                                    // Starting run so a concurrent Stop never falls in the gap.
                                    if let Some(stopped_by) = prep_guard
                                        .as_mut()
                                        .and_then(|guard| guard.finish_and_take_stopped_by())
                                    {
                                        if !matches!(run, crate::app::PromptProviderRun::Ready(_)) {
                                            let run_id = run.provider_run_id().to_string();
                                            let _ = app
                                                .providers()
                                                .note_start_stopped(&run_id, stopped_by);
                                            let _ = app.end_agent_provider_run(
                                                &session_id,
                                                &target_agent_id,
                                            );
                                        }
                                        return Ok(ColdLaunchAttempt::Stopped(stopped_by));
                                    }
                                    Ok(ColdLaunchAttempt::Started(Box::new(run)))
                                },
                            );
                            if let Some(cancel) = prep_cancel.as_ref() {
                                tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => (
                                        true,
                                        Ok(ColdLaunchAttempt::Stopped(
                                            crate::durable_state::agent_lifecycle::CancelInitiator::Owner,
                                        )),
                                    ),
                                    started = launch_future => (false, started),
                                }
                            } else {
                                (false, launch_future.await)
                            }
                        };
                        let started = if launch_cancelled {
                            if let Some(stopped_by) =
                                prep_guard.as_ref().and_then(|guard| guard.stopped_by())
                            {
                                Ok(ColdLaunchAttempt::Stopped(stopped_by))
                            } else {
                                Err(DaemonError::LocalTransport {
                                    operation: "submit prepared prompt",
                                    message: "Chariox stopped while starting this turn. Send the message again once Chariox is back.".to_string(),
                                })
                            }
                        } else {
                            started
                        };
                        match started {
                            Err(error)
                                if allow_queue
                                    && super::runtime_vault_unlock_state::is_vault_unlock_card_open(
                                        &error,
                                    ) =>
                            {
                                authorize()?;
                                return self.queue_prompt_for_vault_unlock(&prepared).await;
                            }
                            Ok(ColdLaunchAttempt::Stopped(stopped_by)) => {
                                authorize()?;
                                return self.settle_prompt_of_stopped_start(&prepared, stopped_by);
                            }
                            Ok(ColdLaunchAttempt::Started(started)) => {
                                _starting_prompt_guard =
                                    started.starting_target().map(|(session_id, agent_id)| {
                                        self.owned
                                            .session_projection
                                            .begin_starting_prompt_run(session_id, agent_id)
                                    });
                                if let PromptProviderStart::Stopped(stopped_by) =
                                    self.finish_prompt_provider_start(*started).await?
                                {
                                    authorize()?;
                                    return self
                                        .settle_prompt_of_stopped_start(&prepared, stopped_by);
                                }
                            }
                            Err(error) => return Err(error),
                        }
                    };
                    authorize()?;
                    if let Some(mut submission) = owned
                        .submit_local_prepared_prompt_with_queue_policy(
                            &prepared,
                            allow_queue || starting_workflow_run.is_some(),
                        )?
                    {
                        self.finish_owned_prompt_submission(&mut submission, prepared.force_queue)
                            .await?;
                        if starting_workflow_run.is_some() || workflow_run_retirement.is_some() {
                            let mut dispatches = WorkflowPromptDispatches::default();
                            if let Some((provider_run_id, retired)) = workflow_run_retirement {
                                dispatches.retire_provider_before_launch(provider_run_id, retired);
                            }
                            if let Some(provider_run_id) = starting_workflow_run {
                                dispatches.starting_provider_runs.push(provider_run_id);
                            }
                            self.spawn_workflow_prompt_dispatches(dispatches);
                        }
                        return Ok(submission);
                    }
                }
                Err(DaemonError::LocalTransport {
                    operation: "submit prepared prompt",
                    message:
                        "owned prompt runtime could not admit prompt without side-effect completion"
                            .to_string(),
                })
            })
            .await;
            let submission = match submission {
                Err(error) if pre_start_timeout_reason(&error).is_some() => {
                    // Inbox wakes retry automatically on their own backoff, and worker hidden
                    // backing rooms report the error back to their home kernel; neither should
                    // settle as a human-blocked turn that asks for Resume.
                    let is_inbox_delivery = self
                        .owned
                        .durable_state_store
                        .agent_event_for_prompt(
                            &prepared.session_id,
                            prepared.prompt.target_agent_id(),
                            prepared.prompt.id(),
                        )
                        .ok()
                        .flatten()
                        .is_some();
                    let is_hidden_backing_room = self
                        .owned
                        .session_store
                        .get_session(&prepared.session_id)
                        .is_ok_and(|session| session.is_hidden());
                    if is_inbox_delivery || is_hidden_backing_room {
                        Err(pre_start_timeout_without_resume_hint(error))
                    } else {
                        let reason = pre_start_timeout_reason(&error)
                            .expect("pre-start timeout reason checked above")
                            .to_string();
                        match authorize() {
                            Ok(()) => {
                                match self.settle_prompt_of_timed_out_start(&prepared, &reason) {
                                    Ok((settled, history_persist)) => {
                                        if let Some(handle) = history_persist {
                                            let _ = tokio::time::timeout(
                                                std::time::Duration::from_millis(200),
                                                handle,
                                            )
                                            .await;
                                        }
                                        Ok(settled)
                                    }
                                    Err(_) => Err(error),
                                }
                            }
                            Err(auth_error) => Err(auth_error),
                        }
                    }
                }
                other => other,
            };
            // A02: a rejected submission must not leave a task that later
            // blocks on the owner for work that never started.
            // One that a Stop cancelled during the start stays cancelled.
            if submission.is_err() && admitted {
                let stopped = self
                    .owned
                    .durable_state_store
                    .agent_task(prepared.prompt.id())?
                    .is_some_and(|task| {
                        task.state
                            == crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
                    });
                if !stopped {
                    self.owned.withdraw_agent_task(prepared.prompt.id())?;
                }
            }
            if submission.is_ok() {
                self.reconcile_delegated_prompt(delegated_parent, &prepared);
            }
            submission
        }
    }

    /// A prompt whose start needs the locked Vault: the unlock card is open in the Room, the
    /// prompt waits in its agent's queue, and the queue starts it once the Vault is unlocked.
    async fn queue_prompt_for_vault_unlock(
        &self,
        prepared: &crate::app::KernelPreparedPromptSubmission,
    ) -> Result<crate::app::KernelPromptSubmission, DaemonError> {
        let mut submission = self.owned.queue_local_prepared_prompt_for_vault(prepared)?;
        self.finish_owned_prompt_submission(&mut submission, false)
            .await?;
        let session_id = prepared.session_id.as_str();
        self.owned.record_internal_notice(
            session_id,
            None,
            self.owned
                .attachment_store
                .list_session_attachment_ids(session_id),
            "This prompt waits for the Vault: unlock it in the card in this Room and it starts by itself.",
        );
        self.spawn_idle_local_prompt_queue_promotion(
            session_id,
            prepared.prompt.target_agent_id(),
        )?;
        Ok(submission)
    }

    pub async fn finish_owned_prompt_submission(
        &self,
        submission: &mut crate::app::KernelPromptSubmission,
        parked_by_caller: bool,
    ) -> Result<(), DaemonError> {
        let prompt = match &submission.outcome {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
            crate::session::PromptSubmissionOutcome::Queued { prompt } => {
                let session_id = submission.session.id();
                let agent_id = prompt.target_agent_id();
                // Completion may race the queue mutation. Retry on the current
                // route when that Move has already released its barrier.
                if !parked_by_caller
                    && self
                        .owned
                        .agent_moves
                        .for_agent(session_id, agent_id)
                        .is_some_and(|operation| !operation.phase.is_pending())
                {
                    self.spawn_agent_move_queue_promotion(session_id, agent_id)?;
                }
                // A prompt its caller force-queued is parked on purpose (a paused
                // task's note); only an ordinary admission retries the backlog.
                if !parked_by_caller
                    && !crate::scheduler::runtime::is_workflow_prompt_attachment(
                        prompt.source_attachment_id(),
                    )
                    && !self
                        .owned
                        .agent_has_open_blocked_task(session_id, agent_id)?
                    && self
                        .owned
                        .agent_store
                        .get_agent(agent_id)?
                        .remote_execution()
                        .is_none()
                    && self
                        .owned
                        .provider_store
                        .get_run_for_agent(session_id, agent_id)
                        .is_some_and(|run| {
                            run.state() == crate::provider::ProviderRunState::Running
                        })
                {
                    // A previous promotion may have failed while retaining an idle
                    // run. Admission preserves FIFO; retry preparation off the lane.
                    self.spawn_idle_local_prompt_queue_promotion(session_id, agent_id)?;
                }
                // A failed turn holds the queue of an agent on another machine too. The next
                // message lets it go on; that message is accepted, whatever this finds.
                if !parked_by_caller
                    && !crate::scheduler::runtime::is_workflow_prompt_attachment(
                        prompt.source_attachment_id(),
                    )
                    && prompt.launch_wait().is_none()
                    && self
                        .owned
                        .agent_store
                        .get_agent(agent_id)?
                        .remote_execution()
                        .is_some()
                {
                    if let Err(error) = self.resume_idle_agent_queue(
                        session_id,
                        agent_id,
                        prompt.comes_from_person(),
                    ) {
                        tracing::warn!(%error, session_id, agent_id, "could not start the waiting messages of an agent on another machine");
                    }
                }
                return Ok(());
            }
        };
        // Admission already succeeded; cleanup cannot turn it into a failed submission.
        match self
            .retire_superseded_restart_task(submission.session.id(), prompt)
            .await
            .and_then(|retired| {
                retired
                    .then(|| {
                        self.owned
                            .session_store
                            .get_session(submission.session.id())
                    })
                    .transpose()
            }) {
            Ok(Some(session)) => submission.session = session,
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "Restart owner-decision cleanup failed after prompt acceptance");
            }
        }
        if !crate::scheduler::runtime::is_workflow_prompt_attachment(prompt.source_attachment_id())
        {
            return Ok(());
        }
        let session_id = submission.session.id().to_string();
        let prompt = prompt.clone();
        if let Some(remote_dispatch) = submission.remote_dispatch.as_mut() {
            remote_dispatch.workflow_context = Some(
                self.with_app_side_effect(|app| {
                    crate::app::RemoteWorkflowTurnContextResolver::new(app)
                        .remote_workflow_turn_context_for_prompt(
                            &session_id,
                            prompt.target_agent_id(),
                            &prompt,
                        )
                })
                .await?,
            );
        }
        self.owned.workflow_start_prompt(&session_id, &prompt)
    }

    pub fn authorize_prompt_command(
        &self,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
    ) -> Result<(), DaemonError> {
        self.authorize_current_external_command()?;
        match authority {
            Some((id, request)) => self.authorize_external_request(id, request).map(|_| ()),
            None => Ok(()),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn cancel_agent_prompt_with_external_authority(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
    ) -> Result<crate::app::KernelPromptCancellation, DaemonError> {
        self.cancel_agent_prompt_if_matches_with_external_authority(
            session_id,
            target_agent_id,
            attachment_id,
            None,
            authority,
        )
        .await
    }

    pub async fn cancel_agent_prompt_if_matches_with_external_authority(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        expected_prompt_id: Option<&str>,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
    ) -> Result<crate::app::KernelPromptCancellation, DaemonError> {
        self.authorize_prompt_command(authority)?;
        // An expected prompt narrows admission; it never bypasses attachment authority.
        if !crate::scheduler::runtime::is_workflow_prompt_attachment(attachment_id) {
            self.owned
                .ensure_attachment_in_session(session_id, attachment_id)?;
        }
        {
            let owned = &self.owned;
            if let Some(cancellation) = self
                .cancel_remote_agent_prompt_if_matches(
                    session_id,
                    target_agent_id,
                    attachment_id,
                    expected_prompt_id,
                    authority,
                )
                .await?
            {
                return Ok(cancellation);
            }
            self.authorize_prompt_command(authority)?;
            let session = owned.session_store.get_session(session_id)?;
            let exact_prompt_id = expected_prompt_id
                .map(str::to_string)
                .or_else(|| {
                    owned
                        .prompt_state_owner
                        .active_prompt_for_agent(&session, target_agent_id)
                        .map(|prompt| prompt.id().to_string())
                })
                .ok_or_else(|| DaemonError::NoActivePrompt {
                    session_id: session_id.into(),
                })?;
            match owned.cancel_local_prompt_if_matches(
                session_id,
                target_agent_id,
                attachment_id,
                Some(&exact_prompt_id),
            ) {
                Ok(Some(cancellation)) => return Ok(cancellation),
                Err(DaemonError::NoActiveProviderRun { .. }) => {
                    return self
                        .cancel_local_prompt_without_provider(
                            session_id,
                            target_agent_id,
                            &exact_prompt_id,
                            owned.cancel_initiator(attachment_id),
                        )
                        .await;
                }
                Err(error) => return Err(error),
                Ok(None) => {}
            }
            if expected_prompt_id.is_some() {
                return Err(DaemonError::NoActivePrompt {
                    session_id: session_id.to_string(),
                });
            }
            Err(DaemonError::LocalTransport {
                operation: "cancel prompt",
                message:
                    "owned prompt runtime could not cancel prompt without side-effect completion"
                        .to_string(),
            })
        }
    }

    pub async fn steer_agent_trigger_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
        settle_firing: impl FnOnce(TriggerSteerDelivery) -> Result<(), DaemonError>,
    ) -> Result<TriggerSteerDelivery, DaemonError> {
        let owned = &self.owned;
        if owned
            .agent_store
            .get_agent(target_agent_id)?
            .remote_execution()
            .is_some()
        {
            return self
                .steer_queued_prompt_with_external_authority(
                    session_id,
                    target_agent_id,
                    attachment_id,
                    prompt_id,
                    None,
                )
                .await
                .map(|_| TriggerSteerDelivery::Confirmed);
        }
        let prepared = owned.prepare_local_queued_prompt_steer(
            session_id,
            target_agent_id,
            attachment_id,
            prompt_id,
        )?;
        let result = async {
            let _permit = self
                .provider_runtime_lanes
                .acquire(&prepared.dispatch.provider_run_id)
                .await;
            let recorded_sequence = owned.record_local_queued_prompt_steer(&prepared)?;
            owned.hold_local_queued_prompt_steer(&prepared.dispatch, true)?;
            let delivery = match self
                .enqueue_prompt_dispatch_with_receipt(&prepared.dispatch, SteerReceipt::Awaited)
                .await
            {
                Ok(true) => TriggerSteerDelivery::Confirmed,
                // The provider may already hold the message, so the firing
                // leaves the queue instead of being replayed as a second one.
                Err(DaemonError::ProviderPromptSteerUnconfirmed { .. }) => {
                    TriggerSteerDelivery::Unconfirmed
                }
                // The provider never took the message: release the hold so
                // the retained firing can run on a later turn.
                Ok(false) => {
                    owned.hold_local_queued_prompt_steer(&prepared.dispatch, false)?;
                    return Err(DaemonError::LocalTransport {
                        operation: "steer queued prompt",
                        message: "provider did not accept the queued prompt steer".into(),
                    });
                }
                Err(error) => {
                    owned.hold_local_queued_prompt_steer(&prepared.dispatch, false)?;
                    return Err(error);
                }
            };
            // The trigger is settled while the hold still stands, so a stop
            // before the queue removal cannot leave it due without a firing.
            settle_firing(delivery)?;
            owned.finish_local_queued_prompt_steer(&prepared, recorded_sequence)?;
            Ok(delivery)
        }
        .await;
        drop(prepared);
        if result.is_ok() {
            self.end_task_of_late_steer(session_id, target_agent_id, prompt_id)
                .await;
        } else {
            // Completion may have found the reserved head and left the run
            // idle. Resume the retained queue after releasing its reservation.
            self.spawn_idle_local_prompt_queue_promotion(session_id, target_agent_id)?;
        }
        result
    }

    /// "Send now" for an agent on this machine. The message leaves the queue and
    /// enters the transcript only once the provider has it: what the provider
    /// refuses, or what a stop finds before the write, still waits in its place.
    async fn steer_local_queued_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
    ) -> Result<crate::app::KernelQueuedPromptSteer, DaemonError> {
        let owned = &self.owned;
        let prepared = owned.prepare_local_queued_prompt_steer(
            session_id,
            target_agent_id,
            attachment_id,
            prompt_id,
        )?;
        let result = async {
            let _permit = self
                .provider_runtime_lanes
                .acquire(&prepared.dispatch.provider_run_id)
                .await;
            self.authorize_prompt_command(authority)?;
            owned.bind_local_queued_prompt_steer_lineage(&prepared)?;
            let refused = match self
                .enqueue_prompt_dispatch_with_receipt(
                    &prepared.dispatch,
                    SteerReceipt::AwaitedFromQueue,
                )
                .await
            {
                Ok(true) => None,
                Ok(false) => Some(
                    DaemonError::LocalTransport {
                        operation: "steer queued prompt",
                        message: "provider did not accept the queued prompt steer".into(),
                    }
                    .steer_not_submitted(true),
                ),
                // The provider may already hold the message: sending it again
                // from the queue could deliver it twice.
                Err(DaemonError::ProviderPromptSteerUnconfirmed { .. }) => {
                    let sent = owned.finish_sent_queued_prompt_steer(&prepared)?;
                    owned.note_unconfirmed_queued_prompt_steer(&prepared);
                    return Ok(sent);
                }
                Err(error) => Some(error),
            };
            if let Some(error) = refused {
                owned.hold_local_queued_prompt_steer(&prepared.dispatch, false)?;
                return Err(error);
            }
            owned.finish_sent_queued_prompt_steer(&prepared)
        }
        .await;
        drop(prepared);
        match result {
            Ok(mut sent) => {
                self.end_task_of_late_steer(session_id, target_agent_id, prompt_id)
                    .await;
                sent.session = owned.session_snapshot(session_id)?;
                Ok(sent)
            }
            Err(error) => {
                // The turn may have ended behind the reserved message: send the
                // message as the next turn now that its reservation is gone.
                self.spawn_idle_local_prompt_queue_promotion(session_id, target_agent_id)?;
                Err(error)
            }
        }
    }

    /// A person's "Send now". When the turn it was meant for ends by itself in that moment, the
    /// message was not steered but does what the person asked: it runs, or it is the next turn.
    /// That is no refusal. The receipt's status says which: `Running` or `Queued`.
    pub async fn send_queued_prompt_now(
        &self,
        session_id: &str,
        agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
    ) -> Result<crate::app::KernelQueuedPromptSteer, DaemonError> {
        let owned = &self.owned;
        let prompts = || {
            let session = owned.session_store.get_session(session_id)?;
            Ok::<_, DaemonError>(owned.prompt_state_owner.state_parts(&session, agent_id))
        };
        let steered_turn = prompts()?.0.map(|turn| turn.id().to_owned());
        let refused = match self
            .steer_queued_prompt_with_external_authority(
                session_id,
                agent_id,
                attachment_id,
                prompt_id,
                authority,
            )
            .await
        {
            Ok(steered) => return Ok(steered),
            Err(error) => error,
        };
        // The refusal may be one of permission: only who may send it now hears how it stands.
        if self
            .with_external_command_authority(authority)
            .authorize_prompt_command(authority)
            .is_err()
            || owned
                .ensure_attachment_in_session(session_id, attachment_id)
                .is_err()
        {
            return Err(refused);
        }
        let (active, queued) = prompts()?;
        let turn_is_over = match &active {
            None => steered_turn.is_some(),
            Some(turn) => {
                Some(turn.id()) == steered_turn.as_deref() && refused.steered_turn_ended()
            }
        };
        let runs = active.filter(|turn| turn.id() == prompt_id);
        // A message that may already be with the agent (its receipt was lost) is no plain next turn.
        let next = queued
            .front()
            .filter(|next| turn_is_over && next.id() == prompt_id && !next.remote_steer_reserved());
        let Some(prompt) = runs.or_else(|| next.cloned()) else {
            return Err(refused);
        };
        crate::logging::info_with_fields(
            "daemon.prompt_steer",
            "a message sent now met the end of the turn and runs as a turn of its own",
            serde_json::json!({
                "session_id": session_id, "agent_id": agent_id, "prompt_id": prompt_id,
                "ended_turn": steered_turn, "status": prompt.status(),
                "reason": refused.to_string(),
            }),
        );
        let session = owned.session_snapshot(session_id)?;
        Ok(crate::app::KernelQueuedPromptSteer { prompt, session })
    }

    pub async fn steer_queued_prompt_with_external_authority(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
    ) -> Result<crate::app::KernelQueuedPromptSteer, DaemonError> {
        let authorized_state = self.with_external_command_authority(authority);
        let self_state = &authorized_state;
        self.authorize_prompt_command(authority)?;
        if let Some(sequence) = crate::session::QueuedAgentMessage::sequence_of(prompt_id) {
            return self
                .send_queued_agent_message(session_id, target_agent_id, sequence)
                .await;
        }
        let owned = &self.owned;
        if owned
            .agent_store
            .get_agent(target_agent_id)?
            .remote_execution()
            .is_none()
        {
            return Box::pin(self_state.steer_local_queued_prompt(
                session_id,
                target_agent_id,
                attachment_id,
                prompt_id,
                authority,
            ))
            .await;
        }
        let prepared = owned
            .prepare_remote_queued_prompt_steer(
                session_id,
                target_agent_id,
                attachment_id,
                prompt_id,
                None,
            )?
            .ok_or_else(|| DaemonError::LocalTransport {
                operation: "steer remote queued prompt",
                message: format!("agent `{target_agent_id}` is no longer remote"),
            })?;
        // Before the first wait, so in the order of the agent's line: the message is taken out of
        // ordinary promotion, then it waits until the worker has answered for the ones before it.
        let reservation_guard = RemoteQueuedPromptSteerReservation::new(
            prepared.prompt.clone(),
            owned.reserve_remote_queued_prompt_steer(
                session_id,
                target_agent_id,
                attachment_id,
                prompt_id,
                &prepared,
            )?,
        );
        let reservation_id = reservation_guard.id();
        let _turn = self.leased_agent_operations.lock(target_agent_id).await;
        let session_id = session_id.to_string();
        let target_agent_id = target_agent_id.to_string();
        let attachment_id = attachment_id.to_string();
        let prompt_id = prompt_id.to_string();
        let ready = async {
            // The wait may have been long: what counts is the turn and the binding of now.
            let prepared = owned
                .prepare_remote_queued_prompt_steer(
                    &session_id,
                    &target_agent_id,
                    &attachment_id,
                    &prompt_id,
                    Some(reservation_id),
                )?
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "steer remote queued prompt",
                    message: format!("agent `{target_agent_id}` is no longer remote"),
                })?;
            let prompt_attachments = prepared.prompt.attachments().to_vec();
            let attachments = tokio::task::spawn_blocking(move || {
                crate::app::serialize_remote_prompt_attachments(&prompt_attachments)
            })
            .await
            .map_err(|error| DaemonError::LocalTransport {
                operation: "serialize remote steering prompt attachments",
                message: error.to_string(),
            })??;
            self.with_app_side_effect(|app| {
                self.authorize_prompt_command(authority)?;
                let current = owned
                    .prepare_remote_queued_prompt_steer(
                        &session_id,
                        &target_agent_id,
                        &attachment_id,
                        &prompt_id,
                        Some(reservation_id),
                    )?
                    .ok_or_else(|| DaemonError::LocalTransport {
                        operation: "steer remote queued prompt",
                        message: format!("agent `{target_agent_id}` is no longer remote"),
                    })?;
                if current.target_active_prompt_id != prepared.target_active_prompt_id
                    || current.remote_execution != prepared.remote_execution
                    || current.prompt != prepared.prompt
                {
                    return Err(DaemonError::LocalTransport {
                        operation: "steer remote queued prompt",
                        message:
                            "queued prompt, active turn, or remote binding changed before delivery"
                                .to_string(),
                    });
                }
                let remote_execution = current.remote_execution;
                owned.mark_remote_queued_prompt_steer_uncertain(
                    &session_id,
                    &target_agent_id,
                    &current.prompt,
                    reservation_id,
                    current.target_active_prompt_id,
                    remote_execution.active_worker_provider_run_id.clone(),
                    remote_execution.worker_kernel_id.clone(),
                    remote_execution.worker_machine_id.clone(),
                    remote_execution.execution_lease_id.clone(),
                    remote_execution.leased_agent_id.clone(),
                )?;
                let relay_config = app.relay_config_for_remote_execution(&remote_execution);
                Ok((prepared, attachments, remote_execution, relay_config))
            })
            .await
        }
        .await;
        let (prepared, attachments, remote_execution, relay_config) = match ready {
            Ok(ready) => ready,
            Err(error) => {
                // Nothing was sent. The turn may have ended while the message waited for its place.
                self.release_failed_remote_steer_and_advance_if_idle(
                    &session_id,
                    &target_agent_id,
                    reservation_guard,
                )
                .await;
                return Err(error);
            }
        };
        let payload = RemoteQueuedPromptSteerPayload {
            steer_id: prepared.prompt.id().to_string(),
            target_home_prompt_id: prepared.target_active_prompt_id.clone(),
            prompt: prepared.prompt.prompt().to_string(),
            hidden_system_context: owned.hidden_context_with_instructions(
                &target_agent_id,
                prepared.prompt.hidden_system_context(),
            )?,
            attachments,
        };

        self.authorize_prompt_command(authority)?;
        let response = send_remote_queued_prompt_steer(
            &relay_config,
            &remote_execution,
            &payload,
            self,
            authority,
        )
        .await;
        // A timeout or disconnect is ambiguous: the worker might have accepted the steer, so
        // only an explicit rejection or a classified pre-send failure lets the queue go on.
        let advance_after_error = response
            .as_ref()
            .is_err_and(remote_queued_steer_failure_is_definitely_unaccepted);
        let response = response.map_err(lost_turn_when_worker_forgot_the_lease);
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                if advance_after_error {
                    self.release_failed_remote_steer_and_advance_if_idle(
                        &session_id,
                        &target_agent_id,
                        reservation_guard,
                    )
                    .await;
                    return Err(error);
                }
                return Err(self
                    .uncertain_remote_steer_error(
                        &session_id,
                        &target_agent_id,
                        &prepared,
                        &remote_execution,
                        &reservation_guard,
                        error,
                    )
                    .await);
            }
        };
        let provider_run_id = match response {
            RelayPeerResponse::LeasedPromptSteered {
                provider_run_id,
                steer_id,
                ..
            } if steer_id == payload.steer_id && provider_run_id == prepared.provider_run_id => {
                provider_run_id
            }
            other => {
                let error = DaemonError::LocalTransport {
                    operation: "steer remote queued prompt",
                    message: format!("unexpected remote prompt steer response: {other:?}"),
                };
                return Err(self
                    .uncertain_remote_steer_error(
                        &session_id,
                        &target_agent_id,
                        &prepared,
                        &remote_execution,
                        &reservation_guard,
                        error,
                    )
                    .await);
            }
        };
        let committed = self
            .with_app_side_effect(|app| {
                // The worker committed the steer: settle its exact receipt even after revocation.
                let steer = owned.finish_remote_queued_prompt_steer(
                    &session_id,
                    &target_agent_id,
                    &attachment_id,
                    &prepared,
                    &remote_execution,
                    reservation_id,
                    &provider_run_id,
                )?;
                advance_next_remote_prompt_if_idle(app, &session_id, &target_agent_id)?;
                Ok(steer)
            })
            .await;
        match committed {
            Ok(steer) => Ok(steer),
            Err(error) => Err(self
                .uncertain_remote_steer_error(
                    &session_id,
                    &target_agent_id,
                    &prepared,
                    &remote_execution,
                    &reservation_guard,
                    error,
                )
                .await),
        }
    }

    pub async fn cancel_queued_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
    ) -> Result<crate::app::KernelQueuedPromptCancellation, DaemonError> {
        if let Some(sequence) = crate::session::QueuedAgentMessage::sequence_of(prompt_id) {
            return self.cancel_queued_agent_message(session_id, target_agent_id, sequence);
        }
        {
            self.owned
                .cancel_queued_prompt(session_id, target_agent_id, attachment_id, prompt_id)
        }
    }

    pub async fn update_queued_prompt(
        &self,
        session_id: &str,
        target_agent_id: &str,
        attachment_id: &str,
        prompt_id: &str,
        prompt: &str,
        agent_user: Option<&str>,
    ) -> Result<crate::app::KernelQueuedPromptUpdate, DaemonError> {
        {
            self.owned.update_queued_prompt(
                session_id,
                target_agent_id,
                attachment_id,
                prompt_id,
                prompt,
                agent_user,
            )
        }
    }

    /// Ends the agent's active turn as completed by `provider_run_id`, without starting the next
    /// one: its task, its workflow node and the work that waited for it go on. Nothing happens
    /// when `expected_prompt_id` is not the active turn any more.
    pub async fn complete_local_prompt_of_run(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
        expected_prompt_id: Option<&str>,
    ) -> Result<Option<crate::session::PromptCompletion>, DaemonError> {
        let owned = &self.owned;
        let Some(completion) = owned.complete_local_prompt_without_advance_if_matches(
            session_id,
            agent_id,
            provider_run_id,
            expected_prompt_id,
        )?
        else {
            return Ok(None);
        };
        let completed = &completion.completion.completed;
        self.observe_git_after_completed_prompt(Some(session_id), provider_run_id, completed)
            .await;
        self.settle_task_of_completed_prompt(session_id, agent_id, provider_run_id, completed)
            .await;
        if completed.workflow_run_id().is_some() {
            let dispatches =
                owned.workflow_complete_prompt(session_id, completed, provider_run_id)?;
            self.spawn_workflow_prompt_dispatches(dispatches);
        } else if completion.released_claim {
            self.spawn_workflow_prompt_dispatches(owned.workflow_retry_blocked_claims());
        }
        self.inject_orphaned_metaagent_task_event_after_turn(
            session_id,
            agent_id,
            &completion.completion,
        )?;
        self.retire_stale_local_run_after_turn_end(session_id, agent_id)
            .await;
        self.spawn_workflow_prompt_dispatches(
            owned.workflow_maybe_start_next_queued_prompt(session_id),
        );
        Ok(Some(completion.completion))
    }

    /// A client that ends a turn itself leaves no provider event to settle the turn's task, so the
    /// completion does it, the way a native TUI turn's end does. A failure stays for the ledger sweep.
    async fn settle_task_of_completed_prompt(
        &self,
        session_id: &str,
        agent_id: &str,
        provider_run_id: Option<&str>,
        completed: &crate::session::PromptQueueItem,
    ) {
        let Some(run) = provider_run_id else {
            return;
        };
        let settled = match self
            .owned
            .settle_agent_task(session_id, agent_id, completed, run, false)
        {
            Ok(settlement) => {
                self.finish_agent_task_settlement(settlement, completed)
                    .await
            }
            Err(error) => Err(error),
        };
        if let Err(error) = settled {
            crate::logging::warn_with_fields(
                "daemon.agent_lifecycle",
                "completed prompt task settlement retained for sweep",
                serde_json::json!({"error": crate::secret_redaction::redact_secrets(&error.to_string())}),
            );
        }
    }

    pub async fn complete_agent_prompt_with_external_authority(
        &self,
        session_id: &str,
        target_agent_id: &str,
        next_queued_prompt: Option<&crate::session::PromptQueueItem>,
        authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
    ) -> Result<crate::session::PromptCompletion, DaemonError> {
        self.authorize_prompt_command(authority)?;
        let owned = &self.owned;
        let owned_provider_run_id = owned
            .provider_run_projection
            .get_for_agent(session_id, target_agent_id)
            .or_else(|| {
                owned
                    .provider_store
                    .get_run_for_agent(session_id, target_agent_id)
            })
            .map(|run| run.id().to_string());
        if let Some(completion) = self
            .complete_remote_agent_prompt_if_remote(
                session_id,
                target_agent_id,
                owned_provider_run_id.clone(),
                next_queued_prompt,
                authority,
            )
            .await?
        {
            self.inject_orphaned_metaagent_task_event_after_turn(
                session_id,
                target_agent_id,
                &completion,
            )?;
            return Ok(completion);
        }
        if next_queued_prompt.is_none() {
            if let Some(completion) = self
                .complete_local_prompt_of_run(
                    session_id,
                    target_agent_id,
                    owned_provider_run_id.as_deref(),
                    None,
                )
                .await?
            {
                return Ok(completion);
            }
        } else if let Some(next_queued_prompt) = next_queued_prompt {
            if let Some(completion) =
                Box::pin(self.complete_local_prompt_with_queued_advance_if_matches(
                    session_id,
                    target_agent_id,
                    owned_provider_run_id.as_deref(),
                    next_queued_prompt,
                    None,
                ))
                .await?
            {
                let completion_result = completion.completion;
                self.observe_git_after_completed_prompt(
                    Some(session_id),
                    owned_provider_run_id.as_deref(),
                    &completion_result.completed,
                )
                .await;
                self.settle_task_of_completed_prompt(
                    session_id,
                    target_agent_id,
                    owned_provider_run_id.as_deref(),
                    &completion_result.completed,
                )
                .await;
                if completion_result.completed.workflow_run_id().is_some() {
                    let dispatches = owned.workflow_complete_prompt(
                        session_id,
                        &completion_result.completed,
                        owned_provider_run_id.as_deref(),
                    )?;
                    self.spawn_workflow_prompt_dispatches(dispatches);
                }
                if let Some(started_next) = completion_result.started_next.as_ref() {
                    if crate::scheduler::runtime::is_workflow_prompt_attachment(
                        started_next.source_attachment_id(),
                    ) {
                        owned.workflow_mark_prompt_started(session_id, started_next)?;
                    }
                }
                match completion.dispatch {
                    Some(super::owned::NextPromptDispatch::Submit(dispatch)) => {
                        if let Err(error) = self.enqueue_prompt_dispatch(&dispatch).await {
                            let _ = self.fail_prompt_dispatch(dispatch, error).await;
                        }
                    }
                    Some(super::owned::NextPromptDispatch::Failed(dispatch, error)) => {
                        let _ = self.fail_unprepared_prompt(dispatch, error).await;
                    }
                    None => {}
                }
                self.inject_orphaned_metaagent_task_event_after_turn(
                    session_id,
                    target_agent_id,
                    &completion_result,
                )?;
                self.spawn_workflow_prompt_dispatches(
                    owned.workflow_maybe_start_next_queued_prompt(session_id),
                );
                return Ok(completion_result);
            }
        }
        Err(DaemonError::LocalTransport {
            operation: "complete prompt",
            message:
                "owned prompt runtime could not complete prompt without side-effect completion"
                    .to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_steer_advances_only_after_proven_non_delivery() {
        for code in [
            "no_active_provider_run",
            "leased_agent_not_found",
            "execution_lease_not_found",
        ] {
            assert!(remote_queued_steer_failure_is_definitely_unaccepted(
                &DaemonError::RelayTransport {
                    operation: "read temporary relay peer response",
                    code: code.to_string(),
                    message: "explicit worker rejection".to_string(),
                    retryable: false,
                }
            ));
        }

        for error in [
            DaemonError::RelayTransport {
                operation: "read temporary relay peer response",
                code: "no_active_provider_run".to_string(),
                message: "retryable response is not terminal".to_string(),
                retryable: true,
            },
            DaemonError::RelayTransport {
                operation: "read temporary relay peer response",
                code: "unknown_peer_error".to_string(),
                message: "unrecognized response".to_string(),
                retryable: false,
            },
            DaemonError::LocalTransport {
                operation: "read temporary relay peer response",
                message: "timeout or disconnect".to_string(),
            },
            DaemonError::LocalTransport {
                operation: "decode temporary relay peer response",
                message: "malformed response".to_string(),
            },
            DaemonError::LocalTransport {
                operation: "write temporary relay peer request",
                message: "write may have partially delivered".to_string(),
            },
        ] {
            assert!(
                !remote_queued_steer_failure_is_definitely_unaccepted(&error),
                "ambiguous or unknown result must not promote the queued head: {error}"
            );
        }

        for operation in [
            "connect temporary relay peer socket",
            "serialize temporary relay register",
            "write temporary relay register",
            "serialize temporary relay peer request",
        ] {
            assert!(remote_queued_steer_failure_is_definitely_unaccepted(
                &DaemonError::LocalTransport {
                    operation,
                    message: "failed before peer request send".to_string(),
                }
            ));
        }
    }

    #[test]
    fn a_steer_into_a_forgotten_lease_says_the_lost_turn_is_ending() {
        let rejected = |code: &str| DaemonError::RelayTransport {
            operation: "read temporary relay peer response",
            code: code.to_string(),
            message: "explicit worker rejection".to_string(),
            retryable: false,
        };
        for code in ["leased_agent_not_found", "execution_lease_not_found"] {
            assert!(matches!(
                lost_turn_when_worker_forgot_the_lease(rejected(code)),
                DaemonError::LostTurnEnding
            ));
        }
        assert!(matches!(
            lost_turn_when_worker_forgot_the_lease(rejected("no_active_provider_run")),
            DaemonError::RelayTransport { code, .. } if code == "no_active_provider_run"
        ));
    }

    #[test]
    fn queued_steer_reservation_releases_when_dispatch_is_dropped() {
        let prompt = crate::session::PromptQueueItem::new(
            "prompt-queued",
            "attachment-1",
            "agent-1",
            "queued",
            crate::session::PromptStatus::Queued,
        );
        let reservation = prompt
            .reserve_remote_steer()
            .expect("queued prompt should reserve for one remote steer");
        let guard = RemoteQueuedPromptSteerReservation::new(prompt.clone(), reservation);

        assert!(prompt.remote_steer_reservation_matches(reservation));
        drop(guard);
        assert!(!prompt.remote_steer_reserved());
    }

    #[test]
    fn idle_remote_queue_advances_workflow_after_ordinary_prompt_once() {
        let mut app = crate::app::DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon should bootstrap");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace",
                "worktree",
            ))
            .expect("session and agent should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "remote-workflow-queue-source",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("prompt source should attach");
        app.agents()
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel".to_string(),
                    worker_machine_id: "worker-machine".to_string(),
                    execution_lease_id: "execution-lease".to_string(),
                    leased_agent_id: "leased-agent".to_string(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("agent should be bound to the remote worker");

        let active = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            attachment.id(),
            agent.id(),
            "ordinary active prompt",
            crate::session::PromptStatus::Queued,
        );
        assert!(matches!(
            app.prompt_owner_submit_prepared_prompt(session.id(), active, false)
                .expect("ordinary prompt should start"),
            crate::session::PromptSubmissionOutcome::Started { .. }
        ));

        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("queued-follow-up".to_string()))
            .expect("workflow should be created");
        let node = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent.id())
            .expect("workflow node should be created");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node.id(),
                Some("entry".to_string()),
            )
            .expect("workflow endpoint should be created");
        let workflow_run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("workflow queued prompt".to_string()),
            )
            .expect("workflow run should be created");
        let workflow_node_run_id = workflow_run.node_runs()[0].id().to_string();
        app.sessions_mut()
            .prepare_workflow_turn(
                session.id(),
                workflow_run.id(),
                &workflow_node_run_id,
                format!("workflow-ack:{workflow_node_run_id}"),
                "workflow queued prompt".to_string(),
                None,
                None,
            )
            .expect("workflow turn should be prepared");
        app.sessions_mut()
            .start_workflow_node_run(session.id(), workflow_run.id(), &workflow_node_run_id)
            .expect("workflow node should start before prompt queueing");
        let crate::session::PromptSubmissionOutcome::Queued {
            prompt: queued_workflow,
        } = app
            .prompt_owner_submit_workflow_prompt(
                session.id(),
                &crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
                agent.id(),
                workflow_run.id(),
                &workflow_node_run_id,
                "workflow queued prompt",
            )
            .expect("workflow prompt should queue behind the active ordinary prompt")
        else {
            panic!("workflow prompt must remain queued while the ordinary prompt is active");
        };
        assert_eq!(queued_workflow.workflow_run_id(), Some(workflow_run.id()));

        app.prompt_owner_complete_active_prompt_only(session.id(), agent.id())
            .expect("ordinary active prompt should complete");
        let promoted = advance_next_remote_prompt_if_idle(&mut app, session.id(), agent.id())
            .expect("idle queue advancement should succeed")
            .expect("workflow prompt must advance into the idle remote agent");
        assert_eq!(promoted.workflow_run_id(), Some(workflow_run.id()));
        assert_eq!(
            promoted.workflow_node_run_id(),
            Some(workflow_node_run_id.as_str())
        );
        assert_eq!(promoted.status(), crate::session::PromptStatus::Running);

        let deferred = app.take_deferred_workflow_remote_prompt_dispatches();
        assert_eq!(
            deferred.len(),
            1,
            "the promoted workflow should dispatch exactly once"
        );
        assert_eq!(deferred[0].prompt_id, promoted.id());
        assert_eq!(deferred[0].worker_kernel_id, "worker-kernel");
        assert_eq!(deferred[0].leased_agent_id, "leased-agent");
        let context = deferred[0]
            .workflow_context
            .as_ref()
            .expect("remote workflow dispatch must preserve its workflow context");
        assert_eq!(context.home_session_id, session.id());
        assert_eq!(context.home_agent_id, agent.id());
        assert_eq!(context.workflow_run_id, workflow_run.id());
        assert_eq!(context.workflow_node_run_id, workflow_node_run_id);

        assert!(
            advance_next_remote_prompt_if_idle(&mut app, session.id(), agent.id())
                .expect("repeat idle check should succeed")
                .is_none()
        );
        assert!(
            app.take_deferred_workflow_remote_prompt_dispatches()
                .is_empty(),
            "an active workflow prompt must not be dispatched twice"
        );
    }
}

#[derive(Clone)]
struct RemoteQueuedPromptSteerPayload {
    steer_id: String,
    target_home_prompt_id: String,
    prompt: String,
    hidden_system_context: String,
    attachments: Vec<crate::transport::relay_peer::RelayPromptAttachment>,
}

fn remote_queued_steer_failure_is_definitely_unaccepted(error: &DaemonError) -> bool {
    match error {
        DaemonError::RelayTransport {
            operation: "read temporary relay peer response",
            code,
            retryable: false,
            ..
        } => matches!(
            code.as_str(),
            "no_active_provider_run" | "leased_agent_not_found" | "execution_lease_not_found"
        ),
        DaemonError::LocalTransport { operation, .. } => matches!(
            *operation,
            "connect temporary relay peer socket"
                | "serialize temporary relay register"
                | "write temporary relay register"
                | "serialize temporary relay peer request"
        ),
        _ => false,
    }
}

/// The worker restarted and no longer knows the lease this turn runs on. A new lease has no run
/// that could take the message, and the turn's own ending still needs the old one.
fn lost_turn_when_worker_forgot_the_lease(error: DaemonError) -> DaemonError {
    if super::remote_prompt_worker_submission_runtime::remote_prompt_error_should_refresh_binding(
        &error,
    ) {
        DaemonError::LostTurnEnding
    } else {
        error
    }
}

fn remote_steer_binding_identity_matches(
    current: Option<&crate::agent::RemoteAgentBinding>,
    expected: Option<&crate::agent::RemoteAgentBinding>,
) -> bool {
    let (Some(current), Some(expected)) = (current, expected) else {
        return false;
    };
    current.worker_kernel_id == expected.worker_kernel_id
        && current.worker_machine_id == expected.worker_machine_id
        && current.execution_lease_id == expected.execution_lease_id
        && current.leased_agent_id == expected.leased_agent_id
        && current.relay_url == expected.relay_url
        && current.relay_token == expected.relay_token
}

async fn send_remote_queued_prompt_steer(
    relay_config: &crate::config::DaemonConfig,
    remote_execution: &crate::agent::RemoteAgentBinding,
    payload: &RemoteQueuedPromptSteerPayload,
    state: &KernelRuntimeState,
    authority: Option<(&str, &crate::local::LocalDaemonRequest)>,
) -> Result<RelayPeerResponse, DaemonError> {
    let authorize = || state.authorize_prompt_command(authority);
    state
        .owned
        .relay_peer_client
        .send_peer_request(
            crate::transport::relay_ports::PeerRelayRoute::TemporaryOnly,
            relay_config,
            ClientTarget {
                daemon_id: Some(remote_execution.worker_kernel_id.clone()),
                daemon_alias: None,
            },
            RelayPeerRequest::SteerLeasedPrompt {
                leased_agent_id: remote_execution.leased_agent_id.clone(),
                steer_id: payload.steer_id.clone(),
                target_home_prompt_id: payload.target_home_prompt_id.clone(),
                prompt: payload.prompt.clone(),
                hidden_system_context: payload.hidden_system_context.clone(),
                attachments: payload.attachments.clone(),
            },
            crate::transport::relay_ports::PeerRequestTimeout::Fixed(
                crate::boundary_constants::LEASED_PROMPT_SUBMIT_RESPONSE_TIMEOUT,
            ),
            Some(&authorize),
        )
        .await
}
