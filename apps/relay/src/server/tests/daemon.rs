use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn daemon_registration_is_tracked_and_removed_on_disconnect() {
    let server = RelayServer::new(RelayConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        shared_token: Some("secret".to_string()),
    });
    let listener = server
        .bind_listener()
        .await
        .expect("relay listener should bind");
    let addr = listener.local_addr().expect("listener should have addr");

    let server = RelayServer::new(RelayConfig {
        host: addr.ip().to_string(),
        port: addr.port(),
        shared_token: Some("secret".to_string()),
    });
    let registry = server.registry();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(async move {
        server
            .run_listener_until(listener, async {
                let _ = shutdown_rx.await;
            })
            .await
            .expect("relay server should run");
    });

    let url = format!("ws://{}:{}", addr.ip(), addr.port());
    let (mut socket, socket_handshake) = connect_async(&url)
        .await
        .expect("client should connect to relay");
    let register = signed_register(
        &url,
        &socket_handshake,
        DaemonRegistration {
            auth_token: "secret".to_string(),
            daemon_id: "daemon-1".to_string(),
            machine_id: "machine-1".to_string(),
            machine_alias: Some("workstation".to_string()),
            os_machine_name: None,
            machine_name_chosen: false,
            os_name: Some("macOS".to_string()),
            kernel_started_at_ms: 10,
            daemon_alias: Some("mbp".to_string()),
            kernel_alias: Some("default".to_string()),
            public_key: test_public_key("daemon-1"),
            capabilities: vec!["kernel_ws".to_string()],
            available_providers: vec!["opencode".to_string()],
            provider_accounts: Vec::new(),
            accepting_remote_leases: false,
            leased_agent_count: 0,
            local_session_count: 1,
            local_protocol: Some(crate::protocol::MINIMUM_KERNEL_REGISTRATION_PROTOCOL),
        },
    );
    socket
        .send(Message::Text(
            serde_json::to_string(&register)
                .expect("register envelope should serialize")
                .into(),
        ))
        .await
        .expect("register frame should send");
    sleep(Duration::from_millis(50)).await;

    {
        let guard = registry.read().await;
        assert_eq!(guard.daemon_count(), 1);
        assert!(guard.daemon("daemon-1").is_some());
    }

    socket.close(None).await.expect("socket should close");
    sleep(Duration::from_millis(50)).await;

    {
        let guard = registry.read().await;
        assert_eq!(guard.daemon_count(), 0);
    }

    let _ = shutdown_tx.send(());
    server_task.await.expect("server task should join");
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnecting_daemon_replaces_stale_socket_without_removing_live_registration() {
    let server = RelayServer::new(RelayConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        shared_token: Some("secret".to_string()),
    });
    let listener = server
        .bind_listener()
        .await
        .expect("relay listener should bind");
    let addr = listener.local_addr().expect("listener should have addr");

    let server = RelayServer::new(RelayConfig {
        host: addr.ip().to_string(),
        port: addr.port(),
        shared_token: Some("secret".to_string()),
    });
    let registry = server.registry();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(async move {
        server
            .run_listener_until(listener, async {
                let _ = shutdown_rx.await;
            })
            .await
            .expect("relay server should run");
    });

    let url = format!("ws://{}:{}", addr.ip(), addr.port());
    let (mut first_socket, first_socket_handshake) = connect_async_with_retry(&url)
        .await
        .expect("first daemon should connect to relay");
    let register = signed_register(
        &url,
        &first_socket_handshake,
        test_registration("daemon-1", "machine-1", "macOS", 10),
    );
    first_socket
        .send(Message::Text(
            serde_json::to_string(&register)
                .expect("register envelope should serialize")
                .into(),
        ))
        .await
        .expect("first register frame should send");
    sleep(Duration::from_millis(50)).await;

    let (mut second_socket, second_socket_handshake) = connect_async_with_retry(&url)
        .await
        .expect("second daemon should connect to relay");
    second_socket
        .send(Message::Text(
            serde_json::to_string(&signed_register(
                &url,
                &second_socket_handshake,
                test_registration("daemon-1", "machine-1", "macOS", 10),
            ))
            .expect("register envelope should serialize")
            .into(),
        ))
        .await
        .expect("second register frame should send");
    sleep(Duration::from_millis(50)).await;

    {
        let guard = registry.read().await;
        assert_eq!(guard.daemon_count(), 1);
        assert_eq!(guard.peer_count(), 1);
        assert!(guard.daemon("daemon-1").is_some());
    }

    first_socket
        .close(None)
        .await
        .expect("first socket should close");
    sleep(Duration::from_millis(50)).await;

    {
        let guard = registry.read().await;
        assert_eq!(guard.daemon_count(), 1);
        assert_eq!(guard.peer_count(), 1);
        assert!(guard.daemon("daemon-1").is_some());
    }

    second_socket
        .close(None)
        .await
        .expect("second socket should close");
    sleep(Duration::from_millis(50)).await;

    {
        let guard = registry.read().await;
        assert_eq!(guard.daemon_count(), 0);
        assert_eq!(guard.peer_count(), 0);
    }

    let _ = shutdown_tx.send(());
    server_task.await.expect("server task should join");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replaced_daemon_socket_cannot_overwrite_the_live_registration() {
    let server = RelayServer::new(RelayConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        shared_token: Some("secret".to_string()),
    });
    let listener = server
        .bind_listener()
        .await
        .expect("relay listener should bind");
    let addr = listener.local_addr().expect("listener should have addr");

    let server = RelayServer::new(RelayConfig {
        host: addr.ip().to_string(),
        port: addr.port(),
        shared_token: Some("secret".to_string()),
    });
    let registry = server.registry();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(async move {
        server
            .run_listener_until(listener, async {
                let _ = shutdown_rx.await;
            })
            .await
            .expect("relay server should run");
    });

    let url = format!("ws://{}:{}", addr.ip(), addr.port());
    let send = |envelope: RelayEnvelope| {
        Message::Text(
            serde_json::to_string(&envelope)
                .expect("envelope should serialize")
                .into(),
        )
    };
    let (mut stale_socket, stale_socket_handshake) = connect_async_with_retry(&url)
        .await
        .expect("first daemon should connect to relay");
    stale_socket
        .send(send(signed_register(
            &url,
            &stale_socket_handshake,
            test_registration("daemon-1", "machine-1", "macOS", 10),
        )))
        .await
        .expect("first register frame should send");
    sleep(Duration::from_millis(50)).await;
    let (mut live_socket, live_socket_handshake) = connect_async_with_retry(&url)
        .await
        .expect("second daemon should connect to relay");
    live_socket
        .send(send(signed_register(
            &url,
            &live_socket_handshake,
            test_registration("daemon-1", "machine-2", "linux", 20),
        )))
        .await
        .expect("second register frame should send");
    sleep(Duration::from_millis(50)).await;

    // The replaced socket keeps running and heartbeats its old registration.
    stale_socket
        .send(send(RelayEnvelope::DaemonHeartbeat {
            daemon_id: "daemon-1".to_string(),
            registration: Some(test_registration("daemon-1", "machine-1", "macOS", 10)),
        }))
        .await
        .expect("stale heartbeat frame should send");
    sleep(Duration::from_millis(100)).await;

    {
        let guard = registry.read().await;
        assert_eq!(
            guard
                .daemon("daemon-1")
                .map(|registration| registration.machine_id.as_str()),
            Some("machine-2"),
            "a replaced socket's heartbeat overwrote the live registration"
        );
    }

    let _ = shutdown_tx.send(());
    server_task.await.expect("server task should join");
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_socket_cannot_switch_registered_identity() {
    let server = RelayServer::new(RelayConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        shared_token: Some("secret".to_string()),
    });
    let listener = server
        .bind_listener()
        .await
        .expect("relay listener should bind");
    let addr = listener.local_addr().expect("listener should have addr");

    let server = RelayServer::new(RelayConfig {
        host: addr.ip().to_string(),
        port: addr.port(),
        shared_token: Some("secret".to_string()),
    });
    let registry = server.registry();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(async move {
        server
            .run_listener_until(listener, async {
                let _ = shutdown_rx.await;
            })
            .await
            .expect("relay server should run");
    });

    let url = format!("ws://{}:{}", addr.ip(), addr.port());
    let (mut socket, socket_handshake) = connect_async_with_retry(&url)
        .await
        .expect("daemon should connect to relay");
    let first_registration = test_registration("daemon-1", "machine-1", "macOS", 10);
    socket
        .send(Message::Text(
            serde_json::to_string(&signed_register(
                &url,
                &socket_handshake,
                first_registration,
            ))
            .expect("first register should serialize")
            .into(),
        ))
        .await
        .expect("first register should send");
    sleep(Duration::from_millis(50)).await;

    socket
        .send(Message::Text(
            serde_json::to_string(&signed_register(
                &url,
                &socket_handshake,
                test_registration("daemon-2", "machine-1", "macOS", 30),
            ))
            .expect("identity switch register should serialize")
            .into(),
        ))
        .await
        .expect("identity switch register should send");

    let close_payload = match timeout(Duration::from_millis(500), socket.next()).await {
        Ok(Some(Ok(Message::Text(text)))) => text,
        Ok(Some(Ok(Message::Close(_)))) | Ok(Some(Err(_))) | Ok(None) => String::new().into(),
        Ok(other) => panic!("unexpected identity switch response: {other:?}"),
        Err(_) => panic!("identity switch did not close promptly"),
    };
    if !close_payload.is_empty() {
        match serde_json::from_str::<RelayEnvelope>(&close_payload)
            .expect("relay close should decode")
        {
            RelayEnvelope::Close { reason, .. } => {
                assert_eq!(
                    reason,
                    "relay connection already registered; reconnect to register again"
                );
            }
            other => panic!("unexpected identity switch envelope: {other:?}"),
        }
    }
    sleep(Duration::from_millis(50)).await;
    {
        let guard = registry.read().await;
        assert_eq!(guard.daemon_count(), 0);
        assert_eq!(guard.peer_count(), 0);
        assert!(guard.daemon("daemon-1").is_none());
        assert!(guard.daemon("daemon-2").is_none());
    }

    let _ = shutdown_tx.send(());
    server_task.await.expect("server task should join");
}

// A kernel whose network dropped silently registers again on a new socket while
// the relay still routes to the old one. Requests already sent down the old
// socket are lost: the client must hear so at once instead of at its timeout.
#[tokio::test(flavor = "multi_thread")]
async fn reregistering_daemon_fails_requests_sent_to_its_stale_socket() {
    let server = RelayServer::new(RelayConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        shared_token: Some("secret".to_string()),
    });
    let listener = server
        .bind_listener()
        .await
        .expect("relay listener should bind");
    let addr = listener.local_addr().expect("listener should have addr");
    let server = RelayServer::new(RelayConfig {
        host: addr.ip().to_string(),
        port: addr.port(),
        shared_token: Some("secret".to_string()),
    });
    let registry = server.registry();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let server_task = tokio::spawn(async move {
        server
            .run_listener_until(listener, async {
                let _ = shutdown_rx.await;
            })
            .await
            .expect("relay server should run");
    });
    let url = format!("ws://{}:{}", addr.ip(), addr.port());
    let register = |handshake: &tokio_tungstenite::tungstenite::handshake::client::Response| {
        Message::Text(
            serde_json::to_string(&signed_register(
                &url,
                handshake,
                test_registration("daemon-1", "machine-1", "Linux", 10),
            ))
            .expect("register envelope should serialize")
            .into(),
        )
    };
    let (mut stale_socket, stale_handshake) = connect_async_with_retry(&url)
        .await
        .expect("first daemon socket should connect");
    stale_socket
        .send(register(&stale_handshake))
        .await
        .expect("first register should send");
    sleep(Duration::from_millis(50)).await;

    let (mut client_socket, _) = connect_async_with_retry(&url)
        .await
        .expect("client should connect");
    client_socket
        .send(Message::Text(
            serde_json::to_string(&RelayEnvelope::ClientConnect {
                auth_token: "secret".to_string(),
                target: ClientTarget {
                    daemon_id: Some("daemon-1".to_string()),
                    daemon_alias: None,
                },
            })
            .expect("client connect should serialize")
            .into(),
        ))
        .await
        .expect("client connect should send");
    match client_socket.next().await {
        Some(Ok(Message::Text(text))) => assert!(matches!(
            serde_json::from_str::<RelayEnvelope>(&text).expect("connect should decode"),
            RelayEnvelope::ClientConnected { .. }
        )),
        other => panic!("unexpected client connect response: {other:?}"),
    }
    client_socket
        .send(Message::Text(
            serde_json::to_string(&RelayEnvelope::ClientRequest {
                request_id: "sent-before-reregistration".to_string(),
                target: ClientTarget {
                    daemon_id: Some("daemon-1".to_string()),
                    daemon_alias: None,
                },
                encrypted_request: EncryptedRelayPayload {
                    sender_public_key: "client-public".to_string(),
                    nonce: "nonce".to_string(),
                    ciphertext: "ciphertext".to_string(),
                },
            })
            .expect("client request should serialize")
            .into(),
        ))
        .await
        .expect("client request should send");
    match stale_socket.next().await {
        Some(Ok(Message::Text(text))) => assert!(matches!(
            serde_json::from_str::<RelayEnvelope>(&text).expect("daemon request should decode"),
            RelayEnvelope::DaemonRequest { .. }
        )),
        other => panic!("unexpected daemon request frame: {other:?}"),
    }

    // Keep a full old display queue alive without ever polling its receiver.
    let (display_tx, _stalled_display_rx) = tokio::sync::mpsc::channel(1);
    display_tx
        .try_send(crate::registry::DisplayStreamEvent::Chunk {
            data: "pending".to_string(),
            message_kind: None,
        })
        .unwrap();
    registry.write().await.insert_pending_display_stream(
        "stalled-old-display".to_string(),
        crate::registry::DaemonKey {
            realm_id: crate::auth::DEFAULT_RELAY_REALM_ID.to_string(),
            daemon_id: "daemon-1".to_string(),
        },
        display_tx,
    );

    let (mut fresh_socket, fresh_handshake) = connect_async_with_retry(&url)
        .await
        .expect("second daemon socket should connect");
    fresh_socket
        .send(register(&fresh_handshake))
        .await
        .expect("second register should send");

    match timeout(Duration::from_secs(1), client_socket.next()).await {
        Ok(Some(Ok(Message::Text(text)))) => match serde_json::from_str::<RelayEnvelope>(&text)
            .expect("client response should decode")
        {
            RelayEnvelope::ClientResponse {
                request_id,
                encrypted_response: None,
                error: Some(error),
            } => {
                assert_eq!(request_id, "sent-before-reregistration");
                assert_eq!(error.code, "target_disconnected");
                assert!(error.retryable);
            }
            other => panic!("unexpected client envelope: {other:?}"),
        },
        other => panic!("request on the stale socket was never failed: {other:?}"),
    }
    assert_eq!(registry.read().await.pending_request_count(), 0);
    assert!(registry.read().await.daemon("daemon-1").is_some());

    // This must be read by the replacement socket's reader even with the old
    // display receiver still alive and its queue full.
    fresh_socket
        .send(Message::Text(
            serde_json::to_string(&RelayEnvelope::DaemonHeartbeat {
                daemon_id: "daemon-1".to_string(),
                registration: Some(test_registration("daemon-1", "machine-1", "recovered", 10)),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
    timeout(Duration::from_millis(500), async {
        loop {
            if registry
                .read()
                .await
                .daemon("daemon-1")
                .is_some_and(|daemon| daemon.os_name.as_deref() == Some("recovered"))
            {
                break;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("new daemon reader waited on the old display queue");

    let _ = client_socket.close(None).await;
    let _ = fresh_socket.close(None).await;
    drop(stale_socket);
    let _ = shutdown_tx.send(());
    server_task.await.expect("server task should join");
}

#[tokio::test(flavor = "multi_thread")]
async fn daemon_heartbeat_renews_turn_credentials_and_keeps_allocation_live_past_initial_expiry() {
    use crate::turn::{
        long_term_key, parse_attrs, parse_stun_header, serve as serve_turn, StunBuilder,
        ATTR_LIFETIME, ATTR_NONCE, ATTR_REALM, ATTR_REQUESTED_TRANSPORT, ATTR_USERNAME,
        MSG_ALLOCATE_ERROR, MSG_ALLOCATE_REQUEST, MSG_ALLOCATE_SUCCESS, MSG_REFRESH_REQUEST,
        MSG_REFRESH_SUCCESS, TURN_REALM,
    };
    use std::net::{IpAddr, Ipv4Addr};

    let issuer_secret = "heartbeat-turn-renewal-secret";
    let verifier = RelayAuthVerifier::scoped_hmac(
        BTreeMap::from([("test-issuer".to_string(), issuer_secret.to_string())]),
        None,
    );
    let server = RelayServer::with_auth_verifier(
        RelayConfig {
            host: "127.0.0.1".to_string(),
            port: 0,
            shared_token: None,
        },
        verifier,
    );
    let turn = server.turn_service();
    let turn_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let turn_addr = turn_sock.local_addr().unwrap();
    turn.update_network(
        turn_addr,
        Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        (53000, 53199),
    );
    let turn_task = tokio::spawn(serve_turn(turn_sock, Arc::clone(&turn)));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server_task = tokio::spawn(async move {
        let _ = server
            .run_listener_until(listener, async {
                let _ = shutdown_rx.await;
            })
            .await;
    });

    let now_ms = test_current_unix_ms();
    let mint = |jti: &str, exp_ms: u64| {
        let mut claims = scoped_claim(
            jti,
            "daemon-turn",
            RelaySubjectKind::Kernel,
            "realm-hb",
            vec![RelayAction::DaemonRegister, RelayAction::DaemonHeartbeat],
            Some(vec!["daemon-turn"]),
        );
        claims.issued_at_ms = now_ms.saturating_sub(1_000);
        claims.expires_at_ms = exp_ms;
        hosted_kernel_jwt(&claims, issuer_secret)
    };
    let short_exp_ms = now_ms + 2_000;
    let renewed_exp_ms = now_ms + 120_000;
    let tok1 = mint("tok-hb-1", short_exp_ms);
    let tok2 = mint("tok-hb-2", renewed_exp_ms);

    let url = format!("ws://{}:{}", ws_addr.ip(), ws_addr.port());
    let (mut ws, hs) = connect_async_with_retry(&url).await.unwrap();
    let mut reg1 = test_registration_with_token("daemon-turn", "m-hb", "linux", 10, &tok1);
    // send_kernel_envelope pushes TURN credentials only to kernels whose protocol reads them.
    reg1.local_protocol = Some(crate::protocol::DAEMON_ICE_SERVERS_PROTOCOL);
    ws.send(Message::Text(
        serde_json::to_string(&signed_register(&url, &hs, reg1))
            .unwrap()
            .into(),
    ))
    .await
    .unwrap();

    // Receive initial DaemonIceServers after DaemonRegister
    async fn recv_ice(
        ws: &mut tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
    ) -> (String, String, u64) {
        timeout(Duration::from_secs(2), async {
            loop {
                if let Some(Ok(Message::Text(text))) = ws.next().await {
                    if let Ok(RelayEnvelope::DaemonIceServers { ice_servers }) =
                        serde_json::from_str::<RelayEnvelope>(&text)
                    {
                        let turn_srv = ice_servers
                            .into_iter()
                            .find(|s| s.username.is_some())
                            .expect("expected TURN server entry");
                        return (
                            turn_srv.username.unwrap(),
                            turn_srv.credential.unwrap(),
                            turn_srv.expires_at_ms.unwrap(),
                        );
                    }
                }
            }
        })
        .await
        .expect("expected DaemonIceServers envelope")
    }
    let (u1, p1, exp1) = recv_ice(&mut ws).await;
    assert!(exp1 <= short_exp_ms + 1_000);

    // Allocate TURN on UDP using the initial credential
    let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut buf = [0_u8; 1024];
    let mut probe = StunBuilder::new(MSG_ALLOCATE_REQUEST, *b"hb-prb-00001");
    probe.add_attr(ATTR_REQUESTED_TRANSPORT, &[17, 0, 0, 0]);
    udp.send_to(&probe.finish(), turn_addr).await.unwrap();
    let (n, _) = udp.recv_from(&mut buf).await.unwrap();
    let (_, tx_p, body_p) = parse_stun_header(&buf[..n]).unwrap();
    let nonce1 = parse_attrs(body_p, &tx_p).nonce.unwrap().to_string();

    let key1 = long_term_key(&u1, TURN_REALM, &p1);
    let mut alloc = StunBuilder::new(MSG_ALLOCATE_REQUEST, *b"hb-alc-00002");
    alloc.add_attr(ATTR_REQUESTED_TRANSPORT, &[17, 0, 0, 0]);
    alloc.add_attr(ATTR_USERNAME, u1.as_bytes());
    alloc.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
    alloc.add_attr(ATTR_NONCE, nonce1.as_bytes());
    udp.send_to(&alloc.finish_signed(&key1), turn_addr)
        .await
        .unwrap();
    let (n, _) = udp.recv_from(&mut buf).await.unwrap();
    assert_eq!(
        parse_stun_header(&buf[..n]).unwrap().0,
        MSG_ALLOCATE_SUCCESS
    );

    // Renew daemon authority via REAL DaemonHeartbeat before initial 2s expiry
    let mut reg2 = test_registration_with_token("daemon-turn", "m-hb", "linux", 10, &tok2);
    reg2.local_protocol = Some(crate::protocol::DAEMON_ICE_SERVERS_PROTOCOL);
    ws.send(Message::Text(
        serde_json::to_string(&RelayEnvelope::DaemonHeartbeat {
            daemon_id: "daemon-turn".to_string(),
            registration: Some(reg2),
        })
        .unwrap()
        .into(),
    ))
    .await
    .unwrap();
    let (u2, p2, exp2) = recv_ice(&mut ws).await;
    assert_ne!(
        u1, u2,
        "DaemonHeartbeat must mint fresh TURN credentials for future dials"
    );
    assert!(exp2 > exp1 + 30_000);

    // Wait PAST the initial 2s expiry!
    sleep(Duration::from_millis(2_300)).await;

    // 1. Existing TURN allocation MUST still refresh under u1!
    let mut ref_req = StunBuilder::new(MSG_REFRESH_REQUEST, *b"hb-ref-00003");
    ref_req.add_u32(ATTR_LIFETIME, 300);
    ref_req.add_attr(ATTR_USERNAME, u1.as_bytes());
    ref_req.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
    ref_req.add_attr(ATTR_NONCE, nonce1.as_bytes());
    udp.send_to(&ref_req.finish_signed(&key1), turn_addr)
        .await
        .unwrap();
    let (n, _) = udp.recv_from(&mut buf).await.unwrap();
    assert_eq!(
        parse_stun_header(&buf[..n]).unwrap().0,
        MSG_REFRESH_SUCCESS,
        "existing TURN allocation must stay live past initial expiry after DaemonHeartbeat renewal"
    );

    // 2. Old credential u1 MUST NOT open a brand-new allocation past its original deadline;
    //    new credential u2 pushed by DaemonHeartbeat MUST allocate cleanly!
    let udp2 = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mut probe2 = StunBuilder::new(MSG_ALLOCATE_REQUEST, *b"hb-prb-00004");
    probe2.add_attr(ATTR_REQUESTED_TRANSPORT, &[17, 0, 0, 0]);
    udp2.send_to(&probe2.finish(), turn_addr).await.unwrap();
    let (n, _) = udp2.recv_from(&mut buf).await.unwrap();
    let (_, tx_p2, body_p2) = parse_stun_header(&buf[..n]).unwrap();
    let nonce2 = parse_attrs(body_p2, &tx_p2).nonce.unwrap().to_string();

    let mut old_alloc = StunBuilder::new(MSG_ALLOCATE_REQUEST, *b"hb-old-00005");
    old_alloc.add_attr(ATTR_REQUESTED_TRANSPORT, &[17, 0, 0, 0]);
    old_alloc.add_attr(ATTR_USERNAME, u1.as_bytes());
    old_alloc.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
    old_alloc.add_attr(ATTR_NONCE, nonce2.as_bytes());
    udp2.send_to(&old_alloc.finish_signed(&key1), turn_addr)
        .await
        .unwrap();
    let (n, _) = udp2.recv_from(&mut buf).await.unwrap();
    assert_eq!(parse_stun_header(&buf[..n]).unwrap().0, MSG_ALLOCATE_ERROR);

    let key2 = long_term_key(&u2, TURN_REALM, &p2);
    let mut new_alloc = StunBuilder::new(MSG_ALLOCATE_REQUEST, *b"hb-new-00006");
    new_alloc.add_attr(ATTR_REQUESTED_TRANSPORT, &[17, 0, 0, 0]);
    new_alloc.add_attr(ATTR_USERNAME, u2.as_bytes());
    new_alloc.add_attr(ATTR_REALM, TURN_REALM.as_bytes());
    new_alloc.add_attr(ATTR_NONCE, nonce2.as_bytes());
    udp2.send_to(&new_alloc.finish_signed(&key2), turn_addr)
        .await
        .unwrap();
    let (n, _) = udp2.recv_from(&mut buf).await.unwrap();
    assert_eq!(
        parse_stun_header(&buf[..n]).unwrap().0,
        MSG_ALLOCATE_SUCCESS,
        "fresh TURN credential pushed by DaemonHeartbeat must succeed for new allocations"
    );

    turn_task.abort();
    let _ = ws.close(None).await;
    let _ = shutdown_tx.send(());
    server_task.await.unwrap();
}

/// Row 973: a Landing 17 kernel (local 1023) registered on the Landing 18.1 relay, which then
/// pushed it `daemon_ice_servers`, a kind added with local 1024. The kernel could not parse it,
/// dropped its link in a loop and could no longer be reached to update it. The relay sends a
/// kernel only the kinds its registered protocol reads, at registration and on every heartbeat.
#[tokio::test(flavor = "multi_thread")]
async fn a_kernel_is_sent_only_the_envelope_kinds_its_protocol_reads() {
    use crate::protocol::DAEMON_ICE_SERVERS_PROTOCOL;
    use crate::turn::serve as serve_turn;
    use std::net::{IpAddr, Ipv4Addr};

    let issuer_secret = "kernel-kinds-secret";
    let verifier = RelayAuthVerifier::scoped_hmac(
        BTreeMap::from([("test-issuer".to_string(), issuer_secret.to_string())]),
        None,
    );
    let server = RelayServer::with_auth_verifier(
        RelayConfig {
            host: "127.0.0.1".to_string(),
            port: 0,
            shared_token: None,
        },
        verifier,
    );
    let turn = server.turn_service();
    let turn_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    turn.update_network(
        turn_sock.local_addr().unwrap(),
        Some(IpAddr::V4(Ipv4Addr::LOCALHOST)),
        (53200, 53399),
    );
    let turn_task = tokio::spawn(serve_turn(turn_sock, Arc::clone(&turn)));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server_task = tokio::spawn(async move {
        let _ = server
            .run_listener_until(listener, async {
                let _ = shutdown_rx.await;
            })
            .await;
    });
    let url = format!("ws://{}:{}", ws_addr.ip(), ws_addr.port());

    for (protocol, reads_turn_credentials) in [
        (DAEMON_ICE_SERVERS_PROTOCOL - 1, false),
        (DAEMON_ICE_SERVERS_PROTOCOL, true),
    ] {
        let daemon = format!("daemon-{protocol}");
        let token = |jti: &str| {
            let mut claims = scoped_claim(
                jti,
                &daemon,
                RelaySubjectKind::Kernel,
                "realm-kinds",
                vec![RelayAction::DaemonRegister, RelayAction::DaemonHeartbeat],
                Some(vec![daemon.as_str()]),
            );
            let now_ms = test_current_unix_ms();
            claims.issued_at_ms = now_ms.saturating_sub(1_000);
            claims.expires_at_ms = now_ms + 120_000;
            hosted_kernel_jwt(&claims, issuer_secret)
        };
        let registration = |jti: &str| {
            let mut registration =
                test_registration_with_token(&daemon, "m-kinds", "linux", 10, &token(jti));
            registration.local_protocol = Some(protocol);
            registration
        };
        let (mut ws, handshake) = connect_async_with_retry(&url).await.unwrap();
        ws.send(Message::Text(
            serde_json::to_string(&signed_register(&url, &handshake, registration("first")))
                .unwrap()
                .into(),
        ))
        .await
        .unwrap();
        // A heartbeat that renews the token is the relay's other moment to push credentials.
        ws.send(Message::Text(
            serde_json::to_string(&RelayEnvelope::DaemonHeartbeat {
                daemon_id: daemon.clone(),
                registration: Some(registration("renewed")),
            })
            .unwrap()
            .into(),
        ))
        .await
        .unwrap();
        let mut kinds = Vec::new();
        let _ = timeout(Duration::from_millis(700), async {
            while let Some(Ok(message)) = ws.next().await {
                if let Message::Text(text) = message {
                    let envelope: serde_json::Value = serde_json::from_str(&text).unwrap();
                    kinds.push(envelope["kind"].as_str().unwrap_or_default().to_owned());
                }
            }
        })
        .await;
        assert!(
            kinds.iter().any(|kind| kind == "daemon_registered"),
            "protocol {protocol} is registered: {kinds:?}"
        );
        assert_eq!(
            kinds.iter().any(|kind| kind == "daemon_ice_servers"),
            reads_turn_credentials,
            "protocol {protocol} is sent exactly the kinds it reads: {kinds:?}"
        );
        let _ = ws.close(None).await;
    }

    turn_task.abort();
    let _ = shutdown_tx.send(());
    server_task.await.unwrap();
}
