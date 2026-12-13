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
