// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::{accept_async, WebSocketStream};

#[tokio::test]
async fn persistent_peer_relay_refusal_preserves_retryability_without_peer_authority() {
    let home = crate::config::DaemonConfig::for_tests();
    let worker = crate::config::DaemonConfig::for_tests();
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (sender, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(4);
    state
        .write()
        .await
        .test_set_connected_sender(sender, "ws://fixture");
    let waiter = peer_client::enqueue_peer_request_to_known_kernel_via_relay_authorized(
        &home,
        &state,
        ClientTarget {
            daemon_id: Some("worker".into()),
            daemon_alias: None,
        },
        &worker.relay_public_key,
        RelayPeerRequest::DestroyLeasedAgent {
            leased_agent_id: "bound-agent".into(),
        },
        Duration::from_secs(3),
        || Ok(()),
    )
    .await
    .unwrap();
    let RelayEnvelope::DaemonPeerRequest { request_id, .. } = priority_rx.recv().await.unwrap()
    else {
        panic!("expected peer request")
    };
    // MP-11: a relay refusal carries no peer identity or encrypted success.
    peer_client::resolve_pending_peer_response(
        &state,
        request_id,
        RelayPeerResponseEnvelope {
            from_daemon_id: String::new(),
            encrypted_response: None,
            error: Some(chariox_relay::protocol::RelayError {
                code: "target_not_connected".into(),
                message: "target daemon is not connected to relay".into(),
                retryable: true,
            }),
        },
    )
    .await;
    assert!(
        matches!(waiter.wait().await.unwrap_err(), DaemonError::RelayTransport {
        code, retryable: true, ..
    } if code == "target_not_connected")
    );
    assert!(state
        .read()
        .await
        .pinned_peer_public_key("worker")
        .is_none());
}

#[tokio::test]
async fn known_peer_request_rechecks_authority_after_enqueue_lock_wait() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let home = crate::config::DaemonConfig::for_tests();
    let worker = crate::config::DaemonConfig::for_tests();
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (sender, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(4);
    let mut guard = state.write().await;
    guard.test_set_connected_sender(sender, "ws://fixture");
    let authorized = AtomicBool::new(true);
    let pending = peer_client::enqueue_peer_request_to_known_kernel_via_relay_authorized(
        &home,
        &state,
        ClientTarget {
            daemon_id: Some("worker".into()),
            daemon_alias: None,
        },
        &worker.relay_public_key,
        RelayPeerRequest::Ping {
            value: "must-not-send".into(),
        },
        Duration::from_secs(3),
        || {
            if authorized.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err(DaemonError::LocalTransport {
                    operation: "authorize test peer request",
                    message: "revoked".into(),
                })
            }
        },
    );
    tokio::pin!(pending);
    // Poll to the held write lock before revoking; no timer determines the race.
    std::future::poll_fn(|cx| {
        use std::future::Future;
        assert!(pending.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    authorized.store(false, Ordering::SeqCst);
    drop(guard);
    assert!(matches!(pending.await, Err(error) if error.to_string().contains("revoked")));
    assert!(
        priority_rx.try_recv().is_err(),
        "revoked request was enqueued"
    );
    assert!(state.read().await.pending_peer_requests.is_empty());
}

#[tokio::test]
async fn temporary_peer_request_rejects_a_response_from_another_key_or_kernel() {
    // The relay's claimed sender and the encrypted sender must both match discovery.
    // This peer-client test injects hostile wire responses, not mocked kernel code.
    eprintln!("case temporary_peer_request_rejects_response_from_another_key");
    rejects_mismatched_identity(true).await;
    eprintln!("case temporary_peer_request_rejects_response_from_another_kernel");
    rejects_mismatched_identity(false).await;
}

async fn receive(socket: &mut WebSocketStream<TcpStream>) -> RelayEnvelope {
    let message = timeout(Duration::from_secs(3), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn send(socket: &mut WebSocketStream<TcpStream>, envelope: RelayEnvelope) {
    socket
        .send(Message::Text(
            serde_json::to_string(&envelope).unwrap().into(),
        ))
        .await
        .unwrap();
}

async fn rejects_mismatched_identity(wrong_key: bool) {
    let mut home = crate::config::DaemonConfig::for_tests();
    let worker = crate::config::DaemonConfig::for_tests();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    home.relay_url = Some(format!("ws://{}", listener.local_addr().unwrap()));
    home.relay_token = Some("identity-fixture".into());
    let home_key = home.relay_public_key.clone();
    let server = tokio::spawn(async move {
        let mut metadata = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let RelayEnvelope::ClientMetadataRequest { request_id, .. } = receive(&mut metadata).await
        else {
            panic!("expected discovery request");
        };
        let presence = serde_json::from_value(serde_json::json!({
            "kernel_id":"worker", "machine_id":"slice:fixture", "public_key":worker.relay_public_key
        }))
        .unwrap();
        send(
            &mut metadata,
            RelayEnvelope::ClientMetadataResponse {
                request_id,
                machines: None,
                kernels: None,
                kernel: Some(presence),
                error: None,
            },
        )
        .await;
        assert!(matches!(metadata.next().await, Some(Ok(Message::Close(_)))));
        let _ = metadata.close(None).await;
        let mut socket = crate::transport::relay_socket_connect::accept_as_relay(
            listener.accept().await.unwrap().0,
        )
        .await
        .unwrap();
        assert!(matches!(
            receive(&mut socket).await,
            RelayEnvelope::DaemonRegister { .. }
        ));
        let RelayEnvelope::DaemonPeerRequest {
            request_id,
            encrypted_request,
            ..
        } = receive(&mut socket).await
        else {
            panic!("expected encrypted peer request");
        };
        relay_crypto::decrypt_payload_for_private_key(
            &worker.relay_private_key,
            &encrypted_request,
        )
        .unwrap();
        let response_key = if wrong_key {
            relay_crypto::generate_private_key_base64()
        } else {
            worker.relay_private_key
        };
        let response = RelayPeerResponse::Pong {
            value: "reply".into(),
            daemon_id: "worker".into(),
            relay_peer_protocol_version: None,
        };
        send(
            &mut socket,
            RelayEnvelope::DaemonPeerResponse {
                request_id,
                from_daemon_id: if wrong_key {
                    "worker".into()
                } else {
                    "other-worker".into()
                },
                encrypted_response: Some(
                    relay_crypto::encrypt_payload_for_peer(
                        &response_key,
                        &home_key,
                        &serde_json::to_vec(&response).unwrap(),
                    )
                    .unwrap(),
                ),
                error: None,
            },
        )
        .await;
        assert!(matches!(socket.next().await, Some(Ok(Message::Close(_)))));
        let _ = socket.close(None).await;
    });
    let response = send_peer_request_via_temporary_connection_with_timeout(
        &home,
        ClientTarget {
            daemon_id: Some("worker".into()),
            daemon_alias: None,
        },
        RelayPeerRequest::Ping {
            value: "request".into(),
        },
        Duration::from_secs(3),
    )
    .await;
    timeout(Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    let error = response.expect_err("mismatched response identity must not be accepted");
    assert!(
        error
            .to_string()
            .contains("peer response identity mismatch"),
        "{error}"
    );
}

#[tokio::test]
async fn temporary_peer_request_rechecks_authority_after_discovery_before_send() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut home = crate::config::DaemonConfig::for_tests();
    let worker = crate::config::DaemonConfig::for_tests();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    home.relay_url = Some(format!("ws://{}", listener.local_addr().unwrap()));
    home.relay_token = Some("authorization-fixture".into());
    let server = tokio::spawn(async move {
        let mut metadata = accept_async(listener.accept().await.unwrap().0)
            .await
            .unwrap();
        let RelayEnvelope::ClientMetadataRequest { request_id, .. } = receive(&mut metadata).await
        else {
            panic!("expected discovery")
        };
        let presence = serde_json::from_value(serde_json::json!({"kernel_id":"worker", "machine_id":"fixture-machine", "public_key":worker.relay_public_key})).unwrap();
        send(
            &mut metadata,
            RelayEnvelope::ClientMetadataResponse {
                request_id,
                machines: None,
                kernels: None,
                kernel: Some(presence),
                error: None,
            },
        )
        .await;
        assert!(matches!(metadata.next().await, Some(Ok(Message::Close(_)))));
        let _ = metadata.close(None).await;
        listener
    });
    let checks = AtomicUsize::new(0);
    let result = send_peer_request_via_temporary_connection_authorized(
        &home,
        ClientTarget {
            daemon_id: Some("worker".into()),
            daemon_alias: None,
        },
        RelayPeerRequest::Ping {
            value: "must-not-send".into(),
        },
        Duration::from_secs(3),
        || {
            if checks.fetch_add(1, Ordering::SeqCst) == 0 {
                Ok(())
            } else {
                Err(DaemonError::LocalTransport {
                    operation: "peer request authorization",
                    message: "test grant revoked".into(),
                })
            }
        },
    )
    .await;
    assert!(result
        .unwrap_err()
        .to_string()
        .contains("test grant revoked"));
    assert_eq!(checks.load(Ordering::SeqCst), 2);
    let listener = server.await.unwrap().into_std().unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "invalid authority opened a peer socket"
    );
}

#[tokio::test]
async fn temporary_peer_request_connection_is_capped_independently_of_card_deadline() {
    for deadline in [Some(Duration::from_secs(315)), None] {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.relay_request_timeout_ms = 500;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        config.relay_url = Some(format!("ws://{}", listener.local_addr().unwrap()));
        config.relay_token = Some("connect-deadline-fixture".into());
        let peer_key = relay_crypto::public_key_from_private_key_base64(
            &relay_crypto::generate_private_key_base64(),
        )
        .unwrap();
        let (release, released) = oneshot::channel();
        let server = tokio::spawn(async move {
            let mut metadata = accept_async(listener.accept().await.unwrap().0)
                .await
                .unwrap();
            let RelayEnvelope::ClientMetadataRequest { request_id, .. } =
                receive(&mut metadata).await
            else {
                panic!("expected metadata discovery");
            };
            send(&mut metadata, RelayEnvelope::ClientMetadataResponse {
                request_id, machines: None, kernels: None,
                kernel: Some(serde_json::from_value(serde_json::json!({
                    "kernel_id": "worker", "machine_id": "slice:fixture", "public_key": peer_key
                })).unwrap()), error: None,
            }).await;
            assert!(matches!(metadata.next().await, Some(Ok(Message::Close(_)))));
            let _ = metadata.close(None).await;
            // TCP accepts, but the peer WebSocket handshake never finishes.
            let _stalled_socket = listener.accept().await.unwrap().0;
            let _ = released.await;
        });
        let error = timeout(
            Duration::from_secs(3),
            send_peer_request_via_temporary_connection_with_optional_timeout(
                &config,
                ClientTarget {
                    daemon_id: Some("worker".into()),
                    daemon_alias: None,
                },
                RelayPeerRequest::Ping {
                    value: "connect deadline".into(),
                },
                deadline,
            ),
        )
        .await
        .expect("connect must not wait for a human deadline")
        .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("connect temporary relay peer socket"),
            "{error}"
        );
        assert!(error.to_string().contains("500ms"), "{error}");
        let _ = release.send(());
        server.await.unwrap();
    }
}

// Inject the actual pending-response envelope, covering the persistent path as
// well as the classifier shared by temporary peer connections.
#[tokio::test]
async fn cleanup_absence_requires_matching_non_retryable_target_reply() {
    for (from, code, retryable, accepted) in [
        ("worker", "leased_agent_not_found", false, true),
        ("other-worker", "leased_agent_not_found", false, false),
        ("", "leased_agent_not_found", false, false),
        ("worker", "leased_agent_not_found", true, false),
        ("worker", "execution_lease_not_found", false, false),
        ("worker", "target_disconnected", true, false),
        ("worker", "unauthorized", false, false),
    ] {
        let home = crate::config::DaemonConfig::for_tests();
        let worker = crate::config::DaemonConfig::for_tests();
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let (sender, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(4);
        state
            .write()
            .await
            .test_set_connected_sender(sender, "ws://fixture");
        let waiter = peer_client::enqueue_peer_request_to_known_kernel_via_relay_authorized(
            &home,
            &state,
            ClientTarget {
                daemon_id: Some("worker".into()),
                daemon_alias: None,
            },
            &worker.relay_public_key,
            RelayPeerRequest::DestroyLeasedAgent {
                leased_agent_id: "bound-agent".into(),
            },
            Duration::from_secs(3),
            || Ok(()),
        )
        .await
        .unwrap();
        let RelayEnvelope::DaemonPeerRequest { request_id, .. } = priority_rx.recv().await.unwrap()
        else {
            panic!("request");
        };
        peer_client::resolve_pending_peer_response(
            &state,
            request_id,
            RelayPeerResponseEnvelope {
                from_daemon_id: from.into(),
                encrypted_response: None,
                error: Some(chariox_relay::protocol::RelayError {
                    code: code.into(),
                    message: "synthetic".into(),
                    retryable,
                }),
            },
        )
        .await;
        let error = waiter.wait().await.unwrap_err();
        assert_eq!(
            matches!(error, DaemonError::RelayPeerCleanupAbsent { ref worker_kernel_id, ref resource_id, code: "leased_agent_not_found" }
            if worker_kernel_id == "worker" && resource_id == "bound-agent"),
            accepted,
            "source={from} code={code} retryable={retryable}: {error}"
        );
    }
}

#[test]
fn cleanup_absence_is_never_promoted_for_unbound_target_or_non_cleanup_request() {
    let error = || chariox_relay::protocol::RelayError {
        code: "leased_agent_not_found".into(),
        message: "synthetic".into(),
        retryable: false,
    };
    let destroy = RelayPeerRequest::DestroyLeasedAgent {
        leased_agent_id: "bound-agent".into(),
    };
    assert!(matches!(
        cleanup_peer_error(
            "test",
            error(),
            cleanup_request_resource(&destroy),
            None,
            "worker"
        ),
        DaemonError::RelayTransport { .. }
    ));
    assert!(matches!(
        cleanup_peer_error(
            "test",
            error(),
            cleanup_request_resource(&RelayPeerRequest::Ping {
                value: "test".into()
            }),
            Some("worker"),
            "worker"
        ),
        DaemonError::RelayTransport { .. }
    ));
}

#[tokio::test]
async fn persistent_peer_cleanup_rejects_encrypted_ack_from_another_identity() {
    for wrong_key in [true, false] {
        let home = crate::config::DaemonConfig::for_tests();
        let worker = crate::config::DaemonConfig::for_tests();
        let other = crate::config::DaemonConfig::for_tests();
        let state = Arc::new(RwLock::new(RelayClientState::default()));
        let (sender, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(4);
        state
            .write()
            .await
            .test_set_connected_sender(sender, "ws://fixture");
        let waiter = peer_client::enqueue_peer_request_to_known_kernel_via_relay_authorized(
            &home,
            &state,
            ClientTarget {
                daemon_id: Some("worker".into()),
                daemon_alias: None,
            },
            &worker.relay_public_key,
            RelayPeerRequest::DestroyLeasedAgent {
                leased_agent_id: "bound-agent".into(),
            },
            Duration::from_secs(3),
            || Ok(()),
        )
        .await
        .unwrap();
        let RelayEnvelope::DaemonPeerRequest { request_id, .. } = priority_rx.recv().await.unwrap()
        else {
            panic!("request");
        };
        let encrypted = relay_crypto::encrypt_payload_for_peer(
            if wrong_key {
                &other.relay_private_key
            } else {
                &worker.relay_private_key
            },
            &home.relay_public_key,
            &serde_json::to_vec(&RelayPeerResponse::LeasedAgentDestroyed {
                leased_agent_id: "bound-agent".into(),
            })
            .unwrap(),
        )
        .unwrap();
        peer_client::resolve_pending_peer_response(
            &state,
            request_id,
            RelayPeerResponseEnvelope {
                from_daemon_id: if wrong_key {
                    "worker".into()
                } else {
                    "other-worker".into()
                },
                encrypted_response: Some(encrypted),
                error: None,
            },
        )
        .await;
        assert!(matches!(
            waiter.wait().await.unwrap_err(),
            DaemonError::LocalTransport {
                operation: "authenticate relay peer response",
                ..
            }
        ));
    }
}

#[test]
fn verified_cleanup_absence_keeps_relay_business_code() {
    let error = DaemonError::RelayPeerCleanupAbsent {
        worker_kernel_id: "worker".into(),
        resource_id: "agent".into(),
        code: "leased_agent_not_found",
    };
    let mapped = crate::transport::relay_client::request_errors::map_relay_error(&error);
    assert_eq!(mapped.code, "leased_agent_not_found");
    assert!(!mapped.retryable);
}

// MP-08 / MP-10: a worker that cannot store a transferred skill package refuses
// the turn once, with the next step, instead of a retryable transport error.
#[test]
fn a_skill_package_the_worker_cannot_store_is_refused_once_with_the_next_step() {
    let error = DaemonError::LocalTransport {
        operation: "skill.package",
        message: "cannot create skill package directory".into(),
    };
    let mapped = crate::transport::relay_client::request_errors::map_relay_error(&error);
    assert_eq!(
        mapped.code,
        crate::transport::relay_peer::SKILL_PACKAGE_STORE_FAILED_CODE
    );
    assert!(!mapped.retryable);
    assert!(mapped
        .message
        .contains("cannot create skill package directory"));
    assert!(mapped.message.contains("then send the message again"));
}

#[tokio::test]
async fn mp11_persistent_peer_response_rejects_another_key() {
    let home = crate::config::DaemonConfig::for_tests();
    let worker = crate::config::DaemonConfig::for_tests();
    let attacker = crate::config::DaemonConfig::for_tests();
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (sender, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(4);
    state
        .write()
        .await
        .test_set_connected_sender(sender, "ws://fixture");
    let waiter = peer_client::enqueue_peer_request_to_known_kernel_via_relay_with_timeout(
        &home,
        &state,
        ClientTarget {
            daemon_id: Some("worker".into()),
            daemon_alias: None,
        },
        &worker.relay_public_key,
        RelayPeerRequest::Ping {
            value: "fixture".into(),
        },
        Duration::from_secs(3),
    )
    .await
    .unwrap();
    let RelayEnvelope::DaemonPeerRequest { request_id, .. } = priority_rx.recv().await.unwrap()
    else {
        panic!("expected request");
    };
    let response = RelayPeerResponse::Pong {
        value: "forged".into(),
        daemon_id: "worker".into(),
        relay_peer_protocol_version: Some(
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        ),
    };
    let encrypted = relay_crypto::encrypt_payload_for_peer(
        &attacker.relay_private_key,
        &home.relay_public_key,
        &serde_json::to_vec(&response).unwrap(),
    )
    .unwrap();
    resolve_pending_peer_response_for_test(&state, request_id, "worker".into(), encrypted).await;
    assert!(
        waiter.wait().await.is_err(),
        "persistent response accepted the wrong encrypted sender key"
    );
}

// A caller deadline that fires before the helper's own response deadline drops the waiter;
// the registered worker never answers, so no pending request may be left behind.
#[tokio::test]
async fn abandoned_peer_request_leaves_no_pending_entry() {
    let home = crate::config::DaemonConfig::for_tests();
    let worker = crate::config::DaemonConfig::for_tests();
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (sender, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(8);
    state
        .write()
        .await
        .test_set_connected_sender(sender, "ws://fixture");
    for _ in 0..3 {
        let probe = peer_client::send_peer_request_to_known_kernel_via_relay_with_timeout(
            &home,
            &state,
            ClientTarget {
                daemon_id: Some("worker".into()),
                daemon_alias: None,
            },
            &worker.relay_public_key,
            RelayPeerRequest::Ping {
                value: "unanswered".into(),
            },
            Duration::from_secs(30),
        );
        assert!(timeout(Duration::from_millis(50), probe).await.is_err());
        assert!(priority_rx.try_recv().is_ok(), "request was not sent");
        assert!(state.read().await.pending_peer_requests.is_empty());
    }
}

#[tokio::test]
async fn direct_stale_identity_error_drops_link_and_replays_over_relay() {
    let home = crate::config::DaemonConfig::for_tests();
    let worker = crate::config::DaemonConfig::for_tests();
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (sender, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(8);
    let (direct_sender, mut direct_rx) = rtc_dial::RtcDialSender::test_channel();
    {
        let mut guard = state.write().await;
        guard.test_set_connected_sender(sender, "ws://fixture");
        guard
            .peer_direct
            .test_install_link("worker", &worker.relay_public_key, direct_sender);
    }
    assert!(state.read().await.peer_direct.has_active_link("worker"));

    let waiter = peer_client::enqueue_peer_request_to_known_kernel_via_relay_with_timeout(
        &home,
        &state,
        ClientTarget {
            daemon_id: Some("worker".into()),
            daemon_alias: None,
        },
        &worker.relay_public_key,
        RelayPeerRequest::Ping {
            value: "after-rollover".into(),
        },
        Duration::from_secs(3),
    )
    .await
    .unwrap();
    let waiter_task = tokio::spawn(async move { waiter.wait().await });

    // First attempt goes over the direct link, not the relay socket.
    assert!(priority_rx.try_recv().is_err());
    let direct_frame = match direct_rx.recv().await.expect("direct request") {
        rtc_dial::DialCommand::Send(text) => text,
        _ => panic!("expected direct PeerRequest send"),
    };
    let parsed: serde_json::Value = serde_json::from_str(&direct_frame).unwrap();
    let request_id = parsed["request_id"].as_str().unwrap().to_string();

    // Responder rejects over direct because its cached lease identity expired.
    peer_client::resolve_pending_peer_response(
        &state,
        request_id.clone(),
        RelayPeerResponseEnvelope {
            from_daemon_id: "worker".into(),
            encrypted_response: None,
            error: Some(chariox_relay::protocol::RelayError {
                code: "unauthorized".into(),
                message: "relay machine identity has expired".into(),
                retryable: false,
            }),
        },
    )
    .await;

    // Stale direct link is dropped and closed, and the exact request replays over the relay.
    let replayed = timeout(Duration::from_secs(2), priority_rx.recv())
        .await
        .expect("relay replay should arrive immediately")
        .expect("relay channel open");
    let RelayEnvelope::DaemonPeerRequest {
        request_id: replay_id,
        ..
    } = replayed
    else {
        panic!("expected replayed DaemonPeerRequest");
    };
    assert_eq!(replay_id, request_id);
    assert!(!state.read().await.peer_direct.has_active_link("worker"));
    assert!(matches!(
        direct_rx.recv().await,
        Some(rtc_dial::DialCommand::Close)
    ));

    let response = RelayPeerResponse::Pong {
        value: "after-rollover".into(),
        daemon_id: "worker".into(),
        relay_peer_protocol_version: Some(
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        ),
    };
    let encrypted = relay_crypto::encrypt_payload_for_peer(
        &worker.relay_private_key,
        &home.relay_public_key,
        &serde_json::to_vec(&response).unwrap(),
    )
    .unwrap();
    resolve_pending_peer_response_for_test(&state, replay_id, "worker".into(), encrypted).await;
    assert!(matches!(
        waiter_task.await.unwrap().unwrap(),
        RelayPeerResponse::Pong { value, .. } if value == "after-rollover"
    ));

    // If the relay path itself ALSO rejects with expired identity, fail closed without looping.
    let (direct_sender2, mut direct_rx2) = rtc_dial::RtcDialSender::test_channel();
    state.read().await.peer_direct.test_install_link(
        "worker",
        &worker.relay_public_key,
        direct_sender2,
    );
    let waiter2 = peer_client::enqueue_peer_request_to_known_kernel_via_relay_with_timeout(
        &home,
        &state,
        ClientTarget {
            daemon_id: Some("worker".into()),
            daemon_alias: None,
        },
        &worker.relay_public_key,
        RelayPeerRequest::Ping {
            value: "truly-expired".into(),
        },
        Duration::from_secs(3),
    )
    .await
    .unwrap();
    let waiter2_task = tokio::spawn(async move { waiter2.wait().await });
    let direct_frame2 = match direct_rx2.recv().await.expect("direct request 2") {
        rtc_dial::DialCommand::Send(text) => text,
        _ => panic!("expected direct PeerRequest send"),
    };
    let request_id2 = serde_json::from_str::<serde_json::Value>(&direct_frame2).unwrap()
        ["request_id"]
        .as_str()
        .unwrap()
        .to_string();
    peer_client::resolve_pending_peer_response(
        &state,
        request_id2.clone(),
        RelayPeerResponseEnvelope {
            from_daemon_id: "worker".into(),
            encrypted_response: None,
            error: Some(chariox_relay::protocol::RelayError {
                code: "unauthorized".into(),
                message: "relay machine identity has expired".into(),
                retryable: false,
            }),
        },
    )
    .await;
    let RelayEnvelope::DaemonPeerRequest {
        request_id: replay_id2,
        ..
    } = timeout(Duration::from_secs(2), priority_rx.recv())
        .await
        .unwrap()
        .unwrap()
    else {
        panic!("expected replay 2");
    };
    peer_client::resolve_pending_peer_response(
        &state,
        replay_id2,
        RelayPeerResponseEnvelope {
            from_daemon_id: "worker".into(),
            encrypted_response: None,
            error: Some(chariox_relay::protocol::RelayError {
                code: "unauthorized".into(),
                message: "relay machine identity has expired".into(),
                retryable: false,
            }),
        },
    )
    .await;
    let err = waiter2_task.await.unwrap().unwrap_err();
    assert!(matches!(
        err,
        DaemonError::RelayTransport {
            ref code,
            retryable: false,
            ..
        } if code == "unauthorized"
    ));
}

/// The relay refuses a request, in its own name (`from` is empty) or in the worker's. With `direct`
/// the request went out over a direct link first, which ended before the answer.
async fn refused_by_the_relay(
    request: RelayPeerRequest,
    direct: bool,
    from: &str,
    code: &str,
) -> DaemonError {
    let home = crate::config::DaemonConfig::for_tests();
    let worker = crate::config::DaemonConfig::for_tests();
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (sender, mut relay_rx, _event_rx) = RelayOutgoingSender::channel(8);
    let (direct_sender, mut direct_rx) = rtc_dial::RtcDialSender::test_channel();
    {
        let mut guard = state.write().await;
        guard.test_set_connected_sender(sender, "ws://fixture");
        if direct {
            guard
                .peer_direct
                .test_install_link("worker", &worker.relay_public_key, direct_sender);
        }
    }
    let waiter = enqueue_peer_request_to_known_kernel_via_relay_with_timeout(
        &home,
        &state,
        ClientTarget {
            daemon_id: Some("worker".into()),
            daemon_alias: None,
        },
        &worker.relay_public_key,
        request,
        Duration::from_secs(30),
    )
    .await
    .unwrap();
    let waiter = tokio::spawn(waiter.wait());
    let refusal = |from: &str, code: &str| RelayPeerResponseEnvelope {
        from_daemon_id: from.into(),
        encrypted_response: None,
        error: Some(chariox_relay::protocol::RelayError {
            code: code.into(),
            message: "no answer".into(),
            retryable: true,
        }),
    };
    if direct {
        let Some(rtc_dial::DialCommand::Send(frame)) = direct_rx.recv().await else {
            panic!("expected the request on the direct link");
        };
        let frame: serde_json::Value = serde_json::from_str(&frame).unwrap();
        peer_client::resolve_pending_peer_response(
            &state,
            frame["request_id"].as_str().unwrap().into(),
            refusal("worker", PEER_DIRECT_DISCONNECTED_CODE),
        )
        .await;
    }
    let Some(RelayEnvelope::DaemonPeerRequest { request_id, .. }) = relay_rx.recv().await else {
        panic!("expected the request on the relay");
    };
    peer_client::resolve_pending_peer_response(&state, request_id, refusal(from, code)).await;
    waiter.await.unwrap().unwrap_err()
}

fn changing_request() -> RelayPeerRequest {
    RelayPeerRequest::DestroyLeasedAgent {
        leased_agent_id: "leased".into(),
    }
}

fn has_code(error: &DaemonError, expected: &str) -> bool {
    matches!(error, DaemonError::RelayTransport { code, .. } if code == expected)
}

#[tokio::test]
async fn a_refused_repeat_does_not_say_that_the_direct_request_never_ran() {
    for from in ["", "worker"] {
        // The other kernel may have run this one before its direct link ended.
        let changing =
            refused_by_the_relay(changing_request(), true, from, "target_not_connected").await;
        assert!(
            has_code(&changing, PEER_DIRECT_DISCONNECTED_CODE),
            "from {from:?}: {changing:?}"
        );

        // Whether this one ran makes no difference.
        let ping = RelayPeerRequest::Ping {
            value: "again".into(),
        };
        let reading = refused_by_the_relay(ping, true, from, "target_not_connected").await;
        assert!(
            has_code(&reading, "target_not_connected"),
            "from {from:?}: {reading:?}"
        );
    }
}

#[tokio::test]
async fn a_full_relay_queue_on_the_repeat_leaves_a_remote_start_uncertain() {
    let start = RelayPeerRequest::SpawnLeasedAgent {
        lease_id: "lease".into(),
        provider: "codex".into(),
        account_profile: "default".into(),
        model: None,
        effort: None,
        service_tier: None,
        service_tier_inherited: None,
        execution_mode: None,
        permission_level: None,
        workspace_live_sync_mode: None,
        worktree_id: None,
        worktree_placement: None,
    };
    let error = refused_by_the_relay(start, true, "worker", "target_backpressure").await;
    // A start with this error stays open for its owner: the agent may exist there.
    assert!(error.is_peer_answer_lost(), "{error:?}");
    assert!(!error.is_answered_peer_refusal(), "{error:?}");
}

#[tokio::test]
async fn a_full_relay_reply_queue_leaves_a_remote_start_uncertain_without_a_direct_attempt() {
    let start = || RelayPeerRequest::SpawnLeasedAgent {
        lease_id: "lease".into(),
        provider: "codex".into(),
        account_profile: "default".into(),
        model: None,
        effort: None,
        service_tier: None,
        service_tier_inherited: None,
        execution_mode: None,
        permission_level: None,
        workspace_live_sync_mode: None,
        worktree_id: None,
        worktree_placement: None,
    };
    // Row 2125: queue full on the way back means the worker already ran the request.
    let way_back = refused_by_the_relay(
        start(),
        false,
        "worker",
        chariox_relay::protocol::REPLY_BACKPRESSURE_CODE,
    )
    .await;
    assert!(way_back.is_peer_answer_lost(), "{way_back:?}");
    assert!(!way_back.is_answered_peer_refusal(), "{way_back:?}");

    // Queue full on the way there means nothing reached the worker.
    let way_there = refused_by_the_relay(
        start(),
        false,
        "worker",
        chariox_relay::protocol::TARGET_BACKPRESSURE_CODE,
    )
    .await;
    assert!(!way_there.is_peer_answer_lost(), "{way_there:?}");
    assert!(way_there.is_answered_peer_refusal(), "{way_there:?}");
}

#[tokio::test]
async fn a_relay_refusal_without_a_direct_request_still_says_never_ran() {
    for from in ["", "worker"] {
        let error =
            refused_by_the_relay(changing_request(), false, from, "target_not_connected").await;
        // With this code a prompt counts as never admitted and is sent again.
        assert!(
            has_code(&error, "target_not_connected"),
            "from {from:?}: {error:?}"
        );
        assert!(error.is_answered_peer_refusal(), "from {from:?}: {error:?}");
    }
}

#[tokio::test]
async fn direct_signal_request_survives_absent_and_disconnecting_relay() {
    let home = crate::config::DaemonConfig::for_tests();
    let worker = crate::config::DaemonConfig::for_tests();
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (sender, mut rx) = rtc_dial::RtcDialSender::test_channel();
    state
        .read()
        .await
        .peer_direct
        .test_install_link("worker", &worker.relay_public_key, sender);
    let waiter = enqueue_peer_request_to_known_kernel_via_relay_with_timeout(
        &home,
        &state,
        ClientTarget {
            daemon_id: Some("worker".into()),
            daemon_alias: None,
        },
        &worker.relay_public_key,
        RelayPeerRequest::Ping {
            value: "direct".into(),
        },
        Duration::from_secs(3),
    )
    .await
    .expect("an authenticated direct link needs no relay sender");
    let rtc_dial::DialCommand::Send(frame) = rx.try_recv().unwrap() else {
        panic!("expected direct request");
    };
    let frame: serde_json::Value = serde_json::from_str(&frame).unwrap();
    connection_state::set_disconnected(&state).await;
    let response = RelayPeerResponse::Pong {
        value: "direct".into(),
        daemon_id: "worker".into(),
        relay_peer_protocol_version: None,
    };
    let encrypted = relay_crypto::encrypt_payload_for_peer(
        &worker.relay_private_key,
        &home.relay_public_key,
        &serde_json::to_vec(&response).unwrap(),
    )
    .unwrap();
    resolve_pending_peer_response_for_test(
        &state,
        frame["request_id"].as_str().unwrap().into(),
        "worker".into(),
        encrypted,
    )
    .await;
    assert_eq!(waiter.wait().await.unwrap(), response);
    assert!(state.read().await.pending_peer_requests.is_empty());
}

// Row 979: when a Cloud-enrolled kernel's relay peer request (e.g. account/Environment copy to a
// newly rented machine) is rejected over the relay with "relay machine identity has expired", it
// must refresh its Cloud relay token, reauthenticate the live socket in-order via DaemonHeartbeat,
// and replay the exact encrypted request once — then fail closed if the refreshed token is also
// rejected.
#[tokio::test]
async fn row979_relay_peer_request_refreshes_cloud_identity_and_replays_once_on_expired_identity() {
    use base64::Engine as _;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn synthetic_jwt(thumbprint: &str, machine_id: &str, exp_secs: u64, jti: &str) -> String {
        let header = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(r#"{"alg":"HS256","typ":"JWT"}"#);
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(
            serde_json::json!({
                "exp": exp_secs,
                "jti": jti,
                "realm_id": "realm-979",
                "aud": "wss://relay.example.test/",
                "public_key_thumbprint": thumbprint,
                "machine_id": machine_id,
            })
            .to_string(),
        );
        format!("{header}.{payload}.sig-{jti}")
    }

    let dir = crate::test_temp_dir::TestTempDir::new("row979-relay-refresh");
    let mut home = crate::config::DaemonConfig::for_tests();
    home.user_config_path = dir.path().join("config.toml");
    home.user_config.state.path = Some(dir.path().join("state.db").display().to_string());
    home.user_config.history.operational.path =
        Some(dir.path().join("history.db").display().to_string());
    let home = home.with_session_history_root(dir.path().join("sessions"));
    let worker = crate::config::DaemonConfig::for_tests();

    let thumbprint =
        crate::runtime::terminal_pairings::public_key_thumbprint(&home.relay_public_key);
    let now_secs = crate::session::unix_epoch_ms() / 1_000;
    let stale_token = synthetic_jwt(
        &thumbprint,
        &home.host_machine_id,
        now_secs + 120,
        "stale-1",
    );
    let fresh_token_1 = synthetic_jwt(
        &thumbprint,
        &home.host_machine_id,
        now_secs + 300,
        "fresh-1",
    );
    let fresh_token_2 = synthetic_jwt(
        &thumbprint,
        &home.host_machine_id,
        now_secs + 600,
        "fresh-2",
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
    let tokens = Arc::new(std::sync::Mutex::new(std::collections::VecDeque::from([
        fresh_token_1.clone(),
        fresh_token_2.clone(),
    ])));
    let tokens_for_server = Arc::clone(&tokens);
    let server_task = tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let _ = chariox_kernel_base::test_support::http_fixture::read_http_request_async(
                &mut stream,
            )
            .await;
            let next_token = tokens_for_server
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| "exhausted".into());
            let body = serde_json::json!({
                "token": next_token,
                "expiresAt": "2030-01-01T00:00:00Z",
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = chariox_kernel_base::test_support::http_fixture::write_http_response_async(
                &mut stream,
                response.as_bytes(),
            )
            .await;
        }
    });

    let mut home = home;
    home.relay_url = Some("wss://relay.example.test/".into());
    home.relay_token = Some(stale_token.clone());
    home.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        api_url,
        email: "owner@example.test".into(),
        account_id: "acct-979".into(),
        user_id: "user-979".into(),
        account_slug: "acct".into(),
        realm_id: "realm-979".into(),
        relay_url: "wss://relay.example.test/".into(),
        issuer_id: "issuer-979".into(),
        kernel_id: Some(home.daemon_id.clone()),
        machine_id: Some(home.host_machine_id.clone()),
        kernel_credential: Some("synthetic-kernel-cred".into()),
        kernel_public_key_thumbprint: Some(thumbprint),
        token_expires_at_ms: Some((now_secs + 120) * 1_000),
        ..Default::default()
    });

    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(home.clone()).unwrap()));
    let router = Arc::new(
        crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app,
            INTERACTIVE_COMMAND_QUEUE_LIMIT,
        ),
    );
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (sender, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(16);
    {
        let mut guard = state.write().await;
        guard.test_set_connected_sender(sender, "ws://fixture");
        guard.router_weak = Some(Arc::downgrade(&router));
    }

    async fn recv_next_ping_request(
        priority_rx: &mut tokio::sync::mpsc::Receiver<RelayEnvelope>,
        worker_private_key: &str,
        expected_value: &str,
    ) -> String {
        timeout(Duration::from_secs(3), async {
            loop {
                match priority_rx.recv().await.expect("channel open") {
                    RelayEnvelope::DaemonPeerRequest {
                        request_id,
                        encrypted_request,
                        ..
                    } => {
                        let decrypted = relay_crypto::decrypt_payload_for_private_key(
                            worker_private_key,
                            &encrypted_request,
                        )
                        .expect("decrypt peer request");
                        if let Ok(RelayPeerRequest::Ping { value }) =
                            crate::transport::relay_peer::open_peer_plaintext::<RelayPeerRequest>(
                                &decrypted.plaintext,
                            )
                        {
                            if value == expected_value {
                                return request_id;
                            }
                        }
                    }
                    other => panic!("unexpected envelope while waiting for Ping: {other:?}"),
                }
            }
        })
        .await
        .expect("timed out waiting for expected Ping DaemonPeerRequest")
    }

    async fn recv_reauth_then_replay(
        priority_rx: &mut tokio::sync::mpsc::Receiver<RelayEnvelope>,
        expected_request_id: &str,
        expected_token: &str,
    ) {
        let mut saw_reauth = false;
        timeout(Duration::from_secs(3), async {
            loop {
                match priority_rx.recv().await.expect("channel open") {
                    RelayEnvelope::DaemonHeartbeat {
                        registration: Some(reauth_reg),
                        ..
                    } => {
                        assert_eq!(reauth_reg.auth_token, expected_token);
                        saw_reauth = true;
                    }
                    RelayEnvelope::DaemonPeerRequest { request_id, .. }
                        if request_id == expected_request_id =>
                    {
                        assert!(
                            saw_reauth,
                            "DaemonHeartbeat reauthentication must precede replayed DaemonPeerRequest"
                        );
                        return;
                    }
                    RelayEnvelope::DaemonPeerRequest { .. } => {
                        // Ignore unrelated background PeerDirectConnect signaling frames.
                    }
                    other => panic!("unexpected envelope during reauth+replay: {other:?}"),
                }
            }
        })
        .await
        .expect("timed out waiting for DaemonHeartbeat + replayed DaemonPeerRequest");
    }

    // 1. First request over relay receives "relay machine identity has expired", refreshes the
    // Cloud relay token, reauthenticates the socket with DaemonHeartbeat, and replays once.
    let waiter = peer_client::enqueue_peer_request_to_known_kernel_via_relay_with_timeout(
        &home,
        &state,
        ClientTarget {
            daemon_id: Some("worker".into()),
            daemon_alias: None,
        },
        &worker.relay_public_key,
        RelayPeerRequest::Ping {
            value: "row979-copy".into(),
        },
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    let waiter_task = tokio::spawn(async move { waiter.wait().await });

    let first_id =
        recv_next_ping_request(&mut priority_rx, &worker.relay_private_key, "row979-copy").await;

    peer_client::resolve_pending_peer_response(
        &state,
        first_id.clone(),
        RelayPeerResponseEnvelope {
            from_daemon_id: "worker".into(),
            encrypted_response: None,
            error: Some(chariox_relay::protocol::RelayError {
                code: "unauthorized".into(),
                message: "relay machine identity has expired".into(),
                retryable: false,
            }),
        },
    )
    .await;

    recv_reauth_then_replay(&mut priority_rx, &first_id, &fresh_token_1).await;

    let response = RelayPeerResponse::Pong {
        value: "row979-copy".into(),
        daemon_id: "worker".into(),
        relay_peer_protocol_version: Some(
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        ),
    };
    let encrypted = relay_crypto::encrypt_payload_for_peer(
        &worker.relay_private_key,
        &home.relay_public_key,
        &serde_json::to_vec(&response).unwrap(),
    )
    .unwrap();
    resolve_pending_peer_response_for_test(&state, first_id, "worker".into(), encrypted).await;
    assert!(matches!(
        waiter_task.await.unwrap().unwrap(),
        RelayPeerResponse::Pong { value, .. } if value == "row979-copy"
    ));

    // 2. If the replay AFTER refreshing ALSO returns expired identity, fail closed without looping.
    let waiter2 = peer_client::enqueue_peer_request_to_known_kernel_via_relay_with_timeout(
        &home,
        &state,
        ClientTarget {
            daemon_id: Some("worker".into()),
            daemon_alias: None,
        },
        &worker.relay_public_key,
        RelayPeerRequest::Ping {
            value: "row979-still-expired".into(),
        },
        Duration::from_secs(5),
    )
    .await
    .unwrap();
    let waiter2_task = tokio::spawn(async move { waiter2.wait().await });

    let second_id = recv_next_ping_request(
        &mut priority_rx,
        &worker.relay_private_key,
        "row979-still-expired",
    )
    .await;
    peer_client::resolve_pending_peer_response(
        &state,
        second_id.clone(),
        RelayPeerResponseEnvelope {
            from_daemon_id: "worker".into(),
            encrypted_response: None,
            error: Some(chariox_relay::protocol::RelayError {
                code: "unauthorized".into(),
                message: "relay machine identity has expired".into(),
                retryable: false,
            }),
        },
    )
    .await;

    recv_reauth_then_replay(&mut priority_rx, &second_id, &fresh_token_2).await;
    peer_client::resolve_pending_peer_response(
        &state,
        second_id,
        RelayPeerResponseEnvelope {
            from_daemon_id: "worker".into(),
            encrypted_response: None,
            error: Some(chariox_relay::protocol::RelayError {
                code: "unauthorized".into(),
                message: "relay machine identity has expired".into(),
                retryable: false,
            }),
        },
    )
    .await;

    let err = waiter2_task.await.unwrap().unwrap_err();
    assert!(matches!(
        err,
        DaemonError::RelayTransport {
            ref code,
            retryable: false,
            ..
        } if code == "unauthorized"
    ));
    server_task.abort();
}

#[tokio::test]
async fn managed_slice_relay_token_requests_bypass_active_direct_link() {
    let worker = crate::config::DaemonConfig::for_tests();
    let owner = crate::config::DaemonConfig::for_tests();
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (sender, mut priority_rx, _event_rx) = RelayOutgoingSender::channel(8);
    let (direct_sender, mut direct_rx) = rtc_dial::RtcDialSender::test_channel();
    {
        let mut guard = state.write().await;
        guard.test_set_connected_sender(sender, "ws://fixture");
        guard
            .peer_direct
            .test_install_link("owner", &owner.relay_public_key, direct_sender);
    }
    assert!(state.read().await.peer_direct.has_active_link("owner"));

    let requests = [
        RelayPeerRequest::ConfirmManagedSliceRelayToken {
            slice_id: "slice-1".into(),
            owner_kernel_id: "owner".into(),
            worker_kernel_id: worker.daemon_id.clone(),
            activation_nonce: "nonce-1".into(),
        },
        RelayPeerRequest::InstallManagedSliceRelayToken {
            slice_id: "slice-1".into(),
            owner_kernel_id: "owner".into(),
            owner_machine_id: "machine-1".into(),
            activation_nonce: "nonce-1".into(),
            relay_token: crate::transport::relay_peer::RelayManagedSliceToken::new(
                "bound-token".into(),
            ),
            expires_at_ms: 9_999_999_999_000,
            relay_recovery_token: crate::transport::relay_peer::RelayManagedSliceToken::new(
                "recovery-token".into(),
            ),
            recovery_expires_at_ms: 9_999_999_999_000,
        },
        RelayPeerRequest::RefreshManagedSliceRelayToken {
            slice_id: "slice-1".into(),
            owner_kernel_id: "owner".into(),
            worker_kernel_id: worker.daemon_id.clone(),
        },
    ];

    for request in requests {
        let _waiter = peer_client::enqueue_peer_request_to_known_kernel_via_relay_with_timeout(
            &worker,
            &state,
            ClientTarget {
                daemon_id: Some("owner".into()),
                daemon_alias: None,
            },
            &owner.relay_public_key,
            request,
            Duration::from_secs(3),
        )
        .await
        .unwrap();

        assert!(
            direct_rx.try_recv().is_err(),
            "managed slice relay-token control requests must never route over peer_direct"
        );
        assert!(
            matches!(
                priority_rx.try_recv(),
                Ok(RelayEnvelope::DaemonPeerRequest { .. })
            ),
            "managed slice relay-token control requests must route over the relay socket"
        );
    }
}
