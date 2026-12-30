// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

#![allow(unused_imports)]
use super::support::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;

#[test]
fn drain_leased_runtime_projection_protocol_shape_is_stable() {
    let request = RelayPeerRequest::DrainLeasedRuntimeProjection {
        leased_agent_id: "leased-agent-1".to_string(),
        provider_run_id: "provider-run-1".to_string(),
        pump_output: true,
        acknowledged_projection_sequence: 3,
    };
    let request_json = serde_json::to_value(&request).expect("request should serialize");
    assert_eq!(
        request_json,
        serde_json::json!({
            "kind": "drain_leased_runtime_projection",
            "leased_agent_id": "leased-agent-1",
            "provider_run_id": "provider-run-1",
            "pump_output": true,
            "acknowledged_projection_sequence": 3,
        })
    );

    let response = RelayPeerResponse::LeasedRuntimeProjectionDrained {
        event: None,
        projection_sequence: None,
    };
    let response_json = serde_json::to_value(&response).expect("response should serialize");
    assert_eq!(
        response_json,
        serde_json::json!({
            "kind": "leased_runtime_projection_drained",
        })
    );
}

// MP-08 / MP-10 A10-S02: peer 383 makes the acknowledgement part of every drain; a
// drain without it is from a worker contract that consumed output on a lost reply.
#[test]
fn drain_without_a_projection_acknowledgement_is_refused() {
    let unacknowledged = serde_json::json!({
        "kind": "drain_leased_runtime_projection",
        "leased_agent_id": "leased-agent-1",
        "provider_run_id": "provider-run-1",
        "pump_output": true,
    });
    assert!(serde_json::from_value::<RelayPeerRequest>(unacknowledged).is_err());

    let response = RelayPeerResponse::LeasedRuntimeProjectionDrained {
        event: Some(RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id: "home".into(),
            home_agent_id: "agent".into(),
            provider_run_id: "provider-run-1".into(),
            provider_run: None,
            prompts: Vec::new(),
            output_chunks: Vec::new(),
            notices: Vec::new(),
            completions: Vec::new(),
        }),
        projection_sequence: Some(4),
    };
    let response_json = serde_json::to_value(&response).expect("response should serialize");
    assert_eq!(response_json["projection_sequence"], 4);
}

#[tokio::test(flavor = "current_thread")]
async fn incoming_peer_events_project_runtime_to_the_home_session() {
    crate::test_support::isolated_env_test!();
    let worktree = crate::test_support::TestWorktree::new("home");
    let _relay_test_guard = relay_client_test_guard().await;
    let _env_guard = crate::env_lock::lock();
    let temp_home = std::env::temp_dir().join(format!(
        "chariox-relay-peer-event-test-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms(),
    ));
    let old_chariox_home = std::env::var_os("CHARIOX_HOME");
    unsafe {
        std::env::set_var("CHARIOX_HOME", &temp_home);
    }
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should bootstrap"),
    ));
    let (session_id, agent_id, attachment_id, prompt_id, daemon_public_key) = {
        let mut app = app.lock().await;
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(
                worktree
                    .session_request()
                    .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
            )
            .expect("session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "home-client",
                ClientCapabilityLevel::InteractiveStructured,
            ))
            .expect("attachment should attach");
        let prompt = app
            .submit_prompt(
                session.id(),
                attachment.id(),
                Some(agent.id()),
                "remote prompt",
                Vec::new(),
            )
            .expect("remote prompt should submit");
        let crate::session::PromptSubmissionOutcome::Started { prompt } = prompt else {
            panic!("remote prompt should be active");
        };
        (
            session.id().to_string(),
            agent.id().to_string(),
            attachment.id().to_string(),
            prompt.id().to_string(),
            relay_crypto::public_key_from_private_key_base64(&app.config().relay_private_key)
                .expect("daemon public key should derive"),
        )
    };
    let sender_private_key = relay_crypto::generate_private_key_base64();
    let sender_public_key = relay_crypto::public_key_from_private_key_base64(&sender_private_key)
        .expect("sender public key should derive");
    app.lock()
        .await
        .agents()
        .bind_remote_execution(
            &agent_id,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker-1".into(),
                worker_machine_id: "worker-machine-1".into(),
                execution_lease_id: "event-lease-1".into(),
                leased_agent_id: agent_id.clone(),
                active_worker_provider_run_id: Some("remote:worker:provider-run-1".into()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .unwrap();
    let plaintext = serde_json::to_vec(&RelayPeerEvent::LeasedRuntimeProjection {
        home_session_id: session_id.clone(),
        home_agent_id: agent_id.clone(),
        provider_run_id: "remote:worker:provider-run-1".to_string(),
        provider_run: None,
        prompts: Vec::new(),
        output_chunks: vec![crate::transport::relay_peer::RelayProjectedOutputChunk {
            kind: crate::terminal::TerminalOutputKind::ProviderOutput,
            merge_key: Some("assistant-1".to_string()),
            bytes: b"remote output".to_vec(),
        }],
        notices: vec![crate::transport::relay_peer::RelayProjectedNotice::status(
            "remote notice",
        )],
        completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
            model_usage: Vec::new(),
            background_notifications: Vec::new(),
            failure: None,
            message_id: "assistant-msg-1".to_string(),
            completed_at_ms: 1234,
            home_prompt_id: Some(prompt_id),
            provider_termination: None,
        }],
    })
    .expect("peer event should serialize");
    let encrypted_event =
        relay_crypto::encrypt_payload_for_peer(&sender_private_key, &daemon_public_key, &plaintext)
            .expect("peer event should encrypt");

    let provider_runtime_lanes = {
        let app = app.lock().await;
        app.provider_run_operation_lanes()
    };
    let router = Arc::new(CommandRouter::with_interactive_capacity_and_provider_lanes(
        Arc::clone(&app),
        INTERACTIVE_COMMAND_QUEUE_LIMIT,
        provider_runtime_lanes,
    ));
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    let caller_identity = chariox_relay::protocol::RelayCallerIdentity {
        realm_id: "realm-1".to_string(),
        subject: "worker-1".to_string(),
        subject_kind: chariox_relay::auth::RelaySubjectKind::Kernel,
        expires_at_ms: u64::MAX,
        token_id: Some("worker-token-1".to_string()),
        user_id: Some("user-1".to_string()),
        public_key_thumbprint: Some(crate::runtime::terminal_pairings::public_key_thumbprint(
            &sender_public_key,
        )),
    };
    handle_daemon_peer_event(
        &router,
        &state,
        "worker-1",
        Some(caller_identity),
        encrypted_event,
    )
    .await
    .expect("peer event should project");
    state.write().await.forget_peer_public_key("worker-1");
    assert_eq!(
        state.read().await.peer_public_key("worker-1").as_deref(),
        Some(sender_public_key.as_str()),
        "an authenticated projection must retain the worker key after ephemeral cache loss"
    );

    let mut app = app.lock().await;
    let outputs = app
        .terminal_mut()
        .drain_output_records(&session_id, &attachment_id);
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].agent_id.as_deref(), Some(agent_id.as_str()));

    let notices = app
        .terminal_mut()
        .drain_notice_records(&session_id, &attachment_id);
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].agent_id.as_deref(), Some(agent_id.as_str()));

    let completions = app
        .terminal_mut()
        .drain_completion_records(&session_id, &attachment_id);
    assert_eq!(completions.len(), 1);
    assert_eq!(completions[0].agent_id.as_deref(), Some(agent_id.as_str()));

    unsafe {
        match old_chariox_home {
            Some(value) => std::env::set_var("CHARIOX_HOME", value),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
    }
    let _ = std::fs::remove_dir_all(temp_home);
}
#[tokio::test(flavor = "multi_thread")]
async fn forwarded_native_interactions_resolve_back_to_worker_over_temporary_connection() {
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

    let mut config_home = DaemonConfig::for_tests();
    config_home.daemon_id = "daemon-home".to_string();
    config_home.host_machine_id = "machine-home".to_string();
    config_home.relay_url = Some(format!("ws://{}:{}", addr.ip(), addr.port()));
    config_home.relay_token = Some("secret".to_string());
    config_home.relay_heartbeat_ms = 50;
    let app_home = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config_home.clone()).expect("home daemon should bootstrap"),
    ));
    let state_home = {
        let app = app_home.lock().await;
        app.relay_client_state()
    };
    let (shutdown_home_tx, shutdown_home_rx) = watch::channel(false);
    let connector_home = tokio::spawn(run_daemon_relay_connector(
        Arc::clone(&app_home),
        Arc::clone(&state_home),
        shutdown_home_rx,
    ));

    let mut config_worker = DaemonConfig::for_tests();
    config_worker.daemon_id = "daemon-worker".to_string();
    config_worker.host_machine_id = "machine-worker".to_string();
    config_worker.relay_url = Some(format!("ws://{}:{}", addr.ip(), addr.port()));
    config_worker.relay_token = Some("secret".to_string());
    config_worker.relay_heartbeat_ms = 50;
    let app_worker = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config_worker.clone()).expect("worker daemon should bootstrap"),
    ));
    let state_worker = {
        let app = app_worker.lock().await;
        app.relay_client_state()
    };
    let (shutdown_worker_tx, shutdown_worker_rx) = watch::channel(false);
    let connector_worker = tokio::spawn(run_daemon_relay_connector(
        Arc::clone(&app_worker),
        Arc::clone(&state_worker),
        shutdown_worker_rx,
    ));

    wait_for_daemon_registration(registry.clone(), &config_home.daemon_id).await;
    wait_for_daemon_registration(registry.clone(), &config_worker.daemon_id).await;

    let (home_session_id, home_agent_id) = {
        let mut app = app_home.lock().await;
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace-home", "worktree-home"))
            .expect("home session should be created");
        (session.id().to_string(), agent.id().to_string())
    };
    let interaction = crate::session::RuntimeInteraction::new(
        "native-test-interaction",
        "worker-agent",
        crate::session::RuntimeInteractionKind::Permission,
        crate::session::RuntimeInteractionLevel::Warning,
        Some("Synthetic permission".to_string()),
        "Approve synthetic forwarded native interaction?",
        vec![
            crate::session::RuntimeInteractionChoice::new(
                "allow_once",
                "Allow",
                "allowed once",
                Some(crate::session::RuntimeInteractionChoiceStyle::Primary),
            ),
            crate::session::RuntimeInteractionChoice::new(
                "deny",
                "Deny",
                "denied",
                Some(crate::session::RuntimeInteractionChoiceStyle::Danger),
            ),
        ],
        Some(crate::session::RuntimeInteractionCustomChoice::secret(
            "secret",
            "Secret",
            Some("Enter secret".to_string()),
            Some(8),
            Some(128),
        )),
        Some(300),
        None,
    );
    let interaction = interaction
        .with_decision_expiry(tokio::time::Instant::now() + Duration::from_secs(300))
        .with_native_origin(Some(
            crate::session::NativeInteractionOrigin::ProviderStartup {
                provider_run_id: "provider-run-test".into(),
            },
        ));
    {
        let app = app_home.lock().await;
        app.agents
            .bind_remote_execution(
                &home_agent_id,
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "daemon-worker".into(),
                    worker_machine_id: "machine-worker".into(),
                    execution_lease_id: "execution-lease-test".into(),
                    leased_agent_id: "leased-agent-test".into(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .unwrap();
        assert!(app
            .providers
            .get_run_for_agent(&home_session_id, &home_agent_id)
            .is_none());
    }
    let context = crate::transport::relay_peer::RemoteNativeInteractionContext {
        home_session_id: home_session_id.clone(),
        home_agent_id: home_agent_id.clone(),
        leased_agent_id: "leased-agent-test".to_string(),
        worker_provider_run_id: "provider-run-test".to_string(),
        home_prompt_id: None,
    };

    let worker_request = {
        let config_worker = config_worker.clone();
        tokio::spawn(async move {
            // Setup after the interaction was built: the second authorization
            // check follows metadata discovery, so the delay precedes the write.
            let checks = std::sync::atomic::AtomicUsize::new(0);
            send_peer_request_via_temporary_connection_authorized(
                &config_worker,
                ClientTarget {
                    daemon_id: Some("daemon-home".to_string()),
                    daemon_alias: None,
                },
                RelayPeerRequest::ForwardNativeTurnInteraction {
                    context,
                    interaction,
                },
                Duration::from_secs(60),
                move || {
                    if checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                        std::thread::sleep(Duration::from_millis(1100));
                    }
                    Ok(())
                },
            )
            .await
        })
    };

    let interaction_id =
        wait_for_active_interaction(Arc::clone(&app_home), &home_session_id, &home_agent_id).await;
    {
        let app = app_home.lock().await;
        let session = app
            .sessions()
            .get_session(&home_session_id)
            .expect("home session should still exist");
        let interaction = session
            .active_interaction_for_agent(&home_agent_id)
            .expect("forwarded interaction should be active on home agent");
        let custom_choice = interaction
            .custom_choice()
            .expect("forwarded interaction should preserve custom input");
        assert!(
            interaction
                .timeout_sec()
                .is_some_and(|seconds| seconds <= 299),
            "the home card must not restart the 300 s budget after worker setup: {:?}",
            interaction.timeout_sec()
        );
        assert_eq!(custom_choice.id(), "secret");
        assert_eq!(
            custom_choice.input_kind(),
            crate::session::RuntimeInteractionInputKind::Secret
        );
    }
    let respond_request =
        crate::local::LocalDaemonRequest::RespondToInteraction(RespondToInteractionRequest {
            session_id: home_session_id.clone(),
            interaction_id,
            choice_id: "allow_once".to_string(),
            custom_reply: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        });
    let provider_runtime_lanes = {
        let app = app_home.lock().await;
        app.provider_run_operation_lanes()
    };
    let router = CommandRouter::with_interactive_capacity_and_provider_lanes(
        Arc::clone(&app_home),
        INTERACTIVE_COMMAND_QUEUE_LIMIT,
        provider_runtime_lanes,
    );
    router
        .dispatch(
            KernelCommand::from_local_request("respond-native-test", None, None, &respond_request),
            respond_request,
        )
        .await
        .expect("home interaction response should be accepted");

    let response = worker_request
        .await
        .expect("worker peer request task should join")
        .expect("worker should receive native interaction response");
    match response {
        RelayPeerResponse::NativeInteractionResolved { resolution } => {
            assert_eq!(resolution.status, "answered");
            assert_eq!(resolution.choice_id.as_deref(), Some("allow_once"));
            assert_eq!(resolution.reply.as_deref(), Some("allowed once"));
        }
        other => panic!("unexpected peer response: {other:?}"),
    }

    let _ = shutdown_home_tx.send(true);
    let _ = shutdown_worker_tx.send(true);
    connector_home.await.expect("home connector should join");
    connector_worker
        .await
        .expect("worker connector should join");
    let _ = server_shutdown_tx.send(());
    server_task.await.expect("server task should join");
}

#[tokio::test(flavor = "current_thread")]
async fn queued_peer_request_charges_state_lock_wait_to_the_decision_expiry() {
    let config = DaemonConfig::for_tests();
    let target_private_key = relay_crypto::generate_private_key_base64();
    let target_public_key = relay_crypto::public_key_from_private_key_base64(&target_private_key)
        .expect("target public key should derive");
    let (outgoing_tx, mut priority_rx, mut event_rx) = RelayOutgoingSender::channel(4);
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    state.write().await.outgoing_tx = Some(outgoing_tx);
    let interaction = crate::session::RuntimeInteraction::new(
        "queued-interaction",
        "worker-agent",
        crate::session::RuntimeInteractionKind::Permission,
        crate::session::RuntimeInteractionLevel::Warning,
        None,
        "Approve?",
        Vec::new(),
        None,
        Some(300),
        None,
    )
    .with_decision_expiry(tokio::time::Instant::now() + Duration::from_secs(300));
    let request = RelayPeerRequest::ForwardNativeTurnInteraction {
        context: crate::transport::relay_peer::RemoteNativeInteractionContext {
            home_session_id: "home-session".into(),
            home_agent_id: "home-agent".into(),
            leased_agent_id: "leased-agent".into(),
            worker_provider_run_id: "provider-run".into(),
            home_prompt_id: None,
        },
        interaction,
    };
    // Other relay work holds the state lock before this request can be queued.
    let busy = Arc::clone(&state);
    let (held_tx, held_rx) = oneshot::channel();
    let holder = tokio::spawn(async move {
        let guard = busy.write().await;
        let _ = held_tx.send(());
        sleep(Duration::from_millis(1100)).await;
        drop(guard);
    });
    held_rx.await.expect("lock holder should start");
    let _waiter =
        super::super::peer_client::enqueue_peer_request_to_known_kernel_via_relay_authorized(
            &config,
            &state,
            ClientTarget {
                daemon_id: Some("daemon-home".to_string()),
                daemon_alias: None,
            },
            &target_public_key,
            request,
            Duration::from_secs(60),
            || Ok(()),
        )
        .await
        .expect("request should queue");
    holder.await.expect("lock holder should finish");
    let envelope = tokio::select! {
        Some(envelope) = priority_rx.recv() => envelope,
        Some(envelope) = event_rx.recv() => envelope,
    };
    let RelayEnvelope::DaemonPeerRequest {
        encrypted_request, ..
    } = envelope
    else {
        panic!("a peer request should have been queued");
    };
    let decrypted =
        relay_crypto::decrypt_payload_for_private_key(&target_private_key, &encrypted_request)
            .expect("target should decrypt the request");
    let RelayPeerRequest::ForwardNativeTurnInteraction { interaction, .. } =
        serde_json::from_slice(&decrypted.plaintext).expect("request should decode")
    else {
        panic!("forwarded interaction expected");
    };
    assert!(
        interaction
            .timeout_sec()
            .is_some_and(|seconds| seconds <= 299),
        "waiting for the relay state must not restart the 300 s budget: {:?}",
        interaction.timeout_sec()
    );
}

#[tokio::test(flavor = "current_thread")]
async fn forwarded_confirmation_time_range_gates_on_peer_protocol_both_directions() {
    use crate::local::{AppConfirmationFrame, AppConfirmationPreviewRow, AppConfirmationTimeRange};
    use crate::transport::relay_peer::APP_CONFIRMATION_TIME_RANGE_PEER_PROTOCOL_VERSION;

    #[derive(Debug, serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct OldPeerPreviewRow {
        label: String,
        value: String,
    }

    let start_ms: i64 = 1_798_531_200_000;
    let end_ms: i64 = start_ms + 3_600_000;
    let make_request = || {
        let frame = AppConfirmationFrame {
            installation_id: "inst-1".into(),
            app_id: "com.example.events".into(),
            app_name: "Events".into(),
            publisher_id: "com.example".into(),
            publisher_name: "Example".into(),
            action_name: "respond".into(),
            group_name: "Reply to events".into(),
            labels: Default::default(),
            input: "{\"id\":\"ev-1\"}".into(),
            preview: Some(vec![AppConfirmationPreviewRow {
                label: "When".into(),
                value: "Dec 29, 08:00 – 09:00 UTC".into(),
                time_range: Some(AppConfirmationTimeRange {
                    start_ms,
                    end_ms,
                    all_day: false,
                }),
            }]),
        };
        let interaction = crate::session::RuntimeInteraction::new(
            "app-confirm-1",
            "worker-agent",
            crate::session::RuntimeInteractionKind::Choice,
            crate::session::RuntimeInteractionLevel::Warning,
            Some("Confirm".into()),
            "Confirm action",
            Vec::new(),
            None,
            Some(300),
            None,
        )
        .with_app_confirmation(frame);
        RelayPeerRequest::ForwardNativeTurnInteraction {
            context: crate::transport::relay_peer::RemoteNativeInteractionContext {
                home_session_id: "home-session".into(),
                home_agent_id: "home-agent".into(),
                leased_agent_id: "leased-agent".into(),
                worker_provider_run_id: "provider-run".into(),
                home_prompt_id: None,
            },
            interaction,
        }
    };

    let config = DaemonConfig::for_tests();
    let target_private_key = relay_crypto::generate_private_key_base64();
    let target_public_key = relay_crypto::public_key_from_private_key_base64(&target_private_key)
        .expect("target public key should derive");

    // 1. New -> Old (peer < 496): wire JSON omits `time_range`, preserves `value`, and an older
    //    peer with `deny_unknown_fields` deserializes the row cleanly.
    let (outgoing_tx, mut priority_rx, mut event_rx) = RelayOutgoingSender::channel(4);
    let state = Arc::new(RwLock::new(RelayClientState::default()));
    {
        let mut guard = state.write().await;
        guard.outgoing_tx = Some(outgoing_tx);
        guard.record_peer_protocol_version(
            "daemon-old-home",
            APP_CONFIRMATION_TIME_RANGE_PEER_PROTOCOL_VERSION - 1,
        );
    }
    let _waiter_old =
        super::super::peer_client::enqueue_peer_request_to_known_kernel_via_relay_authorized(
            &config,
            &state,
            ClientTarget {
                daemon_id: Some("daemon-old-home".to_string()),
                daemon_alias: None,
            },
            &target_public_key,
            make_request(),
            Duration::from_secs(60),
            || Ok(()),
        )
        .await
        .expect("new->old request should queue");
    let envelope_old = tokio::select! {
        Some(envelope) = priority_rx.recv() => envelope,
        Some(envelope) = event_rx.recv() => envelope,
    };
    let RelayEnvelope::DaemonPeerRequest {
        encrypted_request, ..
    } = envelope_old
    else {
        panic!("expected DaemonPeerRequest for new->old");
    };
    let decrypted_old =
        relay_crypto::decrypt_payload_for_private_key(&target_private_key, &encrypted_request)
            .expect("old peer decrypt");
    let wire_old: serde_json::Value =
        crate::transport::relay_peer::open_peer_plaintext(&decrypted_old.plaintext)
            .expect("decode wire json");
    let row_old = &wire_old["interaction"]["app_confirmation"]["preview"][0];
    assert!(
        row_old.get("time_range").is_none(),
        "older peer must not receive time_range: {row_old}"
    );
    let parsed_old: OldPeerPreviewRow = serde_json::from_value(row_old.clone())
        .expect("old peer with deny_unknown_fields accepts row");
    assert_eq!(parsed_old.label, "When");
    assert_eq!(parsed_old.value, "Dec 29, 08:00 – 09:00 UTC");

    // 2. Old -> New: wire JSON from an older peer (no `time_range` field) decodes cleanly into the
    //    current RelayPeerRequest with `time_range: None` and the fallback `value` intact.
    let decoded_from_old: RelayPeerRequest =
        crate::transport::relay_peer::open_peer_plaintext(&decrypted_old.plaintext)
            .expect("new peer must decode old peer request without time_range");
    let RelayPeerRequest::ForwardNativeTurnInteraction { interaction, .. } = decoded_from_old
    else {
        panic!("expected ForwardNativeTurnInteraction");
    };
    let old_row = &interaction
        .app_confirmation()
        .expect("app_confirmation")
        .preview
        .as_ref()
        .expect("preview")[0];
    assert_eq!(old_row.value, "Dec 29, 08:00 – 09:00 UTC");
    assert_eq!(old_row.time_range, None);

    // 3. New -> New (peer >= 496): wire JSON carries both `time_range` and `value` intact.
    state.write().await.record_peer_protocol_version(
        "daemon-new-home",
        APP_CONFIRMATION_TIME_RANGE_PEER_PROTOCOL_VERSION,
    );
    let _waiter_new =
        super::super::peer_client::enqueue_peer_request_to_known_kernel_via_relay_authorized(
            &config,
            &state,
            ClientTarget {
                daemon_id: Some("daemon-new-home".to_string()),
                daemon_alias: None,
            },
            &target_public_key,
            make_request(),
            Duration::from_secs(60),
            || Ok(()),
        )
        .await
        .expect("new->new request should queue");
    let envelope_new = tokio::select! {
        Some(envelope) = priority_rx.recv() => envelope,
        Some(envelope) = event_rx.recv() => envelope,
    };
    let RelayEnvelope::DaemonPeerRequest {
        encrypted_request, ..
    } = envelope_new
    else {
        panic!("expected DaemonPeerRequest for new->new");
    };
    let decrypted_new =
        relay_crypto::decrypt_payload_for_private_key(&target_private_key, &encrypted_request)
            .expect("new peer decrypt");
    let decoded_new: RelayPeerRequest =
        crate::transport::relay_peer::open_peer_plaintext(&decrypted_new.plaintext)
            .expect("decode new->new request");
    let RelayPeerRequest::ForwardNativeTurnInteraction { interaction, .. } = decoded_new else {
        panic!("expected ForwardNativeTurnInteraction");
    };
    let new_row = &interaction
        .app_confirmation()
        .expect("app_confirmation")
        .preview
        .as_ref()
        .expect("preview")[0];
    assert_eq!(new_row.value, "Dec 29, 08:00 – 09:00 UTC");
    assert_eq!(
        new_row.time_range,
        Some(AppConfirmationTimeRange {
            start_ms,
            end_ms,
            all_day: false,
        })
    );
}
