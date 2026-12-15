use super::*;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use crate::protocol::RelayConnectionRole;
use crate::registry::{PeerHandle, RelaySender};
use crate::revocation_sync::apply_revocations_document;

fn peer_addr(port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port)
}

fn insert_live_registration(
    registry: &mut RelayRegistry,
    realm_id: &str,
    registration: DaemonRegistration,
    port: u16,
) -> DaemonKey {
    let key = DaemonKey::new(realm_id, registration.daemon_id.clone());
    let addr = peer_addr(port);
    let (sender, _receiver) = RelaySender::detached_channel(1);
    registry.daemons.insert(key.clone(), registration.clone());
    registry.peers.insert(
        addr,
        PeerHandle {
            sender: sender.clone(),
            role: RelayConnectionRole::Daemon,
            realm_id: Some(realm_id.to_string()),
            identity: None,
            allowed_actions: Vec::new(),
            allowed_targets: None,
            daemon_registration: Some(registration),
            client_daemon_key: None,
        },
    );
    registry.daemon_peers.insert(key.clone(), addr);
    registry
        .route_index()
        .set_daemon_sender(key.clone(), sender);
    key
}

#[test]
fn server_revocation_registry_gates_the_attached_verifier() {
    let mut claims = BTreeMap::new();
    claims.insert(
        "client-token".to_string(),
        scoped_claim(
            "client-token-id",
            "client-1",
            RelaySubjectKind::Client,
            "realm-a",
            vec![RelayAction::ClientConnect],
            Some(vec!["daemon-1"]),
        ),
    );
    let server = RelayServer::with_auth_verifier(
        RelayConfig {
            host: "127.0.0.1".to_string(),
            port: 0,
            shared_token: None,
        },
        RelayAuthVerifier::ScopedToken(ScopedTokenVerifier::new(claims, BTreeMap::new(), Some(10))),
    );
    let request = || RelayAuthRequest {
        token: "client-token",
        action: RelayAction::ClientConnect,
        target: Some("daemon-1"),
    };

    server
        .auth_verifier()
        .verify(request())
        .expect("token verifies before revocation");

    // Feeding the server's registry gates the verifier the server actually
    // uses, proving the registry is wired into construction.
    server.revocations().revoke_token_id("client-token-id", 100);
    assert_eq!(
        server
            .auth_verifier()
            .verify(request())
            .expect_err("revoked token is rejected by the server verifier"),
        RelayAuthError::TokenRevoked
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn subject_revocation_evicts_old_kernel_and_machine_issued_client_only() {
    let mut old_kernel = scoped_claim(
        "old-kernel-jti",
        "kernel-old",
        RelaySubjectKind::Kernel,
        "realm-a",
        vec![RelayAction::DaemonRegister],
        None,
    );
    old_kernel.account_id = Some("account-1".to_string());
    old_kernel.machine_id = Some("machine-old".to_string());
    let mut replacement = scoped_claim(
        "replacement-jti",
        "kernel-replacement",
        RelaySubjectKind::Kernel,
        "realm-a",
        vec![RelayAction::DaemonRegister],
        None,
    );
    replacement.account_id = Some("account-1".to_string());
    replacement.machine_id = Some("machine-replacement".to_string());
    let mut controller = scoped_claim(
        "controller-jti",
        "controller-client",
        RelaySubjectKind::Client,
        "realm-a",
        vec![RelayAction::ClientConnect],
        Some(vec!["kernel-replacement"]),
    );
    controller.account_id = Some("account-1".to_string());
    controller.client_id = Some("controller-client".to_string());
    let mut old_machine_client = scoped_claim(
        "old-machine-client-jti",
        "old-machine-client",
        RelaySubjectKind::Client,
        "realm-a",
        vec![RelayAction::ClientConnect],
        Some(vec!["kernel-replacement"]),
    );
    old_machine_client.account_id = Some("account-1".to_string());
    old_machine_client.machine_id = Some("machine-old".to_string());
    old_machine_client.client_id = Some("old-machine-client".to_string());

    let server = Arc::new(RelayServer::with_auth_verifier(
        RelayConfig {
            host: "127.0.0.1".to_string(),
            port: 0,
            shared_token: None,
        },
        RelayAuthVerifier::ScopedToken(ScopedTokenVerifier::new(
            BTreeMap::from([
                ("old-kernel-token".to_string(), old_kernel),
                ("replacement-token".to_string(), replacement),
                ("controller-token".to_string(), controller),
                ("old-machine-client-token".to_string(), old_machine_client),
            ]),
            BTreeMap::new(),
            Some(10),
        )),
    ));
    let listener = server
        .bind_listener()
        .await
        .expect("relay listener should bind");
    let addr = listener.local_addr().expect("listener should have addr");
    let registry = server.registry();
    let running_server = Arc::clone(&server);
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(async move {
        running_server
            .run_listener_until(listener, async {
                let _ = shutdown_rx.await;
            })
            .await
            .expect("relay server should run");
    });
    let url = format!("ws://{}:{}", addr.ip(), addr.port());

    let (mut old_socket, old_socket_handshake) = connect_async_with_retry(&url)
        .await
        .expect("old kernel should connect");
    let (mut replacement_socket, replacement_socket_handshake) = connect_async_with_retry(&url)
        .await
        .expect("replacement kernel should connect");
    for (socket, handshake, registration) in [
        (
            &mut old_socket,
            &old_socket_handshake,
            test_registration_with_token(
                "kernel-old",
                "machine-old",
                "Linux",
                10,
                "old-kernel-token",
            ),
        ),
        (
            &mut replacement_socket,
            &replacement_socket_handshake,
            test_registration_with_token(
                "kernel-replacement",
                "machine-replacement",
                "Linux",
                20,
                "replacement-token",
            ),
        ),
    ] {
        socket
            .send(Message::Text(
                serde_json::to_string(&signed_register(&url, handshake, registration))
                    .expect("registration should serialize")
                    .into(),
            ))
            .await
            .expect("registration should send");
    }
    sleep(Duration::from_millis(50)).await;

    let (mut controller_socket, _) = connect_async_with_retry(&url)
        .await
        .expect("controller should connect");
    controller_socket
        .send(Message::Text(
            serde_json::to_string(&RelayEnvelope::ClientConnect {
                auth_token: "controller-token".to_string(),
                target: crate::protocol::ClientTarget {
                    daemon_id: Some("kernel-replacement".to_string()),
                    daemon_alias: None,
                },
            })
            .expect("client connect should serialize")
            .into(),
        ))
        .await
        .expect("client connect should send");
    match controller_socket.next().await {
        Some(Ok(Message::Text(text))) => assert!(matches!(
            serde_json::from_str::<RelayEnvelope>(&text).expect("connect should decode"),
            RelayEnvelope::ClientConnected { .. }
        )),
        other => panic!("unexpected controller connect response: {other:?}"),
    }
    let (mut old_machine_client_socket, _) = connect_async_with_retry(&url)
        .await
        .expect("old-machine-issued client should connect before revocation");
    old_machine_client_socket
        .send(Message::Text(
            serde_json::to_string(&RelayEnvelope::ClientConnect {
                auth_token: "old-machine-client-token".to_string(),
                target: crate::protocol::ClientTarget {
                    daemon_id: Some("kernel-replacement".to_string()),
                    daemon_alias: None,
                },
            })
            .expect("client connect should serialize")
            .into(),
        ))
        .await
        .expect("old-machine-issued client connect should send");
    match old_machine_client_socket.next().await {
        Some(Ok(Message::Text(text))) => assert!(matches!(
            serde_json::from_str::<RelayEnvelope>(&text).expect("connect should decode"),
            RelayEnvelope::ClientConnected { .. }
        )),
        other => panic!("unexpected old-machine-issued client response: {other:?}"),
    }

    let revocations = serde_json::json!({
        "revocations": [
            {
                "accountId": "account-1",
                "subjectKind": "MACHINE",
                "subject": "machine-old"
            },
            {
                "accountId": "account-1",
                "subjectKind": "KERNEL",
                "subject": "kernel-old"
            }
        ]
    })
    .to_string();
    assert_eq!(
        apply_revocations_document(&revocations, &server.revocations(), 10)
            .expect("revocations should apply"),
        2
    );

    loop {
        match timeout(Duration::from_millis(500), old_socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                if let RelayEnvelope::Close { reason, .. } =
                    serde_json::from_str::<RelayEnvelope>(&text).expect("close should decode")
                {
                    assert_eq!(reason, "relay token revoked");
                    break;
                }
            }
            Ok(Some(Ok(Message::Ping(_)))) | Ok(Some(Ok(Message::Pong(_)))) => {}
            Ok(other) => panic!("old kernel closed without revocation notice: {other:?}"),
            Err(_) => panic!("old kernel was not evicted after revocation"),
        }
    }
    loop {
        match timeout(Duration::from_millis(500), old_machine_client_socket.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => {
                if let RelayEnvelope::Close { reason, .. } =
                    serde_json::from_str::<RelayEnvelope>(&text).expect("close should decode")
                {
                    assert_eq!(reason, "relay token revoked");
                    break;
                }
            }
            Ok(Some(Ok(Message::Ping(_)))) | Ok(Some(Ok(Message::Pong(_)))) => {}
            Ok(other) => {
                panic!("old-machine-issued client closed without revocation notice: {other:?}")
            }
            Err(_) => panic!("old-machine-issued client was not evicted after revocation"),
        }
    }
    sleep(Duration::from_millis(50)).await;

    let connected_subjects = registry
        .read()
        .await
        .peers
        .values()
        .filter_map(|peer| {
            peer.identity
                .as_ref()
                .map(|identity| identity.subject.clone())
        })
        .collect::<Vec<_>>();
    assert!(!connected_subjects
        .iter()
        .any(|subject| subject == "kernel-old"));
    assert!(!connected_subjects
        .iter()
        .any(|subject| subject == "old-machine-client"));
    assert!(connected_subjects
        .iter()
        .any(|subject| subject == "kernel-replacement"));
    assert!(connected_subjects
        .iter()
        .any(|subject| subject == "controller-client"));
    for (label, socket) in [
        ("replacement kernel", &mut replacement_socket),
        ("controller", &mut controller_socket),
    ] {
        match timeout(Duration::from_millis(100), socket.next()).await {
            Err(_) | Ok(Some(Ok(Message::Ping(_)))) | Ok(Some(Ok(Message::Pong(_)))) => {}
            Ok(Some(Ok(Message::Text(text)))) => {
                let envelope = serde_json::from_str::<RelayEnvelope>(&text)
                    .expect("surviving text frame should decode");
                assert!(
                    !matches!(envelope, RelayEnvelope::Close { .. }),
                    "{label} was collateral damage from old-kernel revocation"
                );
            }
            Ok(other) => panic!("{label} closed after unrelated revocation: {other:?}"),
        }
    }

    assert_eq!(
        server
            .auth_verifier()
            .verify(RelayAuthRequest {
                token: "old-kernel-token",
                action: RelayAction::DaemonRegister,
                target: None,
            })
            .expect_err("old kernel must be denied on new admission"),
        RelayAuthError::TokenRevoked
    );
    assert_eq!(
        server
            .auth_verifier()
            .verify(RelayAuthRequest {
                token: "old-machine-client-token",
                action: RelayAction::ClientConnect,
                target: Some("kernel-replacement"),
            })
            .expect_err("old-machine-issued client must be denied on new admission"),
        RelayAuthError::TokenRevoked
    );
    server
        .auth_verifier()
        .verify(RelayAuthRequest {
            token: "replacement-token",
            action: RelayAction::DaemonRegister,
            target: None,
        })
        .expect("replacement remains admitted");
    server
        .auth_verifier()
        .verify(RelayAuthRequest {
            token: "controller-token",
            action: RelayAction::ClientConnect,
            target: Some("kernel-replacement"),
        })
        .expect("controller remains admitted");

    let _ = controller_socket.close(None).await;
    let _ = replacement_socket.close(None).await;
    let _ = shutdown_tx.send(());
    server_task.await.expect("server task should join");
}

#[tokio::test(flavor = "current_thread")]
async fn server_binds_listener() {
    let server = RelayServer::new(RelayConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        shared_token: None,
    });
    let listener = server
        .bind_listener()
        .await
        .expect("relay listener should bind");
    let local_addr = listener
        .local_addr()
        .expect("listener should have local addr");
    assert_eq!(local_addr.ip().to_string(), "127.0.0.1");
}

// Row 682: a kernel listed again under another start is a new process, so a kernel that follows
// the list tells a restart from a reconnect.
#[test]
fn a_listed_kernel_carries_the_start_of_its_process() {
    let mut registry = RelayRegistry::default();
    let started = |registry: &RelayRegistry, kernel_id: &str| {
        registry
            .live_kernels_for_machine("machine-a")
            .into_iter()
            .find(|kernel| kernel.kernel_id == kernel_id)
            .expect("the kernel is listed")
            .kernel_started_at_ms
    };
    insert_live_registration(
        &mut registry,
        DEFAULT_RELAY_REALM_ID,
        test_registration("daemon-a", "machine-a", "macOS", 10),
        10_001,
    );
    insert_live_registration(
        &mut registry,
        DEFAULT_RELAY_REALM_ID,
        test_registration("daemon-b", "machine-a", "macOS", 0),
        10_002,
    );
    assert_eq!(started(&registry, "daemon-a"), Some(10));
    assert_eq!(
        started(&registry, "daemon-b"),
        None,
        "a registration without a start tells none"
    );
    insert_live_registration(
        &mut registry,
        DEFAULT_RELAY_REALM_ID,
        test_registration("daemon-a", "machine-a", "macOS", 30),
        10_003,
    );
    assert_eq!(started(&registry, "daemon-a"), Some(30));
    // The field is absent on the wire when the kernel did not say.
    let listed = serde_json::to_value(registry.live_kernels_for_machine("machine-a")).unwrap();
    let wire = |kernel_id: &str| {
        listed
            .as_array()
            .unwrap()
            .iter()
            .find(|kernel| kernel["kernel_id"] == kernel_id)
            .unwrap()
            .get("kernel_started_at_ms")
            .cloned()
    };
    assert_eq!(wire("daemon-a"), Some(serde_json::json!(30)));
    assert_eq!(wire("daemon-b"), None);
}

#[test]
fn relay_aliases_differentiate_kernels_on_same_machine() {
    let mut registry = RelayRegistry::default();
    insert_live_registration(
        &mut registry,
        DEFAULT_RELAY_REALM_ID,
        test_registration("daemon-a", "shared-machine", "macOS", 10),
        10_001,
    );
    insert_live_registration(
        &mut registry,
        DEFAULT_RELAY_REALM_ID,
        test_registration("daemon-b", "shared-machine", "macOS", 20),
        10_002,
    );

    let machines = registry.live_machines();
    assert_eq!(machines.len(), 1);
    assert_eq!(machines[0].machine_id, "shared-machine");
    assert_eq!(machines[0].kernel_count, 2);
    assert_eq!(machines[0].machine_alias.as_deref(), Some("macOS computer"));

    let kernels = registry.live_kernels_for_machine("shared-machine");
    assert_eq!(kernels.len(), 2);
    assert_eq!(kernels[0].kernel_id, "daemon-a");
    assert_eq!(kernels[0].relay_alias.as_deref(), Some("macOS computer"));
    assert_eq!(kernels[1].kernel_id, "daemon-b");
    assert_eq!(kernels[1].relay_alias.as_deref(), Some("macOS computer-2"));

    let exact = registry.live_kernels_for_machine("macOS computer-2");
    assert_eq!(exact.len(), 1);
    assert_eq!(exact[0].kernel_id, "daemon-b");
    assert_eq!(
        registry
            .live_kernel("macOS computer-2")
            .expect("relay alias should resolve to a kernel")
            .kernel_id,
        "daemon-b"
    );
}

#[test]
fn relay_registry_scopes_metadata_and_aliases_by_realm() {
    let mut registry = RelayRegistry::default();
    let mut realm_a = test_registration("daemon-a", "machine-a", "Linux", 10);
    realm_a.daemon_alias = Some("shared".to_string());
    realm_a.public_key = "public-key-a".to_string();
    let mut realm_b = test_registration("daemon-b", "machine-b", "Linux", 10);
    realm_b.daemon_alias = Some("shared".to_string());
    realm_b.public_key = "public-key-b".to_string();

    insert_live_registration(&mut registry, "realm-a", realm_a, 10_003);
    insert_live_registration(&mut registry, "realm-b", realm_b, 10_004);

    assert_eq!(registry.daemon_count(), 2);
    assert_eq!(registry.live_machines_in_realm("realm-a").len(), 1);
    assert_eq!(
        registry.live_machines_in_realm("realm-a")[0].machine_id,
        "machine-a"
    );
    assert_eq!(registry.live_machines_in_realm("realm-b").len(), 1);
    assert_eq!(
        registry.live_machines_in_realm("realm-b")[0].machine_id,
        "machine-b"
    );

    assert_eq!(
        registry
            .live_kernel_in_realm("realm-a", "shared")
            .expect("realm A alias should resolve")
            .public_key,
        "public-key-a"
    );
    assert_eq!(
        registry
            .live_kernel_in_realm("realm-b", "shared")
            .expect("realm B alias should resolve")
            .public_key,
        "public-key-b"
    );
}

#[test]
fn relay_metadata_ignores_temporary_peer_transport_registrations() {
    let mut registry = RelayRegistry::default();
    let mut home = test_registration("home-kernel", "machine-a", "Linux", 10);
    home.daemon_alias = Some("home".to_string());
    let mut temporary = test_registration("home-kernel:peer-tmp:req-1", "machine-a", "Linux", 20);
    temporary.daemon_alias = Some("home".to_string());
    temporary.kernel_alias = Some("home".to_string());
    temporary.capabilities = vec!["relay_peer_transport".to_string()];
    temporary.available_providers = Vec::new();
    temporary.accepting_remote_leases = false;

    insert_live_registration(&mut registry, DEFAULT_RELAY_REALM_ID, home, 10_005);
    registry.daemons.insert(
        DaemonKey::new(DEFAULT_RELAY_REALM_ID, "home-kernel:peer-tmp:req-1"),
        temporary,
    );

    let machines = registry.live_machines();
    assert_eq!(machines.len(), 1);
    assert_eq!(machines[0].kernel_count, 1);

    let kernels = registry.live_kernels_for_machine("machine-a");
    assert_eq!(kernels.len(), 1);
    assert_eq!(kernels[0].kernel_id, "home-kernel");

    assert_eq!(
        registry
            .live_kernel("home")
            .expect("real home alias should resolve")
            .kernel_id,
        "home-kernel"
    );
    assert!(
        registry.live_kernel("home-kernel:peer-tmp:req-1").is_none(),
        "temporary peer transport sockets are not live kernels"
    );
}

#[test]
fn metadata_scope_counts_and_provider_metadata_include_only_permitted_targets() {
    let mut registry = RelayRegistry::default();
    let mut one = test_registration("kernel-one", "machine-one", "Linux", 10);
    one.available_providers = vec!["codex".into()];
    let mut two = one.clone();
    two.daemon_id = "kernel-two".into();
    // A foreign registration cannot borrow a permitted canonical ID as its alias.
    two.kernel_alias = Some("kernel-one".into());
    two.available_providers = vec!["claude".into()];
    insert_live_registration(&mut registry, "realm-a", one, 10001);
    insert_live_registration(&mut registry, "realm-a", two, 10002);
    let targets = vec!["kernel-one".to_string()];
    let machines = registry.live_machines_in_realm_with_targets("realm-a", Some(&targets));
    assert_eq!(machines.len(), 1);
    assert_eq!(machines[0].kernel_count, 1);
    assert_eq!(machines[0].available_providers, vec!["codex"]);
    let kernels = registry.live_kernels_for_machine_in_realm("realm-a", "machine-one");
    let visible: Vec<_> = kernels
        .into_iter()
        .filter(|kernel| super::super::metadata_scope::kernel_is_permitted(kernel, Some(&targets)))
        .collect();
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].kernel_id, "kernel-one");
    assert!(registry
        .live_machines_in_realm_with_targets("realm-a", Some(&[]))
        .is_empty());
}

// MP-08 / MP-10 / MP-11: registered names survive discovery and kernel churn.
#[test]
fn registered_machine_name_is_shared_by_every_presence_projection() {
    let mut registry = RelayRegistry::default();
    for (id, started, port) in [("omarchy.43119", 20, 11001), ("omarchy.43120", 30, 11002)] {
        let mut registration = test_registration(id, "machine-omarchy", "Linux", started);
        registration.machine_alias = (id == "omarchy.43119").then(|| "omarchy".into());
        insert_live_registration(&mut registry, DEFAULT_RELAY_REALM_ID, registration, port);
    }
    let assert_name = |registry: &RelayRegistry| {
        assert_eq!(
            registry.live_machines()[0].machine_alias.as_deref(),
            Some("omarchy")
        );
        let kernels = registry.live_kernels_for_machine("machine-omarchy");
        assert_eq!(kernels.len(), 2);
        assert_eq!(registry.live_kernels_for_machine("omarchy").len(), 2);
        for kernel in kernels {
            assert_eq!(kernel.machine_alias.as_deref(), Some("omarchy"));
            assert_eq!(
                registry
                    .live_kernel(&kernel.kernel_id)
                    .unwrap()
                    .machine_alias
                    .as_deref(),
                Some("omarchy")
            );
        }
    };
    assert_name(&registry);
    insert_live_registration(
        &mut registry,
        DEFAULT_RELAY_REALM_ID,
        test_registration("unrelated", "another-machine", "Linux", 1),
        11003,
    );
    assert_eq!(
        registry
            .live_machines()
            .iter()
            .find(|machine| machine.machine_id == "machine-omarchy")
            .unwrap()
            .machine_alias
            .as_deref(),
        Some("omarchy")
    );
    for kernel in registry.live_kernels_for_machine("machine-omarchy") {
        assert_eq!(kernel.machine_alias.as_deref(), Some("omarchy"));
    }
}

// A name the owner chose on a newer kernel of the computer is the machine's name for all its
// kernels, though the oldest kernel still registers the OS's name; the OS's name stays beside it.
#[test]
fn a_chosen_machine_name_beats_the_os_name_every_kernel_of_the_computer_shows() {
    let mut registry = RelayRegistry::default();
    for (id, started, port, chosen) in [
        ("studio.43119", 20, 11001, false),
        ("studio.43120", 30, 11002, true),
    ] {
        let mut registration = test_registration(id, "machine-studio", "macOS", started);
        registration.machine_alias = Some(
            if chosen {
                "Studio Mac"
            } else {
                "MacBook-Pro-3"
            }
            .into(),
        );
        registration.os_machine_name = Some("MacBook-Pro-3".into());
        registration.machine_name_chosen = chosen;
        insert_live_registration(&mut registry, DEFAULT_RELAY_REALM_ID, registration, port);
    }
    let machine = &registry.live_machines()[0];
    assert_eq!(machine.machine_alias.as_deref(), Some("Studio Mac"));
    assert_eq!(machine.os_machine_name.as_deref(), Some("MacBook-Pro-3"));
    assert!(machine.machine_name_chosen);
    for kernel in registry.live_kernels_for_machine("machine-studio") {
        assert_eq!(kernel.machine_alias.as_deref(), Some("Studio Mac"));
    }
}

// MP-08 / MP-11: an unnamed machine shows a plain label, never its raw machine id.
#[test]
fn unnamed_machine_label_is_friendly_and_does_not_depend_on_inventory_order() {
    let mut registry = RelayRegistry::default();
    let mut registration = test_registration("kernel-a", "stable-machine-id", "Linux", 20);
    registration.machine_alias = Some("   ".into());
    insert_live_registration(&mut registry, DEFAULT_RELAY_REALM_ID, registration, 11004);
    assert_eq!(
        registry.live_machines()[0].machine_alias.as_deref(),
        Some("Linux computer")
    );
    assert_eq!(
        registry
            .live_kernel("kernel-a")
            .unwrap()
            .machine_alias
            .as_deref(),
        Some("Linux computer")
    );
    let mut nameless = test_registration("kernel-b", "other-machine-id", "Linux", 10);
    nameless.os_name = None;
    insert_live_registration(&mut registry, DEFAULT_RELAY_REALM_ID, nameless, 11005);
    let label = |machine_id: &str| {
        registry
            .live_machines()
            .into_iter()
            .find(|machine| machine.machine_id == machine_id)
            .and_then(|machine| machine.machine_alias)
    };
    assert_eq!(
        label("other-machine-id").as_deref(),
        Some("Unnamed computer")
    );
    assert_eq!(
        label("stable-machine-id").as_deref(),
        Some("Linux computer")
    );
}

fn update_needed_kernel(
    machine_id: &str,
    refused_at: std::time::Instant,
) -> crate::registry::UpdateNeededKernel {
    crate::registry::UpdateNeededKernel {
        machine_id: machine_id.to_string(),
        machine_alias: Some("old-box".to_string()),
        local_protocol: Some(1011),
        refused_at,
    }
}

// A stopped old kernel stops retrying: its entry leaves the machine list once it is older than
// any retry, and the machine with it when it had no other kernel.
#[test]
fn an_update_needed_kernel_leaves_the_list_when_it_stops_retrying() {
    let mut registry = RelayRegistry::default();
    let now = std::time::Instant::now();
    registry.record_update_needed_kernel(
        DaemonKey::new("realm", "old-kernel"),
        update_needed_kernel("old-machine", now),
    );
    let listed = registry.live_machines_in_realm_with_targets("realm", None);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].machine_alias.as_deref(), Some("old-box"));
    assert_eq!(listed[0].kernel_count, 0);
    assert_eq!(
        registry.live_machines_in_realm_with_targets("realm", Some(&["other".to_string()])),
        Vec::new(),
        "a client limited to other kernels does not see it"
    );
    assert_eq!(
        registry.live_machines_in_realm_with_targets("other-realm", None),
        Vec::new()
    );

    registry.record_update_needed_kernel(
        DaemonKey::new("realm", "old-kernel"),
        update_needed_kernel(
            "old-machine",
            now - crate::registry::UPDATE_NEEDED_KERNEL_TTL,
        ),
    );
    assert_eq!(
        registry.live_machines_in_realm_with_targets("realm", None),
        Vec::new()
    );
}

// The same kernel registered live: a refused attempt under its id says nothing about it.
#[tokio::test]
async fn a_live_kernel_is_never_listed_as_update_needed() {
    let mut registry = RelayRegistry::default();
    let key = insert_live_registration(
        &mut registry,
        "realm",
        test_registration("live-kernel", "machine-1", "Linux", 1),
        4100,
    );
    registry.record_update_needed_kernel(
        key,
        update_needed_kernel("machine-1", std::time::Instant::now()),
    );
    assert!(registry
        .live_machines_in_realm_with_targets("realm", None)
        .iter()
        .all(|machine| machine.update_needed_kernels.is_empty()));
}
