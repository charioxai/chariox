#[allow(unused_imports)]
use crate::runtime::state::KernelRuntimeOwnedStateUpperTestExt as _;
#[path = "cancelled_child_notice_tests.rs"]
mod cancelled_child_notice_tests;
#[path = "completed_cancellation_tests.rs"]
mod completed_cancellation_tests;
#[path = "deadline_cancellation_tests.rs"]
mod deadline_cancellation_tests;
#[path = "stop_without_window_tests.rs"]
mod stop_without_window_tests;
#[path = "sweep_stall_tests.rs"]
mod sweep_stall_tests;

use super::*;
use crate::transport::relay_peer::{RelayPeerRequest, RelayPeerResponse};
use chariox_relay::protocol::RelayEnvelope;
use futures_util::{SinkExt, StreamExt};
use std::sync::Arc;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, Mutex};
use tokio_tungstenite::{accept_async, tungstenite::Message, WebSocketStream};

const RELAY_URL: &str = "ws://127.0.0.1:41327";
const WORKER_ID: &str = "worker-kernel-cancel-ack";
const LEASED_AGENT_ID: &str = "leased-agent-cancel-ack";
const WORKER_RUN_ID: &str = "worker-run-after-submit-ack";
const SUCCESSOR_WORKER_RUN_ID: &str = "worker-run-after-settled-cancel";

async fn owned_runtime_state(app: &Arc<Mutex<crate::app::DaemonApp>>) -> KernelRuntimeState {
    let (
        config_projection,
        session_store,
        agent_store,
        attachment_store,
        provider_store,
        provider_process_tracking,
        slice_store,
        session_projection,
        provider_run_projection,
        operational_history_store,
        durable_state_store,
        prompt_state_owner,
        active_turns,
        prompt_activity,
        prompt_workspace_claims,
        structured_output_records,
        terminal_stream,
        workflow_design_events,
        metaagent_events,
        workspace_coordinator,
    ) = {
        let app = app.lock().await;
        (
            app.config_projection_store(),
            app.session_state_store(),
            app.agents().clone(),
            app.attachments().clone(),
            app.providers().clone(),
            app.provider_process_tracking_store(),
            app.slices(),
            app.session_state_projection_store(),
            app.provider_run_projection_store(),
            app.operational_history_store(),
            app.durable_state_store(),
            app.prompt_state_owner(),
            app.active_turn_store(),
            app.prompt_activity_store(),
            app.prompt_workspace_claim_store(),
            app.structured_output_record_store(),
            app.terminal_stream_store(),
            app.workflow_design_event_store(),
            app.metaagent_event_store(),
            app.workspace_coordinator(),
        )
    };
    KernelRuntimeState::new_with_owned_state(
        Arc::clone(app),
        config_projection,
        session_store,
        agent_store,
        attachment_store,
        provider_store,
        provider_process_tracking,
        slice_store,
        session_projection,
        provider_run_projection,
        operational_history_store,
        durable_state_store,
        prompt_state_owner,
        active_turns,
        prompt_activity,
        prompt_workspace_claims,
        structured_output_records,
        terminal_stream,
        workflow_design_events,
        metaagent_events,
        workspace_coordinator,
    )
}

async fn next_peer_request(
    receiver: &mut mpsc::Receiver<RelayEnvelope>,
    worker_private_key: &str,
    stage: &'static str,
) -> (String, String, RelayPeerRequest) {
    let envelope = tokio::time::timeout(std::time::Duration::from_secs(2), receiver.recv())
        .await
        .unwrap_or_else(|_| panic!("{stage}: fake relay did not receive the peer request"))
        .unwrap_or_else(|| panic!("{stage}: fake relay request channel closed"));
    decode_peer_request(envelope, worker_private_key)
}

fn decode_peer_request(
    envelope: RelayEnvelope,
    worker_private_key: &str,
) -> (String, String, RelayPeerRequest) {
    let RelayEnvelope::DaemonPeerRequest {
        request_id,
        target,
        encrypted_request,
    } = envelope
    else {
        panic!("expected a daemon peer request");
    };
    let target_id = target
        .daemon_id
        .or(target.daemon_alias)
        .expect("request should target a worker kernel");
    let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
        worker_private_key,
        &encrypted_request,
    )
    .expect("fake worker should decrypt the peer request");
    let request =
        serde_json::from_slice(&decrypted.plaintext).expect("fake worker request should decode");
    (request_id, target_id, request)
}

fn cancellation_successor_state_tags(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    successor_prompt_id: &str,
) -> String {
    let session = runtime.owned.session_store.get_session(session_id).ok();
    let (prompt, _) = session
        .map(|session| {
            runtime
                .owned
                .prompt_state_owner
                .state_parts(&session, agent_id)
        })
        .unwrap_or_default();
    let successor_active = prompt
        .as_ref()
        .is_some_and(|prompt| prompt.id() == successor_prompt_id);
    let cancelling = prompt
        .as_ref()
        .is_some_and(|prompt| prompt.status() == crate::session::PromptStatus::Cancelling);
    let phase = prompt
        .as_ref()
        .and_then(|prompt| prompt.durable_delivery_phase());
    let claim_held = runtime
        .owned
        .remote_prompt_recoveries
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_key(&(session_id.to_string(), agent_id.to_string()));
    let dispatch_stages = prompt
        .as_ref()
        .filter(|prompt| prompt.id() == successor_prompt_id)
        .map(|prompt| {
            super::super::remote_prompt_dispatch_execution_runtime::remote_prompt_dispatch_test_stages(
                prompt.id(),
            )
        })
        .unwrap_or_default();
    format!(
        "successor_active={successor_active},active_cancelling={cancelling},active_accepted={},active_dispatching={},active_delivered={},reconciliation_pending={},recovery_claim_held={claim_held},dispatch_stages=[{dispatch_stages}]",
        phase == Some(crate::session::DurablePromptDeliveryPhase::Accepted),
        phase == Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
        phase == Some(crate::session::DurablePromptDeliveryPhase::Delivered),
        prompt.as_ref().is_some_and(|prompt| prompt.durable_delivery_reconciliation_pending()),
    )
}

async fn next_successor_peer_request(
    receiver: &mut mpsc::Receiver<RelayEnvelope>,
    worker_private_key: &str,
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    successor_prompt_id: &str,
) -> (String, String, RelayPeerRequest) {
    let envelope = match tokio::time::timeout(std::time::Duration::from_secs(2), receiver.recv())
        .await
    {
        Ok(Some(envelope)) => envelope,
        Ok(None) => panic!("queued successor dispatch request: fake relay request channel closed"),
        Err(_) => panic!(
            "queued successor dispatch request: fake relay did not receive the peer request [{}]",
            cancellation_successor_state_tags(runtime, session_id, agent_id, successor_prompt_id,)
        ),
    };
    decode_peer_request(envelope, worker_private_key)
}

async fn acknowledge_peer_request(
    relay_state: &Arc<tokio::sync::RwLock<crate::transport::relay_client::RelayClientState>>,
    request_id: String,
    worker_private_key: &str,
    home_public_key: &str,
    response: RelayPeerResponse,
) {
    let encrypted = crate::transport::relay_crypto::encrypt_payload_for_peer(
        worker_private_key,
        home_public_key,
        &serde_json::to_vec(&response).expect("fake worker response should encode"),
    )
    .expect("fake worker should encrypt the peer response");
    crate::transport::relay_client::resolve_pending_peer_response_for_test(
        relay_state,
        request_id,
        WORKER_ID.to_string(),
        encrypted,
    )
    .await;
}

async fn receive_temporary_relay_envelope(
    socket: &mut WebSocketStream<TcpStream>,
) -> RelayEnvelope {
    let message = tokio::time::timeout(std::time::Duration::from_secs(2), socket.next())
        .await
        .expect("temporary relay client should send an envelope before timeout")
        .expect("temporary relay socket should remain open")
        .expect("temporary relay frame should decode");
    serde_json::from_str(
        message
            .to_text()
            .expect("temporary relay envelope should be text"),
    )
    .expect("temporary relay envelope should deserialize")
}

async fn send_temporary_relay_envelope(
    socket: &mut WebSocketStream<TcpStream>,
    envelope: RelayEnvelope,
) {
    socket
        .send(Message::Text(
            serde_json::to_string(&envelope)
                .expect("temporary relay envelope should serialize")
                .into(),
        ))
        .await
        .expect("temporary relay envelope should send");
}

async fn close_temporary_relay_discovery(socket: &mut WebSocketStream<TcpStream>) {
    let _ = socket.close(None).await;
    let _ = tokio::time::timeout(std::time::Duration::from_millis(250), async {
        while let Some(message) = socket.next().await {
            match message {
                Ok(Message::Close(_)) | Err(_) => break,
                _ => {}
            }
        }
    })
    .await;
}

async fn serve_worker_metadata_query(listener: TcpListener, worker_public_key: String) {
    let (stream, _) = tokio::time::timeout(std::time::Duration::from_secs(2), listener.accept())
        .await
        .expect("relay should accept worker metadata lookup before timeout")
        .expect("relay metadata listener should accept");
    let mut socket = crate::transport::relay_socket_connect::accept_as_relay(stream)
        .await
        .expect("relay should upgrade worker metadata lookup");
    let RelayEnvelope::ClientMetadataRequest {
        request_id, query, ..
    } = receive_temporary_relay_envelope(&mut socket).await
    else {
        panic!("expected worker metadata lookup");
    };
    assert!(matches!(
        query,
        chariox_relay::protocol::RelayMetadataQuery::GetLiveKernel { kernel_ref }
            if kernel_ref == WORKER_ID
    ));
    send_temporary_relay_envelope(
        &mut socket,
        RelayEnvelope::ClientMetadataResponse {
            request_id,
            machines: None,
            kernels: None,
            kernel: Some(chariox_relay::protocol::RelayKernelPresence {
                kernel_id: WORKER_ID.to_string(),
                machine_id: "worker-machine-cancel-successor".to_string(),
                machine_alias: None,
                relay_alias: None,
                kernel_alias: None,
                available_providers: Vec::new(),
                provider_accounts: Vec::new(),
                capabilities: Vec::new(),
                accepting_remote_leases: true,
                leased_agent_count: 0,
                local_session_count: 0,
                public_key: worker_public_key,
                local_protocol: None,
                kernel_started_at_ms: None,
            }),
            error: None,
        },
    )
    .await;

    // Match the production metadata client: finish the WebSocket close handshake
    // before the fixture releases its discovery connection.
    close_temporary_relay_discovery(&mut socket).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_response_wait_keeps_home_app_lock_available_cases() {
    {
        eprintln!("case: temporary_cancel_response_wait_keeps_home_app_lock_available");
        cancel_response_wait_keeps_home_app_lock_available(None).await;
        // MP-08 / MP-10 / MP-11: owner and parent cancellation share the exact worker receipt path.
    }
    {
        eprintln!("case: durable_owner_cancel_reaches_exact_remote_worker");
        cancel_response_wait_keeps_home_app_lock_available(Some(false)).await;
    }
    {
        eprintln!("case: durable_parent_cancel_reaches_exact_remote_worker");
        cancel_response_wait_keeps_home_app_lock_available(Some(true)).await;
    }
}

async fn cancel_response_wait_keeps_home_app_lock_available(cancel_parent: Option<bool>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("temporary relay listener should bind");
    let relay_url = format!("ws://{}", listener.local_addr().unwrap());
    let mut config = crate::config::DaemonConfig::for_tests();
    config.relay_url = Some(relay_url);
    config.relay_token = Some("cancel-lock-test-token".to_string());
    config.relay_request_timeout_ms = 2_000;
    config.room_agent_tools = true;
    let home_public_key = config.relay_public_key.clone();
    let worker_config = crate::config::DaemonConfig::for_tests();
    let worker_private_key = worker_config.relay_private_key.clone();
    let worker_public_key = worker_config.relay_public_key.clone();

    let mut app = crate::app::DaemonApp::bootstrap(config).expect("home app should bootstrap");
    let (session, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            "cancel-lock-workspace",
            std::env::current_dir()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ))
        .expect("home session should be created");
    // A child has a causal creator turn on the room-enabled surface.
    crate::test_support::admit_room_test_turn(&mut app, session.id(), parent.id());
    let creator_prompt = app
        .prompt_owner_active_prompt_for_agent(session.id(), parent.id())
        .unwrap()
        .unwrap();
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                .with_parent_agent_id(parent.id()),
        )
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "cancel-lock-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("home attachment should be created");
    app.agents
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: WORKER_ID.to_string(),
                worker_machine_id: "worker-machine-cancel-lock".to_string(),
                execution_lease_id: "worker-lease-cancel-lock".to_string(),
                leased_agent_id: LEASED_AGENT_ID.to_string(),
                active_worker_provider_run_id: Some(WORKER_RUN_ID.to_string()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .expect("home agent should bind to the fake worker");
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(
            session.id(),
            crate::session::PromptQueueItem::new(
                "home-prompt-cancel-lock",
                attachment.id(),
                agent.id(),
                "cancel through temporary relay",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .expect("home prompt should start")
    else {
        panic!("remote prompt should become active");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(WORKER_RUN_ID.to_string()),
        None,
    )
    .expect("home prompt should have its worker ACK persisted");

    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let expected_home_prompt_id = prompt.id().to_string();
    let response_prompt = prompt.clone().with_id("worker-local-cancel-lock-prompt");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    // MP-08 / MP-10 / MP-11: stale cleanup cannot cancel a successor,
    // including at the atomic prompt-owner mutation boundary.
    assert!(runtime
        .cancel_remote_agent_prompt_if_matches(
            &session_id,
            &agent_id,
            &attachment_id,
            Some("stale-task-prompt"),
            None,
        )
        .await
        .unwrap()
        .is_none());
    assert!(runtime
        .owned
        .begin_remote_prompt_cancellation_if_matches(
            &session_id,
            &agent_id,
            &attachment_id,
            Some("stale-task-prompt"),
        )
        .unwrap()
        .is_none());
    assert_eq!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(
                &runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .unwrap(),
                &agent_id
            )
            .unwrap()
            .status(),
        crate::session::PromptStatus::Running
    );
    let tasks = if cancel_parent.is_some() {
        use crate::durable_state::agent_lifecycle::{Operation, Outcome};
        let store = &runtime.owned.durable_state_store;
        let Outcome::Task(child_task) = store
            .agent_lifecycle(Operation::Begin {
                owner: session.owner_user_id().into(),
                room: session_id.clone(),
                agent: agent_id.clone(),
                prompt: prompt.id().into(),
                run: Some(crate::provider::projected_leased_provider_run_id(
                    LEASED_AGENT_ID,
                    WORKER_RUN_ID,
                )),
                now: 1,
            })
            .unwrap()
        else {
            panic!("child task");
        };
        let root = if cancel_parent == Some(true) {
            let Outcome::Task(parent_task) = store
                .agent_lifecycle(Operation::RegisterObligation {
                    owner: session.owner_user_id().into(),
                    room: session_id.clone(),
                    agent: parent.id().into(),
                    prompt: creator_prompt.id().into(),
                    run: None,
                    id: "remote-delegate".into(),
                    kind: "delegate".into(),
                    resource: Some(agent_id.clone()),
                    now: 1,
                })
                .unwrap()
            else {
                panic!("parent task");
            };
            store
                .agent_lifecycle(Operation::DispatchReceipt {
                    id: "remote-delegate".into(),
                    accepted: true,
                    resource: Some(agent_id.clone()),
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::BindDelegate {
                    parent_task: parent_task.task_id.clone(),
                    child_task: child_task.task_id.clone(),
                })
                .unwrap();
            store
                .agent_tasks(Some(&session_id), Some(parent.id()))
                .unwrap()
                .remove(0)
        } else {
            child_task.clone()
        };
        let Outcome::Task(cancelled) = store
            .agent_lifecycle(Operation::CancelTask {
                task: root.task_id,
                owner: session.owner_user_id().into(),
                revision: root.revision,
            })
            .unwrap()
        else {
            panic!("cancelled task");
        };
        Some((child_task, cancelled))
    } else {
        None
    };
    let (request_seen_tx, request_seen_rx) = tokio::sync::oneshot::channel();
    let (release_response_tx, release_response_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (stream, _) = listener
            .accept()
            .await
            .expect("temporary relay should accept discovery connection");
        let mut discovery = accept_async(stream)
            .await
            .expect("temporary relay should upgrade discovery connection");
        let RelayEnvelope::ClientMetadataRequest { request_id, .. } =
            receive_temporary_relay_envelope(&mut discovery).await
        else {
            panic!("expected temporary relay metadata request");
        };
        let presence = serde_json::from_value(serde_json::json!({
            "kernel_id": WORKER_ID,
            "machine_id": "worker-machine-cancel-lock",
            "public_key": worker_public_key,
        }))
        .expect("fake worker presence should deserialize");
        send_temporary_relay_envelope(
            &mut discovery,
            RelayEnvelope::ClientMetadataResponse {
                request_id,
                machines: None,
                kernels: None,
                kernel: Some(presence),
                error: None,
            },
        )
        .await;
        close_temporary_relay_discovery(&mut discovery).await;

        let (stream, _) = listener
            .accept()
            .await
            .expect("temporary relay should accept peer connection");
        let mut peer = crate::transport::relay_socket_connect::accept_as_relay(stream)
            .await
            .expect("temporary relay should upgrade peer connection");
        assert!(matches!(
            receive_temporary_relay_envelope(&mut peer).await,
            RelayEnvelope::DaemonRegister { .. }
        ));
        let RelayEnvelope::DaemonPeerRequest {
            request_id,
            encrypted_request,
            ..
        } = receive_temporary_relay_envelope(&mut peer).await
        else {
            panic!("expected temporary CancelLeasedPrompt request");
        };
        let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
            &worker_private_key,
            &encrypted_request,
        )
        .expect("fake worker should decrypt the cancellation request");
        let request: RelayPeerRequest = serde_json::from_slice(&decrypted.plaintext)
            .expect("fake worker request should decode");
        assert!(matches!(
            request,
            RelayPeerRequest::CancelLeasedPrompt {
                leased_agent_id,
                home_prompt_id,
                worker_provider_run_id,
            } if leased_agent_id == LEASED_AGENT_ID
                && home_prompt_id == expected_home_prompt_id
                && worker_provider_run_id == WORKER_RUN_ID
        ));
        request_seen_tx
            .send(())
            .expect("test should still be waiting for the relay request");
        release_response_rx
            .await
            .expect("test should release the paused cancellation response");
        let response = RelayPeerResponse::LeasedPromptCancelled {
            cancellation: crate::session::PromptCancellation {
                prompt: response_prompt,
                started_next: None,
            },
        };
        let encrypted_response = crate::transport::relay_crypto::encrypt_payload_for_peer(
            &worker_private_key,
            &home_public_key,
            &serde_json::to_vec(&response).expect("fake response should encode"),
        )
        .expect("fake worker should encrypt its response");
        send_temporary_relay_envelope(
            &mut peer,
            RelayEnvelope::DaemonPeerResponse {
                request_id,
                from_daemon_id: WORKER_ID.to_string(),
                encrypted_response: Some(encrypted_response),
                error: None,
            },
        )
        .await;
    });

    let cancel_runtime = runtime.clone();
    let child_task = tasks.as_ref().map(|(child, _)| child.clone());
    let cancellation = tokio::spawn(async move {
        if let Some((_, cancelled)) = tasks {
            cancel_runtime.cancel_agent_task_resources(&cancelled).await
        } else {
            cancel_runtime
                .cancel_remote_agent_prompt_if_remote(
                    &session_id,
                    &agent_id,
                    &attachment_id,
                    None,
                    None,
                )
                .await
                .map(|result| {
                    assert!(result.is_some());
                })
        }
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), request_seen_rx)
        .await
        .expect("temporary relay should receive cancellation before timeout")
        .expect("fake relay should signal the cancellation request");
    // Short holders (kernel maintenance, projections) may hold the lock for a moment. Held across
    // the pending response, it stays taken: the probe ends well before the 2 s relay timeout.
    let probe_until = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
    let app_lock_available = loop {
        if app.try_lock().is_ok() {
            break true;
        }
        if tokio::time::Instant::now() >= probe_until {
            break false;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };
    release_response_tx
        .send(())
        .expect("fake relay should still be holding the response");
    cancellation
        .await
        .expect("cancellation task should join")
        .expect("durable task cancellation should reach the remote worker");
    server.await.expect("temporary relay fixture should join");
    if let Some(child_task) = child_task {
        let current = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&current, agent.id())
            .unwrap();
        assert_eq!(active.id(), prompt.id());
        assert_eq!(active.status(), crate::session::PromptStatus::Cancelling);
        assert!(
            runtime
                .owned
                .agent_task_resources_unsettled(&child_task)
                .unwrap(),
            "MP-11 worker cancel ACK must not be mistaken for physical settlement"
        );
        let task = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(session.id()), Some(agent.id()))
            .unwrap()
            .remove(0);
        assert_eq!(
            task.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Cancelled
        );
    }
    assert!(
        app_lock_available,
        "home DaemonApp lock must remain available while the temporary relay response is pending"
    );
}

#[tokio::test]
async fn direct_settled_cancel_dispatches_queued_successor_once() {
    let metadata_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("metadata relay listener should bind");
    let relay_url = format!("ws://{}", metadata_listener.local_addr().unwrap());
    let mut config = crate::config::DaemonConfig::for_tests();
    config.relay_url = Some(relay_url.clone());
    config.relay_token = Some("cancel-successor-test-token".to_string());
    config.relay_request_timeout_ms = 2_000;
    let home_public_key = config.relay_public_key.clone();
    let worker_config = crate::config::DaemonConfig::for_tests();
    let worker_private_key = worker_config.relay_private_key.clone();
    let metadata_server = tokio::spawn(serve_worker_metadata_query(
        metadata_listener,
        worker_config.relay_public_key.clone(),
    ));

    let mut app = crate::test_support::bootstrap_authenticated_app(config)
        .expect("home app should bootstrap with an authenticated Codex test profile");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            crate::session::CreateSessionRequest::new(
                "cancel-successor-workspace",
                "cancel-successor-worktree",
            )
            .with_agent_defaults(
                crate::session::SessionAgentDefaults::new("codex").with_model("gpt-test"),
            ),
        )
        .expect("home session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "cancel-successor-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("home attachment should be created");
    app.agents
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: WORKER_ID.to_string(),
                worker_machine_id: "worker-machine-cancel-successor".to_string(),
                execution_lease_id: "worker-lease-cancel-successor".to_string(),
                leased_agent_id: LEASED_AGENT_ID.to_string(),
                active_worker_provider_run_id: Some(WORKER_RUN_ID.to_string()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .expect("home agent should bind to the fake worker");
    let crate::session::PromptSubmissionOutcome::Started {
        prompt: active_prompt,
    } = app
        .prompt_owner_submit_prepared_prompt(
            session.id(),
            crate::session::PromptQueueItem::new(
                "home-prompt-to-cancel-successor",
                attachment.id(),
                agent.id(),
                "already settled prompt",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .expect("active remote prompt should be admitted")
    else {
        panic!("remote prompt should become active immediately");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        active_prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(WORKER_RUN_ID.to_string()),
        None,
    )
    .expect("home prompt should persist the worker ACK");
    let crate::session::PromptSubmissionOutcome::Queued {
        prompt: successor_prompt,
    } = app
        .prompt_owner_submit_prepared_prompt(
            session.id(),
            crate::session::PromptQueueItem::new(
                "home-prompt-cancel-successor",
                attachment.id(),
                agent.id(),
                "queued successor",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .expect("successor prompt should queue behind the active prompt")
    else {
        panic!("successor prompt should remain queued");
    };

    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let home_prompt_id = active_prompt.id().to_string();
    let queued_successor_prompt_id = successor_prompt.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let relay_state = Arc::clone(&runtime.owned.relay_state());
    let (outgoing_tx, mut peer_requests, _event_rx) =
        crate::transport::relay_client::RelayOutgoingSender::channel(8);
    let outgoing_liveness_tx = outgoing_tx.clone();
    {
        let mut relay = relay_state.write().await;
        relay.test_set_connected_sender(outgoing_tx, relay_url.clone());
        relay.remember_peer_public_key(WORKER_ID, worker_config.relay_public_key.clone());
    }
    // A leased Codex worker holds its copy of the account since the agent's first message there.
    let account_owner = runtime.provider_account_authority_owner_user_id(agent.owner_user_id());
    let account = runtime
        .owned
        .provider_account_profiles
        .get(&account_owner, "codex", agent.provider_account_profile())
        .expect("the agent's account should be known");
    runtime
        .owned
        .provider_account_profiles
        .update_materialization_status(
            &account_owner,
            "codex",
            &account.profile_id,
            crate::account_profile::ProviderAccountMaterializationStatus {
                target_kind: crate::account_profile::ProviderAccountMaterializationTargetKind::Copy,
                target_ref: WORKER_ID.to_string(),
                state: crate::account_profile::ProviderAccountMaterializationState::Materialized,
                observed_at_ms: crate::session::unix_epoch_ms(),
                last_error: None,
            },
        )
        .expect("the worker's account copy should be recorded");

    let cancel_runtime = runtime.clone();
    let cancel_session_id = session_id.clone();
    let cancel_agent_id = agent_id.clone();
    let cancel_attachment_id = attachment_id.clone();
    let mut cancellation = tokio::spawn(async move {
        cancel_runtime
            .cancel_remote_agent_prompt_if_remote(
                &cancel_session_id,
                &cancel_agent_id,
                &cancel_attachment_id,
                None,
                None,
            )
            .await
    });
    let (cancel_request_id, target_id, cancel_request) = tokio::select! {
        result = &mut cancellation => {
            let outcome = match result {
                Ok(Ok(Some(_))) => "handled without sending",
                Ok(Ok(None)) => "not handled",
                Ok(Err(_)) => "returned error",
                Err(_) => "task failed",
            };
            panic!(
                "initial direct cancellation completed before CancelLeasedPrompt: {outcome}"
            );
        },
        request = next_peer_request(
            &mut peer_requests,
            &worker_private_key,
            "initial direct cancellation request",
        ) => request,
    };
    assert_eq!(target_id, WORKER_ID);
    assert!(matches!(
        cancel_request,
        RelayPeerRequest::CancelLeasedPrompt {
            leased_agent_id,
            home_prompt_id: request_prompt_id,
            worker_provider_run_id,
        } if leased_agent_id == LEASED_AGENT_ID
            && request_prompt_id == home_prompt_id
            && worker_provider_run_id == WORKER_RUN_ID
    ));

    // The worker maps its typed NoActivePrompt result to the existing relay error envelope.
    crate::transport::relay_client::resolve_pending_peer_error_for_test(
        &relay_state,
        cancel_request_id,
        WORKER_ID.to_string(),
        chariox_relay::protocol::RelayError {
            code: "relay_request_failed".to_string(),
            message: "session `worker-session` has no active prompt".to_string(),
            retryable: false,
        },
    )
    .await;
    let cancellation = tokio::time::timeout(std::time::Duration::from_secs(2), cancellation)
        .await
        .expect("direct cancellation should finish after the settled worker response")
        .expect("cancellation task should join")
        .expect("settled cancellation should finalize")
        .expect("direct remote cancellation should be handled");
    metadata_server
        .await
        .expect("worker metadata fixture should join");
    // The fixture answers one lookup. The worker refuses the stop once more below, and a refusal
    // makes the home forget a key it has not pinned.
    relay_state
        .write()
        .await
        .pin_peer_public_key(WORKER_ID, worker_config.relay_public_key.clone());
    assert_eq!(
        cancellation.cancellation.prompt.id(),
        home_prompt_id,
        "settling the worker run must preserve the exact cancelled home prompt"
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("home session should remain available after cancellation");
    let active_successor = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&session, &agent_id)
        .expect("settling the exact cancellation must promote the queued successor");
    assert_eq!(active_successor.prompt(), "queued successor");
    assert_eq!(
        active_successor.id(),
        queued_successor_prompt_id,
        "promotion must retain the admitted home prompt identity"
    );
    let successor_prompt_id = active_successor.id().to_string();

    let mut submit_count = 0;
    let mut stopped_turn_confirmed = false;
    loop {
        let (request_id, target_id, request) = next_successor_peer_request(
            &mut peer_requests,
            &worker_private_key,
            &runtime,
            &session_id,
            &agent_id,
            &successor_prompt_id,
        )
        .await;
        assert_eq!(target_id, WORKER_ID);
        match request {
            RelayPeerRequest::UpdateLeasedAgentRemoteExtensionManifest {
                leased_agent_id, ..
            } => {
                assert_eq!(leased_agent_id, LEASED_AGENT_ID);
                acknowledge_peer_request(
                    &relay_state,
                    request_id,
                    &worker_private_key,
                    &home_public_key,
                    RelayPeerResponse::LeasedAgentRemoteExtensionManifestUpdated {
                        leased_agent_id: LEASED_AGENT_ID.to_string(),
                    },
                )
                .await;
            }
            // "No active prompt" may also come from a worker that has not restored the turn yet,
            // so the home asks once more what became of it before it hands over the successor.
            // When the grace ends the turn, its ending and the successor both ask: the question of
            // the slower one may arrive after the submission.
            RelayPeerRequest::CancelLeasedPrompt {
                home_prompt_id: request_prompt_id,
                ..
            } => {
                assert_eq!(request_prompt_id, home_prompt_id);
                crate::transport::relay_client::resolve_pending_peer_error_for_test(
                    &relay_state,
                    request_id,
                    WORKER_ID.to_string(),
                    chariox_relay::protocol::RelayError {
                        code: "relay_request_failed".to_string(),
                        message: "session `worker-session` has no active prompt".to_string(),
                        retryable: false,
                    },
                )
                .await;
            }
            RelayPeerRequest::ReconcileLeasedPromptReceipt {
                home_prompt_id: request_prompt_id,
                ..
            } => {
                assert_eq!(request_prompt_id, home_prompt_id);
                stopped_turn_confirmed = true;
                acknowledge_peer_request(
                    &relay_state,
                    request_id,
                    &worker_private_key,
                    &home_public_key,
                    RelayPeerResponse::LeasedPromptReceiptQueried {
                        receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                            home_prompt_id: home_prompt_id.clone(),
                            worker_provider_run_id: WORKER_RUN_ID.to_string(),
                            phase:
                                crate::transport::relay_peer::LeasedPromptReceiptPhase::Completed,
                            target_home_prompt_id: None,
                            execution_lease_id: None,
                        }),
                    },
                )
                .await;
            }
            RelayPeerRequest::DrainLeasedRuntimeProjection {
                provider_run_id, ..
            } if provider_run_id == WORKER_RUN_ID => {
                assert_eq!(submit_count, 0);
                acknowledge_peer_request(
                    &relay_state,
                    request_id,
                    &worker_private_key,
                    &home_public_key,
                    RelayPeerResponse::LeasedRuntimeProjectionDrained {
                        event: None,
                        projection_sequence: None,
                    },
                )
                .await;
            }
            RelayPeerRequest::SubmitLeasedPrompt {
                leased_agent_id,
                prompt,
                git_context: Some(git_context),
                ..
            } => {
                assert_eq!(leased_agent_id, LEASED_AGENT_ID);
                assert_eq!(
                    prompt, "queued successor",
                    "the request should carry the current successor's exact prompt text"
                );
                assert_eq!(
                    git_context.home_prompt_id, successor_prompt_id,
                    "the request context should bind the one dispatch to the queued home prompt"
                );
                assert_eq!(
                    git_context.home_turn_id, successor_prompt_id,
                    "the request context should preserve the successor's home turn identity"
                );
                assert_eq!(
                    git_context.home_session_id, session_id,
                    "the request context should retain the home session binding"
                );
                assert_eq!(
                    git_context.home_agent_id, agent_id,
                    "the request context should retain the home agent binding"
                );
                assert_eq!(
                    git_context.source_attachment_id.as_deref(),
                    Some(attachment_id.as_str()),
                    "the request context should retain the originating home attachment"
                );
                assert!(
                    stopped_turn_confirmed,
                    "the successor waits until the worker says that the stopped turn is over"
                );
                submit_count += 1;
                assert_eq!(submit_count, 1, "successor dispatch must be claimed once");
                acknowledge_peer_request(
                    &relay_state,
                    request_id,
                    &worker_private_key,
                    &home_public_key,
                    RelayPeerResponse::LeasedPromptSubmitted {
                        provider_run_id: SUCCESSOR_WORKER_RUN_ID.to_string(),
                        outcome: crate::session::PromptSubmissionOutcome::Started {
                            prompt: crate::session::PromptQueueItem::new(
                                "worker-local-cancel-successor",
                                "worker-attachment-cancel-successor",
                                LEASED_AGENT_ID,
                                "queued successor",
                                crate::session::PromptStatus::Running,
                            ),
                        },
                    },
                )
                .await;
            }
            RelayPeerRequest::DrainLeasedRuntimeProjection {
                leased_agent_id,
                provider_run_id,
                pump_output,
                ..
            } => {
                assert_eq!(
                    submit_count, 1,
                    "the successor projection drain must follow its exact submission ACK"
                );
                assert_eq!(leased_agent_id, LEASED_AGENT_ID);
                assert_eq!(provider_run_id, SUCCESSOR_WORKER_RUN_ID);
                assert!(pump_output, "successor projection drain should pump output");
                acknowledge_peer_request(
                    &relay_state,
                    request_id,
                    &worker_private_key,
                    &home_public_key,
                    RelayPeerResponse::LeasedRuntimeProjectionDrained {
                        event: None,
                        projection_sequence: None,
                    },
                )
                .await;
                break;
            }
            other => panic!("unexpected worker request during successor dispatch: {other:?}"),
        }
    }

    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("home session should remain available");
            if runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_some_and(|prompt| {
                    prompt.id() == successor_prompt_id
                        && prompt.durable_delivery_phase()
                            == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                })
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the successor ACK should bind to the queued home prompt");
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("home agent should remain available")
            .remote_execution()
            .and_then(|binding| binding.active_worker_provider_run_id.as_deref()),
        Some(SUCCESSOR_WORKER_RUN_ID),
        "the successor ACK should stay bound to its exact worker run"
    );
    assert_eq!(submit_count, 1);
    {
        let relay = relay_state.read().await;
        assert!(
            relay.connected(),
            "the fixture relay should remain connected"
        );
        assert_eq!(
            relay.connected_relay_url().as_deref(),
            Some(relay_url.as_str()),
            "the duplicate observation must use the same connected relay fixture"
        );
        assert!(
            relay.outgoing_sender().is_some(),
            "the fixture relay should retain its outgoing sender"
        );
    }
    // Keep the original sender alive so the receiver stays open for the entire observation
    // window even if the relay state drops its own sender.
    let duplicate_observation_deadline =
        tokio::time::Instant::now() + std::time::Duration::from_millis(300);
    loop {
        let remaining =
            duplicate_observation_deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, peer_requests.recv()).await {
            Err(_) => break,
            Ok(None) => panic!(
                "fixture-owned relay sender did not keep the request channel open"
            ),
            Ok(Some(envelope @ RelayEnvelope::DaemonPeerRequest { .. })) => {
                let (request_id, target_id, request) =
                    decode_peer_request(envelope, &worker_private_key);
                assert_eq!(
                    target_id, WORKER_ID,
                    "the observation window must preserve the worker target"
                );
                match request {
                    RelayPeerRequest::DrainLeasedRuntimeProjection {
                        leased_agent_id,
                        provider_run_id,
                        pump_output,
                        ..
                    } => {
                        assert_eq!(leased_agent_id, LEASED_AGENT_ID);
                        assert_eq!(provider_run_id, SUCCESSOR_WORKER_RUN_ID);
                        assert!(
                            pump_output,
                            "successor projection drain should pump output"
                        );
                        acknowledge_peer_request(
                            &relay_state,
                            request_id,
                            &worker_private_key,
                            &home_public_key,
                            RelayPeerResponse::LeasedRuntimeProjectionDrained {
                                event: None,
                                projection_sequence: None,
                            },
                        )
                        .await;
                    }
                    RelayPeerRequest::CancelLeasedPrompt {
                        home_prompt_id: request_prompt_id,
                        ..
                    }
                    | RelayPeerRequest::ReconcileLeasedPromptReceipt {
                        home_prompt_id: request_prompt_id,
                        ..
                    } => assert_eq!(request_prompt_id, home_prompt_id),
                    other => panic!(
                        "unexpected worker peer request during the 300 ms duplicate observation window: {other:?}"
                    ),
                }
            }
            Ok(Some(envelope)) => panic!(
                "unexpected relay outgoing envelope during the 300 ms duplicate observation window: {envelope:?}"
            ),
        }
    }
    {
        let relay = relay_state.read().await;
        assert!(
            relay.connected(),
            "the fixture relay disconnected during duplicate observation"
        );
        assert_eq!(
            relay.connected_relay_url().as_deref(),
            Some(relay_url.as_str()),
            "the fixture relay changed during duplicate observation"
        );
        assert!(
            relay.outgoing_sender().is_some(),
            "the fixture relay dropped its outgoing sender during duplicate observation"
        );
    }
    drop(outgoing_liveness_tx);
}

#[tokio::test]
async fn dispatching_cancellation_ends_at_home_and_stops_the_exact_receipts_run_without_replay() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.relay_url = Some(RELAY_URL.to_string());
    config.relay_token = Some("cancel-ack-test-token".to_string());
    config.relay_request_timeout_ms = 2_000;
    let home_public_key = config.relay_public_key.clone();
    let worker_config = crate::config::DaemonConfig::for_tests();
    let worker_private_key = worker_config.relay_private_key.clone();

    let mut app = crate::app::DaemonApp::bootstrap(config).expect("home app should bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            "cancel-ack-workspace",
            "cancel-ack-worktree",
        ))
        .expect("home session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "cancel-ack-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("home attachment should be created");
    app.agents
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: WORKER_ID.to_string(),
                worker_machine_id: "worker-machine-cancel-ack".to_string(),
                execution_lease_id: "worker-lease-cancel-ack".to_string(),
                leased_agent_id: LEASED_AGENT_ID.to_string(),
                active_worker_provider_run_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .expect("home agent should bind to the fake worker");

    let home_prompt = crate::session::PromptQueueItem::new(
        "home-prompt-dispatch-cancel-ack",
        attachment.id(),
        agent.id(),
        "submit then cancel",
        crate::session::PromptStatus::Queued,
    );
    let submission = app
        .prompt_owner_submit_prepared_prompt(session.id(), home_prompt, false)
        .expect("home prompt should be admitted");
    let crate::session::PromptSubmissionOutcome::Started { prompt } = submission else {
        panic!("remote prompt should become active immediately");
    };
    assert_eq!(
        prompt.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Accepted),
        "an admitted remote prompt starts in Accepted before dispatch claims it"
    );
    let prompt_id = prompt.id().to_string();
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let dispatch = crate::app::KernelRemotePromptDispatch {
        session_id: session_id.clone(),
        agent_id: agent_id.clone(),
        prompt_id: prompt_id.clone(),
        worker_kernel_id: WORKER_ID.to_string(),
        leased_agent_id: LEASED_AGENT_ID.to_string(),
        relay_url: None,
        relay_token: None,
        source_attachment_id: attachment_id.clone(),
        prompt: prompt.prompt().to_string(),
        hidden_system_context: prompt.hidden_system_context().to_string(),
        attachments: prompt.attachments().to_vec(),
        workspace_live_sync_mode: None,
        prompt_origin: prompt.prompt_origin(),
        external_provider: prompt.external_provider().map(str::to_string),
        external_provider_session_id: prompt.external_provider_session_id().map(str::to_string),
        external_provider_turn_id: prompt.external_provider_turn_id().map(str::to_string),
        workflow_context: None,
    };

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    let relay_state = Arc::clone(&runtime.owned.relay_state());
    let (outgoing_tx, mut peer_requests, _event_rx) =
        crate::transport::relay_client::RelayOutgoingSender::channel(8);
    {
        let mut relay = relay_state.write().await;
        relay.test_set_connected_sender(outgoing_tx, RELAY_URL);
        relay.remember_peer_public_key(WORKER_ID, worker_config.relay_public_key.clone());
    }

    // Accepted cancellation is covered by the dispatch-task no-Submit regression. This
    // lower-level relay fixture begins after the production Accepted -> Dispatching gate.
    runtime
        .owned
        .mark_active_prompt_delivery(
            &session_id,
            &agent_id,
            &prompt_id,
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            None,
            None,
        )
        .expect("home prompt should persist Dispatching before worker submission");

    let submit_runtime = runtime.clone();
    let submit_dispatch = dispatch.clone();
    let submit = tokio::spawn(async move {
        submit_runtime
            .submit_remote_prompt_attempt(
                &submit_dispatch,
                submit_dispatch.prompt.clone(),
                Vec::new(),
                "unexpected fake worker response",
            )
            .await
    });
    let submit_request_id = loop {
        let (request_id, target_id, request) = next_peer_request(
            &mut peer_requests,
            &worker_private_key,
            "initial remote submission request",
        )
        .await;
        assert_eq!(target_id, WORKER_ID);
        match request {
            RelayPeerRequest::UpdateLeasedAgentRemoteExtensionManifest {
                leased_agent_id, ..
            } => {
                assert_eq!(leased_agent_id, LEASED_AGENT_ID);
                acknowledge_peer_request(
                    &relay_state,
                    request_id,
                    &worker_private_key,
                    &home_public_key,
                    RelayPeerResponse::LeasedAgentRemoteExtensionManifestUpdated {
                        leased_agent_id: LEASED_AGENT_ID.to_string(),
                    },
                )
                .await;
            }
            RelayPeerRequest::SubmitLeasedPrompt {
                leased_agent_id, ..
            } => {
                assert_eq!(leased_agent_id, LEASED_AGENT_ID);
                break request_id;
            }
            other => panic!("expected prompt submission, got {other:?}"),
        }
    };

    let cancel_runtime = runtime.clone();
    let cancel_session_id = session_id.clone();
    let cancel_agent_id = agent_id.clone();
    let cancel_attachment_id = attachment_id.clone();
    let cancellation = tokio::spawn(async move {
        cancel_runtime
            .cancel_remote_agent_prompt_if_remote(
                &cancel_session_id,
                &cancel_agent_id,
                &cancel_attachment_id,
                None,
                None,
            )
            .await
    });
    let cancellation = tokio::time::timeout(std::time::Duration::from_millis(500), cancellation)
        .await
        .expect("cancellation intent should persist without waiting for the 240-second submit ACK")
        .expect("cancellation task should join")
        .expect("cancellation intent should be recorded")
        .expect("remote prompt should remain held for receipt reconciliation");
    assert_eq!(
        cancellation.cancellation.prompt.id(),
        prompt_id.as_str(),
        "the durable cancellation intent must retain the same home prompt"
    );
    assert_eq!(
        cancellation.cancellation.prompt.status(),
        crate::session::PromptStatus::Cancelling
    );
    assert_eq!(
        cancellation.cancellation.prompt.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
        "cancellation must not clear the uncertain delivery phase"
    );
    assert!(
        peer_requests.try_recv().is_err(),
        "persisting the cancellation intent must not send cancellation before a verified receipt"
    );

    let worker_prompt = prompt.clone().with_id("worker-local-cancel-ack-prompt");
    acknowledge_peer_request(
        &relay_state,
        submit_request_id,
        &worker_private_key,
        &home_public_key,
        RelayPeerResponse::LeasedPromptSubmitted {
            provider_run_id: WORKER_RUN_ID.to_string(),
            outcome: crate::session::PromptSubmissionOutcome::Started {
                prompt: worker_prompt.clone(),
            },
        },
    )
    .await;
    assert_eq!(
        submit
            .await
            .expect("submit task should join")
            .expect("fake worker should ACK")
            .expect("the prompt was relayed"),
        WORKER_RUN_ID
    );

    let first_recovery_runtime = runtime.clone();
    let first_recovery_session_id = session_id.clone();
    let first_recovery_agent_id = agent_id.clone();
    let first_recovery = tokio::spawn(async move {
        first_recovery_runtime
            .recover_remote_prompt_after_kernel_restart(
                &first_recovery_session_id,
                &first_recovery_agent_id,
                Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
                None,
            )
            .await
    });
    let (receipt_request_id, target_id, request) = next_peer_request(
        &mut peer_requests,
        &worker_private_key,
        "first stale-attempt receipt query",
    )
    .await;
    assert_eq!(target_id, WORKER_ID);
    assert!(matches!(
        request,
        RelayPeerRequest::ReconcileLeasedPromptReceipt {
            leased_agent_id,
            home_prompt_id,
            ..
        } if leased_agent_id.as_str() == LEASED_AGENT_ID
            && home_prompt_id.as_str() == prompt_id.as_str()
    ));
    acknowledge_peer_request(
        &relay_state,
        receipt_request_id,
        &worker_private_key,
        &home_public_key,
        RelayPeerResponse::LeasedPromptReceiptQueried {
            receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                home_prompt_id: "different-home-prompt".to_string(),
                worker_provider_run_id: "different-worker-run".to_string(),
                phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                target_home_prompt_id: None,
                execution_lease_id: None,
            }),
        },
    )
    .await;
    assert!(first_recovery
        .await
        .expect("first receipt recovery should join")
        .expect("unmatched receipt should keep recovery held"));
    let held_prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &runtime
                .owned
                .session_store
                .get_session(&dispatch.session_id)
                .expect("home session should remain available"),
            &dispatch.agent_id,
        )
        .expect("the exact home prompt should remain held");
    assert_eq!(held_prompt.id(), prompt_id.as_str());
    assert_eq!(
        held_prompt.status(),
        crate::session::PromptStatus::Cancelling
    );
    assert_eq!(
        held_prompt.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
    );
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&dispatch.agent_id)
            .expect("home agent should remain available")
            .remote_execution()
            .and_then(|remote| remote.active_worker_provider_run_id.as_deref()),
        None,
        "an unrelated receipt must not bind a provider run"
    );

    // The worker gives no word that ends the turn, so the home does and owes the worker a stop.
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("home session should remain available");
            if runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .is_none()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the home should end the stopped turn without the worker");
    assert_eq!(runtime.unstopped_worker_runs_for_test(), 1);

    let (receipt_request_id, target_id, request) = next_peer_request(
        &mut peer_requests,
        &worker_private_key,
        "receipt question of the owed stop",
    )
    .await;
    assert_eq!(target_id, WORKER_ID);
    assert!(matches!(
        request,
        RelayPeerRequest::ReconcileLeasedPromptReceipt {
            leased_agent_id,
            home_prompt_id,
            ..
        } if leased_agent_id.as_str() == LEASED_AGENT_ID
            && home_prompt_id.as_str() == prompt_id.as_str()
    ));
    acknowledge_peer_request(
        &relay_state,
        receipt_request_id,
        &worker_private_key,
        &home_public_key,
        RelayPeerResponse::LeasedPromptReceiptQueried {
            receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                home_prompt_id: prompt_id.clone(),
                worker_provider_run_id: WORKER_RUN_ID.to_string(),
                phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                target_home_prompt_id: None,
                execution_lease_id: Some("worker-lease-cancel-ack".to_string()),
            }),
        },
    )
    .await;

    let (cancel_request_id, target_id, request) = next_peer_request(
        &mut peer_requests,
        &worker_private_key,
        "run-bound cancellation after exact receipt",
    )
    .await;
    assert_eq!(target_id, WORKER_ID);
    let RelayPeerRequest::CancelLeasedPrompt {
        leased_agent_id,
        home_prompt_id,
        worker_provider_run_id,
    } = request
    else {
        panic!("expected one CancelLeasedPrompt after worker ACK, got {request:?}");
    };
    assert_eq!(leased_agent_id, LEASED_AGENT_ID);
    assert_eq!(home_prompt_id, prompt_id);
    assert_eq!(worker_provider_run_id, WORKER_RUN_ID);
    acknowledge_peer_request(
        &relay_state,
        cancel_request_id,
        &worker_private_key,
        &home_public_key,
        RelayPeerResponse::LeasedPromptCancelled {
            cancellation: crate::session::PromptCancellation {
                prompt: worker_prompt,
                started_next: None,
            },
        },
    )
    .await;

    assert_eq!(
        runtime.unstopped_worker_runs_for_test(),
        1,
        "the worker took the stop, and its run is not over yet"
    );
    assert!(
        peer_requests.try_recv().is_err(),
        "the home kernel must forward one cancellation request without replay"
    );
}

#[tokio::test]
async fn stop_ends_a_turn_at_home_when_its_worker_runs_an_older_connection_format() {
    // Row 1891: the home was updated while the turn ran, and its worker was not. Nothing can be sent
    // to that worker, but the turn is over for the person, and the worker is still owed the stop.
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::config::DaemonConfig::for_tests())
            .expect("home app should bootstrap with an authenticated Codex test profile");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            crate::session::CreateSessionRequest::new(
                "older-format-workspace",
                "older-format-worktree",
            )
            .with_agent_defaults(
                crate::session::SessionAgentDefaults::new("codex").with_model("gpt-test"),
            ),
        )
        .expect("home session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "older-format-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("home attachment should be created");
    app.agents
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: WORKER_ID.to_string(),
                worker_machine_id: "worker-machine-older-format".to_string(),
                execution_lease_id: "worker-lease-older-format".to_string(),
                leased_agent_id: LEASED_AGENT_ID.to_string(),
                active_worker_provider_run_id: Some(WORKER_RUN_ID.to_string()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::MINIMUM_RELAY_PEER_RUNTIME_VERSION - 1,
                ),
                worker_worktree_id: None,
            },
        )
        .expect("home agent should bind to the fake worker");
    let crate::session::PromptSubmissionOutcome::Started {
        prompt: active_prompt,
    } = app
        .prompt_owner_submit_prepared_prompt(
            session.id(),
            crate::session::PromptQueueItem::new(
                "older-format-active-prompt",
                attachment.id(),
                agent.id(),
                "work on the other machine",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .expect("active remote prompt should be admitted")
    else {
        panic!("remote prompt should become active immediately");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        active_prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(WORKER_RUN_ID.to_string()),
        None,
    )
    .expect("the turn should be bound to its run");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    let stopped = runtime
        .cancel_remote_agent_prompt_if_remote(
            &session_id,
            &agent_id,
            &attachment_id,
            Some(active_prompt.id()),
            None,
        )
        .await
        .expect("Stop must not fail because the worker is older")
        .expect("Stop must name the turn it ended");

    assert_eq!(stopped.cancellation.prompt.id(), active_prompt.id());
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("home session should remain available");
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .is_none(),
        "the stopped turn must be over at home"
    );
    assert_eq!(runtime.unstopped_worker_runs_for_test(), 1);
}

#[tokio::test]
async fn resumed_remote_cancellation_fences_to_the_expected_prompt() {
    // MP-08: ACK-settlement and receipt-reconciliation resume cancellation for a specific
    // prompt; when its queued successor became active meanwhile, nothing may be cancelled.
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::config::DaemonConfig::for_tests())
            .expect("home app should bootstrap with an authenticated Codex test profile");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            crate::session::CreateSessionRequest::new(
                "resume-fence-workspace",
                "resume-fence-worktree",
            )
            .with_agent_defaults(
                crate::session::SessionAgentDefaults::new("codex").with_model("gpt-test"),
            ),
        )
        .expect("home session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "resume-fence-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("home attachment should be created");
    app.agents
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: WORKER_ID.to_string(),
                worker_machine_id: "worker-machine-resume-fence".to_string(),
                execution_lease_id: "worker-lease-resume-fence".to_string(),
                leased_agent_id: LEASED_AGENT_ID.to_string(),
                active_worker_provider_run_id: Some(WORKER_RUN_ID.to_string()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .expect("home agent should bind to the fake worker");
    let crate::session::PromptSubmissionOutcome::Started {
        prompt: active_prompt,
    } = app
        .prompt_owner_submit_prepared_prompt(
            session.id(),
            crate::session::PromptQueueItem::new(
                "resume-fence-active-prompt",
                attachment.id(),
                agent.id(),
                "the successor that is now active",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .expect("active remote prompt should be admitted")
    else {
        panic!("remote prompt should become active immediately");
    };
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    let result = runtime
        .cancel_remote_agent_prompt_if_remote(
            &session_id,
            &agent_id,
            &attachment_id,
            Some("resume-fence-settled-prompt"),
            None,
        )
        .await;

    assert!(
        matches!(result, Ok(None) | Err(DaemonError::NoActivePrompt { .. })),
        "a settled prompt's resumed cancellation must not select its successor: {:?}",
        result.as_ref().err()
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("home session should remain available");
    assert_eq!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .map(|prompt| prompt.id().to_string()),
        Some(active_prompt.id().to_string()),
        "the successor prompt must remain active and uncancelled"
    );
}
