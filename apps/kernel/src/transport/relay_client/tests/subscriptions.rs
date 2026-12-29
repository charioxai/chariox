// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

#![allow(unused_imports)]
use super::support::*;
use crate::transport::relay_client::subscriptions::run_relay_subscription_loop;

#[tokio::test]
async fn terminal_output_is_raw_on_live_and_replayed_encrypted_relay_events() {
    let _guard = relay_client_test_guard().await;
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
    let session_id = create_test_session(&mut app, "workspace", "worktree");
    let attachment_id = attach_test_client(
        &mut app,
        &session_id,
        "terminal-wire",
        ClientCapabilityLevel::MessageTransport,
    );
    let records = app.terminal_stream_store().fan_out_output(
        &session_id,
        "run-1",
        None,
        crate::terminal::TerminalOutputKind::ProviderOutput,
        None,
        vec![attachment_id.clone()],
        &vec![b'x'; 65536],
    );
    let event = KernelEvent::TerminalOutput {
        records: vec![records],
    };
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        4,
    ));
    let runtime = Arc::new(RelayEventRuntime::for_tests(64));
    let stream = subscription_event_stream_id(&session_id, &attachment_id);
    let cursor = runtime
        .event_log
        .append(
            stream.clone(),
            KernelEvent::Heartbeat {
                session_id: session_id.clone(),
            },
        )
        .await
        .unwrap()
        .event_id;
    let key = relay_crypto::generate_private_key_base64();
    let public = relay_crypto::public_key_from_private_key_base64(&key).unwrap();
    approve_test_terminal(&config, &public);
    let (tx, _priority, mut rx) = RelayOutgoingSender::channel(64);
    super::super::events::emit_relay_event(
        &router,
        &tx,
        "terminal-wire",
        &public,
        &runtime,
        &stream,
        event,
    )
    .await
    .unwrap();
    async fn raw(rx: &mut mpsc::Receiver<RelayEnvelope>, key: &str) -> Vec<u8> {
        let RelayEnvelope::DaemonEvent {
            encrypted_event, ..
        } = rx.recv().await.unwrap()
        else {
            panic!("expected event")
        };
        let decrypted =
            relay_crypto::decrypt_payload_for_private_key(key, &encrypted_event).unwrap();
        assert!(
            decrypted.plaintext.starts_with(b"CXT1"),
            "terminal output is still a JSON byte array"
        );
        assert!(
            decrypted.plaintext.len() < 65536 + 2048,
            "terminal output expands on the wire"
        );
        decrypted.plaintext.to_vec()
    }
    let live = raw(&mut rx, &key).await;
    replay_recent_relay_events(
        &runtime,
        &router,
        &tx,
        "terminal-wire",
        &public,
        &session_id,
        &attachment_id,
        Some(cursor),
        true,
    )
    .await
    .unwrap();
    assert_eq!(raw(&mut rx, &key).await, live);
    let (_, resumed) = decrypt_relay_event_from_channel(&mut rx, &key).await;
    assert_eq!(resumed["event"], "transport_resumed");
    replay_recent_relay_events(
        &runtime,
        &router,
        &tx,
        "metadata-replay",
        &public,
        &session_id,
        &attachment_id,
        Some(cursor),
        false,
    )
    .await
    .unwrap();
    let (_, metadata) = decrypt_relay_event_from_channel(&mut rx, &key).await;
    assert_eq!(
        metadata["event"], "transport_resumed",
        "metadata replay must skip the terminal record"
    );
}

// MP-08 / MP-10 A12-S02: encrypted relay delivery uses the same snapshot rule.
#[tokio::test]
async fn review971c_relay_subscription_keeps_mixed_task_changes() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let session_id = create_test_session(&mut app, "workspace", "worktree");
    let attachment_id = attach_test_client(
        &mut app,
        &session_id,
        "task-subscriber",
        ClientCapabilityLevel::MessageTransport,
    );
    let app = Arc::new(Mutex::new(app));
    let router = Arc::new(CommandRouter::with_interactive_capacity(app.clone(), 4));
    let (outgoing_tx, _priority_rx, mut event_rx) = RelayOutgoingSender::channel(64);
    let private_key = relay_crypto::generate_private_key_base64();
    let public_key = relay_crypto::public_key_from_private_key_base64(&private_key).unwrap();
    let task = tokio::spawn(run_relay_subscription_loop(
        router.clone(),
        outgoing_tx,
        "task-subscription".into(),
        public_key,
        session_id.clone(),
        attachment_id.clone(),
        None,
        Arc::new(RelayEventRuntime::for_tests(64)),
        false,
        crate::transport::relay_client::subscriptions::RelaySubscriber {
            user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            connection_class: crate::local::KernelConnectionClass::Terminal,
            caller: crate::runtime::command::KernelCaller::for_relay_request(None),
            same_computer: false,
            heartbeat_interval: std::time::Duration::from_secs(5),
        },
    ));
    let result = tokio::time::timeout(Duration::from_secs(5), async {
        async fn next_snapshot(
            rx: &mut mpsc::Receiver<RelayEnvelope>,
            key: &str,
        ) -> serde_json::Value {
            loop {
                let (_, event) = decrypt_relay_event_from_channel(rx, key).await;
                if event["event"] == "session_snapshot" {
                    return event;
                }
            }
        }
        next_snapshot(&mut event_rx, &private_key).await;
        for case in 0..4 {
            let updated = crate::test_support::mixed_task_subscription_updates(
                &mut *app.lock().await,
                &session_id,
                &attachment_id,
                case,
            );
            let delivered = next_snapshot(&mut event_rx, &private_key).await;
            let expected = serde_json::to_value(updated).unwrap();
            for field in ["agent_work", "alias", "agents", "prompt_runtime"] {
                assert_eq!(
                    delivered["session"][field], expected[field],
                    "MP-08 / MP-10 relay {field}"
                );
            }
            assert_eq!(
                delivered["provider_run"]["id"],
                expected["active_provider_run_id"]
            );
            if case == 2 {
                assert_eq!(
                    delivered["agent_activity"][expected["agents"][0]["id"].as_str().unwrap()]
                        ["queued_prompt_count"],
                    1
                );
            }
        }
    })
    .await;
    task.abort();
    let _ = task.await;
    router.runtime_state().shutdown_cleanup().await.unwrap();
    result.expect("MP-08 / MP-10 relay subscriber lost a mixed task update");
}

// A subscribed client with no activity learns of a catalog mutation from the
// kernel; it must not have to poll or wait for the next heartbeat.
#[tokio::test]
async fn idle_relay_subscription_receives_skills_changed_after_catalog_mutation() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let session_id = create_test_session(&mut app, "workspace", "worktree");
    let attachment_id = attach_test_client(
        &mut app,
        &session_id,
        "idle-skills",
        ClientCapabilityLevel::MessageTransport,
    );
    let app = Arc::new(Mutex::new(app));
    let router = Arc::new(CommandRouter::with_interactive_capacity(app.clone(), 4));
    let (outgoing_tx, _priority_rx, mut event_rx) = RelayOutgoingSender::channel(64);
    let private_key = relay_crypto::generate_private_key_base64();
    let public_key = relay_crypto::public_key_from_private_key_base64(&private_key).unwrap();
    let task = tokio::spawn(run_relay_subscription_loop(
        router.clone(),
        outgoing_tx,
        "idle-skills-subscription".into(),
        public_key,
        session_id,
        attachment_id,
        None,
        Arc::new(RelayEventRuntime::for_tests(64)),
        false,
        crate::transport::relay_client::subscriptions::RelaySubscriber {
            user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            connection_class: crate::local::KernelConnectionClass::Terminal,
            caller: crate::runtime::command::KernelCaller::for_relay_request(None),
            same_computer: false,
            heartbeat_interval: std::time::Duration::from_secs(5),
        },
    ));
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        async fn next_skills_changed(rx: &mut mpsc::Receiver<RelayEnvelope>, key: &str) {
            loop {
                let (_, event) = decrypt_relay_event_from_channel(rx, key).await;
                if event["event"] == "skills_changed" {
                    return;
                }
            }
        }
        next_skills_changed(&mut event_rx, &private_key).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        while event_rx.try_recv().is_ok() {}
        crate::test_support::install_skill_through_requests(&router, "idle-probe", 0).await;
        tokio::time::timeout(
            Duration::from_secs(2),
            next_skills_changed(&mut event_rx, &private_key),
        )
        .await
        .expect("an idle relay subscription must receive skills_changed within 2 s");
    })
    .await;
    task.abort();
    let _ = task.await;
    router.runtime_state().shutdown_cleanup().await.unwrap();
    result.expect("the idle relay subscription never reached the mutation drill");
}

struct RelayEventStoreTestRoot(std::path::PathBuf);

impl RelayEventStoreTestRoot {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "chariox-{label}-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms(),
        ));
        std::fs::create_dir_all(&path).expect("relay event test root should be created");
        Self(path)
    }

    fn join(&self, path: &str) -> std::path::PathBuf {
        self.0.join(path)
    }
}

impl Drop for RelayEventStoreTestRoot {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test]
async fn relay_event_store_recovers_both_subscription_scopes_after_append_failure() {
    let root = std::env::temp_dir().join(format!(
        "chariox-relay-event-store-recovery-test-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms(),
    ));
    let counter_path = root.join("event-counter.json");
    let events_path = root.join("relay-events.jsonl");
    let runtime = RelayEventRuntime::new(&counter_path)
        .expect("persistent relay event runtime should initialize");
    let session_stream = subscription_event_stream_id("session-a", "attachment-a");

    runtime.event_log.close_persistent_file_for_tests().await;
    std::fs::remove_file(&events_path).expect("startup event file should be replaceable");
    std::fs::create_dir_all(&events_path).expect("event store path should become unwritable");
    runtime
        .event_log
        .append(
            session_stream.clone(),
            KernelEvent::Heartbeat {
                session_id: "session-a".to_string(),
            },
        )
        .await
        .expect_err("relay append failure must be visible before delivery");

    std::fs::remove_dir(&events_path).expect("event store path should become writable again");
    let session_first = runtime
        .event_log
        .append(
            session_stream.clone(),
            KernelEvent::Heartbeat {
                session_id: "session-a".to_string(),
            },
        )
        .await
        .expect("session events should recover without a runtime restart");
    let waiting_first = runtime
        .event_log
        .append(
            ROOM_LIST_SUBSCRIPTION_SCOPE,
            KernelEvent::Heartbeat {
                session_id: ROOM_LIST_SENTINEL_ID.to_string(),
            },
        )
        .await
        .expect("room-list events should recover without a runtime restart");
    let session_second = runtime
        .event_log
        .append(
            session_stream.clone(),
            KernelEvent::Heartbeat {
                session_id: "session-a".to_string(),
            },
        )
        .await
        .expect("later session events should preserve order");
    let waiting_second = runtime
        .event_log
        .append(
            ROOM_LIST_SUBSCRIPTION_SCOPE,
            KernelEvent::Heartbeat {
                session_id: ROOM_LIST_SENTINEL_ID.to_string(),
            },
        )
        .await
        .expect("later room-list events should preserve order");
    assert!(session_first.event_id < waiting_first.event_id);
    assert!(waiting_first.event_id < session_second.event_id);
    assert!(session_second.event_id < waiting_second.event_id);
    drop(runtime);

    let restarted = RelayEventRuntime::new(&counter_path)
        .expect("recovered relay event runtime should restart");
    match restarted
        .event_log
        .replay_after(&session_stream, session_first.event_id)
        .await
    {
        ReplayOutcome::Replayed(events) => {
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].event_id, session_second.event_id);
            assert!(matches!(
                &events[0].event,
                KernelEvent::Heartbeat { session_id } if session_id == "session-a"
            ));
        }
        ReplayOutcome::Gap(gap) => panic!("session events should replay in order: {gap:?}"),
    }
    match restarted
        .event_log
        .replay_after(ROOM_LIST_SUBSCRIPTION_SCOPE, waiting_first.event_id)
        .await
    {
        ReplayOutcome::Replayed(events) => {
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].event_id, waiting_second.event_id);
            assert!(matches!(
                &events[0].event,
                KernelEvent::Heartbeat { session_id }
                    if session_id == ROOM_LIST_SENTINEL_ID
            ));
        }
        ReplayOutcome::Gap(gap) => {
            panic!("room-list events should replay in order: {gap:?}")
        }
    }
    drop(restarted);
    let _ = std::fs::remove_dir_all(root);
}

/// One browser-like subscriber and its socket-local bounded-frame receiver.
struct RoomListRelayClient {
    socket: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    frames: chariox_relay::frame_transport::FrameReceiver,
    private_key: String,
}

impl RoomListRelayClient {
    async fn subscribe(url: &str, config: &DaemonConfig, name: &str) -> Self {
        let (socket, _) = connect_async(chariox_relay::frame_transport::transport_url(url))
            .await
            .expect("client should connect to relay");
        let mut client = Self {
            socket,
            frames: Default::default(),
            private_key: relay_crypto::generate_private_key_base64(),
        };
        let target = ClientTarget {
            daemon_id: Some(config.daemon_id.clone()),
            daemon_alias: None,
        };
        send_client_envelope(
            &mut client.socket,
            &RelayEnvelope::ClientConnect {
                auth_token: "secret".to_string(),
                target: target.clone(),
            },
        )
        .await;
        let connected = client.next_envelope().await;
        assert!(
            matches!(connected, RelayEnvelope::ClientConnected { .. }),
            "{connected:?}"
        );

        let client_public_key =
            relay_crypto::public_key_from_private_key_base64(&client.private_key)
                .expect("subscription public key should derive");
        approve_test_terminal(config, &client_public_key);
        let request_id = format!("{name}-subscribe");
        send_client_envelope(
            &mut client.socket,
            &RelayEnvelope::ClientSubscribe {
                request_id: request_id.clone(),
                subscription_id: format!("{name}-subscription"),
                target,
                session_id: ROOM_LIST_SENTINEL_ID.to_string(),
                attachment_id: ROOM_LIST_SENTINEL_ID.to_string(),
                client_public_key,
                subscription_scope: Some(ROOM_LIST_SUBSCRIPTION_SCOPE.to_string()),
                resume_from_event_id: None,
                heartbeat_interval_ms: None,
            },
        )
        .await;
        let response = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let envelope = client.next_envelope().await;
                if !matches!(envelope, RelayEnvelope::ClientEvent { .. }) {
                    break envelope;
                }
            }
        })
        .await
        .expect("expected a relay subscription response");
        let RelayEnvelope::ClientResponse {
            request_id: answered,
            encrypted_response: Some(encrypted_response),
            error: None,
        } = response
        else {
            panic!("expected a successful subscription response, got {response:?}");
        };
        assert_eq!(answered, request_id);
        relay_crypto::decrypt_payload_for_private_key(&client.private_key, &encrypted_response)
            .expect("response should decrypt");
        client
    }

    async fn inventory(&mut self) -> (serde_json::Value, usize) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let envelope = self.next_envelope().await;
                let wire_bytes = serde_json::to_vec(&envelope).unwrap().len();
                let RelayEnvelope::ClientEvent {
                    encrypted_event, ..
                } = envelope
                else {
                    panic!("expected a Room-list event, got {envelope:?}");
                };
                let event = relay_crypto::decrypt_payload_for_private_key(
                    &self.private_key,
                    &encrypted_event,
                )
                .expect("event should decrypt");
                let inventory: serde_json::Value =
                    serde_json::from_slice(&event.plaintext).expect("event should be JSON");
                if inventory["event"] == "room_list_rows_changed" {
                    return (inventory, wire_bytes);
                }
            }
        })
        .await
        .expect("expected Room-list rows within five seconds")
    }

    async fn next_envelope(&mut self) -> RelayEnvelope {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match chariox_relay::frame_transport::read_message(
                    &mut self.socket,
                    &mut self.frames,
                )
                .await
                {
                    Some(Ok(Message::Text(text))) => {
                        return serde_json::from_str(&text).expect("relay envelope should parse");
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    other => panic!("unexpected relay message: {other:?}"),
                }
            }
        })
        .await
        .expect("expected a bounded relay envelope")
    }
}

async fn populate_framed_room_list_fixture(
    router: &CommandRouter,
    worktree: &crate::test_support::TestWorktree,
) -> usize {
    use crate::transport::kernel_protocol::room_list_rows_changed_event;

    let budget = crate::transport::perf_budget::budget("event_envelope_bytes");
    // Base64 expands the encrypted payload by a third. Measure the actual projection
    // so differences in local paths and metadata cannot make the fixture oversize.
    let minimum = chariox_relay::frame_transport::CHUNK_BYTES * 3 / 4;
    for room_count in 1..=12 {
        let alias = format!("fixture-room-{room_count}");
        let request =
            LocalDaemonRequest::CreateSession(worktree.session_request().with_alias(&alias));
        let command = KernelCommand::from_local_request(alias, None, None, &request);
        router
            .dispatch(command, request)
            .await
            .expect("fixture Room should be created");

        let inventory = router
            .room_list_snapshot(crate::session::DEFAULT_LOCAL_USER_ID, None)
            .await
            .expect("fixture inventory should project");
        let rows = room_list_rows_changed_event(inventory, None)
            .expect("initial inventory should contain Room rows");
        let plaintext_bytes = serde_json::to_vec(&rows).unwrap().len();
        assert!(
            plaintext_bytes <= budget,
            "the fixture event must fit the kernel's event budget ({plaintext_bytes} > {budget})",
        );
        if plaintext_bytes >= minimum {
            return room_count;
        }
    }
    panic!("fixture should require bounded delivery after creating twelve Rooms");
}

#[tokio::test(flavor = "multi_thread")]
async fn relay_room_list_subscription_sends_baseline_after_reload_and_observes_mutations() {
    crate::test_support::isolated_env_test!();
    let _relay_test_guard = relay_client_test_guard().await;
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
    let server = Arc::new(RelayServer::new(RelayConfig {
        host: addr.ip().to_string(),
        port: addr.port(),
        shared_token: Some("secret".to_string()),
    }));
    let registry = server.registry();
    let (server_shutdown_tx, server_shutdown_rx) = oneshot::channel::<()>();
    let server_task = {
        let server = Arc::clone(&server);
        tokio::spawn(async move {
            server
                .run_listener_until(listener, async {
                    let _ = server_shutdown_rx.await;
                })
                .await
                .expect("relay server should run");
        })
    };

    let mut config = DaemonConfig::for_tests();
    config.relay_url = Some(format!("ws://{}:{}", addr.ip(), addr.port()));
    config.relay_token = Some("secret".to_string());
    config.relay_heartbeat_ms = 50;
    let worktree = crate::test_support::TestWorktree::new("workspace-relay-inventory");
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config.clone()).expect("daemon should bootstrap"),
    ));
    let router = Arc::new(CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(&app),
        INTERACTIVE_COMMAND_QUEUE_LIMIT,
    ));
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let connector_task = tokio::spawn(run_daemon_relay_connector_with_router(
        Arc::clone(&router),
        Arc::clone(&state),
        shutdown_rx,
    ));
    wait_for_daemon_registration(registry, &config.daemon_id).await;
    let fixture_room_count = populate_framed_room_list_fixture(&router, &worktree).await;

    let url = format!("ws://{}:{}", addr.ip(), addr.port());
    let mut original = RoomListRelayClient::subscribe(&url, &config, "room-list").await;
    let (first_inventory, first_wire_bytes) = original.inventory().await;
    assert_eq!(
        first_inventory["sessions"].as_array().unwrap().len(),
        fixture_room_count,
    );

    let mut reloaded = RoomListRelayClient::subscribe(&url, &config, "room-list-reload").await;
    let (reloaded_inventory, reloaded_wire_bytes) = reloaded.inventory().await;
    assert!(
        first_wire_bytes.min(reloaded_wire_bytes) > chariox_relay::frame_transport::CHUNK_BYTES,
        "both encrypted baselines must require bounded delivery ({first_wire_bytes} and {reloaded_wire_bytes} bytes)",
    );
    assert_eq!(
        reloaded_inventory["inventory_version"], first_inventory["inventory_version"],
        "each null-cursor subscriber should receive the same unchanged inventory baseline",
    );
    assert_eq!(reloaded_inventory["sessions"], first_inventory["sessions"]);

    let request = LocalDaemonRequest::CreateSession(
        worktree
            .session_request()
            .with_alias("relay-visible-session")
            .with_agent_defaults(crate::session::SessionAgentDefaults {
                provider: "dev-stub".into(),
                ..Default::default()
            }),
    );
    let command =
        KernelCommand::from_local_request("create-relay-visible-session", None, None, &request);
    let response = router
        .dispatch(command, request)
        .await
        .expect("session creation should succeed");
    assert!(matches!(
        response,
        LocalDaemonResponse::SessionCreated { .. }
    ));

    for client in [&mut original, &mut reloaded] {
        let (inventory, _) = client.inventory().await;
        assert!(
            inventory["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["alias"] == "relay-visible-session"),
            "every subscriber should observe the mutation"
        );
    }

    let _ = shutdown_tx.send(true);
    connector_task.await.expect("connector task should join");
    let _ = server_shutdown_tx.send(());
    server_task.await.expect("server task should join");
}

#[tokio::test(flavor = "multi_thread")]
async fn proxied_session_subscriptions_share_one_attachment_without_replacement() {
    let _relay_test_guard = relay_client_test_guard().await;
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

    let server = Arc::new(RelayServer::new(RelayConfig {
        host: addr.ip().to_string(),
        port: addr.port(),
        shared_token: Some("secret".to_string()),
    }));
    let registry = server.registry();
    let (server_shutdown_tx, server_shutdown_rx) = oneshot::channel::<()>();
    let server_task = {
        let server = Arc::clone(&server);
        tokio::spawn(async move {
            server
                .run_listener_until(listener, async {
                    let _ = server_shutdown_rx.await;
                })
                .await
                .expect("relay server should run");
        })
    };

    let mut config = DaemonConfig::for_tests();
    config.relay_url = Some(format!("ws://{}:{}", addr.ip(), addr.port()));
    config.relay_token = Some("secret".to_string());
    config.relay_heartbeat_ms = 50;
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config.clone()).expect("daemon should bootstrap"),
    ));
    let created_session_id = {
        let mut app = app.lock().await;
        create_test_session(&mut app, "workspace-relay-test", "worktree-relay-test")
    };
    let attachment_id = {
        let mut app = app.lock().await;
        attach_test_client(
            &mut app,
            &created_session_id,
            "relay-client",
            ClientCapabilityLevel::MessageTransport,
        )
    };
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let connector_task = tokio::spawn(run_daemon_relay_connector(
        Arc::clone(&app),
        Arc::clone(&state),
        shutdown_rx,
    ));

    wait_for_daemon_registration(registry.clone(), &config.daemon_id).await;

    let url = format!("ws://{}:{}", addr.ip(), addr.port());
    let (mut client_socket, _) = connect_async(&url)
        .await
        .expect("client should connect to relay");
    send_client_envelope(
        &mut client_socket,
        &RelayEnvelope::ClientConnect {
            auth_token: "secret".to_string(),
            target: ClientTarget {
                daemon_id: Some(config.daemon_id.clone()),
                daemon_alias: None,
            },
        },
    )
    .await;
    let _daemon_public_key = expect_client_connected(&mut client_socket).await;

    let subscription_private_key = relay_crypto::generate_private_key_base64();
    let subscription_public_key =
        relay_crypto::public_key_from_private_key_base64(&subscription_private_key)
            .expect("subscription public key should derive");
    approve_test_terminal(&config, &subscription_public_key);
    send_client_envelope(
        &mut client_socket,
        &RelayEnvelope::ClientSubscribe {
            request_id: "sub-1".to_string(),
            subscription_id: "subscription-1".to_string(),
            target: ClientTarget {
                daemon_id: Some(config.daemon_id.clone()),
                daemon_alias: None,
            },
            session_id: created_session_id.clone(),
            attachment_id: attachment_id.clone(),
            client_public_key: subscription_public_key.clone(),
            subscription_scope: None,
            resume_from_event_id: None,
            heartbeat_interval_ms: None,
        },
    )
    .await;
    let subscribe_response =
        expect_json_client_response(&mut client_socket, "sub-1", &subscription_private_key).await;
    assert_eq!(subscribe_response["ok"], serde_json::json!(true));

    // Protocol 403: a terminal's subscription starts with its passkey prompts.
    let prompts = expect_client_event(&mut client_socket, &subscription_private_key).await;
    assert_empty_passkey_event(&prompts);
    let catalog = expect_client_event(&mut client_socket, &subscription_private_key).await;
    assert_client_catalog_event(&catalog);
    let event = expect_client_event(&mut client_socket, &subscription_private_key).await;
    assert_eq!(event["event"], serde_json::json!("session_snapshot"));
    assert_eq!(
        event["session"]["id"],
        serde_json::json!(created_session_id)
    );
    let _initial_first_heartbeat =
        expect_named_client_event(&mut client_socket, &subscription_private_key, "heartbeat").await;

    let (mut second_client_socket, _) = connect_async(&url)
        .await
        .expect("second client should connect to relay");
    send_client_envelope(
        &mut second_client_socket,
        &RelayEnvelope::ClientConnect {
            auth_token: "secret".to_string(),
            target: ClientTarget {
                daemon_id: Some(config.daemon_id.clone()),
                daemon_alias: None,
            },
        },
    )
    .await;
    let _second_daemon_public_key = expect_client_connected(&mut second_client_socket).await;
    let second_subscription_private_key = relay_crypto::generate_private_key_base64();
    let second_subscription_public_key =
        relay_crypto::public_key_from_private_key_base64(&second_subscription_private_key)
            .expect("second subscription public key should derive");
    approve_test_terminal(&config, &second_subscription_public_key);
    send_client_envelope(
        &mut second_client_socket,
        &RelayEnvelope::ClientSubscribe {
            request_id: "sub-2".to_string(),
            subscription_id: "subscription-2".to_string(),
            target: ClientTarget {
                daemon_id: Some(config.daemon_id.clone()),
                daemon_alias: None,
            },
            session_id: created_session_id.clone(),
            attachment_id: attachment_id.clone(),
            client_public_key: second_subscription_public_key,
            subscription_scope: None,
            resume_from_event_id: None,
            heartbeat_interval_ms: None,
        },
    )
    .await;
    let second_subscribe_response = expect_json_client_response(
        &mut second_client_socket,
        "sub-2",
        &second_subscription_private_key,
    )
    .await;
    assert_eq!(second_subscribe_response["ok"], serde_json::json!(true));
    let second_prompts =
        expect_client_event(&mut second_client_socket, &second_subscription_private_key).await;
    assert_empty_passkey_event(&second_prompts);
    let catalog =
        expect_client_event(&mut second_client_socket, &second_subscription_private_key).await;
    assert_client_catalog_event(&catalog);
    let second_event =
        expect_client_event(&mut second_client_socket, &second_subscription_private_key).await;
    assert_eq!(second_event["event"], serde_json::json!("session_snapshot"));

    let first_heartbeat = tokio::time::timeout(
        Duration::from_secs(7),
        expect_named_client_event(&mut client_socket, &subscription_private_key, "heartbeat"),
    )
    .await
    .expect("first subscription should remain live after second subscription");
    assert_eq!(
        first_heartbeat.1["session_id"],
        serde_json::json!(created_session_id)
    );
    let second_heartbeat = tokio::time::timeout(
        Duration::from_secs(7),
        expect_named_client_event(
            &mut second_client_socket,
            &second_subscription_private_key,
            "heartbeat",
        ),
    )
    .await
    .expect("second subscription should remain live");
    assert_eq!(
        second_heartbeat.1["session_id"],
        serde_json::json!(created_session_id)
    );

    let _ = shutdown_tx.send(true);
    connector_task.await.expect("connector task should join");
    let _ = server_shutdown_tx.send(());
    server_task.await.expect("server task should join");
}
#[tokio::test(flavor = "multi_thread")]
async fn relay_subscription_replays_recent_events_after_resume_cursor() {
    let _relay_test_guard = relay_client_test_guard().await;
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

    let server = Arc::new(RelayServer::new(RelayConfig {
        host: addr.ip().to_string(),
        port: addr.port(),
        shared_token: Some("secret".to_string()),
    }));
    let registry = server.registry();
    let (server_shutdown_tx, server_shutdown_rx) = oneshot::channel::<()>();
    let server_task = {
        let server = Arc::clone(&server);
        tokio::spawn(async move {
            server
                .run_listener_until(listener, async {
                    let _ = server_shutdown_rx.await;
                })
                .await
                .expect("relay server should run");
        })
    };

    let mut config = DaemonConfig::for_tests();
    config.relay_url = Some(format!("ws://{}:{}", addr.ip(), addr.port()));
    config.relay_token = Some("secret".to_string());
    config.relay_heartbeat_ms = 50;
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config.clone()).expect("daemon should bootstrap"),
    ));
    let created_session_id = {
        let mut app = app.lock().await;
        create_test_session(&mut app, "workspace-relay-test", "worktree-relay-test")
    };
    let attachment_id = {
        let mut app = app.lock().await;
        attach_test_client(
            &mut app,
            &created_session_id,
            "relay-client",
            ClientCapabilityLevel::MessageTransport,
        )
    };
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let connector_task = tokio::spawn(run_daemon_relay_connector(
        Arc::clone(&app),
        Arc::clone(&state),
        shutdown_rx,
    ));

    wait_for_daemon_registration(registry.clone(), &config.daemon_id).await;

    let url = format!("ws://{}:{}", addr.ip(), addr.port());
    let (mut client_socket, _) = connect_async(&url)
        .await
        .expect("client should connect to relay");
    send_client_envelope(
        &mut client_socket,
        &RelayEnvelope::ClientConnect {
            auth_token: "secret".to_string(),
            target: ClientTarget {
                daemon_id: Some(config.daemon_id.clone()),
                daemon_alias: None,
            },
        },
    )
    .await;
    let _daemon_public_key = expect_client_connected(&mut client_socket).await;

    let subscription_private_key = relay_crypto::generate_private_key_base64();
    let subscription_public_key =
        relay_crypto::public_key_from_private_key_base64(&subscription_private_key)
            .expect("subscription public key should derive");
    approve_test_terminal(&config, &subscription_public_key);
    send_client_envelope(
        &mut client_socket,
        &RelayEnvelope::ClientSubscribe {
            request_id: "sub-1".to_string(),
            subscription_id: "subscription-1".to_string(),
            target: ClientTarget {
                daemon_id: Some(config.daemon_id.clone()),
                daemon_alias: None,
            },
            session_id: created_session_id.clone(),
            attachment_id: attachment_id.clone(),
            client_public_key: subscription_public_key.clone(),
            subscription_scope: None,
            resume_from_event_id: None,
            heartbeat_interval_ms: None,
        },
    )
    .await;
    let _ =
        expect_json_client_response(&mut client_socket, "sub-1", &subscription_private_key).await;
    // Protocol 403: the passkey prompts come first and are never replayed.
    let prompts = expect_client_event_envelope(&mut client_socket, &subscription_private_key).await;
    assert_empty_passkey_event(&prompts.1);
    let catalog = expect_client_event_envelope(&mut client_socket, &subscription_private_key).await;
    assert_client_catalog_event(&catalog.1);
    let first_event =
        expect_client_event_envelope(&mut client_socket, &subscription_private_key).await;
    assert_eq!(
        first_event.1["event"],
        serde_json::json!("session_snapshot")
    );

    send_client_envelope(
        &mut client_socket,
        &RelayEnvelope::ClientUnsubscribe {
            request_id: "unsub-1".to_string(),
            subscription_id: "subscription-1".to_string(),
            client_public_key: subscription_public_key.clone(),
        },
    )
    .await;
    let _ =
        expect_json_client_response(&mut client_socket, "unsub-1", &subscription_private_key).await;

    send_client_envelope(
        &mut client_socket,
        &RelayEnvelope::ClientSubscribe {
            request_id: "sub-2".to_string(),
            subscription_id: "subscription-1".to_string(),
            target: ClientTarget {
                daemon_id: Some(config.daemon_id.clone()),
                daemon_alias: None,
            },
            session_id: created_session_id.clone(),
            attachment_id: attachment_id.clone(),
            client_public_key: subscription_public_key,
            subscription_scope: None,
            resume_from_event_id: Some(first_event.0),
            heartbeat_interval_ms: None,
        },
    )
    .await;
    let resume_response =
        expect_json_client_response(&mut client_socket, "sub-2", &subscription_private_key).await;
    assert_eq!(
        resume_response["resumed_from_event_id"],
        serde_json::json!(first_event.0)
    );
    let resumed_event = expect_named_client_event(
        &mut client_socket,
        &subscription_private_key,
        "transport_resumed",
    )
    .await;
    assert_eq!(
        resumed_event.1["resumed_from_event_id"],
        serde_json::json!(first_event.0)
    );

    let _ = shutdown_tx.send(true);
    connector_task.await.expect("connector task should join");
    let _ = server_shutdown_tx.send(());
    server_task.await.expect("server task should join");
}
#[tokio::test(flavor = "multi_thread")]
async fn relay_subscription_emits_replay_gap_and_snapshot_for_stale_cursor() {
    let _relay_test_guard = relay_client_test_guard().await;
    let config = DaemonConfig::for_tests();
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config.clone()).expect("daemon should bootstrap"),
    ));
    let created_session_id = {
        let mut app = app.lock().await;
        create_test_session(&mut app, "workspace-relay-test", "worktree-relay-test")
    };
    let attachment_id = {
        let mut app = app.lock().await;
        attach_test_client(
            &mut app,
            &created_session_id,
            "relay-client",
            ClientCapabilityLevel::MessageTransport,
        )
    };
    let provider_runtime_lanes = {
        let app = app.lock().await;
        app.provider_run_operation_lanes()
    };
    let router = Arc::new(CommandRouter::with_interactive_capacity_and_provider_lanes(
        Arc::clone(&app),
        INTERACTIVE_COMMAND_QUEUE_LIMIT,
        provider_runtime_lanes,
    ));
    let event_runtime = Arc::new(RelayEventRuntime::for_tests(1));
    let event_stream_id = subscription_event_stream_id(&created_session_id, &attachment_id);
    let first = event_runtime
        .event_log
        .append(
            event_stream_id.clone(),
            KernelEvent::Heartbeat {
                session_id: created_session_id.clone(),
            },
        )
        .await
        .expect("first event should append");
    let second = event_runtime
        .event_log
        .append(
            event_stream_id,
            KernelEvent::Heartbeat {
                session_id: created_session_id.clone(),
            },
        )
        .await
        .expect("second event should append");

    let (outgoing_tx, _priority_rx, mut event_rx) =
        RelayOutgoingSender::channel(RELAY_OUTGOING_QUEUE_LIMIT);
    let subscription_private_key = relay_crypto::generate_private_key_base64();
    let subscription_public_key =
        relay_crypto::public_key_from_private_key_base64(&subscription_private_key)
            .expect("subscription public key should derive");
    approve_test_terminal(&config, &subscription_public_key);

    replay_recent_relay_events(
        &event_runtime,
        &router,
        &outgoing_tx,
        "subscription-1",
        &subscription_public_key,
        &created_session_id,
        &attachment_id,
        Some(first.event_id),
        true,
    )
    .await
    .expect("stale replay should emit recovery events");

    let gap = decrypt_relay_event_from_channel(&mut event_rx, &subscription_private_key).await;
    assert_eq!(gap.0, second.event_id + 1);
    assert_eq!(gap.1["event"], serde_json::json!("replay_gap"));
    assert_eq!(
        gap.1["requested_from_event_id"],
        serde_json::json!(first.event_id)
    );
    assert_eq!(
        gap.1["first_retained_event_id"],
        serde_json::json!(second.event_id)
    );
    assert_eq!(gap.1["latest_event_id"], serde_json::json!(second.event_id));

    let snapshot = decrypt_relay_event_from_channel(&mut event_rx, &subscription_private_key).await;
    assert_eq!(snapshot.0, second.event_id + 2);
    assert_eq!(snapshot.1["event"], serde_json::json!("session_snapshot"));
    assert_eq!(
        snapshot.1["session"]["id"],
        serde_json::json!(created_session_id)
    );

    let resumed = decrypt_relay_event_from_channel(&mut event_rx, &subscription_private_key).await;
    assert_eq!(resumed.0, second.event_id + 3);
    assert_eq!(resumed.1["event"], serde_json::json!("transport_resumed"));
    assert_eq!(
        resumed.1["resumed_from_event_id"],
        serde_json::json!(first.event_id)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn relay_replay_after_runtime_recreation_filters_historical_resume_and_resets_snapshot() {
    const HISTORICAL_ACTIVITY_REVISION: u64 = 13_088;

    let config = DaemonConfig::for_tests();
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config.clone()).expect("daemon should bootstrap"),
    ));
    let session_id = {
        let mut app = app.lock().await;
        create_test_session(&mut app, "workspace-relay-replay", "worktree-relay-replay")
    };
    let attachment_id = {
        let mut app = app.lock().await;
        attach_test_client(
            &mut app,
            &session_id,
            "relay-replay-client",
            ClientCapabilityLevel::MessageTransport,
        )
    };
    let provider_runtime_lanes = {
        let app = app.lock().await;
        app.provider_run_operation_lanes()
    };
    let router = Arc::new(CommandRouter::with_interactive_capacity_and_provider_lanes(
        Arc::clone(&app),
        INTERACTIVE_COMMAND_QUEUE_LIMIT,
        provider_runtime_lanes,
    ));
    let current_activity_revision = router.session_projection_change_sequence();
    assert!(
        current_activity_revision < HISTORICAL_ACTIVITY_REVISION,
        "fixture must model a projection revision reset"
    );

    let root = RelayEventStoreTestRoot::new("relay-runtime-recreation");
    let counter_path = root.join("event-counter.json");
    let stream_id = subscription_event_stream_id(&session_id, &attachment_id);
    let historical_projection = router
        .session_snapshot_projection_for_attachment(
            &session_id,
            &attachment_id,
            HISTORICAL_ACTIVITY_REVISION,
        )
        .expect("historical projection should build");
    let first_runtime = RelayEventRuntime::new(&counter_path)
        .expect("first persistent relay event runtime should initialize");
    let cursor = first_runtime
        .event_log
        .append(
            stream_id.clone(),
            KernelEvent::Heartbeat {
                session_id: session_id.clone(),
            },
        )
        .await
        .expect("cursor event should persist");
    let historical_snapshot = first_runtime
        .event_log
        .append(
            stream_id.clone(),
            KernelEvent::SessionSnapshot {
                room_workflows: historical_projection.room_workflows,
                session: Box::new(historical_projection.session),
                provider_run: Box::new(
                    historical_projection
                        .provider_run
                        .map(crate::provider::PublicProviderRun::from),
                ),
                agent_activity: Box::new(historical_projection.agent_activity),
                agent_activity_revision: HISTORICAL_ACTIVITY_REVISION,
            },
        )
        .await
        .expect("historical snapshot should persist");
    first_runtime
        .event_log
        .append(
            stream_id.clone(),
            KernelEvent::TransportResumed {
                session_id: session_id.clone(),
                resumed_from_event_id: Some(cursor.event_id),
            },
        )
        .await
        .expect("historical resume marker should persist");
    let historical_heartbeat = first_runtime
        .event_log
        .append(
            stream_id,
            KernelEvent::Heartbeat {
                session_id: session_id.clone(),
            },
        )
        .await
        .expect("historical heartbeat should persist");
    drop(first_runtime);

    // Recreating the persistent relay event runtime models the transport portion of a
    // kernel restart. A separate process-restart drill remains outside this unit test.
    let restarted_runtime = Arc::new(
        RelayEventRuntime::new(&counter_path)
            .expect("persistent relay event runtime should reload"),
    );
    let (outgoing_tx, _priority_rx, mut event_rx) =
        RelayOutgoingSender::channel(RELAY_OUTGOING_QUEUE_LIMIT);
    let subscription_private_key = relay_crypto::generate_private_key_base64();
    let subscription_public_key =
        relay_crypto::public_key_from_private_key_base64(&subscription_private_key)
            .expect("subscription public key should derive");
    approve_test_terminal(&config, &subscription_public_key);

    replay_recent_relay_events(
        &restarted_runtime,
        &router,
        &outgoing_tx,
        "subscription-recreated-runtime",
        &subscription_public_key,
        &session_id,
        &attachment_id,
        Some(cursor.event_id),
        true,
    )
    .await
    .expect("persisted events should replay after runtime recreation");

    let replayed_snapshot =
        decrypt_relay_event_from_channel(&mut event_rx, &subscription_private_key).await;
    assert_eq!(replayed_snapshot.0, historical_snapshot.event_id);
    assert_eq!(
        replayed_snapshot.1["event"],
        serde_json::json!("session_snapshot")
    );
    assert_eq!(
        replayed_snapshot.1["agent_activity_revision"],
        serde_json::json!(HISTORICAL_ACTIVITY_REVISION)
    );

    let replayed_heartbeat =
        decrypt_relay_event_from_channel(&mut event_rx, &subscription_private_key).await;
    assert_eq!(replayed_heartbeat.0, historical_heartbeat.event_id);
    assert_eq!(
        replayed_heartbeat.1["event"],
        serde_json::json!("heartbeat")
    );

    let replay_boundary =
        decrypt_relay_event_from_channel(&mut event_rx, &subscription_private_key).await;
    assert_eq!(
        replay_boundary.1["event"],
        serde_json::json!("transport_resumed")
    );
    assert!(replay_boundary.0 > historical_heartbeat.event_id);
    assert_eq!(
        replay_boundary.1["resumed_from_event_id"],
        serde_json::json!(cursor.event_id)
    );

    let subscription_task = tokio::spawn(run_relay_subscription_loop(
        Arc::clone(&router),
        outgoing_tx,
        "subscription-recreated-runtime".to_string(),
        subscription_public_key,
        session_id,
        attachment_id,
        None,
        Arc::clone(&restarted_runtime),
        true,
        crate::transport::relay_client::subscriptions::RelaySubscriber {
            caller: crate::runtime::command::KernelCaller::for_relay_request(None),
            same_computer: false,
            user_id: crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
            connection_class: crate::local::KernelConnectionClass::Terminal,
            heartbeat_interval: std::time::Duration::from_secs(5),
        },
    ));
    // Protocol 403: a terminal's subscription starts with its passkey prompts.
    let prompts = tokio::time::timeout(
        Duration::from_secs(5),
        decrypt_relay_event_from_channel(&mut event_rx, &subscription_private_key),
    )
    .await
    .expect("the current passkey prompts should arrive first");
    assert_empty_passkey_event(&prompts.1);
    let catalog = tokio::time::timeout(
        Duration::from_secs(5),
        decrypt_relay_event_from_channel(&mut event_rx, &subscription_private_key),
    )
    .await
    .expect("current client catalog revision should precede the snapshot");
    assert_client_catalog_event(&catalog.1);
    let current_snapshot = tokio::time::timeout(
        Duration::from_secs(5),
        decrypt_relay_event_from_channel(&mut event_rx, &subscription_private_key),
    )
    .await
    .expect("current post-restart snapshot should arrive");
    assert_eq!(
        current_snapshot.1["event"],
        serde_json::json!("session_snapshot")
    );
    assert_eq!(
        current_snapshot.1["agent_activity_revision"],
        serde_json::json!(current_activity_revision)
    );

    let current_heartbeat = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let event =
                decrypt_relay_event_from_channel(&mut event_rx, &subscription_private_key).await;
            if event.1["event"] == "heartbeat" {
                break event;
            }
            // Fresh resource samples, the current job list and the current Skills
            // catalog may follow the reset snapshot; historical snapshots and other
            // replay events must not return.
            assert!(
                matches!(
                    event.1["event"].as_str(),
                    Some("session_processes_changed" | "session_jobs_changed" | "skills_changed")
                ),
                "unexpected event after the reset snapshot: {}",
                event.1["event"]
            );
            assert_eq!(event.1["session_id"], current_snapshot.1["session"]["id"]);
        }
    })
    .await
    .expect("current post-restart heartbeat should follow the snapshot");
    assert_eq!(current_heartbeat.1["event"], serde_json::json!("heartbeat"));
    subscription_task.abort();
    let _ = subscription_task.await;
}

// MP-08/MP-10/MP-11: encrypted relay must carry both halves of the same poll.
#[tokio::test]
async fn task_delta_encrypted_relay_subscription_preserves_prompt_completion_and_provider_change() {
    let worktree = crate::test_support::TestWorktree::new("task-delta-relay");
    let _relay_test_guard = relay_client_test_guard().await;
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

    let server = Arc::new(RelayServer::new(RelayConfig {
        host: addr.ip().to_string(),
        port: addr.port(),
        shared_token: Some("secret".to_string()),
    }));
    let registry = server.registry();
    let (server_shutdown_tx, server_shutdown_rx) = oneshot::channel::<()>();
    let server_task = {
        let server = Arc::clone(&server);
        tokio::spawn(async move {
            server
                .run_listener_until(listener, async {
                    let _ = server_shutdown_rx.await;
                })
                .await
                .expect("relay server should run");
        })
    };

    let mut config = DaemonConfig::for_tests();
    config.relay_url = Some(format!("ws://{}:{}", addr.ip(), addr.port()));
    config.relay_token = Some("secret".to_string());
    config.relay_heartbeat_ms = 50;
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config.clone()).expect("daemon should bootstrap"),
    ));
    let created_session_id = {
        let mut app = app.lock().await;
        create_test_session(
            &mut app,
            worktree.path().to_str().unwrap(),
            worktree.path().to_str().unwrap(),
        )
    };
    let attachment_id = {
        let mut app = app.lock().await;
        attach_test_client(
            &mut app,
            &created_session_id,
            "relay-client",
            ClientCapabilityLevel::MessageTransport,
        )
    };
    let prompt = {
        let mut app = app.lock().await;
        crate::test_support::task_delta::TaskDeltaPrompt::start(
            &mut app,
            &created_session_id,
            &attachment_id,
        )
    };
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let connector_task = tokio::spawn(run_daemon_relay_connector(
        Arc::clone(&app),
        Arc::clone(&state),
        shutdown_rx,
    ));

    wait_for_daemon_registration(registry.clone(), &config.daemon_id).await;

    let url = format!("ws://{}:{}", addr.ip(), addr.port());
    let (mut client_socket, _) = connect_async(&url)
        .await
        .expect("client should connect to relay");
    send_client_envelope(
        &mut client_socket,
        &RelayEnvelope::ClientConnect {
            auth_token: "secret".to_string(),
            target: ClientTarget {
                daemon_id: Some(config.daemon_id.clone()),
                daemon_alias: None,
            },
        },
    )
    .await;
    let _daemon_public_key = expect_client_connected(&mut client_socket).await;

    let subscription_private_key = relay_crypto::generate_private_key_base64();
    let subscription_public_key =
        relay_crypto::public_key_from_private_key_base64(&subscription_private_key)
            .expect("subscription public key should derive");
    approve_test_terminal(&config, &subscription_public_key);
    send_client_envelope(
        &mut client_socket,
        &RelayEnvelope::ClientSubscribe {
            request_id: "sub-1".to_string(),
            subscription_id: "subscription-1".to_string(),
            target: ClientTarget {
                daemon_id: Some(config.daemon_id.clone()),
                daemon_alias: None,
            },
            session_id: created_session_id.clone(),
            attachment_id: attachment_id.clone(),
            client_public_key: subscription_public_key.clone(),
            subscription_scope: None,
            resume_from_event_id: None,
            heartbeat_interval_ms: None,
        },
    )
    .await;
    let _ =
        expect_json_client_response(&mut client_socket, "sub-1", &subscription_private_key).await;
    // Protocol 403: the passkey prompts come first and are never replayed.
    let prompts = expect_client_event_envelope(&mut client_socket, &subscription_private_key).await;
    let mut prompts_event = prompts.1.clone();
    assert!(prompts_event
        .as_object_mut()
        .unwrap()
        .remove("kernel_now_ms")
        .is_some_and(|now| now.is_u64()));
    assert_eq!(
        prompts_event,
        serde_json::json!({"event": "passkey_prompts_changed", "prompts": [], "closed": []})
    );
    let first_event = expect_named_client_event(
        &mut client_socket,
        &subscription_private_key,
        "session_snapshot",
    )
    .await;
    assert_eq!(
        first_event.1["event"],
        serde_json::json!("session_snapshot")
    );

    assert_eq!(
        first_event.1["room_workflows"]["workflow_count"],
        serde_json::json!(0)
    );
    prompt.finish(&mut *app.lock().await, &created_session_id);
    let result = tokio::time::timeout(Duration::from_secs(10), async {
        let task_event = expect_named_client_event(
            &mut client_socket,
            &subscription_private_key,
            "agent_work_updated",
        )
        .await;
        assert_eq!(task_event.1["work"]["state"], "completed");
        let snapshot = expect_named_client_event(
            &mut client_socket,
            &subscription_private_key,
            "session_snapshot",
        )
        .await;
        assert!(
            snapshot.1["session"]["prompt_runtime"]["prompt_states"][&prompt.agent]
                ["active_prompt"]
                .is_null()
        );
        assert_eq!(snapshot.1["agent_activity"][&prompt.agent]["busy"], false);
        assert_eq!(snapshot.1["provider_run"]["model"], "updated-model");
    })
    .await;
    let _ = shutdown_tx.send(true);
    connector_task.await.expect("connector task should join");
    let _ = server_shutdown_tx.send(());
    server_task.await.expect("server task should join");
    result.expect("task delta must not swallow prompt completion or provider changes");
}

fn assert_empty_passkey_event(event: &serde_json::Value) {
    assert!(event["kernel_now_ms"].as_u64().is_some_and(|now| now > 0));
    assert_eq!(
        event,
        &serde_json::json!({
            "event": "passkey_prompts_changed", "prompts": [], "closed": [],
            "kernel_now_ms": event["kernel_now_ms"],
        })
    );
}

fn assert_client_catalog_event(event: &serde_json::Value) {
    assert!(event["revision"].as_u64().is_some());
    assert_eq!(
        event,
        &serde_json::json!({
            "event": "client_catalog_changed", "revision": event["revision"],
        })
    );
}

// MP-08 / MP-10 / MP-11: a relayed subscription that asks for a heartbeat interval gets it.
#[tokio::test]
async fn relay_subscription_heartbeats_follow_the_requested_interval() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let session_id = create_test_session(&mut app, "workspace", "worktree");
    let attachment_id = attach_test_client(
        &mut app,
        &session_id,
        "heartbeat-subscriber",
        ClientCapabilityLevel::MessageTransport,
    );
    let app = Arc::new(Mutex::new(app));
    let router = Arc::new(CommandRouter::with_interactive_capacity(app.clone(), 4));
    let (outgoing_tx, _priority_rx, mut event_rx) = RelayOutgoingSender::channel(64);
    let private_key = relay_crypto::generate_private_key_base64();
    let public_key = relay_crypto::public_key_from_private_key_base64(&private_key).unwrap();
    let task = tokio::spawn(run_relay_subscription_loop(
        router.clone(),
        outgoing_tx,
        "heartbeat-subscription".into(),
        public_key,
        session_id,
        attachment_id,
        None,
        Arc::new(RelayEventRuntime::for_tests(64)),
        false,
        crate::transport::relay_client::subscriptions::RelaySubscriber {
            user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            connection_class: crate::local::KernelConnectionClass::Terminal,
            caller: crate::runtime::command::KernelCaller::for_relay_request(None),
            same_computer: false,
            heartbeat_interval: Duration::from_millis(500),
        },
    ));
    let mut arrivals = Vec::new();
    let waited = tokio::time::timeout(Duration::from_secs(8), async {
        while arrivals.len() < 5 {
            let (_, event) = decrypt_relay_event_from_channel(&mut event_rx, &private_key).await;
            if event["event"] == "heartbeat" {
                arrivals.push(std::time::Instant::now());
            }
        }
    })
    .await;
    task.abort();
    let _ = task.await;
    router.runtime_state().shutdown_cleanup().await.unwrap();
    waited.expect("five heartbeats within 8 s");
    for pair in arrivals.windows(2) {
        let gap = pair[1] - pair[0];
        assert!(
            gap >= Duration::from_millis(450) && gap <= Duration::from_millis(800),
            "heartbeat gap {gap:?}"
        );
    }
}

// MP-08 / MP-10 / MP-11: exercise the encrypted relay loop, including the real history reader.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn relay_slow_turn_history_reads_keep_subscription_heartbeats_running() {
    let mut config = DaemonConfig::for_tests();
    config.operational_history_read_delay_ms = 1_600;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let session_id = create_test_session(&mut app, "workspace", "worktree");
    let attachment_id = attach_test_client(
        &mut app,
        &session_id,
        "slow-history",
        ClientCapabilityLevel::MessageTransport,
    );
    let agent_id = crate::app::KernelSessionReadService::new(&app)
        .session_snapshot(&session_id)
        .unwrap()
        .agents()[0]
        .id()
        .to_string();
    let history = app.operational_history_store();
    let app = Arc::new(Mutex::new(app));
    let router = Arc::new(CommandRouter::with_interactive_capacity(app.clone(), 4));
    let (outgoing_tx, _priority_rx, mut event_rx) = RelayOutgoingSender::channel(64);
    let private_key = relay_crypto::generate_private_key_base64();
    let public_key = relay_crypto::public_key_from_private_key_base64(&private_key).unwrap();
    let task = tokio::spawn(run_relay_subscription_loop(
        router.clone(),
        outgoing_tx,
        "slow-history-subscription".into(),
        public_key,
        session_id.clone(),
        attachment_id.clone(),
        None,
        Arc::new(RelayEventRuntime::for_tests(64)),
        false,
        crate::transport::relay_client::subscriptions::RelaySubscriber {
            user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            connection_class: crate::local::KernelConnectionClass::Terminal,
            caller: crate::runtime::command::KernelCaller::for_relay_request(None),
            same_computer: false,
            heartbeat_interval: Duration::from_millis(500),
        },
    ));
    let result = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let (_, event) = decrypt_relay_event_from_channel(&mut event_rx, &private_key).await;
            if event["event"] == "session_snapshot" {
                break;
            }
        }
        history
            .append_many(&[crate::history::HistoryEvent::transcript(
                history.reserve_sequence(),
                &crate::history::SessionHistoryEntry::user_prompt(
                    &session_id,
                    &attachment_id,
                    &agent_id,
                    "read this turn",
                ),
                crate::history::HistoryEventTurnContext {
                    session_id: Some(session_id.clone()),
                    agent_id: Some(agent_id.clone()),
                    turn_id: Some("slow-turn".into()),
                    prompt_id: Some("slow-turn".into()),
                    ..Default::default()
                },
            )])
            .unwrap();
        app.lock().await.terminal_mut().fan_out_output(
            &session_id,
            "run-1",
            Some(&agent_id),
            crate::terminal::TerminalOutputKind::ProviderOutput,
            Some("wake".into()),
            vec![attachment_id.clone()],
            b"wake",
        );
        loop {
            let (_, event) = decrypt_relay_event_from_channel(&mut event_rx, &private_key).await;
            if event["event"] == "terminal_output" {
                break;
            }
        }
        let mut last = std::time::Instant::now();
        loop {
            let (_, event) = decrypt_relay_event_from_channel(&mut event_rx, &private_key).await;
            if event["event"] != "heartbeat" && event["event"] != "agent_turn_changed" {
                continue;
            }
            let gap = last.elapsed();
            assert!(
                gap <= Duration::from_millis(850),
                "history read starved relay heartbeats for {gap:?}"
            );
            if event["event"] == "agent_turn_changed" {
                break;
            }
            last = std::time::Instant::now();
        }
    })
    .await;
    task.abort();
    let _ = task.await;
    router.runtime_state().shutdown_cleanup().await.unwrap();
    result.expect("slow history never reached the relay client");
}

#[tokio::test]
async fn metadata_subscriptions_drain_bytes_without_sending_them_and_keep_room_events() {
    let _guard = relay_client_test_guard().await;
    for metadata in [false, true] {
        let config = DaemonConfig::for_tests();
        let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
        let session_id = create_test_session(&mut app, "workspace", "worktree");
        let attachment_id = attach_test_client(
            &mut app,
            &session_id,
            "metadata-view",
            ClientCapabilityLevel::MessageTransport,
        );
        app.terminal_stream_store().fan_out_output(
            &session_id,
            "run-1",
            None,
            crate::terminal::TerminalOutputKind::ProviderOutput,
            None,
            vec![attachment_id.clone()],
            b"one raw terminal record",
        );
        let app = Arc::new(Mutex::new(app));
        let router = Arc::new(CommandRouter::with_interactive_capacity(app.clone(), 4));
        let (tx, _priority, mut rx) = RelayOutgoingSender::channel(64);
        let private_key = relay_crypto::generate_private_key_base64();
        let public_key = relay_crypto::public_key_from_private_key_base64(&private_key).unwrap();
        approve_test_terminal(&config, &public_key);
        let task = tokio::spawn(run_relay_subscription_loop(
            router.clone(),
            tx,
            "metadata-test".into(),
            public_key,
            session_id.clone(),
            attachment_id.clone(),
            metadata.then(|| "session_metadata".into()),
            Arc::new(RelayEventRuntime::for_tests(64)),
            false,
            crate::transport::relay_client::subscriptions::RelaySubscriber {
                user_id: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                connection_class: crate::local::KernelConnectionClass::Terminal,
                caller: crate::runtime::command::KernelCaller::for_relay_request(None),
                same_computer: false,
                heartbeat_interval: Duration::from_millis(500),
            },
        ));
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            let mut heartbeats = 0;
            let mut snapshots = 0;
            let mut output = 0;
            while heartbeats < 2 {
                let (_, event) = decrypt_relay_event_from_channel(&mut rx, &private_key).await;
                match event["event"].as_str() {
                    Some("terminal_output") => output += 1,
                    Some("session_snapshot") => snapshots += 1,
                    Some("heartbeat") => heartbeats += 1,
                    _ => {}
                }
            }
            (snapshots, output)
        })
        .await;
        task.abort();
        let _ = task.await;
        let pending = app
            .lock()
            .await
            .terminal_mut()
            .drain_output_records(&session_id, &attachment_id);
        router.runtime_state().shutdown_cleanup().await.unwrap();
        let (snapshots, output) = result.expect("the Room event stream must stay live");
        assert!(snapshots > 0, "metadata retains the Room state");
        assert_eq!(
            output,
            usize::from(!metadata),
            "only the terminal subscription sends bytes"
        );
        assert!(
            pending.is_empty(),
            "metadata must still drain its attachment queue"
        );
    }
}

#[tokio::test]
async fn shared_snapshot_encoding_still_encrypts_for_each_admitted_subscriber() {
    let _guard = relay_client_test_guard().await;
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
    let session_id = create_test_session(&mut app, "workspace", "worktree");
    let event = KernelEvent::SessionSnapshot {
        room_workflows: crate::runtime::projection::RoomWorkflowInventory {
            session_id: session_id.clone(),
            home_kernel_id: "kernel".into(),
            revision: "1".into(),
            workflow_count: 0,
            archived_count: 0,
            workflows: vec![],
        },
        session: Box::new(app.sessions().get_session(&session_id).unwrap()),
        provider_run: Box::new(None),
        agent_activity: Box::default(),
        agent_activity_revision: 1,
    };
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        4,
    ));
    let runtime = Arc::new(RelayEventRuntime::for_tests(8));
    let (tx, _priority, mut rx) = RelayOutgoingSender::channel(8);
    let mut earlier = None;
    for n in 0..2 {
        let private = relay_crypto::generate_private_key_base64();
        let public = relay_crypto::public_key_from_private_key_base64(&private).unwrap();
        approve_test_terminal(&config, &public);
        super::super::events::emit_relay_event(
            &router,
            &tx,
            &format!("subscriber-{n}"),
            &public,
            &runtime,
            &format!("room:{n}"),
            event.clone(),
        )
        .await
        .unwrap();
        let RelayEnvelope::DaemonEvent {
            encrypted_event,
            event_id,
            ..
        } = rx.recv().await.unwrap()
        else {
            panic!("expected event")
        };
        let decoded =
            relay_crypto::decrypt_payload_for_private_key(&private, &encrypted_event).unwrap();
        assert_eq!(
            serde_json::from_slice::<KernelEvent>(&decoded.plaintext).unwrap(),
            event
        );
        if let Some((last_id, last_ciphertext)) = earlier {
            assert!(event_id > last_id);
            assert!(encrypted_event.ciphertext != last_ciphertext);
        }
        earlier = Some((event_id, encrypted_event.ciphertext));
    }
}

#[tokio::test]
async fn engaging_device_lock_ends_running_device_screen_subscription_but_keeps_remote_client_open()
{
    use crate::local::{DeviceCommand, DevicePin, DeviceRequest, LockCommand};
    use crate::transport::relay_client::subscriptions::{
        handle_relay_subscribe_with_locality, RelaySubscriptionTasks,
    };

    let config = DaemonConfig::for_tests();
    let app = DaemonApp::bootstrap(config.clone()).unwrap();
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        4,
    ));
    let event_runtime = Arc::new(RelayEventRuntime::for_tests(32));
    let tasks: RelaySubscriptionTasks = Arc::new(Mutex::new(std::collections::BTreeMap::new()));

    let phone_priv = relay_crypto::generate_private_key_base64();
    let phone_pub = relay_crypto::public_key_from_private_key_base64(&phone_priv).unwrap();
    approve_test_terminal(&config, &phone_pub);

    let phone_relay_priv = relay_crypto::generate_private_key_base64();
    let phone_relay_pub =
        relay_crypto::public_key_from_private_key_base64(&phone_relay_priv).unwrap();
    approve_test_terminal(&config, &phone_relay_pub);

    let remote_priv = relay_crypto::generate_private_key_base64();
    let remote_pub = relay_crypto::public_key_from_private_key_base64(&remote_priv).unwrap();
    approve_test_terminal(&config, &remote_pub);

    let make_identity = |subject: &str, thumbprint: &str| {
        Some(chariox_relay::protocol::RelayCallerIdentity {
            realm_id: "test".into(),
            subject: subject.into(),
            subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
            expires_at_ms: u64::MAX,
            token_id: None,
            user_id: Some(crate::session::DEFAULT_LOCAL_USER_ID.into()),
            public_key_thumbprint: Some(thumbprint.into()),
        })
    };

    // Register the relay-connected phone browser thumbprint as this device's own screen.
    router
        .runtime_state()
        .device_services()
        .record_device_screen_thumbprint("phone-relay-thumbprint");

    // Configure PIN while unlocked.
    router
        .runtime_state()
        .device_services()
        .handle(DeviceCommand::Lock(LockCommand::SetPin {
            current_pin: None,
            new_pin: DevicePin::new("2580"),
        }))
        .await
        .unwrap();

    let (phone_tx, mut phone_replies, mut phone_events) = RelayOutgoingSender::channel(32);
    handle_relay_subscribe_with_locality(
        &router,
        &phone_tx,
        &tasks,
        &event_runtime,
        "req-phone".into(),
        "sub-phone".into(),
        "__room_list__".into(),
        "__room_list__".into(),
        make_identity("phone-local", "phone-local-thumbprint"),
        phone_pub.clone(),
        Some("room_list".into()),
        None,
        Some(5_000),
        true,
    )
    .await
    .unwrap();
    assert!(matches!(
        phone_replies.recv().await,
        Some(RelayEnvelope::DaemonResponse { error: None, .. })
    ));

    let (phone_relay_tx, mut phone_relay_replies, mut phone_relay_events) =
        RelayOutgoingSender::channel(32);
    handle_relay_subscribe_with_locality(
        &router,
        &phone_relay_tx,
        &tasks,
        &event_runtime,
        "req-phone-relay".into(),
        "sub-phone-relay".into(),
        "__room_list__".into(),
        "__room_list__".into(),
        make_identity("phone-relay", "phone-relay-thumbprint"),
        phone_relay_pub.clone(),
        Some("room_list".into()),
        None,
        Some(5_000),
        false,
    )
    .await
    .unwrap();
    assert!(matches!(
        phone_relay_replies.recv().await,
        Some(RelayEnvelope::DaemonResponse { error: None, .. })
    ));

    let (remote_tx, mut remote_replies, mut remote_events) = RelayOutgoingSender::channel(32);
    handle_relay_subscribe_with_locality(
        &router,
        &remote_tx,
        &tasks,
        &event_runtime,
        "req-remote".into(),
        "sub-remote".into(),
        "__room_list__".into(),
        "__room_list__".into(),
        make_identity("remote-laptop", "remote-laptop-thumbprint"),
        remote_pub.clone(),
        Some("room_list".into()),
        None,
        Some(5_000),
        false,
    )
    .await
    .unwrap();
    assert!(matches!(
        remote_replies.recv().await,
        Some(RelayEnvelope::DaemonResponse { error: None, .. })
    ));

    // Drain initial inventory event on all subscriptions so every loop is actively waiting.
    let _ = tokio::time::timeout(
        Duration::from_secs(3),
        decrypt_relay_event_from_channel(&mut phone_events, &phone_priv),
    )
    .await
    .expect("initial phone local event");
    let _ = tokio::time::timeout(
        Duration::from_secs(3),
        decrypt_relay_event_from_channel(&mut phone_relay_events, &phone_relay_priv),
    )
    .await
    .expect("initial phone relay event");
    let _ = tokio::time::timeout(
        Duration::from_secs(3),
        decrypt_relay_event_from_channel(&mut remote_events, &remote_priv),
    )
    .await
    .expect("initial remote event");

    // Engage device screen lock: both local-direct and relay-connected phone screen subscriptions must end promptly.
    let _ = router
        .runtime_state()
        .device_services()
        .handle(DeviceCommand::Lock(LockCommand::Lock))
        .await
        .unwrap();
    let _ = DeviceRequest {
        command: DeviceCommand::Lock(LockCommand::Status),
    };

    let local_ended = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let (_, ev) = decrypt_relay_event_from_channel(&mut phone_events, &phone_priv).await;
            if ev["event"] == "subscription_ended" {
                return true;
            }
        }
    })
    .await
    .expect("local device screen subscription must emit subscription_ended when locked");
    assert!(local_ended);

    let relay_ended = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let (_, ev) =
                decrypt_relay_event_from_channel(&mut phone_relay_events, &phone_relay_priv).await;
            if ev["event"] == "subscription_ended" {
                return true;
            }
        }
    })
    .await
    .expect("relay device screen subscription must emit subscription_ended when locked");
    assert!(relay_ended);

    // Remote owner subscription must remain alive (NOT ended).
    let remote_ended = tokio::time::timeout(Duration::from_millis(300), async {
        loop {
            let (_, ev) = decrypt_relay_event_from_channel(&mut remote_events, &remote_priv).await;
            if ev["event"] == "subscription_ended" {
                return true;
            }
        }
    })
    .await;
    assert!(
        remote_ended.is_err(),
        "remote owner subscription must stay open when phone screen locks"
    );

    super::super::subscriptions::abort_subscription_tasks(&router, &tasks).await;
}

#[tokio::test]
async fn row_1362_relay_idle_and_non_replayable_events_do_not_grow_relay_events_jsonl() {
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
    let session_id = create_test_session(&mut app, "workspace-r1362", "worktree-r1362");
    let attachment_id = attach_test_client(
        &mut app,
        &session_id,
        "relay-r1362-client",
        ClientCapabilityLevel::MessageTransport,
    );
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        4,
    ));
    let root = RelayEventStoreTestRoot::new("r1362-idle-events");
    let counter_path = root.join("event-counter.json");
    let events_path = root.join("relay-events.jsonl");
    let runtime = Arc::new(
        RelayEventRuntime::new(&counter_path)
            .expect("persistent relay event runtime should initialize"),
    );
    let session_stream = subscription_event_stream_id(&session_id, &attachment_id);
    let private_key = relay_crypto::generate_private_key_base64();
    let public_key = relay_crypto::public_key_from_private_key_base64(&private_key).unwrap();
    approve_test_terminal(&config, &public_key);
    let (tx, _priority, mut rx) = RelayOutgoingSender::channel(128);

    // Emit one replayable session event first so the stream has a durable baseline.
    let notice = |message: String| crate::terminal::RuntimeNoticeRecord {
        session_id: session_id.clone(),
        provider_run_id: None,
        agent_id: None,
        recipient_attachment_ids: vec![attachment_id.clone()],
        pending_recipient_attachment_ids: Vec::new(),
        notice_kind: crate::history::RuntimeNoticeKind::Status,
        message,
    };
    super::super::events::emit_relay_event(
        &router,
        &tx,
        "sub-session",
        &public_key,
        &runtime,
        &session_stream,
        KernelEvent::RuntimeNotices {
            notices: vec![notice("baseline".to_string())],
        },
    )
    .await
    .unwrap();
    let (baseline_id, _) = decrypt_relay_event_from_channel(&mut rx, &private_key).await;
    let baseline_bytes = std::fs::metadata(&events_path).unwrap().len();
    assert!(
        baseline_bytes > 0,
        "replayable session event should persist to relay-events.jsonl"
    );

    // Emit idle heartbeats and non-replayable scope traffic (room_list, kernel_resources, ui_surface).
    let mut last_id = baseline_id;
    let mut last_session_heartbeat_id = baseline_id;
    for _ in 0..10 {
        super::super::events::emit_relay_event(
            &router,
            &tx,
            "sub-session",
            &public_key,
            &runtime,
            &session_stream,
            KernelEvent::Heartbeat {
                session_id: session_id.clone(),
            },
        )
        .await
        .unwrap();
        let (event_id, payload) = decrypt_relay_event_from_channel(&mut rx, &private_key).await;
        assert_eq!(payload["event"], "heartbeat");
        assert!(event_id > last_id);
        last_id = event_id;
        last_session_heartbeat_id = event_id;
    }

    for (stream_id, event) in [
        (
            ROOM_LIST_SUBSCRIPTION_SCOPE,
            KernelEvent::Heartbeat {
                session_id: ROOM_LIST_SENTINEL_ID.to_string(),
            },
        ),
        (
            ROOM_LIST_SUBSCRIPTION_SCOPE,
            KernelEvent::ClientCatalogChanged { revision: 7 },
        ),
        (
            crate::transport::kernel_resource_feed::KERNEL_RESOURCES_SUBSCRIPTION_SCOPE,
            KernelEvent::KernelResourceChanged {
                resource: "device_area".to_string(),
                params: serde_json::json!({"area": "power"}),
                revision: "rev-1".to_string(),
                body: crate::transport::kernel_protocol::KernelResourceChange::Snapshot {
                    data: serde_json::json!({"battery": 88, "charging": true}),
                },
            },
        ),
        (
            crate::transport::kernel_resource_feed::KERNEL_RESOURCES_SUBSCRIPTION_SCOPE,
            KernelEvent::Heartbeat {
                session_id: crate::transport::kernel_resource_feed::KERNEL_RESOURCES_SENTINEL_ID
                    .to_string(),
            },
        ),
        (
            crate::runtime::ui_surface::UI_SURFACE_SUBSCRIPTION_SCOPE,
            KernelEvent::Heartbeat {
                session_id: crate::runtime::ui_surface::UI_SURFACE_SENTINEL_ID.to_string(),
            },
        ),
    ] {
        super::super::events::emit_relay_event(
            &router,
            &tx,
            "sub-ephemeral",
            &public_key,
            &runtime,
            stream_id,
            event,
        )
        .await
        .unwrap();
        let (event_id, _) = decrypt_relay_event_from_channel(&mut rx, &private_key).await;
        assert!(event_id > last_id);
        last_id = event_id;
    }

    assert_eq!(
        std::fs::metadata(&events_path).unwrap().len(),
        baseline_bytes,
        "idle heartbeats and non-replayable scopes must write 0 bytes to relay-events.jsonl"
    );

    // Resuming from a heartbeat cursor must NOT cause a spurious replay gap and must deliver
    // any subsequent replayable session event.
    super::super::events::emit_relay_event(
        &router,
        &tx,
        "sub-session",
        &public_key,
        &runtime,
        &session_stream,
        KernelEvent::RuntimeNotices {
            notices: vec![notice("after-heartbeat".to_string())],
        },
    )
    .await
    .unwrap();
    let (after_id, _) = decrypt_relay_event_from_channel(&mut rx, &private_key).await;
    assert!(after_id > last_id);

    replay_recent_relay_events(
        &runtime,
        &router,
        &tx,
        "sub-session-resumed",
        &public_key,
        &session_id,
        &attachment_id,
        Some(last_session_heartbeat_id),
        true,
    )
    .await
    .unwrap();
    let (replayed_id, replayed) = decrypt_relay_event_from_channel(&mut rx, &private_key).await;
    assert_eq!(replayed_id, after_id);
    assert_eq!(replayed["event"], "runtime_notices");
    let (_, resumed) = decrypt_relay_event_from_channel(&mut rx, &private_key).await;
    assert_eq!(resumed["event"], "transport_resumed");
}

#[tokio::test]
async fn row_1362_relay_event_runtime_bounds_oversized_relay_events_jsonl_on_startup() {
    use std::io::Write;

    let root = RelayEventStoreTestRoot::new("r1362-oversized-startup");
    let counter_path = root.join("event-counter.json");
    let events_path = root.join("relay-events.jsonl");
    let mut file = std::fs::File::create(&events_path).unwrap();
    let now_ms = crate::session::unix_epoch_ms();
    let payload = "x".repeat(4096);
    for id in 1..=1200_u64 {
        let stream_index = id % 6;
        let logged = crate::runtime::event_log::LoggedEvent {
            event_id: id,
            stream_id: format!("session-{stream_index}::attachment-a"),
            stream_seq: (id / 6) + 1,
            recorded_at_ms: now_ms,
            event: KernelEvent::RuntimeNotices {
                notices: vec![crate::terminal::RuntimeNoticeRecord {
                    session_id: format!("session-{stream_index}"),
                    provider_run_id: None,
                    agent_id: None,
                    recipient_attachment_ids: vec!["attachment-a".to_string()],
                    pending_recipient_attachment_ids: Vec::new(),
                    notice_kind: crate::history::RuntimeNoticeKind::Status,
                    message: payload.clone(),
                }],
            },
        };
        serde_json::to_writer(&mut file, &logged).unwrap();
        file.write_all(b"\n").unwrap();
    }
    file.sync_all().unwrap();
    drop(file);
    let before_bytes = std::fs::metadata(&events_path).unwrap().len();
    assert!(
        before_bytes > 4 * 1024 * 1024,
        "fixture must start above 4 MiB (got {before_bytes})"
    );

    let _runtime = RelayEventRuntime::new(&counter_path)
        .expect("relay event runtime should compact oversized startup file");
    let after_bytes = std::fs::metadata(&events_path).unwrap().len();
    assert!(
        after_bytes <= 4 * 1024 * 1024,
        "relay-events.jsonl must be compacted within 4 MiB budget on startup (got {after_bytes})"
    );
}

#[tokio::test]
async fn row1428_reaped_stale_attachment_returns_typed_attachment_not_found_and_fresh_attach_resumes(
) {
    let _guard = relay_client_test_guard().await;
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config.clone()).unwrap();
    let session_id = create_test_session(&mut app, "workspace", "worktree");
    let stale_attachment_id = attach_test_client(
        &mut app,
        &session_id,
        "room-window-row1428",
        ClientCapabilityLevel::FullTerminal,
    );
    let app = Arc::new(Mutex::new(app));
    let router = Arc::new(CommandRouter::with_interactive_capacity(app.clone(), 4));
    let runtime = Arc::new(RelayEventRuntime::for_tests(64));
    let tasks: RelaySubscriptionTasks = Arc::new(Mutex::new(BTreeMap::new()));
    let (outgoing_tx, mut priority_rx, mut event_rx) = RelayOutgoingSender::channel(64);
    let private_key = relay_crypto::generate_private_key_base64();
    let public_key = relay_crypto::public_key_from_private_key_base64(&private_key).unwrap();
    approve_test_terminal(&config, &public_key);

    // Mark the attachment as a leased Room view (as AttachSessionView does), then reap it as stale (>30s).
    let now_ms = crate::session::unix_epoch_ms();
    router
        .runtime_state()
        .renew_terminal_attachment_lease(&session_id, &stale_attachment_id, now_ms)
        .await
        .unwrap();
    router
        .runtime_state()
        .sweep_stale_terminal_attachments(now_ms + 31_000)
        .await;

    // Even with caller_identity = None, handle_relay_subscribe must reject the reaped attachment
    // immediately with typed non-retryable `attachment_not_found` and spawn zero subscription task.
    handle_relay_subscribe(
        &router,
        &outgoing_tx,
        &tasks,
        &runtime,
        "req-stale".to_string(),
        "sub-stale".to_string(),
        session_id.clone(),
        stale_attachment_id.clone(),
        None,
        public_key.clone(),
        Some("session_metadata".to_string()),
        None,
        None,
    )
    .await
    .unwrap();

    let response = tokio::time::timeout(Duration::from_secs(2), priority_rx.recv())
        .await
        .expect("expected daemon response for stale attachment")
        .expect("channel closed");
    match response {
        RelayEnvelope::DaemonResponse {
            relay_request_id,
            encrypted_response,
            error: Some(err),
        } => {
            assert_eq!(relay_request_id, "req-stale");
            assert!(encrypted_response.is_none());
            assert_eq!(err.code, "attachment_not_found");
            assert!(!err.retryable);
            assert!(err.message.contains(&stale_attachment_id));
        }
        other => panic!("expected attachment_not_found DaemonResponse, got {other:?}"),
    }
    assert!(
        tasks.lock().await.is_empty(),
        "rejected stale attachment must not leave a subscription task behind"
    );

    // Re-attaching with a fresh attachment and subscribing on session_metadata succeeds and delivers live events.
    let fresh_attachment_id = {
        let mut locked = app.lock().await;
        attach_test_client(
            &mut locked,
            &session_id,
            "room-window-row1428",
            ClientCapabilityLevel::FullTerminal,
        )
    };
    handle_relay_subscribe(
        &router,
        &outgoing_tx,
        &tasks,
        &runtime,
        "req-fresh".to_string(),
        "sub-fresh".to_string(),
        session_id.clone(),
        fresh_attachment_id,
        None,
        public_key,
        Some("session_metadata".to_string()),
        None,
        None,
    )
    .await
    .unwrap();

    let ack = tokio::time::timeout(Duration::from_secs(2), priority_rx.recv())
        .await
        .expect("expected fresh subscribe ack")
        .expect("channel closed");
    match ack {
        RelayEnvelope::DaemonResponse {
            relay_request_id,
            encrypted_response: Some(enc),
            error: None,
        } => {
            assert_eq!(relay_request_id, "req-fresh");
            let dec = relay_crypto::decrypt_payload_for_private_key(&private_key, &enc).unwrap();
            let json: serde_json::Value = serde_json::from_slice(&dec.plaintext).unwrap();
            assert_eq!(json["ok"], true);
        }
        other => panic!("expected ok DaemonResponse for fresh attachment, got {other:?}"),
    }
    let (_, first_event) = tokio::time::timeout(
        Duration::from_secs(3),
        decrypt_relay_event_from_channel(&mut event_rx, &private_key),
    )
    .await
    .expect("expected live event on fresh session_metadata subscription");
    assert!(
        matches!(
            first_event["event"].as_str(),
            Some("session_snapshot" | "heartbeat" | "client_catalog_changed")
        ),
        "unexpected initial event on fresh subscription: {first_event}"
    );
    abort_subscription_tasks(&router, &tasks).await;
}
