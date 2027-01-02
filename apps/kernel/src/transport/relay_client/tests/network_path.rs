// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1086 (P1): the kernel's relay connection follows the machine's active network. Driven
//! through the connector's real entry points with a network path the test feeds.
use super::super::{
    run_daemon_relay_connector_with_network, run_daemon_relay_connector_with_router,
    run_daemon_relay_connector_with_static_relay_and_network, NetworkPath,
};
use super::support::*;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

fn on(v4: &str) -> NetworkPath {
    NetworkPath {
        v4: Some(v4.parse().unwrap()),
        v6: None,
    }
}

/// A relay that registers every kernel connection and then holds it silently, like a link whose
/// network went away under it: only the kernel can end it before the read timeout.
async fn silent_registering_relay() -> (
    String,
    tokio::sync::mpsc::UnboundedReceiver<()>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let (registered_tx, registered_rx) = tokio::sync::mpsc::unbounded_channel();
    let relay = tokio::spawn(async move {
        let mut peers = tokio::task::JoinSet::new();
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let registered = registered_tx.clone();
            peers.spawn(async move {
                let mut socket = crate::transport::relay_socket_connect::accept_as_relay(stream)
                    .await
                    .unwrap();
                crate::transport::relay_socket_connect::acknowledge_test_registration(&mut socket)
                    .await;
                let _ = registered.send(());
                std::future::pending::<()>().await;
                drop(socket);
            });
        }
    });
    (relay_url, registered_rx, relay)
}

async fn connected_kernel_sees(change: NetworkPath, window: Duration) -> Option<Duration> {
    let (relay_url, mut registered, relay) = silent_registering_relay().await;
    let (path_tx, path_rx) = watch::channel(on("127.0.0.1"));
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let (stop_tx, stop_rx) = watch::channel(false);
    let connector = tokio::spawn(run_daemon_relay_connector_with_static_relay_and_network(
        Arc::new(Mutex::new(app)),
        Arc::new(RwLock::new(RelayClientState::default())),
        stop_rx,
        relay_url,
        "synthetic-test-token".into(),
        path_rx,
    ));
    timeout(Duration::from_secs(5), registered.recv())
        .await
        .expect("the kernel registers first")
        .unwrap();
    path_tx.send(change).unwrap();
    let changed_at = Instant::now();
    let again = timeout(window, registered.recv()).await.ok().flatten();
    let _ = stop_tx.send(true);
    let _ = timeout(Duration::from_secs(5), connector).await;
    relay.abort();
    again.map(|()| changed_at.elapsed())
}

// 1086-C1: back on Wi-Fi at 10:55:40, online at 10:56:40 (Part 4, 12-13). A socket the network moved
// away from is replaced at once, not after the 45 s read timeout.
#[tokio::test(flavor = "multi_thread")]
async fn a_relay_socket_left_behind_by_a_network_change_reconnects_at_once() {
    let reconnected = connected_kernel_sees(on("10.64.0.7"), Duration::from_secs(10)).await;
    let after = reconnected.expect("the kernel reconnects on the new path");
    assert!(
        after < Duration::from_secs(3),
        "reconnected {after:?} after the change"
    );
}

// 1086-C4: no flapping. A path change that leaves the socket's own address in place (here another
// address family appears) is no reason to reconnect.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_that_keeps_the_socket_address_never_reconnects() {
    let unchanged = NetworkPath {
        v4: Some("127.0.0.1".parse().unwrap()),
        v6: Some("2a02:810d::7".parse().unwrap()),
    };
    assert_eq!(
        connected_kernel_sees(unchanged, Duration::from_secs(6)).await,
        None,
        "the kernel reconnected although its socket still sits on the path"
    );
}

/// A Cloud that gives every request the same status and `body(n)`, where n counts relay-token requests.
fn answering_cloud(
    status: &'static str,
    body: impl Fn(usize) -> String + Send + 'static,
) -> (String, Arc<AtomicUsize>, Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let token_requests = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&token_requests);
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let lines = Arc::clone(&seen);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
            let Ok(request) =
                chariox_kernel_base::test_support::http_fixture::read_http_request(&mut stream)
            else {
                continue;
            };
            lines.lock().unwrap().push(
                String::from_utf8_lossy(&request)
                    .lines()
                    .next()
                    .unwrap_or("")
                    .to_string(),
            );
            if request.starts_with(b"POST /relay/token ") {
                counted.fetch_add(1, Ordering::SeqCst);
            }
            let body = body(counted.load(Ordering::SeqCst));
            let response = format!(
                "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = chariox_kernel_base::test_support::http_fixture::write_http_response(
                &mut stream,
                response.as_bytes(),
            );
        }
    });
    (api_url, token_requests, seen)
}

/// A kernel enrolled at `api_url` whose saved relay token has run out.
fn enrolled_config(api_url: &str, relay_url: &str) -> DaemonConfig {
    let mut config = DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        api_url: api_url.to_string(),
        email: "user@example.test".to_string(),
        account_id: "account-1".to_string(),
        user_id: "user-1".to_string(),
        account_slug: "account".to_string(),
        realm_id: "realm-1".to_string(),
        relay_url: relay_url.to_string(),
        issuer_id: "issuer-1".to_string(),
        // A phone that already holds its kernel credential renews at POST /relay/token.
        kernel_credential: Some("kernel-credential".to_string()),
        token_expires_at_ms: Some(1),
        ..crate::config::PersistedCloudRelayProfile::default()
    });
    config.relay_heartbeat_ms = 50;
    config
}

async fn until_count_exceeds(counter: &AtomicUsize, before: usize, window: Duration) -> bool {
    timeout(window, async {
        while counter.load(Ordering::SeqCst) <= before {
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .is_ok()
}

// 1086-C2: "token unusable, retrying the renewal" every 60 s on the hotspot (Part 4). An expired
// token whose renewal is waiting renews at once when the machine moves to another network.
#[tokio::test(flavor = "multi_thread")]
async fn an_expired_cloud_token_renews_at_once_when_the_network_path_changes() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let (api_url, token_requests, seen) = answering_cloud("429 Too Many Requests", |_| {
        r#"{"error":{"code":"rate_limited","message":"Rate limit exceeded, retry in 30 seconds"}}"#
            .into()
    });
    let config = enrolled_config(&api_url, "ws://127.0.0.1:9");
    let (path_tx, path_rx) = watch::channel(on("192.168.1.20"));
    let app = DaemonApp::bootstrap(config).expect("daemon should bootstrap");
    let (stop_tx, stop_rx) = watch::channel(false);
    let connector = tokio::spawn(run_daemon_relay_connector_with_network(
        Arc::new(Mutex::new(app)),
        Arc::new(RwLock::new(RelayClientState::default())),
        stop_rx,
        path_rx,
    ));
    assert!(
        until_count_exceeds(&token_requests, 0, Duration::from_secs(8)).await,
        "the kernel asks Cloud to renew the expired token; Cloud saw {:?}",
        seen.lock().unwrap()
    );
    // Cloud said 30 s: the renewal waits.
    sleep(Duration::from_secs(3)).await;
    let waiting = token_requests.load(Ordering::SeqCst);
    sleep(Duration::from_secs(2)).await;
    assert_eq!(
        token_requests.load(Ordering::SeqCst),
        waiting,
        "the renewal waits while the path stays"
    );
    path_tx.send(on("10.64.0.7")).unwrap();
    let renewed = until_count_exceeds(&token_requests, waiting, Duration::from_secs(3)).await;
    let _ = stop_tx.send(true);
    let _ = timeout(Duration::from_secs(5), connector).await;
    assert!(
        renewed,
        "a network change renews the expired token at once, not after the 30 s wait"
    );
}

fn read_http_post_body(
    stream: &mut std::net::TcpStream,
    stop: &std::sync::atomic::AtomicBool,
) -> Option<(String, Vec<u8>)> {
    let mut raw = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        if let Some(pos) = raw.windows(4).position(|part| part == b"\r\n\r\n") {
            break pos + 4;
        }
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(size) => raw.extend_from_slice(&chunk[..size]),
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return None,
        }
    };
    let header_text = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let request_line = header_text.lines().next().unwrap_or("").to_string();
    let content_length = header_text
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while raw.len() < header_end + content_length {
        if stop.load(Ordering::SeqCst) {
            return None;
        }
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(size) => raw.extend_from_slice(&chunk[..size]),
            Err(err)
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return None,
        }
    }
    Some((
        request_line,
        raw[header_end..header_end + content_length].to_vec(),
    ))
}

fn synthetic_valid_cloud_relay_token(config: &DaemonConfig, expires_at_ms: u64) -> String {
    let header = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#);
    let claims = serde_json::json!({
        "public_key_thumbprint": crate::runtime::terminal_pairings::public_key_thumbprint(
            &config.relay_public_key
        ),
        "machine_id": config.host_machine_id,
        "exp": expires_at_ms / 1_000,
    });
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
    format!("{header}.{payload}.sig")
}

// 1086-C5: after a Wi-Fi <-> LTE switch, the pooled keep-alive Cloud HTTP socket bound to the old
// interface is flushed immediately so post-switch presence publishes dial fresh instead of timing
// out for CLOUD_PRESENCE_REQUEST_TIMEOUT (5 s).
#[tokio::test(flavor = "multi_thread")]
async fn row_1086_network_path_change_flushes_stale_cloud_presence_connection_without_timeout() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    crate::runtime::cloud_api_client::reset_cloud_json_agent();

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let stop_cloud = Arc::new(AtomicBool::new(false));
    let stale_reuses = Arc::new(AtomicUsize::new(0));
    let warmed_conn = Arc::new(AtomicUsize::new(0));
    let presences = Arc::new(std::sync::Mutex::new(Vec::<(usize, bool)>::new()));
    let stop_srv = Arc::clone(&stop_cloud);
    let stale_srv = Arc::clone(&stale_reuses);
    let warmed_srv = Arc::clone(&warmed_conn);
    let presences_srv = Arc::clone(&presences);

    // The first connection that carries POST /kernels/presence answers with keep-alive and then
    // stalls silently on any reuse (matching a dead half-open TCP socket from the old interface).
    // Any subsequent connection answers presence POSTs immediately; unrelated Cloud calls (such as
    // GET /relay/targets) get a closed 200 OK so they never interfere with the pooled socket.
    let cloud_server = std::thread::spawn(move || {
        listener.set_nonblocking(true).unwrap();
        let mut conn_id = 0_usize;
        let mut workers = Vec::new();
        while !stop_srv.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    conn_id += 1;
                    let id = conn_id;
                    let stop = Arc::clone(&stop_srv);
                    let stale = Arc::clone(&stale_srv);
                    let warmed = Arc::clone(&warmed_srv);
                    let seen = Arc::clone(&presences_srv);
                    workers.push(std::thread::spawn(move || {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
                        let ok = r#"{"ok":true}"#;
                        let keep_alive_reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{ok}",
                            ok.len()
                        );
                        let targets = r#"{"targets":[]}"#;
                        let keep_alive_targets_reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{targets}",
                            targets.len()
                        );
                        let close_targets_reply = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{targets}",
                            targets.len()
                        );
                        let mut is_warmed = false;
                        while let Some((line, body)) = read_http_post_body(&mut stream, &stop) {
                            if !line.starts_with("POST /kernels/presence ") {
                                // Unrelated pre-switch Cloud requests (e.g. inventory discovery's
                                // POST /relay/token) may legitimately share the pooled keep-alive
                                // socket before the path switches; keep the socket warm rather than
                                // counting them as a post-switch stale presence reuse.
                                let reply = if is_warmed {
                                    &keep_alive_targets_reply
                                } else {
                                    &close_targets_reply
                                };
                                if stream.write_all(reply.as_bytes()).is_err() || !is_warmed {
                                    break;
                                }
                                continue;
                            }
                            if is_warmed {
                                stale.fetch_add(1, Ordering::SeqCst);
                                while !stop.load(Ordering::SeqCst) {
                                    std::thread::sleep(Duration::from_millis(20));
                                }
                                break;
                            }
                            let online = serde_json::from_slice::<serde_json::Value>(&body)
                                .ok()
                                .and_then(|v| {
                                    v.get("status")
                                        .and_then(|s| s.as_str())
                                        .map(|s| s == "ONLINE")
                                })
                                .unwrap_or(false);
                            seen.lock().unwrap().push((id, online));
                            if stream.write_all(keep_alive_reply.as_bytes()).is_err() {
                                break;
                            }
                            if online
                                && warmed
                                    .compare_exchange(0, id, Ordering::SeqCst, Ordering::SeqCst)
                                    .is_ok()
                            {
                                is_warmed = true;
                            }
                        }
                    }));
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        }
        for worker in workers {
            let _ = worker.join();
        }
    });

    let (relay_url, mut registered, relay) = silent_registering_relay().await;
    let mut config = DaemonConfig::for_tests();
    let expires_at_ms = crate::session::unix_epoch_ms() + 600_000;
    config.relay_url = Some(relay_url.clone());
    config.relay_token = Some(synthetic_valid_cloud_relay_token(&config, expires_at_ms));
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        api_url,
        email: "user@example.test".to_string(),
        account_id: "account-1".to_string(),
        user_id: "user-1".to_string(),
        account_slug: "account".to_string(),
        realm_id: "realm-1".to_string(),
        relay_url: relay_url.clone(),
        issuer_id: "issuer-1".to_string(),
        machine_id: Some(config.host_machine_id.clone()),
        kernel_id: Some(config.daemon_id.clone()),
        kernel_credential: Some("kernel-credential".to_string()),
        kernel_public_key_thumbprint: Some(
            crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key),
        ),
        token_expires_at_ms: Some(expires_at_ms),
        ..crate::config::PersistedCloudRelayProfile::default()
    });
    config.relay_heartbeat_ms = 5_000;

    let (path_tx, path_rx) = watch::channel(on("127.0.0.1"));
    let app = DaemonApp::bootstrap(config).expect("daemon should bootstrap");
    let (stop_tx, stop_rx) = watch::channel(false);
    let connector = tokio::spawn(run_daemon_relay_connector_with_network(
        Arc::new(Mutex::new(app)),
        Arc::new(RwLock::new(RelayClientState::default())),
        stop_rx,
        path_rx,
    ));

    timeout(Duration::from_secs(5), registered.recv())
        .await
        .expect("initial relay registration")
        .unwrap();
    let initial_published = timeout(Duration::from_secs(3), async {
        while warmed_conn.load(Ordering::SeqCst) == 0 {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .is_ok();
    let warmed_id = warmed_conn.load(Ordering::SeqCst);
    assert!(
        initial_published && warmed_id != 0,
        "initial online presence must warm a keep-alive connection: {:?}",
        presences.lock().unwrap()
    );

    // Switch network path: the warmed connection now behaves like a dead socket from the old path.
    path_tx.send(on("10.64.0.7")).unwrap();
    let switched_at = Instant::now();
    timeout(Duration::from_secs(3), registered.recv())
        .await
        .expect("relay reconnects on new path")
        .unwrap();
    let fresh_online = timeout(Duration::from_millis(2_500), async {
        while !presences
            .lock()
            .unwrap()
            .iter()
            .any(|&(conn, online)| conn != warmed_id && online)
        {
            sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .is_ok();
    let elapsed = switched_at.elapsed();

    let _ = stop_tx.send(true);
    let _ = timeout(Duration::from_secs(5), connector).await;
    stop_cloud.store(true, Ordering::SeqCst);
    let _ = cloud_server.join();
    relay.abort();
    crate::runtime::cloud_api_client::reset_cloud_json_agent();

    assert!(
        fresh_online,
        "post-switch online presence must arrive promptly on a fresh TCP connection (elapsed {elapsed:?}, seen {:?}, stale_reuses {})",
        presences.lock().unwrap(),
        stale_reuses.load(Ordering::SeqCst),
    );
    assert_eq!(
        stale_reuses.load(Ordering::SeqCst),
        0,
        "post-switch Cloud presence must not reuse the stale keep-alive socket from the old path"
    );
}

/// A relay that answers each registration as `accepts` says and drops accepted kernels on `drop_kernels`.
async fn deciding_relay(
    accepts: Arc<AtomicBool>,
    drop_kernels: Arc<tokio::sync::Notify>,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_url = format!("ws://{}/", listener.local_addr().unwrap());
    let registrations = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&registrations);
    let relay = tokio::spawn(async move {
        let mut peers = tokio::task::JoinSet::new();
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let (accepts, drop_kernels) = (Arc::clone(&accepts), Arc::clone(&drop_kernels));
            let counted = Arc::clone(&counted);
            peers.spawn(async move {
                let mut socket = crate::transport::relay_socket_connect::accept_as_relay(stream)
                    .await
                    .unwrap();
                // The kernel also asks the relay for other machines, on sockets of their own.
                let Some(Ok(Message::Text(first))) = socket.next().await else {
                    return;
                };
                if !matches!(
                    serde_json::from_str(&first),
                    Ok(RelayEnvelope::DaemonRegister { .. })
                ) {
                    return;
                }
                counted.fetch_add(1, Ordering::SeqCst);
                let accepted = accepts.load(Ordering::SeqCst);
                let answer = if accepted {
                    RelayEnvelope::DaemonRegistered
                } else {
                    RelayEnvelope::Close {
                        reason: "invalid relay token".into(),
                        kernel_reload: false,
                    }
                };
                let answer = serde_json::to_string(&answer).unwrap();
                let _ = socket.send(Message::Text(answer.into())).await;
                if accepted {
                    drop_kernels.notified().await;
                }
            });
        }
    });
    (relay_url, registrations, relay)
}

/// The refusal the kernel shows, with the time until its next attempt.
async fn refusal_and_wait(
    state: &RwLock<RelayClientState>,
    relay_url: &str,
) -> (crate::local::RelayRegistrationRefusal, Duration) {
    let refusal = state
        .read()
        .await
        .registration_refusal(Some(relay_url))
        .expect("the refusal stays visible while the kernel waits");
    let next = refusal.next_retry_at_ms.expect("the next attempt is known");
    let wait = next.saturating_sub(crate::session::unix_epoch_ms());
    (refusal, Duration::from_millis(wait))
}

// Row 1537. Cloud and the relay disagree on the signing key, as between the two steps of an upgrade: the
// relay refuses every new grant. The kernel replaces the grant once and then waits, instead of dialing in
// a loop until Cloud's rate limit shuts it out. It is back within that wait once the relay accepts its
// grants, and a later refusal starts from the short wait again.
#[tokio::test(flavor = "multi_thread")]
async fn a_relay_that_refuses_every_new_grant_is_retried_after_a_pause() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let accepts = Arc::new(AtomicBool::new(false));
    let drop_kernels = Arc::new(tokio::sync::Notify::new());
    let (relay_url, registrations, relay) =
        deciding_relay(Arc::clone(&accepts), Arc::clone(&drop_kernels)).await;
    let mut config = enrolled_config("", &relay_url);
    let audience = relay_url.clone();
    let kernel_key =
        crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    let (api_url, _, seen) = answering_cloud("200 OK", move |issued| {
        let part = |value: serde_json::Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let token = format!(
            "{}.{}.{}",
            part(serde_json::json!({"alg": "EdDSA", "typ": "JWT", "kid": "key-of-cloud"})),
            part(serde_json::json!({
                "aud": audience, "realm_id": "realm-1", "exp": 32_472_144_000_u64, "jti": issued,
                "public_key_thumbprint": kernel_key,
            })),
            URL_SAFE_NO_PAD.encode([0; 64]),
        );
        serde_json::json!({"token": token, "expiresAt": "2999-01-01T00:00:00.000Z"}).to_string()
    });
    config.cloud_relay.as_mut().unwrap().api_url = api_url;
    let app = DaemonApp::bootstrap(config).unwrap();
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (_path_tx, path_rx) = watch::channel(on("127.0.0.1"));
    let (stop_tx, stop_rx) = watch::channel(false);
    let connector = tokio::spawn(run_daemon_relay_connector_with_network(
        Arc::new(Mutex::new(app)),
        Arc::clone(&state),
        stop_rx,
        path_rx,
    ));
    let observe = Duration::from_secs(2);
    let first_step = Duration::from_millis(15_500);

    assert!(
        until_count_exceeds(&registrations, 1, Duration::from_secs(8)).await,
        "the refused grant is replaced at once; Cloud saw {:?}",
        seen.lock().unwrap()
    );
    sleep(observe).await;
    assert_eq!(registrations.load(Ordering::SeqCst), 2, "then it waits");
    let (first, wait) = refusal_and_wait(&state, &relay_url).await;
    assert_eq!(first.reason, "invalid relay token");
    assert!(wait <= first_step, "waits {wait:?}");

    accepts.store(true, Ordering::SeqCst);
    assert!(
        until_count_exceeds(&registrations, 2, wait + observe).await,
        "the kernel is back within the announced wait"
    );
    timeout(observe, async {
        while !state.read().await.connected() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the accepted grant connects the kernel");

    accepts.store(false, Ordering::SeqCst);
    drop_kernels.notify_one();
    assert!(
        until_count_exceeds(&registrations, 4, Duration::from_secs(8)).await,
        "after a good connection a refused grant is replaced at once again"
    );
    sleep(observe).await;
    assert_eq!(registrations.load(Ordering::SeqCst), 5, "then it waits");
    let (second, wait) = refusal_and_wait(&state, &relay_url).await;
    assert!(second.since_ms > first.since_ms);
    assert!(
        wait <= first_step,
        "starts from the short wait, not {wait:?}"
    );

    let _ = stop_tx.send(true);
    let _ = timeout(Duration::from_secs(5), connector).await;
    relay.abort();
}

/// The titles and bodies of the owner's notices about this device.
fn device_notices(router: &CommandRouter) -> Vec<(String, String)> {
    let runtime = router.runtime_state();
    let owner = runtime.provider_account_authority_owner_user_id(&runtime.kernel_owner_user_id());
    runtime
        .durable_state_store()
        .person_inbox_all_notices(&owner, crate::session::unix_epoch_ms())
        .unwrap()
        .into_iter()
        .filter(crate::durable_state::StoredNotice::is_device)
        .map(|notice| (notice.title, notice.body.unwrap_or_default()))
        .collect()
}

// Row 1700. A web older than the kernel issues relay tokens without the relay's address. The kernel cannot
// connect with them and keeps asking; the person reads why and what to do on the device, and the
// words go by themselves once the updated web issues a token the kernel can use.
#[tokio::test(flavor = "multi_thread")]
async fn a_web_older_than_the_kernel_is_told_to_the_person_until_it_is_updated() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let accepts = Arc::new(AtomicBool::new(true));
    let (relay_url, registrations, relay) =
        deciding_relay(accepts, Arc::new(tokio::sync::Notify::new())).await;
    let mut config = enrolled_config("", &relay_url);
    config.relay_url = Some(relay_url.clone());
    config.relay_token = Some("token-that-ran-out".to_string());
    let updated = Arc::new(AtomicBool::new(false));
    let (audience, web_updated) = (relay_url.clone(), Arc::clone(&updated));
    let kernel_key =
        crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    let (api_url, token_requests, _) = answering_cloud("200 OK", move |issued| {
        let part = |value: serde_json::Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let mut claims = serde_json::json!({
            "realm_id": "realm-1", "exp": 32_472_144_000_u64, "jti": issued,
            "public_key_thumbprint": kernel_key,
        });
        if web_updated.load(Ordering::SeqCst) {
            claims["aud"] = audience.clone().into();
        }
        let token = format!(
            "{}.{}.{}",
            part(serde_json::json!({"alg": "EdDSA", "typ": "JWT", "kid": "key-of-cloud"})),
            part(claims),
            URL_SAFE_NO_PAD.encode([0; 64]),
        );
        serde_json::json!({"token": token, "expiresAt": "2999-01-01T00:00:00.000Z"}).to_string()
    });
    config.cloud_relay.as_mut().unwrap().api_url = api_url;
    let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
        Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap())),
        INTERACTIVE_COMMAND_QUEUE_LIMIT,
    ));
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (stop_tx, stop_rx) = watch::channel(false);
    let connector = tokio::spawn(run_daemon_relay_connector_with_router(
        Arc::clone(&router),
        Arc::clone(&state),
        stop_rx,
    ));

    assert!(
        until_count_exceeds(&token_requests, 2, Duration::from_secs(15)).await,
        "the kernel keeps asking the web"
    );
    assert_eq!(registrations.load(Ordering::SeqCst), 0);
    let (refusal, _) = refusal_and_wait(&state, &relay_url).await;
    assert_eq!(refusal.reason, "The web is too old");
    assert_eq!(refusal.next_step, "Update the web to connect");
    assert_eq!(
        device_notices(&router),
        [(
            "No remote connection".to_string(),
            "The web is too old. Update the web to connect.".to_string(),
        )],
        "one notice, however often the kernel asked"
    );

    updated.store(true, Ordering::SeqCst);
    timeout(Duration::from_secs(20), async {
        while !state.read().await.connected() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the updated web connects the kernel without anybody's help");
    assert!(device_notices(&router).is_empty(), "the notice went");
    assert!(state
        .read()
        .await
        .registration_refusal(Some(&relay_url))
        .is_none());

    let _ = stop_tx.send(true);
    let _ = timeout(Duration::from_secs(5), connector).await;
    relay.abort();
}

/// Row 2074: a kernel without a relay rests until one is set, and then connects at once.
#[tokio::test(flavor = "multi_thread")]
async fn row_2074_without_a_relay_the_connector_rests_until_one_is_set() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let (_path_tx, path_rx) = watch::channel(on("127.0.0.1"));
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let settings = app.config_projection_store();
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let mut changes = state.read().await.connection_changes();
    let (stop_tx, stop_rx) = watch::channel(false);
    let connector = tokio::spawn(run_daemon_relay_connector_with_network(
        Arc::new(Mutex::new(app)),
        Arc::clone(&state),
        stop_rx,
        path_rx,
    ));
    sleep(Duration::from_millis(1500)).await;
    changes.borrow_and_update();
    // Every pass without a relay forgets the peer keys it holds: one that stays saw no pass.
    state
        .write()
        .await
        .remember_peer_public_key("worker-1", "public-key-1");
    sleep(Duration::from_millis(2500)).await;
    let passed = state.read().await.peer_public_key("worker-1").is_none();
    let told = changes.has_changed().unwrap();

    let (relay_url, mut registered, relay) = silent_registering_relay().await;
    let mut config = settings.snapshot();
    config.relay_url = Some(relay_url);
    config.relay_token = Some("synthetic-test-token".into());
    settings.update(config);
    let connected = timeout(Duration::from_secs(5), registered.recv()).await;
    let _ = stop_tx.send(true);
    let stopped = timeout(Duration::from_secs(5), connector).await;
    relay.abort();
    assert!(
        matches!(connected, Ok(Some(()))),
        "a relay that is set connects at once"
    );
    assert!(stopped.is_ok(), "the connector stops");
    assert!(!passed, "nothing changed, yet the connector passed again");
    assert!(!told, "the link was told although it stayed as it was");
}

/// Row 2074: a resting connector still stops at once.
#[tokio::test(flavor = "multi_thread")]
async fn row_2074_a_resting_connector_stops_at_once() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let (_path_tx, path_rx) = watch::channel(on("127.0.0.1"));
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let (stop_tx, stop_rx) = watch::channel(false);
    let connector = tokio::spawn(run_daemon_relay_connector_with_network(
        Arc::new(Mutex::new(app)),
        Arc::new(RwLock::new(RelayClientState::default())),
        stop_rx,
        path_rx,
    ));
    sleep(Duration::from_millis(1500)).await;
    stop_tx.send(true).unwrap();
    assert!(timeout(Duration::from_secs(1), connector).await.is_ok());
}

/// Row 2138: changing relay settings while paused in drop backoff ends the wait at once and
/// resets the backoff, while unrelated daemon config updates leave the backoff intact.
#[tokio::test(flavor = "multi_thread")]
async fn row_2138_relay_settings_change_ends_drop_backoff_at_once() {
    let _relay_test_guard = relay_client_test_guard().await;
    let _home = RelayTestHome::new();
    let (_path_tx, path_rx) = watch::channel(on("127.0.0.1"));

    // Relay 1 acknowledges registration and immediately closes, driving DropBackoff past 8 s
    // after four short links (~1 s + 2 s + 4 s -> >= 8 s pause).
    let flaky_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let flaky_url = format!("ws://{}", flaky_listener.local_addr().unwrap());
    let (flaky_tx, mut flaky_rx) = tokio::sync::mpsc::unbounded_channel();
    let flaky_relay = tokio::spawn(async move {
        let mut peers = tokio::task::JoinSet::new();
        loop {
            let Ok((stream, _)) = flaky_listener.accept().await else {
                break;
            };
            let dropped = flaky_tx.clone();
            peers.spawn(async move {
                let Ok(mut socket) =
                    crate::transport::relay_socket_connect::accept_as_relay(stream).await
                else {
                    return;
                };
                crate::transport::relay_socket_connect::acknowledge_test_registration(&mut socket)
                    .await;
                let _ = socket.close(None).await;
                let _ = dropped.send(());
            });
        }
    });

    let mut initial = DaemonConfig::for_tests();
    initial.relay_url = Some(flaky_url);
    initial.relay_token = Some("flaky-token".into());
    let app = DaemonApp::bootstrap(initial).unwrap();
    let settings = app.config_projection_store();
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (stop_tx, stop_rx) = watch::channel(false);
    let connector = tokio::spawn(run_daemon_relay_connector_with_network(
        Arc::new(Mutex::new(app)),
        Arc::clone(&state),
        stop_rx,
        path_rx,
    ));

    // Wait for four short links so DropBackoff is at >= 8 s.
    for attempt in 1..=4 {
        timeout(Duration::from_secs(12), flaky_rx.recv())
            .await
            .unwrap_or_else(|_| panic!("flaky drop #{attempt} did not arrive"))
            .expect("flaky relay channel stayed open");
    }
    sleep(Duration::from_millis(250)).await;

    // An unrelated daemon config update must NOT cut drop backoff short.
    let mut unrelated = settings.snapshot();
    unrelated.cloud_store_url = Some("https://unrelated.example.test".into());
    settings.update(unrelated);
    assert!(
        timeout(Duration::from_millis(500), flaky_rx.recv())
            .await
            .is_err(),
        "unrelated config update must not end drop backoff"
    );

    // Changing relay settings during the >= 8 s pause must connect to Relay 2 at once.
    // Relay 2 closes its first link to prove DropBackoff was reset (Drop 1 ~1 s, not Drop 5 >= 16 s)
    // and holds the second link open.
    let healthy_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let healthy_url = format!("ws://{}", healthy_listener.local_addr().unwrap());
    let (healthy_tx, mut healthy_rx) = tokio::sync::mpsc::unbounded_channel();
    let healthy_relay = tokio::spawn(async move {
        let mut peers = tokio::task::JoinSet::new();
        let mut count = 0usize;
        loop {
            let Ok((stream, _)) = healthy_listener.accept().await else {
                break;
            };
            count += 1;
            let registered = healthy_tx.clone();
            let close_immediately = count == 1;
            peers.spawn(async move {
                let Ok(mut socket) =
                    crate::transport::relay_socket_connect::accept_as_relay(stream).await
                else {
                    return;
                };
                crate::transport::relay_socket_connect::acknowledge_test_registration(&mut socket)
                    .await;
                let _ = registered.send(count);
                if close_immediately {
                    let _ = socket.close(None).await;
                } else {
                    std::future::pending::<()>().await;
                }
                drop(socket);
            });
        }
    });

    let mut updated = settings.snapshot();
    updated.relay_url = Some(healthy_url.clone());
    updated.relay_token = Some("healthy-token".into());
    settings.update(updated);

    let first_connect = timeout(Duration::from_secs(3), healthy_rx.recv()).await;
    let second_connect = if matches!(first_connect, Ok(Some(1))) {
        timeout(Duration::from_secs(4), healthy_rx.recv())
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let _ = stop_tx.send(true);
    let stopped = timeout(Duration::from_secs(5), connector).await;
    flaky_relay.abort();
    healthy_relay.abort();

    assert!(
        matches!(first_connect, Ok(Some(1))),
        "Row 2138: relay settings change during >= 8 s drop backoff must connect within 3 s"
    );
    assert_eq!(
        second_connect,
        Some(2),
        "Row 2138: drop backoff must reset on relay settings change (Drop 1 ~1 s, not Drop 5 >= 16 s)"
    );
    assert!(stopped.is_ok(), "the connector stops cleanly");
}
