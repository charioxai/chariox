// SPDX-License-Identifier: AGPL-3.0-only

//! Unified same-machine loopback HTTP + WebSocket admission and mutual key-proof handshake.
//!
//! One `127.0.0.1:<port>` listener serves both:
//! - Mode A (local OS-user self-origin `http://127.0.0.1:<port>`): static UI + `/v1/local-ui/*` +
//!   `/v1/browser` WebSocket authenticated by `chariox_local_ui_session` cookie and single-use WS nonce.
//! - Mode B (paired Control Plane origin, `#916`): `/v1/browser` WebSocket authenticated by a
//!   relay-minted 30 s grant.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::net::SocketAddr;

use bytes::Bytes;
use futures_util::{Sink, Stream};
use http_body_util::Full;
use hyper::body::Incoming;
use hyper::header::{HeaderValue, CONNECTION, HOST, ORIGIN, UPGRADE};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::Semaphore;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::WebSocketStream;

use super::super::daemon_requests::request_limits::MAX_MESSAGE_BYTES;
use super::*;

const HANDSHAKE_DEADLINE: Duration = Duration::from_secs(5);
const MAX_HANDSHAKE_FRAME_BYTES: usize = 16 * 1024;
pub(super) const MAX_PENDING_HANDSHAKES: usize = 8;
const MAX_PENDING_HTTP_CONNS: usize = 64;
const MAX_SESSIONS: usize = 32;
const FORWARDING_HEADERS: [&str; 5] = [
    "forwarded",
    "x-forwarded-for",
    "x-forwarded-host",
    "x-forwarded-proto",
    "x-real-ip",
];

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum ServerHandshakeFrame<'a> {
    LocalChallenge {
        kernel_id: &'a str,
        endpoint_epoch: &'a str,
        challenge: &'a str,
    },
    LocalConnected {
        daemon_public_key: String,
        proof: EncryptedRelayPayload,
    },
    Close {
        reason: &'a str,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum ClientHandshakeFrame {
    LocalConnect { proof: EncryptedRelayPayload },
}

/// Encrypted from the browser key to the kernel key.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientProof {
    grant: String,
    challenge: String,
    origin: String,
    kernel_id: String,
    endpoint_epoch: String,
}

/// Encrypted from the kernel key to the browser key: only the holder of the
/// pinned kernel key can learn the grant and answer with it.
#[derive(Debug, Serialize)]
struct KernelProof<'a> {
    grant: &'a str,
    challenge: &'a str,
}

enum WsAdmissionMode {
    LocalUi {
        state: Arc<local_ui::LocalUiState>,
        session_cookie: String,
        origin: String,
    },
    PairedOrigin {
        origin: String,
    },
}

// MP-08/MP-11: hold the service weakly until a listener binds. It owns the
// sender, so a strong reference would keep the router (and its durable-state
// fence) alive after the kernel drops the service without a shutdown signal.
pub(super) async fn run_when_bound(
    direct: std::sync::Weak<LocalBrowserDirect>,
    mut bound: mpsc::UnboundedReceiver<(TcpListener, LocalBrowserEndpoint)>,
) {
    let Some(mut shutdown) = direct.upgrade().map(|direct| direct.shutdown.clone()) else {
        return;
    };
    let (listener, endpoint) = tokio::select! {
        _ = shutdown.changed() => return,
        bound = bound.recv() => match bound {
            Some(bound) => bound,
            None => return,
        },
    };
    let Some(direct) = direct.upgrade() else {
        return;
    };
    run_listener(direct, listener, endpoint).await;
}

async fn run_listener(
    direct: Arc<LocalBrowserDirect>,
    listener: TcpListener,
    endpoint: LocalBrowserEndpoint,
) {
    let mut pending_conns = VecDeque::<tokio::task::AbortHandle>::new();
    let sessions = Arc::new(Semaphore::new(MAX_SESSIONS));
    let health = direct.router.transport_health_store();
    let mut shutdown = direct.shutdown.clone();
    loop {
        let (stream, peer) = tokio::select! {
            _ = shutdown.changed() => return,
            accepted = crate::transport::listener_admission::accept_with_backoff(
                &listener, &health, "local browser websocket",
            ) => accepted,
        };
        if *shutdown.borrow() {
            return;
        }
        // Idle local connections cannot pin the endpoint: at capacity the
        // oldest pending HTTP/handshake connection makes room for the newest.
        pending_conns.retain(|handle| !handle.is_finished());
        let cap = if direct.local_ui_state().is_some() {
            MAX_PENDING_HTTP_CONNS
        } else {
            MAX_PENDING_HANDSHAKES
        };
        while pending_conns.len() >= cap {
            if let Some(oldest) = pending_conns.pop_front() {
                oldest.abort();
            } else {
                break;
            }
        }
        let direct = Arc::clone(&direct);
        let endpoint = endpoint.clone();
        let sessions = Arc::clone(&sessions);
        let conn = tokio::spawn(async move {
            let io = TokioIo::new(stream);
            let service = service_fn(move |req: Request<Incoming>| {
                let direct = Arc::clone(&direct);
                let endpoint = endpoint.clone();
                let sessions = Arc::clone(&sessions);
                async move {
                    Ok::<_, Infallible>(
                        handle_http_request(direct, endpoint, sessions, peer, req).await,
                    )
                }
            });
            let _ = http1::Builder::new()
                .timer(hyper_util::rt::TokioTimer::new())
                .header_read_timeout(HANDSHAKE_DEADLINE)
                .half_close(true)
                .keep_alive(true)
                .serve_connection(io, service)
                .with_upgrades()
                .await;
        });
        pending_conns.push_back(conn.abort_handle());
    }
}

async fn handle_http_request(
    direct: Arc<LocalBrowserDirect>,
    endpoint: LocalBrowserEndpoint,
    sessions: Arc<Semaphore>,
    peer: SocketAddr,
    req: Request<Incoming>,
) -> Response<Full<Bytes>> {
    if !peer.ip().is_loopback() {
        refuse(peer, "local browser peer is not loopback");
        return local_ui::plain_response(StatusCode::FORBIDDEN, "Forbidden");
    }
    let expected_host = format!("127.0.0.1:{}", endpoint.port);
    if let Err(reason) = check_loopback_host_and_proxy(&req, &expected_host) {
        refuse(peer, reason);
        return local_ui::plain_response(StatusCode::FORBIDDEN, "Forbidden");
    }
    if is_websocket_upgrade_attempt(&req) {
        return handle_websocket_upgrade(direct, endpoint, sessions, peer, req);
    }
    if let Some(local_ui_state) = direct.local_ui_state() {
        return local_ui::handle_http(&direct, &local_ui_state, peer, req).await;
    }
    refuse(peer, "local browser path is not admitted");
    local_ui::plain_response(StatusCode::FORBIDDEN, "Forbidden")
}

fn check_loopback_host_and_proxy(
    req: &Request<Incoming>,
    expected_host: &str,
) -> Result<(), &'static str> {
    let headers = req.headers();
    let mut hosts = headers.get_all(HOST).iter();
    if hosts.next().and_then(|host| host.to_str().ok()) != Some(expected_host)
        || hosts.next().is_some()
    {
        return Err("local browser host is not the literal loopback endpoint");
    }
    if FORWARDING_HEADERS
        .iter()
        .any(|name| headers.contains_key(*name))
    {
        return Err("local browser upgrade carried proxy headers");
    }
    Ok(())
}

fn is_websocket_upgrade_attempt(req: &Request<Incoming>) -> bool {
    req.headers().contains_key(UPGRADE) || req.headers().contains_key("sec-websocket-key")
}

fn handle_websocket_upgrade(
    direct: Arc<LocalBrowserDirect>,
    endpoint: LocalBrowserEndpoint,
    sessions: Arc<Semaphore>,
    peer: SocketAddr,
    req: Request<Incoming>,
) -> Response<Full<Bytes>> {
    if req.method() != Method::GET
        || req.uri().path() != LOCAL_BROWSER_PATH
        || req.uri().query().is_some()
    {
        refuse(peer, "local browser path is not admitted");
        return local_ui::plain_response(StatusCode::FORBIDDEN, "Forbidden");
    }
    let is_ws = req
        .headers()
        .get(UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let has_connection_upgrade = req
        .headers()
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| {
            v.split(',')
                .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade"))
        });
    let Some(ws_key) = req
        .headers()
        .get("sec-websocket-key")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
    else {
        refuse(peer, "local browser upgrade failed");
        return local_ui::plain_response(StatusCode::BAD_REQUEST, "missing Sec-WebSocket-Key");
    };
    if !is_ws || !has_connection_upgrade {
        refuse(peer, "local browser upgrade failed");
        return local_ui::plain_response(StatusCode::BAD_REQUEST, "expected WebSocket upgrade");
    }
    let mut origins = req.headers().get_all(ORIGIN).iter();
    let Some(origin) = origins.next().and_then(|v| v.to_str().ok()) else {
        refuse(peer, "local browser origin is not admitted");
        return local_ui::plain_response(StatusCode::FORBIDDEN, "Forbidden");
    };
    if origins.next().is_some() {
        refuse(peer, "local browser origin is duplicated");
        return local_ui::plain_response(StatusCode::FORBIDDEN, "Forbidden");
    }
    let origin = origin.to_owned();

    let mode = if let Some(local_ui_state) = direct
        .local_ui_state()
        .filter(|state| state.origin() == origin)
    {
        let Some(session_cookie) = local_ui_state.validate_session_cookie(&req) else {
            refuse(peer, "local ui session cookie missing or invalid");
            return local_ui::plain_response(StatusCode::FORBIDDEN, "Forbidden");
        };
        WsAdmissionMode::LocalUi {
            state: local_ui_state,
            session_cookie,
            origin,
        }
    } else if direct
        .authority
        .borrow()
        .as_ref()
        .is_some_and(|authority| authority.origin == origin)
    {
        WsAdmissionMode::PairedOrigin { origin }
    } else {
        refuse(peer, "local browser origin is not admitted");
        return local_ui::plain_response(StatusCode::FORBIDDEN, "Forbidden");
    };

    let Ok(permit) = sessions.try_acquire_owned() else {
        refuse(peer, "local browser endpoint is at capacity");
        return local_ui::plain_response(StatusCode::SERVICE_UNAVAILABLE, "at capacity");
    };

    let accept_key = derive_accept_key(ws_key.as_bytes());
    let on_upgrade = hyper::upgrade::on(req);
    tokio::spawn(async move {
        let upgraded = match timeout(HANDSHAKE_DEADLINE, on_upgrade).await {
            Ok(Ok(upgraded)) => upgraded,
            Ok(Err(_)) => {
                refuse(peer, "local browser upgrade failed");
                drop(permit);
                return;
            }
            Err(_) => {
                refuse(peer, "local browser handshake timed out");
                drop(permit);
                return;
            }
        };
        let mut config = WebSocketConfig::default();
        // Match the relay carrier so oversized requests reach the common length-only
        // refusal without closing the session. Abusive declared lengths still fail
        // before reading bodies; authentication retains its smaller handshake bound.
        config.max_message_size = Some(MAX_MESSAGE_BYTES);
        config.max_frame_size = Some(MAX_MESSAGE_BYTES);
        let mut socket =
            WebSocketStream::from_raw_socket(TokioIo::new(upgraded), Role::Server, Some(config))
                .await;
        let admitted = timeout(HANDSHAKE_DEADLINE, async {
            match mode {
                WsAdmissionMode::LocalUi {
                    state,
                    session_cookie,
                    origin,
                } => {
                    handshake_with_redeemer(
                        &direct,
                        &endpoint.epoch,
                        &mut socket,
                        &origin,
                        None,
                        |grant_id, thumbprint| {
                            state.redeem_ws_nonce(&direct, grant_id, &session_cookie, thumbprint)
                        },
                    )
                    .await
                }
                WsAdmissionMode::PairedOrigin { origin } => {
                    handshake(&direct, &endpoint.epoch, &mut socket, &origin, None).await
                }
            }
        })
        .await
        .unwrap_or(Err("local browser handshake timed out"));
        match admitted {
            Ok(lease) => {
                session::run(socket, lease, None).await;
            }
            Err(reason) => refuse(peer, reason),
        }
        drop(permit);
    });

    Response::builder()
        .status(StatusCode::SWITCHING_PROTOCOLS)
        .header(UPGRADE, HeaderValue::from_static("websocket"))
        .header(CONNECTION, HeaderValue::from_static("Upgrade"))
        .header("sec-websocket-accept", accept_key)
        .body(Full::new(Bytes::new()))
        .expect("websocket upgrade response")
}

/// The grant/key handshake shared by every direct carrier: challenge, the
/// browser's proof under its key, then the kernel's proof. A carrier set up
/// for one grant (a WebRTC offer) admits only that grant.
pub(super) async fn handshake<S, E>(
    direct: &Arc<LocalBrowserDirect>,
    epoch: &str,
    socket: &mut S,
    origin: &str,
    expected_grant: Option<&str>,
) -> Result<super::leases::ActiveLease, &'static str>
where
    S: Stream<Item = Result<Message, E>> + Sink<Message> + Unpin,
{
    handshake_with_redeemer(
        direct,
        epoch,
        socket,
        origin,
        expected_grant,
        |grant_id, thumbprint| {
            let grant = direct.redeem_grant(grant_id, thumbprint)?;
            if grant.authority.origin != origin {
                return Err("local browser grant was issued for another origin");
            }
            Ok(grant)
        },
    )
    .await
}

async fn handshake_with_redeemer<S, E, F>(
    direct: &Arc<LocalBrowserDirect>,
    epoch: &str,
    socket: &mut S,
    origin: &str,
    expected_grant: Option<&str>,
    redeem: F,
) -> Result<super::leases::ActiveLease, &'static str>
where
    S: Stream<Item = Result<Message, E>> + Sink<Message> + Unpin,
    F: FnOnce(&str, &str) -> Result<LocalBrowserGrant, &'static str>,
{
    let kernel_id = direct.router.relay_daemon_id();
    let challenge = random_token();
    send_frame(
        socket,
        &ServerHandshakeFrame::LocalChallenge {
            kernel_id: &kernel_id,
            endpoint_epoch: epoch,
            challenge: &challenge,
        },
    )
    .await?;
    let result = verify_connect(
        direct,
        epoch,
        socket,
        &kernel_id,
        &challenge,
        origin,
        expected_grant,
        redeem,
    )
    .await;
    match result {
        Ok((grant, proof)) => {
            let lease = direct.activate_lease(grant);
            send_frame(
                socket,
                &ServerHandshakeFrame::LocalConnected {
                    daemon_public_key: direct.router.relay_config_snapshot().relay_public_key,
                    proof,
                },
            )
            .await?;
            Ok(lease)
        }
        Err(reason) => {
            let _ = send_frame(socket, &ServerHandshakeFrame::Close { reason }).await;
            let _ = socket.close().await;
            Err(reason)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn verify_connect<S, E, F>(
    direct: &LocalBrowserDirect,
    epoch: &str,
    socket: &mut S,
    kernel_id: &str,
    challenge: &str,
    origin: &str,
    expected_grant: Option<&str>,
    redeem: F,
) -> Result<(LocalBrowserGrant, EncryptedRelayPayload), &'static str>
where
    S: Stream<Item = Result<Message, E>> + Unpin,
    F: FnOnce(&str, &str) -> Result<LocalBrowserGrant, &'static str>,
{
    let payload = loop {
        match socket.next().await {
            Some(Ok(Message::Text(text))) => break text,
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            _ => return Err("local browser closed before authenticating"),
        }
    };
    if payload.len() > MAX_HANDSHAKE_FRAME_BYTES {
        return Err("local browser handshake frame is too large");
    }
    let ClientHandshakeFrame::LocalConnect { proof } =
        serde_json::from_str(&payload).map_err(|_| "local browser handshake frame is invalid")?;
    let decrypted =
        relay_crypto::decrypt_payload_for_private_key(&direct.router.relay_private_key(), &proof)
            .map_err(|_| "local browser proof is not for this kernel key")?;
    let claimed: ClientProof = serde_json::from_slice(&decrypted.plaintext)
        .map_err(|_| "local browser proof is invalid")?;
    if claimed.challenge != challenge
        || claimed.kernel_id != kernel_id
        || claimed.endpoint_epoch != epoch
        || claimed.origin != origin
    {
        return Err("local browser proof is not bound to this connection");
    }
    let thumbprint =
        crate::runtime::terminal_pairings::public_key_thumbprint(&decrypted.sender_public_key);
    if expected_grant.is_some_and(|expected| expected != claimed.grant) {
        return Err("direct grant belongs to another connection");
    }
    let grant = redeem(&claimed.grant, &thumbprint)?;
    let kernel_proof = serde_json::to_vec(&KernelProof {
        grant: &claimed.grant,
        challenge,
    })
    .map_err(|_| "local browser proof could not be encoded")?;
    let proof = relay_crypto::encrypt_payload_for_peer(
        &direct.router.relay_private_key(),
        &decrypted.sender_public_key,
        &kernel_proof,
    )
    .map_err(|_| "local browser proof could not be encrypted")?;
    Ok((grant, proof))
}

async fn send_frame<S>(socket: &mut S, frame: &ServerHandshakeFrame<'_>) -> Result<(), &'static str>
where
    S: Sink<Message> + Unpin,
{
    let text =
        serde_json::to_string(frame).map_err(|_| "local browser frame could not be encoded")?;
    socket
        .send(Message::Text(text.into()))
        .await
        .map_err(|_| "local browser closed during handshake")
}

fn refuse(peer: SocketAddr, reason: &'static str) {
    crate::logging::warn_with_fields(
        "daemon.local_browser",
        "local browser connection refused",
        serde_json::json!({"peer": peer.to_string(), "reason": reason}),
    );
}
