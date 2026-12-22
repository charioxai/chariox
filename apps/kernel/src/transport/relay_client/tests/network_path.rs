//! Row 1086 (P1): the kernel's relay connection follows the machine's active network. Driven
//! through the connector's real entry points with a network path the test feeds.
use super::super::{
    run_daemon_relay_connector_with_network,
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
            let body = body(counted.load(Ordering::SeqCst));
            let _ = write!(stream, "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len());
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
