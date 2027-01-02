// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Relay worker submission and stale remote-agent binding refresh for remote prompts.

use super::agent_inbox_delivery::RelaySendBoundary;
use super::remote_prompt_receipt_reconciliation_runtime::{
    remote_prompt_receipt_action, RemotePromptReceiptAction,
};
use super::*;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};

pub const REMOTE_PROMPT_TRANSPORT_RETRY_WINDOW: std::time::Duration =
    std::time::Duration::from_secs(30);
/// A worker without room for another request has room again when its records expire.
pub const REMOTE_PROMPT_NO_ROOM_RETRY_WINDOW: std::time::Duration =
    std::time::Duration::from_secs(330);
pub const REMOTE_PROMPT_RECEIPT_QUERY_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(5);

#[derive(Debug)]
pub enum RemotePromptSubmissionOutcome {
    Accepted(String),
    /// The send boundary withdrew the prompt: nothing was relayed.
    Withdrawn,
    /// The send boundary cut retired fires out of the prompt's batch: nothing was relayed, and the
    /// prompt is relayed again, rendered from the rows it still carries.
    Cut,
    DefinitelyPreSend(DaemonError),
    RejectedBeforeAdmission(DaemonError),
    Indeterminate(DaemonError),
}

/// What the worker says about a prompt whose direct request got no answer.
#[derive(Debug)]
pub enum UnansweredRemotePrompt {
    /// The worker holds the leased agent and has no receipt for the prompt. Sending the same
    /// prompt to the same leased agent runs it once: the worker's receipt answers a late copy.
    NeverArrived,
    /// The worker lost the leased agent and recorded that the prompt never arrived. A late copy
    /// is refused there, so the prompt can go to a new leased agent.
    NeverArrivedAndAgentGone,
    /// The worker has the prompt, or did not say.
    Unknown,
}

pub struct RemotePromptSubmissionAttempt {
    /// `Ok(None)`: the send boundary kept the prompt from the relay (`send_boundary`).
    pub result: Result<Option<String>, DaemonError>,
    pub send_boundary: RelaySendBoundary,
    pub request_transport_started: bool,
}

/// Relays the prompt to its worker and returns the worker's run. `None`: the send boundary
/// withdrew the prompt (its timers' cancels retired every fire it carried); nothing reached the
/// worker and the prompt has ended here.
pub async fn submit_remote_prompt_to_worker_with_binding_refresh(
    state: &KernelRuntimeState,
    dispatch: &mut crate::app::KernelRemotePromptDispatch,
    prompt: String,
    attachments: Vec<crate::transport::relay_peer::RelayPromptAttachment>,
) -> Result<Option<String>, DaemonError> {
    #[cfg(any(test, feature = "test-support"))]
    super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
        &dispatch.prompt_id,
        "submission_reconciliation_check_started",
    );
    if remote_prompt_reconciliation_pending(state, dispatch)? {
        return Err(remote_prompt_reconciliation_pending_error(
            dispatch,
            "a previous submission has no reconciled worker receipt",
        ));
    }
    #[cfg(any(test, feature = "test-support"))]
    super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
        &dispatch.prompt_id,
        "submission_reconciliation_clear",
    );
    ensure_remote_prompt_dispatching(state, dispatch)?;
    #[cfg(any(test, feature = "test-support"))]
    super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
        &dispatch.prompt_id,
        "submission_dispatching_verified",
    );
    let mut attempt = 0_u32;
    let mut account_reinstall_used = false;
    let mut binding_refresh_used = false;
    let mut unanswered_resend_used = false;
    let mut transport_retry_started_at = tokio::time::Instant::now();
    #[cfg(any(test, feature = "test-support"))]
    super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
        &dispatch.prompt_id,
        "submission_account_resolution_started",
    );
    // Until the worker has named the current format, only the question for it may be sent there.
    let mut account_waits_for_format = !remote_worker_format_current(state, dispatch)?;
    if !account_waits_for_format {
        remote_prompt_account_if_needed(state, dispatch).await?;
    }
    #[cfg(any(test, feature = "test-support"))]
    super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
        &dispatch.prompt_id,
        "submission_account_ready",
    );
    loop {
        if let Some(error) = remote_prompt_dispatch_unavailable_slice_error(state, dispatch) {
            return Err(error);
        }
        if !remote_prompt_dispatch_is_current(state, dispatch) {
            return Err(DaemonError::NoActivePrompt {
                session_id: dispatch.session_id.clone(),
            });
        }
        #[cfg(any(test, feature = "test-support"))]
        super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
            &dispatch.prompt_id,
            "worker_attempt_started",
        );
        let required_peer_version = {
            let agent = state.owned.agent_store.get_agent(&dispatch.agent_id)?;
            if state.owned.leased_turn_needs_guest_mark(&agent, None) {
                KernelRuntimeOwnedState::MINIMUM_LEASED_GUEST_TURN_PEER_VERSION
            } else {
                crate::transport::relay_peer::MINIMUM_RELAY_PEER_RUNTIME_VERSION
            }
        };
        let outcome = match state
            .confirm_remote_worker_format_at_least(&dispatch.agent_id, required_peer_version)
            .await
        {
            Ok(()) => {
                let refreshed = state.owned.agent_store.get_agent(&dispatch.agent_id)?;
                if let Err(error) = state.owned.leased_turn_is_for_a_guest(&refreshed, None) {
                    RemotePromptSubmissionOutcome::DefinitelyPreSend(error)
                } else {
                    if account_waits_for_format && remote_worker_format_current(state, dispatch)? {
                        account_waits_for_format = false;
                        remote_prompt_account_if_needed(state, dispatch).await?;
                    }
                    state
                        .submit_remote_prompt_attempt_with_outcome(
                            dispatch,
                            prompt.clone(),
                            attachments.clone(),
                            "unexpected remote prompt response",
                        )
                        .await
                }
            }
            Err(error) => RemotePromptSubmissionOutcome::DefinitelyPreSend(error),
        };
        #[cfg(any(test, feature = "test-support"))]
        super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
            &dispatch.prompt_id,
            "worker_attempt_resolved",
        );
        match outcome {
            RemotePromptSubmissionOutcome::Accepted(provider_run_id) => {
                // The worker accepted this exact lease; retries must not replay its history.
                state.owned.clear_accepted_remote_lease_context(dispatch);
                // Dispatch settlement clears the hold only after its durable ACK write.
                return Ok(Some(provider_run_id));
            }
            RemotePromptSubmissionOutcome::Withdrawn => {
                state.end_withdrawn_remote_prompt(dispatch)?;
                return Ok(None);
            }
            // The next attempt relays the rows the prompt still carries.
            RemotePromptSubmissionOutcome::Cut => continue,
            RemotePromptSubmissionOutcome::RejectedBeforeAdmission(error)
                if super::provider_turn_admission::provider_memory_wait_reason(&error)
                    .is_some() =>
            {
                return Err(error);
            }
            RemotePromptSubmissionOutcome::RejectedBeforeAdmission(error)
                if !account_reinstall_used && remote_prompt_error_is_account_missing(&error) =>
            {
                // The worker lost the account the home recorded as installed there.
                clear_reconciliation_pending_or_defer(state, dispatch)?;
                account_reinstall_used = true;
                state.reinstall_remote_prompt_account(dispatch).await?;
            }
            RemotePromptSubmissionOutcome::RejectedBeforeAdmission(error)
                if !binding_refresh_used && remote_prompt_error_should_refresh_binding(&error) =>
            {
                clear_reconciliation_pending_or_defer(state, dispatch)?;
                binding_refresh_used = true;
                refresh_remote_prompt_binding(state, dispatch).await?;
                remote_prompt_account_if_needed(state, dispatch).await?;
            }
            RemotePromptSubmissionOutcome::DefinitelyPreSend(error)
                if !binding_refresh_used && remote_prompt_error_should_refresh_binding(&error) =>
            {
                clear_reconciliation_pending_or_defer(state, dispatch)?;
                binding_refresh_used = true;
                refresh_remote_prompt_binding(state, dispatch).await?;
                remote_prompt_account_if_needed(state, dispatch).await?;
            }
            RemotePromptSubmissionOutcome::RejectedBeforeAdmission(error)
                if remote_prompt_error_should_retry_transport(&error) =>
            {
                clear_reconciliation_pending_or_defer(state, dispatch)?;
                attempt = attempt.saturating_add(1);
                let waited = transport_retry_started_at.elapsed();
                if remote_prompt_transport_retry_window_expired(waited)
                    && !(remote_prompt_error_is_no_room(&error)
                        && waited < REMOTE_PROMPT_NO_ROOM_RETRY_WINDOW)
                {
                    return Err(error);
                }
                if attempt == 1 || attempt % 12 == 0 {
                    crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "relay rejected remote prompt before worker admission; retrying active prompt",
                        serde_json::json!({
                            "session_id": dispatch.session_id,
                            "agent_id": dispatch.agent_id,
                            "worker_kernel_id": dispatch.worker_kernel_id,
                            "leased_agent_id": dispatch.leased_agent_id,
                            "prompt_id": dispatch.prompt_id,
                            "attempt": attempt,
                            "error": error.to_string(),
                        }),
                    );
                }
                tokio::time::sleep(remote_prompt_transport_retry_delay(attempt)).await;
            }
            RemotePromptSubmissionOutcome::DefinitelyPreSend(error)
                if remote_prompt_error_should_retry_transport(&error) =>
            {
                clear_reconciliation_pending_or_defer(state, dispatch)?;
                attempt = attempt.saturating_add(1);
                if remote_prompt_transport_retry_window_expired(
                    transport_retry_started_at.elapsed(),
                ) {
                    return Err(error);
                }
                if attempt == 1 || attempt % 12 == 0 {
                    crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "remote prompt request was definitely not sent; retrying active prompt",
                        serde_json::json!({
                            "session_id": dispatch.session_id,
                            "agent_id": dispatch.agent_id,
                            "worker_kernel_id": dispatch.worker_kernel_id,
                            "leased_agent_id": dispatch.leased_agent_id,
                            "prompt_id": dispatch.prompt_id,
                            "attempt": attempt,
                            "error": error.to_string(),
                        }),
                    );
                }
                tokio::time::sleep(remote_prompt_transport_retry_delay(attempt)).await;
            }
            RemotePromptSubmissionOutcome::DefinitelyPreSend(error)
            | RemotePromptSubmissionOutcome::RejectedBeforeAdmission(error) => {
                clear_reconciliation_pending_or_defer(state, dispatch)?;
                return Err(error);
            }
            RemotePromptSubmissionOutcome::Indeterminate(error) => {
                let marked =
                    persist_remote_prompt_reconciliation_pending(state, dispatch, true).is_ok();
                // The direct connection broke before the answer and nothing repeated the request.
                // Send the prompt once more, but only on the worker's word that it never arrived.
                if marked
                    && !unanswered_resend_used
                    && remote_prompt_error_is_unanswered_direct_request(&error)
                {
                    unanswered_resend_used = true;
                    let said = Box::pin(ask_about_unanswered_remote_prompt(state, dispatch)).await;
                    crate::logging::warn_with_fields(
                        "daemon.remote_prompt_dispatch",
                        "asked the worker about a remote prompt without an answer",
                        serde_json::json!({
                            "session_id": dispatch.session_id,
                            "agent_id": dispatch.agent_id,
                            "worker_kernel_id": dispatch.worker_kernel_id,
                            "leased_agent_id": dispatch.leased_agent_id,
                            "prompt_id": dispatch.prompt_id,
                            "worker_says": format!("{said:?}"),
                            "transport_error": error.to_string(),
                        }),
                    );
                    match said {
                        UnansweredRemotePrompt::NeverArrived => {
                            clear_reconciliation_pending_or_defer(state, dispatch)?;
                            // Asking may have used up the retry window; the second try gets its own.
                            transport_retry_started_at = tokio::time::Instant::now();
                            continue;
                        }
                        UnansweredRemotePrompt::NeverArrivedAndAgentGone
                            if !binding_refresh_used =>
                        {
                            clear_reconciliation_pending_or_defer(state, dispatch)?;
                            binding_refresh_used = true;
                            refresh_remote_prompt_binding(state, dispatch).await?;
                            remote_prompt_account_if_needed(state, dispatch).await?;
                            transport_retry_started_at = tokio::time::Instant::now();
                            continue;
                        }
                        UnansweredRemotePrompt::NeverArrivedAndAgentGone
                        | UnansweredRemotePrompt::Unknown => {}
                    }
                }
                let detail = if marked {
                    format!(
                        "the request may have reached the worker, but no submission acknowledgement was recorded (submission result: {error})"
                    )
                } else {
                    format!(
                        "the request may have reached the worker, but no submission acknowledgement was recorded (submission result: {error}) and the reconciliation marker could not be persisted; the already-durable Dispatching phase still blocks restart replay"
                    )
                };
                state.report_remote_prompt_reconciliation_pending(dispatch, &detail);
                crate::logging::warn_with_fields(
                    "daemon.remote_prompt_dispatch",
                    "remote prompt delivery is pending worker receipt reconciliation",
                    serde_json::json!({
                        "session_id": dispatch.session_id,
                        "agent_id": dispatch.agent_id,
                        "worker_kernel_id": dispatch.worker_kernel_id,
                        "leased_agent_id": dispatch.leased_agent_id,
                        "prompt_id": dispatch.prompt_id,
                        "delivery_uncertain": true,
                        "prompt_replayed": false,
                        "transport_error": error.to_string(),
                    }),
                );
                return state
                    .reconcile_remote_prompt_worker_receipt(dispatch)
                    .await
                    .map(Some);
            }
        }
    }
}

/// Asks the worker whether it ever saw the prompt, for as long as a prompt that was never sent is
/// retried. The first question leaves nothing behind at the worker. Only a worker without the
/// leased agent gets the final one, whose answer also fences off a late copy.
pub async fn ask_about_unanswered_remote_prompt(
    state: &KernelRuntimeState,
    dispatch: &crate::app::KernelRemotePromptDispatch,
) -> UnansweredRemotePrompt {
    let asked_at = tokio::time::Instant::now();
    let mut attempt = 0_u32;
    while remote_prompt_dispatch_is_current(state, dispatch) {
        let error = match query_remote_prompt_receipt(state, dispatch, false).await {
            Ok(None) => return UnansweredRemotePrompt::NeverArrived,
            Ok(Some(_)) => return UnansweredRemotePrompt::Unknown,
            Err(error) if remote_prompt_error_should_refresh_binding(&error) => {
                match query_remote_prompt_receipt(state, dispatch, true).await {
                    Ok(receipt) => {
                        return if remote_prompt_receipt_says_never_arrived(state, dispatch, receipt)
                        {
                            UnansweredRemotePrompt::NeverArrivedAndAgentGone
                        } else {
                            UnansweredRemotePrompt::Unknown
                        };
                    }
                    Err(error) => error,
                }
            }
            Err(error) => error,
        };
        attempt = attempt.saturating_add(1);
        if remote_prompt_transport_retry_window_expired(asked_at.elapsed()) {
            crate::logging::warn_with_fields(
                "daemon.remote_prompt_dispatch",
                "the worker did not say whether a remote prompt arrived",
                serde_json::json!({
                    "agent_id": dispatch.agent_id,
                    "worker_kernel_id": dispatch.worker_kernel_id,
                    "prompt_id": dispatch.prompt_id,
                    "attempt": attempt,
                    "error": error.to_string(),
                }),
            );
            break;
        }
        tokio::time::sleep(remote_prompt_transport_retry_delay(attempt)).await;
    }
    UnansweredRemotePrompt::Unknown
}

pub fn remote_prompt_receipt_says_never_arrived(
    state: &KernelRuntimeState,
    dispatch: &crate::app::KernelRemotePromptDispatch,
    receipt: Option<crate::transport::relay_peer::LeasedPromptReceipt>,
) -> bool {
    let Some(execution_lease_id) = state
        .owned
        .agent_store
        .get_agent(&dispatch.agent_id)
        .ok()
        .and_then(|agent| {
            agent
                .remote_execution()
                .map(|binding| binding.execution_lease_id.clone())
        })
    else {
        return false;
    };
    matches!(
        remote_prompt_receipt_action(&dispatch.prompt_id, &execution_lease_id, receipt),
        Ok(RemotePromptReceiptAction::RejectUnadmitted(
            crate::transport::relay_peer::LeasedPromptRejection::NotReceived
        ))
    )
}

pub async fn query_remote_prompt_worker_receipt(
    state: &KernelRuntimeState,
    dispatch: &crate::app::KernelRemotePromptDispatch,
) -> Result<Option<crate::transport::relay_peer::LeasedPromptReceipt>, DaemonError> {
    query_remote_prompt_receipt(state, dispatch, true).await
}

pub async fn query_remote_prompt_receipt(
    state: &KernelRuntimeState,
    dispatch: &crate::app::KernelRemotePromptDispatch,
    final_answer: bool,
) -> Result<Option<crate::transport::relay_peer::LeasedPromptReceipt>, DaemonError> {
    state
        .confirm_remote_worker_format(&dispatch.agent_id)
        .await?;
    let send = |config, target, request| async move {
        state
            .owned
            .relay_peer_client
            .send_peer_request(
                crate::transport::relay_ports::PeerRelayRoute::ConnectedForPeerOrTemporary,
                &config,
                target,
                request,
                crate::transport::relay_ports::PeerRequestTimeout::Fixed(
                    REMOTE_PROMPT_RECEIPT_QUERY_TIMEOUT,
                ),
                None,
            )
            .await
    };
    query_remote_prompt_worker_receipt_with_transport(state, dispatch, final_answer, send).await
}

#[allow(clippy::too_many_arguments)]
pub async fn query_remote_queued_steer_receipt(
    state: &KernelRuntimeState,
    agent_id: &str,
    queued_prompt_id: &str,
    worker_kernel_id: &str,
    worker_machine_id: &str,
    leased_agent_id: &str,
    target_home_prompt_id: &str,
    worker_provider_run_id: &str,
    execution_lease_id: &str,
) -> Result<Option<crate::transport::relay_peer::LeasedPromptReceipt>, DaemonError> {
    state.confirm_remote_worker_format(agent_id).await?;
    query_remote_queued_steer_receipt_with_transport(
        state,
        agent_id,
        queued_prompt_id,
        worker_kernel_id,
        worker_machine_id,
        leased_agent_id,
        target_home_prompt_id,
        worker_provider_run_id,
        execution_lease_id,
        |config, target, request| async move {
            state
                .owned
                .relay_peer_client
                .send_peer_request(
                    crate::transport::relay_ports::PeerRelayRoute::TemporaryOnly,
                    &config,
                    target,
                    request,
                    crate::transport::relay_ports::PeerRequestTimeout::Fixed(
                        REMOTE_PROMPT_RECEIPT_QUERY_TIMEOUT,
                    ),
                    None,
                )
                .await
        },
    )
    .await
}

// Keep the same explicit identity checks as the production transport wrapper.
#[allow(clippy::too_many_arguments)]
pub async fn query_remote_queued_steer_receipt_with_transport<F, Fut>(
    state: &KernelRuntimeState,
    agent_id: &str,
    queued_prompt_id: &str,
    worker_kernel_id: &str,
    worker_machine_id: &str,
    leased_agent_id: &str,
    target_home_prompt_id: &str,
    worker_provider_run_id: &str,
    execution_lease_id: &str,
    send_request: F,
) -> Result<Option<crate::transport::relay_peer::LeasedPromptReceipt>, DaemonError>
where
    F: FnOnce(crate::config::DaemonConfig, ClientTarget, RelayPeerRequest) -> Fut + Send,
    Fut: Future<Output = Result<RelayPeerResponse, DaemonError>> + Send,
{
    let agent = state.owned.agent_store.get_agent(agent_id)?;
    let remote_execution = agent
        .remote_execution()
        .cloned()
        .filter(|binding| {
            binding.worker_kernel_id == worker_kernel_id
                && binding.worker_machine_id == worker_machine_id
        })
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "query queued steer receipt",
            message: "the agent is no longer on the worker that took the queued steer".to_string(),
        })?;
    if !remote_execution.relay_peer_protocol_compatible() {
        return Err(DaemonError::LocalTransport {
            operation: "query queued steer receipt",
            message: format!(
                "worker `{worker_kernel_id}` does not support queued-steer receipt reconciliation"
            ),
        });
    }
    let relay_config = state
        .with_app_side_effect(move |app| app.relay_config_for_remote_execution(&remote_execution))
        .await;
    let response = send_request(
        relay_config,
        ClientTarget {
            daemon_id: Some(worker_kernel_id.to_string()),
            daemon_alias: None,
        },
        RelayPeerRequest::ReconcileLeasedPromptSteerReceipt {
            leased_agent_id: leased_agent_id.to_string(),
            steer_id: queued_prompt_id.to_string(),
            target_home_prompt_id: target_home_prompt_id.to_string(),
            worker_provider_run_id: worker_provider_run_id.to_string(),
            execution_lease_id: execution_lease_id.to_string(),
        },
    )
    .await?;
    match response {
        RelayPeerResponse::LeasedPromptReceiptQueried { receipt } => {
            if receipt
                .as_ref()
                .is_some_and(|receipt| receipt.home_prompt_id != queued_prompt_id)
            {
                return Err(DaemonError::LocalTransport {
                    operation: "reconcile queued steer receipt",
                    message: "worker returned a receipt for a different queued prompt".to_string(),
                });
            }
            Ok(receipt)
        }
        other => Err(DaemonError::LocalTransport {
            operation: "query queued steer receipt",
            message: format!("unexpected worker receipt response: {other:?}"),
        }),
    }
}

pub async fn query_remote_prompt_worker_receipt_with_transport<F, Fut>(
    state: &KernelRuntimeState,
    dispatch: &crate::app::KernelRemotePromptDispatch,
    final_answer: bool,
    send_request: F,
) -> Result<Option<crate::transport::relay_peer::LeasedPromptReceipt>, DaemonError>
where
    F: FnOnce(crate::config::DaemonConfig, ClientTarget, RelayPeerRequest) -> Fut + Send,
    Fut: Future<Output = Result<RelayPeerResponse, DaemonError>> + Send,
{
    let agent = state.owned.agent_store.get_agent(&dispatch.agent_id)?;
    let remote_execution = agent
        .remote_execution()
        .cloned()
        .filter(|binding| {
            binding.worker_kernel_id == dispatch.worker_kernel_id
                && binding.leased_agent_id == dispatch.leased_agent_id
        })
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "query leased prompt receipt",
            message: "the current remote worker binding no longer matches the dispatch".to_string(),
        })?;
    if !remote_execution.relay_peer_protocol_compatible() {
        return Err(DaemonError::LocalTransport {
            operation: "query leased prompt receipt",
            message: format!(
                "worker `{}` does not support the leased prompt receipt query protocol",
                dispatch.worker_kernel_id
            ),
        });
    }
    // A final answer: a prompt the worker never received is recorded there as not received,
    // so it settles once instead of staying uncertain (row 787).
    let request = if final_answer {
        RelayPeerRequest::ReconcileLeasedPromptReceipt {
            leased_agent_id: dispatch.leased_agent_id.clone(),
            home_prompt_id: dispatch.prompt_id.clone(),
            execution_lease_id: remote_execution.execution_lease_id.clone(),
        }
    } else {
        RelayPeerRequest::GetLeasedPromptReceipt {
            leased_agent_id: dispatch.leased_agent_id.clone(),
            home_prompt_id: dispatch.prompt_id.clone(),
        }
    };
    let relay_config = state
        .with_app_side_effect(move |app| app.relay_config_for_remote_execution(&remote_execution))
        .await;
    let target = ClientTarget {
        daemon_id: Some(dispatch.worker_kernel_id.clone()),
        daemon_alias: None,
    };
    // The app lock used to derive relay configuration is released before invoking transport.
    let response = send_request(relay_config, target, request).await?;
    match response {
        RelayPeerResponse::LeasedPromptReceiptQueried { receipt } => {
            if let Some(receipt) = receipt.as_ref() {
                if receipt.home_prompt_id != dispatch.prompt_id
                    || (matches!(
                        receipt.phase,
                        crate::transport::relay_peer::LeasedPromptReceiptPhase::Active
                            | crate::transport::relay_peer::LeasedPromptReceiptPhase::Completed
                    ) && receipt.worker_provider_run_id.trim().is_empty())
                {
                    return Err(DaemonError::LocalTransport {
                        operation: "query leased prompt receipt",
                        message: "worker returned a conflicting or incomplete prompt receipt"
                            .to_string(),
                    });
                }
            }
            Ok(receipt)
        }
        other => Err(DaemonError::LocalTransport {
            operation: "query leased prompt receipt",
            message: format!("unexpected worker receipt query response: {other:?}"),
        }),
    }
}

pub fn ensure_remote_prompt_dispatching(
    state: &KernelRuntimeState,
    dispatch: &crate::app::KernelRemotePromptDispatch,
) -> Result<(), DaemonError> {
    let session = state
        .owned
        .session_store
        .get_session(&dispatch.session_id)?;
    let active = state
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &dispatch.agent_id)
        .filter(|prompt| prompt.id() == dispatch.prompt_id)
        .ok_or_else(|| DaemonError::NoActivePrompt {
            session_id: dispatch.session_id.clone(),
        })?;
    if active.durable_delivery_phase()
        == Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
    {
        return Ok(());
    }
    state.owned.mark_active_prompt_delivery(
        &dispatch.session_id,
        &dispatch.agent_id,
        &dispatch.prompt_id,
        crate::session::DurablePromptDeliveryPhase::Dispatching,
        None,
        None,
    )?;
    Ok(())
}

pub fn clear_reconciliation_pending_or_defer(
    state: &KernelRuntimeState,
    dispatch: &crate::app::KernelRemotePromptDispatch,
) -> Result<(), DaemonError> {
    if let Err(error) = persist_remote_prompt_reconciliation_pending(state, dispatch, false) {
        let detail = "the submission was rejected before admission or definitely not sent, but the reconciliation hold could not be cleared";
        if remote_prompt_reconciliation_pending(state, dispatch).unwrap_or(true) {
            state.report_remote_prompt_reconciliation_pending(dispatch, detail);
            return Err(remote_prompt_reconciliation_pending_error(dispatch, detail));
        }
        return Err(error);
    }
    Ok(())
}

pub fn persist_remote_prompt_reconciliation_pending(
    state: &KernelRuntimeState,
    dispatch: &crate::app::KernelRemotePromptDispatch,
    pending: bool,
) -> Result<(), DaemonError> {
    let session = state
        .owned
        .session_store
        .get_session(&dispatch.session_id)?;
    let previous = state
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &dispatch.agent_id)
        .filter(|prompt| prompt.id() == dispatch.prompt_id)
        .ok_or_else(|| DaemonError::NoActivePrompt {
            session_id: dispatch.session_id.clone(),
        })?;
    if previous.durable_delivery_reconciliation_pending() == pending {
        return Ok(());
    }
    let mut replacement = previous.clone();
    replacement.set_durable_delivery_reconciliation_pending(pending);
    if !state
        .owned
        .prompt_state_owner
        .replace_active_prompt_if_matches(
            &session,
            &dispatch.agent_id,
            &previous,
            replacement.clone(),
        )
    {
        return Err(DaemonError::NoActivePrompt {
            session_id: dispatch.session_id.clone(),
        });
    }
    if let Err(error) = state
        .owned
        .mirror_prompt_owner_agent_state(&dispatch.session_id, &dispatch.agent_id)
    {
        let _ = state
            .owned
            .prompt_state_owner
            .replace_active_prompt_if_matches(&session, &dispatch.agent_id, &replacement, previous);
        let (active_prompt, queued_prompts) = state
            .owned
            .prompt_state_owner
            .state_parts(&session, &dispatch.agent_id);
        let _ = state.owned.session_store.mirror_agent_prompt_state(
            &dispatch.session_id,
            &dispatch.agent_id,
            active_prompt,
            queued_prompts,
        );
        return Err(error);
    }
    Ok(())
}

pub fn remote_prompt_reconciliation_pending(
    state: &KernelRuntimeState,
    dispatch: &crate::app::KernelRemotePromptDispatch,
) -> Result<bool, DaemonError> {
    let session = state
        .owned
        .session_store
        .get_session(&dispatch.session_id)?;
    Ok(state
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &dispatch.agent_id)
        .filter(|prompt| prompt.id() == dispatch.prompt_id)
        .is_some_and(|prompt| prompt.durable_delivery_reconciliation_pending()))
}

pub fn remote_prompt_reconciliation_pending_error(
    dispatch: &crate::app::KernelRemotePromptDispatch,
    detail: &str,
) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "remote prompt delivery reconciliation pending",
        message: format!(
            "Remote delivery of prompt `{}` to worker kernel `{}` is uncertain: {detail}. The same prompt remains active in durable Dispatching state; it was not cancelled, promoted, or replayed. Do not replay until the exact worker receipt is reconciled.",
            dispatch.prompt_id, dispatch.worker_kernel_id
        ),
    }
}

pub fn remote_prompt_error_is_reconciliation_pending(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport {
            operation: "remote prompt delivery reconciliation pending",
            ..
        }
    )
}

/// The request went out on the direct connection, which broke before the answer, and the relay
/// did not repeat it.
pub fn remote_prompt_error_is_unanswered_direct_request(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::RelayTransport { code, .. }
            if code == crate::boundary_constants::PEER_DIRECT_DISCONNECTED_CODE
    )
}

pub fn remote_prompt_error_is_account_missing(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::RelayTransport { operation, code, .. }
            if matches!(*operation, "read relay peer response" | "read temporary relay peer response")
                && code == crate::transport::relay_peer::REMOTE_PROVIDER_ACCOUNT_MISSING_CODE
    )
}

pub fn remote_worker_format_current(
    state: &KernelRuntimeState,
    dispatch: &crate::app::KernelRemotePromptDispatch,
) -> Result<bool, DaemonError> {
    let agent = state.owned.agent_store.get_agent(&dispatch.agent_id)?;
    let minimum_version = if state.owned.leased_turn_needs_guest_mark(&agent, None) {
        KernelRuntimeOwnedState::MINIMUM_LEASED_GUEST_TURN_PEER_VERSION
    } else {
        crate::transport::relay_peer::MINIMUM_RELAY_PEER_RUNTIME_VERSION
    };
    Ok(agent.remote_execution().is_none_or(|binding| {
        binding
            .relay_peer_protocol_version
            .is_some_and(|version| version >= minimum_version)
    }))
}

/// Row 577: a cold launch needs the worker to hold its own tracked copy of the account;
/// a live worker run does not.
pub async fn remote_prompt_account_if_needed(
    state: &KernelRuntimeState,
    dispatch: &crate::app::KernelRemotePromptDispatch,
) -> Result<(), DaemonError> {
    let agent = state.owned.agent_store.get_agent(&dispatch.agent_id)?;
    if agent
        .remote_execution()
        .and_then(|binding| binding.active_worker_provider_run_id.as_deref())
        .is_some()
    {
        return Ok(());
    }
    state
        .ensure_agent_account_on_worker(&dispatch.agent_id)
        .await
}

pub async fn refresh_remote_prompt_binding(
    state: &KernelRuntimeState,
    dispatch: &mut crate::app::KernelRemotePromptDispatch,
) -> Result<(), DaemonError> {
    crate::logging::warn_with_fields(
        "daemon.remote_prompt_dispatch",
        "remote prompt lease stale; refreshing binding",
        serde_json::json!({
            "session_id": dispatch.session_id,
            "agent_id": dispatch.agent_id,
            "worker_kernel_id": dispatch.worker_kernel_id,
            "leased_agent_id": dispatch.leased_agent_id,
        }),
    );
    if !remote_prompt_dispatch_is_current(state, dispatch) {
        return Err(DaemonError::NoActivePrompt {
            session_id: dispatch.session_id.clone(),
        });
    }
    let agent_id = dispatch.agent_id.clone();
    let agent = state
        .refresh_remote_agent_binding_authorized(&agent_id)
        .await
        .map_err(unreached_before_send)?;
    let Some(remote_execution) = agent.remote_execution().cloned() else {
        return Err(DaemonError::LocalTransport {
            operation: "refresh remote prompt binding",
            message: format!(
                "agent `{}` did not have remote execution after binding refresh",
                dispatch.agent_id
            ),
        });
    };
    dispatch.worker_kernel_id = remote_execution.worker_kernel_id;
    dispatch.leased_agent_id = remote_execution.leased_agent_id;
    dispatch.relay_url = remote_execution.relay_url;
    dispatch.relay_token = remote_execution.relay_token;
    Ok(())
}

pub fn remote_prompt_dispatch_is_current(
    state: &KernelRuntimeState,
    dispatch: &crate::app::KernelRemotePromptDispatch,
) -> bool {
    let Ok(session) = state.owned.session_store.get_session(&dispatch.session_id) else {
        return false;
    };
    if state
        .owned
        .agent_store
        .get_agent(&dispatch.agent_id)
        .map_or(true, |agent| agent.archived())
    {
        return false;
    }
    state
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &dispatch.agent_id)
        .is_some_and(|prompt| prompt.id() == dispatch.prompt_id)
}

pub fn remote_prompt_transport_retry_delay(attempt: u32) -> std::time::Duration {
    let multiplier = 1_u64 << attempt.saturating_sub(1).min(3);
    std::time::Duration::from_millis(250_u64.saturating_mul(multiplier))
}

pub fn remote_prompt_transport_retry_window_expired(elapsed: std::time::Duration) -> bool {
    elapsed >= REMOTE_PROMPT_TRANSPORT_RETRY_WINDOW
}

pub fn classify_remote_prompt_submission_outcome(
    result: Result<Option<String>, DaemonError>,
    send_boundary: RelaySendBoundary,
    request_transport_started: bool,
) -> RemotePromptSubmissionOutcome {
    match result {
        Ok(Some(provider_run_id)) => RemotePromptSubmissionOutcome::Accepted(provider_run_id),
        Ok(None) if send_boundary == RelaySendBoundary::Cut => RemotePromptSubmissionOutcome::Cut,
        Ok(None) => RemotePromptSubmissionOutcome::Withdrawn,
        Err(error) if remote_prompt_error_is_known_pre_admission_rejection(&error) => {
            RemotePromptSubmissionOutcome::RejectedBeforeAdmission(error)
        }
        Err(error)
            if !request_transport_started
                || remote_prompt_error_is_definitely_pre_send_after_transport_start(&error) =>
        {
            RemotePromptSubmissionOutcome::DefinitelyPreSend(error)
        }
        Err(error) => RemotePromptSubmissionOutcome::Indeterminate(error),
    }
}

pub fn remote_prompt_error_is_known_pre_admission_rejection(error: &DaemonError) -> bool {
    let DaemonError::RelayTransport {
        operation, code, ..
    } = error
    else {
        return false;
    };
    matches!(
        *operation,
        "read relay peer response" | "read temporary relay peer response"
    ) && (super::provider_turn_admission::provider_memory_wait_reason(error).is_some()
        || matches!(
            code.as_str(),
            crate::transport::relay_peer::REMOTE_PROVIDER_ACCOUNT_UNUSABLE_CODE
                | crate::transport::relay_peer::REMOTE_PROVIDER_ACCOUNT_MISSING_CODE
                | crate::transport::relay_peer::LEASED_TURN_STILL_RUNNING_CODE
                | "leased_agent_not_found"
                | "execution_lease_not_found"
                | "target_not_connected"
                | "target_not_allowed"
                | "action_not_allowed"
        )
        || remote_prompt_error_is_no_room(error))
}

/// The worker refused the request before running any of it, because it had no room to remember
/// another one.
pub fn remote_prompt_error_is_no_room(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::RelayTransport { code, .. }
            if code == crate::boundary_constants::PEER_REPLAY_FULL_CODE
    )
}

pub fn remote_prompt_error_is_definitely_pre_send_after_transport_start(
    error: &DaemonError,
) -> bool {
    let operation = match error {
        DaemonError::LocalTransport { operation, .. }
        | DaemonError::RelayTransport { operation, .. } => *operation,
        _ => return false,
    };
    matches!(
        operation,
        "connect temporary relay peer socket"
            | "serialize temporary relay register"
            | "write temporary relay register"
            | "send relay peer request"
            | "serialize relay peer request"
            | "encrypt relay payload"
            | "get_live_kernel"
            | "relay_metadata_query"
            | "connect relay metadata socket"
            | "write relay metadata request"
            | "read relay metadata response"
            | "decode relay metadata response"
    )
}

/// The other machine did not answer in time before anything of the message was sent.
pub const UNREACHED_BEFORE_SEND_OPERATION: &str = "reach the worker before sending";

/// Renewing the lease asks for no message yet: a missing answer there means that the message never
/// left this machine. Any other error of the worker keeps its own words.
pub fn unreached_before_send(error: DaemonError) -> DaemonError {
    match error {
        DaemonError::LocalTransport {
            operation: "read relay peer response" | "read temporary relay peer response",
            message,
        } if message.starts_with(crate::boundary_constants::RELAY_PEER_RESPONSE_TIMED_OUT) => {
            DaemonError::LocalTransport {
                operation: UNREACHED_BEFORE_SEND_OPERATION,
                message,
            }
        }
        error => error,
    }
}

pub const UNAVAILABLE_SLICE_OPERATION: &str = "submit remote prompt to unavailable slice";

pub fn remote_prompt_unavailable_slice_error(
    slice_store: &crate::slice::SliceStore,
    remote_execution: &crate::agent::RemoteAgentBinding,
    session_id: &str,
    agent_id: &str,
) -> Option<DaemonError> {
    let slice = slice_store
        .list_by_session(session_id)
        .into_iter()
        .find(|slice| {
            slice
                .agent_ids
                .iter()
                .any(|candidate| candidate == agent_id)
        })
        .or_else(|| slice_store.resolve_by_worker_kernel_ref(&remote_execution.worker_kernel_id))
        .or_else(|| {
            slice_store.resolve_by_worker_kernel_ref(&remote_execution.worker_machine_id)
        })?;
    if remote_prompt_slice_status_allows_transport_retry(&slice.status) {
        return None;
    }
    let status = format!("{:?}", slice.status).to_ascii_lowercase();
    Some(DaemonError::LocalTransport {
        operation: UNAVAILABLE_SLICE_OPERATION,
        message: format!(
            "agent `{agent_id}` is deployed in {status} slice `{}`; start the slice before sending a prompt (worker kernel `{}` is unreachable)",
            slice.name, remote_execution.worker_kernel_id
        ),
    })
}

pub fn remote_prompt_dispatch_unavailable_slice_error(
    state: &KernelRuntimeState,
    dispatch: &crate::app::KernelRemotePromptDispatch,
) -> Option<DaemonError> {
    let agent = state.owned.agent_store.get_agent(&dispatch.agent_id).ok()?;
    let remote_execution = agent.remote_execution()?;
    remote_prompt_unavailable_slice_error(
        &state.owned.slice_store,
        remote_execution,
        &dispatch.session_id,
        &dispatch.agent_id,
    )
}

pub fn remote_prompt_slice_status_allows_transport_retry(
    status: &crate::slice::SliceStatus,
) -> bool {
    matches!(
        status,
        crate::slice::SliceStatus::Starting | crate::slice::SliceStatus::Running
    )
}

impl KernelRuntimeState {
    #[cfg(any(test, feature = "test-support"))]
    pub async fn submit_remote_prompt_attempt(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        prompt: String,
        attachments: Vec<crate::transport::relay_peer::RelayPromptAttachment>,
        unexpected_response_message: &'static str,
    ) -> Result<Option<String>, DaemonError> {
        let attempt = self
            .submit_remote_prompt_attempt_raw(
                dispatch,
                prompt,
                attachments,
                unexpected_response_message,
            )
            .await;
        attempt.result
    }

    pub async fn submit_remote_prompt_attempt_with_outcome(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        prompt: String,
        attachments: Vec<crate::transport::relay_peer::RelayPromptAttachment>,
        unexpected_response_message: &'static str,
    ) -> RemotePromptSubmissionOutcome {
        let attempt = self
            .submit_remote_prompt_attempt_raw(
                dispatch,
                prompt,
                attachments,
                unexpected_response_message,
            )
            .await;
        classify_remote_prompt_submission_outcome(
            attempt.result,
            attempt.send_boundary,
            attempt.request_transport_started,
        )
    }

    pub async fn submit_remote_prompt_attempt_raw(
        &self,
        dispatch: &crate::app::KernelRemotePromptDispatch,
        prompt: String,
        attachments: Vec<crate::transport::relay_peer::RelayPromptAttachment>,
        unexpected_response_message: &'static str,
    ) -> RemotePromptSubmissionAttempt {
        // The send boundary cut retired fires out of this prompt's batch (in an earlier attempt or
        // before a restart): what is relayed is derived from the rows it still carries.
        let (prompt, cut_workflow) = match self.cut_wake_batch(
            &dispatch.session_id,
            &dispatch.agent_id,
            &dispatch.prompt_id,
        ) {
            Ok(Some(wake)) => (wake.text, wake.workflow.is_none()),
            Ok(None) => (prompt, false),
            Err(error) => {
                return RemotePromptSubmissionAttempt {
                    result: Err(error),
                    send_boundary: RelaySendBoundary::Send,
                    request_transport_started: false,
                };
            }
        };
        let agent_id = dispatch.agent_id.clone();
        let prompt_id = dispatch.prompt_id.clone();
        let closure_prompt_id = prompt_id.clone();
        let expected_leased_agent_id = dispatch.leased_agent_id.clone();
        let mut hidden_system_context = self.owned.context_with_agent_release_note(
            &dispatch.agent_id,
            &dispatch.prompt_id,
            dispatch.prompt_origin,
            false,
            dispatch.hidden_system_context.clone(),
        );
        match self.owned.agent_task_context_hint(
            &dispatch.session_id,
            &dispatch.agent_id,
            &dispatch.prompt_id,
        ) {
            Ok(Some(hint)) if !hidden_system_context.contains(&hint) => {
                hidden_system_context = format!("{}\n\n{hint}", hidden_system_context.trim())
                    .trim()
                    .to_string();
            }
            Ok(_) => {}
            Err(error) => {
                return RemotePromptSubmissionAttempt {
                    result: Err(error),
                    send_boundary: RelaySendBoundary::Send,
                    request_transport_started: false,
                };
            }
        }
        let hidden_system_context = match self
            .owned
            .hidden_context_with_instructions(&dispatch.agent_id, &hidden_system_context)
        {
            Ok(context) => context,
            Err(error) => {
                return RemotePromptSubmissionAttempt {
                    result: Err(error),
                    send_boundary: RelaySendBoundary::Send,
                    request_transport_started: false,
                };
            }
        };
        // A10: an elevated leased turn's worker fence lands before its prompt.
        if let Err(error) = self.fence_leased_turn(dispatch).await {
            return RemotePromptSubmissionAttempt {
                result: Err(error),
                send_boundary: RelaySendBoundary::Send,
                request_transport_started: false,
            };
        }
        let skill_session_id = dispatch.session_id.clone();
        let skill_prompt_id = dispatch.prompt_id.clone();
        let workflow_context = dispatch.workflow_context.clone().filter(|_| !cut_workflow);
        let git_context = remote_git_turn_context(dispatch);
        let callback_state = self.clone();
        let send_dispatch = dispatch.clone();
        let transport_started = std::sync::Arc::new(AtomicBool::new(false));
        let mark_transport_started = std::sync::Arc::clone(&transport_started);
        let send_boundary = std::sync::Arc::new(std::sync::Mutex::new(RelaySendBoundary::Send));
        let decided_send_boundary = std::sync::Arc::clone(&send_boundary);
        #[cfg(any(test, feature = "test-support"))]
        super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
            &prompt_id,
            "leased_agent_lane_wait_started",
        );
        let result = self.with_current_remote_extension_manifest(
            &agent_id,
            &expected_leased_agent_id,
            move |agent, remote_execution, manifest| async move {
                #[cfg(any(test, feature = "test-support"))]
                super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
                    &closure_prompt_id,
                    "leased_agent_lane_acquired",
                );
                super::worker_lease_trust::ensure_worker_machine_trusted(&remote_execution)?;
                if !remote_execution.relay_peer_protocol_compatible() {
                    return Err(DaemonError::LocalTransport {
                        operation: "dispatch remote agent prompt",
                        message: format!(
                            "remote worker `{}` has an incompatible or legacy relay peer protocol {:?}; rebind the remote agent before dispatch (current protocol {})",
                            remote_execution.worker_kernel_id,
                            remote_execution.relay_peer_protocol_version,
                            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                        ),
                    });
                }
                if let Some(slice) = callback_state.owned.slice_store.resolve_execution_worker_kernel_ref(
                    &remote_execution.worker_kernel_id, "dispatch remote agent prompt",
                )? {
                    callback_state.settle_slice_observation_revocations(&slice.id).await?;
                }
                let native_provider_run =
                    callback_state.remote_agent_has_native_provider_run(&agent);
                let required_mcps = if native_provider_run {
                    callback_state.required_remote_mcps_for_native_provider_launch(&agent)?
                } else {
                    callback_state.required_remote_mcps_for_agent(&agent)?
                };
                let mut config = callback_state.config_snapshot().await;
                if let (Some(relay_url), Some(relay_token)) = (
                    remote_execution.relay_url.clone(),
                    remote_execution.relay_token.clone(),
                ) {
                    config.apply_remote_relay_override(relay_url, relay_token);
                }
                let target = ClientTarget {
                    daemon_id: Some(remote_execution.worker_kernel_id.clone()),
                    daemon_alias: None,
                };
                let session = callback_state.owned.session_store.get_session(agent.session_id())?;
                let fresh_workflow = callback_state.owned.prompt_state_owner
                    .active_prompt_for_agent(&session, agent.id())
                    .filter(|active| active.id() == closure_prompt_id)
                    .map(|active| callback_state.owned.workflow_prompt_requires_fresh_provider_context(
                        agent.session_id(), agent.id(), &active,
                    ))
                    .transpose()?.unwrap_or(false);
                let hidden_system_context = callback_state.owned.remote_prompt_hidden_context(
                    &agent,
                    &remote_execution.leased_agent_id,
                    &closure_prompt_id,
                    &hidden_system_context,
                    fresh_workflow,
                    native_provider_run,
                )?;
                let response_timeout = super::leased_profile_transition_runtime::worker_profile_response_timeout(
                    crate::boundary_constants::LEASED_PROMPT_SUBMIT_RESPONSE_TIMEOUT, agent.provider());
                // MP-08 / MP-10: the home delivers its own catalog revision; the worker
                // never resolves skills itself and a failed transfer refuses the turn.
                let (native, worker_run) = if super::skills_dispatch::remote_turn_needs_native_inventory(
                    &callback_state,
                    &skill_session_id,
                    agent.id(),
                    &skill_prompt_id,
                )? {
                    callback_state.remote_dispatch_native_entries(&agent).await?
                } else {
                    (vec![], super::skills_dispatch::ReportedWorkerRun::Unknown)
                };
                let (hidden_system_context, native_skill_selections) = match super::skills_dispatch::prepare_remote_turn(
                    &callback_state,
                    &skill_session_id,
                    agent.id(),
                    &skill_prompt_id,
                    &remote_execution.leased_agent_id,
                    &native,
                    &worker_run,
                )? {
                    Some(turn) => {
                        let native_skill_selections = crate::transport::relay_peer::LeasedNativeSkills {
                            catalog_revision: turn.catalog_revision,
                            selections: turn.native_selections.clone(),
                        };
                        let context = crate::transport::relay_peer::RemoteSkillSyncContext {
                            home_kernel_id: config.daemon_id.clone(),
                            home_session_id: skill_session_id.clone(),
                            home_agent_id: agent.id().to_string(),
                            leased_agent_id: remote_execution.leased_agent_id.clone(),
                        };
                        let materialized = callback_state
                            .ensure_remote_skill_set(&config, &remote_execution, &context, &turn.set)
                            .await?;
                        super::skills_dispatch::bind_remote_roots(
                            &callback_state,
                            &skill_session_id,
                            agent.id(),
                            &skill_prompt_id,
                            &materialized,
                        )?;
                        let skills = turn.hidden_context(&materialized)?;
                        let hidden = if skills.is_empty() {
                            hidden_system_context
                        } else if hidden_system_context.is_empty() {
                            skills
                        } else {
                            format!("{skills}\n{hidden_system_context}")
                        };
                        (hidden, native_skill_selections)
                    }
                    None => (hidden_system_context, Default::default()),
                };
                let for_a_guest = callback_state.owned.leased_turn_is_for_a_guest(&agent, None)?;
                let request = RelayPeerRequest::SubmitLeasedPrompt {
                    leased_agent_id: remote_execution.leased_agent_id,
                    expected_profile:
                        crate::transport::relay_peer::RelayAgentExecutionProfile::from(&agent),
                    provider_resume_state: Some(if fresh_workflow { crate::provider::ProviderResumeState::default() } else { agent.provider_resume_state().clone() }),
                    prompt,
                    hidden_system_context,
                    attachments,
                    workflow_context,
                    git_context: Some(git_context),
                    required_mcps,
                    remote_extension_manifest: manifest,
                    native_skill_selections,
                    for_a_guest,
                };
                mark_transport_started.store(true, Ordering::Relaxed);
                #[cfg(any(test, feature = "test-support"))]
                super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
                    &closure_prompt_id,
                    "worker_request_enqueue_started",
                );
                // The send boundary (row 619) is the relay's last check, after every wait for the
                // relay's state or a connection: a timer's cancel decided by then keeps its
                // retired fires from the worker. A request already sent is settled by the
                // worker's receipt.
                let boundary = || {
                    let decided = callback_state.owned.relay_send_boundary(&send_dispatch)?;
                    if decided == RelaySendBoundary::Send {
                        return Ok(());
                    }
                    *decided_send_boundary
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = decided;
                    Err(DaemonError::LocalTransport {
                        operation: "relay leased prompt",
                        message: "a timer's cancel kept the prompt from the worker".into(),
                    })
                };
                let waiter = match callback_state
                    .enqueue_leased_worker_request_authorized(
                        &config,
                        target,
                        request,
                        response_timeout,
                        boundary,
                    )
                    .await
                {
                    Ok(waiter) => waiter,
                    Err(_)
                        if *decided_send_boundary
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            != RelaySendBoundary::Send =>
                    {
                        return Ok(None);
                    }
                    Err(error) => return Err(error),
                };
                #[cfg(any(test, feature = "test-support"))]
                super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
                    &closure_prompt_id,
                    "worker_request_enqueued",
                );
                Ok(Some(waiter))
            },
        )
        .await;
        let result = match result {
            Ok(None) => Ok(None),
            Ok(Some(waiter)) => {
                #[cfg(any(test, feature = "test-support"))]
                super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
                    &prompt_id,
                    "peer_response_wait_started",
                );
                let result = match waiter.wait().await {
                    Ok(RelayPeerResponse::LeasedPromptSubmitted {
                        provider_run_id, ..
                    }) => Ok(Some(provider_run_id)),
                    Ok(other) => Err(DaemonError::LocalTransport {
                        operation: "submit remote prepared prompt",
                        message: format!("{unexpected_response_message}: {other:?}"),
                    }),
                    Err(error) => Err(error),
                };
                #[cfg(any(test, feature = "test-support"))]
                super::remote_prompt_dispatch_execution_runtime::record_remote_prompt_dispatch_test_stage(
                    &prompt_id,
                    "peer_response_wait_returned",
                );
                result
            }
            Err(error) => Err(error),
        };
        let send_boundary = *send_boundary
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        RemotePromptSubmissionAttempt {
            result,
            send_boundary,
            request_transport_started: transport_started.load(Ordering::Relaxed),
        }
    }
}

pub fn remote_prompt_error_should_refresh_binding(error: &DaemonError) -> bool {
    match error {
        DaemonError::LeasedAgentNotFound { .. } | DaemonError::ExecutionLeaseNotFound { .. } => {
            true
        }
        DaemonError::LocalTransport { message, .. } => {
            message.contains("leased agent") && message.contains("was not found")
                || message.contains("execution lease") && message.contains("was not found")
                || message.contains("leased_agent_not_found")
                || message.contains("execution_lease_not_found")
        }
        DaemonError::RelayTransport { code, message, .. } => {
            code == "leased_agent_not_found"
                || code == "execution_lease_not_found"
                || message.contains("leased agent") && message.contains("was not found")
                || message.contains("execution lease") && message.contains("was not found")
        }
        _ => false,
    }
}

pub fn remote_prompt_error_should_retry_transport(error: &DaemonError) -> bool {
    let (operation, message) = match error {
        DaemonError::RelayTransport {
            operation,
            retryable: true,
            ..
        } => {
            return matches!(
                *operation,
                "read relay peer response" | "read temporary relay peer response"
            );
        }
        DaemonError::RelayTransport { .. } => return false,
        // Finding the worker's relay asks Cloud first; its outage or rate limit
        // (500, 429) is as transient as the relay's, so the turn keeps being
        // carried (row 787). A refused grant or link stays final.
        DaemonError::LocalTransport {
            operation:
                "cloud relay request" | "read cloud relay response" | "decode cloud relay response",
            ..
        } => return crate::runtime::cloud_api_client::cloud_error_is_retryable(error),
        DaemonError::LocalTransport { operation, message } => (*operation, message.as_str()),
        _ => return false,
    };
    // This worker rejection precedes prompt admission. The existing bounded
    // retry window can wait for native tools/list without replaying a turn.
    let native_pending = match operation {
        "remote runtime tool catalog reload" => message,
        "read relay peer response" | "read temporary relay peer response" => message
            .strip_prefix("local transport `remote runtime tool catalog reload` failed: ")
            .unwrap_or(""),
        _ => "",
    };
    if native_pending.starts_with("native_runtime_catalog_refresh_pending:") {
        return true;
    }
    if matches!(
        operation,
        "connect temporary relay peer socket"
            | "write temporary relay register"
            | "write temporary relay peer request"
    ) {
        return true;
    }
    let message = message.to_ascii_lowercase();
    let transient_message = [
        "target daemon is not connected to relay",
        "target daemon disconnected from relay",
        "relay is not connected",
        "relay peer request was cancelled",
        "timed out waiting for relay peer response",
        "not currently visible on relay",
        "did not appear on relay",
        "connection reset",
        "connection abort",
        "connection refused",
        "connection closed",
        "relay closed temporary peer connection",
        "closed without",
        "broken pipe",
        "temporarily unavailable",
        "websocket",
    ]
    .iter()
    .any(|candidate| message.contains(candidate));
    transient_message
        && matches!(
            operation,
            "send relay peer request"
                | "read relay peer response"
                | "read temporary relay peer response"
                | "get_live_kernel"
                | "relay_metadata_query"
                | "connect relay metadata socket"
                | "write relay metadata request"
                | "read relay metadata response"
        )
}

pub fn remote_git_turn_context(
    dispatch: &crate::app::KernelRemotePromptDispatch,
) -> crate::transport::relay_peer::RemoteGitTurnContext {
    crate::transport::relay_peer::RemoteGitTurnContext {
        home_session_id: dispatch.session_id.clone(),
        home_agent_id: dispatch.agent_id.clone(),
        home_prompt_id: dispatch.prompt_id.clone(),
        home_turn_id: dispatch.prompt_id.clone(),
        source_attachment_id: Some(dispatch.source_attachment_id.clone()),
        workspace_live_sync_mode: dispatch.workspace_live_sync_mode,
        prompt_origin: Some(dispatch.prompt_origin),
        external_provider: dispatch.external_provider.clone(),
        external_provider_session_id: dispatch.external_provider_session_id.clone(),
        external_provider_turn_id: dispatch.external_provider_turn_id.clone(),
        prompt_summary: crate::prompt_transcript::render_prompt_transcript(
            &dispatch.prompt,
            &dispatch.attachments,
        ),
    }
}
