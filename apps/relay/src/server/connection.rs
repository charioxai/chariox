use std::future::pending;
use std::net::SocketAddr;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::json;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, RwLock};
use tokio_tungstenite::{accept_hdr_async, tungstenite::Message};

use crate::auth::{RelayAction, RelayAuthVerifier, VerifiedRelayIdentity};
use crate::meter::{ConnectionMeter, Direction, UsageMeter, CONTROL_SCOPE, DISPLAY_TUNNEL_SCOPE};
use crate::protocol::{
    RelayConnectionRole, RelayEnvelope, RelayError, RelayMetadataQuery,
    MINIMUM_KERNEL_REGISTRATION_PROTOCOL, TARGET_NOT_CONNECTED_CODE,
};
use crate::registry::{
    ActiveEventRoute, ActiveSubscription, DaemonKey, DisplayStreamEvent, PeerHandle,
    PendingRequestKind, RelayRegistry, RelaySender,
};

mod client_connect;
mod peer_replies;
mod support;
#[cfg(test)]
mod tests;
mod token_refusal;
mod update_needed;
mod writer;

use support::*;

static REFUSAL_LOG_LIMITER: OnceLock<std::sync::Mutex<token_refusal::RefusalLogLimiter>> =
    OnceLock::new();

const DEFAULT_RELAY_OUTGOING_QUEUE_CAPACITY: usize = 1024;
const RELAY_WEBSOCKET_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);
const RELAY_FIRST_MESSAGE_TIMEOUT: Duration = Duration::from_secs(20);
const RELAY_IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const RELAY_CONNECTION_CHECK_INTERVAL: Duration = Duration::from_secs(5);
const RELAY_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(15);
const REALM_CHANGED: &str = "this relay connection belongs to another realm";
const RELAY_PONG_TIMEOUT: Duration = Duration::from_secs(35);
const RELAY_WEBSOCKET_CLOSE_TIMEOUT: Duration = Duration::from_millis(250);

/// Tracks unanswered WebSocket pings so a single lost or delayed ping on a lossy
/// mobile link is retried before the connection is closed.
#[derive(Debug, Clone, Copy)]
struct HeartbeatTracker {
    last_ping_at: Instant,
    unanswered_ping_since: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeartbeatTick {
    Continue,
    SendPing,
    TimedOut(Duration),
}

impl HeartbeatTracker {
    fn new(now: Instant) -> Self {
        Self {
            last_ping_at: now - RELAY_HEARTBEAT_INTERVAL,
            unanswered_ping_since: None,
        }
    }

    fn record_peer_activity(&mut self) {
        self.unanswered_ping_since = None;
    }

    fn on_tick(&mut self, now: Instant) -> HeartbeatTick {
        if let Some(since) = self.unanswered_ping_since {
            let elapsed = now.saturating_duration_since(since);
            if elapsed >= RELAY_PONG_TIMEOUT {
                return HeartbeatTick::TimedOut(elapsed);
            }
        }
        if now.saturating_duration_since(self.last_ping_at) >= RELAY_HEARTBEAT_INTERVAL {
            self.last_ping_at = now;
            self.unanswered_ping_since.get_or_insert(now);
            return HeartbeatTick::SendPing;
        }
        HeartbeatTick::Continue
    }
}

async fn wait_for_revocation_update(updates: &mut Option<tokio::sync::watch::Receiver<u64>>) {
    match updates {
        Some(updates) => {
            let _ = updates.changed().await;
        }
        None => pending().await,
    }
}

async fn try_forward_display_stream_event(
    registry: &Arc<RwLock<RelayRegistry>>,
    daemon_sender: &RelaySender,
    daemon_key: &DaemonKey,
    stream_id: &str,
    event: DisplayStreamEvent,
) {
    let sender = registry
        .read()
        .await
        .display_stream_sender_for_daemon(stream_id, daemon_key);
    let Some(sender) = sender else {
        return;
    };
    if sender.try_send(event).is_ok() {
        // A buffered daemon burst must give the ready viewer writer a chance
        // to drain its bounded queue before admitting the next fragment.
        tokio::task::yield_now().await;
        return;
    }
    registry
        .write()
        .await
        .remove_display_stream_for_daemon(stream_id, daemon_key);
    let _ = send_envelope(
        daemon_sender,
        &RelayEnvelope::DaemonDisplayTunnelClientClose {
            stream_id: stream_id.to_string(),
            error: Some(relay_error(
                "display_stream_backpressure",
                "display viewer stopped accepting encrypted stream packets",
                true,
            )),
        },
    );
}

async fn close_display_stream_from_daemon(
    registry: &Arc<RwLock<RelayRegistry>>,
    daemon_key: &DaemonKey,
    stream_id: &str,
    error: Option<RelayError>,
) {
    let sender = {
        let mut guard = registry.write().await;
        guard.remove_display_stream_for_daemon(stream_id, daemon_key)
    };
    let Some(sender) = sender else {
        return;
    };
    // A full queue cannot accept the terminal event. Removing the registry's
    // sender and dropping this last clone closes the channel after its queued
    // frames drain, so the viewer still observes termination without blocking
    // the daemon read lane.
    let _ = sender.try_send(DisplayStreamEvent::Close { error });
}

// Inspect only admission metadata before requiring the proof. An old kernel must
// receive the upgrade reason even though its registration cannot decode.
fn registration_version_refusal(text: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct RegistrationVersion {
        local_protocol: Option<u32>,
    }

    #[derive(serde::Deserialize)]
    struct Admission {
        kind: String,
        registration: Option<RegistrationVersion>,
    }

    let admission = serde_json::from_str::<Admission>(text).ok()?;
    if admission.kind != "daemon_register" {
        return None;
    }
    let version = admission.registration?.local_protocol;
    let minimum = MINIMUM_KERNEL_REGISTRATION_PROTOCOL;
    match version {
        Some(version) if version < minimum => Some(format!(
            "upgrade required: protocol {version} < minimum {minimum}"
        )),
        None => Some(format!(
            "upgrade required: protocol unknown, minimum {minimum}"
        )),
        _ => None,
    }
}

fn malformed_envelope_reason(text: &str) -> &'static str {
    // Serde errors may include client-supplied field names and values. Never
    // relay them to the owner or put them in logs.
    match serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .as_ref()
    {
        Some(frame) if frame["kind"] == "daemon_register" => {
            if frame.get("proof").is_none() {
                "invalid relay registration: missing registration proof"
            } else {
                "invalid relay registration"
            }
        }
        _ => "invalid relay message",
    }
}

fn is_transport_ack(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .is_some_and(|value| {
            value.get("kind").and_then(|kind| kind.as_str()) == Some("transport_ack")
        })
}

#[cfg(test)]
pub(crate) async fn handle_connection(
    stream: TcpStream,
    peer_addr: SocketAddr,
    registry: Arc<RwLock<RelayRegistry>>,
    auth_verifier: RelayAuthVerifier,
    relay_request_counter: Arc<AtomicU64>,
    meter: UsageMeter,
) -> Result<(), std::io::Error> {
    handle_connection_with_turn(
        stream,
        peer_addr,
        registry,
        auth_verifier,
        relay_request_counter,
        meter,
        None,
    )
    .await
}

pub(crate) async fn handle_connection_with_turn(
    stream: TcpStream,
    peer_addr: SocketAddr,
    registry: Arc<RwLock<RelayRegistry>>,
    auth_verifier: RelayAuthVerifier,
    relay_request_counter: Arc<AtomicU64>,
    meter: UsageMeter,
    turn: Option<Arc<crate::turn::TurnService>>,
) -> Result<(), std::io::Error> {
    stream.set_nodelay(true)?;
    let mut chunks = false;
    let mut unsupported_transport = false;
    let mut binary_events = false;
    let mut binary_requests = false;
    let mut binary_peer = false;
    let mut upload_chunks = false;
    let mut initial_resume_negotiated = false;
    let mut hello = token_refusal::ConnectionHello::default();
    let challenge = crate::registration_proof::new_challenge()?;
    let mut dialed_address = None;
    let handshake = accept_hdr_async(
        stream,
        |request: &tokio_tungstenite::tungstenite::handshake::server::Request,
         mut response: tokio_tungstenite::tungstenite::handshake::server::Response| {
            chunks = request.uri().query().is_some_and(|query| {
                query
                    .split('&')
                    .any(|part| part == crate::frame_transport::TRANSPORT_QUERY)
            });
            unsupported_transport = request.uri().query().is_some_and(|query| {
                query.split('&').any(|part| {
                    part.starts_with("chariox_transport=")
                        && part != crate::frame_transport::TRANSPORT_QUERY
                })
            });
            dialed_address = request
                .headers()
                .get("host")
                .and_then(|host| host.to_str().ok())
                .map(str::to_owned);
            response.headers_mut().insert(
                crate::registration_proof::CHALLENGE_HEADER,
                challenge.parse().unwrap(),
            );
            hello.user_agent = request
                .headers()
                .get("user-agent")
                .and_then(|value| value.to_str().ok())
                .map(|agent| token_refusal::printable(agent, 120));
            hello.forwarded_for = token_refusal::forwarded_client(
                peer_addr,
                request
                    .headers()
                    .get("x-forwarded-for")
                    .and_then(|value| value.to_str().ok()),
            );
            let protocols = request
                .headers()
                .get("sec-websocket-protocol")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("");
            let protocol_offered = protocols
                .split(',')
                .any(|p| p.trim() == crate::binary_event::CAPABILITY);
            initial_resume_negotiated = protocols
                .split(',')
                .any(|p| p.trim() == crate::frame_transport::DISPLAY_RESUME_CONNECT_CAPABILITY);
            binary_events = protocol_offered
                || initial_resume_negotiated
                || request
                    .headers()
                    .get(crate::binary_event::VERSION_HEADER)
                    .is_some_and(|version| version == "98");
            if initial_resume_negotiated {
                response.headers_mut().insert(
                    "sec-websocket-protocol",
                    crate::frame_transport::DISPLAY_RESUME_CONNECT_CAPABILITY
                        .parse()
                        .unwrap(),
                );
            } else if protocol_offered {
                response.headers_mut().insert(
                    "sec-websocket-protocol",
                    crate::binary_event::CAPABILITY.parse().unwrap(),
                );
            }
            if binary_events {
                response
                    .headers_mut()
                    .insert(crate::binary_event::VERSION_HEADER, "98".parse().unwrap());
            }
            binary_requests = binary_events
                && request
                    .headers()
                    .get(crate::binary_request::HEADER)
                    .is_some_and(|value| value == crate::binary_request::OFFER);
            if binary_requests {
                response.headers_mut().insert(
                    crate::binary_request::HEADER,
                    crate::binary_request::OFFER.parse().unwrap(),
                );
            }
            binary_peer = binary_requests
                && request
                    .headers()
                    .get(crate::binary_request::PEER_HEADER)
                    .is_some_and(|value| value == crate::binary_request::PEER_OFFER);
            if binary_peer {
                response.headers_mut().insert(
                    crate::binary_request::PEER_HEADER,
                    crate::binary_request::PEER_OFFER.parse().unwrap(),
                );
            }
            upload_chunks = chunks
                && request
                    .headers()
                    .get(crate::frame_transport::UPLOAD_HEADER)
                    .is_some_and(|value| value == crate::frame_transport::UPLOAD_CHUNKS);
            if upload_chunks {
                response.headers_mut().insert(
                    crate::frame_transport::UPLOAD_HEADER,
                    crate::frame_transport::UPLOAD_CHUNKS.parse().unwrap(),
                );
            }
            Ok(response)
        },
    );
    let mut socket = match tokio::time::timeout(RELAY_WEBSOCKET_HANDSHAKE_TIMEOUT, handshake).await
    {
        Ok(Ok(socket)) => socket,
        Ok(Err(error)) => return Err(std::io::Error::other(error.to_string())),
        Err(_) => return Ok(()),
    };
    hello.transport = format!(
        "chunks={chunks} binary_events={binary_events} binary_requests={binary_requests} binary_peer={binary_peer} upload_chunks={upload_chunks} display_resume={initial_resume_negotiated}"
    );
    if unsupported_transport {
        // MP-08 / MP-10 / MP-11: old TUIs discard HTTP 426 bodies, but surface
        // close reasons. Refuse before registration or any multiplexed reply.
        let close = tokio_tungstenite::tungstenite::protocol::CloseFrame {
            code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Policy,
            reason: "Update Chariox: relay requires chunks-v2 (protocol 532 / peer 140)".into(),
        };
        let _ =
            tokio::time::timeout(RELAY_WEBSOCKET_CLOSE_TIMEOUT, socket.close(Some(close))).await;
        return Ok(());
    }
    let (writer, mut reader) = socket.split();
    let (control_tx, control_rx) = mpsc::channel(8);
    let (outgoing_tx, outgoing_rx) = RelaySender::channel(relay_outgoing_queue_capacity());
    if binary_peer {
        outgoing_tx.allow_binary_peer();
    }
    let routes = registry.read().await.route_index();
    let (receipt_tx, receipt_rx) = mpsc::channel(crate::frame_transport::MAX_UNACKED_FRAMES);
    let usage_routes = routes.clone();
    let usage_sender = outgoing_tx.downgrade();
    let connection_meter = ConnectionMeter::new(meter);
    let mut writer_task = Some(tokio::spawn(writer::run_writer(
        writer,
        outgoing_rx,
        chunks,
        binary_events,
        binary_requests,
        receipt_rx,
        control_rx,
        writer::WriterUsage::new(
            connection_meter.clone(),
            move |subscription_id: &str| {
                usage_sender
                    .upgrade()
                    .and_then(|sender| usage_routes.scope_for_sender(subscription_id, &sender))
            },
            outgoing_tx.queue(),
            Some(peer_addr),
        ),
    )));
    let mut uploads = crate::frame_transport::FrameReceiver::default();
    let mut registration_challenge = Some(challenge);
    let mut registered_daemon_key: Option<DaemonKey> = None;
    // The registered kernel's protocol: it is sent only the envelope kinds it reads.
    let mut kernel_protocol: Option<u32> = None;
    let mut verified_identity: Option<VerifiedRelayIdentity> = None;
    let mut auth_expiry_deadline: Option<Instant> = None;
    let mut revocation_updates = auth_verifier.revocation_updates();
    let mut first_message_received = false;
    let mut end_reason: &'static str = "message_handling";
    let mut peer_close_code: Option<u16> = None;
    let mut kernel_reload = false;
    let mut last_read_at = Instant::now();
    let mut heartbeat = HeartbeatTracker::new(last_read_at);
    let mut connection_check = tokio::time::interval(RELAY_CONNECTION_CHECK_INTERVAL);
    connection_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    connection_check.tick().await;

    let connection_result: Result<(), std::io::Error> = async {
        loop {
            let message = tokio::select! {
                message = reader.next() => message,
                _ = async {
                    match auth_expiry_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline.into()).await,
                        None => pending().await,
                    }
                } => {
                    relay_log(
                        "warn",
                        "relay_connection_token_expired",
                        json!({
                            "peer_addr": peer_addr.to_string(),
                        }),
                    );
                    send_close(&outgoing_tx, "relay token expired".to_string());
                    end_reason = "token_expired";
                    break;
                }
                _ = wait_for_revocation_update(&mut revocation_updates) => {
                    if verified_identity.as_ref().is_some_and(|identity| {
                        auth_verifier.is_identity_revoked(identity)
                    }) {
                        relay_log(
                            "warn",
                            "relay_connection_token_revoked",
                            json!({
                                "peer_addr": peer_addr.to_string(),
                            }),
                        );
                        send_close(&outgoing_tx, "relay token revoked".to_string());
                        end_reason = "token_revoked";
                        break;
                    }
                    continue;
                }
                _ = connection_check.tick() => {
                    let elapsed = last_read_at.elapsed();
                    if (!first_message_received && elapsed >= RELAY_FIRST_MESSAGE_TIMEOUT)
                        || elapsed >= RELAY_IDLE_TIMEOUT
                    {
                        relay_log(
                            "warn",
                            "relay_connection_timeout",
                            json!({
                                "peer_addr": peer_addr.to_string(),
                                "reason": if !first_message_received { "first_message" } else { "idle" },
                                "elapsed_ms": elapsed.as_millis(),
                            }),
                        );
                        send_close(&outgoing_tx, "relay connection idle timeout".to_string());
                        end_reason = "idle_timeout";
                        break;
                    }
                    match heartbeat.on_tick(Instant::now()) {
                        HeartbeatTick::TimedOut(elapsed) => {
                            relay_log(
                                "warn",
                                "relay_connection_timeout",
                                json!({
                                    "peer_addr": peer_addr.to_string(),
                                    "reason": "heartbeat",
                                    "elapsed_ms": elapsed.as_millis(),
                                }),
                            );
                            send_close(&outgoing_tx, "relay heartbeat timeout".to_string());
                            end_reason = "heartbeat_timeout";
                            break;
                        }
                        HeartbeatTick::SendPing => {
                            if control_tx.try_send(Message::Ping(Vec::new().into())).is_err() {
                                end_reason = "control_queue_full";
                                break;
                            }
                        }
                        HeartbeatTick::Continue => {}
                    }
                    continue;
                }
                writer_end = async {
                    match writer_task.as_mut() {
                        Some(task) => task.await.unwrap_or("writer_panicked"),
                        None => pending().await,
                    }
                }, if writer_task.is_some() => {
                    writer_task = None;
                    end_reason = if outgoing_tx.queue().backlog_closed() {
                        "receiver_backlogged"
                    } else {
                        writer_end
                    };
                    break;
                }
            };
            let Some(message) = message else {
                end_reason = "peer_stream_ended";
                break;
            };
            let message = message.map_err(|error| std::io::Error::other(error.to_string()))?;
            crate::transport_timing::record("relay_read", crate::transport_timing::message_signature(&message));
            last_read_at = Instant::now();
            heartbeat.record_peer_activity();
            // MP-08 / MP-09 / MP-10 / MP-11: a kernel's large messages arrive in chunks; each
            // receipt goes out on the control lane, ahead of anything queued for the kernel.
            let message = if upload_chunks {
                let reassembled = match &message {
                    Message::Text(text) if !is_transport_ack(text) => {
                        uploads.receive(text).map(|(text, receipt)| (text.map(|t| Message::Text(t.into())), receipt))
                    }
                    Message::Binary(bytes) => {
                        uploads.receive_binary(bytes).map(|(bytes, receipt)| (bytes.map(|b| Message::Binary(b.into())), receipt))
                    }
                    _ => Ok((Some(message.clone()), None)),
                };
                let (complete, receipt) = match reassembled {
                    Ok(reassembled) => reassembled,
                    Err(reason) => {
                        send_close(&outgoing_tx, format!("invalid upload chunk: {reason}"));
                        end_reason = "invalid_upload_chunk";
                        break;
                    }
                };
                if let Some(receipt) = receipt {
                    if control_tx.send(Message::Text(receipt.into())).await.is_err() {
                        end_reason = "control_write";
                        break;
                    }
                }
                match complete {
                    Some(message) => {
                        crate::transport_timing::record("relay_reassembled", crate::transport_timing::message_signature(&message));
                        message
                    }
                    None => continue,
                }
            } else {
                message
            };
            // Binary replies enter exactly the same authenticated pending-route ledger as JSON replies.
            let mut counted = false;
            let message = match message {
                Message::Binary(bytes) if bytes.starts_with(b"CXR2") => {
                    connection_meter.record(Direction::In, CONTROL_SCOPE, bytes.len());
                    counted = true;
                    if !binary_events || registered_daemon_key.is_none() {
                        send_close(&outgoing_tx,"binary responses require a negotiated daemon connection".into());
                        break;
                    }
                    let envelope = crate::binary_response::into_envelope(&bytes)?;
                    let route_ok = match &envelope {
                        RelayEnvelope::DaemonResponse { .. } => true,
                        RelayEnvelope::DaemonIncomingPeerResponse { .. } => binary_peer,
                        _ => false,
                    };
                    if !route_ok {
                        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData,"invalid daemon response route"));
                    }
                    Message::Text(serde_json::to_string(&envelope).map_err(std::io::Error::other)?.into())
                }
                Message::Binary(bytes) if bytes.starts_with(b"CXR3") => {
                    connection_meter.record(Direction::In, CONTROL_SCOPE, bytes.len());
                    counted = true;
                    if !binary_requests {
                        send_close(&outgoing_tx,"binary requests require a negotiated connection".into());
                        break;
                    }
                    let envelope = crate::binary_request::into_envelope(&bytes)?;
                    let route_ok = match &envelope {
                        RelayEnvelope::ClientRequest { .. } => true,
                        RelayEnvelope::DaemonPeerRequest { .. } => binary_peer,
                        _ => false,
                    };
                    if !route_ok {
                        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData,"invalid client request route"));
                    }
                    Message::Text(serde_json::to_string(&envelope).map_err(std::io::Error::other)?.into())
                }
                other => other,
            };
            match message {
                Message::Text(text) => {
                    if chunks && is_transport_ack(&text) {
                        match serde_json::from_str::<crate::frame_transport::TransportFrame>(&text) {
                            Ok(crate::frame_transport::TransportFrame::TransportAck { transfer_id, offset }) => {
                                connection_meter.record(Direction::In, CONTROL_SCOPE, text.len());
                                if receipt_tx.try_send((transfer_id, offset)).is_err() { end_reason = "receipt_queue_full"; break; }
                                continue;
                            }
                            _ => {
                                let _ = control_tx.try_send(Message::Close(Some(
                                    tokio_tungstenite::tungstenite::protocol::CloseFrame {
                                        code: tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Policy,
                                        reason: "invalid transport receipt".into(),
                                    },
                                )));
                                end_reason = "invalid_receipt";
                                break;
                            }
                        }
                    }
                    first_message_received = true;
                    if text.starts_with(peer_replies::WIRE_PREFIX) {
                        let reply: peer_replies::IncomingPeerReply<'_> = serde_json::from_str(&text)
                            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string()))?;
                        if !counted {
                            connection_meter.record(Direction::In, CONTROL_SCOPE, text.len());
                        }
                        let Some(daemon) = registered_daemon_key.as_ref() else {
                            send_close(&outgoing_tx, "daemon must register before sending peer responses".to_string());
                            break;
                        };
                        peer_replies::forward(
                            &routes, daemon, &reply.relay_request_id,
                            reply.encrypted_response.as_ref(), reply.error.as_ref(),
                        );
                        continue;
                    }
                    let envelope: RelayEnvelope = match serde_json::from_str(&text) {
                        Ok(envelope) => envelope,
                        Err(_) => {
                            // Only a kernel older than the proof (or reporting no protocol) is
                            // told to update; a current kernel that omits the proof is malformed.
                            if registered_daemon_key.is_none()
                                && registration_version_refusal(&text).is_some()
                            {
                                if let Some(reason) = update_needed::refuse_old_registration(
                                    &text,
                                    &auth_verifier,
                                    &registry,
                                    peer_addr,
                                )
                                .await?
                                {
                                    send_close(&outgoing_tx, reason);
                                    end_reason = "update_needed";
                                    break;
                                }
                            }
                            send_close(&outgoing_tx, malformed_envelope_reason(&text).into());
                            end_reason = "malformed_envelope";
                            break;
                        }
                    };
                    // A registration that reads but names an old or unknown protocol. One that no
                    // longer reads went through update_needed above, which lists the kernel.
                    if registered_daemon_key.is_none() {
                        if let Some(reason) = registration_version_refusal(&text) {
                            send_close(&outgoing_tx, reason);
                            end_reason = "registration_protocol_refused";
                            break;
                        }
                    }
                    let scope = match &envelope {
                        RelayEnvelope::DaemonEvent { subscription_id, .. } => routes
                            .subscription(subscription_id)
                            .map(|route| route.scope),
                        RelayEnvelope::DaemonDisplayTunnelResponseStart { .. }
                        | RelayEnvelope::DaemonDisplayTunnelChunk { .. }
                        | RelayEnvelope::DaemonDisplayTunnelClose { .. } => {
                            Some(Arc::from(DISPLAY_TUNNEL_SCOPE))
                        }
                        _ => None,
                    };
                    if !counted {
                        connection_meter.record(
                            Direction::In,
                            scope.as_deref().unwrap_or(CONTROL_SCOPE),
                            text.len(),
                        );
                    }
                    match envelope {
                        RelayEnvelope::DaemonRegister { registration, proof } => {
                            let identity = verify_relay_token(
                                &auth_verifier,
                                &registration.auth_token,
                                RelayAction::DaemonRegister,
                                None,
                            )?;
                            if let Err(reason) = validate_daemon_registration_identity(
                                &identity,
                                &registration,
                            ) {
                                send_close(&outgoing_tx, reason.to_string());
                                break;
                            }
                            // Before the registration can take or displace anything: the
                            // challenge admits one registration, so a proof is never replayed.
                            if let Err(reason) = verify_registration_proof(
                                registration_challenge.take(),
                                dialed_address.as_deref(),
                                &registration,
                                &proof,
                            ) {
                                relay_log(
                                    "warn",
                                    "relay_registration_proof_refused",
                                    json!({
                                        "peer_addr": peer_addr.to_string(),
                                        "daemon_id": registration.daemon_id,
                                        "reason": reason,
                                    }),
                                );
                                send_close(&outgoing_tx, reason.to_string());
                                end_reason = "registration_proof_refused";
                                break;
                            }
                            // Before any authority or registry state changes: this
                            // socket's traffic is already counted for its first realm.
                            if !connection_meter.bind_realm(&identity.realm_id) {
                                send_close(&outgoing_tx, REALM_CHANGED.to_string());
                                end_reason = "realm_changed";
                                break;
                            }
                            auth_expiry_deadline = relay_auth_expiry_deadline(
                                &auth_verifier,
                                identity.expires_at_ms,
                            );
                            let daemon_key = DaemonKey::new(
                                identity.realm_id.clone(),
                                registration.daemon_id.clone(),
                            );
                            let allowed_actions = identity.allowed_actions.clone();
                            let allowed_targets = identity.allowed_targets.clone();
                            let mut replaced_senders = Vec::new();
                            let mut guard = registry.write().await;
                            // Landing 12.1 kernels do not recognize the acknowledgment. For kernels
                            // that do, it must precede traffic routed to the new peer.
                            kernel_protocol = registration.local_protocol;
                            send_kernel_envelope(
                                &outgoing_tx,
                                kernel_protocol,
                                &RelayEnvelope::DaemonRegistered,
                            )?;
                            if let Some(turn_service) = turn.as_ref() {
                                let ice_servers = turn_service.admit_session(
                                    &identity.realm_id,
                                    Some(&registration.daemon_id),
                                    peer_addr,
                                    &identity.subject,
                                    identity.account_id.clone(),
                                    identity.token_id.clone(),
                                    identity.expires_at_ms,
                                    true,
                                );
                                if !ice_servers.is_empty() {
                                    let _ = send_kernel_envelope(
                                        &outgoing_tx,
                                        kernel_protocol,
                                        &RelayEnvelope::DaemonIceServers { ice_servers },
                                    );
                                }
                            }
                            verified_identity = Some(identity.clone());
                            registered_daemon_key = Some(daemon_key.clone());
                            guard.peers.retain(|addr, peer| {
                                let replace = *addr != peer_addr
                                    && peer.role == RelayConnectionRole::Daemon
                                    && peer.realm_id.as_deref() == Some(identity.realm_id.as_str())
                                    && peer
                                        .daemon_registration
                                        .as_ref()
                                        .map(|candidate| candidate.daemon_id.as_str())
                                        == Some(registration.daemon_id.as_str());
                                if replace {
                                    replaced_senders.push(peer.sender.clone());
                                }
                                !replace
                            });
                            // The replaced socket is gone even if its TCP connection never said so:
                            // requests and streams routed to it would otherwise wait for timeouts.
                            let released = (!replaced_senders.is_empty())
                                .then(|| release_daemon(&mut guard, &routes, &daemon_key));
                            guard.peers.insert(
                                peer_addr,
                                PeerHandle {
                                    sender: outgoing_tx.clone(),
                                    role: RelayConnectionRole::Daemon,
                                    realm_id: Some(identity.realm_id.clone()),
                                    identity: Some(identity.into()),
                                    allowed_actions,
                                    allowed_targets,
                                    daemon_registration: Some(registration.clone()),
                                    client_daemon_key: None,
                                },
                            );
                            guard.clear_update_needed_kernel(&daemon_key);
                            guard.daemons.insert(daemon_key.clone(), registration);
                            guard.daemon_peers.insert(daemon_key.clone(), peer_addr);
                            routes.set_daemon_sender(daemon_key, outgoing_tx.clone());
                            drop(guard);
                            for sender in replaced_senders {
                                send_close(&sender, "daemon reconnected".to_string());
                            }
                            if let Some(released) = released {
                                announce_released_daemon(released, false);
                            }
                        }
                        RelayEnvelope::DaemonHeartbeat {
                            daemon_id,
                            registration,
                        } => {
                            let Some(current_daemon_key) = registered_daemon_key.clone() else {
                                send_close(&outgoing_tx, "register before sending a heartbeat".into());
                                end_reason = "heartbeat_before_registration";
                                break;
                            };
                            if current_daemon_key.daemon_id != daemon_id {
                                send_close(&outgoing_tx, "heartbeat kernel does not match registration".into());
                                end_reason = "heartbeat_identity_mismatch";
                                break;
                            }
                            if let Some(registration) = registration {
                                let identity = verify_relay_token(
                                    &auth_verifier,
                                    &registration.auth_token,
                                    RelayAction::DaemonHeartbeat,
                                    None,
                                )?;
                                if let Err(reason) = validate_daemon_registration_identity(
                                    &identity,
                                    &registration,
                                ) {
                                    send_close(&outgoing_tx, reason.to_string());
                                    break;
                                }
                                auth_expiry_deadline = relay_auth_expiry_deadline(
                                    &auth_verifier,
                                    identity.expires_at_ms,
                                );
                                if identity.realm_id != current_daemon_key.realm_id {
                                    send_close(&outgoing_tx, REALM_CHANGED.into());
                                    end_reason = "realm_changed";
                                    break;
                                }
                                if registration.daemon_id != daemon_id {
                                    send_close(&outgoing_tx, "heartbeat kernel does not match registration".into());
                                    end_reason = "heartbeat_identity_mismatch";
                                    break;
                                }
                                let allowed_actions = identity.allowed_actions.clone();
                                let allowed_targets = identity.allowed_targets.clone();
                                verified_identity = Some(identity.clone());
                                let mut guard = registry.write().await;
                                // A socket the daemon's reconnect replaced is already
                                // being closed; its heartbeat must not take the registry back.
                                if guard.daemon_peers.get(&current_daemon_key) != Some(&peer_addr) {
                                    drop(guard);
                                    send_close(&outgoing_tx, "daemon reconnected".to_string());
                                    break;
                                }
                                // Only a registration proves its key; a heartbeat renews the token.
                                if guard.daemons.get(&current_daemon_key).is_some_and(|current| {
                                    current.public_key != registration.public_key
                                }) {
                                    drop(guard);
                                    send_close(
                                        &outgoing_tx,
                                        "daemon identity key changed; reconnect to register it"
                                            .to_string(),
                                    );
                                    break;
                                }
                                if let Some(peer) = guard.peers.get_mut(&peer_addr) {
                                    peer.realm_id = Some(identity.realm_id.clone());
                                    peer.identity = Some(identity.clone().into());
                                    peer.allowed_actions = allowed_actions;
                                    peer.allowed_targets = allowed_targets;
                                    peer.daemon_registration = Some(registration.clone());
                                }
                                kernel_protocol = registration.local_protocol;
                                guard.daemons.insert(current_daemon_key.clone(), registration);
                                drop(guard);
                                if let Some(turn_service) = turn.as_ref() {
                                    let ice_servers = turn_service.admit_session(
                                        &identity.realm_id,
                                        Some(&current_daemon_key.daemon_id),
                                        peer_addr,
                                        &identity.subject,
                                        identity.account_id.clone(),
                                        identity.token_id.clone(),
                                        identity.expires_at_ms,
                                        true,
                                    );
                                    if !ice_servers.is_empty() {
                                        let _ = send_kernel_envelope(
                                            &outgoing_tx,
                                            kernel_protocol,
                                            &RelayEnvelope::DaemonIceServers { ice_servers },
                                        );
                                    }
                                }
                            } else if let (Some(turn_service), Some(identity)) =
                                (turn.as_ref(), verified_identity.as_ref())
                            {
                                // Long-lived daemon tokens still hit the 10-minute TURN
                                // credential cap; refresh before expiry on plain heartbeats
                                // only while this socket is still the active daemon peer.
                                let is_active_peer = registry
                                    .read()
                                    .await
                                    .daemon_peers
                                    .get(&current_daemon_key)
                                    == Some(&peer_addr);
                                if is_active_peer
                                    && turn_service.needs_daemon_refresh(
                                        peer_addr,
                                        120_000,
                                        identity.expires_at_ms,
                                    )
                                {
                                    let ice_servers = turn_service.admit_session(
                                        &identity.realm_id,
                                        Some(&current_daemon_key.daemon_id),
                                        peer_addr,
                                        &identity.subject,
                                        identity.account_id.clone(),
                                        identity.token_id.clone(),
                                        identity.expires_at_ms,
                                        true,
                                    );
                                    if !ice_servers.is_empty() {
                                        let _ = send_kernel_envelope(
                                            &outgoing_tx,
                                            kernel_protocol,
                                            &RelayEnvelope::DaemonIceServers { ice_servers },
                                        );
                                    }
                                }
                            }
                        }
                        envelope @ (RelayEnvelope::ClientConnect { .. } | RelayEnvelope::ClientConnectDisplayResume { .. }) => {
                            if !client_connect::admit(envelope,client_connect::ClientConnectContext {
                                registry:&registry,routes:&routes,auth_verifier:&auth_verifier,peer_addr,
                                outgoing_tx:&outgoing_tx,relay_request_counter:&relay_request_counter,
                                connection_meter:&connection_meter,turn:turn.as_ref(),verified_identity:&mut verified_identity,auth_expiry_deadline:&mut auth_expiry_deadline,initial_resume_negotiated,
                            }).await? { break; }
                        }
                        RelayEnvelope::ClientMetadataRequest {
                            request_id,
                            auth_token,
                            query,
                        } => {
                            let identity = match verify_relay_token(
                                &auth_verifier,
                                &auth_token,
                                RelayAction::ClientMetadataRead,
                                None,
                            ) {
                                Ok(identity) => identity,
                                // A kernel renews its list over the socket it already has: a
                                // refused token is an answer there, not the end of its connection.
                                Err(error) if registered_daemon_key.is_some() => {
                                    send_envelope(
                                        &outgoing_tx,
                                        &RelayEnvelope::ClientMetadataResponse {
                                            request_id,
                                            machines: None,
                                            kernels: None,
                                            kernel: None,
                                            error: Some(relay_error(
                                                "relay_token_refused",
                                                &error.to_string(),
                                                false,
                                            )),
                                        },
                                    )?;
                                    continue;
                                }
                                Err(error) => return Err(error),
                            };
                            // The request's own token proves the realm, so the
                            // request and its answer count for it too.
                            if !connection_meter.bind_realm(&identity.realm_id) {
                                send_close(&outgoing_tx, REALM_CHANGED.to_string());
                                end_reason = "realm_changed";
                                break;
                            }
                            let guard = registry.read().await;
                            let (machines, kernels, kernel) = match query {
                                RelayMetadataQuery::ListLiveMachines => (
                                    Some(guard.live_machines_in_realm_with_targets(&identity.realm_id, identity.allowed_targets.as_deref())),
                                    None,
                                    None,
                                ),
                                RelayMetadataQuery::ListLiveKernelsForMachine { machine_ref } => (
                                    None,
                                    Some(guard.live_kernels_for_machine_in_realm(
                                        &identity.realm_id,
                                        &machine_ref,
                                    ).into_iter().filter(|kernel| super::metadata_scope::kernel_is_permitted(kernel, identity.allowed_targets.as_deref())).collect()),
                                    None,
                                ),
                                RelayMetadataQuery::GetLiveKernel { kernel_ref } => (
                                    None,
                                    None,
                                    guard.live_kernel_in_realm(&identity.realm_id, &kernel_ref).filter(|kernel| super::metadata_scope::kernel_is_permitted(kernel, identity.allowed_targets.as_deref())),
                                ),
                            };
                            send_envelope(
                                &outgoing_tx,
                                &RelayEnvelope::ClientMetadataResponse {
                                    request_id,
                                    machines,
                                    kernels,
                                    kernel,
                                    error: None,
                                },
                            )?;
                        }
                        RelayEnvelope::DaemonPeerRequest {
                            request_id,
                            target,
                            encrypted_request,
                        } => {
                            let Some(requester_daemon_key) = registered_daemon_key.clone() else {
                                send_close(
                                    &outgoing_tx,
                                    "daemon must register before sending peer requests".to_string(),
                                );
                                break;
                            };
                            if !peer_allows_action(&registry, peer_addr, RelayAction::PeerRequest)
                                .await
                            {
                                send_envelope(
                                    &outgoing_tx,
                                    &RelayEnvelope::DaemonPeerResponse {
                                        request_id,
                                        from_daemon_id: String::new(),
                                        encrypted_response: None,
                                        error: Some(relay_error(
                                            "action_not_allowed",
                                            "daemon token does not allow peer requests",
                                            false,
                                        )),
                                    },
                                )?;
                                continue;
                            }
                            if let Some(error) =
                                invalid_runtime_identifier("request_id", &request_id)
                            {
                                send_envelope(
                                    &outgoing_tx,
                                    &RelayEnvelope::DaemonPeerResponse {
                                        request_id,
                                        from_daemon_id: String::new(),
                                        encrypted_response: None,
                                        error: Some(error),
                                    },
                                )?;
                                continue;
                            }
                            let Some(target_daemon_key) = resolve_target_daemon_key(
                                &registry,
                                &auth_verifier,
                                &requester_daemon_key.realm_id,
                                &target,
                            )
                            .await
                            else {
                                log_target_not_connected(
                                    "daemon_peer_request",
                                    &registry,
                                    peer_addr,
                                    &requester_daemon_key.realm_id,
                                    &target,
                                )
                                .await;
                                send_envelope(
                                    &outgoing_tx,
                                    &RelayEnvelope::DaemonPeerResponse {
                                        request_id,
                                        from_daemon_id: String::new(),
                                        encrypted_response: None,
                                        error: Some(relay_error(
                                            TARGET_NOT_CONNECTED_CODE,
                                            "target daemon is not connected to relay",
                                            true,
                                        )),
                                    },
                                )?;
                                continue;
                            };
                            if !peer_allows_target(
                                &registry,
                                peer_addr,
                                &target,
                                &target_daemon_key,
                            )
                            .await
                            {
                                send_envelope(
                                    &outgoing_tx,
                                    &RelayEnvelope::DaemonPeerResponse {
                                        request_id,
                                        from_daemon_id: target_daemon_key.daemon_id,
                                        encrypted_response: None,
                                        error: Some(relay_error(
                                            "target_not_allowed",
                                            "daemon token does not allow the requested target",
                                            false,
                                        )),
                                    },
                                )?;
                                continue;
                            }
                            route_daemon_peer_request(
                                &registry,
                                &routes,
                                peer_addr,
                                &outgoing_tx,
                                &relay_request_counter,
                                &requester_daemon_key,
                                target_daemon_key,
                                request_id,
                                encrypted_request,
                            )
                            .await?;
                        }
                        RelayEnvelope::DaemonPeerEvent {
                            target,
                            encrypted_event,
                        } => {
                            let Some(requester_daemon_key) = registered_daemon_key.clone() else {
                                send_close(
                                    &outgoing_tx,
                                    "daemon must register before sending peer events".to_string(),
                                );
                                break;
                            };
                            if !peer_allows_action(&registry, peer_addr, RelayAction::PeerEvent)
                                .await
                            {
                                continue;
                            }
                            let Some(target_daemon_key) = resolve_target_daemon_key(
                                &registry,
                                &auth_verifier,
                                &requester_daemon_key.realm_id,
                                &target,
                            )
                            .await
                            else {
                                log_target_not_connected(
                                    "daemon_peer_event",
                                    &registry,
                                    peer_addr,
                                    &requester_daemon_key.realm_id,
                                    &target,
                                )
                                .await;
                                continue;
                            };
                            if !peer_allows_target(
                                &registry,
                                peer_addr,
                                &target,
                                &target_daemon_key,
                            )
                            .await
                            {
                                continue;
                            }
                            route_daemon_peer_event(
                                &registry,
                                &routes,
                                peer_addr,
                                &requester_daemon_key,
                                &target_daemon_key,
                                encrypted_event,
                            )
                            .await;
                        }
                        envelope @ RelayEnvelope::ClientRequest { .. }
                        | envelope @ RelayEnvelope::ClientSubscribe { .. }
                        | envelope @ RelayEnvelope::ClientUnsubscribe { .. } => {
                            if handle_client_packet_route_envelope(
                                envelope,
                                &registry,
                                &routes,
                                &auth_verifier,
                                peer_addr,
                                &outgoing_tx,
                                &relay_request_counter,
                            )
                            .await?
                            .should_break()
                            {
                                break;
                            }
                        }
                        RelayEnvelope::DaemonResponse {
                            relay_request_id,
                            encrypted_response,
                            error,
                        } => {
                            let Some(current_daemon_key) = registered_daemon_key.clone() else {
                                send_close(
                                    &outgoing_tx,
                                    "daemon must register before sending responses".to_string(),
                                );
                                break;
                            };
                            // Keep the pending ownership reservation until the active route is installed.
                            let mut response_guard = registry.write().await;
                            let pending = routes.take_pending_client_if(
                                &relay_request_id,
                                |pending| pending.daemon_key == current_daemon_key,
                            );
                            let mut orphaned_subscription = None;
                            let client_target = if let Some(pending) = pending {
                                    if error.is_none() {
                                        match &pending.kind {
                                            PendingRequestKind::Subscribe {
                                                scope,
                                                subscription_id,
                                                client_public_key,
                                            } => {
                                                let guard = &mut response_guard;
                                                if guard.peers.contains_key(&pending.client_addr) {
                                                    guard.subscriptions.insert(
                                                        subscription_id.clone(),
                                                        ActiveSubscription {
                                                            client_addr: pending.client_addr,
                                                            daemon_key: pending.daemon_key.clone(),
                                                            client_public_key: client_public_key.clone(),
                                                        },
                                                    );
                                                    if let Some(client_sender) =
                                                        routes.client_sender(&pending.client_addr)
                                                    {
                                                        routes.set_subscription(
                                                            subscription_id.clone(),
                                                            ActiveEventRoute {
                                                                scope: scope.clone(),
                                                                daemon_key: pending.daemon_key.clone(),
                                                                client_sender,
                                                            },
                                                        );
                                                    }
                                                } else {
                                                    orphaned_subscription = Some((
                                                        subscription_id.clone(),
                                                        client_public_key.clone(),
                                                    ));
                                                }
                                            }
                                            PendingRequestKind::Unsubscribe { subscription_id } => {
                                                let guard = &mut response_guard;
                                                guard.subscriptions.remove(subscription_id);
                                                routes.remove_subscription(subscription_id);
                                            }
                                            PendingRequestKind::Request => {}
                                        }
                                    }
                                    routes
                                        .client_sender(&pending.client_addr)
                                        .map(|sender| (sender, pending.client_request_id))
                                } else {
                                    None
                            };
                            if let Some((subscription_id, client_public_key)) = orphaned_subscription {
                                let _ = send_daemon_subscription_cleanup(
                                    &outgoing_tx,
                                    &relay_request_counter,
                                    subscription_id,
                                    client_public_key,
                                );
                            }
                            if let Some((client_sender, client_request_id)) = client_target {
                                deliver(
                                    &client_sender,
                                    &RelayEnvelope::ClientResponse {
                                        request_id: client_request_id,
                                        encrypted_response,
                                        error,
                                    },
                                );
                            }
                        }
                        RelayEnvelope::DaemonIncomingPeerResponse {
                            relay_request_id,
                            encrypted_response,
                            error,
                        } => {
                            let Some(current_daemon_key) = registered_daemon_key.as_ref() else {
                                send_close(
                                    &outgoing_tx,
                                    "daemon must register before sending peer responses"
                                        .to_string(),
                                );
                                break;
                            };
                            let encrypted = encrypted_response.as_ref().map(peer_replies::OpaquePayload::from);
                            peer_replies::forward(
                                &routes, current_daemon_key, &relay_request_id,
                                encrypted.as_ref(), error.as_ref(),
                            );
                        }
                        RelayEnvelope::DaemonDisplayTunnelRegister { registration } => {
                            let Some(current_daemon_key) = registered_daemon_key.clone() else {
                                send_close(
                                    &outgoing_tx,
                                    "daemon must register before display tunnel registration"
                                        .to_string(),
                                );
                                break;
                            };
                            let tunnel_id = registration.tunnel_id.clone();
                            let expires_at_ms = registration.expires_at_ms;
                            let error = if tunnel_id.trim().is_empty() {
                                Some(relay_error(
                                    "invalid_display_tunnel",
                                    "display tunnel id must not be empty",
                                    false,
                                ))
                            } else if expires_at_ms <= current_unix_ms() {
                                Some(relay_error(
                                    "display_tunnel_expired",
                                    "display tunnel expiry must be in the future",
                                    false,
                                ))
                            } else {
                                let mut guard = registry.write().await;
                                guard.prune_expired_display_tunnels(current_unix_ms());
                                if guard.register_display_tunnel(
                                    current_daemon_key,
                                    tunnel_id.clone(),
                                    expires_at_ms,
                                    registration.capabilities,
                                ) {
                                    None
                                } else {
                                    Some(relay_error("display_tunnel_conflict", "display tunnel belongs to another daemon", false))
                                }
                            };
                            send_envelope(
                                &outgoing_tx,
                                &RelayEnvelope::DaemonDisplayTunnelRegistered {
                                    tunnel_id,
                                    expires_at_ms,
                                    error,
                                },
                            )?;
                        }
                        RelayEnvelope::DaemonDisplayTunnelRevoke { tunnel_id } => {
                            let Some(current_daemon_key) = registered_daemon_key.clone() else {
                                send_close(
                                    &outgoing_tx,
                                    "daemon must register before display tunnel revocation"
                                        .to_string(),
                                );
                                break;
                            };
                            let mut guard = registry.write().await;
                            guard.prune_expired_display_tunnels(current_unix_ms());
                            if guard
                                .display_tunnel(&tunnel_id, current_unix_ms())
                                .is_some_and(|tunnel| tunnel.daemon_key == current_daemon_key)
                            {
                                guard.revoke_display_tunnel(&tunnel_id);
                            }
                        }
                        RelayEnvelope::DaemonDisplayTunnelResponseStart { response } => {
                            let Some(current_daemon_key) = registered_daemon_key.clone() else {
                                send_close(
                                    &outgoing_tx,
                                    "daemon must register before display tunnel responses"
                                        .to_string(),
                                );
                                break;
                            };
                            try_forward_display_stream_event(
                                &registry,
                                &outgoing_tx,
                                &current_daemon_key,
                                &response.stream_id,
                                DisplayStreamEvent::ResponseStart {
                                    status: response.status,
                                    headers: response.headers,
                                },
                            )
                            .await;
                        }
                        RelayEnvelope::DaemonDisplayTunnelChunk { chunk } => {
                            let Some(current_daemon_key) = registered_daemon_key.clone() else {
                                send_close(
                                    &outgoing_tx,
                                    "daemon must register before display tunnel chunks".to_string(),
                                );
                                break;
                            };
                            try_forward_display_stream_event(
                                &registry,
                                &outgoing_tx,
                                &current_daemon_key,
                                &chunk.stream_id,
                                DisplayStreamEvent::Chunk {
                                    data: chunk.data,
                                    message_kind: chunk.message_kind,
                                },
                            )
                            .await;
                        }
                        RelayEnvelope::DaemonDisplayTunnelClose { stream_id, error } => {
                            let Some(current_daemon_key) = registered_daemon_key.clone() else {
                                send_close(
                                    &outgoing_tx,
                                    "daemon must register before display tunnel close".to_string(),
                                );
                                break;
                            };
                            close_display_stream_from_daemon(
                                &registry,
                                &current_daemon_key,
                                &stream_id,
                                error,
                            )
                            .await;
                        }
                        RelayEnvelope::DaemonEvent {
                            subscription_id,
                            event_id,
                            encrypted_event,
                        } => {
                            let Some(current_daemon_key) = registered_daemon_key.clone() else {
                                send_close(
                                    &outgoing_tx,
                                    "daemon must register before sending events".to_string(),
                                );
                                break;
                            };
                            route_daemon_event(
                                &registry,
                                &routes,
                                &current_daemon_key,
                                &relay_request_counter,
                                subscription_id,
                                event_id,
                                encrypted_event,
                            )
                            .await;
                        }
                        RelayEnvelope::Close {
                            kernel_reload: reload,
                            ..
                        } => {
                            kernel_reload = reload && registered_daemon_key.is_some();
                            let _ = outgoing_tx.try_send(Message::Close(None));
                            break;
                        }
                        RelayEnvelope::DaemonRegistered
                        | RelayEnvelope::DaemonIceServers { .. }
                        | RelayEnvelope::ClientConnected { .. }
                        | RelayEnvelope::ClientMetadataResponse { .. }
                        | RelayEnvelope::DaemonPeerResponse { .. }
                        | RelayEnvelope::DaemonIncomingPeerRequest { .. }
                        | RelayEnvelope::DaemonIncomingPeerEvent { .. }
                        | RelayEnvelope::DaemonDisplayTunnelRegistered { .. }
                        | RelayEnvelope::DaemonDisplayTunnelOpen { .. }
                        | RelayEnvelope::DaemonDisplayTunnelClientChunk { .. }
                        | RelayEnvelope::DaemonDisplayTunnelClientClose { .. }
                        | RelayEnvelope::ClientResponse { .. }
                        | RelayEnvelope::DaemonRequest { .. }
                        | RelayEnvelope::DaemonSubscribe { .. }
                        | RelayEnvelope::DaemonUnsubscribe { .. }
                        | RelayEnvelope::ClientEvent { .. } => {}
                    }
                }
                Message::Binary(bytes) => {
                    let Some(current_daemon_key) = registered_daemon_key.as_ref().filter(|_| binary_events) else {
                        send_close(&outgoing_tx, "binary events require a negotiated daemon connection".into());
                        break;
                    };
                    route_daemon_binary_event(&registry, &routes, current_daemon_key, &relay_request_counter, &connection_meter, &bytes).await?;
                }
                Message::Ping(payload) => {
                    if control_tx.try_send(Message::Pong(payload)).is_err() {
                        end_reason = "control_queue_full";
                        break;
                    }
                }
                Message::Pong(_) => {}
                Message::Close(frame) => {
                    peer_close_code = frame.as_ref().map(|frame| u16::from(frame.code));
                    end_reason = "peer_closed";
                    let _ = control_tx.try_send(Message::Close(frame));
                    break;
                }
                _ => {}
            }
        }
        Ok(())
    }
    .await;

    // Admission failures happen before a request can carry an error response.
    // Send the existing close envelope so clients do not mistake a refusal for
    // a transient socket loss and retry the same credential until readiness expires.
    if let Err(error) = &connection_result {
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            send_close(&outgoing_tx, error.to_string());
        }
    }

    let queue_stats = outgoing_tx.queue().stats();
    if let Some(turn_service) = turn.as_ref() {
        turn_service.remove_connection(peer_addr);
    }
    let (released, daemon_subscription_cleanups, dropped_client_pending_requests) = remove_peer(
        &registry,
        &routes,
        peer_addr,
        registered_daemon_key.as_ref(),
        &relay_request_counter,
        queue_stats,
    )
    .await;
    let refusal = connection_result
        .as_ref()
        .err()
        .and_then(|error| error.get_ref())
        .and_then(|inner| inner.downcast_ref::<token_refusal::TokenRefusal>());
    // A client that keeps presenting a refused token is named once per window
    // with a count, not once per attempt.
    let refusal_report = refusal.map(|refusal| {
        let counted = REFUSAL_LOG_LIMITER
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .admit(refusal, Instant::now());
        counted.map(|counted| refusal.log_fields(&hello, counted))
    });
    if refusal_report == Some(None) {
        // Counted only; the line for this client kind was logged within the window.
    } else if connection_result.is_err()
        || !matches!(
            end_reason,
            "peer_closed" | "peer_stream_ended" | "message_handling"
        )
        || registered_daemon_key.is_some()
        || !released.is_empty()
        || daemon_subscription_cleanups > 0
        || dropped_client_pending_requests > 0
        || queue_stats.backlog_closed
        || queue_stats.dropped_replies > 0
    {
        relay_log(
            if connection_result.is_err() {
                "warn"
            } else {
                "info"
            },
            "relay_peer_removed",
            json!({
                "peer_addr": peer_addr.to_string(),
                "daemon_key": registered_daemon_key.as_ref().map(daemon_key_log_value),
                "client_request_errors": released.client_errors.len(),
                "daemon_peer_request_errors": released.peer_errors.len(),
                "subscription_closes": released.subscription_senders.len(),
                "display_stream_closes": released.display_stream_senders.len(),
                "daemon_subscription_cleanups": daemon_subscription_cleanups,
                "client_pending_request_drops": dropped_client_pending_requests,
                "error": connection_result.as_ref().err().map(|error| error.to_string()),
                "end_reason": end_reason,
                "peer_close_code": peer_close_code,
                "token_refusal": refusal_report.flatten(),
                "kernel_reload": kernel_reload,
                "queued_bytes_high_water": queue_stats.queued_bytes_high_water,
                "dropped_replies": queue_stats.dropped_replies,
                "backlog_closed": queue_stats.backlog_closed,
            }),
        );
    }
    announce_released_daemon(released, kernel_reload);
    drop(control_tx);
    drop(outgoing_tx);
    if let Some(mut writer_task) = writer_task {
        if tokio::time::timeout(RELAY_WEBSOCKET_CLOSE_TIMEOUT, &mut writer_task)
            .await
            .is_err()
        {
            writer_task.abort();
            let _ = writer_task.await;
        }
    }
    connection_result
}

fn relay_outgoing_queue_capacity() -> usize {
    static CAPACITY: OnceLock<usize> = OnceLock::new();
    *CAPACITY.get_or_init(|| {
        parse_relay_outgoing_queue_capacity(
            std::env::var("CHARIOX_RELAY_OUTGOING_QUEUE_CAPACITY")
                .ok()
                .as_deref(),
        )
    })
}

fn parse_relay_outgoing_queue_capacity(value: Option<&str>) -> usize {
    value
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|capacity| *capacity > 0)
        .unwrap_or(DEFAULT_RELAY_OUTGOING_QUEUE_CAPACITY)
}
