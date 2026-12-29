// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Local protocol-478 drill through the real router and kernel-private state.
use super::*;
use crate::local::{
    CloudRelayStatusRequest, ConnectCloudRelayRequest, LogoutCloudRelayRequest,
    PollCloudRelayLoginRequest, StartCloudRelayLoginRequest,
};
use std::io::{Read, Write};
use std::net::TcpListener;

#[test]
fn cloud_kernel_ownership_local_router_drill() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let root = std::env::temp_dir().join(format!("chariox-kauth-router-{}", rand::random::<u64>()));
    fs::create_dir(&root).unwrap();
    std::env::set_var("CHARIOX_HOME", &root);
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "kernel-a".into();
    config.host_machine_id = "machine-fixture".into();
    config.user_config.state.path = Some(root.join("a/state.db").to_string_lossy().into());
    let key = crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let profile = serde_json::json!({"email":"owner@example.test", "accountId":"account-a", "userId":"owner-a", "accountSlug":"fixture", "realmId":"realm-a", "relayUrl":"wss://relay.example.test", "issuerId":"fixture", "kernelId":"kernel-a", "machineId":"machine-fixture", "publicKeyThumbprint":key});
    // MP-08 / MP-10 / MP-11: begin the HTTP fixture deadline after router startup.
    let mut sibling_config = config.clone();
    sibling_config.daemon_id = "kernel-b".into();
    sibling_config.user_config.state.path = Some(root.join("b/state.db").to_string_lossy().into());
    let sibling = LocalRouterTestHarness::with_config(sibling_config);
    let harness = LocalRouterTestHarness::with_config(config);
    let claims = {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            serde_json::json!({"public_key_thumbprint":key,"exp":4102444800_u64,"aud":"wss://relay.example.test/","realm_id":"realm-a"}).to_string(),
        )
    };
    let fixture = serve_cloud(
        listener,
        vec![
            ("/auth/device/start", "200 OK", device_start()),
            (
                "/auth/device/poll",
                "200 OK",
                serde_json::json!({"status":"approved", "profile":profile, "kernelCredential":"synthetic-kernel-grant"}),
            ),
            (
                "/relay/token",
                "200 OK",
                serde_json::json!({"token":format!("header.{claims}.signature"), "expiresAt":"2099-01-01T00:00:00Z"}),
            ),
            (
                "/kernels/unlink",
                "503 Service Unavailable",
                serde_json::json!({"code":"dependency_unavailable"}),
            ),
            ("/kernels/unlink", "200 OK", serde_json::json!({"ok":true})),
        ],
    );
    harness
        .dispatch(LocalDaemonRequest::StartCloudRelayLogin(
            StartCloudRelayLoginRequest {
                api_url: url.clone(),
                client_id: Some("old-terminal-id".into()),
                client_alias: None,
                machine_id: None,
            },
        ))
        .unwrap();
    let approved = harness
        .dispatch(LocalDaemonRequest::PollCloudRelayLogin(
            PollCloudRelayLoginRequest {
                api_url: url,
                device_code: "synthetic-device".into(),
                supports_access_denied: None,
            },
        ))
        .unwrap();
    assert!(!serde_json::to_string(&approved)
        .unwrap()
        .contains("synthetic-kernel-grant"));
    let connected = harness
        .dispatch(LocalDaemonRequest::ConnectCloudRelay(
            ConnectCloudRelayRequest,
        ))
        .unwrap();
    let connected = serde_json::to_value(connected).unwrap();
    assert!(connected["CloudRelayConnected"].get("token").is_none());
    assert_eq!(
        connected["CloudRelayConnected"]["profile"]["kernel_id"],
        "kernel-a"
    );
    assert!(matches!(
        sibling
            .dispatch(LocalDaemonRequest::CloudRelayStatus(
                CloudRelayStatusRequest
            ))
            .unwrap(),
        LocalDaemonResponse::CloudRelayStatus { profile: None }
    ));
    let logout = || {
        LocalDaemonRequest::LogoutCloudRelay(LogoutCloudRelayRequest {
            revoke_client: false,
            revoke_machine: false,
        })
    };
    assert!(harness.dispatch(logout()).is_err());
    assert!(matches!(
        harness
            .dispatch(LocalDaemonRequest::CloudRelayStatus(
                CloudRelayStatusRequest
            ))
            .unwrap(),
        LocalDaemonResponse::CloudRelayStatus { profile: Some(_) }
    ));
    harness.dispatch(logout()).unwrap();
    assert!(matches!(
        harness
            .dispatch(LocalDaemonRequest::CloudRelayStatus(
                CloudRelayStatusRequest
            ))
            .unwrap(),
        LocalDaemonResponse::CloudRelayStatus { profile: None }
    ));
    let requests = fixture.join().unwrap();
    assert_eq!(requests[0]["enrollmentKind"], "KERNEL");
    assert_eq!(requests[0]["kernelId"], "kernel-a");
    assert!(requests[0].get("clientId").is_none());
    assert!(requests[2].get("machineCredential").is_none());
    assert!(requests[2].get("sessionToken").is_none());
    assert_eq!(requests[3]["kernelId"], "kernel-a");
    let durable: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("a/cloud-relay.json")).unwrap()).unwrap();
    assert!(durable["profile"].is_null());
    assert_eq!(durable["former_cloud_kernel_id"], "kernel-a");
    assert!(durable["relay_token"].is_null());
    drop(harness);
    drop(sibling);
    fs::remove_dir_all(root).unwrap();
}

// Row 1315: Cloud answered 502 to the poll right after the person approved. The login stays open, so the client asks again
// and gets the approval, and no second login (and no second approval card) is started for the same kernel.
#[test]
fn a_cloud_error_during_the_login_poll_keeps_the_login_open_until_the_approval_lands() {
    use crate::local::CloudRelayLoginPollStatus;
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let temp = crate::test_support::TestTempDir::new("kauth-poll-502");
    let root = temp.path();
    std::env::set_var("CHARIOX_HOME", root);
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "kernel-a".into();
    config.host_machine_id = "machine-fixture".into();
    config.user_config.state.path = Some(root.join("a/state.db").to_string_lossy().into());
    let key = crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let profile = serde_json::json!({"email":"owner@example.test", "accountId":"account-a", "userId":"owner-a", "accountSlug":"fixture", "realmId":"realm-a", "relayUrl":"wss://relay.example.test", "issuerId":"fixture", "kernelId":"kernel-a", "machineId":"machine-fixture", "publicKeyThumbprint":key});
    let harness = LocalRouterTestHarness::with_config(config);
    // The fixture accepts exactly one start: a second login would fail its path check.
    let fixture = serve_cloud(
        listener,
        vec![
            ("/auth/device/start", "200 OK", device_start()),
            (
                "/auth/device/poll",
                "502 Bad Gateway",
                serde_json::json!({"error":"bad gateway"}),
            ),
            (
                "/auth/device/poll",
                "200 OK",
                serde_json::json!({"status":"approved", "profile":profile, "kernelCredential":"synthetic-kernel-grant"}),
            ),
        ],
    );
    harness
        .dispatch(LocalDaemonRequest::StartCloudRelayLogin(
            StartCloudRelayLoginRequest {
                api_url: url.clone(),
                client_id: None,
                client_alias: None,
                machine_id: None,
            },
        ))
        .unwrap();
    let poll = || {
        let LocalDaemonResponse::CloudRelayLoginPolled { result } = harness
            .dispatch(LocalDaemonRequest::PollCloudRelayLogin(
                PollCloudRelayLoginRequest {
                    api_url: url.clone(),
                    device_code: "synthetic-device".into(),
                    supports_access_denied: None,
                },
            ))
            .expect("a Cloud outage is not an error to the client")
        else {
            panic!("expected a poll result");
        };
        result
    };
    let during_outage = poll();
    assert_eq!(
        during_outage.status,
        CloudRelayLoginPollStatus::AuthorizationPending
    );
    assert_eq!(during_outage.interval_seconds, Some(5));
    assert!(during_outage.profile.is_none());
    let approved = poll();
    assert_eq!(approved.status, CloudRelayLoginPollStatus::Approved);
    assert_eq!(
        approved
            .profile
            .expect("approved profile")
            .kernel_id
            .as_deref(),
        Some("kernel-a")
    );
    assert_eq!(fixture.join().unwrap().len(), 3);
}

// Row 1315: a rate-limited 429 poll backs off instead of failing and restarting the login.
#[test]
fn a_rate_limited_429_during_the_login_poll_keeps_the_login_open_until_the_approval_lands() {
    use crate::local::CloudRelayLoginPollStatus;
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let temp = crate::test_support::TestTempDir::new("kauth-poll-429");
    let root = temp.path();
    std::env::set_var("CHARIOX_HOME", root);
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "kernel-a".into();
    config.host_machine_id = "machine-fixture".into();
    config.user_config.state.path = Some(root.join("a/state.db").to_string_lossy().into());
    let key = crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let profile = serde_json::json!({"email":"owner@example.test", "accountId":"account-a", "userId":"owner-a", "accountSlug":"fixture", "realmId":"realm-a", "relayUrl":"wss://relay.example.test", "issuerId":"fixture", "kernelId":"kernel-a", "machineId":"machine-fixture", "publicKeyThumbprint":key});
    let harness = LocalRouterTestHarness::with_config(config);
    let fixture = serve_cloud(
        listener,
        vec![
            ("/auth/device/start", "200 OK", device_start()),
            (
                "/auth/device/poll",
                "429 Too Many Requests",
                serde_json::json!({"error":{"code":"rate_limited","message":"slow down"}}),
            ),
            (
                "/auth/device/poll",
                "200 OK",
                serde_json::json!({"status":"approved", "profile":profile, "kernelCredential":"synthetic-kernel-grant"}),
            ),
        ],
    );
    harness
        .dispatch(LocalDaemonRequest::StartCloudRelayLogin(
            StartCloudRelayLoginRequest {
                api_url: url.clone(),
                client_id: None,
                client_alias: None,
                machine_id: None,
            },
        ))
        .unwrap();
    let poll = || {
        let LocalDaemonResponse::CloudRelayLoginPolled { result } = harness
            .dispatch(LocalDaemonRequest::PollCloudRelayLogin(
                PollCloudRelayLoginRequest {
                    api_url: url.clone(),
                    device_code: "synthetic-device".into(),
                    supports_access_denied: None,
                },
            ))
            .expect("a 429 rate-limited poll must back off instead of failing the login")
        else {
            panic!("expected a poll result");
        };
        result
    };
    let during_rate_limit = poll();
    assert_eq!(
        during_rate_limit.status,
        CloudRelayLoginPollStatus::AuthorizationPending
    );
    assert_eq!(during_rate_limit.interval_seconds, Some(5));
    assert!(during_rate_limit.profile.is_none());
    let approved = poll();
    assert_eq!(approved.status, CloudRelayLoginPollStatus::Approved);
    assert_eq!(
        approved
            .profile
            .expect("approved profile")
            .kernel_id
            .as_deref(),
        Some("kernel-a")
    );
    assert_eq!(fixture.join().unwrap().len(), 3);
}

// A poll Cloud refuses with a client error repeats until the code expires, so the client sees it at once.
#[test]
fn a_client_error_during_the_login_poll_is_an_error_not_a_retry() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let temp = crate::test_support::TestTempDir::new("kauth-poll-404");
    let root = temp.path();
    std::env::set_var("CHARIOX_HOME", root);
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "kernel-a".into();
    config.host_machine_id = "machine-fixture".into();
    config.user_config.state.path = Some(root.join("a/state.db").to_string_lossy().into());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let harness = LocalRouterTestHarness::with_config(config);
    let fixture = serve_cloud(
        listener,
        vec![
            ("/auth/device/start", "200 OK", device_start()),
            (
                "/auth/device/poll",
                "404 Not Found",
                serde_json::json!({"error":{"code":"not_found","message":"unknown device code"}}),
            ),
        ],
    );
    harness
        .dispatch(LocalDaemonRequest::StartCloudRelayLogin(
            StartCloudRelayLoginRequest {
                api_url: url.clone(),
                client_id: None,
                client_alias: None,
                machine_id: None,
            },
        ))
        .unwrap();
    let refused = harness
        .dispatch(LocalDaemonRequest::PollCloudRelayLogin(
            PollCloudRelayLoginRequest {
                api_url: url,
                device_code: "synthetic-device".into(),
                supports_access_denied: None,
            },
        ))
        .expect_err("a 404 on the poll is not a transient Cloud error");
    assert!(refused.to_string().contains("404"), "{refused}");
    assert_eq!(fixture.join().unwrap().len(), 2);
}

// A kernel linked to one Cloud account refuses an approval for another and withdraws it in Cloud at once: Cloud lists the
// kernel from the approval on, and a refused enrollment left there opens as a kernel that never connects.
#[test]
fn cloud_enrollment_for_another_account_is_withdrawn_in_cloud() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let temp = crate::test_support::TestTempDir::new("kauth-conflict");
    let root = temp.path();
    std::env::set_var("CHARIOX_HOME", root);
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "kernel-a".into();
    config.host_machine_id = "machine-fixture".into();
    config.user_config.state.path = Some(root.join("a/state.db").to_string_lossy().into());
    let key = crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let approval = |account: &str, credential: &str| serde_json::json!({"status":"approved", "kernelCredential":credential, "profile":{"email":"owner@example.test", "accountId":account, "userId":format!("owner-{account}"), "accountSlug":"fixture", "realmId":format!("realm-{account}"), "relayUrl":"wss://relay.example.test", "issuerId":"fixture", "kernelId":"kernel-a", "machineId":"machine-fixture", "publicKeyThumbprint":key}});
    let harness = LocalRouterTestHarness::with_config(config);
    let fixture = serve_cloud(
        listener,
        vec![
            ("/auth/device/start", "200 OK", device_start()),
            (
                "/auth/device/poll",
                "200 OK",
                approval("account-a", "synthetic-grant-a"),
            ),
            ("/auth/device/start", "200 OK", device_start()),
            (
                "/auth/device/poll",
                "200 OK",
                approval("account-b", "synthetic-grant-b"),
            ),
            ("/kernels/unlink", "200 OK", serde_json::json!({"ok":true})),
        ],
    );
    let enroll = || {
        harness
            .dispatch(LocalDaemonRequest::StartCloudRelayLogin(
                StartCloudRelayLoginRequest {
                    api_url: url.clone(),
                    client_id: None,
                    client_alias: None,
                    machine_id: None,
                },
            ))
            .unwrap();
        harness.dispatch(LocalDaemonRequest::PollCloudRelayLogin(
            PollCloudRelayLoginRequest {
                api_url: url.clone(),
                device_code: "synthetic-device".into(),
                supports_access_denied: None,
            },
        ))
    };
    enroll().unwrap();
    let refused = enroll().unwrap_err().to_string();
    assert!(
        refused.contains("Cloud account conflicts with this root"),
        "{refused}"
    );
    assert!(refused.contains("withdrawn in Cloud"), "{refused}");
    assert!(!refused.contains("synthetic-grant-b"), "{refused}");
    let status = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::CloudRelayStatus(
                CloudRelayStatusRequest,
            ))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        status["CloudRelayStatus"]["profile"]["account_id"], "account-a",
        "the kernel keeps its own account"
    );
    let requests = fixture.join().unwrap();
    assert_eq!(
        requests[4],
        serde_json::json!({"kernelCredential":"synthetic-grant-b", "accountId":"account-b", "realmId":"realm-account-b", "kernelId":"kernel-a"}),
        "the refused approval is unlinked with its own credential"
    );
    drop(harness);
}

#[test]
fn unreachable_cloud_unlink_forgets_local_link_and_allows_reenrollment() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let temp = crate::test_support::TestTempDir::new("kauth-unreachable-unlink");
    let root = temp.path();
    std::env::set_var("CHARIOX_HOME", root);
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "kernel-a".into();
    config.host_machine_id = "machine-fixture".into();
    config.user_config.state.path = Some(root.join("a/state.db").to_string_lossy().into());
    let key = crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    let approval = |account: &str, credential: &str| {
        serde_json::json!({
            "status": "approved",
            "kernelCredential": credential,
            "profile": {
                "email": "owner@example.test",
                "accountId": account,
                "userId": format!("owner-{account}"),
                "accountSlug": "fixture",
                "realmId": format!("realm-{account}"),
                "relayUrl": "wss://relay.example.test",
                "issuerId": "fixture",
                "kernelId": "kernel-a",
                "machineId": "machine-fixture",
                "publicKeyThumbprint": key
            }
        })
    };

    // 1. Enroll into Cloud A, then stop Cloud A so its port is completely unreachable.
    let listener_a = TcpListener::bind("127.0.0.1:0").unwrap();
    listener_a.set_nonblocking(true).unwrap();
    let url_a = format!("http://{}", listener_a.local_addr().unwrap());
    let harness = LocalRouterTestHarness::with_config(config);
    let fixture_a = serve_cloud(
        listener_a,
        vec![
            ("/auth/device/start", "200 OK", device_start()),
            (
                "/auth/device/poll",
                "200 OK",
                approval("account-a", "synthetic-grant-a"),
            ),
        ],
    );
    harness
        .dispatch(LocalDaemonRequest::StartCloudRelayLogin(
            StartCloudRelayLoginRequest {
                api_url: url_a.clone(),
                client_id: None,
                client_alias: None,
                machine_id: None,
            },
        ))
        .unwrap();
    harness
        .dispatch(LocalDaemonRequest::PollCloudRelayLogin(
            PollCloudRelayLoginRequest {
                api_url: url_a,
                device_code: "synthetic-device".into(),
                supports_access_denied: None,
            },
        ))
        .unwrap();
    fixture_a.join().unwrap();

    // 2. LogoutCloudRelay while Cloud A is unreachable must succeed locally and clear the link.
    harness
        .dispatch(LocalDaemonRequest::LogoutCloudRelay(
            LogoutCloudRelayRequest {
                revoke_client: false,
                revoke_machine: false,
            },
        ))
        .expect("unreachable old Cloud must not block local unlink");
    assert!(matches!(
        harness
            .dispatch(LocalDaemonRequest::CloudRelayStatus(
                CloudRelayStatusRequest
            ))
            .unwrap(),
        LocalDaemonResponse::CloudRelayStatus { profile: None }
    ));

    // 3. After dropping the unreachable link, the kernel can enroll into Cloud B cleanly.
    let listener_b = TcpListener::bind("127.0.0.1:0").unwrap();
    listener_b.set_nonblocking(true).unwrap();
    let url_b = format!("http://{}", listener_b.local_addr().unwrap());
    let fixture_b = serve_cloud(
        listener_b,
        vec![
            ("/auth/device/start", "200 OK", device_start()),
            (
                "/auth/device/poll",
                "200 OK",
                approval("account-b", "synthetic-grant-b"),
            ),
        ],
    );
    harness
        .dispatch(LocalDaemonRequest::StartCloudRelayLogin(
            StartCloudRelayLoginRequest {
                api_url: url_b.clone(),
                client_id: None,
                client_alias: None,
                machine_id: None,
            },
        ))
        .unwrap();
    harness
        .dispatch(LocalDaemonRequest::PollCloudRelayLogin(
            PollCloudRelayLoginRequest {
                api_url: url_b,
                device_code: "synthetic-device".into(),
                supports_access_denied: None,
            },
        ))
        .unwrap();
    let status = serde_json::to_value(
        harness
            .dispatch(LocalDaemonRequest::CloudRelayStatus(
                CloudRelayStatusRequest,
            ))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        status["CloudRelayStatus"]["profile"]["account_id"], "account-b",
        "kernel must enroll into Cloud B after forgetting unreachable Cloud A"
    );
    fixture_b.join().unwrap();
    drop(harness);
}

#[test]
fn poll_cloud_relay_login_with_dev_stub_rejects_before_persisting_enrolling_or_notifying() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let temp = crate::test_support::TestTempDir::new("kauth-dev-stub-atomic");
    let root = temp.path();
    std::env::set_var("CHARIOX_HOME", root);
    std::env::set_var(crate::provider::DEV_STUB_ENV, "1");

    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "kernel-dev-stub".into();
    config.host_machine_id = "machine-fixture".into();
    config.user_config.state.path = Some(root.join("a/state.db").to_string_lossy().into());
    let key = crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);

    let harness = LocalRouterTestHarness::with_config(config);
    let session_request = harness.fixture_session_request("dev-stub-pre-login");
    let session_id = harness.with_app_mut(|app| {
        let (session, _) = crate::app::KernelSessionService::new(app)
            .create_session(session_request)
            .unwrap();
        session.id().to_string()
    });
    let projection_updates = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let projection_updates_hook = std::sync::Arc::clone(&projection_updates);
    harness.with_app(|app| {
        app.config_projection_store().observe_updates(move |_| {
            projection_updates_hook.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
    });

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let profile = serde_json::json!({
        "email": "owner@example.test",
        "accountId": "account-a",
        "userId": "owner-a",
        "accountSlug": "fixture",
        "realmId": "realm-a",
        "relayUrl": "wss://relay.example.test",
        "issuerId": "fixture",
        "kernelId": "kernel-dev-stub",
        "machineId": "machine-fixture",
        "publicKeyThumbprint": key,
    });
    let fixture = serve_cloud(
        listener,
        vec![(
            "/auth/device/poll",
            "200 OK",
            serde_json::json!({
                "status": "approved",
                "profile": profile,
                "kernelCredential": "synthetic-kernel-grant"
            }),
        )],
    );

    let err = harness
        .dispatch(LocalDaemonRequest::PollCloudRelayLogin(
            PollCloudRelayLoginRequest {
                api_url: url,
                device_code: "synthetic-device".into(),
                supports_access_denied: Some(true),
            },
        ))
        .expect_err("hosted Cloud login must fail when CHARIOX_PROVIDER_DEV_STUB=1");
    assert!(
        matches!(
            err,
            DaemonError::InvalidConfig {
                field: crate::provider::DEV_STUB_ENV,
                ..
            }
        ),
        "expected InvalidConfig for DEV_STUB_ENV, got {err:?}"
    );
    assert!(
        err.to_string()
            .contains("dev-stub is restricted to private development kernels"),
        "{err}"
    );

    assert_eq!(
        projection_updates.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "rejected PollCloudRelayLogin must never notify config projection / relay connector"
    );
    assert!(matches!(
        harness
            .dispatch(LocalDaemonRequest::CloudRelayStatus(
                CloudRelayStatusRequest
            ))
            .unwrap(),
        LocalDaemonResponse::CloudRelayStatus { profile: None }
    ));
    let relay_status = harness
        .dispatch(LocalDaemonRequest::RelayStatus(
            crate::local::RelayStatusRequest,
        ))
        .unwrap();
    let LocalDaemonResponse::RelayStatus { status } = relay_status else {
        panic!("expected RelayStatus response");
    };
    assert!(!status.configured);
    assert!(!status.connected);
    assert_eq!(status.relay_url, None);
    assert!(!status.relay_token_configured);

    assert!(
        !root.join("a/cloud-relay.json").exists(),
        "cloud-relay.json must not be created when PollCloudRelayLogin fails validation"
    );
    assert!(
        !root.join("daemon/config.json").exists(),
        "daemon/config.json must not be created when PollCloudRelayLogin fails validation"
    );
    harness.with_app(|app| {
        assert_eq!(app.config().cloud_relay, None);
        assert_eq!(app.config().relay_url, None);
        assert_eq!(app.config().relay_token, None);
        assert_eq!(
            app.sessions()
                .get_session(&session_id)
                .unwrap()
                .owner_user_id(),
            crate::session::DEFAULT_LOCAL_USER_ID,
            "local session must not be re-owned when PollCloudRelayLogin fails validation"
        );
    });

    let requests = fixture.join().unwrap();
    assert_eq!(requests.len(), 1);
    drop(harness);
}

/// Row 1128: the Rooms this computer's own terminal lists.
fn rooms_of_this_computer(harness: &LocalRouterTestHarness) -> std::collections::BTreeSet<String> {
    let LocalDaemonResponse::SessionsListed { sessions } = harness
        .dispatch_from_this_computer(LocalDaemonRequest::ListSessions(
            crate::local::ListSessionsRequest,
        ))
        .unwrap()
    else {
        panic!("expected the Room list");
    };
    sessions.iter().map(|room| room.id().to_owned()).collect()
}

/// Row 1128: a Room the person makes on this computer.
fn new_room(harness: &LocalRouterTestHarness, label: &str) -> String {
    let LocalDaemonResponse::SessionCreated { session, .. } = harness
        .dispatch_from_this_computer(LocalDaemonRequest::CreateSession(
            harness.fixture_session_request(label),
        ))
        .unwrap()
    else {
        panic!("expected a new Room");
    };
    session.id().to_owned()
}

/// Row 1128: requests that name a Room by its id, reading it and changing it.
fn requests_by_room_id(room: &str) -> Vec<LocalDaemonRequest> {
    vec![
        LocalDaemonRequest::GetSessionState(crate::local::GetSessionStateRequest {
            session_id: room.into(),
        }),
        LocalDaemonRequest::GetSessionHistoryOutline(
            crate::local::GetSessionHistoryOutlineRequest {
                session_id: room.into(),
                agent_ids: None,
                latest_prompt_count: Some(4),
                cursor: None,
                after_sequence: None,
                include_prefetched_content: true,
            },
        ),
        LocalDaemonRequest::AliasSession(crate::local::AliasSessionRequest {
            session_id: room.into(),
            alias: format!("renamed-{}", rand::random::<u32>()),
        }),
    ]
}

// Row 1128: signing out keeps the person's Rooms usable on their own computer, before and after a
// restart and without Cloud. Whose Rooms a linked account sees stays as it was.
#[test]
fn rooms_stay_usable_after_sign_out_and_a_restart_without_cloud() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let temp = crate::test_support::TestTempDir::new("row1128-signed-out-rooms");
    std::env::set_var("CHARIOX_HOME", temp.path());
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "kernel-row1128".into();
    config.host_machine_id = "machine-row1128".into();
    config.user_config.state.path = Some(temp.path().join("a/state.db").to_string_lossy().into());
    let account = |name: &str| crate::config::PersistedCloudRelayProfile {
        // Nothing listens here: Cloud is down for the whole test.
        api_url: "http://127.0.0.1:1".into(),
        relay_url: "wss://relay.example.test".into(),
        account_id: format!("account-{name}"),
        user_id: format!("person-{name}"),
        realm_id: format!("realm-{name}"),
        machine_id: Some("machine-row1128".into()),
        kernel_id: Some("kernel-row1128".into()),
        kernel_credential: Some(format!("synthetic-grant-{name}")),
        ..Default::default()
    };
    let link = |harness: &LocalRouterTestHarness, name: &str| {
        harness
            .block_on(
                harness
                    .runtime_state()
                    .persist_cloud_relay_profile(Some(account(name))),
            )
            .unwrap();
    };
    let sign_out = |harness: &LocalRouterTestHarness| {
        harness
            .dispatch_from_this_computer(LocalDaemonRequest::LogoutCloudRelay(
                LogoutCloudRelayRequest {
                    revoke_client: false,
                    revoke_machine: false,
                },
            ))
            .unwrap();
    };
    // A new kernel process: it knows only what the last one stored.
    let restart = |harness: LocalRouterTestHarness| {
        drop(harness);
        let mut config = config.clone();
        config.try_load_kernel_cloud_state(false).unwrap();
        LocalRouterTestHarness::with_config(config)
    };
    let usable = |harness: &LocalRouterTestHarness, rooms: &[&String], when: &str| {
        let listed = rooms_of_this_computer(harness);
        assert_eq!(
            listed,
            rooms.iter().map(|room| (*room).clone()).collect(),
            "{when}"
        );
        for room in rooms {
            for request in requests_by_room_id(room) {
                let name = format!("{request:?}");
                harness
                    .dispatch_from_this_computer(request)
                    .unwrap_or_else(|error| panic!("{when}: {name}: {error}"));
            }
        }
    };

    // A computer that was never linked gives its Rooms to the first account.
    let harness = LocalRouterTestHarness::with_config(config.clone());
    let before = new_room(&harness, "row1128-before");
    link(&harness, "a");
    let during = new_room(&harness, "row1128-during");
    usable(&harness, &[&before, &during], "while linked");

    sign_out(&harness);
    usable(&harness, &[&before, &during], "after sign-out");
    let after = new_room(&harness, "row1128-after");
    let harness = restart(harness);
    let first = [&before, &during, &after];
    usable(&harness, &first, "after sign-out and a restart");

    // The owner is remembered, the right to use Cloud is not.
    harness.with_app(|app| assert_eq!(app.config().cloud_relay, None));
    assert!(harness
        .dispatch_from_this_computer(LocalDaemonRequest::ConnectCloudRelay(
            ConnectCloudRelayRequest,
        ))
        .unwrap_err()
        .to_string()
        .contains("cloud relay profile missing"));

    // As before this change, another account does not see what the first one had while linked.
    link(&harness, "b");
    let refused = |harness: &LocalRouterTestHarness, when: &str| {
        let listed = rooms_of_this_computer(harness);
        for room in [&before, &during] {
            assert!(!listed.contains(room), "{when}: listed");
            for request in requests_by_room_id(room) {
                let name = format!("{request:?}");
                assert!(
                    harness.dispatch_from_this_computer(request).is_err(),
                    "{when}: {name}"
                );
            }
        }
    };
    refused(&harness, "the second account");
    let harness = restart(harness);
    refused(&harness, "the second account after a restart");
    let second = new_room(&harness, "row1128-second");
    sign_out(&harness);
    usable(&harness, &[&second], "after the second account signed out");
    refused(&harness, "after the second account signed out");

    // The first account comes back to its own Rooms.
    link(&harness, "a");
    usable(&harness, &first, "the first account again");
    let harness = restart(harness);
    usable(&harness, &first, "the first account again after a restart");

    // Removed in Cloud, with nobody signing out here: the person keeps their Rooms all the same.
    harness
        .block_on(
            harness.runtime_state().mark_cloud_kernel_removal(
                account("a"),
                crate::config::CloudKernelRemoval::Permanent,
            ),
        )
        .unwrap();
    usable(&harness, &first, "after a removal in Cloud");
    let harness = restart(harness);
    usable(&harness, &first, "after a removal in Cloud and a restart");
    sign_out(&harness);
    usable(&harness, &first, "after a removal in Cloud and a sign-out");
}

/// Row 61: a kernel linked to a Cloud fixture that acknowledges one unlink.
fn row_61_linked_kernel(
    root: &crate::test_temp_dir::TestTempDir,
) -> (
    LocalRouterTestHarness,
    thread::JoinHandle<Vec<serde_json::Value>>,
) {
    std::env::set_var("CHARIOX_HOME", root.path());
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "kernel-row61".into();
    config.host_machine_id = "machine-row61".into();
    config.user_config.state.path = Some(root.join("state.db").to_string_lossy().into());
    let key = crate::runtime::terminal_pairings::public_key_thumbprint(&config.relay_public_key);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let profile = serde_json::json!({
        "email": "owner@example.test",
        "accountId": "account-61",
        "userId": "owner-61",
        "accountSlug": "fixture",
        "realmId": "realm-61",
        "relayUrl": "wss://relay.example.test",
        "issuerId": "fixture",
        "kernelId": "kernel-row61",
        "machineId": "machine-row61",
        "publicKeyThumbprint": key
    });
    let harness = LocalRouterTestHarness::with_config(config);
    let fixture = serve_cloud(
        listener,
        vec![
            ("/auth/device/start", "200 OK", device_start()),
            (
                "/auth/device/poll",
                "200 OK",
                serde_json::json!({"status":"approved", "profile":profile, "kernelCredential":"synthetic-grant-61"}),
            ),
            ("/kernels/unlink", "200 OK", serde_json::json!({"ok":true})),
        ],
    );

    harness
        .dispatch(LocalDaemonRequest::StartCloudRelayLogin(
            StartCloudRelayLoginRequest {
                api_url: url.clone(),
                client_id: None,
                client_alias: None,
                machine_id: None,
            },
        ))
        .unwrap();
    harness
        .dispatch(LocalDaemonRequest::PollCloudRelayLogin(
            PollCloudRelayLoginRequest {
                api_url: url,
                device_code: "synthetic-device".into(),
                supports_access_denied: None,
            },
        ))
        .unwrap();
    (harness, fixture)
}

#[test]
fn row_1547_sign_out_keeps_browser_sign_ins_isolates_other_account_and_permanent_removal_purges() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let root = crate::test_temp_dir::TestTempDir::new("row1547-signout-browser");
    let (harness, fixture) = row_61_linked_kernel(&root);

    let account_a_profile = harness
        .runtime_state()
        .kernel_browser_profile_root(crate::session::DEFAULT_LOCAL_USER_ID);
    fs::create_dir_all(&account_a_profile).unwrap();
    fs::write(account_a_profile.join("tabs.json"), b"[\"account-a-site\"]").unwrap();

    // 1. Reversible Pending removal preserves the browser profile for Undo Remove.
    let persisted_a = harness
        .with_app(|app| app.config().cloud_relay.clone())
        .expect("enrolled cloud profile");
    harness
        .block_on(harness.runtime_state().mark_cloud_kernel_removal(
            persisted_a.clone(),
            crate::config::CloudKernelRemoval::Pending,
        ))
        .unwrap();
    assert!(
        account_a_profile.exists(),
        "pending removal must preserve browser profile for Undo Remove"
    );

    // 2. Row 1547: Explicit LogoutCloudRelay (signing out on the device) keeps Account A's
    // website sign-ins on disk and active while signed out.
    harness
        .dispatch(LocalDaemonRequest::LogoutCloudRelay(
            LogoutCloudRelayRequest {
                revoke_client: false,
                revoke_machine: false,
            },
        ))
        .unwrap();
    assert_eq!(
        harness
            .runtime_state()
            .kernel_browser_profile_root(crate::session::DEFAULT_LOCAL_USER_ID),
        account_a_profile,
        "signed-out device keeps Account A's browser profile active"
    );
    assert_eq!(
        fs::read_to_string(account_a_profile.join("tabs.json")).unwrap(),
        "[\"account-a-site\"]",
        "LogoutCloudRelay must keep Account A's website sign-ins"
    );

    // 3. A different Cloud account (Account B) linking later gets a fresh isolated profile
    // and does NOT see Account A's website sign-ins.
    let mut persisted_b = persisted_a.clone();
    persisted_b.user_id = "user-account-b".into();
    persisted_b.account_id = "acct-account-b".into();
    harness
        .block_on(
            harness
                .runtime_state()
                .persist_cloud_relay_profile(Some(persisted_b.clone())),
        )
        .unwrap();
    let account_b_profile = harness
        .runtime_state()
        .kernel_browser_profile_root(crate::session::DEFAULT_LOCAL_USER_ID);
    assert_ne!(
        account_b_profile, account_a_profile,
        "Account B must get a separate browser profile from Account A"
    );
    assert!(
        !account_b_profile.join("tabs.json").exists(),
        "Account B must not inherit Account A's browser sign-ins"
    );
    fs::create_dir_all(&account_b_profile).unwrap();
    fs::write(account_b_profile.join("tabs.json"), b"[\"account-b-site\"]").unwrap();

    // 4. Signing back into Account A restores Account A's original profile without Account B's data.
    harness
        .block_on(
            harness
                .runtime_state()
                .persist_cloud_relay_profile(Some(persisted_a.clone())),
        )
        .unwrap();
    assert_eq!(
        harness
            .runtime_state()
            .kernel_browser_profile_root(crate::session::DEFAULT_LOCAL_USER_ID),
        account_a_profile
    );
    assert_eq!(
        fs::read_to_string(account_a_profile.join("tabs.json")).unwrap(),
        "[\"account-a-site\"]"
    );

    // 5. Stale/mismatched Permanent removal does NOT purge active browser profiles.
    let mut stale = persisted_a.clone();
    stale.kernel_credential = Some("stale-grant".into());
    harness
        .block_on(
            harness
                .runtime_state()
                .mark_cloud_kernel_removal(stale, crate::config::CloudKernelRemoval::Permanent),
        )
        .unwrap();
    assert!(
        account_a_profile.exists() && account_b_profile.exists(),
        "stale/mismatched Permanent removal must not purge browser profiles"
    );

    // 6. Matching Permanent remote removal purges ALL browser profiles on disk.
    harness
        .block_on(
            harness.runtime_state().mark_cloud_kernel_removal(
                persisted_a,
                crate::config::CloudKernelRemoval::Permanent,
            ),
        )
        .unwrap();
    assert!(
        !account_a_profile.exists() && !account_b_profile.exists(),
        "Permanent kernel removal must remove all kernel browser profile directories"
    );

    let _ = fixture.join().unwrap();
    drop(harness);
}

#[test]
fn row_61_permanent_removal_reports_browser_profile_deletion_failures() {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let root = crate::test_temp_dir::TestTempDir::new("row61-permanent-removal-failure");
    let (harness, fixture) = row_61_linked_kernel(&root);
    let browser_profile = harness
        .runtime_state()
        .kernel_browser_profile_root(crate::session::DEFAULT_LOCAL_USER_ID);
    // The profile store reached through a symlink: cleanup never follows one, so the profile
    // cannot be removed.
    let store = browser_profile.parent().unwrap().to_path_buf();
    let real_store = root.join("kernel-browser-real");
    if store.exists() {
        fs::rename(&store, &real_store).unwrap();
    } else {
        fs::create_dir_all(&real_store).unwrap();
    }
    let observations = store.join("observations");
    fs::create_dir_all(real_store.join("observations")).unwrap();
    std::os::unix::fs::symlink(&real_store, &store).unwrap();
    fs::create_dir_all(&browser_profile).unwrap();
    fs::write(browser_profile.join("tabs.json"), b"[]").unwrap();
    let persisted = harness
        .with_app(|app| app.config().cloud_relay.clone())
        .expect("enrolled cloud profile");

    // 1. Local sign-out keeps the browser profile on disk and succeeds cleanly.
    harness
        .dispatch(LocalDaemonRequest::LogoutCloudRelay(
            LogoutCloudRelayRequest {
                revoke_client: false,
                revoke_machine: false,
            },
        ))
        .expect("Row 1547: sign-out keeps browser profile instead of deleting it");
    assert!(browser_profile.join("tabs.json").exists());
    assert!(
        harness
            .with_app(|app| app.config().cloud_relay.clone())
            .is_none(),
        "the sign-out stands"
    );

    // 2. A permanent removal from Cloud still purges and reports browser data it could not remove.
    harness
        .block_on(
            harness
                .runtime_state()
                .persist_cloud_relay_profile(Some(persisted.clone())),
        )
        .unwrap();
    let removal = harness
        .block_on(
            harness
                .runtime_state()
                .mark_cloud_kernel_removal(persisted, crate::config::CloudKernelRemoval::Permanent),
        )
        .expect_err("a permanent removal must report browser data it could not remove")
        .to_string();
    assert!(
        removal.contains(crate::runtime::cloud_relay_control::CLOUD_KERNEL_UNLINKED_MESSAGE)
            && removal.contains("browser data was not fully removed")
            && removal.contains(&browser_profile.display().to_string())
            && removal.contains(&observations.display().to_string()),
        "{removal}"
    );
    assert!(browser_profile.join("tabs.json").exists());
    assert!(
        harness
            .with_app(|app| app.config().cloud_relay.clone())
            .is_some_and(|profile| profile.kernel_unlinked),
        "the permanent removal is recorded"
    );

    let _ = fixture.join().unwrap();
    drop(harness);
}

// Row 1547: crash recovery on daemon bootstrap — restarting while signed out keeps Account A's
// website sign-ins, and restarting after config switched to Account B (before account-owner.json
// could update) still isolates Account B onto its own profile.
#[test]
fn browser_account_owner_survives_restart_while_signed_out_and_recovers_if_crash_switched_account()
{
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let temp = crate::test_support::TestTempDir::new("kauth-browser-crash-recovery");
    let root = temp.path();
    std::env::set_var("CHARIOX_HOME", root);

    let mut base_config = DaemonConfig::for_tests();
    base_config.daemon_id = "kernel-a".into();
    base_config.host_machine_id = "machine-fixture".into();
    base_config.user_config.state.path = Some(root.join("a/state.db").to_string_lossy().into());

    let make_config = |owner: Option<&str>| {
        let mut config = base_config.clone();
        config.cloud_relay = owner.map(|user_id| crate::config::PersistedCloudRelayProfile {
            api_url: "https://cloud.example.test".into(),
            relay_url: "wss://relay.example.test".into(),
            issuer_id: "fixture".into(),
            account_id: format!("acct-{user_id}"),
            user_id: user_id.into(),
            email: format!("{user_id}@example.test"),
            account_slug: "fixture".into(),
            realm_id: format!("realm-{user_id}"),
            client_id: None,
            client_alias: None,
            machine_id: Some("machine-fixture".into()),
            machine_credential: None,
            kernel_id: Some("kernel-a".into()),
            kernel_credential: Some("synthetic-kernel-grant".into()),
            kernel_unlinked: false,
            kernel_removal_pending: false,
            kernel_public_key_thumbprint: None,
            cloud_session_token: None,
            cloud_session_expires_at_ms: None,
            token_expires_at_ms: None,
            direct_lease_public_key: None,
        });
        config
    };

    // 1. Account A boots and saves a website sign-in in the default local profile.
    let harness_a = LocalRouterTestHarness::with_config(make_config(Some("owner-a")));
    let account_a_profile = harness_a
        .runtime_state()
        .kernel_browser_profile_root(crate::session::DEFAULT_LOCAL_USER_ID);
    fs::create_dir_all(&account_a_profile).unwrap();
    fs::write(account_a_profile.join("tabs.json"), b"[\"account-a-site\"]").unwrap();
    drop(harness_a);

    // 2. Restarting while signed out (cloud_relay = None) keeps Account A's profile active.
    let harness_signed_out = LocalRouterTestHarness::with_config(make_config(None));
    assert_eq!(
        harness_signed_out
            .runtime_state()
            .kernel_browser_profile_root(crate::session::DEFAULT_LOCAL_USER_ID),
        account_a_profile,
        "restarting while signed out must keep Account A's website sign-ins active"
    );
    assert_eq!(
        fs::read_to_string(account_a_profile.join("tabs.json")).unwrap(),
        "[\"account-a-site\"]"
    );
    drop(harness_signed_out);

    // 3. Simulate a crash where config.toml already switched to Account B while account-owner.json
    // still names Account A: bootstrap must route Account B to its own isolated profile.
    let harness_b = LocalRouterTestHarness::with_config(make_config(Some("owner-b")));
    let account_b_profile = harness_b
        .runtime_state()
        .kernel_browser_profile_root(crate::session::DEFAULT_LOCAL_USER_ID);
    assert_ne!(
        account_b_profile, account_a_profile,
        "Account B after crash recovery must not inherit Account A's profile"
    );
    assert!(
        !account_b_profile.join("tabs.json").exists(),
        "Account B must start with a fresh browser profile"
    );
    assert_eq!(
        fs::read_to_string(account_a_profile.join("tabs.json")).unwrap(),
        "[\"account-a-site\"]",
        "Account A's profile files must remain intact on disk"
    );
    drop(harness_b);
}

pub fn device_start() -> serde_json::Value {
    serde_json::json!({"deviceCode":"synthetic-device", "userCode":"SAFE-CODE", "verificationUrl":"https://cloud.example.test/device", "expiresAt":"2099-01-01T00:00:00Z", "intervalSeconds":1})
}

/// A Cloud that answers each expected request in order and returns the request bodies it saw.
pub fn serve_cloud(
    listener: TcpListener,
    exchanges: Vec<(&'static str, &'static str, serde_json::Value)>,
) -> thread::JoinHandle<Vec<serde_json::Value>> {
    thread::spawn(move || {
        let mut observed = Vec::new();
        for (expected, status, response) in exchanges {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "Cloud fixture timed out waiting for {expected}"
                        );
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("Cloud fixture accept failed: {error}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut bytes = Vec::new();
            let (start, length) = loop {
                let mut chunk = [0; 4096];
                let count = stream.read(&mut chunk).unwrap();
                assert!(count > 0);
                bytes.extend_from_slice(&chunk[..count]);
                if let Some(end) = bytes.windows(4).position(|p| p == b"\r\n\r\n") {
                    let header = std::str::from_utf8(&bytes[..end]).unwrap();
                    assert_eq!(
                        header
                            .lines()
                            .next()
                            .unwrap()
                            .split_whitespace()
                            .nth(1)
                            .unwrap(),
                        expected
                    );
                    let length = header
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().unwrap())
                        })
                        .unwrap();
                    break (end + 4, length);
                }
            };
            while bytes.len() < start + length {
                let mut chunk = [0; 4096];
                let count = stream.read(&mut chunk).unwrap();
                assert!(count > 0);
                bytes.extend_from_slice(&chunk[..count]);
            }
            let body: serde_json::Value =
                serde_json::from_slice(&bytes[start..start + length]).unwrap();
            observed.push(body);
            let response = response.to_string();
            write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).unwrap();
        }
        observed
    })
}

#[test]
fn row_1575_logout_clears_cloud_directory_machines_and_relay_token_while_keeping_private_pairings()
{
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let temp = crate::test_support::TestTempDir::new("row1575-logout-cleanup");
    std::env::set_var("CHARIOX_HOME", temp.path());
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "kernel-row1575".into();
    config.host_machine_id = "machine-row1575".into();
    config.user_config.state.path = Some(temp.path().join("a/state.db").to_string_lossy().into());

    let profile = crate::config::PersistedCloudRelayProfile {
        api_url: "http://127.0.0.1:1".into(),
        relay_url: "wss://relay.example.test".into(),
        account_id: "account-1575".into(),
        user_id: "person-1575".into(),
        realm_id: "realm-1575".into(),
        machine_id: Some("machine-row1575".into()),
        kernel_id: Some("kernel-row1575".into()),
        kernel_credential: Some("synthetic-grant-1575".into()),
        ..Default::default()
    };
    let directory = crate::transport::relay_discovery::authorization::cloud_directory_key(&profile);

    let harness = LocalRouterTestHarness::with_config(config.clone());
    let room = new_room(&harness, "row1575-room");
    harness
        .block_on(harness.runtime_state().configure_relay_with_cloud_profile(
            Some("wss://relay.example.test".into()),
            Some("synthetic-five-minute-token".into()),
            Some(profile),
            false,
        ))
        .unwrap();

    let now_ms = crate::session::unix_epoch_ms();
    DaemonConfig::update_machine_registry(|machines| {
        machines.push(crate::config::PersistedMachineRegistration {
            machine_id: "cloud-peer-1".into(),
            display_name: Some("Alice Work Mac".into()),
            directory: Some(directory.clone()),
            approved: true,
            last_seen_ms: now_ms,
            ..Default::default()
        });
        machines.push(crate::config::PersistedMachineRegistration {
            machine_id: "private-peer-1".into(),
            display_name: Some("Local Lab Box".into()),
            directory: None,
            public_key_thumbprint: Some("b".repeat(64)),
            paired_at_ms: Some(now_ms),
            approved: true,
            last_seen_ms: now_ms,
        });
    })
    .unwrap();

    harness
        .dispatch_from_this_computer(LocalDaemonRequest::LogoutCloudRelay(
            LogoutCloudRelayRequest {
                revoke_client: false,
                revoke_machine: false,
            },
        ))
        .unwrap();

    // Row 1575: Cloud directory machine names/addresses and 5-minute Cloud relay token are cleared.
    let remaining = DaemonConfig::machine_registry_entries();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].machine_id, "private-peer-1");
    assert_eq!(remaining[0].directory, None);
    let raw_daemon_config = fs::read_to_string(temp.path().join("daemon/config.json")).unwrap();
    assert!(!raw_daemon_config.contains("Alice Work Mac"));
    assert!(!raw_daemon_config.contains(&directory));
    assert!(!raw_daemon_config.contains("synthetic-five-minute-token"));

    let raw_cloud_state = fs::read_to_string(temp.path().join("a/cloud-relay.json")).unwrap();
    assert!(!raw_cloud_state.contains("synthetic-five-minute-token"));
    harness.with_app(|app| {
        assert_eq!(app.config().cloud_relay, None);
        assert_eq!(app.config().relay_url, None);
        assert_eq!(app.config().relay_token, None);
        let inventory = app.remote_relay_inventory_projection_store().inventory();
        assert!(
            inventory
                .machines
                .iter()
                .all(|m| m.machine_id != "cloud-peer-1")
                && inventory
                    .offline_machines
                    .iter()
                    .all(|m| m.machine_id != "cloud-peer-1"),
            "signed-out Cloud directory machine must disappear from live inventory"
        );
    });

    // Row 1128 invariant preserved: local Room stays usable after sign-out.
    assert!(rooms_of_this_computer(&harness).contains(&room));
}

#[test]
fn row_2078_sign_out_clears_workflow_notification_kernel_presence_and_re_sign_in_emits_no_false_online(
) {
    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let temp = crate::test_support::TestTempDir::new("row2078-signout-presence");
    std::env::set_var("CHARIOX_HOME", temp.path());
    let mut config = DaemonConfig::for_tests();
    config.daemon_id = "kernel-row2078".into();
    config.host_machine_id = "machine-row2078".into();
    config.user_config.state.path = Some(temp.path().join("a/state.db").to_string_lossy().into());

    let profile = crate::config::PersistedCloudRelayProfile {
        api_url: "http://127.0.0.1:1".into(),
        relay_url: "wss://relay.example.test".into(),
        account_id: "account-2078".into(),
        user_id: "person-2078".into(),
        realm_id: "realm-2078".into(),
        machine_id: Some("machine-row2078".into()),
        kernel_id: Some("kernel-row2078".into()),
        kernel_credential: Some("synthetic-grant-2078".into()),
        ..Default::default()
    };
    let list = |kernels: Vec<(&str, &str, &str)>, at_ms: u64| {
        crate::runtime::kernel_presence::KernelPresenceSeen::List {
            kernels: kernels
                .into_iter()
                .map(|(kernel_id, machine_id, name)| {
                    crate::runtime::kernel_presence::ListedKernel {
                        kernel_id: kernel_id.into(),
                        machine_id: machine_id.into(),
                        name: Some(name.into()),
                        started_at_ms: None,
                    }
                })
                .collect(),
            at_ms,
            over_own_link: true,
        }
    };

    let harness = LocalRouterTestHarness::with_config(config.clone());
    harness
        .block_on(harness.runtime_state().configure_relay_with_cloud_profile(
            Some("wss://relay.example.test".into()),
            Some("synthetic-token-2078".into()),
            Some(profile.clone()),
            false,
        ))
        .unwrap();

    let dispatch_as_grant =
        |harness: &LocalRouterTestHarness, grant: &str, request: LocalDaemonRequest| {
            let caller = crate::runtime::command::KernelCaller {
                caller_id: grant.into(),
                user_id: Some("person-2078".into()),
                connection_class: Some(crate::local::KernelConnectionClass::ExternalAgent),
                ..Default::default()
            };
            harness.dispatch_with_caller(request, caller)
        };

    // Subscribe the signed-in owner to the Kernel presence source before recording presence.
    let room = new_room(&harness, "row2078-room");
    let grant = harness.runtime_state().insert_access_grant_for_test(&room);
    let list_sources: LocalDaemonRequest =
        serde_json::from_value(serde_json::json!({"ListNotificationSources": {}})).unwrap();
    let LocalDaemonResponse::NotificationSources { sources } =
        dispatch_as_grant(&harness, &grant, list_sources).unwrap()
    else {
        panic!("expected NotificationSources response");
    };
    let source = sources
        .into_iter()
        .find(|s| s.kind == crate::local::NotificationSourceKind::KernelPresence)
        .expect("signed-in owner must have Kernel presence source");
    dispatch_as_grant(
        &harness,
        &grant,
        LocalDaemonRequest::SubscribeEvents(crate::local::SubscribeEventsRequest {
            targets: Vec::new(),
            sources: vec![source.source_id.clone()],
            like: None,
        }),
    )
    .unwrap();

    let now = crate::session::unix_epoch_ms();
    // Record two of the account's other machines; drop work-mac offline so the ledger holds both
    // an online machine and an offline machine.
    harness
        .runtime_state()
        .owned
        .record_kernel_presence(&list(
            vec![
                ("kernel-studio", "machine-studio", "Alice Studio"),
                ("kernel-work", "machine-work", "Alice Work Mac"),
            ],
            now + 10,
        ))
        .unwrap();
    harness
        .runtime_state()
        .owned
        .record_kernel_presence(&list(
            vec![("kernel-studio", "machine-studio", "Alice Studio")],
            now + 20,
        ))
        .unwrap();
    harness.runtime_state().owned.route_workflow_notifications();

    let before_logout = harness
        .runtime_state()
        .durable_state_store()
        .kernel_presence_ledger()
        .unwrap()
        .expect("kernel presence ledger must be populated before sign-out");
    assert!(before_logout.contains("Alice Studio"));
    assert!(before_logout.contains("Alice Work Mac"));

    // Queue a stale live list in the projection feed right before sign-out; retirement must drop it.
    let projection = harness
        .runtime_state()
        .owned
        .notification_inventory_projection
        .clone();
    projection.kernel_presence_feed().report([list(
        vec![("kernel-studio", "machine-studio", "Alice Studio")],
        now + 25,
    )]);

    harness
        .dispatch_from_this_computer(LocalDaemonRequest::LogoutCloudRelay(
            LogoutCloudRelayRequest {
                revoke_client: false,
                revoke_machine: false,
            },
        ))
        .unwrap();

    // Row 2078: after sign-out, workflow_notification_kernel_presence no longer holds the account's
    // other machines, and any queued pre-sign-out machine list was dropped from the feed.
    assert_eq!(
        harness
            .runtime_state()
            .durable_state_store()
            .kernel_presence_ledger()
            .unwrap(),
        None,
        "sign-out must clear workflow_notification_kernel_presence"
    );
    assert!(
        projection.kernel_presence_feed().take().is_empty(),
        "sign-out must drop queued pre-retirement machine lists from the presence feed"
    );

    // Same person signs in again: the first live list holding both machines (including the one
    // previously offline before sign-out) must join silently with no false 'came online' notice.
    harness
        .block_on(harness.runtime_state().configure_relay_with_cloud_profile(
            Some("wss://relay.example.test".into()),
            Some("synthetic-token-2078-2".into()),
            Some(profile),
            false,
        ))
        .unwrap();
    harness
        .runtime_state()
        .owned
        .record_kernel_presence(&list(
            vec![
                ("kernel-studio", "machine-studio", "Alice Studio"),
                ("kernel-work", "machine-work", "Alice Work Mac"),
            ],
            now + 40,
        ))
        .unwrap();
    harness.runtime_state().owned.route_workflow_notifications();

    let events = match dispatch_as_grant(
        &harness,
        &grant,
        LocalDaemonRequest::WaitEvents(crate::local::WaitEventsRequest {
            since: Some(0),
            timeout_ms: 0,
            limit: 64,
        }),
    )
    .unwrap()
    {
        LocalDaemonResponse::EventsListed { events, .. } => events,
        other => panic!("expected EventsListed response, got {other:?}"),
    };
    let summaries: Vec<&str> = events.iter().map(|e| e.summary.as_str()).collect();
    assert_eq!(
        summaries,
        vec!["Alice Work Mac went offline"],
        "re-signing in after sign-out must not emit false 'came online' notices: {summaries:?}"
    );
    let after_cursor = events.last().map_or(0, |e| e.cursor);

    // Real transitions after re-sign-in still fire normally.
    harness
        .runtime_state()
        .owned
        .record_kernel_presence(&list(
            vec![("kernel-work", "machine-work", "Alice Work Mac")],
            now + 50,
        ))
        .unwrap();
    harness.runtime_state().owned.route_workflow_notifications();
    let next_events = match dispatch_as_grant(
        &harness,
        &grant,
        LocalDaemonRequest::WaitEvents(crate::local::WaitEventsRequest {
            since: Some(after_cursor),
            timeout_ms: 0,
            limit: 64,
        }),
    )
    .unwrap()
    {
        LocalDaemonResponse::EventsListed { events, .. } => events,
        other => panic!("expected EventsListed response, got {other:?}"),
    };
    assert_eq!(
        next_events
            .iter()
            .map(|e| e.summary.as_str())
            .collect::<Vec<_>>(),
        vec!["Alice Studio went offline"]
    );

    // Crash-recovery on startup: if a leftover Cloud-owner ledger is present while signed out,
    // starting DaemonApp prunes it; a local-owner ledger for a private relay is kept.
    harness
        .dispatch_from_this_computer(LocalDaemonRequest::LogoutCloudRelay(
            LogoutCloudRelayRequest {
                revoke_client: false,
                revoke_machine: false,
            },
        ))
        .unwrap();
    let db_path = temp.path().join("a/state.db");
    drop(harness);

    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let stale = r#"{"owner":"person-2078","kernels":{"kernel-studio":{"machine_id":"machine-studio","name":"Alice Studio","started_at_ms":null,"last_seen_ms":1,"online":true}},"link_lost_at_ms":null,"degraded_since_ms":null,"settling":false}"#;
        conn.execute(
            "INSERT INTO workflow_notification_kernel_presence VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET ledger_json=excluded.ledger_json",
            [stale],
        )
        .unwrap();
    }
    let restarted = LocalRouterTestHarness::with_config(config.clone());
    assert_eq!(
        restarted
            .runtime_state()
            .durable_state_store()
            .kernel_presence_ledger()
            .unwrap(),
        None,
        "startup while signed out must clear a leftover Cloud-owner kernel presence ledger"
    );
    drop(restarted);

    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        let local_ledger = format!(
            r#"{{"owner":"{}","kernels":{{"kernel-priv":{{"machine_id":"machine-priv","name":"Private Lab","started_at_ms":null,"last_seen_ms":1,"online":true}}}},"link_lost_at_ms":null,"degraded_since_ms":null,"settling":false}}"#,
            crate::session::DEFAULT_LOCAL_USER_ID
        );
        conn.execute(
            "INSERT INTO workflow_notification_kernel_presence VALUES (1, ?1)
             ON CONFLICT(id) DO UPDATE SET ledger_json=excluded.ledger_json",
            [local_ledger],
        )
        .unwrap();
    }
    let restarted_local = LocalRouterTestHarness::with_config(config);
    assert!(
        restarted_local
            .runtime_state()
            .durable_state_store()
            .kernel_presence_ledger()
            .unwrap()
            .is_some_and(|raw| raw.contains("Private Lab")),
        "startup while signed out must keep a local-owner private-relay kernel presence ledger"
    );
}
