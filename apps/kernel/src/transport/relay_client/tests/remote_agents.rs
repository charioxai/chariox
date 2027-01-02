// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
#![allow(unused_imports)]
use super::support::*;
#[allow(unused_imports)]
use crate::app::DaemonAppUpperExt as _;
use crate::session::PromptSubmissionOutcome;
use futures_util::{SinkExt, StreamExt};
use tokio::time::timeout;
use tokio_tungstenite::{connect_async, tungstenite::Message};

#[test]
fn public_remote_completion_preserves_worker_termination() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("public-remote-completion-worker-termination", || {
        public_remote_completion_preserves_worker_termination_async(false)
    });
}

#[test]
fn compat_remote_completion_accepts_mapped_already_settled_error() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("public-remote-completion-already-settled", || {
        public_remote_completion_preserves_worker_termination_async(true)
    });
}

async fn public_remote_completion_preserves_worker_termination_async(already_settled: bool) {
    let _relay_test_guard = relay_client_test_guard().await;
    let _test_home = RelayTestHome::new();
    let server = RelayServer::new(RelayConfig {
        host: "127.0.0.1".to_string(),
        port: 0,
        shared_token: Some("termination-test-token".to_string()),
    });
    let listener = server
        .bind_listener()
        .await
        .expect("relay listener should bind");
    let addr = listener
        .local_addr()
        .expect("relay listener should have address");
    let registry = server.registry();
    let (server_shutdown_tx, server_shutdown_rx) = oneshot::channel::<()>();
    let server_task = tokio::spawn(async move {
        server
            .run_listener_until(listener, async {
                let _ = server_shutdown_rx.await;
            })
            .await
            .expect("relay server should run");
    });

    let relay_url = format!("ws://{}:{}", addr.ip(), addr.port());
    let mut worker_config = DaemonConfig::for_tests();
    worker_config.daemon_id = "termination-worker".to_string();
    worker_config.host_machine_id = "termination-machine".to_string();
    let worker_private_key = worker_config.relay_private_key.clone();
    let worker_public_key = worker_config.relay_public_key.clone();
    let (mut worker_socket, worker_socket_handshake) = connect_async(&relay_url)
        .await
        .expect("worker fixture should connect to relay");
    worker_socket
        .send(Message::Text(
            serde_json::to_string(
                &crate::transport::relay_socket_connect::daemon_register(
                    &relay_url,
                    &worker_socket_handshake,
                    chariox_relay::protocol::DaemonRegistration {
                        auth_token: "termination-test-token".to_string(),
                        daemon_id: worker_config.daemon_id.clone(),
                        machine_id: worker_config.host_machine_id.clone(),
                        machine_alias: Some("termination-machine".to_string()),
                        os_machine_name: None,
                        machine_name_chosen: false,
                        os_name: Some("Linux".to_string()),
                        kernel_started_at_ms: crate::session::unix_epoch_ms(),
                        daemon_alias: None,
                        kernel_alias: Some("termination-worker".to_string()),
                        public_key: worker_public_key.clone(),
                        capabilities: vec!["kernel_ws".to_string()],
                        available_providers: vec!["managed-dev-stub".to_string()],
                        provider_accounts: Vec::new(),
                        accepting_remote_leases: true,
                        leased_agent_count: 1,
                        local_session_count: 0,
                        local_protocol: Some(
                            chariox_relay::protocol::MINIMUM_KERNEL_REGISTRATION_PROTOCOL,
                        ),
                    },
                    &worker_private_key,
                )
                .unwrap(),
            )
            .expect("worker registration should serialize")
            .into(),
        ))
        .await
        .expect("worker registration should send");
    wait_for_daemon_registration(registry, &worker_config.daemon_id).await;

    let mut home_config = DaemonConfig::for_tests();
    home_config.daemon_id = "termination-home".to_string();
    home_config.host_machine_id = "termination-home-machine".to_string();
    home_config.relay_url = Some(relay_url);
    home_config.relay_token = Some("termination-test-token".to_string());
    home_config.relay_request_timeout_ms = 2_000;
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(home_config).expect("home daemon should bootstrap"),
    ));
    let (session_id, agent_id, attachment_id) = {
        let mut app = app.lock().await;
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                "workspace-remote-termination",
                "worktree-remote-termination",
            ))
            .expect("home session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "remote-termination-client",
                ClientCapabilityLevel::InteractiveStructured,
            ))
            .expect("home attachment should be created");
        app.agents()
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: worker_config.daemon_id.clone(),
                    worker_machine_id: worker_config.host_machine_id.clone(),
                    execution_lease_id: "termination-lease".to_string(),
                    leased_agent_id: "termination-leased-agent".to_string(),
                    active_worker_provider_run_id: Some("worker-provider-run".to_string()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("home agent should bind to worker");
        (
            session.id().to_string(),
            agent.id().to_string(),
            attachment.id().to_string(),
        )
    };

    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    // Row 2180: start the worker's 2-second wait only after the home kernel and router are up.
    let (active_prompt_tx, active_prompt_rx) =
        oneshot::channel::<crate::session::PromptQueueItem>();
    let worker_response = tokio::spawn(async move {
        let (submit_relay_request_id, submit_home_public_key) = loop {
            let message = timeout(Duration::from_secs(2), worker_socket.next())
                .await
                .expect("worker should receive prompt submission request before timeout")
                .expect("worker relay socket should remain open")
                .expect("worker relay frame should decode");
            let Message::Text(text) = message else {
                continue;
            };
            let envelope = serde_json::from_str::<chariox_relay::protocol::RelayEnvelope>(&text)
                .expect("worker relay envelope should decode");
            let chariox_relay::protocol::RelayEnvelope::DaemonIncomingPeerRequest {
                relay_request_id,
                encrypted_request,
                ..
            } = envelope
            else {
                continue;
            };
            let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
                &worker_private_key,
                &encrypted_request,
            )
            .expect("worker should decrypt prompt submission request");
            let request = serde_json::from_slice::<RelayPeerRequest>(&decrypted.plaintext)
                .expect("prompt submission request should decode");
            assert!(matches!(
                request,
                RelayPeerRequest::SubmitLeasedPrompt { leased_agent_id, .. }
                    if leased_agent_id == "termination-leased-agent"
            ));
            break (relay_request_id, decrypted.sender_public_key);
        };
        let submission = RelayPeerResponse::LeasedPromptSubmitted {
            provider_run_id: "worker-provider-run".to_string(),
            outcome: PromptSubmissionOutcome::Started {
                prompt: crate::session::PromptQueueItem::new(
                    "worker-prompt",
                    "worker-attachment",
                    "termination-leased-agent",
                    "remote prompt with worker termination",
                    crate::session::PromptStatus::Running,
                ),
            },
        };
        let encrypted_submission = crate::transport::relay_crypto::encrypt_payload_for_peer(
            &worker_private_key,
            &submit_home_public_key,
            &serde_json::to_vec(&submission).expect("worker submission should serialize"),
        )
        .expect("worker submission should encrypt");
        worker_socket
            .send(Message::Text(
                serde_json::to_string(
                    &chariox_relay::protocol::RelayEnvelope::DaemonIncomingPeerResponse {
                        relay_request_id: submit_relay_request_id,
                        encrypted_response: Some(encrypted_submission),
                        error: None,
                    },
                )
                .expect("worker submission envelope should serialize")
                .into(),
            ))
            .await
            .expect("worker submission should send");

        let active_prompt = active_prompt_rx
            .await
            .expect("home should provide active prompt after submission");
        let termination = crate::provider::ProviderRunTermination::process_exit(23, 17_600);
        let (relay_request_id, home_public_key) = loop {
            let message = timeout(Duration::from_secs(2), worker_socket.next())
                .await
                .expect("worker should receive completion request before timeout")
                .expect("worker relay socket should remain open")
                .expect("worker relay frame should decode");
            let Message::Text(text) = message else {
                continue;
            };
            let envelope = serde_json::from_str::<chariox_relay::protocol::RelayEnvelope>(&text)
                .expect("worker relay envelope should decode");
            let chariox_relay::protocol::RelayEnvelope::DaemonIncomingPeerRequest {
                relay_request_id,
                encrypted_request,
                ..
            } = envelope
            else {
                continue;
            };
            let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
                &worker_private_key,
                &encrypted_request,
            )
            .expect("worker should decrypt completion request");
            let request = serde_json::from_slice::<RelayPeerRequest>(&decrypted.plaintext)
                .expect("completion request should decode");
            match request {
                RelayPeerRequest::ReconcileLeasedPromptReceipt {
                    leased_agent_id,
                    home_prompt_id,
                    ..
                } => {
                    assert_eq!(leased_agent_id, "termination-leased-agent");
                    assert_eq!(home_prompt_id, active_prompt.id());
                    let response = RelayPeerResponse::LeasedPromptReceiptQueried {
                        receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                            home_prompt_id,
                            worker_provider_run_id: "worker-provider-run".to_string(),
                            phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                            target_home_prompt_id: None,
                            execution_lease_id: Some("termination-lease".to_string()),
                        }),
                    };
                    let encrypted_response =
                        crate::transport::relay_crypto::encrypt_payload_for_peer(
                            &worker_private_key,
                            &decrypted.sender_public_key,
                            &serde_json::to_vec(&response)
                                .expect("worker receipt response should serialize"),
                        )
                        .expect("worker receipt response should encrypt");
                    worker_socket
                        .send(Message::Text(
                            serde_json::to_string(
                                &chariox_relay::protocol::RelayEnvelope::DaemonIncomingPeerResponse {
                                    relay_request_id,
                                    encrypted_response: Some(encrypted_response),
                                    error: None,
                                },
                            )
                            .expect("worker receipt envelope should serialize")
                            .into(),
                        ))
                        .await
                        .expect("worker receipt response should send");
                }
                RelayPeerRequest::DrainLeasedRuntimeProjection {
                    leased_agent_id,
                    provider_run_id,
                    ..
                } => {
                    assert_eq!(leased_agent_id, "termination-leased-agent");
                    assert_eq!(provider_run_id, "worker-provider-run");
                    let response = RelayPeerResponse::LeasedRuntimeProjectionDrained {
                        event: None,
                        projection_sequence: None,
                    };
                    let encrypted_response =
                        crate::transport::relay_crypto::encrypt_payload_for_peer(
                            &worker_private_key,
                            &decrypted.sender_public_key,
                            &serde_json::to_vec(&response)
                                .expect("empty projection response should serialize"),
                        )
                        .expect("empty projection response should encrypt");
                    worker_socket
                        .send(Message::Text(
                            serde_json::to_string(
                                &chariox_relay::protocol::RelayEnvelope::DaemonIncomingPeerResponse {
                                    relay_request_id,
                                    encrypted_response: Some(encrypted_response),
                                    error: None,
                                },
                            )
                            .expect("empty projection envelope should serialize")
                            .into(),
                        ))
                        .await
                        .expect("empty projection response should send");
                }
                RelayPeerRequest::CompleteLeasedPrompt {
                    leased_agent_id, ..
                } => {
                    assert_eq!(leased_agent_id, "termination-leased-agent");
                    break (relay_request_id, decrypted.sender_public_key);
                }
                other => panic!("unexpected remote completion request: {other:?}"),
            }
        };
        let response = RelayPeerResponse::LeasedPromptCompleted {
            provider_run_id: Some("worker-provider-run".to_string()),
            provider_diagnostic: None,
            provider_termination: Some(termination),
            git_observations: Vec::new(),
            workspace_live_sync_change: None,
            completion: crate::session::PromptCompletion {
                completed: active_prompt,
                started_next: None,
            },
        };
        let encrypted_response = crate::transport::relay_crypto::encrypt_payload_for_peer(
            &worker_private_key,
            &home_public_key,
            &serde_json::to_vec(&response).expect("worker response should serialize"),
        )
        .expect("worker response should encrypt");
        worker_socket
            .send(Message::Text(
                serde_json::to_string(
                    &chariox_relay::protocol::RelayEnvelope::DaemonIncomingPeerResponse {
                        relay_request_id,
                        encrypted_response: (!already_settled).then_some(encrypted_response),
                        error: already_settled.then(|| {
                            super::super::request_errors::map_relay_error(
                                &crate::error::DaemonError::NoActivePrompt {
                                    session_id: "worker-room".to_string(),
                                },
                            )
                        }),
                    },
                )
                .expect("worker response envelope should serialize")
                .into(),
            ))
            .await
            .expect("worker response should send");
        let _ = worker_socket.close(None).await;
    });
    tokio::task::yield_now().await;
    let prompt_request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
        session_id: session_id.clone(),
        attachment_id: attachment_id.clone(),
        target_agent_id: Some(agent_id.clone()),
        prompt: "remote prompt with worker termination".to_string(),
        attachments: Vec::new(),
    });
    let prompt_command = KernelCommand::from_local_request(
        "public-remote-completion-worker-termination-submit",
        None,
        None,
        &prompt_request,
    );
    let LocalDaemonResponse::PromptSubmitted {
        outcome: PromptSubmissionOutcome::Started { prompt },
        ..
    } = router
        .dispatch(prompt_command, prompt_request)
        .await
        .expect("remote prompt should start through the public kernel runtime")
    else {
        panic!("public remote prompt submission should start");
    };
    let prompt_id = prompt.id().to_string();
    let active_prompt =
        wait_for_home_remote_prompt_receipt(&app, &session_id, &agent_id, &prompt_id).await;

    active_prompt_tx
        .send(active_prompt)
        .expect("worker should wait for the home prompt before completion");

    let completion_request =
        LocalDaemonRequest::CompletePrompt(crate::local::CompletePromptRequest {
            session_id: session_id.clone(),
        });
    let completion_command = KernelCommand::from_local_request(
        "public-remote-completion-worker-termination-complete",
        None,
        None,
        &completion_request,
    );
    let completion = if already_settled {
        // The provider-side compatibility service consumes the peer DaemonError
        // directly; the public router has its own typed error projection.
        let mut home = app.lock().await;
        tokio::task::block_in_place(|| {
            crate::app::KernelAgentService::new(&mut home).complete_active_prompt(
                &session_id,
                &agent_id,
                None,
            )
        })
        .expect("mapped already-settled peer error must finalize the home prompt")
        .into()
    } else {
        let LocalDaemonResponse::PromptCompleted { completion } = router
            .dispatch(completion_command, completion_request)
            .await
            .expect("public remote completion should succeed")
        else {
            panic!("public remote completion should return a completed prompt");
        };
        completion
    };
    worker_response
        .await
        .expect("worker response task should join");
    assert_eq!(completion.completed.id(), prompt_id);
    let projected = app
        .lock()
        .await
        .completed_git_turn_snapshot_store()
        .latest_projection_for_agent(&session_id, &agent_id)
        .expect("remote completion should be projected");
    assert_eq!(
        projected.provider_termination,
        (!already_settled)
            .then(|| crate::provider::ProviderRunTermination::process_exit(23, 17_600)),
        "normal public completion must retain the worker-reported termination"
    );
    assert_eq!(
        projected.settlement_status,
        if already_settled {
            crate::git_observer::CompletedTurnSettlementStatus::Completed
        } else {
            crate::git_observer::CompletedTurnSettlementStatus::Failed
        },
        "worker-reported termination must not project a successful turn"
    );
    assert_eq!(
        app.lock()
            .await
            .agents()
            .get_agent(&agent_id)
            .expect("remote agent should remain available")
            .state(),
        if already_settled {
            crate::agent::AgentState::Focused
        } else {
            crate::agent::AgentState::Error
        },
    );
    assert!(app
        .lock()
        .await
        .prompt_owner_active_prompt_for_agent(&session_id, &agent_id)
        .unwrap()
        .is_none());

    let _ = server_shutdown_tx.send(());
    server_task.await.expect("relay server task should join");
}

pub(super) async fn wait_for_home_remote_prompt_receipt(
    app: &Arc<Mutex<DaemonApp>>,
    session_id: &str,
    agent_id: &str,
    prompt_id: &str,
) -> crate::session::PromptQueueItem {
    for _ in 0..400 {
        let delivered_prompt = {
            let app = app.lock().await;
            let active_prompt = app
                .prompt_owner_active_prompt_for_agent_snapshot(session_id, agent_id)
                .expect("home active remote prompt should be readable");
            let active_worker_provider_run_id = app
                .agents()
                .get_agent(agent_id)
                .expect("home remote agent should remain available")
                .remote_execution()
                .and_then(|binding| binding.active_worker_provider_run_id.clone());
            active_prompt.filter(|prompt| {
                prompt.id() == prompt_id
                    && prompt.durable_delivery_phase()
                        == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                    && prompt.durable_delivery_provider_run_id()
                        == active_worker_provider_run_id.as_deref()
                    && active_worker_provider_run_id.is_some()
            })
        };
        if let Some(prompt) = delivered_prompt {
            return prompt;
        }
        sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "home prompt `{prompt_id}` did not receive its exact durable worker-run receipt for agent `{agent_id}`"
    );
}

#[test]
fn agents_can_be_spawned_on_a_remote_machine_and_cleaned_up() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack(
        "remote-agents-spawn-resize-cleanup",
        agents_can_be_spawned_on_a_remote_machine_and_cleaned_up_async,
    );
}

async fn agents_can_be_spawned_on_a_remote_machine_and_cleaned_up_async() {
    let _relay_test_guard = relay_client_test_guard().await;
    // The fixed worker ID gets a fresh key here; keep its pinned trust key private.
    let _test_home = RelayTestHome::new();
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
    config_worker.machine_name_for_tests = Some("builder-west".to_string());
    config_worker.relay_url = Some(format!("ws://{}:{}", addr.ip(), addr.port()));
    config_worker.relay_token = Some("secret".to_string());
    config_worker.relay_heartbeat_ms = 50;
    config_worker.accept_remote_leases = true;
    config_worker.provider_runtime_init_delay_ms = 1_000;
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

    let worker_kernels =
        relay_discovery::list_live_kernels_for_machine(&config_home, "builder-west")
            .await
            .expect("worker kernels should be discoverable");
    let provider = worker_kernels
        .first()
        .and_then(|kernel| {
            kernel
                .available_providers
                .iter()
                .find(|provider| provider.as_str() == "managed-dev-stub")
        })
        .cloned()
        .expect("worker should advertise managed-dev-stub");
    refresh_remote_inventory_projection_for_app_with_relay_state(&app_home)
        .await
        .expect("home remote inventory should refresh");

    let (session_id, home_tool_token) = {
        let mut app = app_home.lock().await;
        let (session, home_agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                "workspace-home",
                std::env::temp_dir().to_string_lossy(),
            ))
            .expect("home session should be created");
        let home_run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "native-tui-idle",
                )
                .with_agent_id(home_agent.id().to_string()),
            )
            .expect("the home agent's provider run should launch");
        let token = home_run
            .runtime_mcp_auth_token()
            .expect("the home agent's run should hold runtime tool auth")
            .to_string();
        (session.id().to_string(), token)
    };

    let remote_agent = {
        let mut app = app_home.lock().await;
        crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(&session_id, &provider)
                    .with_alias("remote-reviewer")
                    .with_model("default")
                    .with_effort("medium")
                    .with_kernel(&config_worker.daemon_id),
            )
            .expect("remote agent should spawn")
    };

    let remote_execution = remote_agent
        .remote_execution()
        .cloned()
        .expect("remote binding should be present");
    assert_eq!(remote_execution.worker_kernel_id, config_worker.daemon_id);
    assert_eq!(
        remote_execution.worker_machine_id,
        config_worker.host_machine_id
    );

    {
        let mut app = app_worker.lock().await;
        assert_eq!(RemoteLeaseRuntime::new(&mut app).execution_lease_count(), 1);
        assert_eq!(RemoteLeaseRuntime::new(&mut app).leased_agent_count(), 1);
        let worker_agents = app.agents().list_agents();
        assert_eq!(
            worker_agents
                .iter()
                .filter(|agent| agent.is_metaagent())
                .count(),
            0,
            "remote agents start regular until /meta activates temporary meta mode"
        );
    }

    let response = crate::transport::relay_client::send_peer_request_via_temporary_connection(
        &config_home,
        ClientTarget {
            daemon_id: Some(config_worker.daemon_id.clone()),
            daemon_alias: None,
        },
        RelayPeerRequest::UpdateLeasedAgentMetaMode {
            leased_agent_id: remote_execution.leased_agent_id.clone(),
            active: true,
        },
    )
    .await
    .expect("remote meta mode activation should be sent");
    assert!(matches!(
        response,
        RelayPeerResponse::LeasedAgentMetaModeUpdated { .. }
    ));

    {
        let app = app_worker.lock().await;
        let worker_agents = app.agents().list_agents();
        assert_eq!(
            worker_agents
                .iter()
                .filter(|agent| agent.is_metaagent())
                .count(),
            1,
            "remote meta mode update should activate the backing agent"
        );
    }

    let response = crate::transport::relay_client::send_peer_request_via_temporary_connection(
        &config_home,
        ClientTarget {
            daemon_id: Some(config_worker.daemon_id.clone()),
            daemon_alias: None,
        },
        RelayPeerRequest::UpdateLeasedAgentMetaMode {
            leased_agent_id: remote_execution.leased_agent_id.clone(),
            active: false,
        },
    )
    .await
    .expect("remote meta mode deactivation should be sent");
    assert!(matches!(
        response,
        RelayPeerResponse::LeasedAgentMetaModeUpdated { .. }
    ));

    {
        let app = app_worker.lock().await;
        let worker_agents = app.agents().list_agents();
        assert_eq!(
            worker_agents
                .iter()
                .filter(|agent| agent.is_metaagent())
                .count(),
            0,
            "remote meta mode deactivation should restore the backing agent"
        );
    }

    Box::pin(assert_remote_native_terminal_resize(
        &app_home,
        &app_worker,
        &session_id,
        &provider,
        &remote_agent,
    ))
    .await;
    Box::pin(assert_remote_room_terminal(
        &app_home,
        &session_id,
        &remote_agent,
    ))
    .await;
    Box::pin(assert_home_agent_tools_reach_worker_terminal(
        &app_home,
        &home_tool_token,
        &remote_agent,
    ))
    .await;

    Box::pin(assert_worker_provider_tools_act_as_the_home_agent(
        &app_home,
        &app_worker,
        &session_id,
        &remote_agent,
    ))
    .await;

    Box::pin(assert_ending_the_room_stops_worker_terminals(
        &app_home,
        &app_worker,
        &session_id,
        &remote_agent,
    ))
    .await;

    {
        let mut app = app_worker.lock().await;
        assert_eq!(RemoteLeaseRuntime::new(&mut app).execution_lease_count(), 0);
        assert_eq!(RemoteLeaseRuntime::new(&mut app).leased_agent_count(), 0);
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

async fn assert_remote_native_terminal_resize(
    app_home: &Arc<Mutex<DaemonApp>>,
    app_worker: &Arc<Mutex<DaemonApp>>,
    session_id: &str,
    provider: &str,
    remote_agent: &crate::agent::AgentInstance,
) {
    let home_router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(app_home), 8);
    let launch_request = LocalDaemonRequest::LaunchProviderRun(LaunchProviderRunRequest {
        session_id: session_id.to_string(),
        agent_id: Some(remote_agent.id().to_string()),
        adapter_key: crate::provider::adapter_key_for_provider(provider).to_string(),
        provider: provider.to_string(),
        account_profile: "default".to_string(),
        model: "default".to_string(),
        variant: None,
        structured_endpoint: None,
        provider_session_id: None,
        native_tui: true,
        native_checkpoint_binding: None,
    });
    let launch_command = KernelCommand::from_local_request(
        "launch-remote-native-resize",
        None,
        None,
        &launch_request,
    );
    let home_provider_run = match home_router
        .dispatch(launch_command, launch_request)
        .await
        .expect("remote native provider should launch")
    {
        LocalDaemonResponse::ProviderRunLaunched { provider_run } => provider_run,
        other => panic!("unexpected provider launch response: {other:?}"),
    };
    let worker_provider_run_id = {
        let app = app_home.lock().await;
        app.agents()
            .get_agent(remote_agent.id())
            .expect("remote agent should remain available")
            .remote_execution()
            .and_then(|binding| binding.active_worker_provider_run_id.clone())
            .expect("worker provider run should be projected")
    };
    {
        let app = app_worker.lock().await;
        let worker_run = app
            .providers()
            .get_run(&worker_provider_run_id)
            .expect("worker provider run should exist");
        assert_eq!(
            worker_run.state(),
            crate::provider::ProviderRunState::Starting,
            "remote native launch must return before slow provider initialization completes"
        );
    }
    let resize_request = LocalDaemonRequest::ResizeTerminal(ResizeTerminalRequest {
        session_id: session_id.to_string(),
        provider_run_id: Some(home_provider_run.id().to_string()),
        cols: 83,
        rows: 27,
    });
    let resize_command =
        KernelCommand::from_local_request("resize-remote-native", None, None, &resize_request);
    assert!(matches!(
        home_router
            .dispatch(resize_command, resize_request)
            .await
            .expect("remote native provider terminal should resize"),
        LocalDaemonResponse::TerminalResized {
            cols: 83,
            rows: 27,
            ..
        }
    ));
    let app = app_worker.lock().await;
    assert_eq!(app.pty().size(&worker_provider_run_id), Some((83, 27)));
}

/// A home agent's terminal tools reach a terminal hosted by a worker: the
/// list shows it with its host, and read, send and close take the host back.
async fn assert_home_agent_tools_reach_worker_terminal(
    app_home: &Arc<Mutex<DaemonApp>>,
    token: &str,
    remote_agent: &crate::agent::AgentInstance,
) {
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(app_home), 8);
    let host = remote_agent.id();
    let call = |tool: &'static str, arguments: serde_json::Value| {
        let router = router.clone();
        let token = token.to_string();
        async move {
            router
                .runtime_state()
                .dispatch_authenticated_runtime_tool_call(&token, tool, arguments)
                .await
                .unwrap_or_else(|error| panic!("{tool}: {error}"))
        }
    };
    let opened = call(
        "chariox.terminal_open",
        serde_json::json!({ "host_agent": host }),
    )
    .await;
    assert!(opened.ok, "{:?}", opened.payload);
    assert_eq!(opened.payload["terminal"]["host_agent"], host);
    let id = opened.payload["terminal"]["terminal_id"]
        .as_str()
        .expect("terminal id")
        .to_string();

    let listed = call("chariox.terminal_list", serde_json::json!({})).await;
    let listed = listed.payload["terminals"].as_array().expect("terminals");
    assert_eq!(
        listed
            .iter()
            .map(|terminal| (
                terminal["terminal_id"].as_str().unwrap(),
                terminal["host_agent"].as_str()
            ))
            .collect::<Vec<_>>(),
        vec![(id.as_str(), Some(host))],
        "the home agent's list shows the worker's terminal and its host"
    );

    let sent = call(
        "chariox.terminal_send",
        serde_json::json!({
            "terminal_id": id,
            "host_agent": host,
            "text": "echo tool-worker-$((6*7))",
            "enter": true,
        }),
    )
    .await;
    assert!(sent.ok, "{:?}", sent.payload);
    let waited = call(
        "chariox.terminal_wait",
        serde_json::json!({
            "terminal_id": id,
            "host_agent": host,
            "until": [{"text": "tool-worker-42"}],
            "after_offset": sent.payload["after_offset"],
            "timeout_seconds": 20,
        }),
    )
    .await;
    assert_eq!(
        waited.payload["still_running"], false,
        "{:?}",
        waited.payload
    );
    let read = call(
        "chariox.terminal_read",
        serde_json::json!({ "terminal_id": id, "host_agent": host }),
    )
    .await;
    assert!(read.payload["screen_text"]
        .as_str()
        .unwrap()
        .contains("tool-worker-42"));
    let closed = call(
        "chariox.terminal_close",
        serde_json::json!({ "terminal_id": id, "host_agent": host }),
    )
    .await;
    assert_eq!(closed.payload["closed"], true);
}

/// A provider that runs on the worker uses terminals as its home agent in
/// the home Room: it continues a program the home agent started, and it can
/// open a terminal on the home kernel, a machine of the home Room.
async fn assert_worker_provider_tools_act_as_the_home_agent(
    app_home: &Arc<Mutex<DaemonApp>>,
    app_worker: &Arc<Mutex<DaemonApp>>,
    session_id: &str,
    remote_agent: &crate::agent::AgentInstance,
) {
    use crate::local::{RoomTerminalOperation, RoomTerminalRequest, RoomTerminalResult};
    use base64::Engine as _;
    let (worker_token, home_agent_id) = {
        let home = app_home.lock().await;
        let worker_provider_run_id = home
            .agents()
            .get_agent(remote_agent.id())
            .expect("remote agent should remain available")
            .remote_execution()
            .and_then(|binding| binding.active_worker_provider_run_id.clone())
            .expect("worker provider run should be projected");
        let worker = app_worker.lock().await;
        let token = worker
            .providers()
            .get_run(&worker_provider_run_id)
            .expect("worker provider run should exist")
            .runtime_mcp_auth_token()
            .expect("the worker run should hold runtime tool auth")
            .to_string();
        let home_agent_id = home
            .agents()
            .list_agents()
            .into_iter()
            .find(|agent| agent.session_id() == session_id && agent.id() != remote_agent.id())
            .expect("the Room has its own home agent")
            .id()
            .to_string();
        (token, home_agent_id)
    };
    let home_router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(app_home), 8);
    let client = |operation| {
        let router = home_router.clone();
        let request = LocalDaemonRequest::RoomTerminal(RoomTerminalRequest {
            session_id: session_id.to_string(),
            acting_agent: Some(remote_agent.id().to_string()),
            host_agent: None,
            operation,
        });
        async move {
            let command = KernelCommand::from_local_request("room-terminal", None, None, &request);
            match router.dispatch(command, request).await {
                Ok(LocalDaemonResponse::RoomTerminal { result }) => result,
                other => panic!("unexpected terminal response: {other:?}"),
            }
        }
    };
    let worker_router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(app_worker), 8);
    let tool = |name: &'static str, arguments: serde_json::Value| {
        let router = worker_router.clone();
        let token = worker_token.clone();
        async move {
            router
                .runtime_state()
                .dispatch_authenticated_runtime_tool_call(&token, name, arguments)
                .await
                .unwrap_or_else(|error| panic!("{name}: {error}"))
        }
    };

    // The home agent starts `cat` on its worker; it now drives the terminal.
    let RoomTerminalResult::Opened { terminal } = client(RoomTerminalOperation::Open {
        cols: 90,
        rows: 24,
        title: None,
        command: None,
        stdin: None,
    })
    .await
    else {
        panic!("the home agent's terminal should open on the worker");
    };
    let id = terminal.terminal_id;
    client(RoomTerminalOperation::Input {
        terminal_id: id.clone(),
        data_base64: base64::engine::general_purpose::STANDARD
            .encode("printf 'CAT_%s\\n' READY; cat\r"),
    })
    .await;
    let ready = tool(
        "chariox.terminal_wait",
        serde_json::json!({
            "terminal_id": id,
            "until": [{"text": "CAT_READY"}],
            "timeout_seconds": 10,
        }),
    )
    .await;
    assert!(
        ready.ok,
        "terminal shell should reach `cat`: {:?}",
        ready.payload
    );

    // The same agent's tool call, authenticated by the worker's provider
    // token, continues that program instead of being a different driver.
    let sent = tool(
        "chariox.terminal_send",
        serde_json::json!({ "terminal_id": id, "text": "from-the-provider", "enter": true }),
    )
    .await;
    assert!(
        sent.ok,
        "the worker provider is the home agent that started `cat`: {:?}",
        sent.payload
    );
    let waited = tool(
        "chariox.terminal_wait",
        serde_json::json!({
            "terminal_id": id,
            "until": [{"text": "from-the-provider"}],
            "after_offset": sent.payload["after_offset"],
            "timeout_seconds": 20,
        }),
    )
    .await;
    assert_eq!(
        waited.payload["still_running"], false,
        "{:?}",
        waited.payload
    );
    let closed = tool(
        "chariox.terminal_close",
        serde_json::json!({ "terminal_id": id }),
    )
    .await;
    assert_eq!(closed.payload["closed"], true, "{:?}", closed.payload);

    // The home kernel is a machine of the home Room the provider can name.
    let opened = tool(
        "chariox.terminal_open",
        serde_json::json!({ "host_agent": home_agent_id }),
    )
    .await;
    assert!(opened.ok, "{:?}", opened.payload);
    assert!(
        opened.payload["terminal"]["host_agent"].is_null(),
        "a terminal on the home kernel names no worker: {:?}",
        opened.payload
    );
    let home_terminal = opened.payload["terminal"]["terminal_id"]
        .as_str()
        .expect("home terminal id")
        .to_string();
    let read = tool(
        "chariox.terminal_read",
        serde_json::json!({ "terminal_id": home_terminal, "host_agent": home_agent_id }),
    )
    .await;
    assert!(read.ok, "{:?}", read.payload);
    let closed = tool(
        "chariox.terminal_close",
        serde_json::json!({ "terminal_id": home_terminal, "host_agent": home_agent_id }),
    )
    .await;
    assert_eq!(closed.payload["closed"], true, "{:?}", closed.payload);

    // The Vault is the home owner's: a Vault fill by the worker's provider reaches
    // the home Vault as the home agent, whose Room names the credential.
    let fill = worker_router
        .runtime_state()
        .dispatch_authenticated_runtime_tool_call(
            &worker_token,
            "chariox.vault.write_file",
            serde_json::json!({
                "path": "vault-fill.txt",
                "template": "{{TOKEN}}",
                "values": {"TOKEN": "not-registered"},
            }),
        )
        .await
        .expect_err("the home Vault holds no such credential");
    assert!(
        fill.to_string()
            .contains("unknown credential `not-registered`"),
        "the fill must be answered by the home Vault, got: {fill}"
    );
    // Every tool that stores into the Vault or removes from it acts on the home Vault as the
    // home's agent for this leased run, the same as the fill above.
    let home_session_id = session_id;
    let binding = serde_json::json!({"target": {
        "kind": "command_environment", "name": "SLICE_TOKEN", "origin": "https://slice.example.com"
    }});
    let stored_by_home = |credential_id: &str, created_by_kind: &str| {
        let metadata = crate::credential::CharioxCredentialRegistry::user()
            .expect("the home Vault opens")
            .get(credential_id)
            .expect("the home Vault reads")
            .unwrap_or_else(|| panic!("the home Vault holds {credential_id}"))
            .metadata
            .expect("a stored entry carries its metadata");
        assert_eq!(metadata.created_by_kind.as_deref(), Some(created_by_kind));
        assert_eq!(
            metadata.created_by_id.as_deref(),
            Some(remote_agent.id()),
            "{credential_id} is the leased agent's at the home, not the worker's own agent"
        );
        assert_eq!(metadata.session_id.as_deref(), Some(home_session_id));
    };
    // The Vault the owner unlocked: nobody answers an unlock card in this test.
    let home_vault_path = app_home
        .lock()
        .await
        .config()
        .user_config
        .credential_vault
        .path
        .clone();
    // A capture on a leased worker whose env names an entry the home Vault does not hold is
    // refused by the home before it asks for an unlock: nobody answers a card here, so a capture
    // that reached the unlock would wait for one.
    let typo = tokio::time::timeout(
        Duration::from_secs(20),
        worker_router
            .runtime_state()
            .dispatch_authenticated_runtime_tool_call(
                &worker_token,
                "chariox.vault.capture_command",
                serde_json::json!({
                    "request_id": "slice-capture-env-typo",
                    "argv": ["/bin/true"],
                    "host": "slice.example.com",
                    "origin": "https://slice.example.com",
                    "env": {"TOKEN": "not-registered"},
                    "use_binding": binding,
                }),
            ),
    )
    .await
    .expect("an unknown env entry is refused without waiting for an unlock")
    .expect_err("the home Vault holds no such credential");
    assert!(
        typo.to_string()
            .contains("unknown credential `not-registered`"),
        "{typo}"
    );
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&home_vault_path)
            .expect("the home Vault status reads")
            .unlocked,
        "the refusal asked for no unlock"
    );
    // "Just this once": a capture that fails on the worker keeps that unlock, and its retry
    // stores under it; the Vault locks only after the store.
    crate::secret::unlock_chariox_encrypted_vault(
        home_vault_path.clone(),
        "remote agents vault passphrase",
        crate::secret::VaultUnlockLease::SingleUse,
    )
    .expect("the home Vault unlocks once");
    let failed = worker_router
        .runtime_state()
        .dispatch_authenticated_runtime_tool_call(
            &worker_token,
            "chariox.vault.capture_command",
            serde_json::json!({
                "request_id": "slice-capture-once",
                "argv": ["sh", "-c", "exit 3"],
                "host": "slice.example.com",
                "use_binding": binding,
            }),
        )
        .await
        .expect_err("the command fails");
    assert!(
        failed.to_string().contains("exited with code 3"),
        "{failed}"
    );
    let vault_unlocked = || {
        crate::secret::chariox_encrypted_vault_status(&home_vault_path)
            .expect("the home Vault status reads")
            .unlocked
    };
    assert!(
        vault_unlocked(),
        "a failed capture keeps the once-only unlock"
    );
    assert!(
        crate::secret::chariox_encrypted_vault_status(&home_vault_path)
            .expect("the home Vault status reads")
            .expires_at_ms
            .is_some_and(|until| until >= crate::session::unix_epoch_ms() + 4 * 60_000),
        "the kept unlock outlasts the retry's command"
    );
    let captured_once = tool(
        "chariox.vault.capture_command",
        serde_json::json!({
            "request_id": "slice-capture-once",
            "argv": ["printf", "slice-once-value"],
            "host": "slice.example.com",
            "use_binding": binding,
        }),
    )
    .await;
    assert!(captured_once.ok, "{:?}", captured_once.payload);
    stored_by_home(
        captured_once.payload["credential_id"]
            .as_str()
            .expect("captured handle"),
        "vault_capture",
    );
    assert!(
        !vault_unlocked(),
        "the once-only unlock ends with the store"
    );
    crate::secret::unlock_chariox_encrypted_vault(
        home_vault_path,
        "remote agents vault passphrase",
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("the home Vault unlocks");
    let (home_kernel_id, worker_kernel_id) = (
        app_home.lock().await.config().daemon_id.clone(),
        app_worker.lock().await.config().daemon_id.clone(),
    );
    Box::pin(assert_leased_privileged_run_is_fed_from_the_home_vault(
        &home_router,
        &worker_router,
        &worker_token,
        &home_kernel_id,
        &worker_kernel_id,
    ))
    .await;
    let generated = tool(
        "chariox.vault.generate",
        serde_json::json!({"request_id": "slice-generate", "origin": "https://slice.example.com"}),
    )
    .await;
    assert!(generated.ok, "{:?}", generated.payload);
    let generated_id = generated.payload["credential_id"]
        .as_str()
        .expect("generated handle")
        .to_string();
    stored_by_home(&generated_id, "vault_generate");
    let copied = tool(
        "chariox.vault.copy_for_use",
        serde_json::json!({
            "request_id": "slice-copy",
            "from": generated_id,
            "use_binding": {"target": {"kind": "site", "origin": "https://api.slice.example.com"}},
        }),
    )
    .await;
    assert!(copied.ok, "{:?}", copied.payload);
    let copied_id = copied.payload["credential_id"]
        .as_str()
        .expect("copied handle")
        .to_string();
    stored_by_home(&copied_id, "vault_copy");
    let captured = tool(
        "chariox.vault.capture_command",
        serde_json::json!({
            "request_id": "slice-capture",
            "argv": ["sh", "-c", "printf 'TOKEN=slice-captured-value' | tee slice-capture.env"],
            "host": "slice.example.com",
            "use_binding": binding,
            "extract": {"kind": "regex", "pattern": "^TOKEN=(.+)$", "group": 1},
        }),
    )
    .await;
    assert!(captured.ok, "{:?}", captured.payload);
    let captured_id = captured.payload["credential_id"]
        .as_str()
        .expect("captured handle")
        .to_string();
    stored_by_home(&captured_id, "vault_capture");
    let retried = tool(
        "chariox.vault.capture_command",
        serde_json::json!({
            "request_id": "slice-capture",
            "argv": ["sh", "-c", "exit 1"],
            "host": "slice.example.com",
            "use_binding": binding,
        }),
    )
    .await;
    assert_eq!(
        retried.payload["credential_id"], captured_id,
        "a retry names the entry the home already committed, without running again: {:?}",
        retried.payload
    );
    // A retry of a capture that ran with an existing entry returns what the home committed, even
    // after that entry is gone: nothing is validated against it, read or run again.
    let env_input = tool(
        "chariox.vault.capture_command",
        serde_json::json!({
            "request_id": "slice-env-input",
            "argv": ["printf", "slice-env-input-value"],
            "host": "slice.example.com",
            "use_binding": binding,
        }),
    )
    .await;
    assert!(env_input.ok, "{:?}", env_input.payload);
    let env_input_id = env_input.payload["credential_id"]
        .as_str()
        .expect("input handle")
        .to_string();
    let with_env = |argv: serde_json::Value| {
        serde_json::json!({
            "request_id": "slice-env-output",
            "argv": argv,
            "host": "slice.example.com",
            "origin": "https://slice.example.com",
            "env": {"SLICE_TOKEN": env_input_id},
            "use_binding": binding,
        })
    };
    let env_output = tool(
        "chariox.vault.capture_command",
        with_env(serde_json::json!([
            "sh",
            "-c",
            "printf 'derived-%s' \"$SLICE_TOKEN\""
        ])),
    )
    .await;
    assert!(env_output.ok, "{:?}", env_output.payload);
    let env_output_id = env_output.payload["credential_id"]
        .as_str()
        .expect("output handle")
        .to_string();
    let removed_input = tool(
        "chariox.vault.remove_capture",
        serde_json::json!({ "credential_id": env_input_id }),
    )
    .await;
    assert!(removed_input.ok, "{:?}", removed_input.payload);
    let env_retry = tool(
        "chariox.vault.capture_command",
        with_env(serde_json::json!(["sh", "-c", "exit 1"])),
    )
    .await;
    assert!(
        env_retry.ok && env_retry.payload["credential_id"] == env_output_id.as_str(),
        "the retry names the committed entry although its input is gone: {:?}",
        env_retry.payload
    );
    let from_file = tool(
        "chariox.vault.capture_file",
        serde_json::json!({
            "request_id": "slice-file",
            "path": "slice-capture.env",
            "host": "slice.example.com",
            "use_binding": binding,
            "extract": {"kind": "regex", "pattern": "^TOKEN=(.+)$", "group": 1},
            "replace_with_handle": true,
        }),
    )
    .await;
    assert!(from_file.ok, "{:?}", from_file.payload);
    let file_id = from_file.payload["credential_id"]
        .as_str()
        .expect("file handle")
        .to_string();
    stored_by_home(&file_id, "vault_capture");
    // Captures and Vault copies this agent made in this session can be removed; generated entries stay.
    for credential_id in [&captured_id, &file_id, &copied_id] {
        let removed = tool(
            "chariox.vault.remove_capture",
            serde_json::json!({ "credential_id": credential_id }),
        )
        .await;
        assert!(removed.ok, "{:?}", removed.payload);
        if credential_id == &copied_id {
            assert_eq!(removed.payload["protection_dropped"], false);
        }
        assert!(
            crate::credential::CharioxCredentialRegistry::user()
                .expect("the home Vault opens")
                .get(credential_id)
                .expect("the home Vault reads")
                .is_none(),
            "{credential_id} is gone from the home Vault"
        );
    }
    assert!(
        crate::credential::CharioxCredentialRegistry::user()
            .expect("the home Vault opens")
            .get(&generated_id)
            .expect("the home Vault reads")
            .is_some(),
        "source generated entry must remain untouched after removing its copy"
    );

    // A terminal the user opened on the home kernel names no worker. The
    // provider addresses it by asking for the home kernel, without naming
    // any home agent of the Room.
    let user_client = |operation| {
        let router = home_router.clone();
        let request = LocalDaemonRequest::RoomTerminal(RoomTerminalRequest {
            session_id: session_id.to_string(),
            acting_agent: None,
            host_agent: None,
            operation,
        });
        async move {
            let command = KernelCommand::from_local_request("room-terminal", None, None, &request);
            match router.dispatch(command, request).await {
                Ok(LocalDaemonResponse::RoomTerminal { result }) => result,
                other => panic!("unexpected terminal response: {other:?}"),
            }
        }
    };
    let RoomTerminalResult::Opened { terminal } = user_client(RoomTerminalOperation::Open {
        cols: 90,
        rows: 24,
        title: None,
        command: None,
        stdin: None,
    })
    .await
    else {
        panic!("the user's terminal should open on the home kernel");
    };
    let user_terminal = terminal.terminal_id;
    let listed = tool("chariox.terminal_list", serde_json::json!({})).await;
    assert!(
        listed.payload["terminals"]
            .as_array()
            .expect("terminals")
            .iter()
            .any(|terminal| terminal["terminal_id"] == user_terminal.as_str()
                && terminal["host_agent"].is_null()),
        "the provider's list shows the home terminal without a worker: {:?}",
        listed.payload
    );
    let home_only = tool(
        "chariox.terminal_list",
        serde_json::json!({ "home_kernel": true }),
    )
    .await;
    assert_eq!(
        home_only.payload["terminals"].as_array().map(Vec::len),
        Some(1),
        "{:?}",
        home_only.payload
    );
    let read = tool(
        "chariox.terminal_read",
        serde_json::json!({ "terminal_id": user_terminal, "home_kernel": true }),
    )
    .await;
    assert!(read.ok, "{:?}", read.payload);
    let sent = tool(
        "chariox.terminal_send",
        serde_json::json!({ "terminal_id": user_terminal, "text": "echo home-ok", "enter": true, "home_kernel": true }),
    )
    .await;
    assert!(sent.ok, "{:?}", sent.payload);
    assert!(
        worker_router
            .runtime_state()
            .dispatch_authenticated_runtime_tool_call(
                &worker_token,
                "chariox.terminal_read",
                serde_json::json!({
                    "terminal_id": user_terminal,
                    "host_agent": home_agent_id,
                    "home_kernel": true,
                }),
            )
            .await
            .is_err(),
        "a machine is named once"
    );
    user_client(RoomTerminalOperation::Close {
        terminal_id: user_terminal,
    })
    .await;
}

/// Row 575: the sudo password of a leased agent's privileged run comes from its home Vault.
/// An entry that Vault lacks is refused before sudo starts, with the home Vault and the next
/// steps named; an entry it holds for the worker machine runs the command there.
async fn assert_leased_privileged_run_is_fed_from_the_home_vault(
    home_router: &crate::runtime::router::CommandRouter,
    worker_router: &crate::runtime::router::CommandRouter,
    worker_token: &str,
    home_kernel_id: &str,
    worker_kernel_id: &str,
) {
    use std::os::unix::fs::PermissionsExt as _;
    const PASSWORD: &str = "pw-5c4d3e2f1a0b-leased-sudo-canary";
    // Stands in for the setuid program: it records that it started, reads the password from
    // stdin the way `sudo -S` does, and runs the command.
    let sudo_dir = crate::test_temp_dir::TestTempDir::new("leased-privileged-run");
    let started = sudo_dir.join("started");
    let sudo = sudo_dir.join("sudo");
    std::fs::write(
        &sudo,
        format!(
            "#!/bin/sh\n: > '{}'\nIFS= read -r typed\n[ \"$typed\" = '{PASSWORD}' ] || exit 1\nshift 5\nexec \"$@\"\n",
            started.display()
        ),
    )
    .expect("the fake sudo is written");
    std::fs::set_permissions(&sudo, std::fs::Permissions::from_mode(0o755))
        .expect("the fake sudo is executable");
    std::env::set_var(
        "PATH",
        format!(
            "{}:{}",
            sudo_dir.display(),
            std::env::var("PATH").unwrap_or_default()
        ),
    );
    let run = |arguments: serde_json::Value| async move {
        worker_router
            .runtime_state()
            .dispatch_authenticated_runtime_tool_call(
                worker_token,
                "chariox.privileged.run",
                arguments,
            )
            .await
    };
    // The whole refusal: it says where the agent's Vault is and what to do next, and nothing
    // of what the worker's own Vault holds.
    let refusal = format!(
        "entry_not_in_home_vault: this agent's Vault is the Vault of its home kernel ({home_kernel_id}), which has no entry `sudo-of-the-worker`. To run a privileged command on {worker_kernel_id} from this Room, the owner adds a Machine login entry for {worker_kernel_id} to {home_kernel_id}'s Vault and you retry; or run from a Room homed on {worker_kernel_id} to use {worker_kernel_id}'s own Vault."
    );
    for machine in [None, Some("this"), Some(worker_kernel_id)] {
        let mut arguments =
            serde_json::json!({"credential_id": "sudo-of-the-worker", "argv": ["/bin/true"]});
        if let Some(machine) = machine {
            arguments["machine"] = machine.into();
        }
        let refused = run(arguments)
            .await
            .expect_err("the home Vault holds no such entry")
            .to_string();
        assert!(
            refused.ends_with(&refusal),
            "machine={machine:?}: {refused}"
        );
        assert!(
            !started.exists(),
            "machine={machine:?}: sudo starts for no refused run"
        );
    }

    // The owner's step of that refusal: a Machine login entry in the home Vault for the worker machine.
    let create_request =
        crate::local::LocalDaemonRequest::OwnerVault(crate::local::OwnerVaultRequest::Create {
            name: "leased-sudo-entry".into(),
            kind: "Machine login".into(),
            use_binding: crate::config::VaultUseBinding {
                target: crate::config::VaultUseTarget::MachineLogin {
                    kernel_id: worker_kernel_id.into(),
                },
                value_kind: crate::config::VaultValueKind::Secret,
                extra_targets: Vec::new(),
            },
            value: crate::local::VaultPassphrase::new(PASSWORD),
        });
    let mut create_command = crate::runtime::command::KernelCommand::from_local_request(
        "owner-leased-sudo",
        None,
        None,
        &create_request,
    );
    create_command.caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
    let created = home_router
        .dispatch(create_command, create_request)
        .await
        .expect("the home Vault stores the worker machine's Machine login entry");
    let crate::local::LocalDaemonResponse::OwnerVault {
        result: crate::local::OwnerVaultResult::Saved { id: entry },
    } = created
    else {
        panic!("expected OwnerVaultResult::Saved, got {created:?}");
    };
    let ran = run(serde_json::json!({
        "credential_id": entry,
        "argv": ["/bin/sh", "-c", "echo ran-on-the-worker"],
    }))
    .await
    .expect("the home Vault feeds sudo on the worker");
    assert_eq!(
        ran.payload,
        serde_json::json!({"status": "exited", "exit_code": 0, "stdout": "ran-on-the-worker\n",
            "stderr": "", "machine": worker_kernel_id, "ran_as": "root", "truncated": false})
    );
    assert!(started.exists(), "sudo ran with the home Vault's value");
    assert!(!ran.payload.to_string().contains(PASSWORD));
}

/// Ending the Room stops the terminals its agents' workers host and releases
/// their leases, so nothing keeps running there.
async fn assert_ending_the_room_stops_worker_terminals(
    app_home: &Arc<Mutex<DaemonApp>>,
    app_worker: &Arc<Mutex<DaemonApp>>,
    session_id: &str,
    remote_agent: &crate::agent::AgentInstance,
) {
    use crate::local::{RoomTerminalOperation, RoomTerminalRequest, RoomTerminalResult};
    let leased_agent_id = remote_agent
        .remote_execution()
        .expect("agent is leased to a worker")
        .leased_agent_id
        .clone();
    let backing_session_id = {
        let mut app = app_worker.lock().await;
        RemoteLeaseRuntime::new(&mut app)
            .leased_agent_snapshot_for_test(&leased_agent_id)
            .expect("worker leased agent should exist")
            .backing_session_id
    };
    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(app_home), 8);
    let request = LocalDaemonRequest::RoomTerminal(RoomTerminalRequest {
        session_id: session_id.to_string(),
        acting_agent: Some(remote_agent.id().to_string()),
        host_agent: None,
        operation: RoomTerminalOperation::Open {
            cols: 80,
            rows: 24,
            title: None,
            command: Some(vec!["sleep".to_string(), "300".to_string()]),
            stdin: None,
        },
    });
    let command = KernelCommand::from_local_request("room-terminal", None, None, &request);
    match router.dispatch(command, request).await {
        Ok(LocalDaemonResponse::RoomTerminal {
            result: RoomTerminalResult::Opened { .. },
        }) => {}
        other => panic!("a long-running worker terminal should open: {other:?}"),
    }
    let worker_terminals = || async {
        app_worker
            .lock()
            .await
            .room_terminals()
            .list(&backing_session_id)
            .len()
    };
    assert_eq!(worker_terminals().await, 1, "the worker hosts the terminal");

    let request = LocalDaemonRequest::EndSession(crate::local::EndSessionRequest {
        session_id: session_id.to_string(),
    });
    let command = KernelCommand::from_local_request("end-room", None, None, &request);
    router
        .dispatch(command, request)
        .await
        .expect("the Room should end");
    for _ in 0..50 {
        if worker_terminals().await == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(
        worker_terminals().await,
        0,
        "ending the Room leaves no terminal running on the worker"
    );
}

/// A Room terminal for an agent leased to a worker runs on the worker, over
/// the relay, and never on the home kernel.
async fn assert_remote_room_terminal(
    app_home: &Arc<Mutex<DaemonApp>>,
    session_id: &str,
    remote_agent: &crate::agent::AgentInstance,
) {
    use crate::local::{RoomTerminalOperation, RoomTerminalRequest, RoomTerminalResult};
    use base64::Engine as _;
    let home_router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(app_home), 8);
    let call = |acting_agent: Option<&str>, host_agent: Option<&str>, operation| {
        let router = home_router.clone();
        let request = LocalDaemonRequest::RoomTerminal(RoomTerminalRequest {
            session_id: session_id.to_string(),
            acting_agent: acting_agent.map(str::to_string),
            host_agent: host_agent.map(str::to_string),
            operation,
        });
        async move {
            let command = KernelCommand::from_local_request("room-terminal", None, None, &request);
            match router.dispatch(command, request).await {
                Ok(LocalDaemonResponse::RoomTerminal { result }) => result,
                other => panic!("unexpected terminal response: {other:?}"),
            }
        }
    };
    let agent = Some(remote_agent.id());
    let RoomTerminalResult::Opened { terminal } = call(
        agent,
        None,
        RoomTerminalOperation::Open {
            cols: 90,
            rows: 24,
            title: None,
            command: None,
            stdin: None,
        },
    )
    .await
    else {
        panic!("terminal should open on the worker");
    };
    assert_eq!(
        terminal.host_agent.as_deref(),
        agent,
        "an opened worker terminal names the agent that hosts it"
    );
    let id = terminal.terminal_id;
    let typed = call(
        agent,
        None,
        RoomTerminalOperation::Input {
            terminal_id: id.clone(),
            data_base64: base64::engine::general_purpose::STANDARD
                .encode("echo remote-$((6*7)); pwd\r"),
        },
    )
    .await;
    assert!(matches!(typed, RoomTerminalResult::Input { input } if input.accepted));
    let mut screen = String::new();
    for _ in 0..100 {
        if let RoomTerminalResult::Snapshot { snapshot } = call(
            agent,
            None,
            RoomTerminalOperation::Snapshot {
                terminal_id: id.clone(),
            },
        )
        .await
        {
            screen = snapshot.screen_text;
        }
        if screen.contains("remote-42") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        screen.contains("remote-42"),
        "worker terminal output: {screen}"
    );
    let RoomTerminalResult::Output { output } = call(
        None,
        agent,
        RoomTerminalOperation::ReadOutput {
            terminal_id: id.clone(),
            after_offset: 0,
            wait_ms: 0,
        },
    )
    .await
    else {
        panic!("worker output expected")
    };
    assert_eq!(output.terminal.host_agent.as_deref(), agent);
    let RoomTerminalResult::Waited { waited } = call(
        None,
        output.terminal.host_agent.as_deref(),
        RoomTerminalOperation::Wait {
            terminal_id: id.clone(),
            watches: vec![crate::room_terminal::RoomTerminalWatch::OutputContains {
                text: "remote-42".into(),
            }],
            after_offset: Some(0),
            timeout_ms: 100,
        },
    )
    .await
    else {
        panic!("worker wait expected")
    };
    assert_eq!(waited.terminal.host_agent.as_deref(), agent);
    assert!(matches!(
        call(
            None,
            waited.terminal.host_agent.as_deref(),
            RoomTerminalOperation::Snapshot {
                terminal_id: id.clone()
            }
        )
        .await,
        RoomTerminalResult::Snapshot { .. }
    ));
    let RoomTerminalResult::Listed { terminals, .. } =
        call(None, None, RoomTerminalOperation::List).await
    else {
        panic!("a list answers with terminals");
    };
    assert_eq!(
        terminals
            .iter()
            .map(|terminal| (
                terminal.terminal_id.as_str(),
                terminal.host_agent.as_deref()
            ))
            .collect::<Vec<_>>(),
        vec![(id.as_str(), agent)],
        "the Room-wide list shows the worker's terminal and names the agent that hosts it; \
         the home kernel holds none"
    );
    assert!(matches!(
        call(None, agent, RoomTerminalOperation::List).await,
        RoomTerminalResult::Listed { terminals, .. } if terminals.len() == 1
    ));
    assert!(matches!(
        call(
            agent,
            None,
            RoomTerminalOperation::Close { terminal_id: id }
        )
        .await,
        RoomTerminalResult::Closed
    ));
}

#[test]
fn remote_machine_agents_execute_prompts_through_the_home_session() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("remote-agents-execute-prompts", || {
        remote_machine_agents_execute_prompts_through_the_home_session_async(
            false, false, false, false, false, false, false,
        )
    });
}

// MP-08 / MP-10: the new native RPC still uses the ordinary home/leased seam.
#[test]
fn mp08_mp10_native_active_steering_reaches_the_leased_worker_without_queueing() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("native-active-steer-remote", || {
        remote_machine_agents_execute_prompts_through_the_home_session_async(
            false, false, false, false, false, false, true,
        )
    });
}

#[test]
fn mp08_mp10_native_active_steering_rejects_a_reply_after_home_target_completion() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("native-active-steer-stale-remote", || {
        remote_machine_agents_execute_prompts_through_the_home_session_async(
            false, true, false, true, false, false, true,
        )
    });
}

#[test]
fn remote_agent_message_steers_live_worker_without_a_user_queue() {
    crate::test_support::isolated_env_test!();
    // Fixed worker IDs must not retain the previous fixture's generated trust key.
    for _ in 0..2 {
        run_async_with_large_test_stack("remote-agent-direct-message", || {
            remote_machine_agents_execute_prompts_through_the_home_session_async(
                true, false, false, false, false, false, false,
            )
        });
    }
}

#[test]
fn remote_agent_message_steer_keeps_home_app_lock_available_while_worker_reply_waits() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("remote-agent-message-home-lock", || {
        remote_machine_agents_execute_prompts_through_the_home_session_async(
            true, true, false, false, false, false, false,
        )
    });
}

#[test]
fn remote_agent_message_reply_after_target_completion_does_not_commit_stale_steer() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("remote-agent-message-stale-reply", || {
        remote_machine_agents_execute_prompts_through_the_home_session_async(
            true, true, false, true, false, false, false,
        )
    });
}

#[test]
fn remote_queued_prompt_steer_reserves_queue_head_and_keeps_home_lock_available_while_worker_reply_waits(
) {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("remote-queued-steer-home-lock", || {
        remote_machine_agents_execute_prompts_through_the_home_session_async(
            false, false, true, false, false, false, false,
        )
    });
}

#[test]
fn failed_remote_queued_prompt_steer_advances_after_concurrent_completion() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("remote-queued-steer-failed-advance", || {
        remote_machine_agents_execute_prompts_through_the_home_session_async(
            false, false, true, false, true, false, false,
        )
    });
}

#[test]
fn ambiguous_remote_queued_steer_reply_reconciles_exact_receipt_without_replay() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack("remote-queued-steer-uncertain", || {
        remote_machine_agents_execute_prompts_through_the_home_session_async(
            false, false, true, false, false, true, false,
        )
    });
}

async fn remote_machine_agents_execute_prompts_through_the_home_session_async(
    direct_message_only: bool,
    hold_agent_message_reply: bool,
    hold_queued_prompt_reply: bool,
    finish_target_before_direct_reply: bool,
    fail_queued_prompt_reply: bool,
    lose_queued_prompt_reply: bool,
    active_native_steer: bool,
) {
    let _relay_test_guard = relay_client_test_guard().await;
    let _test_home = RelayTestHome::new();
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
    config_home.daemon_id = if direct_message_only {
        "daemon-home-direct-message"
    } else {
        "daemon-home"
    }
    .to_string();
    config_home.host_machine_id = "machine-home".to_string();
    config_home.relay_url = Some(format!("ws://{}:{}", addr.ip(), addr.port()));
    config_home.relay_token = Some("secret".to_string());
    config_home.relay_heartbeat_ms = 50;
    let mut config_worker = DaemonConfig::for_tests();
    config_worker.daemon_id = if direct_message_only {
        "daemon-worker-direct-message"
    } else {
        "daemon-worker"
    }
    .to_string();
    config_worker.host_machine_id = "machine-worker".to_string();
    config_worker.machine_name_for_tests = Some("builder-west".to_string());
    config_worker.relay_url = Some(format!("ws://{}:{}", addr.ip(), addr.port()));
    config_worker.relay_token = Some("secret".to_string());
    config_worker.relay_heartbeat_ms = 50;
    config_worker.accept_remote_leases = true;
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

    wait_for_daemon_registration(registry.clone(), &config_worker.daemon_id).await;

    let provider = relay_discovery::list_live_kernels_for_machine(&config_home, "builder-west")
        .await
        .expect("worker kernels should be discoverable")
        .first()
        .and_then(|kernel| {
            kernel
                .available_providers
                .iter()
                .find(|provider| provider.as_str() == "managed-dev-stub")
        })
        .cloned()
        .expect("worker should advertise managed-dev-stub");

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
    wait_for_daemon_registration(registry.clone(), &config_home.daemon_id).await;
    refresh_remote_inventory_projection_for_app_with_relay_state(&app_home)
        .await
        .expect("home remote inventory should refresh");

    let (session_id, attachment_id, steering_attachment_id, local_provider_run_id) = {
        let mut app_home = app_home.lock().await;
        let (session, local_agent) = crate::app::KernelSessionService::new(&mut app_home)
            .create_session(CreateSessionRequest::new(
                "workspace-home",
                std::env::temp_dir().to_string_lossy(),
            ))
            .expect("home session should be created");
        let local_provider_run = app_home
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "native-tui-idle",
                )
                .with_agent_id(local_agent.id().to_string()),
            )
            .expect("home provider should launch to force a cross-kernel run-id collision");
        let attachment = crate::app::KernelSessionService::new(&mut app_home)
            .attach(AttachRequest::new(
                session.id(),
                "home-client",
                ClientCapabilityLevel::InteractiveStructured,
            ))
            .expect("home attachment should attach");
        let steering_attachment = crate::app::KernelSessionService::new(&mut app_home)
            .attach(AttachRequest::new(
                session.id(),
                "home-steering-client",
                ClientCapabilityLevel::InteractiveStructured,
            ))
            .expect("home steering attachment should attach");
        (
            session.id().to_string(),
            attachment.id().to_string(),
            steering_attachment.id().to_string(),
            local_provider_run.id().to_string(),
        )
    };

    let remote_agent_id = {
        let mut app_home = app_home.lock().await;
        crate::app::KernelSessionService::new(&mut app_home)
            .spawn_agent(
                CreateAgentRequest::new(&session_id, &provider)
                    .with_alias("remote-reviewer")
                    .with_model("native-tui-idle")
                    .with_effort("medium")
                    .with_kernel(&config_worker.daemon_id),
            )
            .expect("remote agent should spawn")
            .id()
            .to_string()
    };

    let leased_agent_id = app_home
        .lock()
        .await
        .agents()
        .get_agent(&remote_agent_id)
        .expect("remote agent should still exist")
        .remote_execution()
        .expect("remote binding should still exist")
        .leased_agent_id
        .clone();
    assert_eq!(
        state_worker
            .read()
            .await
            .peer_public_key(&config_home.daemon_id)
            .as_deref(),
        Some(config_home.relay_public_key.as_str()),
        "worker should retain the authenticated home key for projection events"
    );

    let _ = server_shutdown_tx.send(());
    server_task.await.expect("relay accept loop should stop");

    let router = Arc::new(
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app_home), 1),
    );
    let prompt_request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
        session_id: session_id.clone(),
        attachment_id: attachment_id.clone(),
        target_agent_id: Some(remote_agent_id.clone()),
        prompt: "remote prompt over home session\n".to_string(),
        attachments: Vec::new(),
    });
    let prompt_command = KernelCommand::from_local_request(
        "command-remote-persistent-prompt",
        None,
        None,
        &prompt_request,
    );
    let prompt_response = router
        .dispatch(prompt_command, prompt_request)
        .await
        .expect("remote prompt should submit while new relay connections are unavailable");
    assert!(matches!(
        prompt_response,
        LocalDaemonResponse::PromptSubmitted {
            outcome: crate::session::PromptSubmissionOutcome::Started { .. },
            ..
        }
    ));

    let mut worker_received_prompt = false;
    for _ in 0..1200 {
        worker_received_prompt = {
            let mut app = app_worker.lock().await;
            let leased_agent = RemoteLeaseRuntime::new(&mut app)
                .leased_agent_snapshot_for_test(&leased_agent_id)
                .expect("worker leased agent should remain available");
            leased_agent.active_home_prompt_id.as_deref() == Some("prompt-1")
                && app
                    .prompt_owner_queued_prompt_count_for_agent(
                        &leased_agent.backing_session_id,
                        &leased_agent.backing_agent_id,
                    )
                    .expect("worker queue count should load")
                    == 0
        };
        if worker_received_prompt {
            break;
        }
        sleep(Duration::from_millis(25)).await;
    }

    let listener = server
        .bind_listener()
        .await
        .expect("relay listener should restart");
    let (server_shutdown_tx, server_shutdown_rx) = oneshot::channel::<()>();
    let server_task = {
        let server = Arc::clone(&server);
        tokio::spawn(async move {
            server
                .run_listener_until(listener, async {
                    let _ = server_shutdown_rx.await;
                })
                .await
                .expect("relay server should resume accepting connections");
        })
    };
    assert!(
        worker_received_prompt,
        "remote prompt must reuse the persistent relay lane when new relay connections are unavailable"
    );

    let mut home_provider_running = false;
    for _ in 0..400 {
        home_provider_running = {
            let app = app_home.lock().await;
            let worker_acknowledged = app
                .agents()
                .get_agent(&remote_agent_id)
                .expect("remote agent should remain available")
                .remote_execution()
                .and_then(|remote| remote.active_worker_provider_run_id.as_deref())
                .is_some();
            let projected_running = app
                .provider_run_projection_store()
                .get_for_agent(&session_id, &remote_agent_id)
                .is_some_and(|run| run.state() == crate::provider::ProviderRunState::Running);
            worker_acknowledged && projected_running
        };
        if home_provider_running {
            break;
        }
        sleep(Duration::from_millis(25)).await;
    }
    let home_projection_debug = {
        let app = app_home.lock().await;
        (
            app.agents()
                .get_agent(&remote_agent_id)
                .ok()
                .and_then(|agent| {
                    agent
                        .remote_execution()
                        .and_then(|remote| remote.active_worker_provider_run_id.clone())
                }),
            app.provider_run_projection_store()
                .get_for_agent(&session_id, &remote_agent_id)
                .map(|run| (run.id().to_string(), run.state())),
        )
    };
    assert!(
        home_provider_running,
        "home agent must project the running worker provider run before follow-up steering: {home_projection_debug:?}"
    );
    let (worker_provider_run_id, projected_provider_run_id) = {
        let app = app_home.lock().await;
        let worker_provider_run_id = app
            .agents()
            .get_agent(&remote_agent_id)
            .expect("remote agent should remain available")
            .remote_execution()
            .and_then(|remote| remote.active_worker_provider_run_id.clone())
            .expect("worker provider run should remain projected");
        let projected_provider_run_id = app
            .provider_run_projection_store()
            .get_for_agent(&session_id, &remote_agent_id)
            .expect("remote projected provider run should exist")
            .id()
            .to_string();
        (worker_provider_run_id, projected_provider_run_id)
    };
    assert_eq!(
        worker_provider_run_id, local_provider_run_id,
        "the regression requires raw provider-run IDs to collide across kernels"
    );
    assert_ne!(projected_provider_run_id, local_provider_run_id);

    if active_native_steer {
        let request = |expected: &str| {
            LocalDaemonRequest::SteerActivePrompt(crate::local::SteerActivePromptRequest {
                session_id: session_id.clone(),
                attachment_id: steering_attachment_id.clone(),
                target_agent_id: remote_agent_id.clone(),
                expected_active_prompt_id: expected.into(),
                require_exact_turn: true,
                prompt: "MP08_MP10_NATIVE_ACTIVE_STEER".into(),
                attachments: vec![],
            })
        };
        let kernel = app_home.lock().await.config().daemon_id.clone();
        router
            .runtime_state()
            .outside_part_request(
                "outside-coordinator",
                true,
                Some(crate::session::DEFAULT_LOCAL_USER_ID),
                &LocalDaemonRequest::SubscribeEvents(crate::local::SubscribeEventsRequest {
                    targets: vec![crate::local::EventTarget {
                        kernel,
                        session_id: session_id.clone(),
                        agent_id: Some(remote_agent_id.clone()),
                    }],
                    sources: Vec::new(),
                    like: None,
                }),
            )
            .unwrap();
        let steer_ids = || {
            router
                .runtime_state()
                .outside_store()
                .outside_list("outside-coordinator", None, 100)
                .unwrap()
                .unwrap()
                .events
                .into_iter()
                .filter_map(|event| match event.value {
                    crate::local::OutsideEventValue::Steer { steer_id } => Some(steer_id),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let bad = request("old-home-prompt");
        let command = KernelCommand::from_local_request("stale-native-steer", None, None, &bad);
        assert!(router.dispatch(command, bad).await.is_err());
        assert!(steer_ids().is_empty(), "a refused steer publishes nothing");
        let request = request("prompt-1");
        let command =
            KernelCommand::from_local_request("native-active-steer", None, None, &request);
        let response = if hold_agent_message_reply {
            let pending = registry.read().await.pending_request_count();
            let worker_guard = app_worker.lock().await;
            let dispatch_router = Arc::clone(&router);
            let task =
                tokio::spawn(async move { dispatch_router.dispatch(command, request).await });
            timeout(Duration::from_secs(2), async {
                while registry.read().await.pending_request_count() <= pending {
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("native steer should use the leased relay request");
            {
                let mut home = timeout(Duration::from_secs(2), app_home.lock())
                    .await
                    .expect("home app lock stays available");
                home.prompt_owner_complete_active_prompt_only(&session_id, &remote_agent_id)
                    .unwrap();
            }
            drop(worker_guard);
            task.await.unwrap()
        } else {
            router.dispatch(command, request).await
        };
        if finish_target_before_direct_reply {
            assert!(
                response.is_err(),
                "a late receipt must not commit to the settled home turn"
            );
            assert!(
                steer_ids().is_empty(),
                "a rejected receipt publishes nothing"
            );
        } else {
            let LocalDaemonResponse::ActivePromptSteered { steer_id, .. } = response.unwrap()
            else {
                panic!("native steer must be accepted");
            };
            assert_eq!(steer_ids(), vec![steer_id]);
            timeout(Duration::from_secs(3), async {
                loop {
                    let count = app_worker
                        .lock()
                        .await
                        .terminal()
                        .input_records()
                        .iter()
                        .filter(|r| {
                            String::from_utf8_lossy(&r.bytes)
                                .contains("MP08_MP10_NATIVE_ACTIVE_STEER")
                        })
                        .count();
                    if count > 0 {
                        assert_eq!(count, 1);
                        break;
                    }
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("managed worker must receive native steering");
        }
        {
            let mut home = app_home.lock().await;
            assert_eq!(
                home.prompt_owner_queued_prompt_count_for_agent(&session_id, &remote_agent_id)
                    .unwrap(),
                0
            );
            let echoes = home
                .terminal()
                .output_records()
                .iter()
                .filter(|r| {
                    r.kind == crate::terminal::TerminalOutputKind::PromptEcho
                        && String::from_utf8_lossy(&r.bytes)
                            .contains("MP08_MP10_NATIVE_ACTIVE_STEER")
                })
                .cloned()
                .collect::<Vec<_>>();
            if finish_target_before_direct_reply {
                assert!(echoes.is_empty());
            } else {
                assert_eq!(echoes.len(), 1);
                assert_eq!(echoes[0].provider_run_id, projected_provider_run_id);
                assert_eq!(
                    echoes[0].agent_id.as_deref(),
                    Some(remote_agent_id.as_str())
                );
                assert_eq!(
                    home.prompt_owner_active_prompt_for_agent(&session_id, &remote_agent_id)
                        .unwrap()
                        .unwrap()
                        .id(),
                    "prompt-1"
                );
            }
        }
        let _ = shutdown_home_tx.send(true);
        let _ = shutdown_worker_tx.send(true);
        connector_home.await.unwrap();
        connector_worker.await.unwrap();
        let _ = server_shutdown_tx.send(());
        server_task.await.unwrap();
        return;
    }

    if direct_message_only {
        let sender_prompt_id = {
            let mut app = app_home.lock().await;
            let sender_id = app
                .providers()
                .get_run(&local_provider_run_id)
                .expect("home sender run should remain available")
                .agent_instance_id()
                .expect("home sender run should have an agent")
                .to_string();
            let sender_prompt = crate::session::PromptQueueItem::new(
                app.sessions_mut().reserve_prompt_id(),
                &attachment_id,
                &sender_id,
                "sender task",
                crate::session::PromptStatus::Queued,
            );
            let crate::session::PromptSubmissionOutcome::Started { prompt } = app
                .prompt_owner_submit_prepared_prompt(&session_id, sender_prompt, false)
                .expect("home sender turn should start")
            else {
                panic!("home sender turn must start");
            };
            prompt.id().to_string()
        };
        let sender_token = app_home
            .lock()
            .await
            .providers()
            .get_run(&local_provider_run_id)
            .expect("home sender provider run should remain available")
            .runtime_mcp_auth_token()
            .expect("home sender should have runtime MCP auth")
            .to_string();
        let direct_message_args = serde_json::json!({
            "agent": remote_agent_id,
            "message": "REMOTE_AGENT_MESSAGE_DIRECT",
            "origin_prompt_id": sender_prompt_id,
            "idempotency_key": "remote-direct-message",
        });
        let direct_message = if hold_agent_message_reply {
            let pending_before = registry.read().await.pending_request_count();
            // Keep the worker from producing a reply until the relay has recorded the steer.
            let worker_app_guard = app_worker.lock().await;
            let dispatch_router = Arc::clone(&router);
            let dispatch_sender_token = sender_token.clone();
            let dispatch_args = direct_message_args.clone();
            let dispatch = tokio::spawn(async move {
                dispatch_router
                    .runtime_state()
                    .dispatch_authenticated_runtime_tool_call(
                        &dispatch_sender_token,
                        crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                        dispatch_args,
                    )
                    .await
            });
            let relay_reply_is_waiting = tokio::time::timeout(Duration::from_secs(2), async {
                loop {
                    if registry.read().await.pending_request_count() > pending_before {
                        break;
                    }
                    sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .is_ok();
            let mut home_app_lock_available = false;
            for _ in 0..20 {
                if let Ok(guard) = app_home.try_lock() {
                    home_app_lock_available = true;
                    drop(guard);
                }
                sleep(Duration::from_millis(10)).await;
            }
            if finish_target_before_direct_reply {
                let mut home = app_home
                    .try_lock()
                    .expect("the home lock should be free while the worker reply is held");
                home.prompt_owner_complete_active_prompt_only(&session_id, &remote_agent_id)
                    .expect("target turn should complete before the steer reply");
                assert!(home
                    .prompt_owner_active_prompt_for_agent(&session_id, &remote_agent_id)
                    .expect("home active prompt should load")
                    .is_none());
            }
            drop(worker_app_guard);
            let direct_message_result = dispatch
                .await
                .expect("agent message dispatch task should join");
            assert!(
                relay_reply_is_waiting,
                "fake relay should have a routed agent-message request pending while the worker is paused"
            );
            assert!(
                home_app_lock_available,
                "home DaemonApp lock must remain available while the remote worker reply is pending"
            );
            if finish_target_before_direct_reply {
                assert!(
                    !direct_message_result.as_ref().is_ok_and(|result| result.ok),
                    "a reply for a completed target turn must not commit as a current steer"
                );
                let home = app_home.lock().await;
                assert!(!home.terminal().output_records().iter().any(|record| {
                    record.kind == crate::terminal::TerminalOutputKind::PromptEcho
                        && String::from_utf8_lossy(&record.bytes)
                            .contains("REMOTE_AGENT_MESSAGE_DIRECT")
                }));
                assert!(!home
                    .operational_history_store()
                    .load_session_events(&session_id, Some(&remote_agent_id))
                    .expect("home history should load")
                    .iter()
                    .any(|event| event.content.as_deref().is_some_and(|content| {
                        content.contains("REMOTE_AGENT_MESSAGE_DIRECT")
                    })));
                drop(home);
                let _ = shutdown_home_tx.send(true);
                let _ = shutdown_worker_tx.send(true);
                connector_home.await.expect("home connector should join");
                connector_worker
                    .await
                    .expect("worker connector should join");
                let _ = server_shutdown_tx.send(());
                server_task.await.expect("server task should join");
                return;
            }
            direct_message_result.expect("agent message should steer to the leased worker")
        } else {
            router
                .runtime_state()
                .dispatch_authenticated_runtime_tool_call(
                    &sender_token,
                    crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                    direct_message_args.clone(),
                )
                .await
                .expect("agent message should steer to the leased worker")
        };
        assert!(direct_message.ok, "{:?}", direct_message.payload);
        assert_eq!(direct_message.payload["status"], "steered");
        assert_eq!(
            app_home
                .lock()
                .await
                .prompt_owner_queued_prompt_count_for_agent(&session_id, &remote_agent_id)
                .expect("home prompt queue should load"),
            0,
            "remote agent messages must not become queued user prompts"
        );
        let repeated_message = router
            .runtime_state()
            .dispatch_authenticated_runtime_tool_call(
                &sender_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                direct_message_args,
            )
            .await
            .expect("idempotent agent message retry should replay");
        assert_eq!(
            repeated_message.payload["prompt_id"],
            direct_message.payload["prompt_id"]
        );
        let mut direct_delivery_count = 0;
        for _ in 0..80 {
            direct_delivery_count = app_worker
                .lock()
                .await
                .terminal()
                .input_records()
                .iter()
                .filter(|record| {
                    String::from_utf8_lossy(&record.bytes).contains("REMOTE_AGENT_MESSAGE_DIRECT")
                })
                .count();
            if direct_delivery_count > 0 {
                break;
            }
            sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(
            direct_delivery_count, 1,
            "leased worker must receive one direct message"
        );
        let direct_echoes = app_home
            .lock()
            .await
            .terminal()
            .output_records()
            .iter()
            .filter(|record| {
                record.kind == crate::terminal::TerminalOutputKind::PromptEcho
                    && String::from_utf8_lossy(&record.bytes)
                        .contains("REMOTE_AGENT_MESSAGE_DIRECT")
            })
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(direct_echoes.len(), 1, "direct message should echo once");
        assert_eq!(
            direct_echoes[0].provider_run_id, projected_provider_run_id,
            "the echo must identify the home-projected leased run, not the colliding local run"
        );
        assert_eq!(
            direct_echoes[0].agent_id.as_deref(),
            Some(remote_agent_id.as_str())
        );
        let _ = shutdown_home_tx.send(true);
        let _ = shutdown_worker_tx.send(true);
        connector_home.await.expect("home connector should join");
        connector_worker
            .await
            .expect("worker connector should join");
        let _ = server_shutdown_tx.send(());
        server_task.await.expect("server task should join");
        return;
    }

    {
        let mut app = app_worker.lock().await;
        let leased_agent = RemoteLeaseRuntime::new(&mut app)
            .leased_agent_snapshot_for_test(&leased_agent_id)
            .expect("worker leased agent should exist");
        let backing_active = app
            .prompt_owner_active_prompt_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("worker active prompt should load");
        assert_eq!(
            leased_agent.active_home_prompt_id.as_deref(),
            Some("prompt-1"),
            "worker backing active prompt: {backing_active:?}"
        );
        assert_eq!(
            app.prompt_owner_queued_prompt_count_for_agent(
                &leased_agent.backing_session_id,
                &leased_agent.backing_agent_id,
            )
            .expect("worker queue count should load"),
            0,
            "provider launch promotion must not leave a duplicate queued prompt"
        );
    }

    let queued_prompt_id = match app_home
        .lock()
        .await
        .submit_prompt(
            &session_id,
            &attachment_id,
            Some(&remote_agent_id),
            "REMOTE_QUEUE_STEER_DELIVERY\n",
            Vec::new(),
        )
        .expect("second remote prompt should queue")
    {
        crate::session::PromptSubmissionOutcome::Queued { prompt, .. } => prompt.id().to_string(),
        other => panic!("unexpected queued prompt outcome: {other:?}"),
    };
    let request = LocalDaemonRequest::SteerQueuedPrompt(crate::local::SteerQueuedPromptRequest {
        session_id: session_id.clone(),
        attachment_id: steering_attachment_id,
        target_agent_id: remote_agent_id.clone(),
        prompt_id: queued_prompt_id.clone(),
    });
    let command =
        KernelCommand::from_local_request("command-remote-queued-steer", None, None, &request);
    let response = if hold_queued_prompt_reply {
        let pending_before = registry.read().await.pending_request_count();
        let mut worker_app_guard = app_worker.lock().await;
        if lose_queued_prompt_reply {
            state_worker
                .write()
                .await
                .test_lose_next_leased_steer_response();
        }
        let dispatch_router = Arc::clone(&router);
        let dispatch =
            tokio::spawn(async move { dispatch_router.dispatch(command, request).await });
        let relay_reply_is_waiting = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if registry.read().await.pending_request_count() > pending_before {
                    break;
                }
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .is_ok();
        let home_app_guard = tokio::time::timeout(Duration::from_secs(2), app_home.lock())
            .await
            .ok();
        let home_app_lock_available = home_app_guard.is_some();
        let mut queue_advance_deferred = false;
        if let Some(mut app) = home_app_guard.filter(|_| relay_reply_is_waiting) {
            let queue_head = app
                .prompt_owner_peek_next_queued_prompt(&session_id, &remote_agent_id)
                .expect("home queue head should load");
            assert!(
                queue_head.is_none(),
                "ordinary queue peeks must hide the reserved head while its relay reply is pending"
            );
            assert_eq!(
                app.prompt_owner_queued_prompt_count_for_agent(&session_id, &remote_agent_id)
                    .expect("home queued prompt count should load"),
                1,
                "the reserved prompt must remain queued until the relay response commits"
            );
            app.prompt_owner_complete_active_prompt_only(&session_id, &remote_agent_id)
                .expect("the active turn should be able to complete while steer reply waits");
            let completion_path_activation = app
                .prompt_owner_activate_next_queued_prompt_for_dispatch(
                    &session_id,
                    &remote_agent_id,
                    Some(&queued_prompt_id),
                )
                .expect("remote completion activation should inspect the reserved queue head");
            queue_advance_deferred = completion_path_activation.is_none();
            let next = crate::app::KernelAgentService::new(&mut app)
                .admit_next_queued_remote_prompt(&session_id, &remote_agent_id, None)
                .expect("ordinary completion advancement should inspect the queue");
            queue_advance_deferred &= next.is_none();
            if lose_queued_prompt_reply {
                let snapshot = app
                    .sessions()
                    .get_session(&session_id)
                    .expect("home session should snapshot while worker receipt is pending");
                let queued = snapshot
                    .queued_prompts_for_agent(&remote_agent_id)
                    .and_then(|prompts| prompts.front())
                    .expect("uncertain steer must remain in the home queue");
                let uncertainty = queued
                    .remote_steer_outcome_uncertainty()
                    .expect("send intent must be uncertain before the relay response arrives");
                assert_eq!(queued.id(), queued_prompt_id);
                assert_eq!(uncertainty.0, "prompt-1");
                assert_eq!(
                    uncertainty.1.as_deref(),
                    Some(worker_provider_run_id.as_str())
                );

                let durable = crate::durable_prompt_state::DurablePromptStateEventPayload::capture(
                    &snapshot,
                    &remote_agent_id,
                    &crate::runtime::prompt_state::PromptStateOwner::default(),
                );
                let encoded = serde_json::to_vec(&durable)
                    .expect("pre-send uncertainty should serialize into durable prompt state");
                let mut restored = serde_json::from_slice::<
                    crate::durable_prompt_state::DurablePromptStateEventPayload,
                >(&encoded)
                .expect("pre-send durable prompt state should deserialize");
                restored.restore_private_states();
                let restored_prompt = restored
                    .queued_prompts
                    .front()
                    .expect("pre-send durable state must retain the exact queued prompt");
                assert_eq!(restored_prompt.id(), queued_prompt_id);
                assert_eq!(
                    restored_prompt.remote_steer_outcome_uncertainty(),
                    Some(uncertainty),
                    "durable state must identify the worker run before any reply can be lost"
                );
                let public_session = serde_json::to_vec(&snapshot)
                    .expect("home prompt state should serialize for restart");
                let mut restarted_session =
                    serde_json::from_slice::<crate::session::RuntimeSession>(&public_session)
                        .expect("home prompt state should deserialize for restart");
                restarted_session.restore_durable_prompt_private_states(&durable.private_states);
                let restarted_prompt_owner =
                    crate::runtime::prompt_state::PromptStateOwner::default();
                assert!(
                    restarted_prompt_owner
                        .peek_next_queued_prompt(&restarted_session, &remote_agent_id)
                        .is_none(),
                    "restart must not promote an uncertain queued steer"
                );
                assert!(restarted_prompt_owner
                    .activate_next_queued_prompt_for_dispatch(
                        &restarted_session,
                        &remote_agent_id,
                        Some(&queued_prompt_id),
                    )
                    .expect("restored uncertain queue should remain fail closed")
                    .is_none());
            }
        }
        let _projection_pause = if fail_queued_prompt_reply {
            Some(
                RemoteLeaseRuntime::new(&mut worker_app_guard)
                    .hold_leased_runtime_projection_for_test(&leased_agent_id),
            )
        } else {
            None
        };
        if fail_queued_prompt_reply {
            assert!(
                relay_reply_is_waiting,
                "the worker request must be held before injecting its rejection"
            );
            let leased_agent = RemoteLeaseRuntime::new(&mut worker_app_guard)
                .leased_agent_snapshot_for_test(&leased_agent_id)
                .expect("worker leased agent should remain available");
            worker_app_guard
                .providers_mut()
                .terminate_run_provider_only(
                    &leased_agent.backing_session_id,
                    &worker_provider_run_id,
                )
                .expect("the held worker run should terminate for explicit rejection");
            assert_eq!(
                worker_app_guard
                    .providers()
                    .get_run(&worker_provider_run_id)
                    .expect("terminated worker run should remain recorded")
                    .state(),
                crate::provider::ProviderRunState::Ended
            );
        }
        drop(worker_app_guard);
        let dispatch_result = dispatch
            .await
            .expect("queued steer dispatch task should join");
        assert!(
            relay_reply_is_waiting,
            "worker reply should be held by its app lock"
        );
        assert!(
            home_app_lock_available,
            "home app lock must remain available during the relay round trip"
        );
        assert!(
            queue_advance_deferred,
            "ordinary completion must leave the reserved queued prompt for the steer reply"
        );
        if fail_queued_prompt_reply {
            // The turn it was meant for is over and the message goes out next: no refusal.
            match dispatch_result {
                Ok(LocalDaemonResponse::QueuedPromptSteered { prompt, .. }) => {
                    assert_eq!(prompt.id(), queued_prompt_id)
                }
                other => panic!("the press is accepted, got {other:?}"),
            }
            // MP-08/MP-10: rejection advances home admission synchronously,
            // but worker delivery runs in another task. Wait on its
            // session changes instead of racing a two-second polling budget
            // against provider replacement on a two-core runner.
            let worker_sessions = app_worker
                .lock()
                .await
                .session_state_projection_store()
                .clone();
            let worker_queue_count = tokio::time::timeout(Duration::from_secs(30), async {
                loop {
                    let sequence = worker_sessions.change_sequence();
                    let mut worker = app_worker.lock().await;
                    let leased_agent = RemoteLeaseRuntime::new(&mut worker)
                        .leased_agent_snapshot_for_test(&leased_agent_id)
                        .expect("worker leased agent should remain available");
                    let count = worker
                        .prompt_owner_queued_prompt_count_for_agent(
                            &leased_agent.backing_session_id,
                            &leased_agent.backing_agent_id,
                        )
                        .expect("worker prompt queue should load");
                    if count != 0 {
                        break count;
                    }
                    drop(worker);
                    worker_sessions.wait_for_change_after(sequence).await;
                }
            })
            .await
            .expect("ordinary worker admission must publish a session change");
            assert_eq!(
                worker_queue_count, 1,
                "the rejected steer must be admitted once as an ordinary worker prompt"
            );
            let (active_prompt, queued_count) = {
                let mut app = app_home.lock().await;
                let active = app
                    .prompt_owner_active_prompt_for_agent(&session_id, &remote_agent_id)
                    .expect("home active prompt should load");
                let queued = app
                    .prompt_owner_queued_prompt_count_for_agent(&session_id, &remote_agent_id)
                    .expect("home prompt queue should load");
                (active, queued)
            };
            let active_prompt = active_prompt.expect("ordinary queue advancement should start");
            assert_eq!(active_prompt.prompt(), "REMOTE_QUEUE_STEER_DELIVERY\n");
            assert_eq!(
                active_prompt.id(),
                queued_prompt_id,
                "promotion must retain the admitted active-turn identity"
            );
            assert_eq!(active_prompt.pending_prompt_id(), None);
            assert_eq!(
                queued_count, 0,
                "the head must be removed from the queue once"
            );
            let steer_deliveries = app_worker
                .lock()
                .await
                .terminal()
                .input_records()
                .into_iter()
                .filter(|record| {
                    String::from_utf8_lossy(&record.bytes).contains("REMOTE_QUEUE_STEER_DELIVERY")
                })
                .count();
            assert_eq!(
                steer_deliveries, 0,
                "a rejected steer must not also be recorded as a steer delivery"
            );
            let _ = shutdown_home_tx.send(true);
            let _ = shutdown_worker_tx.send(true);
            connector_home.await.expect("home connector should join");
            connector_worker
                .await
                .expect("worker connector should join");
            let _ = server_shutdown_tx.send(());
            server_task.await.expect("server task should join");
            return;
        }
        if lose_queued_prompt_reply {
            let error = dispatch_result.expect_err("the worker's receipt was lost");
            assert!(
                matches!(
                    &error,
                    DaemonError::RemoteQueuedSteerUnconfirmed { held: true, .. }
                ),
                "a lost reply holds the exact queued prompt until the worker's receipt: {error:?}"
            );
            assert_plain_waiting_words(&error);

            let mut worker_deliveries = 0;
            for _ in 0..80 {
                worker_deliveries = app_worker
                    .lock()
                    .await
                    .terminal()
                    .input_records()
                    .into_iter()
                    .filter(|record| {
                        String::from_utf8_lossy(&record.bytes)
                            .contains("REMOTE_QUEUE_STEER_DELIVERY")
                    })
                    .count();
                if worker_deliveries == 1 {
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
            assert_eq!(
                worker_deliveries, 1,
                "the worker must accept the steer before its response payload is lost"
            );

            let steering_merge_key = crate::history::steering_prompt_merge_key(&queued_prompt_id);
            let mut reconciled = false;
            for _ in 0..240 {
                let (queued, active, matching_history) = {
                    let home = app_home.lock().await;
                    let snapshot = home
                        .sessions()
                        .get_session(&session_id)
                        .expect("home session should remain available");
                    let queued = snapshot
                        .queued_prompts_for_agent(&remote_agent_id)
                        .is_some_and(|prompts| {
                            prompts.iter().any(|prompt| prompt.id() == queued_prompt_id)
                        });
                    let active = snapshot.active_prompt_for_agent(&remote_agent_id).is_some();
                    let matching_history = home
                        .operational_history_store()
                        .load_session_events(&session_id, Some(&remote_agent_id))
                        .expect("home history should load")
                        .into_iter()
                        .filter(|event| {
                            event
                                .metadata
                                .get("merge_key")
                                .and_then(serde_json::Value::as_str)
                                == Some(steering_merge_key.as_str())
                        })
                        .count();
                    (queued, active, matching_history)
                };
                if !queued && !active && matching_history == 1 {
                    reconciled = true;
                    break;
                }
                sleep(Duration::from_millis(25)).await;
            }
            assert!(
                reconciled,
                "the exact accepted worker receipt should remove only its queue item and merge one history event"
            );
            let (queued, active, history) = {
                let home = app_home.lock().await;
                let snapshot = home
                    .sessions()
                    .get_session(&session_id)
                    .expect("reconciled home session should snapshot");
                let queued = snapshot
                    .queued_prompts_for_agent(&remote_agent_id)
                    .is_some_and(|prompts| {
                        prompts.iter().any(|prompt| prompt.id() == queued_prompt_id)
                    });
                let active = snapshot.active_prompt_for_agent(&remote_agent_id).is_some();
                let history = home
                    .operational_history_store()
                    .load_session_events(&session_id, Some(&remote_agent_id))
                    .expect("reconciled history should load")
                    .into_iter()
                    .filter(|event| {
                        event
                            .metadata
                            .get("merge_key")
                            .and_then(serde_json::Value::as_str)
                            == Some(steering_merge_key.as_str())
                    })
                    .collect::<Vec<_>>();
                (queued, active, history)
            };
            assert!(
                !queued,
                "receipt reconciliation must settle the exact queued ID"
            );
            assert!(
                !active,
                "accepted steer reconciliation must not promote a second prompt"
            );
            assert_eq!(
                history.len(),
                1,
                "history reconciliation must be idempotent"
            );
            assert_eq!(
                history[0].provider_run_id.as_deref(),
                Some(projected_provider_run_id.as_str()),
                "reconciled history must identify the exact worker run projection"
            );
            let worker_steer_deliveries = app_worker
                .lock()
                .await
                .terminal()
                .input_records()
                .into_iter()
                .filter(|record| {
                    String::from_utf8_lossy(&record.bytes).contains("REMOTE_QUEUE_STEER_DELIVERY")
                })
                .count();
            assert_eq!(
                worker_steer_deliveries, 1,
                "receipt recovery must never resend the steer"
            );
            let _ = shutdown_home_tx.send(true);
            let _ = shutdown_worker_tx.send(true);
            connector_home.await.expect("home connector should join");
            connector_worker
                .await
                .expect("worker connector should join");
            let _ = server_shutdown_tx.send(());
            server_task.await.expect("server task should join");
            return;
        }
        dispatch_result.expect("remote queued prompt should steer through the worker")
    } else {
        router
            .dispatch(command, request)
            .await
            .expect("remote queued prompt should steer through the worker")
    };
    let LocalDaemonResponse::QueuedPromptSteered {
        prompt,
        session_id: receipt_session_id,
    } = response
    else {
        panic!("unexpected remote queued prompt steer response");
    };
    assert_eq!(receipt_session_id, session_id);
    let session = router
        .runtime_state()
        .session_snapshot(&session_id)
        .await
        .unwrap();
    assert_eq!(prompt.id(), queued_prompt_id);
    assert!(session
        .queued_prompts_for_agent(&remote_agent_id)
        .is_none_or(|prompts| prompts.is_empty()));
    if hold_queued_prompt_reply {
        assert!(
            session.active_prompt_for_agent(&remote_agent_id).is_none(),
            "completion should remain settled while the exact queued prompt is steered"
        );
        let worker_steer_deliveries = app_worker
            .lock()
            .await
            .terminal()
            .input_records()
            .into_iter()
            .filter(|record| {
                String::from_utf8_lossy(&record.bytes).contains("REMOTE_QUEUE_STEER_DELIVERY")
            })
            .count();
        assert_eq!(worker_steer_deliveries, 1);
        let _ = shutdown_home_tx.send(true);
        let _ = shutdown_worker_tx.send(true);
        connector_home.await.expect("home connector should join");
        connector_worker
            .await
            .expect("worker connector should join");
        let _ = server_shutdown_tx.send(());
        server_task.await.expect("server task should join");
        return;
    }
    assert_eq!(
        session
            .active_prompt_for_agent(&remote_agent_id)
            .map(|prompt| prompt.prompt()),
        Some("remote prompt over home session\n")
    );
    let worker_steer_deliveries = app_worker
        .lock()
        .await
        .terminal()
        .input_records()
        .into_iter()
        .filter(|record| {
            String::from_utf8_lossy(&record.bytes).contains("REMOTE_QUEUE_STEER_DELIVERY")
        })
        .count();
    assert_eq!(worker_steer_deliveries, 1);
    let browser_steering_echo = app_home
        .lock()
        .await
        .terminal_mut()
        .drain_output_records(&session_id, &attachment_id)
        .into_iter()
        .find(|record| {
            String::from_utf8_lossy(&record.bytes).contains("REMOTE_QUEUE_STEER_DELIVERY")
        })
        .expect("queued steering should echo to the prompt source attachment");
    assert_eq!(
        browser_steering_echo.agent_id.as_deref(),
        Some(remote_agent_id.as_str()),
        "remote steering echoes must stay scoped to the target agent"
    );
    let steering_merge_key = crate::history::steering_prompt_merge_key(&queued_prompt_id);
    let steering_history = app_home
        .lock()
        .await
        .operational_history_store()
        .load_session_events(&session_id, Some(&remote_agent_id))
        .expect("remote steering history should load")
        .into_iter()
        .filter(|event| {
            event
                .metadata
                .get("merge_key")
                .and_then(serde_json::Value::as_str)
                == Some(steering_merge_key.as_str())
        })
        .collect::<Vec<_>>();
    assert_eq!(
        steering_history.len(),
        1,
        "successful remote steering must persist one canonical history event"
    );
    assert_eq!(
        steering_history[0].provider_run_id.as_deref(),
        Some(projected_provider_run_id.as_str()),
        "home history must reference the namespaced remote projection, not a colliding local run"
    );
    assert!(steering_history[0]
        .content
        .as_deref()
        .is_some_and(|content| content.contains("REMOTE_QUEUE_STEER_DELIVERY")));

    let queued_request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
        session_id: session_id.clone(),
        attachment_id: attachment_id.clone(),
        target_agent_id: Some(remote_agent_id.clone()),
        prompt: "REMOTE_QUEUE_COMPLETION_DELIVERY\n".to_string(),
        attachments: Vec::new(),
    });
    let queued_command = KernelCommand::from_local_request(
        "command-remote-completion-queue",
        None,
        None,
        &queued_request,
    );
    assert!(matches!(
        router
            .dispatch(queued_command, queued_request)
            .await
            .unwrap(),
        LocalDaemonResponse::PromptSubmitted {
            outcome: crate::session::PromptSubmissionOutcome::Queued { .. },
            ..
        }
    ));
    let complete_request =
        LocalDaemonRequest::CompletePrompt(crate::local::CompletePromptRequest {
            session_id: session_id.clone(),
        });
    let complete_command = KernelCommand::from_local_request(
        "command-remote-completion-promote",
        None,
        None,
        &complete_request,
    );
    let response = router
        .dispatch(complete_command, complete_request)
        .await
        .expect("remote completion must promote the queued prompt through the runtime");
    let LocalDaemonResponse::PromptCompleted { completion, .. } = response else {
        panic!("unexpected remote completion response");
    };
    assert_eq!(completion.completed.target_agent_id(), remote_agent_id);
    let promoted = completion
        .started_next
        .expect("queued prompt must be promoted");
    // Completion promotes the prompt before its background dispatch has a worker receipt.
    wait_for_home_remote_prompt_receipt(&app_home, &session_id, &remote_agent_id, promoted.id())
        .await;
    let state = router
        .runtime_state()
        .session_snapshot(&session_id)
        .await
        .unwrap();
    let active = state.active_prompt_for_agent(&remote_agent_id).unwrap();
    assert_eq!(active.id(), promoted.id());
    assert_eq!(active.prompt(), "REMOTE_QUEUE_COMPLETION_DELIVERY\n");
    let promoted_echoes = app_home
        .lock()
        .await
        .terminal()
        .output_records()
        .iter()
        .filter(|record| {
            record.kind == crate::terminal::TerminalOutputKind::PromptEcho
                && String::from_utf8_lossy(&record.bytes)
                    .contains("REMOTE_QUEUE_COMPLETION_DELIVERY")
        })
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(promoted_echoes.len(), 1, "promoted prompt should echo once");
    assert_eq!(
        promoted_echoes[0].provider_run_id, projected_provider_run_id,
        "the promoted echo must identify the home-projected leased run"
    );
    let mut home = app_home.lock().await;
    let confirmed_run = home
        .agents()
        .get_agent(&remote_agent_id)
        .unwrap()
        .remote_execution()
        .unwrap()
        .active_worker_provider_run_id
        .clone();
    assert_eq!(
        confirmed_run.as_deref(),
        Some(worker_provider_run_id.as_str()),
        "queue promotion must retain the acknowledged worker run so managed output is accepted"
    );
    let active = home
        .prompt_owner_active_prompt_for_agent(&session_id, &remote_agent_id)
        .unwrap()
        .expect("promoted prompt must remain active");
    assert_eq!(active.id(), promoted.id());
    assert_eq!(
        active.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Delivered),
        "acknowledged queue promotion must be durable as delivered"
    );
    drop(home);

    let worker_run = app_worker
        .lock()
        .await
        .providers()
        .get_run(&worker_provider_run_id)
        .expect("acknowledged worker run must exist");
    let event = RelayPeerEvent::LeasedRuntimeProjection {
        home_session_id: session_id.clone(),
        home_agent_id: remote_agent_id.clone(),
        provider_run_id: worker_provider_run_id.clone(),
        provider_run: Some(worker_run),
        prompts: Vec::new(),
        output_chunks: vec![crate::transport::relay_peer::RelayProjectedOutputChunk {
            kind: crate::terminal::TerminalOutputKind::ProviderOutput,
            merge_key: Some("promoted-worker-result".into()),
            bytes: b"PROMOTED_WORKER_RESULT".to_vec(),
        }],
        notices: Vec::new(),
        completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
            model_usage: Vec::new(),
            background_notifications: Vec::new(),
            failure: None,
            message_id: "promoted-worker-completion".into(),
            completed_at_ms: crate::session::unix_epoch_ms(),
            home_prompt_id: Some(promoted.id().to_string()),
            provider_termination: None,
        }],
    };
    let encrypted = relay_crypto::encrypt_payload_for_peer(
        &config_worker.relay_private_key,
        &config_home.relay_public_key,
        &serde_json::to_vec(&event).unwrap(),
    )
    .unwrap();
    handle_daemon_peer_event(
        &router,
        &state_home,
        &config_worker.daemon_id,
        None,
        encrypted,
    )
    .await
    .expect("acknowledged managed worker output must project to the home");
    let mut home = app_home.lock().await;
    let output = home
        .terminal_mut()
        .drain_output_records(&session_id, &attachment_id);
    assert!(
        output
            .iter()
            .any(|record| record.bytes == b"PROMOTED_WORKER_RESULT"
                && record.agent_id.as_deref() == Some(remote_agent_id.as_str())),
        "promoted managed output must reach the home attachment"
    );
    assert!(
        home.prompt_owner_active_prompt_for_agent(&session_id, &remote_agent_id)
            .unwrap()
            .is_none(),
        "promoted prompt must settle from its worker completion"
    );
    drop(home);

    let _ = shutdown_home_tx.send(true);
    let _ = shutdown_worker_tx.send(true);
    connector_home.await.expect("home connector should join");
    connector_worker
        .await
        .expect("worker connector should join");
    let _ = server_shutdown_tx.send(());
    server_task.await.expect("server task should join");
}
#[test]
fn remote_machine_agents_materialize_file_attachments_on_the_worker() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack(
        "remote-machine-agent-attachment-materialization",
        remote_machine_agents_materialize_file_attachments_on_the_worker_async,
    );
}

async fn remote_machine_agents_materialize_file_attachments_on_the_worker_async() {
    let _relay_test_guard = relay_client_test_guard().await;
    // The fixed worker ID gets a fresh key here; keep its pinned trust key private.
    let _test_home = RelayTestHome::new();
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
    let mut config_worker = DaemonConfig::for_tests();
    config_worker.daemon_id = "daemon-worker".to_string();
    config_worker.host_machine_id = "machine-worker".to_string();
    config_worker.machine_name_for_tests = Some("builder-west".to_string());
    config_worker.relay_url = Some(format!("ws://{}:{}", addr.ip(), addr.port()));
    config_worker.relay_token = Some("secret".to_string());
    config_worker.relay_heartbeat_ms = 50;
    config_worker.accept_remote_leases = true;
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

    wait_for_daemon_registration(registry.clone(), &config_worker.daemon_id).await;

    let provider = relay_discovery::list_live_kernels_for_machine(&config_home, "builder-west")
        .await
        .expect("worker kernels should be discoverable")
        .first()
        .and_then(|kernel| {
            kernel
                .available_providers
                .iter()
                .find(|provider| provider.as_str() == "managed-dev-stub")
        })
        .cloned()
        .expect("worker should advertise managed-dev-stub");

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
    wait_for_daemon_registration(registry.clone(), &config_home.daemon_id).await;
    refresh_remote_inventory_projection_for_app_with_relay_state(&app_home)
        .await
        .expect("home remote inventory should refresh");
    let (session_id, attachment_id, remote_agent_id, remote_leased_agent_id) = {
        let mut app_home = app_home.lock().await;
        let (session, _) = crate::app::KernelSessionService::new(&mut app_home)
            .create_session(CreateSessionRequest::new("workspace-home", "worktree-home"))
            .expect("home session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app_home)
            .attach(AttachRequest::new(
                session.id(),
                "home-client",
                ClientCapabilityLevel::InteractiveStructured,
            ))
            .expect("home attachment should attach");
        let remote_agent = crate::app::KernelSessionService::new(&mut app_home)
            .spawn_agent(
                CreateAgentRequest::new(session.id(), &provider)
                    .with_alias("remote-reviewer")
                    .with_kernel(&config_worker.daemon_id),
            )
            .expect("remote agent should spawn");
        let leased_agent_id = remote_agent
            .remote_execution()
            .expect("remote binding should exist")
            .leased_agent_id
            .clone();
        (
            session.id().to_string(),
            attachment.id().to_string(),
            remote_agent.id().to_string(),
            leased_agent_id,
        )
    };

    let source_path = std::env::temp_dir().join(format!(
        "chariox-remote-attachment-{}.txt",
        crate::session::unix_epoch_ms()
    ));
    std::fs::write(&source_path, b"remote attachment body")
        .expect("source attachment should be written");

    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app_home), 1);
    let submit_request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
        session_id: session_id.clone(),
        attachment_id: attachment_id.clone(),
        target_agent_id: Some(remote_agent_id.clone()),
        prompt: "prompt with attachment\n".to_string(),
        attachments: vec![crate::session::PromptAttachment::new(
            format!("file://{}", source_path.display()),
            "text/plain",
            Some("note.txt".to_string()),
        )],
    });
    let submit_command = KernelCommand::from_local_request(
        "remote-machine-agent-attachment-submit",
        None,
        None,
        &submit_request,
    );
    let LocalDaemonResponse::PromptSubmitted { outcome, .. } = router
        .dispatch(submit_command, submit_request)
        .await
        .expect("remote prompt should submit through the public kernel runtime")
    else {
        panic!("public remote attachment submission should return prompt state");
    };
    assert!(matches!(
        &outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    let crate::session::PromptSubmissionOutcome::Started { prompt } = &outcome else {
        panic!("remote attachment prompt should start");
    };
    let _delivered_prompt =
        wait_for_home_remote_prompt_receipt(&app_home, &session_id, &remote_agent_id, prompt.id())
            .await;

    let worker_attachments = wait_for_leased_agent_active_prompt_attachments(
        app_worker.clone(),
        &remote_leased_agent_id,
    )
    .await;
    assert_eq!(worker_attachments.len(), 1);
    let materialized = &worker_attachments[0];
    assert_eq!(materialized.filename(), Some("note.txt"));
    assert_eq!(materialized.mime(), "text/plain");
    assert!(materialized.url().starts_with("file://"));
    assert_ne!(
        materialized.url(),
        format!("file://{}", source_path.display())
    );
    let worker_path = materialized.url().trim_start_matches("file://");
    let worker_bytes = std::fs::read(worker_path).expect("worker attachment should exist");
    assert_eq!(worker_bytes, b"remote attachment body");
    let attachment_root = {
        let mut app = app_worker.lock().await;
        let leased = RemoteLeaseRuntime::new(&mut app)
            .leased_agent_snapshot_for_test(&remote_leased_agent_id)
            .expect("the worker should hold the leased agent");
        crate::runtime::agent_actor::prompt_attachment_materialization::inline_prompt_attachment_root(
            &leased.backing_session_id,
            &leased.backing_agent_id,
        )
    };
    assert!(
        std::path::Path::new(worker_path).starts_with(&attachment_root),
        "leased files must be inside the provider attachment bind"
    );

    let _ = std::fs::remove_file(&source_path);
    let _ = std::fs::remove_file(worker_path);
    let _ = shutdown_home_tx.send(true);
    let _ = shutdown_worker_tx.send(true);
    connector_home.await.expect("home connector should join");
    connector_worker
        .await
        .expect("worker connector should join");
    let _ = server_shutdown_tx.send(());
    server_task.await.expect("server task should join");
}

async fn wait_for_leased_agent_active_prompt_attachments(
    app: Arc<Mutex<DaemonApp>>,
    leased_agent_id: &str,
) -> Vec<crate::session::PromptAttachment> {
    for _ in 0..400 {
        let attachments = {
            let mut app = app.lock().await;
            RemoteLeaseRuntime::new(&mut app)
                .leased_agent_active_prompt_attachments(leased_agent_id)
                .expect("worker prompt attachments should be available")
        };
        if !attachments.is_empty() {
            return attachments;
        }
        sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "worker prompt attachments did not become available for leased agent `{leased_agent_id}`"
    );
}

#[test]
fn remote_machine_agents_cancel_prompts_through_the_home_session() {
    crate::test_support::isolated_env_test!();
    run_async_with_large_test_stack(
        "remote-machine-agent-home-session-cancellation",
        remote_machine_agents_cancel_prompts_through_the_home_session_async,
    );
}

async fn remote_machine_agents_cancel_prompts_through_the_home_session_async() {
    let _relay_test_guard = relay_client_test_guard().await;
    // The fixed worker ID gets a fresh key here; keep its pinned trust key private.
    let _test_home = RelayTestHome::new();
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
    let mut config_worker = DaemonConfig::for_tests();
    config_worker.daemon_id = "daemon-worker".to_string();
    config_worker.host_machine_id = "machine-worker".to_string();
    config_worker.machine_name_for_tests = Some("builder-west".to_string());
    config_worker.relay_url = Some(format!("ws://{}:{}", addr.ip(), addr.port()));
    config_worker.relay_token = Some("secret".to_string());
    config_worker.relay_heartbeat_ms = 50;
    config_worker.accept_remote_leases = true;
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

    wait_for_daemon_registration(registry.clone(), &config_worker.daemon_id).await;

    let provider = relay_discovery::list_live_kernels_for_machine(&config_home, "builder-west")
        .await
        .expect("worker kernels should be discoverable")
        .first()
        .and_then(|kernel| {
            kernel
                .available_providers
                .iter()
                .find(|provider| provider.as_str() == "managed-dev-stub")
        })
        .cloned()
        .expect("worker should advertise managed-dev-stub");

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
    wait_for_daemon_registration(registry.clone(), &config_home.daemon_id).await;
    refresh_remote_inventory_projection_for_app_with_relay_state(&app_home)
        .await
        .expect("home remote inventory should refresh");
    let (session_id, attachment_id) = {
        let mut app_home = app_home.lock().await;
        let (session, _) = crate::app::KernelSessionService::new(&mut app_home)
            .create_session(CreateSessionRequest::new("workspace-home", "worktree-home"))
            .expect("home session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app_home)
            .attach(AttachRequest::new(
                session.id(),
                "home-client",
                ClientCapabilityLevel::InteractiveStructured,
            ))
            .expect("home attachment should attach");
        (session.id().to_string(), attachment.id().to_string())
    };
    let remote_agent_id = {
        let mut app_home = app_home.lock().await;
        crate::app::KernelSessionService::new(&mut app_home)
            .spawn_agent(
                CreateAgentRequest::new(&session_id, &provider)
                    .with_alias("remote-reviewer")
                    .with_model("native-tui-idle")
                    .with_kernel(&config_worker.daemon_id),
            )
            .expect("remote agent should spawn")
            .id()
            .to_string()
    };

    let router =
        crate::runtime::router::CommandRouter::with_interactive_capacity(Arc::clone(&app_home), 1);
    let submit_request = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
        session_id: session_id.clone(),
        attachment_id: attachment_id.clone(),
        target_agent_id: Some(remote_agent_id.clone()),
        prompt: "cancel this remote prompt\n".to_string(),
        attachments: Vec::new(),
    });
    let submit_command = KernelCommand::from_local_request(
        "remote-machine-agent-cancel-submit",
        None,
        None,
        &submit_request,
    );
    let LocalDaemonResponse::PromptSubmitted { outcome, .. } = router
        .dispatch(submit_command, submit_request)
        .await
        .expect("remote prompt should submit through the public kernel runtime")
    else {
        panic!("public remote prompt submission should return prompt state");
    };
    let crate::session::PromptSubmissionOutcome::Started { prompt } = &outcome else {
        panic!("remote prompt should start before cancellation");
    };
    let _delivered_prompt =
        wait_for_home_remote_prompt_receipt(&app_home, &session_id, &remote_agent_id, prompt.id())
            .await;

    let binding = app_home
        .lock()
        .await
        .agents()
        .get_agent(&remote_agent_id)
        .unwrap()
        .remote_execution()
        .unwrap()
        .clone();
    // MP-08/MP-10: observe duplicate cancellation while its exact worker turn
    // remains pending, then release the normal projection/completion path.
    // MP-08/MP-10: admission ACK precedes detached launch and provider input delivery.
    // fixture cancels a running turn; cancellation during launch is covered separately.
    let worker_ready_deadline = Instant::now() + Duration::from_secs(5);
    let projection_pause = loop {
        let mut worker = app_worker.lock().await;
        let leased = RemoteLeaseRuntime::new(&mut worker)
            .leased_agent_snapshot_for_test(&binding.leased_agent_id)
            .expect("worker must retain the execution lease before cancellation");
        let active = worker
            .prompt_owner_active_prompt_for_agent(
                &leased.backing_session_id,
                &leased.backing_agent_id,
            )
            .expect("worker prompt snapshot should read");
        if active.as_ref().is_some_and(|active| {
            active.status() == crate::session::PromptStatus::Running
                && active.durable_delivery_phase()
                    == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                && active.durable_delivery_provider_run_id()
                    == binding.active_worker_provider_run_id.as_deref()
                && leased.active_home_prompt_id.as_deref() == Some(prompt.id())
        }) {
            break RemoteLeaseRuntime::new(&mut worker)
                .hold_leased_runtime_projection_for_test(&binding.leased_agent_id);
        }
        assert!(
            Instant::now() < worker_ready_deadline,
            "worker must launch and deliver this exact turn before running-turn cancellation"
        );
        drop(worker);
        sleep(Duration::from_millis(25)).await;
    };

    let cancel_request = || {
        LocalDaemonRequest::CancelActivePrompt(crate::local::CancelActivePromptRequest {
            session_id: session_id.clone(),
            attachment_id: attachment_id.clone(),
            target_agent_id: None,
            expected_prompt_id: None,
            expected_stop_ends: None,
        })
    };
    let cancellation_request = cancel_request();
    let cancellation_command = KernelCommand::from_local_request(
        "remote-machine-agent-cancel-first",
        None,
        None,
        &cancellation_request,
    );
    let forced_cancellation_request = cancel_request();
    let forced_cancellation_command = KernelCommand::from_local_request(
        "remote-machine-agent-cancel-repeat",
        None,
        None,
        &forced_cancellation_request,
    );
    // MP-08/MP-10: enqueue the duplicate while the first intent is pending,
    // before the worker's completion can turn a later request into a settled reply.
    let (first, repeated) = tokio::join!(
        router.dispatch(cancellation_command, cancellation_request),
        router.dispatch(forced_cancellation_command, forced_cancellation_request),
    );
    let LocalDaemonResponse::PromptCancelled { cancellation } =
        first.expect("remote prompt should cancel through the public kernel runtime")
    else {
        panic!("public remote cancellation should return prompt state");
    };
    let LocalDaemonResponse::PromptCancelled {
        cancellation: forced_cancellation,
    } = repeated.expect("a repeated remote cancellation should preserve the existing intent")
    else {
        panic!("repeated remote cancellation should return prompt state");
    };
    assert!(matches!(
        outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));

    // The worker may end the turn between the two requests: the one it then answers with "no
    // running turn" finds the turn over, the other one was told that it is stopping.
    for cancellation in [&cancellation, &forced_cancellation] {
        assert_eq!(cancellation.prompt.id(), prompt.id());
        assert_eq!(cancellation.prompt.target_agent_id(), remote_agent_id);
        assert!(matches!(
            cancellation.prompt.status(),
            crate::session::PromptStatus::Cancelling | crate::session::PromptStatus::Cancelled
        ));
    }
    {
        let mut worker = app_worker.lock().await;
        let leased = crate::app::RemoteLeaseRuntime::new(&mut worker)
            .leased_agent_snapshot_for_test(&binding.leased_agent_id)
            .expect("worker must retain the exact execution lease");
        assert_eq!(leased.lease_id, binding.execution_lease_id);
        if let Some(active) = worker
            .prompt_owner_active_prompt_for_agent(
                &leased.backing_session_id,
                &leased.backing_agent_id,
            )
            .unwrap()
        {
            assert_eq!(active.status(), crate::session::PromptStatus::Cancelling);
            assert_eq!(leased.active_home_prompt_id.as_deref(), Some(prompt.id()));
            // The normal output pump may already have completed cancellation.
            // Finish the fixture only while the same worker prompt is still owned.
            crate::app::RemoteLeaseRuntime::new(&mut worker)
                .settle_leased_prompt(&binding.leased_agent_id)
                .expect("authoritative worker completion should settle cancellation");
        }
    }
    drop(projection_pause);
    let receipt_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let receipt = {
            let mut worker = app_worker.lock().await;
            crate::app::RemoteLeaseRuntime::new(&mut worker)
                .leased_prompt_receipt(&binding.leased_agent_id, prompt.id())
                .unwrap()
                .expect("worker must retain the exact prompt receipt")
        };
        assert_eq!(receipt.home_prompt_id, prompt.id());
        assert_eq!(
            receipt.execution_lease_id.as_deref(),
            Some(binding.execution_lease_id.as_str())
        );
        if receipt.phase == crate::transport::relay_peer::LeasedPromptReceiptPhase::Completed {
            break;
        }
        if Instant::now() >= receipt_deadline {
            let mut worker = app_worker.lock().await;
            let leased = crate::app::RemoteLeaseRuntime::new(&mut worker)
                .leased_agent_snapshot_for_test(&binding.leased_agent_id)
                .unwrap();
            let active = worker
                .prompt_owner_active_prompt_for_agent(
                    &leased.backing_session_id,
                    &leased.backing_agent_id,
                )
                .unwrap()
                .map(|p| (p.id().to_string(), p.status(), p.created_at_ms()));
            let replay = leased
                .replayable_completion
                .as_ref()
                .map(|c| (&c.provider_run_id, &c.home_prompt_id, &c.message_id));
            let current_run = worker
                .providers()
                .get_run_for_agent(&leased.backing_session_id, &leased.backing_agent_id)
                .map(|r| r.id().to_string());
            let settlement = worker
                .completed_git_turn_snapshot_store()
                .latest_projection_for_agent(&leased.backing_session_id, &leased.backing_agent_id)
                .map(|p| (p.provider_run_id, p.prompt_id));
            panic!("MP-08/MP-10 worker must publish authoritative completion: {receipt:?}; active={active:?}, home={:?}, started={:?}, replay={replay:?}, keys={:?}, current_run={current_run:?}, settlement={settlement:?}",
                leased.active_home_prompt_id, leased.active_home_prompt_started_at_ms, leased.projected_completion_keys);
        }
        sleep(Duration::from_millis(25)).await;
    }
    for _ in 0..200 {
        if app_home
            .lock()
            .await
            .prompt_owner_active_prompt_for_agent(&session_id, &remote_agent_id)
            .unwrap()
            .is_none()
        {
            break;
        }
        sleep(Duration::from_millis(25)).await;
    }
    assert!(app_home
        .lock()
        .await
        .prompt_owner_active_prompt_for_agent(&session_id, &remote_agent_id)
        .expect("home prompt state should remain readable")
        .is_none());

    let _ = shutdown_home_tx.send(true);
    let _ = shutdown_worker_tx.send(true);
    connector_home.await.expect("home connector should join");
    connector_worker
        .await
        .expect("worker connector should join");
    let _ = server_shutdown_tx.send(());
    server_task.await.expect("server task should join");
}
