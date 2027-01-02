// SPDX-License-Identifier: AGPL-3.0-only

use super::support::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use crate::runtime::terminal_pairings::public_key_thumbprint;

#[test]
fn direct_signal_paired_machines_exchange_a_real_webrtc_ping_without_relay() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("direct-signal", || async {
        let _guard = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let mut a = DaemonConfig::for_tests();
        let mut b = DaemonConfig::for_tests();
        a.daemon_id = "direct-a".into();
        b.daemon_id = "direct-b".into();
        a.host_machine_id = "machine-a".into();
        b.host_machine_id = "machine-b".into();
        for (local, peer) in [(&a, &b), (&b, &a)] {
            let path = peer.test_state_dir().join("public.json");
            peer.export_direct_identity(&path).unwrap();
            assert!(peer.export_direct_identity(&path).is_err());
            assert!(peer.approve_direct_peer(&path).is_err());
            assert!(
                direct_signal::Pairing::current(&peer.daemon_id, &peer.relay_public_key).is_none()
            );
            assert_eq!(local.approve_direct_peer(&path).unwrap(), peer.daemon_id);
            assert!(
                direct_signal::Pairing::current(&peer.daemon_id, &peer.relay_public_key).is_some()
            );
        }
        let app = Arc::new(Mutex::new(DaemonApp::bootstrap(b.clone()).unwrap()));
        let target = app.try_lock().unwrap().relay_client_state();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, shutdown) = watch::channel(false);
        let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(app, 2));
        let server = tokio::spawn(direct_signal::listen(listener, router, target, shutdown));
        let state = Arc::new(RwLock::new(RelayClientState::with_pinned_peer_public_keys(
            DaemonConfig::relay_peer_public_key_entries(),
        )));
        unsafe { std::env::set_var("CHARIOX_DIRECT_PEERS", format!("direct-b={addr}")) };
        let connections = ConnectedRelays {
            primary: Arc::clone(&state),
            slice_private: Arc::default(),
        };
        let worker = ClientTarget {
            daemon_id: Some(b.daemon_id.clone()),
            daemon_alias: None,
        };
        // A reachable host must not contact the configured STUN service.
        let stun = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        unsafe {
            std::env::set_var(
                "CHARIOX_DIRECT_STUN",
                stun.local_addr().unwrap().to_string(),
            )
        };
        let presence = paired_worker(&a, &state, "direct-b")
            .await
            .expect("discover paired worker directly");
        let err = stun.try_recv_from(&mut [0; 512]).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);
        assert_eq!(presence.machine_id, b.host_machine_id);
        assert!(presence.accepting_remote_leases);
        assert!(connections.state_for_config(&a).await.is_none());
        let request = RelayPeerRequest::CreateExecutionLease {
            home_kernel_id: a.daemon_id.clone(),
            home_session_id: "direct-session".into(),
            home_agent_id: "direct-agent".into(),
            home_agent_metaagent: false,
            works_for_a_guest: false,
            owner_user_id: "direct-owner".into(),
        };
        let created = connections
            .enqueue_leased_worker_request_authorized(
                &a,
                worker.clone(),
                request,
                Duration::from_secs(5),
                || Ok(()),
            )
            .await
            .unwrap()
            .wait()
            .await
            .unwrap();
        let RelayPeerResponse::ExecutionLeaseCreated { lease, .. } = created else {
            panic!("lease was not created")
        };
        // A private pairing must still carry real worker requests after the old
        // relay lease would have elapsed.
        sleep(Duration::from_secs(31)).await;
        connections
            .enqueue_leased_worker_request_authorized(
                &a,
                worker,
                RelayPeerRequest::DestroyExecutionLease { lease_id: lease.id },
                Duration::from_secs(5),
                || Ok(()),
            )
            .await
            .unwrap()
            .wait()
            .await
            .unwrap();
        let response = send_peer_request_via_connected_relay_with_timeout(
            &a,
            &state,
            ClientTarget {
                daemon_id: Some(b.daemon_id.clone()),
                daemon_alias: None,
            },
            RelayPeerRequest::Ping {
                value: "paired".into(),
            },
            Duration::from_secs(5),
        )
        .await
        .expect("a private pairing starts WebRTC without relay");
        assert!(matches!(response, RelayPeerResponse::Pong {value, ..} if value == "paired"));
        let manager = Arc::clone(&state.read().await.peer_direct);
        assert!(manager.has_active_link("direct-b"));
        DaemonConfig::forget_remote_machine("machine-a", |_| {}).unwrap();
        timeout(Duration::from_secs(6), async {
            while manager.has_active_link("direct-b") {
                sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("forgetting the sender closes the active channel");
        stop.send(true).unwrap();
        server.await.unwrap();
    });
}

#[test]
fn direct_signal_requires_approval_and_never_replaces_a_peer_pin() {
    crate::test_support::isolated_env_test!();
    let _home = RelayTestHome::new();
    let local = DaemonConfig::for_tests();
    let remote = DaemonConfig::new("remote", "other", "tester");
    let path = local.test_state_dir().join("remote.json");
    remote.export_direct_identity(&path).unwrap();
    let key = &remote.relay_public_key;
    assert!(DaemonConfig::claim_relay_peer_public_key("remote", key).unwrap());
    assert!(direct_signal::Pairing::current("remote", key).is_none());
    DaemonConfig::pair_remote_machine("other", public_key_thumbprint(key), 1).unwrap();
    assert!(direct_signal::Pairing::current("remote", key).is_none());
    local.approve_direct_peer(&path).unwrap();
    let grant = direct_signal::Pairing::current("remote", key).unwrap();
    local.approve_direct_peer(&path).unwrap();
    for (i, other) in [
        DaemonConfig::new("remote", "other", "tester"),
        DaemonConfig::new("elsewhere", "other", "tester"),
        {
            let mut renamed = remote.clone();
            renamed.daemon_id = "alias".into();
            renamed
        },
        {
            let mut changed = remote.clone();
            changed.host_machine_id = "changed".into();
            changed
        },
    ]
    .into_iter()
    .enumerate()
    {
        let conflicting = local.test_state_dir().join(format!("conflict-{i}.json"));
        other.export_direct_identity(&conflicting).unwrap();
        assert!(local.approve_direct_peer(&conflicting).is_err());
        assert!(direct_signal::Pairing::current("remote", key).as_ref() == Some(&grant));
    }
    assert_eq!(DaemonConfig::relay_peer_public_key_entries().len(), 1);
}

#[test]
fn direct_signal_stalled_offer_yields_to_an_available_relay_once() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("direct-fallback", || async {
        let _guard = relay_client_test_guard().await;
        let _home = RelayTestHome::new();
        let home = DaemonConfig::for_tests();
        let peer = DaemonConfig::new("remote", "other", "tester");
        let path = home.test_state_dir().join("remote.json");
        peer.export_direct_identity(&path).unwrap();
        home.approve_direct_peer(&path).unwrap();
        let state = Arc::new(RwLock::new(RelayClientState::with_pinned_peer_public_keys(
            DaemonConfig::relay_peer_public_key_entries(),
        )));
        let (sender, mut requests, _events) = RelayOutgoingSender::channel(4);
        state
            .write()
            .await
            .test_set_connected_sender(sender, "ws://fixture");
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        unsafe { std::env::set_var("CHARIOX_DIRECT_PEERS", format!("remote={addr}")) };
        // Leave the TCP offer unanswered past the LAN head start.
        let pending = peer_client::enqueue_peer_request_to_known_kernel_via_relay_authorized(
            &home,
            &state,
            ClientTarget {
                daemon_id: Some(peer.daemon_id.clone()),
                daemon_alias: None,
            },
            &peer.relay_public_key,
            RelayPeerRequest::Ping {
                value: "fallback".into(),
            },
            Duration::from_secs(5),
            || Ok(()),
        );
        let (waiter, connection) = timeout(Duration::from_secs(2), async {
            tokio::join!(pending, listener.accept())
        })
        .await
        .expect("fallback precedes the three-second signalling timeout");
        let waiter = waiter.unwrap();
        let (stream, _) = connection.unwrap();
        let RelayEnvelope::DaemonPeerRequest {
            request_id,
            encrypted_request,
            ..
        } = requests.try_recv().unwrap()
        else {
            panic!("expected relay peer request");
        };
        let payload = relay_crypto::decrypt_payload_for_private_key(
            &peer.relay_private_key,
            &encrypted_request,
        )
        .unwrap();
        assert!(
            matches!(crate::transport::relay_peer::open_peer_plaintext::<RelayPeerRequest>(&payload.plaintext).unwrap(), RelayPeerRequest::Ping {value} if value=="fallback")
        );
        let response = RelayPeerResponse::Pong {
            value: "fallback".into(),
            daemon_id: peer.daemon_id.clone(),
            relay_peer_protocol_version: None,
        };
        let encrypted_response = relay_crypto::encrypt_payload_for_peer(
            &peer.relay_private_key,
            &home.relay_public_key,
            &serde_json::to_vec(&response).unwrap(),
        )
        .unwrap();
        peer_client::resolve_pending_peer_response(
            &state,
            request_id,
            RelayPeerResponseEnvelope {
                from_daemon_id: peer.daemon_id,
                encrypted_response: Some(encrypted_response),
                error: None,
            },
        )
        .await;
        assert!(
            matches!(waiter.wait().await.unwrap(), RelayPeerResponse::Pong {value, ..} if value=="fallback")
        );
        drop(stream);
        assert!(requests.try_recv().is_err());
    });
}
