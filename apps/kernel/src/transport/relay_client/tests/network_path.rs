//! Row 1086 (P1): the kernel's relay connection follows the machine's active network. Driven
//! through the connector's real entry points with a network path the test feeds.
use super::super::{
    run_daemon_relay_connector_with_network,
    run_daemon_relay_connector_with_static_relay_and_network, NetworkPath,
};
use super::support::*;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};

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

/// A Cloud that answers every relay-token request with a rate limit naming a 30 s retry, and counts them.
fn rate_limiting_cloud() -> (String, Arc<AtomicUsize>, Arc<std::sync::Mutex<Vec<String>>>) {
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
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            while !request.windows(4).any(|part| part == b"\r\n\r\n") {
                match stream.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(size) => request.extend_from_slice(&chunk[..size]),
                }
            }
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
            let body = r#"{"error":{"code":"rate_limited","message":"Rate limit exceeded, retry in 30 seconds"}}"#;
            let _ = write!(stream, "HTTP/1.1 429 Too Many Requests\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
        }
    });
    (api_url, token_requests, seen)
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
    let (api_url, token_requests, seen) = rate_limiting_cloud();
    let mut config = DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        api_url: api_url.clone(),
        email: "user@example.test".to_string(),
        account_id: "account-1".to_string(),
        user_id: "user-1".to_string(),
        account_slug: "account".to_string(),
        realm_id: "realm-1".to_string(),
        relay_url: "ws://127.0.0.1:9".to_string(),
        issuer_id: "issuer-1".to_string(),
        // A phone that already holds its kernel credential renews at POST /relay/token.
        kernel_credential: Some("kernel-credential".to_string()),
        token_expires_at_ms: Some(1),
        ..crate::config::PersistedCloudRelayProfile::default()
    });
    config.relay_heartbeat_ms = 50;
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
    use base64::Engine as _;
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
    use std::sync::atomic::AtomicBool;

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
