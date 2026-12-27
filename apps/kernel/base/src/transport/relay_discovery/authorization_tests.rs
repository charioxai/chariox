//! MP-08/MP-10/MP-11: metadata discovery must never borrow a machine runtime grant.

use super::*;
use crate::config::PersistedCloudRelayProfile;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;

async fn metadata_issuer(status: u16) -> (String, tokio::task::JoinHandle<Value>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut chunk = [0_u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0);
            request.extend_from_slice(&chunk[..n]);
            assert!(request.len() <= 16 * 1024);
            if let Some(end) = request.windows(4).position(|p| p == b"\r\n\r\n") {
                break end + 4;
            }
        };
        let headers = String::from_utf8_lossy(&request[..header_end]);
        assert!(headers.starts_with("POST /relay/token HTTP/1.1\r\n"));
        let length: usize = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse().unwrap())
            })
            .unwrap();
        while request.len() < header_end + length {
            let n = stream.read(&mut chunk).await.unwrap();
            assert!(n > 0);
            request.extend_from_slice(&chunk[..n]);
            assert!(request.len() <= 16 * 1024);
        }
        let body = serde_json::from_slice(&request[header_end..header_end + length]).unwrap();
        let response = if status == 200 {
            r#"{"token":"synthetic-metadata-grant","expiresAt":"2030-01-01T00:00:00Z"}"#
        } else {
            r#"{"error":"synthetic metadata issuance denied"}"#
        };
        let reason = if status == 200 { "OK" } else { "Forbidden" };
        let reply = format!("HTTP/1.1 {status} {reason}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{response}", response.len());
        stream.write_all(reply.as_bytes()).await.unwrap();
        body
    });
    (url, server)
}

async fn metadata_relay(
    query: &RelayMetadataQuery,
    expected_token: &str,
) -> (String, tokio::task::JoinHandle<bool>, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let expected = serde_json::to_value(query).unwrap();
    let expected_token = expected_token.to_string();
    let accepted = Arc::new(AtomicBool::new(false));
    let server_accepted = accepted.clone();
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        server_accepted.store(true, Ordering::Release);
        let mut socket = accept_async(stream).await.unwrap();
        let Some(Ok(Message::Text(text))) = socket.next().await else {
            panic!("metadata request missing");
        };
        let RelayEnvelope::ClientMetadataRequest {
            request_id,
            auth_token,
            query,
        } = serde_json::from_str(&text).unwrap()
        else {
            panic!("metadata request envelope missing");
        };
        assert_eq!(serde_json::to_value(query).unwrap(), expected);
        let scoped = auth_token == expected_token;
        socket
            .send(Message::Text(
                serde_json::to_string(&RelayEnvelope::ClientMetadataResponse {
                    request_id,
                    machines: Some(Vec::new()),
                    kernels: Some(Vec::new()),
                    kernel: None,
                    error: None,
                })
                .unwrap()
                .into(),
            ))
            .await
            .unwrap();
        let _ = timeout(Duration::from_secs(1), socket.next()).await;
        scoped
    });
    (url, server, accepted)
}

fn hosted_config(api_url: String, relay_url: String) -> DaemonConfig {
    let mut config = DaemonConfig::for_tests();
    config.relay_url = Some(relay_url.clone());
    config.relay_token = Some("synthetic-machine-runtime-grant".into());
    config.relay_request_timeout_ms = 1_000;
    config.cloud_relay = Some(PersistedCloudRelayProfile {
        api_url,
        relay_url,
        account_id: "account-fixture".into(),
        user_id: "user-fixture".into(),
        realm_id: "realm-fixture".into(),
        machine_id: Some("machine-fixture".into()),
        machine_credential: Some("synthetic-machine-credential".into()),
        cloud_session_token: Some("synthetic-session".into()),
        ..Default::default()
    });
    config
}

async fn require_scoped_metadata_grant(query: RelayMetadataQuery) {
    let (api_url, issuer) = metadata_issuer(200).await;
    let (relay_url, relay, _) = metadata_relay(&query, "synthetic-metadata-grant").await;
    let config = hosted_config(api_url, relay_url);
    let original_profile = config.cloud_relay.clone();
    query_relay_once(&config, None, query).await.unwrap();
    assert!(
        relay.await.unwrap(),
        "hosted metadata used the machine runtime grant"
    );
    let body = issuer.await.unwrap();
    assert_eq!(
        body["subject"],
        format!("relay-inventory:{}", config.daemon_id)
    );
    assert_eq!(body["subjectKind"], "client");
    assert_eq!(body["allowedActions"], json!(["client.metadata.read"]));
    assert_eq!(body["machineId"], "machine-fixture");
    assert_eq!(body["realmId"], "realm-fixture");
    assert_eq!(body["machineCredential"], "synthetic-machine-credential");
    assert!(body.get("sessionToken").is_none());
    assert_eq!(
        config.relay_token.as_deref(),
        Some("synthetic-machine-runtime-grant")
    );
    assert_eq!(config.cloud_relay, original_profile);
}

#[tokio::test]
async fn fresh_metadata_queries_use_the_client_metadata_grant() {
    eprintln!("case fresh_machine_query_uses_client_metadata_grant");
    require_scoped_metadata_grant(RelayMetadataQuery::ListLiveMachines).await;
    eprintln!("case fresh_kernel_directory_query_uses_client_metadata_grant");
    require_scoped_metadata_grant(RelayMetadataQuery::ListLiveKernelsForMachine {
        machine_ref: "worker-machine".into(),
    })
    .await;
    eprintln!("case fresh_kernel_alias_lookup_uses_client_metadata_grant");
    require_scoped_metadata_grant(RelayMetadataQuery::GetLiveKernel {
        kernel_ref: "worker-alias".into(),
    })
    .await;
}

#[tokio::test]
async fn denied_metadata_issuance_never_falls_back_to_runtime_grant() {
    let (api_url, issuer) = metadata_issuer(403).await;
    let query = RelayMetadataQuery::ListLiveMachines;
    let (relay_url, relay, accepted) = metadata_relay(&query, "synthetic-metadata-grant").await;
    let config = hosted_config(api_url, relay_url);
    let result = query_relay_once(&config, None, query).await;
    assert!(result.is_err(), "denied metadata issuance must fail closed");
    issuer.await.unwrap();
    assert!(
        !accepted.load(Ordering::Acquire),
        "issuance failure must not open a relay socket"
    );
    relay.abort();
}

#[tokio::test]
async fn self_hosted_metadata_keeps_its_grant_with_an_unrelated_cloud_profile() {
    let (api_url, issuer) = metadata_issuer(200).await;
    let query = RelayMetadataQuery::ListLiveMachines;
    let (relay_url, relay, _) = metadata_relay(&query, "synthetic-machine-runtime-grant").await;
    let mut config = hosted_config(api_url, relay_url);
    config.cloud_relay.as_mut().unwrap().relay_url = "wss://unrelated-cloud.example/relay".into();
    query_relay_once(&config, None, query).await.unwrap();
    assert!(relay.await.unwrap());
    assert!(!issuer.is_finished());
    issuer.abort();
}

// MP-08 / MP-10 / MP-11: combined ownership/metadata selector contract.
#[tokio::test]
async fn enrolled_metadata_queries_bind_owner_targets_and_kernel_key() {
    for query in [
        RelayMetadataQuery::ListLiveMachines,
        RelayMetadataQuery::ListLiveKernelsForMachine {
            machine_ref: "worker".into(),
        },
        RelayMetadataQuery::GetLiveKernel {
            kernel_ref: "worker".into(),
        },
    ] {
        // The machine list names kernels too old for the relay, which Cloud has offline: it is
        // granted every linked kernel. Kernel queries are granted the online ones only.
        let granted = if matches!(query, RelayMetadataQuery::ListLiveMachines) {
            json!(["dormant", "owner", "worker"])
        } else {
            json!(["owner", "worker"])
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let api_url = format!("http://{}", listener.local_addr().unwrap());
        let issuer = tokio::spawn(async move {
            for index in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut chunk = [0_u8; 4096];
                let header_end = loop {
                    let n = stream.read(&mut chunk).await.unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&chunk[..n]);
                    assert!(request.len() <= 16 * 1024);
                    if let Some(end) = request.windows(4).position(|p| p == b"\r\n\r\n") {
                        break end + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&request[..header_end]);
                let response = if index == 0 {
                    assert!(
                        headers.starts_with("GET /relay/targets?"),
                        "every metadata query must select owner targets first"
                    );
                    assert!(headers
                        .to_ascii_lowercase()
                        .contains("x-chariox-kernel-credential: synthetic-kernel-credential"));
                    json!({"targets": [
                        {"daemonId":"owner", "status":"ONLINE"},
                        {"daemonId":"worker", "status":"ONLINE"},
                        {"daemonId":"dormant", "status":"OFFLINE"}
                    ]})
                    .to_string()
                } else {
                    assert!(headers.starts_with("POST /relay/token HTTP/1.1"));
                    let length: usize = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse().unwrap())
                        })
                        .unwrap();
                    while request.len() < header_end + length {
                        let n = stream.read(&mut chunk).await.unwrap();
                        assert!(n > 0);
                        request.extend_from_slice(&chunk[..n]);
                    }
                    let body: Value =
                        serde_json::from_slice(&request[header_end..header_end + length]).unwrap();
                    assert_eq!(body["allowedTargets"], granted);
                    assert_eq!(body["allowedActions"], json!(["client.metadata.read"]));
                    assert_eq!(body["kernelCredential"], "synthetic-kernel-credential");
                    assert_eq!(body["publicKeyThumbprint"], "synthetic-kernel-key");
                    assert!(body.get("machineCredential").is_none());
                    assert!(body.get("sessionToken").is_none());
                    json!({"token":"synthetic-metadata-grant", "expiresAt":"2030-01-01T00:00:00Z"})
                        .to_string()
                };
                stream.write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{response}",response.len()).as_bytes()).await.unwrap();
            }
        });
        let (relay_url, relay, _) = metadata_relay(&query, "synthetic-metadata-grant").await;
        let mut config = hosted_config(api_url, relay_url);
        let profile = config.cloud_relay.as_mut().unwrap();
        profile.kernel_credential = Some("synthetic-kernel-credential".into());
        profile.kernel_public_key_thumbprint = Some("synthetic-kernel-key".into());
        query_relay_once(&config, None, query).await.unwrap();
        assert!(relay.await.unwrap());
        issuer.await.unwrap();
    }
}

// MP-08 / MP-10 / MP-11: historical account inventory must not block StartSlice.
#[tokio::test]
async fn eighty_six_targets_use_bounded_metadata_grants() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let issuer = tokio::spawn(async move {
        let mut granted = std::collections::BTreeSet::new();
        while granted.len() < 86 {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut chunk = [0_u8; 4096];
            let header_end = loop {
                let n = stream.read(&mut chunk).await.unwrap();
                assert!(n > 0);
                request.extend_from_slice(&chunk[..n]);
                if let Some(end) = request.windows(4).position(|p| p == b"\r\n\r\n") {
                    break end + 4;
                }
            };
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let (status, response) = if headers.starts_with("GET /relay/targets?") {
                (
                    200,
                    json!({"targets": (0..86).map(|n| json!({"daemonId":format!("worker-{n:02}"),"status":"ONLINE"})).collect::<Vec<_>>() }),
                )
            } else {
                assert!(headers.starts_with("POST /relay/token HTTP/1.1"));
                let length: usize = headers
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().unwrap())
                    })
                    .unwrap();
                while request.len() < header_end + length {
                    let n = stream.read(&mut chunk).await.unwrap();
                    assert!(n > 0);
                    request.extend_from_slice(&chunk[..n]);
                }
                let body: Value =
                    serde_json::from_slice(&request[header_end..header_end + length]).unwrap();
                let targets = body["allowedTargets"].as_array().unwrap();
                if targets.len() > 64 {
                    let response = "{\"error\":\"target limit exceeded\"}";
                    stream.write_all(format!("HTTP/1.1 403 Forbidden\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{response}", response.len()).as_bytes()).await.unwrap();
                    return false;
                }
                assert_eq!(body["allowedActions"], json!(["client.metadata.read"]));
                for target in targets {
                    assert!(granted.insert(target.as_str().unwrap().to_string()));
                }
                (
                    200,
                    json!({"token":"synthetic-metadata-grant", "expiresAt":"2030-01-01T00:00:00Z"}),
                )
            };
            let response = response.to_string();
            stream.write_all(format!("HTTP/1.1 {status} OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{response}",response.len()).as_bytes()).await.unwrap();
        }
        true
    });
    let relay_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay_url = format!("ws://{}", relay_listener.local_addr().unwrap());
    let relay = tokio::spawn(async move {
        for count in [64, 22] {
            let (stream, _) = relay_listener.accept().await.unwrap();
            let mut socket = accept_async(stream).await.unwrap();
            let Some(Ok(Message::Text(text))) = socket.next().await else {
                panic!("missing query")
            };
            let RelayEnvelope::ClientMetadataRequest {
                request_id,
                query: RelayMetadataQuery::ListLiveMachines,
                ..
            } = serde_json::from_str(&text).unwrap()
            else {
                panic!("unexpected query")
            };
            socket
                .send(Message::Text(
                    serde_json::to_string(&RelayEnvelope::ClientMetadataResponse {
                        request_id,
                        machines: Some(vec![RelayMachinePresence {
                            machine_id: "shared-machine".into(),
                            machine_alias: None,
                            os_machine_name: None,
                            machine_name_chosen: false,
                            kernel_count: count,
                            available_providers: vec![],
                            provider_accounts: vec![],
                            update_needed_kernels: Vec::new(),
                        }]),
                        kernels: None,
                        kernel: None,
                        error: None,
                    })
                    .unwrap()
                    .into(),
                ))
                .await
                .unwrap();
            let _ = timeout(Duration::from_secs(1), socket.next()).await;
        }
    });
    let mut config = hosted_config(api_url, relay_url);
    let profile = config.cloud_relay.as_mut().unwrap();
    profile.kernel_credential = Some("synthetic-kernel-credential".into());
    profile.kernel_public_key_thumbprint = Some("synthetic-kernel-key".into());
    let result = timeout(Duration::from_secs(10), list_live_machines(&config))
        .await
        .unwrap();
    assert!(
        issuer.await.unwrap(),
        "an account with 86 targets exceeded the 64-target API bound"
    );
    let machines = result.unwrap();
    assert_eq!(machines.len(), 1);
    assert_eq!(machines[0].kernel_count, 86);
    relay.await.unwrap();
}

async fn counted_directory(
    refuse: &'static str,
) -> (
    DaemonConfig,
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<std::sync::atomic::AtomicUsize>,
) {
    use std::sync::atomic::AtomicUsize;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = hosted_config(
        format!("http://{}", listener.local_addr().unwrap()),
        "ws://127.0.0.1:1".into(),
    );
    let profile = config.cloud_relay.as_mut().unwrap();
    profile.kernel_credential = Some("synthetic-enrollment".into());
    profile.kernel_public_key_thumbprint = Some("synthetic-pin".into());
    let reads = Arc::new(AtomicUsize::new(0));
    let grants = Arc::new(AtomicUsize::new(0));
    let counters = (reads.clone(), grants.clone());
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            loop {
                let n = stream.read(&mut chunk).await.unwrap();
                assert_ne!(n, 0);
                request.extend_from_slice(&chunk[..n]);
                if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&request[..end]).to_ascii_lowercase();
                    let length: usize = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .map_or(0, |s| s.trim().parse().unwrap());
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            let (method, body) = if request.starts_with(b"GET /relay/targets?") {
                counters.0.fetch_add(1, Ordering::SeqCst);
                (
                    "GET",
                    r#"{"targets":[{"daemonId":"one","status":"ONLINE"},{"daemonId":"two","status":"OFFLINE"}]}"#,
                )
            } else {
                assert!(request.starts_with(b"POST /relay/token "));
                counters.1.fetch_add(1, Ordering::SeqCst);
                (
                    "POST",
                    r#"{"token":"synthetic-grant","expiresAt":"2099-01-01T00:00:00Z"}"#,
                )
            };
            let short_grant;
            let (status, body) = if refuse == "expiring" && method == "POST" {
                short_grant = serde_json::json!({
                    "token":"expiring-grant",
                    "expiresAt":(chrono::Utc::now()+chrono::Duration::seconds(3)).to_rfc3339(),
                })
                .to_string();
                ("200 OK", short_grant.as_str())
            } else if refuse == "expired" && method == "POST" {
                (
                    "200 OK",
                    r#"{"token":"expired-grant","expiresAt":"2000-01-01T00:00:00Z"}"#,
                )
            } else if refuse == "body" && method == "POST" {
                (
                    "429 Too Many Requests",
                    r#"{"error":{"code":"rate_limited","message":"Rate limit exceeded, retry in 37 seconds"}}"#,
                )
            } else if refuse == "other-account" && method == "GET" {
                (
                    "200 OK",
                    r#"{"accountId":"other","targets":[{"daemonId":"here","machineId":"m","status":"ONLINE"}]}"#,
                )
            } else if refuse == "fails-later"
                && method == "GET"
                && counters.0.load(Ordering::SeqCst) > 1
            {
                ("503 Service Unavailable", "{}")
            } else if refuse == "slow-failure" && method == "GET" {
                tokio::time::sleep(Duration::from_millis(300)).await;
                ("503 Service Unavailable", "{}")
            } else if refuse == "late" && method == "GET" && counters.0.load(Ordering::SeqCst) > 1 {
                (
                    "200 OK",
                    r#"{"targets":[{"daemonId":"one","status":"ONLINE"},{"daemonId":"two","machineId":"machine-two","status":"ONLINE"}]}"#,
                )
            } else if refuse == method {
                ("429 Too Many Requests\r\nRetry-After: 37", "{}")
            } else {
                ("200 OK", body)
            };
            let reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len());
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (config, reads, grants)
}

#[tokio::test]
async fn row2596_concurrent_and_sequential_queries_share_only_matching_grants() {
    let (config, reads, grants) = counted_directory("").await;
    let results =
        futures_util::future::join_all((0..8).map(|_| metadata_discovery_config(&config))).await;
    for result in results {
        assert_eq!(
            result.unwrap().relay_token.as_deref(),
            Some("synthetic-grant")
        );
    }
    metadata_discovery_config(&config).await.unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(grants.load(Ordering::SeqCst), 1);
    crate::runtime::cloud_api_client::relay_metadata_discovery_config_granting(
        &config,
        authorization::GrantedKernels::Linked,
    )
    .await
    .unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(grants.load(Ordering::SeqCst), 2);
    authorization::clear_cached_cloud_directory(&authorization::cloud_directory_key(
        config.cloud_relay.as_ref().unwrap(),
    ));
    metadata_discovery_config(&config).await.unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    assert_eq!(grants.load(Ordering::SeqCst), 3);
}

// The home was started while Cloud did not answer: nothing is kept yet, and every asker waited
// out its own time limit after all the others.
#[tokio::test]
async fn a_failed_question_answers_everyone_who_waited_for_it() {
    let (config, reads, _) = counted_directory("slow-failure").await;
    let results =
        futures_util::future::join_all((0..4).map(|_| metadata_discovery_config(&config))).await;
    for result in results {
        let error = result.unwrap_err().to_string();
        assert!(error.contains("503"), "{error}");
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1, "one question for all four");
    metadata_discovery_config(&config).await.unwrap_err();
    assert_eq!(
        reads.load(Ordering::SeqCst),
        2,
        "whoever comes later asks Cloud again"
    );
}

#[tokio::test]
async fn an_asker_that_gives_up_leaves_no_failure_and_nobody_hanging() {
    let (config, reads, _) = counted_directory("slow-failure").await;
    let (gave_up, waited) = tokio::join!(
        timeout(
            Duration::from_millis(100),
            metadata_discovery_config(&config)
        ),
        async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            timeout(Duration::from_secs(5), metadata_discovery_config(&config)).await
        }
    );
    assert!(gave_up.is_err(), "the first asker gave up");
    let error = waited.expect("the second one gets its answer").unwrap_err();
    assert!(error.to_string().contains("503"), "{error}");
    assert_eq!(reads.load(Ordering::SeqCst), 2, "it asked Cloud itself");
}

#[tokio::test]
async fn cloud_is_asked_once_when_it_tells_everyone_to_wait() {
    let (config, reads, _) = counted_directory("GET").await;
    for result in
        futures_util::future::join_all((0..4).map(|_| metadata_discovery_config(&config))).await
    {
        let error = result.unwrap_err().to_string();
        assert!(error.contains("retry in 37 seconds"), "{error}");
    }
    metadata_discovery_config(&config).await.unwrap_err();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn row2596_cloud_refusal_stops_peer_retries_and_names_the_wait() {
    for refuse in ["POST", "body", "GET"] {
        let (config, reads, grants) = counted_directory(refuse).await;
        for _ in 0..2 {
            let error = get_live_kernel(&config, "one")
                .await
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("429") && error.contains("retry in 37 seconds"),
                "{error}"
            );
        }
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        assert_eq!(grants.load(Ordering::SeqCst), usize::from(refuse != "GET"));
    }
}

#[tokio::test]
async fn row2596_follow_sweeps_wait_out_each_cloud_refusal() {
    let (config, reads, _) = counted_directory("GET").await;
    let profile = config.cloud_relay.as_ref().unwrap();
    // Model a live remote follow. An unsuccessful read does not advance its last
    // successful sweep, so it asks on every tick for the next three minutes.
    tokio::time::pause();
    for second in 0..180 {
        assert!(authorization::visible_directory(profile).await.is_err());
        assert_eq!(reads.load(Ordering::SeqCst), 1 + second / 37);
        tokio::time::advance(Duration::from_secs(1)).await;
    }
}

// Both kernels were restarted: the first list was read before the other one connected.
#[tokio::test]
async fn a_kept_list_without_the_wanted_kernel_is_asked_again() {
    for wanted in ["two", "machine-two"] {
        let (config, reads, grants) = counted_directory("late").await;
        metadata_discovery_config(&config).await.unwrap();
        assert_eq!(
            (reads.load(Ordering::SeqCst), grants.load(Ordering::SeqCst)),
            (1, 1)
        );
        tokio::time::sleep(Duration::from_millis(1_100)).await;
        for _ in 0..3 {
            crate::runtime::cloud_api_client::relay_metadata_discovery_config_for(&config, wanted)
                .await
                .unwrap();
        }
        assert_eq!(
            reads.load(Ordering::SeqCst),
            2,
            "one new question finds {wanted}"
        );
        assert_eq!(
            grants.load(Ordering::SeqCst),
            2,
            "the grant names {wanted} now"
        );
    }
}

#[tokio::test]
async fn the_search_for_a_returning_worker_waits_for_a_newer_list() {
    let (config, reads, grants) = counted_directory("late").await;
    crate::runtime::cloud_api_client::relay_metadata_discovery_config_to_find(
        &config,
        "two",
        Duration::from_secs(6),
    )
    .await
    .unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    assert_eq!(
        grants.load(Ordering::SeqCst),
        1,
        "no grant without the worker"
    );
}

// A machine that is really off: its searches share a few extra questions, never one each.
#[tokio::test]
async fn searches_for_a_machine_that_is_off_ask_cloud_a_bounded_number_of_times() {
    let (config, reads, _) = counted_directory("").await;
    let profile = config.cloud_relay.as_ref().unwrap();
    metadata_discovery_config(&config).await.unwrap();
    for _ in 0..50 {
        assert!(!authorization::lists_online(profile, "two").await.unwrap());
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1, "not twice within a second");
    tokio::time::pause();
    for minute in 0..3 {
        let before = reads.load(Ordering::SeqCst);
        for _ in 0..600 {
            tokio::time::advance(Duration::from_millis(100)).await;
            assert!(!authorization::lists_online(profile, "two").await.unwrap());
        }
        let asked = reads.load(Ordering::SeqCst) - before;
        assert!(
            (12..=18).contains(&asked),
            "minute {minute}: {asked} questions"
        );
    }
    // Off for an hour: the next search asks at once, not only when the kept list ends.
    tokio::time::advance(Duration::from_secs(3_600)).await;
    metadata_discovery_config(&config).await.unwrap();
    let before = reads.load(Ordering::SeqCst);
    tokio::time::advance(Duration::from_millis(1_100)).await;
    assert!(!authorization::lists_online(profile, "two").await.unwrap());
    assert_eq!(reads.load(Ordering::SeqCst), before + 1);
}

// One search looks again 19 times, about 1.25 s apart. Its first list has run out and Cloud
// fails now: the last list goes on routing and Cloud is not asked with every look.
#[tokio::test]
async fn a_search_does_not_ask_a_failing_cloud_with_every_look() {
    let (config, reads, _) = counted_directory("fails-later").await;
    metadata_discovery_config(&config).await.unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(6)).await;
    let mut grants = crate::runtime::cloud_api_client::SearchGrants::default();
    for _ in 0..19 {
        assert!(grants.renew(&config, "two").await.is_some());
        tokio::time::advance(Duration::from_millis(1_250)).await;
    }
    let asked = reads.load(Ordering::SeqCst) - 1;
    assert!((2..=10).contains(&asked), "{asked} questions in one search");
}

// Cloud takes the connection and says nothing: all looks of a search together wait once.
#[tokio::test]
async fn a_silent_cloud_holds_a_search_up_for_a_bounded_time() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = hosted_config(
        format!("http://{}", listener.local_addr().unwrap()),
        "ws://127.0.0.1:1".into(),
    );
    config.cloud_relay.as_mut().unwrap().kernel_credential = Some("silent-enrollment".into());
    let silent = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });
    let started = std::time::Instant::now();
    let mut grants =
        crate::runtime::cloud_api_client::SearchGrants::within(Duration::from_millis(300));
    for _ in 0..19 {
        assert!(grants.renew(&config, "two").await.is_none());
    }
    let waited = started.elapsed();
    silent.abort();
    assert!(
        waited < Duration::from_secs(2),
        "the search waited {waited:?}"
    );
}

#[tokio::test]
async fn a_missing_kernel_does_not_ask_during_clouds_wait() {
    let (config, reads, _) = counted_directory("GET").await;
    let profile = config.cloud_relay.as_ref().unwrap();
    tokio::time::pause();
    for second in 0..30 {
        assert!(authorization::lists_online(profile, "two").await.is_err());
        assert_eq!(reads.load(Ordering::SeqCst), 1, "second {second}");
        tokio::time::advance(Duration::from_secs(1)).await;
    }
}

#[tokio::test]
async fn row2596_reenrollment_and_other_daemons_do_not_inherit_grants() {
    let (mut config, reads, grants) = counted_directory("").await;
    metadata_discovery_config(&config).await.unwrap();
    config.daemon_id = "another-daemon".into();
    metadata_discovery_config(&config).await.unwrap();
    assert_eq!(grants.load(Ordering::SeqCst), 2);
    config.cloud_relay.as_mut().unwrap().kernel_credential = Some("new-enrollment".into());
    metadata_discovery_config(&config).await.unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    assert_eq!(grants.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn row2596_directory_and_grant_expire_independently() {
    let (config, reads, grants) = counted_directory("").await;
    metadata_discovery_config(&config).await.unwrap();
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(6)).await;
    metadata_discovery_config(&config).await.unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    assert_eq!(grants.load(Ordering::SeqCst), 1);

    let (config, reads, grants) = counted_directory("expired").await;
    for _ in 0..2 {
        metadata_discovery_config(&config).await.unwrap();
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(grants.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn row2596_grants_do_not_consume_the_inventory_membership_read() {
    let (config, reads, _) = counted_directory("").await;
    let profile = config.cloud_relay.as_ref().unwrap();
    metadata_discovery_config(&config).await.unwrap();
    let follow = authorization::routing_directory(profile)
        .await
        .unwrap()
        .unwrap();
    assert!(follow.fresh_membership.is_none());
    let inventory = authorization::visible_directory(profile)
        .await
        .unwrap()
        .unwrap();
    let membership = inventory
        .fresh_membership
        .expect("the first inventory pass must receive the Cloud read");
    assert_eq!(membership.linked, inventory.linked);
    let next = authorization::visible_directory(profile)
        .await
        .unwrap()
        .unwrap();
    assert!(
        next.fresh_membership.is_none(),
        "one answer cannot count as two confirmations"
    );
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn row2596_does_not_reuse_a_grant_expiring_during_admission() {
    let (mut config, _, grants) = counted_directory("expiring").await;
    config.relay_request_timeout_ms = 10_000;
    for _ in 0..2 {
        metadata_discovery_config(&config).await.unwrap();
    }
    assert_eq!(grants.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_peer_follow_sweep_needs_a_current_answer_and_honors_the_shared_limit() {
    let (config, reads, _) = counted_directory("").await;
    let profile = config.cloud_relay.as_ref().unwrap();
    authorization::routing_directory(profile).await.unwrap();
    assert!(authorization::peer_follow_membership(profile)
        .await
        .unwrap()
        .is_some());
    assert_eq!(reads.load(Ordering::SeqCst), 2);
    authorization::routing_directory(profile).await.unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 2);

    let (config, reads, _) = counted_directory("GET").await;
    let profile = config.cloud_relay.as_ref().unwrap();
    for _ in 0..2 {
        assert!(matches!(
            authorization::peer_follow_membership(profile).await,
            Err(crate::error::DaemonError::CloudDiscoveryLimited { .. })
        ));
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_directory_for_another_account_cannot_decide_membership() {
    let (config, _, _) = counted_directory("other-account").await;
    let profile = config.cloud_relay.as_ref().unwrap();
    assert!(authorization::visible_directory(profile).await.is_err());
}
