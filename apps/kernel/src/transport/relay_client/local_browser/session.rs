// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! An admitted direct session: relay client frames in, relay client frames out.

use tokio::task::JoinSet;

use futures_util::{Sink, Stream};

use super::leases::LocalBrowserLeaseState;
use super::*;
use crate::runtime::start_gate::{self, StartGate};
use crate::runtime_transport::CONNECTION_INBOUND_REQUEST_LIMIT;

const SESSION_QUEUE_LIMIT: usize = 1024;
const PING_INTERVAL: Duration = Duration::from_secs(10);
const IDLE_TIMEOUT: Duration = Duration::from_secs(35);

pub(super) async fn run<S, E>(
    socket: S,
    mut active: super::leases::ActiveLease,
    datagram_is_local: Option<Arc<std::sync::atomic::AtomicBool>>,
) where
    S: Stream<Item = Result<Message, E>> + Sink<Message> + Unpin,
{
    let direct = Arc::clone(&active.direct);
    let grant = &active.grant;
    let local_ui = grant.local_ui;
    let _local_ui_admission =
        local_ui.then(|| direct.router.admit_local_ui_terminal(&grant.thumbprint));
    let lease = &mut active.expiry;
    let mut identity = lease.borrow().identity.clone();
    let presence = direct
        .presence
        .get()
        .filter(|_| grant.client == LocalDirectClient::Browser)
        .map(|publisher| publisher.connected());
    let (outgoing_tx, mut priority_rx, mut event_rx) =
        RelayOutgoingSender::channel(SESSION_QUEUE_LIMIT);
    let subscription_tasks: RelaySubscriptionTasks = Arc::new(Mutex::new(BTreeMap::new()));
    let mut requests = JoinSet::new();
    let input_order = super::super::browser_input_order::BrowserInputOrder::default();
    let (mut writer, mut reader) = socket.split();
    let mut shutdown = direct.shutdown.clone();
    let mut authority = direct.authority.subscribe();
    let expiry = sleep(if local_ui {
        Duration::from_millis(86_400_000)
    } else {
        lease_remaining(lease)
    });
    tokio::pin!(expiry);
    // The upgrade just proved the connection live: the first keepalive is one interval out.
    let mut ping =
        tokio::time::interval_at(tokio::time::Instant::now() + PING_INTERVAL, PING_INTERVAL);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last_read = Instant::now();
    let is_local_screen = datagram_is_local
        .as_ref()
        .is_none_or(|local| local.load(std::sync::atomic::Ordering::Relaxed));
    if is_local_screen {
        direct
            .router
            .runtime_state()
            .device_services()
            .record_device_screen_thumbprint(&grant.thumbprint);
    }
    crate::logging::info_with_fields(
        "daemon.local_browser",
        "local browser session admitted",
        serde_json::json!({"subject": identity.subject}),
    );
    let gate_session = direct.next_gate_session();
    let close_reason = loop {
        tokio::select! {
            _ = shutdown.changed() => break "daemon shutting down",
            _ = &mut expiry, if !local_ui => {
                if lease.borrow().expires_at_ms > crate::session::unix_epoch_ms() {
                    expiry.as_mut().reset(tokio::time::Instant::now() + lease_remaining(lease));
                    continue;
                }
                break if identity.expires_at_ms <= crate::session::unix_epoch_ms() { "relay token expired" } else { "local browser lease expired" };
            },
            changed = lease.changed(), if !local_ui => {
                if changed.is_err() { break "local browser lease retired"; }
                let renewed = lease.borrow().clone();
                identity = renewed.identity;
                let remaining_ms = renewed.expires_at_ms.saturating_sub(crate::session::unix_epoch_ms());
                expiry.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(remaining_ms));
            },
            changed = authority.changed(), if !local_ui => {
                if changed.is_err() || authority.borrow().as_ref() != Some(&grant.authority) {
                    break "local browser authority revoked";
                }
            }
            _ = ping.tick() => {
                if last_read.elapsed() >= IDLE_TIMEOUT {
                    break "local browser connection idle timeout";
                }
                if guarded_io(local_ui, lease, &mut authority, &mut shutdown, writer.send(Message::Ping(Vec::new().into()))).await.is_none_or(|result| result.is_err()) {
                    break "local browser connection closed";
                }
            }
            Some(envelope) = priority_rx.recv() => {
                if !guarded_io(local_ui, lease, &mut authority, &mut shutdown, write_client_frame(&mut writer, envelope)).await.unwrap_or(false) {
                    break "local browser connection closed";
                }
            }
            Some(envelope) = event_rx.recv() => {
                if !guarded_io(local_ui, lease, &mut authority, &mut shutdown, write_client_frame(&mut writer, envelope)).await.unwrap_or(false) {
                    break "local browser connection closed";
                }
            }
            Some(_) = requests.join_next(), if !requests.is_empty() => {}
            incoming = reader.next() => {
                last_read = Instant::now();
                let payload = match incoming {
                    Some(Ok(Message::Text(payload))) => payload,
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    _ => break "local browser connection closed",
                };
                if !local_ui {
                    let still_admitted = direct.authority.borrow().as_ref() == Some(&grant.authority)
                        && lease.borrow().expires_at_ms > crate::session::unix_epoch_ms();
                    if !still_admitted {
                        break "local browser authority revoked";
                    }
                }
                identity = lease.borrow().identity.clone();
                let envelope = match serde_json::from_str::<RelayEnvelope>(&payload) {
                    Ok(envelope) => envelope,
                    Err(_) => {
                        let Some(reply) = direct.renew_direct(grant, &payload) else {
                            break "local browser authority revoked";
                        };
                        if guarded_io(local_ui, lease, &mut authority, &mut shutdown, writer.send(reply)).await.is_none_or(|result| result.is_err()) {
                            break "local browser connection closed";
                        }
                        continue;
                    }
                };
                match guarded_io(local_ui, lease, &mut authority, &mut shutdown, handle_client_frame(
                    &direct,
                    FrameCaller {
                        identity: &identity,
                        same_computer: datagram_is_local.as_ref().is_none_or(|local| local.load(std::sync::atomic::Ordering::Relaxed)),
                        local_ui,
                    },
                    &outgoing_tx,
                    &subscription_tasks,
                    &input_order,
                    &mut requests,
                    (gate_session, &grant.authority),
                    envelope,
                )).await
                {
                    Some(Ok(())) => {},
                    Some(Err(reason)) => break reason,
                    None => break "local browser authority revoked",
                }
            }
        }
    };
    drop(active);
    drop(presence);
    // This session lost its authority: a mutation of its own still waiting in a command lane never begins. A begun one
    // settles below. A pairing change already cancelled every session's waiting mutations when it was published.
    if close_reason == "local browser authority revoked" {
        direct.cancel_session_start_gates(gate_session);
    }
    // Accepted commands own their dispatch and cache settlement independently
    // of this socket. A relay retry must observe the original result.
    requests.detach_all();
    abort_subscription_tasks(&direct.router, &subscription_tasks).await;
    let mut close = serde_json::json!({"kind": "close", "reason": close_reason});
    // A hot reload is back within about a second: the browser retries soon.
    if *shutdown.borrow() && crate::hot_reload::handing_over() {
        close["kernel_reload"] = true.into();
    }
    let close = close.to_string();
    let _ = timeout(
        Duration::from_secs(1),
        writer.send(Message::Text(close.into())),
    )
    .await;
    let _ = timeout(Duration::from_secs(1), writer.close()).await;
    crate::logging::info_with_fields(
        "daemon.local_browser",
        "local browser session closed",
        serde_json::json!({"subject": identity.subject, "reason": close_reason}),
    );
}

async fn guarded_io<F: std::future::Future>(
    local_ui: bool,
    lease: &watch::Receiver<LocalBrowserLeaseState>,
    authority: &mut watch::Receiver<Option<LocalBrowserAuthority>>,
    shutdown: &mut watch::Receiver<bool>,
    io: F,
) -> Option<F::Output> {
    if local_ui {
        tokio::pin!(io);
        tokio::select! {
            biased;
            _ = shutdown.changed() => return None,
            result = &mut io => return Some(result),
        }
    }
    let mut live_lease = lease.clone();
    tokio::pin!(io);
    loop {
        let remaining = Duration::from_millis(
            live_lease
                .borrow_and_update()
                .expires_at_ms
                .saturating_sub(crate::session::unix_epoch_ms()),
        );
        if remaining.is_zero() {
            return None;
        }
        tokio::select! {
            biased;
            _ = shutdown.changed() => return None,
            _ = authority.changed() => return None,
            changed = live_lease.changed() => {
                if changed.is_err() { return None; }
            }
            _ = sleep(remaining) => {},
            result = &mut io => return Some(result),
        }
    }
}

fn lease_remaining(lease: &watch::Receiver<LocalBrowserLeaseState>) -> Duration {
    Duration::from_millis(
        lease
            .borrow()
            .expires_at_ms
            .saturating_sub(crate::session::unix_epoch_ms()),
    )
}

struct FrameCaller<'a> {
    identity: &'a RelayCallerIdentity,
    same_computer: bool,
    local_ui: bool,
}

#[allow(clippy::too_many_arguments)]
async fn handle_client_frame(
    direct: &Arc<LocalBrowserDirect>,
    caller: FrameCaller<'_>,
    outgoing_tx: &RelayOutgoingSender,
    subscription_tasks: &RelaySubscriptionTasks,
    input_order: &super::super::browser_input_order::BrowserInputOrder,
    requests: &mut JoinSet<()>,
    (gate_session, admitted): (u64, &LocalBrowserAuthority),
    envelope: RelayEnvelope,
) -> Result<(), &'static str> {
    let FrameCaller {
        identity,
        same_computer,
        local_ui,
    } = caller;
    match envelope {
        RelayEnvelope::ClientRequest {
            request_id,
            target,
            encrypted_request,
        } => {
            if let Some(error) = invalid_request(direct, &request_id, &target, requests.len()) {
                return respond(outgoing_tx, request_id, error);
            }
            let direct = Arc::clone(direct);
            let subscription_tasks = Arc::clone(subscription_tasks);
            let sender = encrypted_request.sender_public_key.clone();
            // Reserve in socket order, with the same authenticated preparation as WSS.
            let prepared =
                prepare_daemon_request(&direct.router, Some(identity.clone()), encrypted_request);
            let (turn, read) = match prepared.as_ref().ok().and_then(|p| p.order_key()) {
                Some((key, read)) => {
                    let Some(turn) = input_order.reserve(key) else {
                        return respond(
                            outgoing_tx,
                            request_id,
                            relay_error("request_busy", "MP-08: input queue full", false),
                        );
                    };
                    (Some(turn), read)
                }
                None => (None, false),
            };
            let outgoing_tx = outgoing_tx.clone();
            #[cfg(test)]
            direct.await_frame_for_test().await;
            let gate = StartGate::default();
            if !local_ui {
                direct.register_start_gate(gate_session, admitted, gate.clone());
            }
            requests.spawn(start_gate::scope(
                (!local_ui).then(|| gate.clone()),
                async move {
                if gate.is_cancelled() {
                    return;
                }
                let turn = match turn {
                    Some(turn) => turn.enter(read).await,
                    None => None,
                };
                let mut outcome = super::super::serve_holding(turn, Box::pin(async {
                    match prepared {
                        Ok(prepared) => handle_prepared_daemon_request(
                            &direct.router,
                            &direct.command_sequence,
                            prepared,
                            &direct.command_result_cache,
                            &subscription_tasks,
                            None,
                            same_computer,
                        ).await,
                        Err(outcome) => *outcome,
                    }
                })).await;
                if let Some((display_id, event_id, encrypted_event)) = outcome.display_event {
                    if let Some(subscription_id) = super::super::browser_display::browser_display_delivery_id(
                        &subscription_tasks, &display_id, &sender,
                    ).await {
                        if outgoing_tx.send_display_event(RelayEnvelope::DaemonEvent {
                            subscription_id, event_id, encrypted_event,
                        }).await.is_err() { return; }
                    } else {
                        outcome.encrypted_response = None;
                        outcome.error = Some(relay_error("display_subscription_required", "MD-DISPLAY: register a fresh display subscription with the same sender identity", false));
                    }
                }
                let _ = send_outgoing_envelope(
                    &outgoing_tx,
                    RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: outcome.encrypted_response,
                        error: outcome.error,
                    },
                );
            }));
            Ok(())
        }
        RelayEnvelope::ClientSubscribe {
            request_id,
            subscription_id,
            target,
            session_id,
            attachment_id,
            client_public_key,
            subscription_scope,
            resume_from_event_id,
            heartbeat_interval_ms,
        } => {
            if let Some(error) = invalid_request(direct, &request_id, &target, 0)
                .or_else(|| empty_identifier("subscription_id", &subscription_id))
                .or_else(|| empty_identifier("session_id", &session_id))
                .or_else(|| empty_identifier("attachment_id", &attachment_id))
                .or_else(|| empty_identifier("client_public_key", &client_public_key))
            {
                return respond(outgoing_tx, request_id, error);
            }
            if same_computer
                && subscription_scope.as_deref()
                    != Some(
                        crate::transport::kernel_resource_feed::KERNEL_RESOURCES_SUBSCRIPTION_SCOPE,
                    )
                && direct.router.runtime_state().device_services().is_locked()
            {
                return respond(
                    outgoing_tx,
                    request_id,
                    relay_error(
                        "device_locked",
                        direct
                            .router
                            .runtime_state()
                            .device_services()
                            .locked_message(),
                        false,
                    ),
                );
            }
            super::super::subscriptions::handle_relay_subscribe_with_locality(
                &direct.router,
                outgoing_tx,
                subscription_tasks,
                &direct.event_runtime,
                request_id,
                subscription_id,
                session_id,
                attachment_id,
                Some(identity.clone()),
                client_public_key,
                subscription_scope,
                resume_from_event_id,
                heartbeat_interval_ms,
                same_computer,
            )
            .await
            .map_err(|_| "local browser outgoing queue overloaded")
        }
        RelayEnvelope::ClientUnsubscribe {
            request_id,
            subscription_id,
            client_public_key,
        } => handle_relay_unsubscribe(
            &direct.router,
            outgoing_tx,
            subscription_tasks,
            request_id,
            subscription_id,
            client_public_key,
        )
        .await
        .map_err(|_| "local browser outgoing queue overloaded"),
        _ => Err("local browser sent a frame that is not a client request"),
    }
}

fn invalid_request(
    direct: &LocalBrowserDirect,
    request_id: &str,
    target: &ClientTarget,
    in_flight: usize,
) -> Option<RelayError> {
    if let Some(error) = empty_identifier("request_id", request_id) {
        return Some(error);
    }
    let config = direct.router.relay_config_snapshot();
    let addressed_here = target.daemon_id.as_deref() == Some(config.daemon_id.as_str());
    if !addressed_here {
        return Some(relay_error(
            "target_mismatch",
            "local browser connection is bound to another kernel",
            false,
        ));
    }
    (in_flight >= CONNECTION_INBOUND_REQUEST_LIMIT).then(|| {
        relay_error(
            "target_backpressure",
            "This machine is busy. Try again.",
            true,
        )
    })
}

fn empty_identifier(field: &str, value: &str) -> Option<RelayError> {
    value.trim().is_empty().then(|| {
        relay_error(
            "invalid_runtime_identifier",
            &format!("{field} must not be empty"),
            false,
        )
    })
}

fn respond(
    outgoing_tx: &RelayOutgoingSender,
    request_id: String,
    error: RelayError,
) -> Result<(), &'static str> {
    send_outgoing_envelope(
        outgoing_tx,
        RelayEnvelope::ClientResponse {
            request_id,
            encrypted_response: None,
            error: Some(error),
        },
    )
    .map_err(|_| "local browser outgoing queue overloaded")
}

/// The shared subscription/response code speaks daemon-side envelopes; the
/// browser expects the client-side ones the relay would have produced.
async fn write_client_frame<S>(writer: &mut S, envelope: RelayEnvelope) -> bool
where
    S: futures_util::Sink<Message> + Unpin,
{
    let envelope = match envelope {
        RelayEnvelope::DaemonResponse {
            relay_request_id,
            encrypted_response,
            error,
        } => RelayEnvelope::ClientResponse {
            request_id: relay_request_id,
            encrypted_response,
            error,
        },
        RelayEnvelope::DaemonEvent {
            subscription_id,
            event_id,
            encrypted_event,
        } => RelayEnvelope::ClientEvent {
            subscription_id,
            event_id,
            encrypted_event,
        },
        envelope @ (RelayEnvelope::ClientResponse { .. } | RelayEnvelope::Close { .. }) => envelope,
        _ => return true,
    };
    match serde_json::to_string(&envelope) {
        Ok(text) => writer.send(Message::Text(text.into())).await.is_ok(),
        Err(_) => false,
    }
}

#[cfg(feature = "test-group-surface")]
#[cfg(test)]
mod tests {
    use super::*;

    async fn changing_deadline(shorten: bool) {
        let browser = super::super::tests::Browser::new();
        let state = LocalBrowserLeaseState {
            expires_at_ms: crate::session::unix_epoch_ms() + if shorten { 500 } else { 100 },
            identity: browser.identity(),
        };
        let (lease_tx, lease) = watch::channel(state.clone());
        let (_authority_tx, mut authority) = watch::channel(None);
        let (_shutdown_tx, mut shutdown) = watch::channel(false);
        let (done, io) = tokio::sync::oneshot::channel::<()>();
        let update = tokio::spawn(async move {
            sleep(Duration::from_millis(20)).await;
            let mut renewed = state;
            renewed.expires_at_ms =
                crate::session::unix_epoch_ms() + if shorten { 50 } else { 500 };
            lease_tx.send_replace(renewed);
            sleep(Duration::from_millis(150)).await;
            let _ = done.send(());
            sleep(Duration::from_millis(50)).await;
        });
        let result = guarded_io(false, &lease, &mut authority, &mut shutdown, io).await;
        if shorten {
            assert!(
                result.is_none(),
                "I/O completed after the shortened live deadline"
            );
        } else {
            assert!(
                result.is_some_and(|result| result.is_ok()),
                "renewal did not extend the pending I/O guard"
            );
        }
        update.await.unwrap();
    }

    #[tokio::test]
    async fn mp11_pending_io_observes_a_changed_lease() {
        eprintln!("case mp11_pending_io_observes_extended_lease");
        changing_deadline(false).await;
        eprintln!("case mp11_pending_io_observes_shortened_lease");
        changing_deadline(true).await;
    }

    #[test]
    fn row_2579_local_browser_backpressure_uses_plain_wording() {
        super::super::tests::large_stack(async {
            let kernel = super::super::tests::Kernel::new();
            let target = ClientTarget {
                daemon_id: Some(kernel.direct.router.relay_config_snapshot().daemon_id),
                daemon_alias: None,
            };
            assert!(invalid_request(
                &kernel.direct,
                "req-below-limit",
                &target,
                CONNECTION_INBOUND_REQUEST_LIMIT - 1,
            )
            .is_none());
            let error = invalid_request(
                &kernel.direct,
                "req-at-limit",
                &target,
                CONNECTION_INBOUND_REQUEST_LIMIT,
            )
            .expect("saturated local browser connection should refuse with backpressure");
            assert_eq!(error.code, "target_backpressure");
            assert!(error.retryable);
            assert_eq!(error.message, "This machine is busy. Try again.");
        });
    }
}
