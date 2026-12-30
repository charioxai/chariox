// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Outbound relay peer requests and pending response correlation.

use chariox_relay::protocol::canonical_peer_daemon_id;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};

use super::connection_state::PeerReply;
use super::peer_replay::PEER_REPLAY_FULL_CODE;
use super::*;

static TEMPORARY_PEER_REQUEST_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Leased prompt submission can synchronously start or relaunch the worker
/// provider. Codex may spend up to roughly 180s across MCP handshake retry
/// attempts before it can return the real provider run id, and home must not
/// invent a placeholder run id. Keep this timeout above that provider-start
/// envelope so remote prompt dispatch reports the authoritative worker result.
#[cfg(all(test, feature = "test-group-state"))]
pub use chariox_kernel_base::boundary_constants::LEASED_PROMPT_SUBMIT_RESPONSE_TIMEOUT;

use super::peer_trace::RelayPeerRequestTrace;

/// Removes a queued peer request from the pending map however its waiter ends, including
/// a caller deadline that drops the waiter before the response deadline fires.
struct PendingPeerRequest {
    state: Arc<RwLock<RelayClientState>>,
    request_id: String,
}

impl Drop for PendingPeerRequest {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.state.try_write() {
            guard.pending_peer_requests.remove(&self.request_id);
        } else if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let state = Arc::clone(&self.state);
            let request_id = std::mem::take(&mut self.request_id);
            runtime.spawn(async move {
                state
                    .write()
                    .await
                    .pending_peer_requests
                    .remove(&request_id);
            });
        }
    }
}

pub(crate) use chariox_kernel_base::transport::relay_ports::RelayPeerResponseWaiter;

pub(super) fn elapsed_ms_u64(started_at: Instant) -> u64 {
    let elapsed_ms = started_at.elapsed().as_millis();
    elapsed_ms.min(u128::from(u64::MAX)) as u64
}

const RELAY_IDENTITY_REFRESH_TIMEOUT: Duration = Duration::from_secs(5);
const NO_ROOM_RETRY_DELAY: Duration = Duration::from_secs(1);

struct RelayIdentityRetryContext {
    router: Arc<crate::runtime::router::CommandRouter>,
    sent_relay_token: Option<String>,
    target: ClientTarget,
    encrypted_request: EncryptedRelayPayload,
}

async fn refresh_cloud_relay_identity_and_replay(
    retry: &RelayIdentityRetryContext,
    state: &Arc<RwLock<RelayClientState>>,
    peer_direct: &Arc<super::peer_direct::PeerDirectManager>,
    request_id: &str,
    response_deadline: Option<tokio::time::Instant>,
) -> Option<oneshot::Receiver<RelayPeerResponseEnvelope>> {
    if !crate::runtime::cloud_relay_control::cloud_relay_transport_selected(
        &retry.router.relay_config_snapshot(),
    ) {
        return None;
    }
    let refresh_budget = match response_deadline {
        Some(deadline) => deadline
            .saturating_duration_since(tokio::time::Instant::now())
            .min(RELAY_IDENTITY_REFRESH_TIMEOUT),
        None => RELAY_IDENTITY_REFRESH_TIMEOUT,
    };
    if refresh_budget.is_zero() {
        return None;
    }
    let Ok(Ok(())) = tokio::time::timeout(
        refresh_budget,
        retry
            .router
            .ensure_cloud_relay_connection_replacing(retry.sent_relay_token.as_deref()),
    )
    .await
    else {
        return None;
    };
    let refreshed_config = retry.router.relay_config_snapshot();
    let new_token = refreshed_config
        .relay_token
        .as_deref()
        .map(str::trim)
        .filter(|token| !token.is_empty())?;
    if retry.sent_relay_token.as_deref() == Some(new_token) {
        return None;
    }
    let mut registration = retry.router.relay_registration();
    registration.auth_token = new_token.to_string();
    let (tx, new_rx) = {
        let mut guard = state.write().await;
        let tx = guard.outgoing_tx.clone()?;
        let (new_tx, new_rx) = oneshot::channel();
        guard.pending_peer_requests.insert(
            request_id.to_string(),
            PeerReply {
                direct: false,
                sender: new_tx,
            },
        );
        (tx, new_rx)
    };
    let reauth = RelayEnvelope::DaemonHeartbeat {
        daemon_id: retry.router.relay_daemon_id(),
        registration: Some(registration),
    };
    let retry_env = RelayEnvelope::DaemonPeerRequest {
        request_id: request_id.to_string(),
        target: retry.target.clone(),
        encrypted_request: retry.encrypted_request.clone(),
    };
    // Both envelopes share the priority FIFO lane so the relay verifies the renewed
    // registration before forwarding the replayed peer request.
    if send_outgoing_envelope(&tx, reauth).is_ok() && send_outgoing_envelope(&tx, retry_env).is_ok()
    {
        peer_direct.notify_relay_identity_refreshed();
        return Some(new_rx);
    }
    state.write().await.pending_peer_requests.remove(request_id);
    None
}

/// Waits a moment and sends a refused request again over the relay. `None` when the caller's
/// time does not allow another try or the relay is gone.
async fn resend_when_there_is_room(
    state: &Arc<RwLock<RelayClientState>>,
    request_id: &str,
    (target, encrypted_request): &(ClientTarget, EncryptedRelayPayload),
    deadline: Option<tokio::time::Instant>,
) -> Option<oneshot::Receiver<RelayPeerResponseEnvelope>> {
    let again_at = tokio::time::Instant::now() + NO_ROOM_RETRY_DELAY;
    if deadline.is_some_and(|deadline| again_at >= deadline) {
        return None;
    }
    tokio::time::sleep_until(again_at).await;
    let (outgoing, answer) = {
        let mut guard = state.write().await;
        let outgoing = guard.outgoing_tx.clone()?;
        let (sender, answer) = oneshot::channel();
        guard.pending_peer_requests.insert(
            request_id.to_string(),
            PeerReply {
                direct: false,
                sender,
            },
        );
        (outgoing, answer)
    };
    let envelope = RelayEnvelope::DaemonPeerRequest {
        request_id: request_id.to_string(),
        target: target.clone(),
        encrypted_request: encrypted_request.clone(),
    };
    if send_outgoing_envelope(&outgoing, envelope).is_ok() {
        return Some(answer);
    }
    state.write().await.pending_peer_requests.remove(request_id);
    None
}

fn relay_transport_error(operation: &'static str, error: RelayError) -> DaemonError {
    DaemonError::RelayTransport {
        operation,
        code: error.code,
        message: error.message,
        retryable: error.retryable,
    }
}

#[allow(dead_code)]
#[derive(Debug)]
pub(super) struct RelayPeerResponseEnvelope {
    pub(super) from_daemon_id: String,
    pub(super) encrypted_response: Option<EncryptedRelayPayload>,
    pub(super) error: Option<RelayError>,
}

pub async fn send_peer_request_to_known_kernel_via_relay(
    config: &crate::config::DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    target: ClientTarget,
    target_public_key: &str,
    request: RelayPeerRequest,
) -> Result<RelayPeerResponse, DaemonError> {
    send_peer_request_to_known_kernel_via_relay_with_timeout(
        config,
        state,
        target,
        target_public_key,
        request,
        Duration::from_millis(config.relay_request_timeout_ms),
    )
    .await
}

/// The request left on the connected relay and no answer came back in time.
/// The other kernel answered, but in a form this one cannot read: another release's wire.
/// Asking again gets the same answer. Both operations name the decode of an authenticated
/// peer payload; a relay frame that cannot be read names no peer and stays a link error.
#[cfg(all(test, feature = "test-group-surface"))]
pub(crate) use chariox_kernel_base::boundary_helpers::peer_reply_unreadable;

pub(crate) fn relay_peer_response_timed_out(response_timeout: Option<Duration>) -> DaemonError {
    DaemonError::LocalTransport {
        operation: "read relay peer response",
        message: relay_peer_response_timeout_message(response_timeout),
    }
}

fn relay_peer_response_timeout_message(response_timeout: Option<Duration>) -> String {
    format!(
        "{RELAY_PEER_RESPONSE_TIMED_OUT} after {}ms",
        response_timeout
            .map(|timeout| timeout.as_millis())
            .unwrap_or(0)
    )
}

pub(crate) use chariox_kernel_base::boundary_constants::RELAY_PEER_RESPONSE_TIMED_OUT;

pub(crate) async fn send_peer_request_to_known_kernel_via_relay_with_timeout(
    config: &crate::config::DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    target: ClientTarget,
    target_public_key: &str,
    request: RelayPeerRequest,
    response_timeout: impl Into<Option<Duration>> + Send,
) -> Result<RelayPeerResponse, DaemonError> {
    enqueue_peer_request_to_known_kernel_via_relay_with_timeout(
        config,
        state,
        target,
        target_public_key,
        request,
        response_timeout,
    )
    .await?
    .await_response()
    .await
}

pub(crate) async fn enqueue_peer_request_to_known_kernel_via_relay_with_timeout(
    config: &crate::config::DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    target: ClientTarget,
    target_public_key: &str,
    request: RelayPeerRequest,
    response_timeout: impl Into<Option<Duration>> + Send,
) -> Result<RelayPeerResponseWaiter, DaemonError> {
    enqueue_peer_request_to_known_kernel_via_relay_authorized(
        config,
        state,
        target,
        target_public_key,
        request,
        response_timeout,
        || Ok(()),
    )
    .await
}

pub(super) async fn enqueue_peer_request_to_known_kernel_via_relay_authorized(
    config: &crate::config::DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    target: ClientTarget,
    target_public_key: &str,
    request: RelayPeerRequest,
    response_timeout: impl Into<Option<Duration>> + Send,
    authorize: impl Fn() -> Result<(), DaemonError> + Send + Sync,
) -> Result<RelayPeerResponseWaiter, DaemonError> {
    let response_timeout = response_timeout.into();
    let expected_kernel_id = if let Some(id) = target.daemon_id.as_deref() {
        canonical_peer_daemon_id(id).unwrap_or(id).to_string()
    } else if let Some(alias) = target.daemon_alias.as_deref() {
        let discovery =
            crate::runtime::cloud_api_client::relay_metadata_discovery_config(config).await?;
        let peer = relay_discovery::get_live_kernel(&discovery, alias).await?;
        authorize()?;
        if peer.public_key != target_public_key {
            return Err(DaemonError::LocalTransport {
                operation: "resolve relay peer alias",
                message: "alias resolved to a different public key".into(),
            });
        }
        peer.kernel_id
    } else {
        return Err(DaemonError::LocalTransport {
            operation: "send relay peer request",
            message: "peer target must include daemon id or alias".into(),
        });
    };
    if request.has_app_confirmation_time_ranges() {
        let known_peer_protocol = state
            .read()
            .await
            .peer_protocol_version(&expected_kernel_id);
        if known_peer_protocol.is_none() && state.read().await.outgoing_tx.is_some() {
            let probe = RelayPeerRequest::Ping {
                value: format!("peer-ver:{:016x}", rand::random::<u64>()),
            };
            if let Ok(waiter) = enqueue_peer_request_to_resolved_kernel_via_relay_authorized(
                config,
                state,
                target.clone(),
                expected_kernel_id.clone(),
                target_public_key,
                probe,
                Some(Duration::from_secs(5)),
                &authorize,
            )
            .await
            {
                let _ = waiter.await_response().await;
            }
        }
    }
    enqueue_peer_request_to_resolved_kernel_via_relay_authorized(
        config,
        state,
        target,
        expected_kernel_id,
        target_public_key,
        request,
        response_timeout,
        &authorize,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn enqueue_peer_request_to_resolved_kernel_via_relay_authorized(
    config: &crate::config::DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    target: ClientTarget,
    expected_kernel_id: String,
    target_public_key: &str,
    mut request: RelayPeerRequest,
    response_timeout: Option<Duration>,
    authorize: &(dyn Fn() -> Result<(), DaemonError> + Send + Sync),
) -> Result<RelayPeerResponseWaiter, DaemonError> {
    let cleanup_resource =
        cleanup_request_resource(&request).map(|(code, id)| (code, id.to_string()));
    let expected_public_key = target_public_key.to_string();
    // Relay-bound control messages must traverse the relay socket (never peer_direct)
    // so the relay attaches fresh key-bound caller_identity and cold-start install does
    // not dial a premature K2K link on the worker's unbound bootstrap token.
    let relay_only = matches!(
        request,
        RelayPeerRequest::PeerDirectConnect { .. }
            | RelayPeerRequest::PeerDirectRenew { .. }
            | RelayPeerRequest::InstallManagedSliceRelayToken { .. }
            | RelayPeerRequest::ConfirmManagedSliceRelayToken { .. }
            | RelayPeerRequest::RefreshManagedSliceRelayToken { .. }
    );
    if !relay_only {
        let direct = Arc::clone(&state.read().await.peer_direct);
        direct
            .start_paired_link(config, state, &expected_kernel_id, target_public_key)
            .await;
    }
    let (
        request_id,
        response_rx,
        outgoing_tx,
        encrypted_request,
        peer_direct,
        router_opt,
        sent_direct,
    ) = {
        let mut guard = state.write().await;
        // No await separates this check from inserting and enqueuing the request.
        authorize()?;
        // Sealed only now, so waiting for the state is charged to a forwarded decision.
        request.rebase_decision_budget();
        request.prepare_for_peer_protocol(guard.peer_protocol_version(&expected_kernel_id));
        let plaintext =
            crate::transport::relay_peer::seal_peer_plaintext(&request).map_err(|error| {
                DaemonError::LocalTransport {
                    operation: "serialize relay peer request",
                    message: error.to_string(),
                }
            })?;
        let encrypted_request = relay_crypto::encrypt_payload_for_peer(
            &config.relay_private_key,
            target_public_key,
            &plaintext,
        )?;
        guard.next_peer_request_id += 1;
        let request_id = format!("daemon-peer-{}", guard.next_peer_request_id);
        let sent_direct = !relay_only
            && guard.peer_direct.try_send_peer_request(
                &expected_kernel_id,
                &expected_public_key,
                &request_id,
                &encrypted_request,
            );
        let outgoing_tx = guard.outgoing_tx.clone();
        if !sent_direct && outgoing_tx.is_none() {
            return Err(DaemonError::LocalTransport {
                operation: "send relay peer request",
                message: "relay is not connected".to_string(),
            });
        }
        let (response_tx, response_rx) = oneshot::channel();
        guard.pending_peer_requests.insert(
            request_id.clone(),
            PeerReply {
                direct: sent_direct,
                sender: response_tx,
            },
        );
        (
            request_id,
            response_rx,
            outgoing_tx,
            encrypted_request,
            Arc::clone(&guard.peer_direct),
            guard.router_weak.as_ref().and_then(|w| w.upgrade()),
            sent_direct,
        )
    };
    let trace = RelayPeerRequestTrace::new(
        &request_id,
        &request,
        &target,
        "persistent",
        response_timeout
            .map(|timeout| u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0),
    );
    let relay_fallback = if sent_direct {
        Some((target.clone(), encrypted_request.clone(), Instant::now()))
    } else {
        None
    };
    let relay_identity_retry = router_opt.as_ref().map(|router| RelayIdentityRetryContext {
        router: Arc::clone(router),
        sent_relay_token: router.relay_config_snapshot().relay_token,
        target: target.clone(),
        encrypted_request: encrypted_request.clone(),
    });
    // A prompt is not among them: its own loop sends it again and looks in between whether it still counts.
    let resend = (!matches!(request, RelayPeerRequest::SubmitLeasedPrompt { .. }))
        .then(|| (target.clone(), encrypted_request.clone()));
    let may_run_again = super::peer_replay::may_run_again(&request);
    if !sent_direct {
        let outgoing_tx = outgoing_tx.expect("relay sender checked at enqueue");
        if !relay_only && router_opt.is_some() {
            peer_direct.ensure_direct_channel_background(
                router_opt,
                config.clone(),
                Arc::clone(state),
                expected_kernel_id.clone(),
                expected_public_key.clone(),
            );
        }
        let envelope = RelayEnvelope::DaemonPeerRequest {
            request_id: request_id.clone(),
            target,
            encrypted_request,
        };
        chariox_relay::transport_timing::record(
            "kernel_peer_enqueue",
            chariox_relay::transport_timing::envelope_signature(&envelope),
        );
        if send_outgoing_envelope(&outgoing_tx, envelope).is_err() {
            let mut guard = state.write().await;
            guard.pending_peer_requests.remove(&request_id);
            trace.log_completed("send_failed", Some("relay is not connected"), None);
            return Err(DaemonError::LocalTransport {
                operation: "send relay peer request",
                message: "relay is not connected".to_string(),
            });
        }
    }
    let response_deadline = response_timeout.map(|timeout| tokio::time::Instant::now() + timeout);
    let private_key = config.relay_private_key.clone();
    let state = Arc::clone(state);
    let peer_direct_for_fallback = Arc::clone(&peer_direct);
    let fallback_request_id = request_id.clone();
    let pending = PendingPeerRequest {
        state: Arc::clone(&state),
        request_id: request_id.clone(),
    };
    let authority = crate::runtime::relay_peer_authority::RelayPeerAuthority {
        kernel_id: expected_kernel_id.clone(),
        public_key: expected_public_key.clone(),
        sender_bound: true,
        owners_kernel: false,
    };
    Ok(RelayPeerResponseWaiter::new(async move {
        let mut active_rx = response_rx;
        let mut fallback = relay_fallback;
        let mut relay_identity_retry = relay_identity_retry;
        let mut may_have_run_directly = false;
        let envelope = loop {
            let response = match response_deadline {
                Some(deadline) => tokio::time::timeout_at(deadline, active_rx).await,
                None => Ok(active_rx.await),
            };
            let envelope = match response {
                Ok(Ok(envelope)) => envelope,
                Ok(Err(_)) => {
                    trace.log_completed("cancelled", Some("relay peer request was cancelled"), None);
                    return Err(DaemonError::LocalTransport {
                        operation: "read relay peer response",
                        message: "relay peer request was cancelled".to_string(),
                    });
                }
                Err(_) => {
                    drop(pending);
                    let message = relay_peer_response_timeout_message(response_timeout);
                    trace.log_completed("timeout", Some(&message), None);
                    return Err(relay_peer_response_timed_out(response_timeout));
                }
            };
            // If a direct peer channel dropped while this command was in flight,
            // or the responder rejected it because its cached direct lease identity
            // expired before renewal landed, seamlessly replay the exact same
            // encrypted request over the live authenticated relay. If the relay
            // path itself rejects with an expired machine/kernel identity on a
            // Cloud-enrolled kernel, force one token refresh, reauthenticate the
            // live socket in-order with DaemonHeartbeat, and replay once. The
            // worker deduplicates by (sender, encrypted_request) so mutations
            // execute at most once while reads and replies complete cleanly.
            let stale_direct_identity = envelope
                .error
                .as_ref()
                .is_some_and(super::peer_direct::is_expired_relay_identity_error);
            let is_direct_disconnect = envelope
                .error
                .as_ref()
                .is_some_and(|e| e.code == super::peer_direct::PEER_DIRECT_DISCONNECTED_CODE);
            if is_direct_disconnect || stale_direct_identity {
                if let Some((fb_target, fb_encrypted, sent_at)) = fallback.take() {
                    if stale_direct_identity {
                        peer_direct_for_fallback.invalidate_stale_identity_link(&expected_kernel_id);
                    }
                    if !stale_direct_identity
                        && sent_at.elapsed() >= super::peer_direct::PEER_DIRECT_REPLAY_WINDOW
                    {
                        return Err(DaemonError::RelayTransport {
                            operation: "read relay peer response",
                            code: super::peer_direct::PEER_DIRECT_AMBIGUOUS_CODE.into(),
                            message: "direct peer link dropped past replay retention window; reconcile before retrying".into(),
                            retryable: false,
                        });
                    }
                    let live_tx = {
                        let mut guard = state.write().await;
                        if let Some(tx) = guard.outgoing_tx.clone() {
                            let (new_tx, new_rx) = oneshot::channel();
                            guard
                                .pending_peer_requests
                                .insert(fallback_request_id.clone(), PeerReply {direct: false, sender: new_tx});
                            Some((tx, new_rx))
                        } else {
                            None
                        }
                    };
                    if let Some((tx, new_rx)) = live_tx {
                        let retry_env = RelayEnvelope::DaemonPeerRequest {
                            request_id: fallback_request_id.clone(),
                            target: fb_target,
                            encrypted_request: fb_encrypted,
                        };
                        if send_outgoing_envelope(&tx, retry_env).is_ok() {
                            may_have_run_directly = is_direct_disconnect && !may_run_again;
                            active_rx = new_rx;
                            continue;
                        }
                        state
                            .write()
                            .await
                            .pending_peer_requests
                            .remove(&fallback_request_id);
                    }
                } else if stale_direct_identity {
                    if let Some(retry) = relay_identity_retry.take() {
                        if let Some(new_rx) = refresh_cloud_relay_identity_and_replay(
                            &retry,
                            &state,
                            &peer_direct_for_fallback,
                            &fallback_request_id,
                            response_deadline,
                        )
                        .await
                        {
                            active_rx = new_rx;
                            continue;
                        }
                    }
                }
            }
            // The other kernel refused the request before running it: ask again until the
            // caller's time is up.
            let no_room = envelope
                .error
                .as_ref()
                .is_some_and(|e| e.code == PEER_REPLAY_FULL_CODE);
            if let Some(resend) = resend.as_ref().filter(|_| no_room) {
                if let Some(new_rx) = resend_when_there_is_room(
                    &state,
                    &fallback_request_id,
                    resend,
                    response_deadline,
                )
                .await
                {
                    active_rx = new_rx;
                    continue;
                }
            }
            break envelope;
        };
        // MP-11: the relay has no peer identity when it refuses a request
        // before dispatch. Preserve that error without authenticating a peer.
        let relay_refusal = envelope.from_daemon_id.is_empty()
            && envelope.encrypted_response.is_none()
            && envelope.error.is_some();
        if !relay_refusal
            && canonical_peer_daemon_id(&envelope.from_daemon_id)
                .unwrap_or(&envelope.from_daemon_id)
                != expected_kernel_id
        {
            return Err(DaemonError::LocalTransport {
                operation: "authenticate relay peer response",
                message: "persistent peer response came from another kernel".into(),
            });
        }
        if let Some(mut error) = envelope.error {
            // The relay refused only the repeat. The other kernel may have run the request it got
            // over the direct link, so the refusal must not read as "never ran".
            let repeat_refused = relay_refusal
                || chariox_relay::protocol::REFUSALS_IN_THE_TARGETS_NAME
                    .contains(&error.code.as_str());
            if may_have_run_directly && repeat_refused {
                error.message = format!(
                    "the direct link was lost before the answer, and the relay refused the repeat: {} ({})",
                    error.message, error.code
                );
                error.code = super::peer_direct::PEER_DIRECT_DISCONNECTED_CODE.into();
                error.retryable = true;
            }
            trace.log_completed(
                "relay_error",
                Some(&error.message),
                Some(&envelope.from_daemon_id),
            );
            return Err(cleanup_peer_error(
                "read relay peer response",
                error,
                cleanup_resource
                    .as_ref()
                    .map(|(code, id)| (*code, id.as_str())),
                Some(expected_kernel_id.as_str()),
                &envelope.from_daemon_id,
            ));
        }
        let encrypted_response = match envelope.encrypted_response {
            Some(encrypted_response) => encrypted_response,
            None => {
                let message = format!(
                    "peer `{}` returned no response payload",
                    envelope.from_daemon_id
                );
                trace.log_completed(
                    "empty_response",
                    Some(&message),
                    Some(&envelope.from_daemon_id),
                );
                return Err(DaemonError::LocalTransport {
                    operation: "read relay peer response",
                    message,
                });
            }
        };
        let decrypted = match relay_crypto::decrypt_payload_for_private_key(
            &private_key,
            &encrypted_response,
        ) {
            Ok(decrypted) => decrypted,
            Err(error) => {
                let message = error.to_string();
                trace.log_completed(
                    "decrypt_failed",
                    Some(&message),
                    Some(&envelope.from_daemon_id),
                );
                return Err(error);
            }
        };
        if decrypted.sender_public_key != expected_public_key {
            return Err(DaemonError::LocalTransport {
                operation: "authenticate relay peer response",
                message: "persistent peer response came from another public key".into(),
            });
        }
        // Retain only keys proven by a response to our encrypted target request.
        if !state
            .write()
            .await
            .claim_peer_public_key(&expected_kernel_id, &expected_public_key)
        {
            return Err(DaemonError::LocalTransport {
                operation: "pin authenticated peer response",
                message: "peer key changed while the request was pending".into(),
            });
        }
        match crate::transport::relay_peer::open_peer_plaintext::<RelayPeerResponse>(
            &decrypted.plaintext,
        ) {
            Ok(response) => {
                if let Some(version) = response.peer_protocol_version() {
                    state
                        .write()
                        .await
                        .record_peer_protocol_version(expected_kernel_id.clone(), version);
                }
                trace.log_completed("success", None, Some(&envelope.from_daemon_id));
                Ok(response)
            }
            Err(error) => {
                let message = error.to_string();
                trace.log_completed(
                    "decode_failed",
                    Some(&message),
                    Some(&envelope.from_daemon_id),
                );
                Err(DaemonError::LocalTransport {
                    operation: "decode relay peer response",
                    message,
                })
            }
        }
    })
    .with_authority(authority))
}

#[cfg(all(test, feature = "test-group-surface"))]
pub async fn send_peer_request_via_connected_relay(
    config: &crate::config::DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    target: ClientTarget,
    request: RelayPeerRequest,
) -> Result<RelayPeerResponse, DaemonError> {
    send_peer_request_via_connected_relay_with_timeout(
        config,
        state,
        target,
        request,
        Duration::from_millis(config.relay_request_timeout_ms),
    )
    .await
}

#[cfg(all(test, feature = "test-group-surface"))]
pub async fn send_peer_request_via_connected_relay_with_timeout(
    config: &crate::config::DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    target: ClientTarget,
    request: RelayPeerRequest,
    response_timeout: impl Into<Option<Duration>> + Send,
) -> Result<RelayPeerResponse, DaemonError> {
    enqueue_peer_request_via_connected_relay_with_timeout(
        config,
        state,
        target,
        request,
        response_timeout,
    )
    .await?
    .wait()
    .await
}

/// Enqueue an encrypted peer request on the connected relay sender without waiting for its reply.
pub async fn enqueue_peer_request_via_connected_relay_with_timeout(
    config: &crate::config::DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    target: ClientTarget,
    request: RelayPeerRequest,
    response_timeout: impl Into<Option<Duration>> + Send,
) -> Result<RelayPeerResponseWaiter, DaemonError> {
    enqueue_peer_request_via_connected_relay_authorized(
        config,
        state,
        target,
        request,
        response_timeout,
        || Ok(()),
    )
    .await
}

/// MP-08/MP-11: a managed slice already holds its provisioner-bound HOME key;
/// its slice runtime token is not admitted for relay metadata discovery.
pub(crate) fn managed_slice_home_public_key(
    config: &crate::config::DaemonConfig,
    target_ref: &str,
) -> Option<String> {
    let owner = config.managed_slice_relay_owner_public_key.as_ref()?;
    let binding = config.room_environment_worker_binding.as_ref()?;
    (binding.home_kernel_id == target_ref && binding.home_public_key == *owner)
        .then(|| owner.clone())
}

/// Whether a failed peer response should evict an unpinned cached key for `target_ref`.
///
/// A non-retryable refusal from the peer itself after decryption (such as `no_active_prompt`
/// or a missing lease/agent) means the worker read the encrypted request, so keeping the
/// cached key avoids an unnecessary metadata lookup or retry backoff on an immediate follow-up.
/// Any transport, crypto, timeout, retryable, relay, auth, or `invalid_request` error (which a
/// peer returns when it cannot decrypt with a stale key) still forgets the unpinned key.
fn should_forget_peer_public_key_on_error(error: &DaemonError) -> bool {
    match error {
        DaemonError::RelayPeerCleanupAbsent { .. } => false,
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code,
            retryable: false,
            ..
        } => {
            error.is_peer_answer_lost()
                || chariox_relay::protocol::REFUSALS_IN_THE_TARGETS_NAME.contains(&code.as_str())
                || matches!(
                    code.as_str(),
                    "invalid_request"
                        | "invalid_runtime_identifier"
                        | "unauthorized"
                        | "authorization_denied"
                        | "action_not_allowed"
                        | "target_not_allowed"
                )
        }
        _ => true,
    }
}

pub(crate) async fn enqueue_peer_request_via_connected_relay_authorized(
    config: &crate::config::DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    target: ClientTarget,
    request: RelayPeerRequest,
    response_timeout: impl Into<Option<Duration>> + Send,
    authorize: impl Fn() -> Result<(), DaemonError> + Send + Sync,
) -> Result<RelayPeerResponseWaiter, DaemonError> {
    authorize()?;
    let target_ref = target
        .daemon_id
        .as_deref()
        .or(target.daemon_alias.as_deref())
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "send relay peer request",
            message: "peer target must include daemon id or alias".to_string(),
        })?
        .to_string();
    let cached_public_key = state
        .read()
        .await
        .peer_public_key(&target_ref)
        .or_else(|| managed_slice_home_public_key(config, &target_ref));
    let target_public_key = match cached_public_key {
        Some(public_key) if relay_crypto::decode_public_key(&public_key).is_ok() => public_key,
        stale_public_key => {
            if stale_public_key.is_some() {
                state.write().await.forget_peer_public_key(&target_ref);
            }
            let discovery = crate::runtime::cloud_api_client::relay_metadata_discovery_config_for(
                config,
                &target_ref,
            )
            .await?;
            let kernel = relay_discovery::get_live_kernel(&discovery, &target_ref).await?;
            authorize()?;
            let public_key = kernel.public_key;
            relay_crypto::decode_public_key(&public_key)?;
            state
                .write()
                .await
                .remember_peer_public_key(target_ref.clone(), public_key.clone());
            public_key
        }
    };
    // A request its caller refused at the last check says nothing about the peer's key.
    let refused = AtomicBool::new(false);
    let waiter = match enqueue_peer_request_to_known_kernel_via_relay_authorized(
        config,
        state,
        target,
        &target_public_key,
        request,
        response_timeout,
        || authorize().inspect_err(|_| refused.store(true, Ordering::Relaxed)),
    )
    .await
    {
        Ok(waiter) => waiter,
        Err(error) => {
            if !refused.load(Ordering::Relaxed) {
                state.write().await.forget_peer_public_key(&target_ref);
            }
            return Err(error);
        }
    };
    let authority = waiter
        .authority()
        .cloned()
        .expect("encrypted peer waiter retains target identity");
    let state = Arc::clone(state);
    Ok(RelayPeerResponseWaiter::new(async move {
        let result = waiter.await_response().await;
        if let Err(ref error) = result {
            if should_forget_peer_public_key_on_error(error) {
                state.write().await.forget_peer_public_key(&target_ref);
            }
        }
        result
    })
    .with_authority(authority))
}

pub(crate) async fn send_peer_request_via_connected_relay_authenticated(
    config: &crate::config::DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    target: ClientTarget,
    request: RelayPeerRequest,
    response_timeout: Duration,
) -> Result<
    (
        RelayPeerResponse,
        crate::runtime::relay_peer_authority::RelayPeerAuthority,
    ),
    DaemonError,
> {
    enqueue_peer_request_via_connected_relay_with_timeout(
        config,
        state,
        target,
        request,
        response_timeout,
    )
    .await?
    .wait_authenticated()
    .await
}

pub(crate) async fn send_peer_request_via_temporary_connection_authenticated(
    config: &crate::config::DaemonConfig,
    target: ClientTarget,
    request: RelayPeerRequest,
    response_timeout: Duration,
) -> Result<
    (
        RelayPeerResponse,
        crate::runtime::relay_peer_authority::RelayPeerAuthority,
    ),
    DaemonError,
> {
    send_peer_request_via_temporary_connection_with_optional_timeout_authenticated(
        config,
        target,
        request,
        Some(response_timeout),
        || Ok(()),
    )
    .await
}

pub(crate) async fn send_peer_request_via_connected_relay_authorized(
    config: &crate::config::DaemonConfig,
    state: &Arc<RwLock<RelayClientState>>,
    target: ClientTarget,
    request: RelayPeerRequest,
    response_timeout: Duration,
    authorize: impl Fn() -> Result<(), DaemonError> + Send + Sync,
) -> Result<RelayPeerResponse, DaemonError> {
    enqueue_peer_request_via_connected_relay_authorized(
        config,
        state,
        target,
        request,
        response_timeout,
        authorize,
    )
    .await?
    .wait()
    .await
}

#[cfg(all(test, feature = "test-group-surface"))]
pub async fn send_peer_request_via_relay(
    app: &Arc<Mutex<DaemonApp>>,
    state: &Arc<RwLock<RelayClientState>>,
    target: ClientTarget,
    request: RelayPeerRequest,
) -> Result<RelayPeerResponse, DaemonError> {
    let config = {
        let app = app.lock().await;
        app.config().clone()
    };
    send_peer_request_via_connected_relay(&config, state, target, request).await
}

pub async fn send_peer_request_via_temporary_connection(
    config: &crate::config::DaemonConfig,
    target: ClientTarget,
    request: RelayPeerRequest,
) -> Result<RelayPeerResponse, DaemonError> {
    send_peer_request_via_temporary_connection_with_timeout(
        config,
        target,
        request,
        Duration::from_millis(config.relay_request_timeout_ms),
    )
    .await
}

pub async fn send_peer_request_via_temporary_connection_with_timeout(
    config: &crate::config::DaemonConfig,
    target: ClientTarget,
    request: RelayPeerRequest,
    response_timeout: Duration,
) -> Result<RelayPeerResponse, DaemonError> {
    send_peer_request_via_temporary_connection_authorized(
        config,
        target,
        request,
        response_timeout,
        || Ok(()),
    )
    .await
}

pub(crate) async fn send_peer_request_via_temporary_connection_authorized(
    config: &crate::config::DaemonConfig,
    target: ClientTarget,
    request: RelayPeerRequest,
    response_timeout: Duration,
    authorize: impl Fn() -> Result<(), DaemonError> + Send + Sync,
) -> Result<RelayPeerResponse, DaemonError> {
    send_peer_request_via_temporary_connection_with_optional_timeout_authorized(
        config,
        target,
        request,
        Some(response_timeout),
        authorize,
    )
    .await
}

/// A human interaction without a deadline waits until its home card settles.
/// Connection establishment is capped by the configured transport timeout.
#[cfg(all(test, feature = "test-group-surface"))]
pub(crate) async fn send_peer_request_via_temporary_connection_with_optional_timeout(
    config: &crate::config::DaemonConfig,
    target: ClientTarget,
    request: RelayPeerRequest,
    response_timeout: Option<Duration>,
) -> Result<RelayPeerResponse, DaemonError> {
    send_peer_request_via_temporary_connection_with_optional_timeout_authorized(
        config,
        target,
        request,
        response_timeout,
        || Ok(()),
    )
    .await
}

pub(super) async fn send_peer_request_via_temporary_connection_with_optional_timeout_authorized(
    config: &crate::config::DaemonConfig,
    target: ClientTarget,
    request: RelayPeerRequest,
    response_timeout: Option<Duration>,
    authorize: impl Fn() -> Result<(), DaemonError> + Send + Sync,
) -> Result<RelayPeerResponse, DaemonError> {
    send_peer_request_via_temporary_connection_with_optional_timeout_authenticated(
        config,
        target,
        request,
        response_timeout,
        authorize,
    )
    .await
    .map(|(response, _)| response)
}

async fn send_peer_request_via_temporary_connection_with_optional_timeout_authenticated(
    config: &crate::config::DaemonConfig,
    target: ClientTarget,
    request: RelayPeerRequest,
    response_timeout: Option<Duration>,
    authorize: impl Fn() -> Result<(), DaemonError> + Send + Sync,
) -> Result<
    (
        RelayPeerResponse,
        crate::runtime::relay_peer_authority::RelayPeerAuthority,
    ),
    DaemonError,
> {
    #[cfg(test)]
    {
        let mut trace = relay_discovery::TemporaryPeerTestTrace::new(config.relay_url.as_deref());
        let result = send_peer_request_via_temporary_connection_authorized_inner(
            config,
            target,
            request,
            response_timeout,
            authorize,
            &mut trace,
        )
        .await;
        trace.finish(if result.is_ok() {
            "temporary_peer_call_returned_ok"
        } else {
            "temporary_peer_call_returned_error"
        });
        result
    }
    #[cfg(not(test))]
    send_peer_request_via_temporary_connection_authorized_inner(
        config,
        target,
        request,
        response_timeout,
        authorize,
    )
    .await
}

async fn send_peer_request_via_temporary_connection_authorized_inner(
    config: &crate::config::DaemonConfig,
    target: ClientTarget,
    mut request: RelayPeerRequest,
    response_timeout: Option<Duration>,
    authorize: impl Fn() -> Result<(), DaemonError> + Send + Sync,
    #[cfg(test)] test_trace: &mut relay_discovery::TemporaryPeerTestTrace,
) -> Result<
    (
        RelayPeerResponse,
        crate::runtime::relay_peer_authority::RelayPeerAuthority,
    ),
    DaemonError,
> {
    authorize()?;
    let target_ref = target
        .daemon_id
        .as_deref()
        .or(target.daemon_alias.as_deref())
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "send relay peer request",
            message: "peer target must include daemon id or alias".to_string(),
        })?;
    let relay_url = config
        .relay_url
        .clone()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "send relay peer request",
            message: "relay_url is not configured".to_string(),
        })?;
    let relay_token = config
        .relay_token
        .clone()
        .ok_or_else(|| DaemonError::LocalTransport {
            operation: "send relay peer request",
            message: "relay_token is not configured".to_string(),
        })?;
    // MP-08 / MP-10 / MP-11: temporary peer discovery must use a metadata
    // grant, while registration below retains the original kernel grant.
    let discovery_config =
        crate::runtime::cloud_api_client::relay_metadata_discovery_config_for(config, target_ref)
            .await?;
    #[cfg(test)]
    let kernel = {
        let peer_call_id = test_trace.peer_call_id();
        test_trace.record("metadata_discovery_started", None);
        match relay_discovery::get_live_kernel_for_temporary_peer_test_call(
            &discovery_config,
            target_ref,
            peer_call_id,
        )
        .await
        {
            Ok(kernel) => {
                test_trace.record("metadata_discovery_returned_ok", None);
                kernel
            }
            Err(error) => {
                test_trace.record("metadata_discovery_returned_error", None);
                return Err(error);
            }
        }
    };
    #[cfg(not(test))]
    let kernel = relay_discovery::get_live_kernel(&discovery_config, target_ref).await?;
    authorize()?;
    #[cfg(test)]
    test_trace.record("registered_peer_connect_started", None);
    let transport_timeout = Duration::from_millis(config.relay_request_timeout_ms);
    let connect_timeout = response_timeout
        .map(|deadline| deadline.min(transport_timeout))
        .unwrap_or(transport_timeout);
    let mut relay_frames = chariox_relay::frame_transport::FrameReceiver::default();
    let (mut socket, handshake) = timeout(
        connect_timeout,
        crate::transport::relay_socket_connect::connect(&relay_url),
    )
    .await
    .map_err(|_| DaemonError::LocalTransport {
        operation: "connect temporary relay peer socket",
        message: format!("timed out after {}ms", connect_timeout.as_millis()),
    })?
    .map_err(|error| DaemonError::LocalTransport {
        operation: "connect temporary relay peer socket",
        message: error.to_string(),
    })?;
    #[cfg(test)]
    test_trace.record(
        "registered_peer_socket_connected",
        relay_discovery::relay_discovery_test_local_addr(&socket),
    );
    let request_id = format!(
        "daemon-peer-tmp-{}-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms(),
        TEMPORARY_PEER_REQUEST_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let register = crate::transport::relay_socket_connect::daemon_register(
        &relay_url,
        &handshake,
        chariox_relay::protocol::DaemonRegistration {
            auth_token: relay_token,
            daemon_id: format!("{}:peer-tmp:{}", config.daemon_id, request_id),
            machine_id: config.host_machine_id.clone(),
            machine_alias: config.machine_name(),
            os_name: Some(config.os_name.clone()),
            os_machine_name: config.os_machine_name(),
            machine_name_chosen: config.machine_name_chosen(),
            kernel_started_at_ms: crate::session::unix_epoch_ms(),
            daemon_alias: None,
            kernel_alias: None,
            public_key: config.relay_public_key.clone(),
            capabilities: vec!["relay_peer_transport".to_string()],
            available_providers: Vec::new(),
            provider_accounts: Vec::new(),
            accepting_remote_leases: false,
            leased_agent_count: 0,
            local_session_count: 0,
            local_protocol: Some(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
        },
        &config.relay_private_key,
    )?;
    socket
        .send(Message::Text(
            serde_json::to_string(&register)
                .map_err(|error| DaemonError::LocalTransport {
                    operation: "serialize temporary relay register",
                    message: error.to_string(),
                })?
                .into(),
        ))
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "write temporary relay register",
            message: error.to_string(),
        })?;
    let response_timeout_ms = response_timeout
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(u64::MAX);
    let trace = RelayPeerRequestTrace::new(
        &request_id,
        &request,
        &target,
        "temporary",
        response_timeout_ms,
    );
    if let Err(error) = authorize() {
        let _ = socket.close(None).await;
        return Err(error);
    }
    request.rebase_decision_budget();
    // Temporary connections carry no cached peer protocol version, so strip newer optional
    // fields that older peers reject via `deny_unknown_fields`, keeping the plain `value` fallback.
    request.prepare_for_peer_protocol(None);
    let plaintext =
        crate::transport::relay_peer::seal_peer_plaintext(&request).map_err(|error| {
            DaemonError::LocalTransport {
                operation: "serialize relay peer request",
                message: error.to_string(),
            }
        })?;
    let encrypted_request = relay_crypto::encrypt_payload_for_peer(
        &config.relay_private_key,
        &kernel.public_key,
        &plaintext,
    )?;
    socket
        .send(Message::Text(
            serde_json::to_string(&RelayEnvelope::DaemonPeerRequest {
                request_id: request_id.clone(),
                target,
                encrypted_request,
            })
            .map_err(|error| {
                let message = error.to_string();
                trace.log_completed("serialize_failed", Some(&message), None);
                DaemonError::LocalTransport {
                    operation: "serialize temporary relay peer request",
                    message,
                }
            })?
            .into(),
        ))
        .await
        .map_err(|error| {
            let message = error.to_string();
            trace.log_completed("send_failed", Some(&message), None);
            DaemonError::LocalTransport {
                operation: "write temporary relay peer request",
                message,
            }
        })?;
    let read_response = async {
        loop {
            match chariox_relay::frame_transport::read_message(&mut socket, &mut relay_frames).await
            {
                Some(Ok(Message::Text(text))) => {
                    let envelope =
                        serde_json::from_str::<RelayEnvelope>(&text).map_err(|error| {
                            let message = error.to_string();
                            trace.log_completed("decode_failed", Some(&message), None);
                            // No peer is identified yet: a relay frame, not a peer's answer.
                            DaemonError::LocalTransport {
                                operation: "decode temporary relay envelope",
                                message,
                            }
                        })?;
                    if let RelayEnvelope::DaemonPeerResponse {
                        request_id: response_request_id,
                        from_daemon_id,
                        encrypted_response,
                        error,
                    } = envelope
                    {
                        if response_request_id != request_id {
                            continue;
                        }
                        if let Some(error) = error {
                            trace.log_completed(
                                "relay_error",
                                Some(&error.message),
                                Some(&from_daemon_id),
                            );
                            return Err(cleanup_peer_error(
                                "read temporary relay peer response",
                                error,
                                cleanup_request_resource(&request),
                                Some(&kernel.kernel_id),
                                &from_daemon_id,
                            ));
                        }
                        let encrypted_response = encrypted_response.ok_or_else(|| {
                            let message = "peer returned no response payload".to_string();
                            trace.log_completed(
                                "empty_response",
                                Some(&message),
                                Some(&from_daemon_id),
                            );
                            DaemonError::LocalTransport {
                                operation: "read temporary relay peer response",
                                message,
                            }
                        })?;
                        let decrypted = match relay_crypto::decrypt_payload_for_private_key(
                            &config.relay_private_key,
                            &encrypted_response,
                        ) {
                            Ok(decrypted) => decrypted,
                            Err(error) => {
                                let message = error.to_string();
                                trace.log_completed(
                                    "decrypt_failed",
                                    Some(&message),
                                    Some(&from_daemon_id),
                                );
                                return Err(error);
                            }
                        };
                        if from_daemon_id != kernel.kernel_id
                            || decrypted.sender_public_key != kernel.public_key
                        {
                            let message = "peer response identity mismatch".to_string();
                            trace.log_completed(
                                "identity_mismatch",
                                Some(&message),
                                Some(&from_daemon_id),
                            );
                            return Err(DaemonError::LocalTransport {
                                operation: "authenticate temporary relay peer response",
                                message,
                            });
                        }
                        let response = crate::transport::relay_peer::open_peer_plaintext::<
                            RelayPeerResponse,
                        >(&decrypted.plaintext);
                        return match response {
                            Ok(response) => {
                                trace.log_completed("success", None, Some(&from_daemon_id));
                                Ok((
                                    response,
                                    crate::runtime::relay_peer_authority::RelayPeerAuthority {
                                        kernel_id: kernel.kernel_id.clone(),
                                        public_key: decrypted.sender_public_key,
                                        sender_bound: true,
                                        owners_kernel: false,
                                    },
                                ))
                            }
                            Err(error) => {
                                let message = error.to_string();
                                trace.log_completed(
                                    "decode_failed",
                                    Some(&message),
                                    Some(&from_daemon_id),
                                );
                                Err(DaemonError::LocalTransport {
                                    operation: "decode temporary relay peer response",
                                    message,
                                })
                            }
                        };
                    }
                }
                Some(Ok(Message::Close(_))) | None => {
                    trace.log_completed(
                        "connection_closed",
                        Some("relay closed temporary peer connection"),
                        None,
                    );
                    return Err(DaemonError::LocalTransport {
                        operation: "read temporary relay peer response",
                        message: "relay closed temporary peer connection".to_string(),
                    });
                }
                Some(Ok(_)) => {}
                Some(Err(error)) => {
                    let message = error.to_string();
                    trace.log_completed("read_failed", Some(&message), None);
                    return Err(DaemonError::LocalTransport {
                        operation: "read temporary relay peer response",
                        message,
                    });
                }
            }
        }
    };
    let response = match response_timeout {
        Some(duration) => timeout(duration, read_response).await,
        None => Ok(read_response.await),
    };
    let result = response.unwrap_or_else(|_| {
        let message =
            format!("timed out waiting for relay peer response after {response_timeout_ms}ms");
        trace.log_completed("timeout", Some(&message), None);
        Err(DaemonError::LocalTransport {
            operation: "read temporary relay peer response",
            message,
        })
    });
    let _ = socket.close(None).await;
    let _ = timeout(Duration::from_millis(250), async {
        while let Some(message) = socket.next().await {
            match message {
                Ok(Message::Close(_)) | Err(_) => break,
                _ => {}
            }
        }
    })
    .await;
    result
}

fn cleanup_request_resource(request: &RelayPeerRequest) -> Option<(&'static str, &str)> {
    match request {
        RelayPeerRequest::DestroyLeasedAgent { leased_agent_id } => {
            Some(("leased_agent_not_found", leased_agent_id.as_str()))
        }
        RelayPeerRequest::DestroyExecutionLease { lease_id } => {
            Some(("execution_lease_not_found", lease_id.as_str()))
        }
        _ => None,
    }
}

// Outer errors are not encrypted. Trust only the authenticated relay route:
// RelayServer forwards a pending peer response solely from its registered target
// and writes from_daemon_id itself. Never infer absence from a transport error,
// a retryable error, another peer, an unresolved alias-only target, or another request kind.
fn cleanup_peer_error(
    operation: &'static str,
    error: chariox_relay::protocol::RelayError,
    missing: Option<(&'static str, &str)>,
    expected_kernel_id: Option<&str>,
    from_daemon_id: &str,
) -> DaemonError {
    if let (Some(worker), Some((code, resource_id))) = (expected_kernel_id, missing) {
        if !worker.is_empty() && worker == from_daemon_id && !error.retryable && error.code == code
        {
            return DaemonError::RelayPeerCleanupAbsent {
                worker_kernel_id: worker.to_string(),
                resource_id: resource_id.to_string(),
                code,
            };
        }
    }
    relay_transport_error(operation, error)
}

pub(super) async fn resolve_pending_peer_response(
    state: &Arc<RwLock<RelayClientState>>,
    request_id: String,
    response: RelayPeerResponseEnvelope,
) {
    let sender = state
        .write()
        .await
        .pending_peer_requests
        .remove(&request_id);
    if let Some(sender) = sender {
        let _ = sender.sender.send(response);
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
#[path = "peer_client_identity_tests.rs"]
mod identity_tests;

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod relay_rtt_tests {
    use super::*;
    use tokio::net::TcpListener;

    // MP-08/MP-11 (r36b): a managed slice worker's runtime token is not admitted
    // for relay metadata; its provisioner-bound HOME key must be used instead.
    #[tokio::test]
    async fn managed_slice_reaches_bound_home_without_metadata_socket() {
        let home_config = crate::config::DaemonConfig::for_tests();
        let mut worker_config = crate::config::DaemonConfig::for_tests();
        worker_config.relay_url = Some("ws://127.0.0.1:1".to_string());
        worker_config.relay_request_timeout_ms = 1;
        worker_config.managed_slice_relay_owner_public_key =
            Some(home_config.relay_public_key.clone());
        worker_config.room_environment_worker_binding =
            Some(crate::config::RoomEnvironmentWorkerBinding {
                home_kernel_id: "home-1".into(),
                home_public_key: home_config.relay_public_key.clone(),
                session_id: "room".into(),
                slice_id: "slice-1".into(),
                provisioned_slice_id: None,
            });
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let (outgoing_tx, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(4);
        state
            .write()
            .await
            .test_set_connected_sender(outgoing_tx, "ws://127.0.0.1:1");
        let responder_state = Arc::clone(&state);
        let worker_public_key = worker_config.relay_public_key.clone();
        let home_private_key = home_config.relay_private_key.clone();
        let responder = tokio::spawn(async move {
            let Some(RelayEnvelope::DaemonPeerRequest {
                request_id,
                encrypted_request,
                ..
            }) = priority_rx.recv().await
            else {
                panic!("expected a peer request to HOME");
            };
            relay_crypto::decrypt_payload_for_private_key(&home_private_key, &encrypted_request)
                .expect("HOME decrypts with its bound key");
            let response = RelayPeerResponse::Pong {
                value: "home".to_string(),
                daemon_id: "home-1".to_string(),
                relay_peer_protocol_version: None,
            };
            let encrypted_response = relay_crypto::encrypt_payload_for_peer(
                &home_private_key,
                &worker_public_key,
                &serde_json::to_vec(&response).unwrap(),
            )
            .unwrap();
            resolve_pending_peer_response(
                &responder_state,
                request_id,
                RelayPeerResponseEnvelope {
                    from_daemon_id: "home-1".to_string(),
                    encrypted_response: Some(encrypted_response),
                    error: None,
                },
            )
            .await;
        });
        let response = send_peer_request_via_connected_relay_with_timeout(
            &worker_config,
            &state,
            ClientTarget {
                daemon_id: Some("home-1".to_string()),
                daemon_alias: None,
            },
            RelayPeerRequest::Ping {
                value: "home".to_string(),
            },
            Duration::from_millis(500),
        )
        .await
        .expect("the bound HOME key must not need relay metadata");
        responder.await.unwrap();
        assert!(matches!(response, RelayPeerResponse::Pong { .. }));
    }

    #[tokio::test]
    async fn connected_peer_request_uses_cached_key_and_custom_timeout_without_metadata_socket() {
        let mut sender_config = crate::config::DaemonConfig::for_tests();
        sender_config.relay_url = Some("ws://127.0.0.1:1".to_string());
        sender_config.relay_request_timeout_ms = 1;
        let target_config = crate::config::DaemonConfig::for_tests();
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let (outgoing_tx, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(4);
        {
            let mut guard = state.write().await;
            guard.test_set_connected_sender(outgoing_tx, "ws://127.0.0.1:1");
            guard.remember_peer_public_key("worker-1", target_config.relay_public_key.clone());
        }

        let responder_state = Arc::clone(&state);
        let sender_public_key = sender_config.relay_public_key.clone();
        let target_private_key = target_config.relay_private_key.clone();
        let responder = tokio::spawn(async move {
            let envelope = priority_rx
                .recv()
                .await
                .expect("persistent request should use the relay outgoing queue");
            let RelayEnvelope::DaemonPeerRequest {
                request_id,
                encrypted_request,
                ..
            } = envelope
            else {
                panic!("expected a daemon peer request");
            };
            let decrypted = relay_crypto::decrypt_payload_for_private_key(
                &target_private_key,
                &encrypted_request,
            )
            .expect("target should decrypt cached-key request");
            assert!(matches!(
                serde_json::from_slice::<RelayPeerRequest>(&decrypted.plaintext)
                    .expect("request should decode"),
                RelayPeerRequest::Ping { .. }
            ));
            let response = RelayPeerResponse::Pong {
                value: "cached".to_string(),
                daemon_id: "worker-1".to_string(),
                relay_peer_protocol_version: None,
            };
            let encrypted_response = relay_crypto::encrypt_payload_for_peer(
                &target_private_key,
                &sender_public_key,
                &serde_json::to_vec(&response).expect("response should encode"),
            )
            .expect("response should encrypt");
            tokio::time::sleep(Duration::from_millis(25)).await;
            resolve_pending_peer_response(
                &responder_state,
                request_id,
                RelayPeerResponseEnvelope {
                    from_daemon_id: "worker-1".to_string(),
                    encrypted_response: Some(encrypted_response),
                    error: None,
                },
            )
            .await;
        });

        let response = send_peer_request_via_connected_relay_with_timeout(
            &sender_config,
            &state,
            ClientTarget {
                daemon_id: Some("worker-1".to_string()),
                daemon_alias: None,
            },
            RelayPeerRequest::Ping {
                value: "cached".to_string(),
            },
            Duration::from_millis(100),
        )
        .await
        .expect("cached peer request should not touch the unusable metadata URL");

        responder.await.expect("responder should join");
        assert_eq!(
            response,
            RelayPeerResponse::Pong {
                value: "cached".to_string(),
                daemon_id: "worker-1".to_string(),
                relay_peer_protocol_version: None,
            }
        );
    }

    #[tokio::test]
    async fn connected_peer_request_replaces_malformed_cached_key_before_sending() {
        let mut sender_config = crate::config::DaemonConfig::for_tests();
        let target_config = crate::config::DaemonConfig::for_tests();
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("metadata fixture should bind");
        sender_config.relay_url = Some(format!(
            "ws://{}",
            listener
                .local_addr()
                .expect("metadata fixture should have an address")
        ));
        sender_config.relay_token = Some("metadata-test-token".to_string());
        sender_config.relay_request_timeout_ms = 1_000;

        let metadata_public_key = target_config.relay_public_key.clone();
        let metadata = tokio::spawn(async move {
            let (stream, _) = listener
                .accept()
                .await
                .expect("metadata client should connect");
            let mut socket = crate::transport::relay_socket_connect::accept_as_relay(stream)
                .await
                .expect("metadata websocket should accept");
            let request = match socket.next().await {
                Some(Ok(Message::Text(text))) => serde_json::from_str::<RelayEnvelope>(&text)
                    .expect("metadata request should decode"),
                other => panic!("expected metadata request, received {other:?}"),
            };
            let RelayEnvelope::ClientMetadataRequest { request_id, .. } = request else {
                panic!("expected metadata request envelope");
            };
            socket
                .send(Message::Text(
                    serde_json::to_string(&RelayEnvelope::ClientMetadataResponse {
                        request_id,
                        machines: None,
                        kernels: None,
                        kernel: Some(chariox_relay::protocol::RelayKernelPresence {
                            kernel_id: "worker-1".to_string(),
                            machine_id: "machine-1".to_string(),
                            machine_alias: None,
                            relay_alias: None,
                            kernel_alias: None,
                            available_providers: Vec::new(),
                            provider_accounts: Vec::new(),
                            capabilities: Vec::new(),
                            accepting_remote_leases: true,
                            leased_agent_count: 0,
                            local_session_count: 0,
                            public_key: metadata_public_key,
                            local_protocol: Some(
                                chariox_relay::protocol::MINIMUM_KERNEL_REGISTRATION_PROTOCOL,
                            ),
                            kernel_started_at_ms: None,
                        }),
                        error: None,
                    })
                    .expect("metadata response should encode")
                    .into(),
                ))
                .await
                .expect("metadata response should send");
        });

        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let (outgoing_tx, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(4);
        {
            let mut guard = state.write().await;
            guard.test_set_connected_sender(
                outgoing_tx,
                sender_config
                    .relay_url
                    .as_deref()
                    .expect("relay URL should be configured"),
            );
            guard.remember_peer_public_key("worker-1", "malformed-key");
        }

        let responder_state = Arc::clone(&state);
        let sender_public_key = sender_config.relay_public_key.clone();
        let target_private_key = target_config.relay_private_key.clone();
        let responder = tokio::spawn(async move {
            let envelope = priority_rx
                .recv()
                .await
                .expect("peer request should use the relay outgoing queue");
            let RelayEnvelope::DaemonPeerRequest {
                request_id,
                encrypted_request,
                ..
            } = envelope
            else {
                panic!("expected a daemon peer request");
            };
            relay_crypto::decrypt_payload_for_private_key(&target_private_key, &encrypted_request)
                .expect("target should decrypt the request with the discovered key");
            let response = RelayPeerResponse::Pong {
                value: "recovered".to_string(),
                daemon_id: "worker-1".to_string(),
                relay_peer_protocol_version: None,
            };
            let encrypted_response = relay_crypto::encrypt_payload_for_peer(
                &target_private_key,
                &sender_public_key,
                &serde_json::to_vec(&response).expect("response should encode"),
            )
            .expect("response should encrypt");
            resolve_pending_peer_response(
                &responder_state,
                request_id,
                RelayPeerResponseEnvelope {
                    from_daemon_id: "worker-1".to_string(),
                    encrypted_response: Some(encrypted_response),
                    error: None,
                },
            )
            .await;
        });

        let response = send_peer_request_via_connected_relay_with_timeout(
            &sender_config,
            &state,
            ClientTarget {
                daemon_id: Some("worker-1".to_string()),
                daemon_alias: None,
            },
            RelayPeerRequest::Ping {
                value: "recovered".to_string(),
            },
            Duration::from_millis(500),
        )
        .await
        .expect("malformed cached key should be replaced from relay discovery");

        metadata.await.expect("metadata fixture should join");
        responder.await.expect("responder should join");
        assert_eq!(
            response,
            RelayPeerResponse::Pong {
                value: "recovered".to_string(),
                daemon_id: "worker-1".to_string(),
                relay_peer_protocol_version: None,
            }
        );
    }

    #[tokio::test]
    async fn connected_peer_request_keeps_cached_key_on_peer_refusal_and_forgets_on_stale_key_or_transport_error(
    ) {
        let mut sender_config = crate::config::DaemonConfig::for_tests();
        sender_config.relay_url = Some("ws://127.0.0.1:1".to_string());
        sender_config.relay_request_timeout_ms = 500;
        let target_config = crate::config::DaemonConfig::for_tests();
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let (outgoing_tx, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(8);
        {
            let mut guard = state.write().await;
            guard.test_set_connected_sender(outgoing_tx, "ws://127.0.0.1:1");
            guard.remember_peer_public_key("worker-1", target_config.relay_public_key.clone());
        }

        let target = || ClientTarget {
            daemon_id: Some("worker-1".to_string()),
            daemon_alias: None,
        };

        // 1. Non-retryable peer refusals after decryption keep the unpinned cached key (without
        //    pinning it), so an immediate follow-up succeeds without touching discovery.
        for (code, message) in [
            (
                "no_active_prompt",
                "session `worker-session` has no active prompt",
            ),
            (
                "relay_request_failed",
                "session `worker-session` has no active prompt",
            ),
        ] {
            let waiter = enqueue_peer_request_via_connected_relay_with_timeout(
                &sender_config,
                &state,
                target(),
                RelayPeerRequest::CancelLeasedPrompt {
                    leased_agent_id: "leased-1".to_string(),
                    home_prompt_id: "prompt-1".to_string(),
                    worker_provider_run_id: "run-1".to_string(),
                },
                Duration::from_millis(500),
            )
            .await
            .expect("cached key should enqueue without metadata lookup");
            let RelayEnvelope::DaemonPeerRequest { request_id, .. } = priority_rx
                .recv()
                .await
                .expect("request should reach relay queue")
            else {
                panic!("expected daemon peer request");
            };
            resolve_pending_peer_response(
                &state,
                request_id,
                RelayPeerResponseEnvelope {
                    from_daemon_id: "worker-1".to_string(),
                    encrypted_response: None,
                    error: Some(chariox_relay::protocol::RelayError {
                        code: code.to_string(),
                        message: message.to_string(),
                        retryable: false,
                    }),
                },
            )
            .await;
            assert!(waiter.wait().await.is_err());
            assert_eq!(
                state.read().await.peer_public_key("worker-1").as_deref(),
                Some(target_config.relay_public_key.as_str()),
                "peer refusal `{code}` must keep the unpinned cached key"
            );
            assert!(
                state
                    .read()
                    .await
                    .pinned_peer_public_key("worker-1")
                    .is_none(),
                "an unencrypted peer refusal must never pin an unpinned key"
            );
        }

        // 2. Cleanup absence (RelayPeerCleanupAbsent) also keeps the unpinned cached key.
        let waiter = enqueue_peer_request_via_connected_relay_with_timeout(
            &sender_config,
            &state,
            target(),
            RelayPeerRequest::DestroyLeasedAgent {
                leased_agent_id: "leased-gone".to_string(),
            },
            Duration::from_millis(500),
        )
        .await
        .expect("cached key should enqueue destroy request");
        let RelayEnvelope::DaemonPeerRequest { request_id, .. } = priority_rx
            .recv()
            .await
            .expect("destroy request should reach relay queue")
        else {
            panic!("expected daemon peer request");
        };
        resolve_pending_peer_response(
            &state,
            request_id,
            RelayPeerResponseEnvelope {
                from_daemon_id: "worker-1".to_string(),
                encrypted_response: None,
                error: Some(chariox_relay::protocol::RelayError {
                    code: "leased_agent_not_found".to_string(),
                    message: "leased agent `leased-gone` was not found".to_string(),
                    retryable: false,
                }),
            },
        )
        .await;
        assert!(matches!(
            waiter.wait().await,
            Err(DaemonError::RelayPeerCleanupAbsent { .. })
        ));
        assert_eq!(
            state.read().await.peer_public_key("worker-1").as_deref(),
            Some(target_config.relay_public_key.as_str()),
            "cleanup absence must keep the unpinned cached key"
        );

        // 3. Stale-key decrypt failure (`invalid_request`), auth/relay refusals, and retryable
        //    transport errors must still forget the unpinned cached key.
        for (code, retryable) in [
            ("invalid_request", false),
            ("unauthorized", false),
            ("target_not_allowed", false),
            ("peer_unavailable", true),
            ("target_not_connected", true),
        ] {
            state
                .write()
                .await
                .remember_peer_public_key("worker-1", target_config.relay_public_key.clone());
            let waiter = enqueue_peer_request_via_connected_relay_with_timeout(
                &sender_config,
                &state,
                target(),
                RelayPeerRequest::Ping {
                    value: code.to_string(),
                },
                Duration::from_millis(500),
            )
            .await
            .expect("cached key should enqueue request");
            let RelayEnvelope::DaemonPeerRequest { request_id, .. } = priority_rx
                .recv()
                .await
                .expect("request should reach relay queue")
            else {
                panic!("expected daemon peer request");
            };
            resolve_pending_peer_response(
                &state,
                request_id,
                RelayPeerResponseEnvelope {
                    from_daemon_id: "worker-1".to_string(),
                    encrypted_response: None,
                    error: Some(chariox_relay::protocol::RelayError {
                        code: code.to_string(),
                        message: format!("simulated {code}"),
                        retryable,
                    }),
                },
            )
            .await;
            assert!(waiter.wait().await.is_err());
            assert!(
                state.read().await.peer_public_key("worker-1").is_none(),
                "error `{code}` (retryable={retryable}) must evict the unpinned cached key"
            );
        }
    }

    #[test]
    fn relay_peer_request_trace_fields_include_rtt_and_target() {
        let trace = RelayPeerRequestTrace::new(
            "request-1",
            &RelayPeerRequest::Ping {
                value: "private payload".into(),
            },
            &ClientTarget {
                daemon_id: Some("daemon-1".to_string()),
                daemon_alias: Some("worker".to_string()),
            },
            "persistent",
            250,
        );

        let fields = trace.fields("success", None, Some("daemon-1"));

        assert_eq!(fields["request_id"], serde_json::json!("request-1"));
        assert_eq!(fields["target_daemon_id"], serde_json::json!("daemon-1"));
        assert_eq!(fields["target_daemon_alias"], serde_json::json!("worker"));
        assert_eq!(fields["from_daemon_id"], serde_json::json!("daemon-1"));
        assert_eq!(fields["transport"], serde_json::json!("persistent"));
        assert_eq!(fields["status"], serde_json::json!("success"));
        assert_eq!(fields["timeout_ms"], serde_json::json!(250));
        assert!(fields["relay_rtt_ms"].as_u64().is_some());
        assert!(fields["error"].is_null());
    }

    #[test]
    fn relay_peer_request_trace_fields_include_errors() {
        let trace = RelayPeerRequestTrace::new(
            "request-2",
            &RelayPeerRequest::Ping {
                value: "private payload".into(),
            },
            &ClientTarget {
                daemon_id: None,
                daemon_alias: Some("worker".to_string()),
            },
            "temporary",
            500,
        );

        let fields = trace.fields("timeout", Some("timed out"), None);

        assert_eq!(fields["status"], serde_json::json!("timeout"));
        assert_eq!(fields["request_kind"], serde_json::json!("ping"));
        assert_eq!(
            fields["waiting_for"],
            serde_json::json!("authenticated relay peer response")
        );
        assert_eq!(fields["target_daemon_id"], serde_json::Value::Null);
        assert_eq!(fields["target_daemon_alias"], serde_json::json!("worker"));
        assert_eq!(fields["transport"], serde_json::json!("temporary"));
        assert_eq!(fields["error"], serde_json::json!("timed out"));
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
#[path = "peer_metadata_auth_tests.rs"]
mod metadata_auth_tests;

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod unreadable_reply_tests {
    use crate::error::DaemonError;

    #[test]
    fn only_an_identified_peers_payload_is_an_unreadable_answer() {
        let error = |operation| DaemonError::LocalTransport {
            operation,
            message: "missing field `data_base64`".into(),
        };
        assert!(super::peer_reply_unreadable(&error(
            "decode relay peer response"
        )));
        assert!(super::peer_reply_unreadable(&error(
            "decode temporary relay peer response"
        )));
        assert!(!super::peer_reply_unreadable(&error(
            "decode temporary relay envelope"
        )));
    }
}
