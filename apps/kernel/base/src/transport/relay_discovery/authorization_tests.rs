// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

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

pub(super) fn hosted_config(api_url: String, relay_url: String) -> DaemonConfig {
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

/// What Cloud and the relay know of one account.
#[derive(Default)]
struct Account {
    /// The kernels Cloud links, and whether it lists them online.
    linked: std::collections::BTreeMap<&'static str, bool>,
    /// The kernels connected to the relay.
    connected: std::collections::BTreeSet<&'static str>,
    lists: usize,
    /// Cloud no longer answers for the list.
    silent: bool,
    /// So many of the next questions for the list fail at once.
    fail_next: usize,
    /// The kernels each grant names; the grant's token is the same text.
    grants: Vec<String>,
}

/// Cloud and a relay that answers, like the real one, only for the kernels a grant names.
async fn cloud_and_relay(
    linked: &[(&'static str, bool)],
) -> (DaemonConfig, Arc<std::sync::Mutex<Account>>) {
    let account = Arc::new(std::sync::Mutex::new(Account {
        linked: linked.iter().copied().collect(),
        connected: linked.iter().filter(|(_, on)| *on).map(|k| k.0).collect(),
        ..Default::default()
    }));
    let cloud = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let relay = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = hosted_config(
        format!("http://{}", cloud.local_addr().unwrap()),
        format!("ws://{}", relay.local_addr().unwrap()),
    );
    config.relay_request_timeout_ms = 60_000;
    let profile = config.cloud_relay.as_mut().unwrap();
    profile.kernel_credential = Some("synthetic-enrollment".into());
    profile.kernel_public_key_thumbprint = Some("synthetic-pin".into());
    let known = account.clone();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = cloud.accept().await {
            let mut request = Vec::new();
            let mut chunk = [0; 4096];
            let body = loop {
                let n = stream.read(&mut chunk).await.unwrap();
                assert_ne!(n, 0);
                request.extend_from_slice(&chunk[..n]);
                let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") else {
                    continue;
                };
                let length: usize = String::from_utf8_lossy(&request[..end])
                    .to_ascii_lowercase()
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length:"))
                    .map_or(0, |s| s.trim().parse().unwrap());
                if request.len() >= end + 4 + length {
                    break request[end + 4..].to_vec();
                }
            };
            let is_list = request.starts_with(b"GET /relay/targets?");
            if is_list {
                let (silent, fails) = {
                    let mut known = known.lock().unwrap();
                    known.lists += 1;
                    let fails = known.fail_next > 0;
                    known.fail_next = known.fail_next.saturating_sub(1);
                    (known.silent, fails)
                };
                if fails {
                    let refusal = "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                    stream.write_all(refusal.as_bytes()).await.unwrap();
                    continue;
                }
                if silent {
                    // The caller's time limit, and longer than the gap between two questions.
                    tokio::time::sleep(Duration::from_millis(1_200)).await;
                    stream.write_all(b"no answer\r\n\r\n").await.unwrap();
                    continue;
                }
            }
            let answer = {
                let mut known = known.lock().unwrap();
                if is_list {
                    let targets: Vec<_> = known
                        .linked
                        .iter()
                        .map(|(id, on)| {
                            json!({
                                "daemonId": id,
                                "machineId": format!("machine-{id}"),
                                "status": if *on { "ONLINE" } else { "OFFLINE" },
                            })
                        })
                        .collect();
                    json!({ "targets": targets })
                } else {
                    let body: Value = serde_json::from_slice(&body).unwrap();
                    let targets: Vec<String> =
                        serde_json::from_value(body["allowedTargets"].clone()).unwrap();
                    known.grants.push(targets.join("+"));
                    json!({"token": targets.join("+"), "expiresAt": "2099-01-01T00:00:00Z"})
                }
            }
            .to_string();
            let reply = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len());
            stream.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    let known = account.clone();
    tokio::spawn(async move {
        while let Ok((stream, _)) = relay.accept().await {
            let known = known.clone();
            tokio::spawn(async move {
                let mut socket = accept_async(stream).await.unwrap();
                let Some(Ok(Message::Text(text))) = socket.next().await else {
                    return;
                };
                let RelayEnvelope::ClientMetadataRequest {
                    request_id,
                    auth_token,
                    query,
                } = serde_json::from_str(&text).unwrap()
                else {
                    panic!("metadata request envelope missing");
                };
                let mut visible: Vec<RelayKernelPresence> = known
                    .lock()
                    .unwrap()
                    .connected
                    .iter()
                    .filter(|id| auth_token.split('+').any(|granted| granted == **id))
                    .map(|id| {
                        serde_json::from_value(json!({
                            "kernel_id": id,
                            "machine_id": format!("machine-{id}"),
                            "machine_alias": format!("name-of-{id}"),
                            "available_providers": ["codex"],
                            // "busy" runs no agents for other kernels.
                            "accepting_remote_leases": *id != "busy",
                            "public_key": "synthetic-key",
                        }))
                        .unwrap()
                    })
                    .collect();
                let (kernels, kernel) = match query {
                    RelayMetadataQuery::GetLiveKernel { kernel_ref } => {
                        visible.retain(|kernel| kernel.kernel_id == kernel_ref);
                        (None, visible.pop())
                    }
                    RelayMetadataQuery::ListLiveKernelsForMachine { machine_ref } => {
                        // The relay also knows a machine by the name its computer reports.
                        visible.retain(|kernel| {
                            kernel.machine_id == machine_ref
                                || format!("name-of-{}", kernel.kernel_id) == machine_ref
                        });
                        (Some(visible), None)
                    }
                    other => panic!("unexpected query {other:?}"),
                };
                let answer = RelayEnvelope::ClientMetadataResponse {
                    request_id,
                    machines: None,
                    kernels,
                    kernel,
                    error: None,
                };
                let answer = serde_json::to_string(&answer).unwrap();
                let _ = socket.send(Message::Text(answer.into())).await;
                let _ = socket.next().await;
            });
        }
    });
    (config, account)
}

/// Runs `asking` on the test's own clock: 100 ms of it take 4 ms, so real sockets keep up.
async fn on_the_tests_clock<F: std::future::Future>(asking: F) -> F::Output {
    tokio::time::pause();
    let clock = async {
        for _ in 0..3_000 {
            tokio::task::spawn_blocking(|| std::thread::sleep(Duration::from_millis(4)))
                .await
                .unwrap();
            tokio::time::advance(Duration::from_millis(100)).await;
        }
    };
    let answer = tokio::select! {
        answer = asking => answer,
        () = clock => panic!("no answer in five minutes"),
    };
    tokio::time::resume();
    answer
}

// An agent's message, spawn, notice subscription or workflow start names another kernel. The
// kernel list was kept just before that kernel connected.
#[tokio::test]
async fn an_agent_reaches_a_kernel_that_connected_after_the_kept_list() {
    for named in ["two", "machine-two"] {
        let (config, account) = cloud_and_relay(&[("one", true), ("two", false)]).await;
        metadata_discovery_config(&config).await.unwrap();
        {
            let mut account = account.lock().unwrap();
            account.linked.insert("two", true);
            account.connected.insert("two");
        }
        tokio::time::sleep(Duration::from_millis(1_100)).await;
        for _ in 0..2 {
            let found = found(find_kernel_or_machine(&config, named, true).await.unwrap());
            assert_eq!(found.len(), 1, "{named} is not reachable");
            assert_eq!(found[0].kernel_id, "two");
        }
        let account = account.lock().unwrap();
        assert_eq!(account.lists, 2, "one more list question");
        assert_eq!(account.grants, ["one", "one+two"]);
    }
}

/// How often Cloud's list is asked in one minute while 20 agents keep asking for kernels that
/// are off, `named` in turn. This is what `find_kernel_or_machine` asks Cloud, and when; the
/// socket to the relay keeps real time and cannot follow the test's clock.
async fn list_questions_for_kernels_that_are_off(
    named: &[&'static str],
    cloud_fails: bool,
) -> usize {
    let mut linked = vec![("one", true)];
    linked.extend(named.iter().map(|name| (*name, false)));
    let (config, account) = cloud_and_relay(&linked).await;
    if cloud_fails {
        metadata_discovery_config(&config).await.unwrap();
        account.lock().unwrap().fail_next = usize::MAX;
    }
    let agents = (0..20).map(|agent| {
        let config = &config;
        let name = named[agent % named.len()];
        async move {
            let started = tokio::time::Instant::now();
            tokio::time::sleep(Duration::from_millis(150 * agent as u64)).await;
            while started.elapsed() < Duration::from_secs(60) {
                let since = tokio::time::Instant::now();
                three_attempts(config, name).await;
                let looked = tokio::time::Instant::now();
                if authorization::wait_for_newer_list(config, name, since, looked).await {
                    three_attempts(config, name).await;
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        }
    });
    let asking = futures_util::future::join_all(agents);
    let minute = async {
        tokio::time::sleep(Duration::from_secs(60)).await;
        account.lock().unwrap().lists
    };
    let (_, in_a_minute) = on_the_tests_clock(futures_util::future::join(asking, minute)).await;
    assert_eq!(account.lock().unwrap().grants, ["one"]);
    in_a_minute
}

/// What the attempts of one `get_live_kernel` ask Cloud for a kernel that is off.
async fn three_attempts(config: &DaemonConfig, name: &str) {
    let began = tokio::time::Instant::now();
    for attempt in 0..RELAY_METADATA_ATTEMPTS {
        let granted = crate::runtime::cloud_api_client::relay_metadata_discovery_config_to_find(
            config,
            name,
            Duration::ZERO,
        )
        .await
        .unwrap();
        assert_eq!(granted.relay_token.as_deref(), Some("one"));
        pause_after_attempt(config, name, attempt, began).await;
    }
}

fn found(peer: NamedPeer) -> Vec<RelayKernelPresence> {
    match peer {
        NamedPeer::Kernel(kernel) => vec![*kernel],
        NamedPeer::Machine(kernels) => kernels,
    }
}

/// Agents that keep looking for `kernels`, agent by agent under the names `named`, while they
/// are off for `off`; one more agent begins its first search just after they returned. The longest
/// search and what the searches begun after "online" found.
async fn searches_across_a_return(
    kernels: &[&'static str],
    named: &[&str],
    off: Duration,
) -> (Duration, Vec<String>) {
    let mut linked = vec![("one", true)];
    linked.extend(kernels.iter().map(|kernel| (*kernel, false)));
    let (config, account) = cloud_and_relay(&linked).await;
    let started = tokio::time::Instant::now();
    let first = named.iter().enumerate().map(|(agent, name)| {
        let after = Duration::from_millis(170 * agent as u64);
        (after, *name)
    });
    let late = off + Duration::from_millis(50);
    let agents = first.chain([(late, named[0])]).map(|(after, name)| {
        let config = &config;
        async move {
            tokio::time::sleep(after).await;
            let mut longest = Duration::ZERO;
            loop {
                let since = tokio::time::Instant::now();
                let peer = find_kernel_or_machine(config, name, true).await.unwrap();
                longest = longest.max(since.elapsed());
                let found = found(peer);
                if since.duration_since(started) > off + Duration::from_millis(20) {
                    let ids: Vec<_> = found.into_iter().map(|kernel| kernel.kernel_id).collect();
                    return (longest, format!("{name}: {}", ids.join("+")));
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        }
    });
    let online = async {
        tokio::time::sleep(off).await;
        let mut account = account.lock().unwrap();
        for kernel in kernels {
            account.linked.insert(*kernel, true);
            account.connected.insert(*kernel);
        }
    };
    let (all, ()) = tokio::join!(futures_util::future::join_all(agents), online);
    let longest = all.iter().map(|(longest, _)| *longest).max().unwrap();
    (longest, all.into_iter().map(|(_, found)| found).collect())
}

// Off for so long that the extra questions of the minute are used up. v0.1.2 asked Cloud with
// every attempt; here a search waits for the next list before it says the kernel is not there.
#[tokio::test]
async fn no_search_begun_after_a_kernel_returned_is_refused() {
    let off = Duration::from_millis(8_300);
    let four = ["two", "three", "four", "five"];
    let results = tokio::join!(
        searches_across_a_return(&["two"], &["two"], off),
        searches_across_a_return(&["two"], &["machine-two"], off),
        searches_across_a_return(&["two"], &["name-of-two"], off),
        searches_across_a_return(&["two"], &["two"; 4], off),
        searches_across_a_return(&four, &four, off),
    );
    for (longest, found) in [results.0, results.1, results.2, results.3, results.4] {
        println!("RETURN longest search {longest:?}, after online {found:?}");
        for one in found {
            let (name, kernel) = one.split_once(": ").unwrap();
            assert!(
                !kernel.is_empty() && name.ends_with(kernel),
                "a search for {name} begun after it returned found \"{kernel}\""
            );
        }
        assert!(
            longest < Duration::from_secs(7),
            "a search took {longest:?}"
        );
    }
}

/// A kernel with its own account and relay. Starting it blocks the test's thread for up to
/// seconds on a busy machine, so a test starts all its kernels before it measures anything.
struct Home {
    config: DaemonConfig,
    account: Arc<Mutex<Account>>,
    app: crate::app::DaemonApp,
}

async fn home(linked: &[(&'static str, bool)]) -> Home {
    let (config, account) = cloud_and_relay(linked).await;
    let began = std::time::Instant::now();
    let app = crate::app::DaemonApp::bootstrap(config.clone()).unwrap();
    println!("HOME started in {:?}", began.elapsed());
    Home {
        config,
        account,
        app,
    }
}

/// Cloud's list was read six times, the last time just before `online` connected, and the extra
/// questions of the minute for `named` are used up.
async fn just_after_a_return(home: &Home, online: &[&'static str], named: &str) {
    let account = &home.account;
    let profile = home.config.cloud_relay.as_ref().unwrap();
    let mut read = tokio::time::Instant::now();
    while account.lock().unwrap().lists < 6 {
        read = tokio::time::Instant::now();
        let _ = authorization::lists_online(profile, named).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    for kernel in online {
        let mut account = account.lock().unwrap();
        account.connected.insert(*kernel);
        // A kernel that this account does not link is not in Cloud's answer.
        if let Some(listed) = account.linked.get_mut(kernel) {
            *listed = true;
        }
    }
    let age = read.elapsed();
    println!("LIST read {age:?} before {named} returned");
    // It is kept for 5 s. An older one would end by itself and hide a start that waits for that.
    assert!(age < Duration::from_secs(2), "{named}: {age:?}");
}

/// Where an agent placed on `named` `just_after_a_return` runs, how long the search took and how
/// often it asked for Cloud's list.
async fn placed_on_a_machine_that_returned(
    home: Home,
    online: &[&'static str],
    named: &str,
) -> (Result<String, String>, Duration, usize) {
    let route = home.app.remote_worker_route();
    just_after_a_return(&home, online, named).await;
    let started = tokio::time::Instant::now();
    let discovery = route
        .remote_worker_discovery_config(named, home.config.clone())
        .await
        .unwrap();
    let placed = route
        .select_remote_kernel_by_ref_with_config(named, "codex", &discovery)
        .await
        .map(|kernel| kernel.kernel_id)
        .map_err(|error| error.to_string());
    let asked = home.account.lock().unwrap().lists - 6;
    (placed, started.elapsed(), asked)
}

// The search for an agent's place looks for a kernel again and again, but the relay does not
// compare machine names there. v0.1.2 read a new list before its one look for the machine.
#[tokio::test]
async fn an_agent_gets_its_place_on_a_machine_that_just_returned() {
    let linked = [("one", true), ("two", false)];
    let homes = (
        home(&linked).await,
        home(&linked).await,
        home(&linked).await,
    );
    let (kernel, machine, name) = tokio::join!(
        placed_on_a_machine_that_returned(homes.0, &["two"], "two"),
        placed_on_a_machine_that_returned(homes.1, &["two"], "machine-two"),
        placed_on_a_machine_that_returned(homes.2, &["two"], "name-of-two"),
    );
    for (named, (placed, took, asked)) in [("kernel", kernel), ("machine", machine), ("name", name)]
    {
        println!("PLACE by {named}: {placed:?} after {took:?}");
        assert_eq!(placed.as_deref(), Ok("two"), "by {named}");
        assert!(took < Duration::from_secs(8), "by {named}: {took:?}");
        assert_eq!(asked, 1, "by {named}: only the list that was due");
    }
}

/// `starts` agents ordered on `named` at the same moment, `just_after_a_return`: where they run,
/// how long the slowest search took and how often all of them asked for Cloud's list.
async fn started_on_a_machine_that_returned(
    home: Home,
    named: &str,
    starts: usize,
) -> (Vec<Result<String, String>>, Duration, usize) {
    let route = home.app.remote_worker_route();
    just_after_a_return(&home, &["two"], named).await;
    let started = tokio::time::Instant::now();
    let placed = futures_util::future::join_all((0..starts).map(|_| async {
        route
            .worker_for_ordered_start(named, "codex", home.config.clone())
            .await
            .map(|kernel| kernel.kernel_id)
            .map_err(|error| error.to_string())
    }))
    .await;
    let asked = home.account.lock().unwrap().lists - 6;
    (placed, started.elapsed(), asked)
}

// Agents that keep trying to reach a machine that is off use up its extra questions. A start
// ordered when it is back must not wait for the next ordinary list because of them.
#[tokio::test]
async fn an_ordered_start_does_not_wait_because_others_kept_trying() {
    let linked = [("one", true), ("two", false)];
    let homes = (
        home(&linked).await,
        home(&linked).await,
        home(&linked).await,
    );
    let (kernel, machine, name) = tokio::join!(
        started_on_a_machine_that_returned(homes.0, "two", 1),
        started_on_a_machine_that_returned(homes.1, "machine-two", 1),
        started_on_a_machine_that_returned(homes.2, "name-of-two", 1),
    );
    for (named, (placed, took, asked)) in [("kernel", kernel), ("machine", machine), ("name", name)]
    {
        println!("START by {named}: {placed:?} after {took:?}, list asked {asked} times");
        assert_eq!(placed, [Ok("two".to_string())], "by {named}");
        assert_eq!(asked, 1, "by {named}");
        // The list was asked for just before; one question a second is the limit.
        assert!(
            took < Duration::from_millis(2_500),
            "by {named}: {took:?}, it waited for the next ordinary list"
        );
    }
}

#[tokio::test]
async fn twenty_starts_ordered_at_once_share_one_list_question() {
    let home = home(&[("one", true), ("two", false)]).await;
    let (placed, took, asked) = started_on_a_machine_that_returned(home, "two", 20).await;
    println!("TWENTY starts: slowest {took:?}, list asked {asked} times");
    assert_eq!(placed, vec![Ok("two".to_string()); 20]);
    assert_eq!(asked, 1);
}

// Twenty agents order starts on twenty machines that are off, one start after another.
#[tokio::test]
async fn ordered_starts_have_a_fixed_number_of_questions_a_minute() {
    let names = [
        "off01", "off02", "off03", "off04", "off05", "off06", "off07", "off08", "off09", "off10",
        "off11", "off12", "off13", "off14", "off15", "off16", "off17", "off18", "off19", "off20",
    ];
    let mut linked = vec![("one", true)];
    linked.extend(names.iter().map(|name| (*name, false)));
    let (config, account) = cloud_and_relay(&linked).await;
    let profile = config.cloud_relay.as_ref().unwrap();
    authorization::routing_directory(profile).await.unwrap();
    let starts = names.iter().enumerate().map(|(agent, name)| async move {
        let begun = tokio::time::Instant::now();
        tokio::time::sleep(Duration::from_millis(170 * agent as u64)).await;
        while begun.elapsed() < Duration::from_secs(59) {
            let since = tokio::time::Instant::now();
            let found = authorization::lists_online_for_start(profile, name, since);
            assert!(!found.await.unwrap());
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
    on_the_tests_clock(futures_util::future::join_all(starts)).await;
    let asked = account.lock().unwrap().lists;
    println!("STARTS on machines that are off: list questions in a minute {asked}");
    // The first list, twelve ordinary ones at most, and the six of the starts' own share.
    assert!((8..=19).contains(&asked), "{asked} questions");
}

#[tokio::test]
async fn an_ordered_start_asks_nothing_during_clouds_429_wait() {
    let (config, reads, _) = counted_directory("POST").await;
    let profile = config.cloud_relay.as_ref().unwrap();
    metadata_discovery_config(&config).await.unwrap_err();
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    let since = tokio::time::Instant::now();
    let found = authorization::lists_online_for_start(profile, "two", since).await;
    assert!(!found.unwrap(), "the last list serves");
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

// The new look keeps the rules of the first one.
#[tokio::test]
async fn an_agent_gets_no_place_on_a_machine_that_may_not_run_it() {
    let linked = [("one", true), ("busy", false), ("slice:drill:1", false)];
    let returned = ["busy", "slice:drill:1", "stranger"];
    let homes = (
        home(&linked).await,
        home(&linked).await,
        home(&linked).await,
    );
    let (busy, slice, stranger) = tokio::join!(
        // It takes no agents of other kernels.
        placed_on_a_machine_that_returned(homes.0, &returned, "machine-busy"),
        // The worker of a slice is no machine to choose.
        placed_on_a_machine_that_returned(homes.1, &returned, "machine-slice:drill:1"),
        // Another account's kernel on the same relay.
        placed_on_a_machine_that_returned(homes.2, &returned, "machine-stranger"),
    );
    for (named, (placed, ..)) in [("busy", busy), ("slice", slice), ("stranger", stranger)] {
        assert!(placed.is_err(), "{named}: {placed:?}");
    }
}

// The relay alone knows the name a computer reports, so the look for a kernel never finds it and
// uses up the extra questions of the minute.
#[tokio::test]
async fn a_running_machine_is_found_by_its_computers_name_without_a_wait() {
    let (config, account) = cloud_and_relay(&[("one", true), ("two", true)]).await;
    for message in 1..=10 {
        let started = tokio::time::Instant::now();
        let peer = find_kernel_or_machine(&config, "name-of-two", true)
            .await
            .unwrap();
        // The pauses between the three attempts for a kernel take 750 ms.
        let took = started.elapsed();
        assert!(
            took < Duration::from_millis(1_200),
            "message {message}: {took:?}"
        );
        assert_eq!(found(peer)[0].kernel_id, "two");
    }
    let lists = account.lock().unwrap().lists;
    assert!(lists >= 6, "{lists}: the extra questions are not used up");
}

// A message to a kernel that is off is refused at once if its own look asked Cloud, if Cloud did
// not answer, and during Cloud's 429 wait.
#[tokio::test]
async fn a_search_waits_for_no_list_that_would_not_help() {
    // The pauses between the attempts take 750 ms.
    let refused_within = |ms: u64, config: DaemonConfig, name: &'static str| async move {
        let started = tokio::time::Instant::now();
        let peer = find_kernel_or_machine(&config, name, true).await;
        let took = started.elapsed();
        assert!(took < Duration::from_millis(ms), "{name}: {took:?}");
        peer.map(found)
    };
    let (config, account) = cloud_and_relay(&[("one", true), ("two", false)]).await;
    assert!(refused_within(1_200, config.clone(), "two")
        .await
        .unwrap()
        .is_empty());
    assert_eq!(account.lock().unwrap().lists, 1);
    // Cloud lists it online, the relay does not have it.
    account.lock().unwrap().connected.remove("one");
    assert!(refused_within(1_200, config.clone(), "one")
        .await
        .unwrap()
        .is_empty());
    account.lock().unwrap().silent = true;
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    assert!(refused_within(2_500, config.clone(), "two")
        .await
        .unwrap()
        .is_empty());
    let asked = account.lock().unwrap().lists;
    assert!(refused_within(1_200, config, "two")
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        account.lock().unwrap().lists,
        asked,
        "the failure serves 5 s"
    );

    let (config, reads, _) = counted_directory("GET").await;
    for _ in 0..2 {
        let error = refused_within(1_200, config.clone(), "two")
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            crate::error::DaemonError::CloudDiscoveryLimited { .. }
        ));
    }
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_kernel_that_is_off_is_refused_and_no_grant_names_it() {
    let (config, account) = cloud_and_relay(&[("one", true), ("off", false)]).await;
    let refused = get_live_kernel(&config, "off")
        .await
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("not currently visible on relay"),
        "{refused}"
    );
    assert_eq!(account.lock().unwrap().grants, ["one"]);
}

#[tokio::test]
async fn agents_asking_for_a_kernel_that_is_off_ask_cloud_a_bounded_number_of_times() {
    let twenty = [
        "off01", "off02", "off03", "off04", "off05", "off06", "off07", "off08", "off09", "off10",
        "off11", "off12", "off13", "off14", "off15", "off16", "off17", "off18", "off19", "off20",
    ];
    // A Cloud that fails at once is asked no more often than one that answers.
    for cloud_fails in [false, true] {
        let one = list_questions_for_kernels_that_are_off(&["off"], cloud_fails).await;
        let all = list_questions_for_kernels_that_are_off(&twenty, cloud_fails).await;
        println!(
            "COUNT off, Cloud fails {cloud_fails}: list questions in a minute, 20 agents: one kernel {one}, 20 kernels {all}"
        );
        assert!(one <= 18, "{one} questions for one kernel");
        assert!(all <= 64, "{all} questions: more than one a second");
    }
}

// Cloud fails for a moment just as the machine returns. v0.1.2 asked again with every attempt.
#[tokio::test]
async fn one_failed_question_hides_no_kernel_that_returned() {
    for named in ["two", "machine-two", "name-of-two"] {
        for fails_in_the_search in [false, true] {
            let (config, account) = cloud_and_relay(&[("one", true), ("two", false)]).await;
            let profile = config.cloud_relay.as_ref().unwrap();
            metadata_discovery_config(&config).await.unwrap();
            account.lock().unwrap().fail_next = 1;
            tokio::time::sleep(Duration::from_millis(1_100)).await;
            if !fails_in_the_search {
                assert!(!authorization::lists_online(profile, named).await.unwrap());
            }
            {
                let mut account = account.lock().unwrap();
                account.linked.insert("two", true);
                account.connected.insert("two");
            }
            let started = tokio::time::Instant::now();
            let peer = find_kernel_or_machine(&config, named, true).await.unwrap();
            let took = started.elapsed();
            let found: Vec<_> = found(peer).into_iter().map(|k| k.kernel_id).collect();
            let case = format!("{named}, failure in the search {fails_in_the_search}");
            println!("FAILED ONCE {case}: {found:?} after {took:?}");
            assert_eq!(found, ["two"], "{case}");
            assert!(took < Duration::from_millis(2_500), "{case}: {took:?}");
            assert_eq!(account.lock().unwrap().lists, 3, "{case}");
        }
    }
}

// A request to a peer whose key is not known yet. The list was read right before the peer
// connected, so all three attempts together are too short for a new one.
#[tokio::test]
async fn a_request_right_after_the_list_reaches_a_kernel_that_just_connected() {
    let (config, account) = cloud_and_relay(&[("one", true), ("two", false)]).await;
    metadata_discovery_config(&config).await.unwrap();
    {
        let mut account = account.lock().unwrap();
        account.linked.insert("two", true);
        account.connected.insert("two");
    }
    let started = tokio::time::Instant::now();
    assert_eq!(
        get_live_peer(&config, "two").await.unwrap().kernel_id,
        "two"
    );
    let took = started.elapsed();
    assert!(took < Duration::from_millis(1_800), "{took:?}");
    assert_eq!(account.lock().unwrap().lists, 2);
    // One that is off costs no more than the three attempts and the rest of that second.
    let started = tokio::time::Instant::now();
    get_live_peer(&config, "three").await.unwrap_err();
    let took = started.elapsed();
    assert!(took < Duration::from_millis(1_800), "{took:?}");
}

/// Uses up the extra questions of the minute for `named`.
async fn exhaust_extra_questions(
    config: &DaemonConfig,
    account: &Arc<std::sync::Mutex<Account>>,
    named: &str,
) {
    let profile = config.cloud_relay.as_ref().unwrap();
    while account.lock().unwrap().lists < 6 {
        let _ = authorization::lists_online(profile, named).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Cloud and a relay with the kernels `linked`, just before "two" connects. The extra questions of
/// the minute for `named` are used up.
async fn two_returns_after_the_extra_questions(
    linked: &[(&'static str, bool)],
    named: &str,
) -> DaemonConfig {
    let (config, account) = cloud_and_relay(linked).await;
    exhaust_extra_questions(&config, &account, named).await;
    let mut account = account.lock().unwrap();
    account.linked.insert("two", true);
    account.connected.insert("two");
    drop(account);
    config
}

// Copying an account or a Vault entry.
#[tokio::test]
async fn a_copy_finds_a_machine_that_just_returned() {
    let config =
        two_returns_after_the_extra_questions(&[("one", true), ("two", false)], "two").await;
    let started = tokio::time::Instant::now();
    let found = find_live_kernel(&config, "two").await.unwrap();
    println!("COPY found after {:?}", started.elapsed());
    assert_eq!(found.kernel_id, "two");
    assert!(started.elapsed() < Duration::from_secs(7));
}

// Moving an agent to a machine by its name.
#[tokio::test]
async fn an_agent_moves_to_a_machine_that_just_returned() {
    let linked = [("one", true), ("two", false), ("busy", true)];
    // Bootstrap all three apps before exhausting the extra questions or starting any timer,
    // so synchronous app setup never starves sibling futures on the single-threaded runtime
    // or ages out the freshly prepared directory state.
    let mut prepared = Vec::with_capacity(3);
    for named in ["machine-two", "name-of-two", "name-of-busy"] {
        let (config, account) = cloud_and_relay(&linked).await;
        let route = crate::app::DaemonApp::bootstrap(config.clone())
            .unwrap()
            .remote_worker_route();
        assert_eq!(account.lock().unwrap().lists, 0);
        prepared.push((named, config, account, route));
    }
    let [(n0, c0, a0, r0), (n1, c1, a1, r1), (n2, c2, a2, r2)]: [_; 3] =
        prepared.try_into().ok().unwrap();
    tokio::join!(
        exhaust_extra_questions(&c0, &a0, n0),
        exhaust_extra_questions(&c1, &a1, n1),
        exhaust_extra_questions(&c2, &a2, n2),
    );
    for account in [&a0, &a1, &a2] {
        let mut account = account.lock().unwrap();
        account.linked.insert("two", true);
        account.connected.insert("two");
    }
    let [f0, f1, f2] =
        [(n0, c0, r0), (n1, c1, r1), (n2, c2, r2)].map(|(named, config, route)| async move {
            let since = tokio::time::Instant::now();
            let discovery = route
                .remote_worker_discovery_config(named, config)
                .await
                .unwrap();
            let worker = route
                .select_remote_kernel_for_machine_with_config(named, "codex", &discovery, since)
                .await
                .map(|kernel| kernel.kernel_id);
            println!("MOVE to {named}: {worker:?} after {:?}", since.elapsed());
            (worker, since.elapsed())
        });
    let (machine, name, busy) = tokio::join!(f0, f1, f2);
    for (worker, took) in [machine, name] {
        assert_eq!(worker.unwrap(), "two");
        assert!(took < Duration::from_secs(7), "{took:?}");
    }
    // It is there and takes no agents: no newer list changes that.
    assert!(busy.0.is_err());
    assert!(busy.1 < Duration::from_secs(1), "{:?}", busy.1);
}

// One message makes three attempts.
#[tokio::test]
async fn a_cloud_that_stopped_answering_is_asked_once_for_a_missing_kernel() {
    let (config, account) = cloud_and_relay(&[("one", true), ("two", false)]).await;
    metadata_discovery_config(&config).await.unwrap();
    account.lock().unwrap().silent = true;
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    get_live_kernel(&config, "two").await.unwrap_err();
    assert_eq!(
        account.lock().unwrap().lists,
        2,
        "one time limit, not three"
    );
    // Whoever is in the last list is still reached, without a question.
    get_live_kernel(&config, "one").await.unwrap();
    assert_eq!(account.lock().unwrap().lists, 2);
}

// A grant names at most 64 kernels, so these are asked for in two parts.
#[tokio::test]
async fn an_agent_reaches_a_late_kernel_among_more_than_64() {
    let mut linked: Vec<(&'static str, bool)> = (0..65)
        .map(|n| (&*Box::leak(format!("kernel{n:02}").into_boxed_str()), true))
        .collect();
    linked.push(("late", false));
    let (config, account) = cloud_and_relay(&linked).await;
    let profile = config.cloud_relay.as_ref().unwrap();
    authorization::routing_directory(profile).await.unwrap();
    {
        let mut account = account.lock().unwrap();
        account.linked.insert("late", true);
        account.connected.insert("late");
    }
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    let found = get_live_kernel(&config, "late").await.unwrap();
    assert_eq!(found.kernel_id, "late");
    let account = account.lock().unwrap();
    assert_eq!(account.lists, 2, "one more list question");
    assert!(account
        .grants
        .iter()
        .all(|one| one.split('+').count() <= 64));
}

// The relay may still hold the connection of a kernel the account no longer links.
#[tokio::test]
async fn an_agent_never_reaches_a_removed_kernel() {
    let (config, account) = cloud_and_relay(&[("one", true), ("two", true)]).await;
    get_live_kernel(&config, "two").await.unwrap();
    account.lock().unwrap().linked.remove("two");
    on_the_tests_clock(tokio::time::sleep(Duration::from_secs(6))).await;
    for _ in 0..2 {
        get_live_kernel(&config, "two").await.unwrap_err();
        assert!(list_live_kernels_for_machine(&config, "machine-two")
            .await
            .unwrap()
            .is_empty());
    }
    let account = account.lock().unwrap();
    assert!(account.connected.contains("two"));
    assert_eq!(account.grants, ["one+two", "one"]);
}

// Every event to a machine that is off looks for it, for 2 s at most. With the extra questions of
// the minute used up no new list comes for it, so the last attempt waits for none.
#[tokio::test]
async fn an_event_to_a_machine_that_stays_off_waits_for_no_question() {
    let (config, account) = cloud_and_relay(&[("one", true)]).await;
    let profile = config.cloud_relay.as_ref().unwrap();
    let ask = || async {
        assert!(!authorization::lists_online(profile, "off").await.unwrap());
        tokio::time::sleep(Duration::from_millis(50)).await;
    };
    let began = tokio::time::Instant::now();
    while began.elapsed() < Duration::from_secs(8) {
        ask().await;
    }
    // The list is read again when it is 5 s old. Right after that the next question is a second away.
    let lists = account.lock().unwrap().lists;
    while account.lock().unwrap().lists == lists {
        ask().await;
    }
    let now = tokio::time::Instant::now();
    let wait = |named: &'static str| authorization::until_last_attempt(&config, named, now);
    assert_eq!(wait("off").await, Duration::ZERO);
    assert!(wait("not-asked-for-yet").await > Duration::ZERO);
    get_live_peer(&config, "off").await.unwrap_err();
    assert!(
        now.elapsed() < Duration::from_secs(2),
        "{:?}",
        now.elapsed()
    );
}
