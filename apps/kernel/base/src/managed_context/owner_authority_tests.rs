use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn cloud_fixture(
    status: u16,
) -> (
    PersistedCloudRelayProfile,
    Arc<AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let profile = PersistedCloudRelayProfile {
        api_url: format!("http://{}", listener.local_addr().unwrap()),
        kernel_credential: Some("synthetic-private-credential".into()),
        ..Default::default()
    };
    let hits = Arc::new(AtomicUsize::new(0));
    let server_hits = Arc::clone(&hits);
    // Serve `status` once (or 1 + CLOUD_HTTP_MAX_429_RETRIES times for HTTP 429
    // automatic retries), then 403 on any unexpected extra call (same or fallback route).
    let expected_attempts = if status == 429 {
        1 + crate::runtime::cloud_api_client::CLOUD_HTTP_MAX_429_RETRIES
    } else {
        1
    };
    let mut codes = vec![status; expected_attempts];
    codes.push(403);
    let server = tokio::spawn(async move {
        for code in codes {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let mut request = [0; 16384];
            assert!(stream.read(&mut request).await.unwrap() > 0);
            server_hits.fetch_add(1, Ordering::SeqCst);
            let extra_headers = if code == 429 {
                "Retry-After: 0\r\n"
            } else {
                ""
            };
            let body =
                r#"{"error":{"code":"fixture_failure","message":"synthetic-private-payload"}}"#;
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 {code} Failure\r\n{extra_headers}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
    });
    (profile, hits, server)
}

fn assert_safe_retry(error: DaemonError, expected: bool) {
    assert!(!error.to_string().contains("synthetic-private"));
    assert!(
        matches!(error, DaemonError::ManagedContext { retryable, .. } if retryable == expected)
    );
}

#[tokio::test]
async fn owner_cloud_temporary_http_and_connection_failures_remain_retryable() {
    for status in [408, 429, 500, 503, 403] {
        let (profile, hits, server) = cloud_fixture(status).await;
        let result = kernel_cloud_request::<Directory>(
            &profile,
            "/v1/owner-managed-context-tickets/peers",
            None,
        )
        .await;
        server.abort();
        let expected_hits = if status == 429 {
            1 + crate::runtime::cloud_api_client::CLOUD_HTTP_MAX_429_RETRIES
        } else {
            1
        };
        assert_eq!(
            hits.load(Ordering::SeqCst),
            expected_hits,
            "unexpected attempt count for HTTP {status}"
        );
        assert_safe_retry(result.err().unwrap(), status != 403);
    }
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    let profile = PersistedCloudRelayProfile {
        api_url: format!("http://{address}"),
        kernel_credential: Some("synthetic-private-credential".into()),
        ..Default::default()
    };
    assert_safe_retry(
        kernel_cloud_request::<Directory>(
            &profile,
            "/v1/owner-managed-context-tickets/peers",
            None,
        )
        .await
        .err()
        .unwrap(),
        true,
    );
}

#[tokio::test]
async fn owner_cloud_export_propagates_temporary_consumed_binding_failure() {
    for status in [429, 503] {
        let (mut profile, hits, server) = cloud_fixture(status).await;
        profile.realm_id = "realm".into();
        profile.machine_id = Some("source-machine".into());
        let mut config = DaemonConfig::for_tests();
        config.cloud_relay = Some(profile);
        let selection = super::super::owner_managed::OwnerManagedTransfer {
            target: ManagedContextTransferTarget {
                relay_realm_id: "realm".into(),
                machine_id: "target-machine".into(),
                kernel_id: "target-kernel".into(),
                relay_public_key: "public-target".into(),
                key_thumbprint: "public-thumbprint".into(),
            },
            context_selection: super::super::owner_managed::OwnerManagedContextSelection {
                event_connections: Default::default(),
                kernel_context: super::super::owner_managed::OwnerManagedKernelSelection::Empty,
                development_setup:
                    super::super::owner_managed::OwnerManagedDevelopmentSelection::Empty,
            },
        };
        let ticket = ManagedContextTransferTicket {
            environment_id: String::new(),
            target: selection.target.clone(),
            context_plan: crate::managed_bootstrap::ManagedKernelContextPlan::for_owner_managed(
                &config, &selection,
            )
            .unwrap(),
        };
        let error = authorize_export(
            &config,
            &ticket,
            &ManagedContextOutboundOperationStore::default(),
        )
        .await
        .expect_err("outage must not authorize");
        server.abort();
        let expected_hits = if status == 429 {
            1 + crate::runtime::cloud_api_client::CLOUD_HTTP_MAX_429_RETRIES
        } else {
            1
        };
        assert_eq!(
            hits.load(Ordering::SeqCst),
            expected_hits,
            "unexpected attempt count for HTTP {status}"
        );
        assert_safe_retry(error, true);
    }
}

#[tokio::test]
async fn account_copy_peers_preserves_full_cloud_peer_labels() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());

    let mut config = DaemonConfig::for_tests();
    let own_thumbprint =
        crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    config.cloud_relay = Some(PersistedCloudRelayProfile {
        api_url,
        user_id: "owner".into(),
        realm_id: "realm".into(),
        machine_id: Some(config.host_machine_id.clone()),
        kernel_id: Some(config.daemon_id.clone()),
        kernel_public_key_thumbprint: Some(own_thumbprint.clone()),
        kernel_credential: Some("synthetic-kernel-cred".into()),
        ..Default::default()
    });

    let body = serde_json::json!({
        "peers": [
            {
                "targetId": "t-self",
                "label": "  ns3042610-2  ",
                "peer": {
                    "relayRealmId": "realm",
                    "machineId": config.host_machine_id,
                    "kernelId": config.daemon_id,
                    "relayPublicKey": config.relay_public_key,
                    "keyThumbprint": own_thumbprint,
                }
            },
            {
                "targetId": "t-other",
                "label": "ns3042610 (A7F2)",
                "peer": {
                    "relayRealmId": "realm",
                    "machineId": "other-machine",
                    "kernelId": "other-kernel",
                    "relayPublicKey": "other-public-key",
                    "keyThumbprint": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                }
            },
            {
                "targetId": "t-blank",
                "label": "   ",
                "peer": {
                    "relayRealmId": "realm",
                    "machineId": "blank-machine",
                    "kernelId": "blank-kernel",
                    "relayPublicKey": "blank-public-key",
                    "keyThumbprint": "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                }
            }
        ]
    })
    .to_string();

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut req = [0u8; 4096];
        let read = stream.read(&mut req).await.unwrap();
        let req_text = String::from_utf8_lossy(&req[..read]);
        assert!(req_text.contains(ACCOUNT_COPY_PEERS_ENDPOINT), "{req_text}");
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(reply.as_bytes()).await.unwrap();
    });

    let peers = account_copy_peers(&config).await.unwrap();
    server.await.unwrap();

    assert_eq!(peers.len(), 3);
    assert_eq!(peers[0].label.as_deref(), Some("ns3042610-2"));
    assert_eq!(peers[1].label.as_deref(), Some("ns3042610 (A7F2)"));
    assert_eq!(peers[2].label, None);
}
