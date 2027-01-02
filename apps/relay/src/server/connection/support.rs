// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tokio::sync::RwLock;
use tokio_tungstenite::tungstenite::Message;

use crate::auth::{
    RelayAction, RelayAuthError, RelayAuthRequest, RelayAuthVerifier, RelaySubjectKind,
    VerifiedRelayIdentity,
};
use crate::meter::{ConnectionMeter, Direction, CONTROL_SCOPE};
use crate::outgoing::SendRefused;
use crate::protocol::{
    canonical_peer_daemon_id, ClientTarget, DaemonRegistration, EncryptedRelayPayload,
    RelayCallerIdentity, RelayConnectionRole, RelayEnvelope, RelayError, REPLY_BACKPRESSURE_CODE,
    TARGET_BACKPRESSURE_CODE, TARGET_NOT_CONNECTED_CODE,
};
use crate::registry::{
    ActiveEventRoute, DaemonKey, PendingClientRequest, PendingDaemonPeerRequest,
    PendingRequestKind, RelayRegistry, RelayRouteIndex, RelaySender,
};

mod cleanup;

pub(super) use cleanup::{announce_released_daemon, release_daemon, remove_peer};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConnectionAction {
    Continue,
    Break,
}

impl ConnectionAction {
    pub(super) fn should_break(self) -> bool {
        matches!(self, Self::Break)
    }
}

pub(super) async fn handle_client_packet_route_envelope(
    envelope: RelayEnvelope,
    registry: &Arc<RwLock<RelayRegistry>>,
    routes: &Arc<crate::registry::RelayRouteIndex>,
    auth_verifier: &RelayAuthVerifier,
    peer_addr: SocketAddr,
    outgoing_tx: &RelaySender,
    relay_request_counter: &AtomicU64,
) -> Result<ConnectionAction, std::io::Error> {
    handle_client_packet_route_envelope_with_target_pin(
        envelope,
        registry,
        routes,
        auth_verifier,
        ClientPacketPeer {
            peer_addr,
            expected_daemon_public_key: None,
        },
        outgoing_tx,
        relay_request_counter,
    )
    .await
}

pub(super) struct ClientPacketPeer<'a> {
    pub peer_addr: SocketAddr,
    pub expected_daemon_public_key: Option<&'a str>,
}

/// Whether the kernel said that it knows visitors; see [`crate::auth::VISITOR_CAPABILITY`].
pub(super) fn takes_visitors(registry: &RelayRegistry, daemon_key: &DaemonKey) -> bool {
    registry
        .daemons
        .get(daemon_key)
        .is_some_and(|registration| {
            registration
                .capabilities
                .iter()
                .any(|capability| capability == crate::auth::VISITOR_CAPABILITY)
        })
}

/// A visitor's page asks and is answered: it never listens to a kernel, and its requests stop when
/// the kernel behind the address is replaced by one that does not know visitors.
async fn visitor_refusal(
    envelope: &RelayEnvelope,
    registry: &Arc<RwLock<RelayRegistry>>,
    peer_addr: SocketAddr,
) -> Option<&'static str> {
    let registry = registry.read().await;
    let peer = registry.peers.get(&peer_addr)?;
    if peer.identity.as_ref()?.subject_kind != RelaySubjectKind::Visitor {
        return None;
    }
    if !matches!(envelope, RelayEnvelope::ClientRequest { .. }) {
        return Some("a visitor may only send requests");
    }
    let known = peer
        .client_daemon_key
        .as_ref()
        .is_none_or(|key| !registry.daemons.contains_key(key) || takes_visitors(&registry, key));
    (!known).then_some(crate::protocol::VISITORS_NOT_SUPPORTED_REASON)
}

/// MP-11: initial535 may bind only the previously admitted home key. Keep
/// that check in the same transaction that selects the subscription sender.
pub(super) async fn handle_client_packet_route_envelope_with_target_pin(
    envelope: RelayEnvelope,
    registry: &Arc<RwLock<RelayRegistry>>,
    routes: &Arc<crate::registry::RelayRouteIndex>,
    auth_verifier: &RelayAuthVerifier,
    peer: ClientPacketPeer<'_>,
    outgoing_tx: &RelaySender,
    relay_request_counter: &AtomicU64,
) -> Result<ConnectionAction, std::io::Error> {
    let ClientPacketPeer {
        peer_addr,
        expected_daemon_public_key,
    } = peer;
    if let Some(reason) = visitor_refusal(&envelope, registry, peer_addr).await {
        send_close(outgoing_tx, reason.to_string());
        return Ok(ConnectionAction::Break);
    }
    match envelope {
        RelayEnvelope::ClientRequest {
            request_id,
            target,
            encrypted_request,
        } => {
            let Some((realm_id, connected_daemon_key)) =
                connected_client_binding(registry, peer_addr).await
            else {
                send_close(
                    outgoing_tx,
                    "client must connect before sending requests".to_string(),
                );
                return Ok(ConnectionAction::Break);
            };
            if !peer_allows_action(registry, peer_addr, RelayAction::PacketRoute).await {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(relay_error(
                            "action_not_allowed",
                            "client token does not allow packet routing",
                            false,
                        )),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            if let Some(error) = invalid_runtime_identifier("request_id", &request_id) {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(error),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            let Some(daemon_key) =
                resolve_registered_target_daemon_key(registry, &realm_id, &target).await
            else {
                log_target_not_connected("client_request", registry, peer_addr, &realm_id, &target)
                    .await;
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(relay_error(
                            TARGET_NOT_CONNECTED_CODE,
                            "target daemon is not connected to relay",
                            true,
                        )),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            };
            if daemon_key != connected_daemon_key {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(relay_error(
                            "target_mismatch",
                            "client connection is bound to another relay target",
                            false,
                        )),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            let relay_request_id = format!(
                "relay-request-{}",
                relay_request_counter.fetch_add(1, Ordering::Relaxed) + 1
            );
            routes.insert_pending_client(
                relay_request_id.clone(),
                PendingClientRequest {
                    client_addr: peer_addr,
                    client_request_id: request_id.clone(),
                    daemon_key: daemon_key.clone(),
                    kind: PendingRequestKind::Request,
                },
            );
            let daemon_sender =
                match route_admitted_daemon_sender(registry, auth_verifier, &daemon_key).await {
                    Ok(sender) => sender,
                    Err(failure) => {
                        routes.remove_pending_client(&relay_request_id);
                        log_daemon_route_admission_failure(
                            "client_request",
                            registry,
                            peer_addr,
                            &daemon_key,
                            &relay_request_id,
                            failure,
                        )
                        .await;
                        send_envelope(
                            outgoing_tx,
                            &RelayEnvelope::ClientResponse {
                                request_id,
                                encrypted_response: None,
                                error: Some(relay_error(
                                    TARGET_NOT_CONNECTED_CODE,
                                    "target daemon is not connected to relay",
                                    true,
                                )),
                            },
                        )?;
                        return Ok(ConnectionAction::Continue);
                    }
                };
            if send_envelope(
                &daemon_sender,
                &RelayEnvelope::DaemonRequest {
                    relay_request_id: relay_request_id.clone(),
                    caller_identity: peer_identity(registry, peer_addr).await,
                    encrypted_request,
                },
            )
            .is_err()
            {
                reject_client_pending_on_target_backpressure(
                    registry,
                    outgoing_tx,
                    &relay_request_id,
                    request_id,
                )
                .await?;
            }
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
            let Some((realm_id, connected_daemon_key)) =
                connected_client_binding(registry, peer_addr).await
            else {
                send_close(
                    outgoing_tx,
                    "client must connect before subscribing".to_string(),
                );
                return Ok(ConnectionAction::Break);
            };
            if !peer_allows_action(registry, peer_addr, RelayAction::PacketRoute).await {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(relay_error(
                            "action_not_allowed",
                            "client token does not allow packet routing",
                            false,
                        )),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            if let Some(error) = invalid_runtime_identifier("request_id", &request_id) {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(error),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            if let Some(error) = invalid_runtime_identifier("subscription_id", &subscription_id) {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(error),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            if let Some(error) = invalid_runtime_identifier("session_id", &session_id) {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(error),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            if let Some(error) = invalid_runtime_identifier("attachment_id", &attachment_id) {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(error),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            if let Some(error) = invalid_runtime_identifier("client_public_key", &client_public_key)
            {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(error),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            relay_log(
                "info",
                "client_subscribe_received",
                json!({
                    "peer_addr": peer_addr.to_string(),
                    "realm_id": realm_id,
                    "request_id": request_id,
                    "subscription_id": subscription_id,
                    "target": target_log_value(&target),
                    "session_id": session_id,
                    "attachment_id": attachment_id,
                    "subscription_scope": subscription_scope,
                    "resume_from_event_id": resume_from_event_id,
                }),
            );
            let Some(daemon_key) =
                resolve_target_daemon_key(registry, auth_verifier, &realm_id, &target).await
            else {
                log_target_not_connected(
                    "client_subscribe",
                    registry,
                    peer_addr,
                    &realm_id,
                    &target,
                )
                .await;
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(relay_error(
                            TARGET_NOT_CONNECTED_CODE,
                            "target daemon is not connected to relay",
                            true,
                        )),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            };
            if daemon_key != connected_daemon_key {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(relay_error(
                            "target_mismatch",
                            "client connection is bound to another relay target",
                            false,
                        )),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            relay_log(
                "info",
                "client_subscribe_target_resolved",
                json!({
                    "peer_addr": peer_addr.to_string(),
                    "realm_id": realm_id,
                    "request_id": request_id,
                    "subscription_id": subscription_id,
                    "target": target_log_value(&target),
                    "daemon_key": daemon_key_log_value(&daemon_key),
                    "session_id": session_id,
                    "attachment_id": attachment_id,
                    "subscription_scope": subscription_scope,
                }),
            );
            let relay_request_id = format!(
                "relay-request-{}",
                relay_request_counter.fetch_add(1, Ordering::Relaxed) + 1
            );
            let (subscription_conflict, daemon_sender) = {
                let guard = registry.write().await;
                if expected_daemon_public_key.is_some_and(|expected| {
                    guard
                        .daemons
                        .get(&daemon_key)
                        .is_none_or(|registration| registration.public_key != expected)
                }) {
                    send_close(
                        outgoing_tx,
                        "initial display resume target key changed".into(),
                    );
                    return Ok(ConnectionAction::Break);
                }
                if subscription_owned_by_other_client(&guard, routes, &subscription_id, peer_addr) {
                    (true, None)
                } else if !daemon_route_is_admitted(&guard, auth_verifier, &daemon_key) {
                    (false, None)
                } else {
                    routes.insert_pending_client(
                        relay_request_id.clone(),
                        PendingClientRequest {
                            client_addr: peer_addr,
                            client_request_id: request_id.clone(),
                            daemon_key: daemon_key.clone(),
                            kind: PendingRequestKind::Subscribe {
                                scope: subscription_scope
                                    .as_deref()
                                    .unwrap_or(crate::meter::SESSION_SCOPE)
                                    .into(),
                                subscription_id: subscription_id.clone(),
                                client_public_key: client_public_key.clone(),
                            },
                        },
                    );
                    (false, routes.daemon_sender(&daemon_key))
                }
            };
            if subscription_conflict {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(relay_error(
                            "subscription_conflict",
                            "relay subscription id is already active for another client",
                            true,
                        )),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            let Some(daemon_sender) = daemon_sender else {
                routes.remove_pending_client(&relay_request_id);
                log_daemon_sender_missing(
                    "client_subscribe",
                    registry,
                    peer_addr,
                    &daemon_key,
                    &relay_request_id,
                )
                .await;
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(relay_error(
                            TARGET_NOT_CONNECTED_CODE,
                            "target daemon is not connected to relay",
                            true,
                        )),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            };
            relay_log(
                "info",
                "daemon_subscribe_forwarded",
                json!({
                    "relay_request_id": relay_request_id,
                    "client_request_id": request_id,
                    "subscription_id": subscription_id,
                    "daemon_key": daemon_key_log_value(&daemon_key),
                    "session_id": session_id,
                    "attachment_id": attachment_id,
                    "subscription_scope": subscription_scope,
                    "resume_from_event_id": resume_from_event_id,
                }),
            );
            if send_envelope(
                &daemon_sender,
                &RelayEnvelope::DaemonSubscribe {
                    relay_request_id: relay_request_id.clone(),
                    relay_subscription_id: subscription_id.clone(),
                    caller_identity: peer_identity(registry, peer_addr).await,
                    session_id,
                    attachment_id,
                    client_public_key,
                    subscription_scope,
                    resume_from_event_id,
                    heartbeat_interval_ms,
                },
            )
            .is_err()
            {
                reject_client_pending_on_target_backpressure(
                    registry,
                    outgoing_tx,
                    &relay_request_id,
                    request_id,
                )
                .await?;
            }
        }
        RelayEnvelope::ClientUnsubscribe {
            request_id,
            subscription_id,
            client_public_key,
        } => {
            if connected_client_binding(registry, peer_addr)
                .await
                .is_none()
            {
                send_close(
                    outgoing_tx,
                    "client must connect before unsubscribing".to_string(),
                );
                return Ok(ConnectionAction::Break);
            }
            if !peer_allows_action(registry, peer_addr, RelayAction::PacketRoute).await {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(relay_error(
                            "action_not_allowed",
                            "client token does not allow packet routing",
                            false,
                        )),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            if let Some(error) = invalid_runtime_identifier("request_id", &request_id) {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(error),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            if let Some(error) = invalid_runtime_identifier("subscription_id", &subscription_id) {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(error),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            if let Some(error) = invalid_runtime_identifier("client_public_key", &client_public_key)
            {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(error),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            }
            let relay_request_id = format!(
                "relay-request-{}",
                relay_request_counter.fetch_add(1, Ordering::Relaxed) + 1
            );
            let active = {
                let guard = registry.read().await;
                guard.subscriptions.get(&subscription_id).cloned()
            };
            let Some(active) = active.filter(|active| active.client_addr == peer_addr) else {
                send_envelope(
                    outgoing_tx,
                    &RelayEnvelope::ClientResponse {
                        request_id,
                        encrypted_response: None,
                        error: Some(relay_error(
                            "subscription_not_found",
                            "relay subscription is not active",
                            false,
                        )),
                    },
                )?;
                return Ok(ConnectionAction::Continue);
            };
            let daemon_key = active.daemon_key.clone();
            routes.insert_pending_client(
                relay_request_id.clone(),
                PendingClientRequest {
                    client_addr: peer_addr,
                    client_request_id: request_id.clone(),
                    daemon_key: daemon_key.clone(),
                    kind: PendingRequestKind::Unsubscribe {
                        subscription_id: subscription_id.clone(),
                    },
                },
            );
            let daemon_sender =
                match route_admitted_daemon_sender(registry, auth_verifier, &daemon_key).await {
                    Ok(sender) => sender,
                    Err(failure) => {
                        routes.remove_pending_client(&relay_request_id);
                        log_daemon_route_admission_failure(
                            "client_unsubscribe",
                            registry,
                            peer_addr,
                            &daemon_key,
                            &relay_request_id,
                            failure,
                        )
                        .await;
                        send_envelope(
                            outgoing_tx,
                            &RelayEnvelope::ClientResponse {
                                request_id,
                                encrypted_response: None,
                                error: Some(relay_error(
                                    TARGET_NOT_CONNECTED_CODE,
                                    "target daemon is not connected to relay",
                                    true,
                                )),
                            },
                        )?;
                        return Ok(ConnectionAction::Continue);
                    }
                };
            if send_envelope(
                &daemon_sender,
                &RelayEnvelope::DaemonUnsubscribe {
                    relay_request_id: relay_request_id.clone(),
                    relay_subscription_id: subscription_id,
                    caller_identity: peer_identity(registry, peer_addr).await,
                    client_public_key,
                },
            )
            .is_err()
            {
                reject_client_pending_on_target_backpressure(
                    registry,
                    outgoing_tx,
                    &relay_request_id,
                    request_id,
                )
                .await?;
            }
        }
        _ => unreachable!("non client packet route envelope"),
    }
    Ok(ConnectionAction::Continue)
}

// MP-11: retain the typed peer admission/routing boundary without regrouping authority.
#[allow(clippy::too_many_arguments)]
pub(super) async fn route_daemon_peer_request(
    registry: &Arc<RwLock<RelayRegistry>>,
    routes: &Arc<RelayRouteIndex>,
    peer_addr: SocketAddr,
    outgoing_tx: &RelaySender,
    relay_request_counter: &AtomicU64,
    requester_daemon_key: &DaemonKey,
    target_daemon_key: DaemonKey,
    request_id: String,
    encrypted_request: EncryptedRelayPayload,
) -> Result<(), std::io::Error> {
    let relay_request_id = format!(
        "relay-peer-request-{}",
        relay_request_counter.fetch_add(1, Ordering::Relaxed) + 1
    );
    routes.insert_pending_daemon(
        relay_request_id.clone(),
        PendingDaemonPeerRequest {
            requester_daemon_key: requester_daemon_key.clone(),
            requester_request_id: request_id.clone(),
            target_daemon_key: target_daemon_key.clone(),
        },
    );
    let Some(daemon_sender) = routes.daemon_sender(&target_daemon_key) else {
        routes.remove_pending_daemon(&relay_request_id);
        log_daemon_sender_missing(
            "daemon_peer_request",
            registry,
            peer_addr,
            &target_daemon_key,
            &relay_request_id,
        )
        .await;
        send_envelope(
            outgoing_tx,
            &RelayEnvelope::DaemonPeerResponse {
                request_id,
                from_daemon_id: target_daemon_key.daemon_id,
                encrypted_response: None,
                error: Some(relay_error(
                    TARGET_NOT_CONNECTED_CODE,
                    "target daemon is not connected to relay",
                    true,
                )),
            },
        )?;
        return Ok(());
    };
    if send_envelope(
        &daemon_sender,
        &RelayEnvelope::DaemonIncomingPeerRequest {
            relay_request_id: relay_request_id.clone(),
            from_daemon_id: requester_daemon_key.daemon_id.clone(),
            caller_identity: peer_request_identity(registry, peer_addr).await,
            encrypted_request,
        },
    )
    .is_err()
    {
        reject_peer_pending_on_target_backpressure(
            registry,
            outgoing_tx,
            &relay_request_id,
            request_id,
            target_daemon_key.daemon_id,
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn route_daemon_peer_event(
    registry: &Arc<RwLock<RelayRegistry>>,
    routes: &Arc<RelayRouteIndex>,
    peer_addr: SocketAddr,
    requester_daemon_key: &DaemonKey,
    target_daemon_key: &DaemonKey,
    encrypted_event: EncryptedRelayPayload,
) -> bool {
    let Some(daemon_sender) = routes.daemon_sender(target_daemon_key) else {
        return false;
    };
    if send_envelope(
        &daemon_sender,
        &RelayEnvelope::DaemonIncomingPeerEvent {
            from_daemon_id: requester_daemon_key.daemon_id.clone(),
            caller_identity: peer_identity(registry, peer_addr).await,
            encrypted_event,
        },
    )
    .is_ok()
    {
        return true;
    }
    log_daemon_sender_backpressure("daemon_peer_event", peer_addr, target_daemon_key);
    false
}

// MP-11: use exactly the existing caller-bound route and slow-viewer cleanup.
// Decode only the bounded transport header; never inspect encrypted content.
pub(super) async fn route_daemon_binary_event(
    registry: &Arc<RwLock<RelayRegistry>>,
    routes: &Arc<RelayRouteIndex>,
    daemon: &DaemonKey,
    counter: &AtomicU64,
    meter: &ConnectionMeter,
    bytes: &[u8],
) -> Result<bool, std::io::Error> {
    let (mut header, ciphertext) = crate::binary_event::decode(bytes)?;
    if header.kind != "daemon_event" {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "invalid binary event direction",
        ));
    }
    let route = routes.subscription(&header.subscription_id);
    meter.record(
        Direction::In,
        route.as_ref().map_or(CONTROL_SCOPE, |route| &*route.scope),
        bytes.len(),
    );
    let Some(route) = route.filter(|route| &route.daemon_key == daemon) else {
        return Ok(false);
    };
    header.kind = "client_event".into();
    let frame = crate::binary_event::encode(&header, ciphertext)?;
    if route
        .client_sender
        .try_send(Message::Binary(frame.into()))
        .is_ok()
    {
        return Ok(true);
    }
    close_slow_subscription(registry, routes, &header.subscription_id, daemon, counter).await;
    Ok(false)
}

pub(super) async fn route_daemon_event(
    registry: &Arc<RwLock<RelayRegistry>>,
    routes: &Arc<RelayRouteIndex>,
    current_daemon_key: &DaemonKey,
    relay_request_counter: &AtomicU64,
    subscription_id: String,
    event_id: u64,
    encrypted_event: EncryptedRelayPayload,
) -> bool {
    let client_sender = routes
        .subscription(&subscription_id)
        .filter(|route: &ActiveEventRoute| route.daemon_key == *current_daemon_key)
        .map(|route| route.client_sender);
    let Some(client_sender) = client_sender else {
        return false;
    };
    if send_envelope(
        &client_sender,
        &RelayEnvelope::ClientEvent {
            subscription_id: subscription_id.clone(),
            event_id,
            encrypted_event,
        },
    )
    .is_ok()
    {
        return true;
    }
    close_slow_subscription(
        registry,
        routes,
        &subscription_id,
        current_daemon_key,
        relay_request_counter,
    )
    .await;
    false
}

pub(super) async fn resolve_target_daemon_key(
    registry: &Arc<RwLock<RelayRegistry>>,
    auth_verifier: &RelayAuthVerifier,
    realm_id: &str,
    target: &ClientTarget,
) -> Option<DaemonKey> {
    let guard = registry.read().await;
    if let Some(daemon_id) = target.daemon_id.as_ref() {
        let key = DaemonKey::new(realm_id.to_string(), daemon_id.clone());
        return guard
            .live_daemon_sender(&key)
            .filter(|_| daemon_route_is_admitted(&guard, auth_verifier, &key))
            .map(|_| key);
    }
    let alias = target.daemon_alias.as_ref()?;
    let mut matches = guard
        .daemons
        .iter()
        .filter(|(key, registration)| {
            key.realm_id == realm_id
                && registration.daemon_alias.as_ref() == Some(alias)
                && crate::registry::daemon_registration_is_kernel_target(registration)
                && guard.live_daemon_sender(key).is_some()
                && daemon_route_is_admitted(&guard, auth_verifier, key)
        })
        .map(|(key, _)| key.clone());
    let daemon_key = matches.next()?;
    if matches.next().is_some() {
        None
    } else {
        Some(daemon_key)
    }
}

// Request-only target resolution. This deliberately does not authenticate the
// registration; the caller must immediately use `route_admitted_daemon_sender`
// for the full signature, expiry, and revocation check before forwarding.
async fn resolve_registered_target_daemon_key(
    registry: &Arc<RwLock<RelayRegistry>>,
    realm_id: &str,
    target: &ClientTarget,
) -> Option<DaemonKey> {
    let guard = registry.read().await;
    if let Some(daemon_id) = target.daemon_id.as_ref() {
        let key = DaemonKey::new(realm_id.to_string(), daemon_id.clone());
        return guard.daemons.contains_key(&key).then_some(key);
    }
    let alias = target.daemon_alias.as_ref()?;
    let mut matches = guard
        .daemons
        .iter()
        .filter(|(key, registration)| {
            key.realm_id == realm_id
                && registration.daemon_alias.as_ref() == Some(alias)
                && crate::registry::daemon_registration_is_kernel_target(registration)
        })
        .map(|(key, _)| key.clone());
    let daemon_key = matches.next()?;
    if matches.next().is_some() {
        None
    } else {
        Some(daemon_key)
    }
}

// Revocation updates, token expiry, and connection cleanup run independently.
// Recheck the registration token anywhere this predicate gates a fresh route.
fn daemon_route_is_admitted(
    registry: &RelayRegistry,
    auth_verifier: &RelayAuthVerifier,
    daemon_key: &DaemonKey,
) -> bool {
    let Some(registration) = registry.daemons.get(daemon_key) else {
        return false;
    };
    let Some(peer) = registry
        .daemon_peers
        .get(daemon_key)
        .and_then(|peer_addr| registry.peers.get(peer_addr))
    else {
        return false;
    };
    let Some(action) = peer.allowed_actions.first().copied() else {
        return false;
    };
    auth_verifier
        .verify(RelayAuthRequest {
            token: &registration.auth_token,
            action,
            target: None,
        })
        .is_ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DaemonRouteAdmissionFailure {
    SenderMissing,
    TokenRevoked,
    TokenExpired,
    TokenRejected,
}

impl DaemonRouteAdmissionFailure {
    pub(super) fn reason(self) -> &'static str {
        match self {
            Self::SenderMissing => "sender_missing",
            Self::TokenRevoked => "token_revoked",
            Self::TokenExpired => "token_expired",
            Self::TokenRejected => "token_rejected",
        }
    }
}

pub(super) async fn route_admitted_daemon_sender(
    registry: &Arc<RwLock<RelayRegistry>>,
    auth_verifier: &RelayAuthVerifier,
    daemon_key: &DaemonKey,
) -> Result<RelaySender, DaemonRouteAdmissionFailure> {
    let guard = registry.read().await;
    route_admitted_daemon_sender_locked(&guard, auth_verifier, daemon_key)
}

// Revocation updates, token expiry, and per-connection cleanup advance on
// separate tasks. Perform one sender lookup under the registry lock, then
// recheck the daemon's full signed registration token before admitting the
// route. The sender is never used when signature, expiry, or revocation fails.
fn route_admitted_daemon_sender_locked(
    registry: &RelayRegistry,
    auth_verifier: &RelayAuthVerifier,
    daemon_key: &DaemonKey,
) -> Result<RelaySender, DaemonRouteAdmissionFailure> {
    let sender = registry
        .live_daemon_sender(daemon_key)
        .ok_or(DaemonRouteAdmissionFailure::SenderMissing)?;
    let registration = registry
        .daemons
        .get(daemon_key)
        .ok_or(DaemonRouteAdmissionFailure::SenderMissing)?;
    let Some(peer) = registry
        .daemon_peers
        .get(daemon_key)
        .and_then(|peer_addr| registry.peers.get(peer_addr))
    else {
        return Err(DaemonRouteAdmissionFailure::SenderMissing);
    };
    let Some(action) = peer.allowed_actions.first().copied() else {
        return Err(DaemonRouteAdmissionFailure::TokenRejected);
    };
    auth_verifier
        .verify(RelayAuthRequest {
            token: &registration.auth_token,
            action,
            target: None,
        })
        .map_err(|error| match error {
            RelayAuthError::TokenRevoked => DaemonRouteAdmissionFailure::TokenRevoked,
            RelayAuthError::TokenExpired => DaemonRouteAdmissionFailure::TokenExpired,
            _ => DaemonRouteAdmissionFailure::TokenRejected,
        })?;
    Ok(sender)
}

async fn log_daemon_route_admission_failure(
    operation: &str,
    registry: &Arc<RwLock<RelayRegistry>>,
    peer_addr: SocketAddr,
    daemon_key: &DaemonKey,
    relay_request_id: &str,
    failure: DaemonRouteAdmissionFailure,
) {
    let guard = registry.read().await;
    relay_log(
        "warn",
        "relay_daemon_route_admission_failed",
        json!({
            "operation": operation,
            "peer_addr": peer_addr.to_string(),
            "daemon_key": daemon_key_log_value(daemon_key),
            "relay_request_id": relay_request_id,
            "reason": failure.reason(),
            "daemon_registered": guard.daemons.contains_key(daemon_key),
            "peer_count": guard.peer_count(),
            "daemon_count": guard.daemon_count(),
            "pending_request_count": guard.pending_request_count(),
            "subscription_count": guard.subscription_count(),
        }),
    );
}

pub(super) async fn log_target_not_connected(
    operation: &str,
    registry: &Arc<RwLock<RelayRegistry>>,
    peer_addr: SocketAddr,
    realm_id: &str,
    target: &ClientTarget,
) {
    let guard = registry.read().await;
    relay_log(
        "warn",
        "relay_target_not_connected",
        json!({
            "operation": operation,
            "peer_addr": peer_addr.to_string(),
            "realm_id": realm_id,
            "target": target_log_value(target),
            "peer_count": guard.peer_count(),
            "daemon_count": guard.daemon_count(),
            "pending_request_count": guard.pending_request_count(),
            "subscription_count": guard.subscription_count(),
        }),
    );
}

pub(super) async fn log_daemon_sender_missing(
    operation: &str,
    registry: &Arc<RwLock<RelayRegistry>>,
    peer_addr: SocketAddr,
    daemon_key: &DaemonKey,
    relay_request_id: &str,
) {
    let guard = registry.read().await;
    relay_log(
        "warn",
        "relay_daemon_sender_missing",
        json!({
            "operation": operation,
            "peer_addr": peer_addr.to_string(),
            "daemon_key": daemon_key_log_value(daemon_key),
            "relay_request_id": relay_request_id,
            "daemon_registered": guard.daemons.contains_key(daemon_key),
            "peer_count": guard.peer_count(),
            "daemon_count": guard.daemon_count(),
            "pending_request_count": guard.pending_request_count(),
            "subscription_count": guard.subscription_count(),
        }),
    );
}

pub(super) fn log_daemon_sender_backpressure(
    operation: &str,
    peer_addr: SocketAddr,
    daemon_key: &DaemonKey,
) {
    relay_log(
        "warn",
        "relay_daemon_sender_backpressure",
        json!({
            "operation": operation,
            "peer_addr": peer_addr.to_string(),
            "daemon_key": daemon_key_log_value(daemon_key),
        }),
    );
}

pub(super) async fn connected_client_binding(
    registry: &Arc<RwLock<RelayRegistry>>,
    peer_addr: SocketAddr,
) -> Option<(String, DaemonKey)> {
    registry
        .read()
        .await
        .peers
        .get(&peer_addr)
        .filter(|peer| peer.role == RelayConnectionRole::Client)
        .and_then(|peer| peer.realm_id.clone().zip(peer.client_daemon_key.clone()))
}

pub(super) async fn close_slow_subscription(
    registry: &Arc<RwLock<RelayRegistry>>,
    routes: &Arc<crate::registry::RelayRouteIndex>,
    subscription_id: &str,
    daemon_key: &DaemonKey,
    relay_request_counter: &AtomicU64,
) {
    let removed = {
        let mut guard = registry.write().await;
        let active = guard
            .subscriptions
            .get(subscription_id)
            .cloned()
            .filter(|active| active.daemon_key == *daemon_key);
        if let Some(active) = active {
            guard.subscriptions.remove(subscription_id);
            routes.remove_subscription(subscription_id);
            Some((
                routes.client_sender(&active.client_addr),
                active.client_public_key,
            ))
        } else {
            None
        }
    };
    if let Some((client_sender, client_public_key)) = removed {
        if let Some(daemon_sender) = routes.daemon_sender(daemon_key) {
            let _ = send_daemon_subscription_cleanup(
                &daemon_sender,
                relay_request_counter,
                subscription_id.to_string(),
                client_public_key,
            );
        }
        if let Some(sender) = client_sender {
            send_close(&sender, "relay event consumer is too slow".to_string());
            let _ = sender.try_send(Message::Close(None));
        }
        registry.write().await.record_slow_subscription_close();
    }
}

fn subscription_owned_by_other_client(
    registry: &RelayRegistry,
    routes: &crate::registry::RelayRouteIndex,
    subscription_id: &str,
    peer_addr: SocketAddr,
) -> bool {
    registry
        .subscriptions
        .get(subscription_id)
        .is_some_and(|active| active.client_addr != peer_addr)
        || routes.pending_clients().iter().any(|pending| {
            pending.client_addr != peer_addr
                && matches!(
                    &pending.kind,
                    PendingRequestKind::Subscribe {
                        subscription_id: pending_subscription_id,
                        ..
                    } if pending_subscription_id == subscription_id
                )
        })
}

pub(super) async fn peer_identity(
    registry: &Arc<RwLock<RelayRegistry>>,
    peer_addr: SocketAddr,
) -> Option<RelayCallerIdentity> {
    registry
        .read()
        .await
        .peers
        .get(&peer_addr)
        .and_then(|peer| peer.identity.clone())
}

async fn peer_request_identity(
    registry: &Arc<RwLock<RelayRegistry>>,
    peer_addr: SocketAddr,
) -> Option<RelayCallerIdentity> {
    let guard = registry.read().await;
    let peer = guard.peers.get(&peer_addr)?;
    let mut identity = peer.identity.clone()?;
    let registration = peer.daemon_registration.as_ref()?;
    // Slice workers must retain their kernel subject for the owner-bound
    // activation and refresh protocol. Their Machine is the shared parent
    // machine, not the worker identity. Ordinary home kernels still project
    // to Machine for execution leases.
    if identity.subject_kind == RelaySubjectKind::Kernel
        && !identity.subject.starts_with("slice:")
        && identity.token_id.is_some()
        && identity.public_key_thumbprint.is_some()
        && registration_daemon_is_exact_kernel_or_temporary_peer(
            &registration.daemon_id,
            &identity.subject,
        )
        && !registration.machine_id.trim().is_empty()
    {
        identity.subject = registration.machine_id.clone();
        identity.subject_kind = RelaySubjectKind::Machine;
    }
    Some(identity)
}

fn registration_daemon_is_exact_kernel_or_temporary_peer(
    registered_daemon_id: &str,
    kernel_subject: &str,
) -> bool {
    canonical_peer_daemon_id(registered_daemon_id) == Some(kernel_subject)
}

pub(super) async fn peer_allows_action(
    registry: &Arc<RwLock<RelayRegistry>>,
    peer_addr: SocketAddr,
    action: RelayAction,
) -> bool {
    let guard = registry.read().await;
    let Some(peer) = guard.peers.get(&peer_addr) else {
        return false;
    };
    let scoped_token = peer
        .identity
        .as_ref()
        .and_then(|identity| identity.token_id.as_ref())
        .is_some();
    !scoped_token || peer.allowed_actions.contains(&action)
}

pub(super) async fn peer_allows_target(
    registry: &Arc<RwLock<RelayRegistry>>,
    peer_addr: SocketAddr,
    target: &ClientTarget,
    resolved: &DaemonKey,
) -> bool {
    let guard = registry.read().await;
    let Some(peer) = guard.peers.get(&peer_addr) else {
        return false;
    };
    let scoped_token = peer
        .identity
        .as_ref()
        .and_then(|identity| identity.token_id.as_ref())
        .is_some();
    if !scoped_token {
        return true;
    }
    let Some(allowed) = peer.allowed_targets.as_ref() else {
        return true;
    };
    allowed.iter().any(|candidate| {
        candidate == &resolved.daemon_id
            || target
                .daemon_id
                .as_ref()
                .is_some_and(|daemon_id| candidate == daemon_id)
            || target
                .daemon_alias
                .as_ref()
                .is_some_and(|daemon_alias| candidate == daemon_alias)
    })
}

pub(super) async fn reject_client_pending_on_target_backpressure(
    registry: &Arc<RwLock<RelayRegistry>>,
    client_sender: &RelaySender,
    relay_request_id: &str,
    client_request_id: String,
) -> Result<(), std::io::Error> {
    {
        let mut guard = registry.write().await;
        guard.route_index().remove_pending_client(relay_request_id);
        guard.record_target_queue_full();
    }
    send_envelope(
        client_sender,
        &RelayEnvelope::ClientResponse {
            request_id: client_request_id,
            encrypted_response: None,
            error: Some(target_backpressure_error()),
        },
    )
}

pub(super) async fn reject_peer_pending_on_target_backpressure(
    registry: &Arc<RwLock<RelayRegistry>>,
    requester_sender: &RelaySender,
    relay_request_id: &str,
    requester_request_id: String,
    target_daemon_id: String,
) -> Result<(), std::io::Error> {
    {
        let mut guard = registry.write().await;
        guard.route_index().remove_pending_daemon(relay_request_id);
        guard.record_target_queue_full();
    }
    send_envelope(
        requester_sender,
        &RelayEnvelope::DaemonPeerResponse {
            request_id: requester_request_id,
            from_daemon_id: target_daemon_id,
            encrypted_response: None,
            error: Some(target_backpressure_error()),
        },
    )
}

#[cfg(test)]
pub(super) fn resolve_daemon_sender_locked(
    registry: &RelayRegistry,
    daemon_key: &DaemonKey,
) -> Option<RelaySender> {
    let registration = registry.daemons.get(daemon_key)?;
    let peer_addr = registry.daemon_peers.get(daemon_key)?;
    let peer = registry.peers.get(peer_addr)?;
    if peer.role == RelayConnectionRole::Daemon
        && peer.realm_id.as_deref() == Some(daemon_key.realm_id.as_str())
        && peer
            .daemon_registration
            .as_ref()
            .map(|candidate| candidate.daemon_id.as_str())
            == Some(registration.daemon_id.as_str())
    {
        Some(peer.sender.clone())
    } else {
        None
    }
}

pub(super) fn verify_relay_token(
    verifier: &RelayAuthVerifier,
    token: &str,
    action: RelayAction,
    target: Option<&str>,
) -> Result<VerifiedRelayIdentity, std::io::Error> {
    verifier
        .verify(RelayAuthRequest {
            token,
            action,
            target,
        })
        .map_err(|error| match error {
            RelayAuthError::TokenExpired => std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                super::token_refusal::TokenRefusal::expired(action, token, current_unix_ms()),
            ),
            other => relay_auth_error(other),
        })
}

pub(super) fn relay_auth_error(error: RelayAuthError) -> std::io::Error {
    let kind = match error {
        RelayAuthError::InvalidToken
        | RelayAuthError::ActionNotAllowed
        | RelayAuthError::TargetNotAllowed
        | RelayAuthError::TokenExpired
        | RelayAuthError::TokenRevoked
        | RelayAuthError::ScopedTokensUnavailable => std::io::ErrorKind::PermissionDenied,
    };
    std::io::Error::new(kind, error.to_string())
}

pub(super) fn send_envelope(
    sender: &RelaySender,
    envelope: &RelayEnvelope,
) -> Result<(), std::io::Error> {
    let payload = serde_json::to_string(envelope)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    sender
        .try_send(Message::Text(payload.into()))
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::BrokenPipe, error.to_string()))
}

/// Sends a registered kernel an envelope its protocol reads. A kind newer than the kernel is left
/// out: the kernel could not parse it (row 973).
pub(super) fn send_kernel_envelope(
    sender: &RelaySender,
    kernel_protocol: Option<u32>,
    envelope: &RelayEnvelope,
) -> Result<(), std::io::Error> {
    if kernel_protocol.is_none_or(|protocol| protocol < envelope.first_kernel_protocol()) {
        return Ok(());
    }
    send_envelope(sender, envelope)
}

/// What became of a message handed to another connection's queue.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Delivery {
    Sent,
    /// The receiver's queue refused the message. It receives a retryable peer reply or is
    /// told to reconnect; the sender's own connection is not affected.
    ReceiverBacklogged,
    ReceiverGone,
}

#[derive(Default)]
struct SerializedSize(usize);

impl std::io::Write for SerializedSize {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Hands `envelope` to `receiver` on behalf of a different connection (its sender). A
/// receiver's backlog or departure is reported here and never ends the sender's connection.
pub(super) fn deliver(receiver: &RelaySender, envelope: &RelayEnvelope) -> Delivery {
    let peer_reply = match envelope {
        RelayEnvelope::DaemonPeerResponse {
            request_id,
            from_daemon_id,
            encrypted_response: Some(response),
            ..
        } => Some(EncryptedPeerReply {
            request_id,
            from_daemon_id,
            ciphertext_len: response.ciphertext.len(),
        }),
        _ => None,
    };
    deliver_serialized(receiver, envelope, peer_reply)
}

pub(super) struct EncryptedPeerReply<'a> {
    pub(super) request_id: &'a str,
    pub(super) from_daemon_id: &'a str,
    pub(super) ciphertext_len: usize,
}

pub(super) fn deliver_serialized(
    receiver: &RelaySender,
    envelope: &impl serde::Serialize,
    peer_reply: Option<EncryptedPeerReply<'_>>,
) -> Delivery {
    let to_message = || {
        let payload =
            serde_json::to_string(envelope).expect("a relay envelope is always valid JSON");
        Message::Text(payload.into())
    };
    let queued = if let Some(reply) = peer_reply
        .as_ref()
        .filter(|reply| reply.ciphertext_len > crate::frame_transport::CHUNK_BYTES)
    {
        receiver
            .check_peer_reply_size(reply.ciphertext_len)
            .and_then(|()| {
                let mut size = SerializedSize::default();
                serde_json::to_writer(&mut size, envelope)
                    .expect("counting JSON bytes cannot fail");
                receiver.try_send_peer_reply(size.0, envelope)
            })
    } else {
        receiver.try_send(to_message())
    };
    finish_delivery(receiver, queued, peer_reply)
}

pub(super) fn finish_delivery(
    receiver: &RelaySender,
    queued: Result<(), SendRefused>,
    peer_reply: Option<EncryptedPeerReply<'_>>,
) -> Delivery {
    match queued {
        Ok(()) => Delivery::Sent,
        Err(SendRefused::Backlogged) => {
            receiver.record_dropped_reply();
            // Bulk replies can exhaust the byte budget while the receiver can still accept
            // control traffic. Fail only this request so a retry can use the same connection.
            if let Some(EncryptedPeerReply {
                request_id,
                from_daemon_id,
                ..
            }) = peer_reply
            {
                let refusal = RelayEnvelope::DaemonPeerResponse {
                    request_id: request_id.to_owned(),
                    from_daemon_id: from_daemon_id.to_owned(),
                    encrypted_response: None,
                    error: Some(relay_error(
                        REPLY_BACKPRESSURE_CODE,
                        "the relay queue carrying the peer reply is full",
                        true,
                    )),
                };
                if send_envelope(receiver, &refusal).is_ok() {
                    return Delivery::ReceiverBacklogged;
                }
            }
            receiver.close_backlogged();
            Delivery::ReceiverBacklogged
        }
        Err(SendRefused::Gone) => Delivery::ReceiverGone,
    }
}

pub(super) fn send_daemon_subscription_cleanup(
    sender: &RelaySender,
    relay_request_counter: &AtomicU64,
    relay_subscription_id: String,
    client_public_key: String,
) -> Result<(), std::io::Error> {
    let relay_request_id = format!(
        "relay-request-{}",
        relay_request_counter.fetch_add(1, Ordering::Relaxed) + 1
    );
    send_envelope(
        sender,
        &RelayEnvelope::DaemonUnsubscribe {
            relay_request_id,
            relay_subscription_id,
            caller_identity: None,
            client_public_key,
        },
    )
}

pub(super) fn send_close(sender: &RelaySender, reason: String) {
    let _ = send_envelope(
        sender,
        &RelayEnvelope::Close {
            reason,
            kernel_reload: false,
        },
    );
}

pub(super) fn relay_error(code: &str, message: &str, retryable: bool) -> RelayError {
    RelayError {
        code: code.to_string(),
        message: message.to_string(),
        retryable,
    }
}

pub(super) fn invalid_runtime_identifier(field: &str, value: &str) -> Option<RelayError> {
    if value.trim().is_empty() {
        Some(relay_error(
            "invalid_runtime_identifier",
            &format!("{field} must not be empty"),
            false,
        ))
    } else {
        None
    }
}

pub(super) fn target_backpressure_error() -> RelayError {
    relay_error(
        TARGET_BACKPRESSURE_CODE,
        "target daemon relay queue is full",
        true,
    )
}

pub(super) fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

pub(super) fn relay_auth_expiry_deadline(
    verifier: &crate::auth::RelayAuthVerifier,
    expires_at_ms: u64,
) -> Option<std::time::Instant> {
    if expires_at_ms == u64::MAX {
        return None;
    }
    let remaining_ms = expires_at_ms.saturating_sub(verifier.live_verification_time_ms()?);
    std::time::Instant::now().checked_add(std::time::Duration::from_millis(remaining_ms))
}

pub(super) fn validate_daemon_registration_identity(
    identity: &VerifiedRelayIdentity,
    registration: &DaemonRegistration,
) -> Result<(), &'static str> {
    validate_registration_identity(
        identity,
        &registration.daemon_id,
        &registration.machine_id,
        &registration.public_key,
    )
}

/// The token names this kernel, its machine and its key.
pub(super) fn validate_registration_identity(
    identity: &VerifiedRelayIdentity,
    daemon_id: &str,
    machine_id: &str,
    public_key: &str,
) -> Result<(), &'static str> {
    if identity.token_id.is_none() {
        return Ok(());
    }
    let subject_matches = match identity.subject_kind {
        RelaySubjectKind::Kernel => {
            registration_daemon_is_exact_kernel_or_temporary_peer(daemon_id, &identity.subject)
        }
        // A machine identity does not name a canonical kernel registration.
        // Hosted kernels and slice workers register with their KERNEL token.
        RelaySubjectKind::Machine => false,
        RelaySubjectKind::Service => true,
        RelaySubjectKind::Client | RelaySubjectKind::Visitor => false,
    };
    if !subject_matches {
        return Err("relay token subject does not match daemon registration");
    }
    if identity
        .machine_id
        .as_deref()
        .is_some_and(|claimed| claimed != machine_id)
    {
        return Err("relay token machine does not match daemon registration");
    }
    if let Some(expected_thumbprint) = identity.public_key_thumbprint.as_deref() {
        use sha2::{Digest, Sha256};
        let actual = Sha256::digest(public_key.as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        if actual != expected_thumbprint {
            return Err("relay token key does not match daemon registration");
        }
    }
    Ok(())
}

pub(super) fn verify_registration_proof(
    challenge: Option<String>,
    dialed_address: Option<&str>,
    registration: &DaemonRegistration,
    proof: &str,
) -> Result<(), &'static str> {
    let challenge =
        challenge.ok_or("relay connection already registered; reconnect to register again")?;
    let dialed_address =
        dialed_address.ok_or("relay connection named no host; dial the relay by its URL")?;
    crate::registration_proof::verify(dialed_address, registration, &challenge, proof)
}

pub(super) fn relay_log(level: &str, event: &str, fields: Value) {
    eprintln!(
        "{}",
        json!({
            "component": "chariox-relay",
            "level": level,
            "event": event,
            "fields": fields,
        })
    );
}

pub(super) fn target_log_value(target: &ClientTarget) -> Value {
    json!({
        "daemon_id": target.daemon_id,
        "daemon_alias": target.daemon_alias,
    })
}

pub(super) fn daemon_key_log_value(daemon_key: &DaemonKey) -> Value {
    json!({
        "realm_id": daemon_key.realm_id,
        "daemon_id": daemon_key.daemon_id,
    })
}
