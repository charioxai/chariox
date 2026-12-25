// SPDX-License-Identifier: AGPL-3.0-only
use tokio::time::{sleep, Duration};

use crate::config::DaemonConfig;
use crate::error::DaemonError;
use crate::runtime::cloud_api_client::issue_cloud_slice_discovery_token;
use crate::runtime::cloud_relay_connection_executor::ensure_cloud_relay_connection;
use crate::runtime::projection::DaemonConfigProjectionStore;
use crate::runtime::state::KernelRuntimeState;
use crate::slice::{LocalDockerSliceRelay, SliceRecord};

pub(super) type SliceWorkerProvision =
    Box<dyn FnOnce() -> Result<(), DaemonError> + Send + 'static>;

pub(super) async fn provision_and_prepare_worker_discovery(
    runtime_state: &KernelRuntimeState,
    config_projection: &DaemonConfigProjectionStore,
    relay: &LocalDockerSliceRelay,
    worker_kernel_ref: &str,
    provision: SliceWorkerProvision,
) -> Result<DaemonConfig, DaemonError> {
    tokio::task::spawn_blocking(provision)
        .await
        .map_err(|error| DaemonError::LocalTransport {
            operation: "slice.start",
            message: format!("slice supervisor task failed: {error}"),
        })??;
    if relay.uses_shared_relay() {
        ensure_cloud_relay_connection(runtime_state, config_projection).await?;
    }
    let mut config = relay.worker_discovery_config(config_projection.snapshot());
    if let Some(profile) = crate::runtime::cloud_relay_control::active_cloud_profile(&config) {
        let discovery_token =
            issue_cloud_slice_discovery_token(profile, &config.daemon_id, worker_kernel_ref)
                .await?;
        config =
            crate::transport::relay_discovery::with_metadata_token(&config, discovery_token.token);
    }
    Ok(config)
}

pub(super) async fn discover_started_slice_worker(
    config: &DaemonConfig,
    slice: &SliceRecord,
) -> Result<chariox_relay::protocol::RelayKernelPresence, DaemonError> {
    let worker_ref = slice.worker_kernel_ref.clone();
    let mut last_error = None;
    for _ in 0..20 {
        match crate::transport::relay_discovery::get_live_kernel(config, &worker_ref).await {
            Ok(kernel) => return Ok(kernel),
            Err(error) => {
                last_error = Some(error);
                sleep(Duration::from_millis(250)).await;
            }
        }
    }
    Err(last_error.unwrap_or_else(|| DaemonError::LocalTransport {
        operation: "slice.discover_worker",
        message: format!("slice `{}` worker did not appear", slice.name),
    }))
}

#[cfg(feature = "test-group-runtime")]
#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    use super::*;
    use crate::app::DaemonApp;
    use crate::runtime::router::CommandRouter;
    use base64::Engine;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::Mutex;

    const RELAY_URL: &str = "wss://relay.example.test/";
    const REALM_ID: &str = "realm-1";

    fn expired_cloud_profile(
        api_url: String,
        config: &crate::config::DaemonConfig,
    ) -> crate::config::PersistedCloudRelayProfile {
        crate::config::PersistedCloudRelayProfile {
            kernel_id: Some(config.daemon_id.clone()),
            kernel_credential: Some("kernel-secret".to_string()),
            kernel_public_key_thumbprint: Some(
                crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key),
            ),
            api_url,
            email: "user@example.test".to_string(),
            account_id: "account-1".to_string(),
            user_id: "user-1".to_string(),
            account_slug: "acct".to_string(),
            realm_id: REALM_ID.to_string(),
            relay_url: RELAY_URL.to_string(),
            issuer_id: "issuer-1".to_string(),
            client_id: Some("client-1".to_string()),
            client_alias: None,
            machine_id: Some(config.host_machine_id.clone()),
            machine_credential: None,
            cloud_session_token: None,
            cloud_session_expires_at_ms: None,
            kernel_unlinked: false,
            kernel_removal_pending: false,
            token_expires_at_ms: Some(1),
            direct_lease_public_key: None,
        }
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> String {
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .expect("set Cloud fixture timeout");
        let mut request = Vec::new();
        loop {
            let mut chunk = [0_u8; 4096];
            let bytes = stream.read(&mut chunk).expect("read token refresh request");
            if bytes == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..bytes]);
            let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if request.len() >= header_end + 4 + content_length {
                break;
            }
        }
        String::from_utf8(request).expect("token refresh request should be UTF-8")
    }

    fn fresh_owner_token(config: &crate::config::DaemonConfig) -> String {
        let payload = serde_json::json!({
            "realm_id": REALM_ID,
            "aud": RELAY_URL,
            "public_key_thumbprint":
                crate::runtime::terminal_pairings::public_key_thumbprint(
                    &config.relay_public_key,
                ),
            "exp": crate::session::unix_epoch_ms() / 1_000 + 300,
        });
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(serde_json::to_vec(&payload).expect("relay token payload should encode"));
        format!("header.{encoded}.signature")
    }

    async fn read_async_http_request(stream: &mut tokio::net::TcpStream) -> String {
        let mut request = Vec::new();
        loop {
            let mut chunk = [0_u8; 4096];
            let bytes = stream
                .read(&mut chunk)
                .await
                .expect("read discovery token request");
            if bytes == 0 {
                break;
            }
            request.extend_from_slice(&chunk[..bytes]);
            let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n") else {
                continue;
            };
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            if request.len() >= header_end + 4 + content_length {
                break;
            }
        }
        String::from_utf8(request).expect("discovery token request should be UTF-8")
    }

    #[tokio::test]
    async fn retained_profile_private_discovery_keeps_operator_transport() {
        // MP-08 / MP-10 / MP-11: shared slice transport can be a private relay.
        let root = std::env::temp_dir().join(format!(
            "chariox-loginux-review-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let mut owner = crate::config::DaemonConfig::for_tests();
        owner.user_config.state.path = Some(root.join("state.db").display().to_string());
        owner.relay_url = Some("ws://operator-relay:49100".into());
        owner.relay_token = Some("synthetic-private-transport".into());
        owner.cloud_relay = Some(expired_cloud_profile("http://127.0.0.1:1".into(), &owner));
        let app = DaemonApp::bootstrap(owner.clone()).unwrap();
        let projection = app.config_projection_store();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
        let relay = LocalDockerSliceRelay {
            relay_url: owner.relay_url.clone().unwrap(),
            container_relay_url: owner.relay_url.clone(),
            relay_token: "synthetic-private-transport".into(),
            owner_public_key: Some(owner.relay_public_key.clone()),
            cloud_relay_config_json: None,
            worker_machine_id: None,
        };
        let discovery = provision_and_prepare_worker_discovery(
            &router.runtime_state(),
            &projection,
            &relay,
            "worker-ref",
            Box::new(|| Ok(())),
        )
        .await
        .unwrap();
        assert_eq!(discovery.relay_url, owner.relay_url);
        assert_eq!(discovery.relay_token, owner.relay_token);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn hosted_discovery_uses_a_dedicated_metadata_capability() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind Cloud fixture");
        let address = listener.local_addr().expect("Cloud fixture address");
        let fixture = tokio::spawn(async move {
            let (mut stream, _) = listener
                .accept()
                .await
                .expect("accept discovery token request");
            let request = read_async_http_request(&mut stream).await;
            assert!(request.starts_with("POST /relay/token HTTP/1.1"));
            assert!(
                request.contains(r#""subject":"slice-discovery:daemon-test:kernel-slice-test""#)
            );
            assert!(request.contains(r#""subjectKind":"client""#));
            assert!(request.contains(r#""allowUnpairedClientSubject":true"#));
            assert!(request.contains(r#""allowedActions":["client.metadata.read"]"#));
            let body = r#"{"token":"dedicated-metadata-token","expiresAt":"2099-01-01T00:00:00Z"}"#;
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 201 Created\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .as_bytes(),
                )
                .await
                .expect("write discovery token response");
        });

        let mut owner = crate::config::DaemonConfig::for_tests();
        owner.relay_url = Some(RELAY_URL.to_string());
        owner.relay_token = Some(fresh_owner_token(&owner));
        let mut profile = expired_cloud_profile(format!("http://{address}"), &owner);
        profile.token_expires_at_ms = Some(crate::session::unix_epoch_ms() + 300_000);
        owner.cloud_relay = Some(profile);
        let app = DaemonApp::bootstrap(owner).expect("test daemon should boot");
        let projection = app.config_projection_store();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
        let runtime_state = router.runtime_state();
        let relay = LocalDockerSliceRelay {
            relay_url: RELAY_URL.to_string(),
            container_relay_url: Some(RELAY_URL.to_string()),
            relay_token: "worker-bootstrap-token".to_string(),
            owner_public_key: Some("owner-public".to_string()),
            cloud_relay_config_json: None,
            worker_machine_id: None,
        };

        let discovery = provision_and_prepare_worker_discovery(
            &runtime_state,
            &projection,
            &relay,
            "kernel-slice-test",
            Box::new(|| Ok(())),
        )
        .await
        .expect("hosted discovery should prepare a metadata capability");

        if fixture.is_finished() {
            fixture.await.expect("Cloud fixture should finish");
        } else {
            fixture.abort();
        }
        assert_eq!(
            discovery.relay_token.as_deref(),
            Some("dedicated-metadata-token"),
            "worker discovery must not reuse the owner's daemon runtime token"
        );
    }

    #[tokio::test]
    async fn shared_relay_discovery_refreshes_expired_owner_token_after_provisioning() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind Cloud fixture");
        let address = listener.local_addr().expect("Cloud fixture address");
        let provisioned = Arc::new(AtomicBool::new(false));
        let fixture_provisioned = Arc::clone(&provisioned);
        let mut expired = crate::config::DaemonConfig::for_tests();
        let refreshed_owner_token = fresh_owner_token(&expired);
        let expected_owner_token = refreshed_owner_token.clone();
        let fixture = std::thread::spawn(move || {
            for (expected, token) in [
                (None, refreshed_owner_token.as_str()),
                (
                    Some(r#""allowedActions":["client.metadata.read"]"#),
                    "dedicated-metadata-token",
                ),
            ] {
                let (mut stream, _) = listener.accept().expect("accept Cloud token request");
                assert!(
                    fixture_provisioned.load(Ordering::SeqCst),
                    "owner token refresh must start after worker provisioning"
                );
                let request = read_http_request(&mut stream);
                assert!(request.starts_with("POST /relay/token HTTP/1.1"));
                assert!(request.contains(r#""kernelCredential":"kernel-secret""#));
                if let Some(expected) = expected {
                    assert!(request.contains(expected));
                    assert!(request
                        .contains(r#""subject":"slice-discovery:daemon-test:kernel-slice-test""#));
                }
                let body = format!(r#"{{"token":"{token}","expiresAt":"2099-01-01T00:00:00Z"}}"#);
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
                .expect("write Cloud token response");
            }
        });
        expired.relay_url = Some(RELAY_URL.to_string());
        expired.relay_token = Some("expired-owner-token".to_string());
        expired.cloud_relay = Some(expired_cloud_profile(format!("http://{address}"), &expired));
        let app = DaemonApp::bootstrap(expired).expect("test daemon should boot");
        let projection = app.config_projection_store();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
        let runtime_state = router.runtime_state();
        let relay = LocalDockerSliceRelay {
            relay_url: RELAY_URL.to_string(),
            container_relay_url: Some(RELAY_URL.to_string()),
            relay_token: "worker-bootstrap-token".to_string(),
            owner_public_key: Some("owner-public".to_string()),
            cloud_relay_config_json: None,
            worker_machine_id: None,
        };
        let provision_state = Arc::clone(&provisioned);

        let discovery = provision_and_prepare_worker_discovery(
            &runtime_state,
            &projection,
            &relay,
            "kernel-slice-test",
            Box::new(move || {
                provision_state.store(true, Ordering::SeqCst);
                Ok(())
            }),
        )
        .await
        .expect("hosted discovery should prepare after refreshing the owner token");
        fixture.join().expect("Cloud fixture should finish");

        assert_eq!(
            discovery.relay_token.as_deref(),
            Some("dedicated-metadata-token")
        );
        assert_ne!(
            discovery.relay_token.as_deref(),
            Some(relay.relay_token.as_str()),
            "metadata discovery must not use the worker bootstrap token"
        );
        assert!(
            projection
                .snapshot()
                .cloud_relay
                .as_ref()
                .and_then(|profile| profile.token_expires_at_ms)
                .is_some_and(|expires_at_ms| expires_at_ms > crate::session::unix_epoch_ms()),
            "the refreshed owner profile must stay available to later hosted operations"
        );
        assert_eq!(
            projection.snapshot().relay_token.as_deref(),
            Some(expected_owner_token.as_str()),
            "dedicated discovery credentials must not replace the owner's daemon token"
        );
    }
}
