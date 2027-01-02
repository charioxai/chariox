// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;
#[allow(unused_imports)]
use crate::runtime::state::KernelRuntimeOwnedStateUpperTestExt as _;
use crate::transport::relay_peer::{
    LeasedPromptReceipt, LeasedPromptReceiptPhase, LeasedPromptRejection,
};

#[test]
fn native_refresh_pending_retries_only_the_exact_pre_admission_relay_error() {
    let worker = DaemonError::LocalTransport {
        operation: "remote runtime tool catalog reload",
        message: "native_runtime_catalog_refresh_pending: refresh needed".into(),
    };
    assert!(remote_prompt_error_should_retry_transport(&worker));
    for operation in [
        "read relay peer response",
        "read temporary relay peer response",
    ] {
        let transmitted = DaemonError::LocalTransport {
            operation,
            message: worker.to_string(),
        };
        assert!(remote_prompt_error_should_retry_transport(&transmitted));
    }
    assert!(!remote_prompt_error_should_retry_transport(
        &DaemonError::LocalTransport {
            operation: "submit remote prepared prompt",
            message: worker.to_string(),
        }
    ));
}

// MP-08 / MP-10 A10-S02 (amint r17 live): a relay socket aborted under a
// partition ended the home's projection drain instead of waiting for the worker.
#[test]
fn an_aborted_relay_socket_is_a_transient_transport_error() {
    let aborted = DaemonError::LocalTransport {
        operation: "read temporary relay peer response",
        message: "IO error: Software caused connection abort (os error 103)".into(),
    };
    assert!(remote_prompt_error_should_retry_transport(&aborted));
}

// Row 787 (20A7 11-29 07:11Z): the home's projection drain stopped for good on
// Cloud's 500 and 429 while it looked up the worker's relay, so the turn stayed
// Running after its worker finished.
#[test]
fn a_cloud_outage_or_rate_limit_finding_the_relay_is_transient() {
    let cloud = |message: &str| DaemonError::LocalTransport {
        operation: "cloud relay request",
        message: message.into(),
    };
    let outage = cloud("cloud relay request failed with 500: cloud_api_code=internal_error");
    let limited = cloud(
        "cloud relay request failed with 429: cloud_api_code=rate_limited: Rate limit exceeded, retry in 16 seconds",
    );
    assert!(remote_prompt_error_should_retry_transport(&outage));
    assert!(remote_prompt_error_should_retry_transport(&limited));
    assert_eq!(
        crate::transport::relay_client::cloud_retry_hint(&limited.to_string()),
        Some(std::time::Duration::from_secs(16))
    );
    assert!(!remote_prompt_error_should_retry_transport(&cloud(
        "cloud relay request failed with 403: cloud_api_code=authorization_denied: not your kernel"
    )));
}

use std::sync::Arc;

use crate::app::{DaemonApp, KernelPreparedPromptSubmission};
use crate::attachment::{AttachRequest, ClientCapabilityLevel};
use crate::session::{CreateSessionRequest, PromptQueueItem, PromptStatus};
use chariox_relay::protocol::RelayEnvelope;
use tokio::sync::Mutex;

const CANCELLATION_GUARD_RELAY_URL: &str = "ws://127.0.0.1:43179";
const CANCELLATION_GUARD_WORKER_ID: &str = "worker-cancel-before-submit";
const CANCELLATION_GUARD_LEASED_AGENT_ID: &str = "leased-agent-cancel-before-submit";

async fn owned_runtime_state(app: &Arc<Mutex<DaemonApp>>) -> KernelRuntimeState {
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
        let app_locked = app.lock().await;
        (
            app_locked.config_projection_store(),
            app_locked.session_state_store(),
            app_locked.agents().clone(),
            app_locked.attachments().clone(),
            app_locked.providers().clone(),
            app_locked.provider_process_tracking_store(),
            app_locked.slices(),
            app_locked.session_state_projection_store(),
            app_locked.provider_run_projection_store(),
            app_locked.operational_history_store(),
            app_locked.durable_state_store(),
            app_locked.prompt_state_owner(),
            app_locked.active_turn_store(),
            app_locked.prompt_activity_store(),
            app_locked.prompt_workspace_claim_store(),
            app_locked.structured_output_record_store(),
            app_locked.terminal_stream_store(),
            app_locked.workflow_design_event_store(),
            app_locked.metaagent_event_store(),
            app_locked.workspace_coordinator(),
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

async fn receive_fake_worker_request(
    receiver: &mut tokio::sync::mpsc::Receiver<RelayEnvelope>,
    worker_private_key: &str,
) -> (String, crate::transport::relay_peer::RelayPeerRequest) {
    let envelope = tokio::time::timeout(std::time::Duration::from_secs(2), receiver.recv())
        .await
        .expect("fake relay should receive the peer request")
        .expect("fake relay request channel should remain open");
    let RelayEnvelope::DaemonPeerRequest {
        request_id,
        encrypted_request,
        ..
    } = envelope
    else {
        panic!("expected a daemon peer request");
    };
    let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
        worker_private_key,
        &encrypted_request,
    )
    .expect("fake worker should decrypt the peer request");
    let request =
        serde_json::from_slice(&decrypted.plaintext).expect("fake worker request should decode");
    (request_id, request)
}

#[tokio::test]
async fn cancelling_accepted_remote_prompt_never_sends_submit_request() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.relay_url = Some(CANCELLATION_GUARD_RELAY_URL.to_string());
    config.relay_token = Some("cancel-before-submit-test-token".to_string());
    let worker_config = crate::config::DaemonConfig::for_tests();

    let mut app = DaemonApp::bootstrap(config).expect("home app should bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "cancel-before-submit-workspace",
            "cancel-before-submit-worktree",
        ))
        .expect("home session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "cancel-before-submit-client",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("home attachment should be created");
    app.agents
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: CANCELLATION_GUARD_WORKER_ID.to_string(),
                worker_machine_id: "worker-machine-cancel-before-submit".to_string(),
                execution_lease_id: "lease-cancel-before-submit".to_string(),
                leased_agent_id: CANCELLATION_GUARD_LEASED_AGENT_ID.to_string(),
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

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let mut submission = runtime
        .owned
        .submit_remote_prepared_prompt(&KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "pending:cancel-before-submit",
                &attachment_id,
                &agent_id,
                "this accepted prompt is cancelled before dispatch",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .expect("remote prompt should be admitted")
        .expect("remote prompt should produce a dispatch");
    let mut dispatch = submission
        .remote_dispatch
        .take()
        .expect("accepted remote prompt should carry a dispatch");
    assert_eq!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(
                &runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .expect("session should remain available"),
                &agent_id,
            )
            .expect("accepted prompt should remain active")
            .durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Accepted)
    );
    runtime
        .owned
        .begin_remote_prompt_cancellation(&session_id, &agent_id, &attachment_id)
        .expect("cancellation intent should persist before dispatch begins");

    let relay_state = Arc::clone(runtime.owned.relay_state());
    let (outgoing_tx, mut peer_requests, _event_rx) =
        crate::transport::relay_client::RelayOutgoingSender::channel(8);
    {
        let mut relay = relay_state.write().await;
        relay.test_set_connected_sender(outgoing_tx, CANCELLATION_GUARD_RELAY_URL);
        relay.remember_peer_public_key(
            CANCELLATION_GUARD_WORKER_ID,
            worker_config.relay_public_key.clone(),
        );
    }
    let worker_private_key = worker_config.relay_private_key.clone();
    let prompt = dispatch.prompt.clone();
    let submission = submit_remote_prompt_to_worker_with_binding_refresh(
        &runtime,
        &mut dispatch,
        prompt,
        Vec::new(),
    );
    tokio::pin!(submission);
    tokio::select! {
        result = &mut submission => {
            let error = result.expect_err("cancelled Accepted prompt must not be submitted");
            assert!(error.to_string().contains("cannot start remote dispatch"));
            assert!(
                peer_requests.try_recv().is_err(),
                "cancelled Accepted prompt must send no relay request"
            );
        }
        envelope = peer_requests.recv() => {
            let envelope = envelope.expect("fake relay should receive any unexpected request");
            let RelayEnvelope::DaemonPeerRequest {
                encrypted_request,
                ..
            } = envelope else {
                panic!("unexpected fake relay envelope: {envelope:?}");
            };
            let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
                &worker_private_key,
                &encrypted_request,
            )
            .expect("fake worker should decrypt an unexpected request");
            let request: crate::transport::relay_peer::RelayPeerRequest =
                serde_json::from_slice(&decrypted.plaintext)
                    .expect("fake worker request should decode");
            assert!(
                matches!(
                    request,
                    crate::transport::relay_peer::RelayPeerRequest::SubmitLeasedPrompt { .. }
                ),
                "unexpected relay request before SubmitLeasedPrompt: {request:?}"
            );
            panic!(
                "cancelled Accepted prompt sent SubmitLeasedPrompt before cancellation settled"
            );
        }
        _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
            panic!("dispatch neither rejected cancellation nor produced a test relay request");
        }
    }
}

#[tokio::test]
async fn connected_held_prompt_response_does_not_block_remote_manifest_sync() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.relay_url = Some(CANCELLATION_GUARD_RELAY_URL.to_string());
    config.relay_token = Some("manifest-lane-test-token".to_string());
    let home_public_key = config.relay_public_key.clone();
    let worker_config = crate::config::DaemonConfig::for_tests();

    let mut app = DaemonApp::bootstrap(config).expect("home app should bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "manifest-lane-workspace",
            "manifest-lane-worktree",
        ))
        .expect("home session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "manifest-lane-client",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("home attachment should be created");
    app.agents
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: CANCELLATION_GUARD_WORKER_ID.to_string(),
                worker_machine_id: "worker-machine-manifest-lane".to_string(),
                execution_lease_id: "lease-manifest-lane".to_string(),
                leased_agent_id: CANCELLATION_GUARD_LEASED_AGENT_ID.to_string(),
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

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let mut submission = runtime
        .owned
        .submit_remote_prepared_prompt(&KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "pending:manifest-lane",
                &attachment_id,
                &agent_id,
                "hold the worker response while manifest sync runs",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .expect("remote prompt should be admitted")
        .expect("remote prompt should produce a dispatch");
    let mut dispatch = submission
        .remote_dispatch
        .take()
        .expect("accepted remote prompt should carry a dispatch");
    let submitted_prompt = PromptQueueItem::new(
        format!("worker-{}", dispatch.prompt_id),
        "worker-attachment",
        &dispatch.leased_agent_id,
        dispatch.prompt.clone(),
        PromptStatus::Running,
    );

    let relay_state = Arc::clone(runtime.owned.relay_state());
    let (outgoing_tx, mut peer_requests, _event_rx) =
        crate::transport::relay_client::RelayOutgoingSender::channel(8);
    {
        let mut relay = relay_state.write().await;
        relay.test_set_connected_sender(outgoing_tx, CANCELLATION_GUARD_RELAY_URL);
        relay.remember_peer_public_key(
            CANCELLATION_GUARD_WORKER_ID,
            worker_config.relay_public_key.clone(),
        );
    }

    let submit_runtime = runtime.clone();
    let submit_prompt = dispatch.prompt.clone();
    let submit_task = tokio::spawn(async move {
        submit_remote_prompt_to_worker_with_binding_refresh(
            &submit_runtime,
            &mut dispatch,
            submit_prompt,
            Vec::new(),
        )
        .await
    });

    let (submit_request_id, request) =
        receive_fake_worker_request(&mut peer_requests, &worker_config.relay_private_key).await;
    assert!(
        matches!(
            &request,
            crate::transport::relay_peer::RelayPeerRequest::SubmitLeasedPrompt { .. }
        ),
        "first fake relay request should submit the held prompt: {request:?}"
    );

    let sync_runtime = runtime.clone();
    let sync_agent = runtime
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("home agent should remain available");
    let sync_task = tokio::spawn(async move {
        sync_runtime
            .sync_remote_extension_manifest_for_agent(&sync_agent, None, None)
            .await
    });

    let (manifest_request_id, request) =
        receive_fake_worker_request(&mut peer_requests, &worker_config.relay_private_key).await;
    assert_ne!(manifest_request_id, submit_request_id);
    let crate::transport::relay_peer::RelayPeerRequest::UpdateLeasedAgentRemoteExtensionManifest {
        leased_agent_id,
        ..
    } = request
    else {
        panic!("manifest sync should proceed while prompt response is held: {request:?}");
    };
    assert_eq!(leased_agent_id, CANCELLATION_GUARD_LEASED_AGENT_ID);

    let manifest_response = crate::transport::relay_peer::RelayPeerResponse::LeasedAgentRemoteExtensionManifestUpdated {
        leased_agent_id: leased_agent_id.clone(),
    };
    let encrypted_manifest_response = crate::transport::relay_crypto::encrypt_payload_for_peer(
        &worker_config.relay_private_key,
        &home_public_key,
        &serde_json::to_vec(&manifest_response).expect("manifest response should encode"),
    )
    .expect("fake worker should encrypt the manifest response");
    crate::transport::relay_client::resolve_pending_peer_response_for_test(
        &relay_state,
        manifest_request_id,
        CANCELLATION_GUARD_WORKER_ID.to_string(),
        encrypted_manifest_response,
    )
    .await;
    sync_task
        .await
        .expect("manifest sync task should not panic")
        .expect("manifest sync should succeed before prompt response is released");
    assert!(
        !submit_task.is_finished(),
        "the fake worker must still be holding the prompt response"
    );

    let submit_response = crate::transport::relay_peer::RelayPeerResponse::LeasedPromptSubmitted {
        provider_run_id: "provider-run-manifest-lane".to_string(),
        outcome: crate::session::PromptSubmissionOutcome::Started {
            prompt: submitted_prompt,
        },
    };
    let encrypted_submit_response = crate::transport::relay_crypto::encrypt_payload_for_peer(
        &worker_config.relay_private_key,
        &home_public_key,
        &serde_json::to_vec(&submit_response).expect("submit response should encode"),
    )
    .expect("fake worker should encrypt the submit response");
    crate::transport::relay_client::resolve_pending_peer_response_for_test(
        &relay_state,
        submit_request_id,
        CANCELLATION_GUARD_WORKER_ID.to_string(),
        encrypted_submit_response,
    )
    .await;
    assert_eq!(
        submit_task
            .await
            .expect("prompt submission task should not panic")
            .expect("prompt submission should succeed")
            .expect("the prompt was relayed"),
        "provider-run-manifest-lane"
    );
}

/// A prompt on its way to a worker that has no room for another request (row 1858).
struct NoRoomWorker {
    runtime: KernelRuntimeState,
    requests: tokio::sync::mpsc::Receiver<RelayEnvelope>,
    home_public_key: String,
    worker: crate::config::DaemonConfig,
    session_id: String,
    agent_id: String,
    attachment_id: String,
    submission: tokio::task::JoinHandle<Result<Option<String>, DaemonError>>,
    _events: Box<dyn std::any::Any + Send>,
}

impl NoRoomWorker {
    async fn new() -> Self {
        let mut config = crate::config::DaemonConfig::for_tests();
        config.relay_url = Some(CANCELLATION_GUARD_RELAY_URL.to_string());
        config.relay_token = Some("no-room-test-token".to_string());
        let home_public_key = config.relay_public_key.clone();
        let worker = crate::config::DaemonConfig::for_tests();
        let mut app = DaemonApp::bootstrap(config).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("no-room", "no-room"))
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "no-room-client",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: CANCELLATION_GUARD_WORKER_ID.to_string(),
                    worker_machine_id: "worker-machine-no-room".to_string(),
                    execution_lease_id: "lease-no-room".to_string(),
                    leased_agent_id: CANCELLATION_GUARD_LEASED_AGENT_ID.to_string(),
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
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let mut dispatch = runtime
            .owned
            .submit_remote_prepared_prompt(&KernelPreparedPromptSubmission {
                session_id: session.id().to_string(),
                prompt: PromptQueueItem::new(
                    "pending:no-room",
                    attachment.id(),
                    agent.id(),
                    "say hello",
                    PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .unwrap()
            .unwrap()
            .remote_dispatch
            .take()
            .unwrap();
        let (outgoing, requests, events) =
            crate::transport::relay_client::RelayOutgoingSender::channel(8);
        {
            let mut relay = runtime.owned.relay_state().write().await;
            relay.test_set_connected_sender(outgoing, CANCELLATION_GUARD_RELAY_URL);
            // A worker that has answered before: a refusal does not make the home ask for its key.
            relay.pin_peer_public_key(
                CANCELLATION_GUARD_WORKER_ID,
                worker.relay_public_key.clone(),
            );
        }
        let submit = runtime.clone();
        let submission = tokio::spawn(async move {
            let prompt = dispatch.prompt.clone();
            submit_remote_prompt_to_worker_with_binding_refresh(
                &submit,
                &mut dispatch,
                prompt,
                Vec::new(),
            )
            .await
        });
        Self {
            runtime,
            requests,
            home_public_key,
            worker,
            session_id: session.id().to_string(),
            agent_id: agent.id().to_string(),
            attachment_id: attachment.id().to_string(),
            submission,
            _events: Box::new(events),
        }
    }

    async fn request(&mut self) -> (String, RelayPeerRequest) {
        receive_fake_worker_request(&mut self.requests, &self.worker.relay_private_key).await
    }

    async fn refuse(&self, request_id: String) {
        self.fail(request_id, "peer_dedup_capacity_exhausted").await;
    }

    async fn fail(&self, request_id: String, code: &str) {
        crate::transport::relay_client::resolve_pending_peer_error_for_test(
            self.runtime.owned.relay_state(),
            request_id,
            CANCELLATION_GUARD_WORKER_ID.to_string(),
            chariox_relay::protocol::RelayError {
                code: code.into(),
                message: format!("the worker test answers {code}"),
                retryable: code != "leased_agent_not_found",
            },
        )
        .await;
    }

    async fn answer(&self, request_id: String, response: RelayPeerResponse) {
        let encrypted = crate::transport::relay_crypto::encrypt_payload_for_peer(
            &self.worker.relay_private_key,
            &self.home_public_key,
            &serde_json::to_vec(&response).unwrap(),
        )
        .unwrap();
        crate::transport::relay_client::resolve_pending_peer_response_for_test(
            self.runtime.owned.relay_state(),
            request_id,
            CANCELLATION_GUARD_WORKER_ID.to_string(),
            encrypted,
        )
        .await;
    }

    async fn answer_receipt(&self, request_id: String, receipt: Option<LeasedPromptReceipt>) {
        self.answer(
            request_id,
            RelayPeerResponse::LeasedPromptReceiptQueried { receipt },
        )
        .await;
    }

    async fn accept(&self, request_id: String, prompt: String, run: &str) {
        self.answer(
            request_id,
            RelayPeerResponse::LeasedPromptSubmitted {
                provider_run_id: run.into(),
                outcome: crate::session::PromptSubmissionOutcome::Started {
                    prompt: PromptQueueItem::new(
                        "worker-prompt",
                        "worker-attachment",
                        CANCELLATION_GUARD_LEASED_AGENT_ID,
                        prompt,
                        PromptStatus::Running,
                    ),
                },
            },
        )
        .await;
    }

    /// The prompt goes out on the direct connection, which breaks before any answer.
    async fn lose_the_submission(&mut self) -> String {
        let (id, request) = self.request().await;
        let (home_prompt_id, _) = submitted_prompt(request);
        self.fail(
            id,
            crate::transport::relay_client::PEER_DIRECT_DISCONNECTED_CODE,
        )
        .await;
        home_prompt_id
    }

    fn receipt(&self, phase: LeasedPromptReceiptPhase, run: &str) -> LeasedPromptReceipt {
        LeasedPromptReceipt {
            home_prompt_id: self.active_prompt().unwrap().id().to_string(),
            worker_provider_run_id: run.into(),
            phase,
            target_home_prompt_id: None,
            execution_lease_id: Some("lease-no-room".into()),
        }
    }

    fn active_prompt(&self) -> Option<PromptQueueItem> {
        let session = self
            .runtime
            .owned
            .session_store
            .get_session(&self.session_id)
            .unwrap();
        self.runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &self.agent_id)
    }
}

fn submitted_prompt(request: RelayPeerRequest) -> (String, String) {
    match request {
        RelayPeerRequest::SubmitLeasedPrompt {
            leased_agent_id,
            prompt,
            git_context: Some(context),
            ..
        } => {
            assert_eq!(leased_agent_id, CANCELLATION_GUARD_LEASED_AGENT_ID);
            (context.home_prompt_id, prompt)
        }
        other => panic!("expected the prompt: {other:?}"),
    }
}

fn asks_whether_it_arrived(request: &RelayPeerRequest, prompt: &str) -> bool {
    matches!(request, RelayPeerRequest::GetLeasedPromptReceipt { leased_agent_id, home_prompt_id }
        if leased_agent_id == CANCELLATION_GUARD_LEASED_AGENT_ID && home_prompt_id == prompt)
}

fn asks_for_the_final_word(request: &RelayPeerRequest, prompt: &str) -> bool {
    matches!(request, RelayPeerRequest::ReconcileLeasedPromptReceipt { home_prompt_id, .. }
        if home_prompt_id == prompt)
}

/// Row 2104: the person does not have to send a message again that never arrived. The worker is
/// asked until it is back; on its word the same prompt goes to the same leased agent.
#[tokio::test]
async fn a_prompt_that_never_arrived_is_sent_again_on_the_workers_word() {
    let mut world = NoRoomWorker::new().await;
    let prompt_id = world.lose_the_submission().await;
    for _ in 0..2 {
        let (id, request) = world.request().await;
        assert!(
            asks_whether_it_arrived(&request, &prompt_id),
            "without the worker's word nothing is sent again: {request:?}"
        );
        assert!(
            world
                .active_prompt()
                .unwrap()
                .durable_delivery_reconciliation_pending(),
            "in doubt until the worker answers, also for a home that restarts now"
        );
        world.fail(id, "target_not_connected").await;
    }
    let (id, request) = world.request().await;
    assert!(asks_whether_it_arrived(&request, &prompt_id), "{request:?}");
    world.answer_receipt(id, None).await;

    let (id, request) = world.request().await;
    let (again, prompt) = submitted_prompt(request);
    assert_eq!(
        again, prompt_id,
        "the worker can tell a late copy by its id"
    );
    assert!(prompt.contains("say hello"));
    assert!(!world
        .active_prompt()
        .unwrap()
        .durable_delivery_reconciliation_pending());
    world.accept(id, prompt, "run-second-try").await;
    let run = world.submission.await.unwrap().unwrap();
    assert_eq!(run.as_deref(), Some("run-second-try"));
    assert!(world.requests.try_recv().is_err(), "sent once more");
}

/// The worker may need nearly the whole retry window to say that the prompt never arrived. A
/// passing refusal of the second try is then still retried, not shown as a failed message.
#[tokio::test]
async fn a_second_try_after_a_long_question_has_its_own_time_to_retry() {
    let mut world = NoRoomWorker::new().await;
    let prompt_id = world.lose_the_submission().await;
    tokio::time::pause();
    let asked_at = tokio::time::Instant::now();
    loop {
        let (id, request) = world.request().await;
        assert!(asks_whether_it_arrived(&request, &prompt_id), "{request:?}");
        if asked_at.elapsed() >= std::time::Duration::from_secs(27) {
            world.answer_receipt(id, None).await;
            break;
        }
        world.fail(id, "target_not_connected").await;
        // Longer than the longest pause between two questions, shorter than a question's limit.
        tokio::time::sleep(std::time::Duration::from_millis(2_100)).await;
    }
    let (id, request) = world.request().await;
    assert_eq!(submitted_prompt(request).0, prompt_id);
    tokio::time::advance(std::time::Duration::from_secs(4)).await;
    assert!(remote_prompt_transport_retry_window_expired(
        asked_at.elapsed()
    ));
    world.fail(id, "target_not_connected").await;

    let (id, request) = tokio::select! {
        next = receive_fake_worker_request(&mut world.requests, &world.worker.relay_private_key) => next,
        ended = &mut world.submission => panic!("the refused second try ended the message: {ended:?}"),
    };
    let (again, prompt) = submitted_prompt(request);
    assert_eq!(again, prompt_id);
    world.accept(id, prompt, "run-third-send").await;
    let run = world.submission.await.unwrap().unwrap();
    assert_eq!(run.as_deref(), Some("run-third-send"));
}

#[tokio::test]
async fn a_prompt_that_arrived_is_not_sent_again_when_its_answer_is_lost() {
    let mut world = NoRoomWorker::new().await;
    let prompt_id = world.lose_the_submission().await;
    let (id, request) = world.request().await;
    assert!(asks_whether_it_arrived(&request, &prompt_id), "{request:?}");
    let running = world.receipt(LeasedPromptReceiptPhase::Active, "run-first-try");
    world.answer_receipt(id, Some(running.clone())).await;
    let (id, request) = world.request().await;
    assert!(asks_for_the_final_word(&request, &prompt_id), "{request:?}");
    world.answer_receipt(id, Some(running)).await;
    let run = world.submission.await.unwrap().unwrap();
    assert_eq!(run.as_deref(), Some("run-first-try"));
    assert!(world.requests.try_recv().is_err(), "never sent again");
}

#[tokio::test]
async fn a_prompt_whose_answer_is_lost_twice_is_not_sent_a_third_time() {
    let mut world = NoRoomWorker::new().await;
    let prompt_id = world.lose_the_submission().await;
    let (id, _) = world.request().await;
    world.answer_receipt(id, None).await;
    assert_eq!(world.lose_the_submission().await, prompt_id);
    let (id, request) = world.request().await;
    assert!(asks_for_the_final_word(&request, &prompt_id), "{request:?}");
    let never = world.receipt(
        LeasedPromptReceiptPhase::AdmissionRejected(LeasedPromptRejection::NotReceived),
        "",
    );
    world.answer_receipt(id, Some(never)).await;
    let ended = world.submission.await.unwrap();
    assert!(
        matches!(ended, Err(DaemonError::RemotePromptRejected { .. })),
        "{ended:?}"
    );
    assert!(world.requests.try_recv().is_err());
}

/// A worker that restarted no longer holds the leased agent. Its final word fences off a late copy
/// before the home looks for a new leased agent; here none is to be found.
#[tokio::test]
async fn a_worker_without_the_agent_gives_its_final_word_before_the_agent_is_renewed() {
    let mut world = NoRoomWorker::new().await;
    let prompt_id = world.lose_the_submission().await;
    let (id, request) = world.request().await;
    assert!(asks_whether_it_arrived(&request, &prompt_id), "{request:?}");
    world.fail(id, "leased_agent_not_found").await;
    let (id, request) = world.request().await;
    assert!(asks_for_the_final_word(&request, &prompt_id), "{request:?}");
    let never = world.receipt(
        LeasedPromptReceiptPhase::AdmissionRejected(LeasedPromptRejection::NotReceived),
        "",
    );
    world.answer_receipt(id, Some(never)).await;
    let ended = tokio::time::timeout(std::time::Duration::from_secs(60), &mut world.submission)
        .await
        .expect("the renewal ends")
        .unwrap()
        .expect_err("there is no worker to renew the agent on");
    assert!(
        !matches!(ended, DaemonError::RemotePromptRejected { .. })
            && !remote_prompt_error_is_reconciliation_pending(&ended),
        "the renewal's own error, not the lost submission's: {ended:?}"
    );
    assert!(
        world.requests.try_recv().is_err(),
        "the lost agent is not sent the prompt"
    );
}

#[tokio::test]
async fn stop_while_the_worker_is_asked_keeps_the_prompt_from_going_out_again() {
    let mut world = NoRoomWorker::new().await;
    let prompt_id = world.lose_the_submission().await;
    let (id, request) = world.request().await;
    assert!(asks_whether_it_arrived(&request, &prompt_id), "{request:?}");
    world
        .runtime
        .owned
        .begin_remote_prompt_cancellation(&world.session_id, &world.agent_id, &world.attachment_id)
        .unwrap();
    world
        .runtime
        .end_stopped_remote_prompt(&world.session_id, &world.agent_id, &prompt_id)
        .unwrap()
        .expect("Stop ends the turn at home");
    world.answer_receipt(id, None).await;
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), &mut world.submission)
        .await
        .expect("a stopped prompt does not wait")
        .unwrap();
    assert!(
        matches!(ended, Err(DaemonError::NoActivePrompt { .. })),
        "{ended:?}"
    );
    while let Ok(envelope) = world.requests.try_recv() {
        let RelayEnvelope::DaemonPeerRequest {
            encrypted_request, ..
        } = envelope
        else {
            continue;
        };
        let sent = crate::transport::relay_crypto::decrypt_payload_for_private_key(
            &world.worker.relay_private_key,
            &encrypted_request,
        )
        .unwrap();
        let request: RelayPeerRequest = serde_json::from_slice(&sent.plaintext).unwrap();
        assert!(
            !matches!(request, RelayPeerRequest::SubmitLeasedPrompt { .. }),
            "the stopped prompt was sent again"
        );
    }
}

#[tokio::test]
async fn a_prompt_refused_for_lack_of_room_is_sent_again_and_arrives_once() {
    let mut world = NoRoomWorker::new().await;
    for _ in 0..3 {
        let (id, request) = world.request().await;
        assert!(
            matches!(&request, RelayPeerRequest::SubmitLeasedPrompt { prompt, .. } if prompt.contains("say hello")),
            "a refused prompt must be sent again, not asked about: {request:?}"
        );
        assert!(
            !world
                .active_prompt()
                .unwrap()
                .durable_delivery_reconciliation_pending(),
            "a refused prompt is not in doubt"
        );
        world.refuse(id).await;
    }
    let (id, request) = world.request().await;
    let RelayPeerRequest::SubmitLeasedPrompt { prompt, .. } = request else {
        panic!("a refused prompt must be sent again: {request:?}");
    };
    world.accept(id, prompt, "run-with-room").await;
    let run = world.submission.await.unwrap().unwrap();
    assert_eq!(run.as_deref(), Some("run-with-room"));
    assert!(world.requests.try_recv().is_err(), "sent once more");
}

/// Stop ends the turn at home while its prompt is still being sent again. The next message is
/// the agent's turn by then, and neither the refusal nor the old submission may touch it.
#[tokio::test]
async fn stop_ends_a_prompt_refused_for_lack_of_room_and_leaves_the_next_one() {
    let mut world = NoRoomWorker::new().await;
    let (id, _) = world.request().await;
    let stopped = world.active_prompt().unwrap();
    world
        .runtime
        .owned
        .submit_remote_prepared_prompt(&KernelPreparedPromptSubmission {
            session_id: world.session_id.clone(),
            prompt: PromptQueueItem::new(
                "pending:next",
                &world.attachment_id,
                &world.agent_id,
                "the next message",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .unwrap()
        .unwrap();
    world
        .runtime
        .owned
        .begin_remote_prompt_cancellation(&world.session_id, &world.agent_id, &world.attachment_id)
        .unwrap();
    world
        .runtime
        .end_stopped_remote_prompt(&world.session_id, &world.agent_id, stopped.id())
        .unwrap()
        .expect("Stop ends the turn at home");
    world.refuse(id).await;
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), &mut world.submission)
        .await
        .expect("a stopped prompt must not wait for room")
        .unwrap();
    assert!(
        matches!(ended, Err(DaemonError::NoActivePrompt { .. })),
        "{ended:?}"
    );
    let next = world.active_prompt().expect("the next message's turn");
    assert_eq!(next.prompt(), "the next message");
    assert_ne!(next.status(), PromptStatus::Cancelling);
    let watched = tokio::time::Instant::now() + std::time::Duration::from_millis(1_500);
    while let Ok((_, request)) = tokio::time::timeout_at(watched, world.request()).await {
        assert!(
            !matches!(&request, RelayPeerRequest::SubmitLeasedPrompt { prompt, .. } if prompt.contains("say hello")),
            "the stopped prompt was sent again"
        );
    }
}

/// Every other request, here the question for a prompt's receipt, waits for room by itself.
#[tokio::test]
async fn a_question_refused_for_lack_of_room_is_asked_again_in_its_time() {
    let mut world = NoRoomWorker::new().await;
    let _ = world.request().await;
    let relay = Arc::clone(world.runtime.owned.relay_state());
    let config = world.runtime.config_snapshot().await;
    let key = world.worker.relay_public_key.clone();
    let asked = tokio::spawn(async move {
        crate::transport::relay_client::send_peer_request_to_known_kernel_via_relay_with_timeout(
            &config,
            &relay,
            ClientTarget {
                daemon_id: Some(CANCELLATION_GUARD_WORKER_ID.into()),
                daemon_alias: None,
            },
            &key,
            RelayPeerRequest::Ping {
                value: "room?".into(),
            },
            std::time::Duration::from_secs(5),
        )
        .await
    });
    let (id, _) = world.request().await;
    world.refuse(id).await;
    let (id, request) = world.request().await;
    assert!(matches!(request, RelayPeerRequest::Ping { .. }));
    let pong = RelayPeerResponse::Pong {
        value: "room?".into(),
        daemon_id: CANCELLATION_GUARD_WORKER_ID.into(),
        relay_peer_protocol_version: None,
    };
    world.answer(id, pong).await;
    assert!(matches!(
        asked.await.unwrap(),
        Ok(RelayPeerResponse::Pong { .. })
    ));
    world.submission.abort();
}

// MP-08/MP-10/MP-11: shared PromptOrigin is also part of the peer contract.
#[tokio::test]
async fn trigger_origins_cross_only_the_versioned_peer_boundary() {
    for origin in [
        crate::session::PromptOrigin::Schedule,
        crate::session::PromptOrigin::Http,
        crate::session::PromptOrigin::Notification,
    ] {
        trigger_origin_peer_submission(
            origin,
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            true,
        )
        .await;
        trigger_origin_peer_submission(origin, 239, false).await;
    }
}

// MP-08/MP-10/MP-11: peer 380 predates the `http` prompt origin; a worker there cannot read it.
const PEER_BEFORE_HTTP_ORIGIN: u32 = 380;

#[tokio::test]
async fn http_origin_is_refused_for_a_worker_before_the_http_peer_boundary() {
    trigger_origin_peer_submission(
        crate::session::PromptOrigin::Http,
        PEER_BEFORE_HTTP_ORIGIN,
        false,
    )
    .await;
}

async fn trigger_origin_peer_submission(
    origin: crate::session::PromptOrigin,
    version: u32,
    supported: bool,
) {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.relay_url = Some(CANCELLATION_GUARD_RELAY_URL.to_string());
    config.relay_token = Some("manifest-lane-test-token".to_string());
    let home_public_key = config.relay_public_key.clone();
    let worker_config = crate::config::DaemonConfig::for_tests();

    let mut app = DaemonApp::bootstrap(config).expect("home app should bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "manifest-lane-workspace",
            "manifest-lane-worktree",
        ))
        .expect("home session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "manifest-lane-client",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("home attachment should be created");
    app.agents
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: CANCELLATION_GUARD_WORKER_ID.to_string(),
                worker_machine_id: "worker-machine-manifest-lane".to_string(),
                execution_lease_id: "lease-manifest-lane".to_string(),
                leased_agent_id: CANCELLATION_GUARD_LEASED_AGENT_ID.to_string(),
                active_worker_provider_run_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(version),
                worker_worktree_id: None,
            },
        )
        .expect("home agent should bind to the fake worker");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let mut submission = runtime
        .owned
        .submit_remote_prepared_prompt(&KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "pending:manifest-lane",
                &attachment_id,
                &agent_id,
                "hold the worker response while manifest sync runs",
                PromptStatus::Queued,
            )
            .with_prompt_origin(origin),
            force_queue: false,
            refresh_projection: true,
        })
        .expect("remote prompt should be admitted")
        .expect("remote prompt should produce a dispatch");
    let mut dispatch = submission
        .remote_dispatch
        .take()
        .expect("accepted remote prompt should carry a dispatch");
    let submitted_prompt = PromptQueueItem::new(
        format!("worker-{}", dispatch.prompt_id),
        "worker-attachment",
        &dispatch.leased_agent_id,
        dispatch.prompt.clone(),
        PromptStatus::Running,
    );

    let relay_state = Arc::clone(runtime.owned.relay_state());
    let (outgoing_tx, mut peer_requests, _event_rx) =
        crate::transport::relay_client::RelayOutgoingSender::channel(8);
    {
        let mut relay = relay_state.write().await;
        relay.test_set_connected_sender(outgoing_tx, CANCELLATION_GUARD_RELAY_URL);
        relay.remember_peer_public_key(
            CANCELLATION_GUARD_WORKER_ID,
            worker_config.relay_public_key.clone(),
        );
    }

    let submit_runtime = runtime.clone();
    let submit_prompt = dispatch.prompt.clone();
    let submit_task = tokio::spawn(async move {
        submit_remote_prompt_to_worker_with_binding_refresh(
            &submit_runtime,
            &mut dispatch,
            submit_prompt,
            Vec::new(),
        )
        .await
    });

    if !supported {
        // Only the question for its format may cross to a worker that is still the older one.
        let (ping_id, request) =
            receive_fake_worker_request(&mut peer_requests, &worker_config.relay_private_key).await;
        let crate::transport::relay_peer::RelayPeerRequest::Ping { value } = request else {
            panic!("legacy worker was sent a trigger origin it cannot deserialize");
        };
        let pong = crate::transport::relay_peer::RelayPeerResponse::Pong {
            value,
            daemon_id: CANCELLATION_GUARD_WORKER_ID.to_string(),
            relay_peer_protocol_version: Some(version),
        };
        let encrypted_pong = crate::transport::relay_crypto::encrypt_payload_for_peer(
            &worker_config.relay_private_key,
            &home_public_key,
            &serde_json::to_vec(&pong).unwrap(),
        )
        .unwrap();
        crate::transport::relay_client::resolve_pending_peer_response_for_test(
            &relay_state,
            ping_id,
            CANCELLATION_GUARD_WORKER_ID.to_string(),
            encrypted_pong,
        )
        .await;
        let error = tokio::time::timeout(std::time::Duration::from_secs(3), submit_task)
            .await
            .expect("legacy worker refusal timed out")
            .unwrap()
            .expect_err("legacy worker must refuse new trigger origins");
        assert!(error
            .to_string()
            .contains("incompatible or legacy relay peer protocol"));
        assert!(
            peer_requests.try_recv().is_err(),
            "no request may cross the unsupported peer boundary"
        );
        return;
    }
    let (submit_request_id, request) =
        receive_fake_worker_request(&mut peer_requests, &worker_config.relay_private_key).await;
    let crate::transport::relay_peer::RelayPeerRequest::SubmitLeasedPrompt {
        git_context: Some(context),
        ..
    } = request
    else {
        panic!("trigger submission must carry its origin to the worker");
    };
    assert_eq!(context.prompt_origin, Some(origin));
    let value = serde_json::to_value(&context).unwrap();
    assert_eq!(
        value["prompt_origin"],
        serde_json::to_value(origin).unwrap()
    );
    let round_trip: crate::transport::relay_peer::RemoteGitTurnContext =
        serde_json::from_value(value).unwrap();
    assert_eq!(round_trip.prompt_origin, Some(origin));
    let submit_response = crate::transport::relay_peer::RelayPeerResponse::LeasedPromptSubmitted {
        provider_run_id: "provider-run-manifest-lane".to_string(),
        outcome: crate::session::PromptSubmissionOutcome::Started {
            prompt: submitted_prompt,
        },
    };
    let encrypted_submit_response = crate::transport::relay_crypto::encrypt_payload_for_peer(
        &worker_config.relay_private_key,
        &home_public_key,
        &serde_json::to_vec(&submit_response).expect("submit response should encode"),
    )
    .expect("fake worker should encrypt the submit response");
    crate::transport::relay_client::resolve_pending_peer_response_for_test(
        &relay_state,
        submit_request_id,
        CANCELLATION_GUARD_WORKER_ID.to_string(),
        encrypted_submit_response,
    )
    .await;
    assert_eq!(
        submit_task
            .await
            .expect("prompt submission task should not panic")
            .expect("prompt submission should succeed")
            .expect("the prompt was relayed"),
        "provider-run-manifest-lane"
    );
}

const WORKFLOW_CREDENTIAL_CANARY: &str = "workflow-submit-token-canary";

#[derive(Clone, Copy)]
enum WorkflowCredentialState {
    MissingVault,
    MissingCredential,
    Locked,
    Unlocked,
    ActiveWorkerRun,
}

struct WorkflowSubmissionFixture {
    runtime: KernelRuntimeState,
    dispatch: crate::app::KernelRemotePromptDispatch,
    root: std::path::PathBuf,
    previous_home: Option<std::ffi::OsString>,
}

impl WorkflowSubmissionFixture {
    fn new(credential_state: WorkflowCredentialState) -> Self {
        use crate::app::KernelSessionService;
        use crate::attachment::{AttachRequest, ClientCapabilityLevel};
        use crate::config::{CredentialVaultBackend, DaemonConfig};
        use crate::session::{CreateSessionRequest, DEFAULT_LOCAL_USER_ID};
        use std::sync::Arc;

        static NEXT_FIXTURE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let fixture_id = NEXT_FIXTURE_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "chariox-remote-workflow-submit-credential-{}-{}-{fixture_id}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let previous_home = std::env::var_os("CHARIOX_HOME");
        std::env::set_var("CHARIOX_HOME", &root);
        crate::secret::clear_vault_secret_process_cache().unwrap();

        let mut config = DaemonConfig::for_tests().with_session_history_root(root.join("history"));
        config.user_config.state.path = Some(root.join("state.db").display().to_string());
        config.user_config.history.operational.path =
            Some(root.join("operations.db").display().to_string());
        config.user_config.artifacts.operational.root =
            Some(root.join("artifacts").display().to_string());
        config.user_config.artifacts.operational.index_path =
            Some(root.join("artifacts.db").display().to_string());
        config.user_config.credential_vault.backend = CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path =
            root.join("credentials.vault").display().to_string();
        // A missing relay makes reaching transport distinguishable from failing credential
        // admission, without sending a SubmitLeasedPrompt to any worker.
        config.relay_url = None;
        let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
        let (session, _) = KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new(
                root.to_string_lossy(),
                root.to_string_lossy(),
            ))
            .unwrap();
        let profile = app
            .provider_account_profile_registry()
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Workflow submit fixture")
            .unwrap();
        crate::test_support::authenticate_provider_account(
            &app.provider_account_profile_registry(),
            DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile.profile_id,
        )
        .expect("workflow fixture account should be authenticated");
        let agent = KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "claude")
                    .with_account_profile(profile.profile_id.clone()),
            )
            .unwrap();
        let attachment = KernelSessionService::new(&mut app)
            .attach(AttachRequest::new(
                session.id(),
                "workflow-submit-credential-test",
                ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let vault_path = root.join("credentials.vault");
        if matches!(credential_state, WorkflowCredentialState::MissingCredential) {
            crate::secret::unlock_chariox_encrypted_vault(
                &vault_path,
                "fixture passphrase",
                crate::secret::VaultUnlockLease::KernelShutdown,
            )
            .unwrap();
        } else if matches!(
            credential_state,
            WorkflowCredentialState::Locked | WorkflowCredentialState::Unlocked
        ) {
            crate::secret::unlock_chariox_encrypted_vault(
                &vault_path,
                "fixture passphrase",
                crate::secret::VaultUnlockLease::KernelShutdown,
            )
            .unwrap();
            crate::provider::store_provider_account_credential(
                app.config(),
                DEFAULT_LOCAL_USER_ID,
                "claude",
                &profile.profile_id,
                WORKFLOW_CREDENTIAL_CANARY,
                false,
            )
            .unwrap();
            if matches!(credential_state, WorkflowCredentialState::Locked) {
                crate::secret::lock_chariox_encrypted_vault(&vault_path).unwrap();
                crate::secret::clear_vault_secret_process_cache().unwrap();
            }
        }
        app.agents()
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "workflow-worker".into(),
                    worker_machine_id: "workflow-worker-machine".into(),
                    execution_lease_id: "workflow-lease".into(),
                    leased_agent_id: "workflow-leased-agent".into(),
                    active_worker_provider_run_id: matches!(
                        credential_state,
                        WorkflowCredentialState::ActiveWorkerRun
                    )
                    .then(|| "already-active-worker-run".into()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .unwrap();

        let app = Arc::new(tokio::sync::Mutex::new(app));
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            app,
            crate::runtime::router::INTERACTIVE_COMMAND_QUEUE_LIMIT,
        );
        let runtime = router.runtime_state();
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let attachment_id = attachment.id().to_string();
        let submission = runtime
            .owned
            .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                session_id: session_id.clone(),
                prompt: crate::session::PromptQueueItem::new(
                    "pending:workflow-submit-credential",
                    &attachment_id,
                    &agent_id,
                    "workflow prompt credential admission",
                    crate::session::PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .unwrap()
            .unwrap();
        let mut dispatch = submission.remote_dispatch.unwrap();
        dispatch.workflow_context = Some(crate::execution_lease::RemoteWorkflowTurnContext {
            home_kernel_id: "home-kernel".into(),
            home_session_id: session_id,
            home_agent_id: agent_id,
            workflow_run_id: "workflow-run".into(),
            workflow_node_run_id: "workflow-node-run".into(),
            delivery_token: "workflow-delivery-token".into(),
        });
        Self {
            runtime,
            dispatch,
            root,
            previous_home,
        }
    }

    async fn submit(&mut self) -> Result<Option<String>, DaemonError> {
        let prompt = self.dispatch.prompt.clone();
        submit_remote_prompt_to_worker_with_binding_refresh(
            &self.runtime,
            &mut self.dispatch,
            prompt,
            Vec::new(),
        )
        .await
    }

    async fn submit_after_rejecting_vault_unlock(&self) -> Result<Option<String>, DaemonError> {
        let runtime = self.runtime.clone();
        let mut dispatch = self.dispatch.clone();
        let session_id = dispatch.session_id.clone();
        let agent_id = dispatch.agent_id.clone();
        let prompt = dispatch.prompt.clone();
        let submission = submit_remote_prompt_to_worker_with_binding_refresh(
            &runtime,
            &mut dispatch,
            prompt,
            Vec::new(),
        );
        tokio::pin!(submission);
        let mut completed_submission = None;
        let interaction = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let session = runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .expect("session should remain available");
                if let Some(interaction) = session.active_interaction_for_agent(&agent_id) {
                    break Some(interaction.clone());
                }
                tokio::select! {
                    result = &mut submission => {
                        completed_submission = Some(result);
                        return None;
                    }
                    _ = tokio::task::yield_now() => {}
                }
            }
        })
        .await
        .expect("locked vault should request a passphrase before transport");
        if let Some(result) = completed_submission {
            return result;
        }
        let interaction = interaction.expect("vault interaction should be observed");
        assert_eq!(interaction.title(), Some("Unlock Chariox Vault"));
        runtime
            .answer_terminal_runtime_interaction(
                &session_id,
                interaction.id(),
                "cancel",
                None,
                Some(
                    runtime
                        .owned
                        .session_store
                        .get_session(&session_id)
                        .unwrap()
                        .owner_user_id(),
                ),
                None,
                None,
                Some(crate::local::KernelConnectionClass::Terminal),
            )
            .await
            .expect("vault cancellation should resolve");
        submission.await
    }

    async fn submit_after_unlocking_vault(&self) -> Result<Option<String>, DaemonError> {
        let runtime = self.runtime.clone();
        let mut dispatch = self.dispatch.clone();
        let session_id = dispatch.session_id.clone();
        let agent_id = dispatch.agent_id.clone();
        let prompt = dispatch.prompt.clone();
        let submission = submit_remote_prompt_to_worker_with_binding_refresh(
            &runtime,
            &mut dispatch,
            prompt,
            Vec::new(),
        );
        tokio::pin!(submission);
        let mut completed_submission = None;
        let interaction = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let session = runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .expect("session should remain available");
                if let Some(interaction) = session.active_interaction_for_agent(&agent_id) {
                    break Some(interaction.clone());
                }
                tokio::select! {
                    result = &mut submission => {
                        completed_submission = Some(result);
                        return None;
                    }
                    _ = tokio::task::yield_now() => {}
                }
            }
        })
        .await
        .expect("locked vault should request a passphrase before transport");
        if let Some(result) = completed_submission {
            return result;
        }
        let interaction = interaction.expect("vault interaction should be observed");
        assert_eq!(interaction.title(), Some("Unlock Chariox Vault"));
        runtime
            .answer_terminal_runtime_interaction(
                &session_id,
                interaction.id(),
                "unlock_once",
                Some("fixture passphrase"),
                Some(
                    runtime
                        .owned
                        .session_store
                        .get_session(&session_id)
                        .unwrap()
                        .owner_user_id(),
                ),
                None,
                None,
                Some(crate::local::KernelConnectionClass::Terminal),
            )
            .await
            .expect("vault unlock should resolve");
        submission.await
    }

    async fn submit_after_cancelling_sign_in_card(&self) -> Result<Option<String>, DaemonError> {
        let runtime = self.runtime.clone();
        let mut dispatch = self.dispatch.clone();
        let session_id = dispatch.session_id.clone();
        let agent_id = dispatch.agent_id.clone();
        let prompt = dispatch.prompt.clone();
        let submission = submit_remote_prompt_to_worker_with_binding_refresh(
            &runtime,
            &mut dispatch,
            prompt,
            Vec::new(),
        );
        tokio::pin!(submission);
        let mut completed_submission = None;
        let interaction = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let session = runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .expect("session should remain available");
                if let Some(interaction) = session.active_interaction_for_agent(&agent_id) {
                    break Some(interaction.clone());
                }
                tokio::select! {
                    result = &mut submission => {
                        completed_submission = Some(result);
                        return None;
                    }
                    _ = tokio::task::yield_now() => {}
                }
            }
        })
        .await
        .expect("a missing token should open the sign-in card before transport");
        if let Some(result) = completed_submission {
            return result;
        }
        let interaction = interaction.expect("vault interaction should be observed");
        assert!(
            interaction.provider_login().is_some(),
            "the owner without a token gets the provider sign-in card"
        );
        runtime
            .answer_terminal_runtime_interaction(
                &session_id,
                interaction.id(),
                "cancel",
                None,
                Some(
                    runtime
                        .owned
                        .session_store
                        .get_session(&session_id)
                        .unwrap()
                        .owner_user_id(),
                ),
                None,
                None,
                Some(crate::local::KernelConnectionClass::Terminal),
            )
            .await
            .expect("vault cancellation should resolve");
        submission.await
    }
}

impl Drop for WorkflowSubmissionFixture {
    fn drop(&mut self) {
        let _ = crate::secret::lock_chariox_encrypted_vault(self.root.join("credentials.vault"));
        let _ = crate::secret::clear_vault_secret_process_cache();
        match self.previous_home.take() {
            Some(value) => std::env::set_var("CHARIOX_HOME", value),
            None => std::env::remove_var("CHARIOX_HOME"),
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn classify_error(
    error: DaemonError,
    request_transport_started: bool,
) -> RemotePromptSubmissionOutcome {
    classify_remote_prompt_submission_outcome(
        Err(error),
        super::super::agent_inbox_delivery::RelaySendBoundary::Send,
        request_transport_started,
    )
}

#[test]
fn remote_prompt_submission_classifies_pre_send_rejection_and_indeterminate_transport() {
    let definitely_pre_send = classify_error(
        DaemonError::LocalTransport {
            operation: "send relay peer request",
            message: "relay is not connected".to_string(),
        },
        true,
    );
    assert!(matches!(
        &definitely_pre_send,
        RemotePromptSubmissionOutcome::DefinitelyPreSend(error)
            if remote_prompt_error_should_retry_transport(error)
    ));

    let known_rejection = classify_error(
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "leased_agent_not_found".to_string(),
            message: "worker rejected the stale lease before admission".to_string(),
            retryable: false,
        },
        true,
    );
    assert!(matches!(
        known_rejection,
        RemotePromptSubmissionOutcome::RejectedBeforeAdmission(_)
    ));

    let relay_admission_rejection = classify_error(
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "target_not_connected".to_string(),
            message: "target daemon is not connected to relay".to_string(),
            retryable: true,
        },
        true,
    );
    assert!(matches!(
        &relay_admission_rejection,
        RemotePromptSubmissionOutcome::RejectedBeforeAdmission(error)
            if remote_prompt_error_should_retry_transport(error)
    ));

    let response_timeout = classify_error(
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "target_disconnected".to_string(),
            message: "worker disconnected while awaiting response".to_string(),
            retryable: true,
        },
        true,
    );
    assert!(matches!(
        response_timeout,
        RemotePromptSubmissionOutcome::Indeterminate(_)
    ));

    let partial_write = classify_error(
        DaemonError::LocalTransport {
            operation: "write temporary relay peer request",
            message: "connection closed during websocket write".to_string(),
        },
        true,
    );
    assert!(matches!(
        partial_write,
        RemotePromptSubmissionOutcome::Indeterminate(_)
    ));

    let setup_failure = classify_error(
        DaemonError::LocalTransport {
            operation: "prepare remote prompt manifest",
            message: "local validation failed before network submission".to_string(),
        },
        false,
    );
    assert!(matches!(
        setup_failure,
        RemotePromptSubmissionOutcome::DefinitelyPreSend(_)
    ));
}

#[test]
fn classify_error_cases() {
    {
        eprintln!("case: remote_prompt_dispatch_holds_after_worker_timeout");
        let outcome = classify_error(
            DaemonError::LocalTransport {
                operation: "submit remote prepared prompt",
                message: "remote prompt dispatch timed out waiting for worker response".to_string(),
            },
            true,
        );

        assert!(matches!(
            outcome,
            RemotePromptSubmissionOutcome::Indeterminate(_)
        ));
    }
    {
        eprintln!("case: remote_prompt_dispatch_does_not_trust_missing_lease_text_after_send");
        let outcome = classify_error(
            DaemonError::LocalTransport {
                operation: "submit remote prepared prompt",
                message: "leased_agent_not_found".to_string(),
            },
            true,
        );

        assert!(matches!(
            outcome,
            RemotePromptSubmissionOutcome::Indeterminate(_)
        ));
    }
}

#[test]
fn remote_prompt_dispatch_refreshes_binding_for_structured_missing_lease_errors() {
    let outcome = classify_error(
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "leased_agent_not_found".to_string(),
            message: "the leased agent was not found".to_string(),
            retryable: false,
        },
        true,
    );

    assert!(matches!(
        outcome,
        RemotePromptSubmissionOutcome::RejectedBeforeAdmission(error)
            if remote_prompt_error_should_refresh_binding(&error)
    ));
}

#[test]
fn remote_prompt_error_should_retry_transport_cases() {
    {
        eprintln!("case: remote_prompt_dispatch_retries_disconnected_relay_targets");
        let error = DaemonError::LocalTransport {
            operation: "read relay peer response",
            message: "target daemon is not connected to relay".to_string(),
        };

        assert!(remote_prompt_error_should_retry_transport(&error));
    }
    {
        eprintln!("case: remote_prompt_dispatch_retries_relay_reported_disconnected_targets");
        let error = DaemonError::LocalTransport {
            operation: "read relay peer response",
            message: "target daemon disconnected from relay".to_string(),
        };

        assert!(remote_prompt_error_should_retry_transport(&error));
    }
    {
        eprintln!("case: remote_prompt_dispatch_retries_temporary_relay_responses");
        let error = DaemonError::LocalTransport {
            operation: "read temporary relay peer response",
            message: "target daemon disconnected from relay".to_string(),
        };

        assert!(remote_prompt_error_should_retry_transport(&error));
    }
    {
        eprintln!("case: remote_prompt_dispatch_does_not_retry_relay_authorization_failures");
        let error = DaemonError::LocalTransport {
            operation: "read relay peer response",
            message: "invalid relay token".to_string(),
        };

        assert!(!remote_prompt_error_should_retry_transport(&error));
    }
}

#[test]
fn remote_prompt_error_should_retry_transport_more_cases() {
    {
        eprintln!("case: remote_prompt_dispatch_retries_structured_temporary_relay_responses");
        let error = DaemonError::RelayTransport {
            operation: "read temporary relay peer response",
            code: "target_disconnected".to_string(),
            message: "target daemon disconnected from relay".to_string(),
            retryable: true,
        };

        assert!(remote_prompt_error_should_retry_transport(&error));
    }
    {
        eprintln!(
            "case: remote_prompt_dispatch_does_not_retry_structured_relay_authorization_failures"
        );
        let error = DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "invalid_relay_token".to_string(),
            message: "invalid relay token".to_string(),
            retryable: false,
        };

        assert!(!remote_prompt_error_should_retry_transport(&error));
    }
}

#[test]
fn remote_prompt_transport_retry_window_is_bounded() {
    assert!(!remote_prompt_transport_retry_window_expired(
        REMOTE_PROMPT_TRANSPORT_RETRY_WINDOW - std::time::Duration::from_millis(1),
    ));
    assert!(remote_prompt_transport_retry_window_expired(
        REMOTE_PROMPT_TRANSPORT_RETRY_WINDOW,
    ));
}

#[test]
fn remote_prompt_dispatch_does_not_retry_stopped_slice_forever() {
    assert!(!remote_prompt_slice_status_allows_transport_retry(
        &crate::slice::SliceStatus::Stopped,
    ));
    assert!(!remote_prompt_slice_status_allows_transport_retry(
        &crate::slice::SliceStatus::Stopping,
    ));
    assert!(!remote_prompt_slice_status_allows_transport_retry(
        &crate::slice::SliceStatus::Unhealthy,
    ));
    assert!(remote_prompt_slice_status_allows_transport_retry(
        &crate::slice::SliceStatus::Starting,
    ));
    assert!(remote_prompt_slice_status_allows_transport_retry(
        &crate::slice::SliceStatus::Running,
    ));
}

#[test]
fn leased_prompt_submit_timeout_covers_codex_mcp_retry_window() {
    assert!(
        crate::transport::relay_client::LEASED_PROMPT_SUBMIT_RESPONSE_TIMEOUT
            > std::time::Duration::from_secs(180)
    );
}

#[tokio::test(flavor = "current_thread")]
async fn remote_workflow_submit_asks_for_the_official_sign_in_when_the_owner_has_no_token() {
    crate::test_support::isolated_env_test!();
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let fixture = WorkflowSubmissionFixture::new(WorkflowCredentialState::MissingCredential);
    assert!(fixture.dispatch.workflow_context.is_some());
    let error = fixture
        .submit_after_cancelling_sign_in_card()
        .await
        .expect_err("workflow submit must stop before transport when the owner has no token");
    assert!(
        error.to_string().contains("Claude needs a sign-in"),
        "the refusal names the sign-in step: {error}"
    );
    assert!(!error.to_string().contains("relay_url is not configured"));
    assert!(!format!("{error:?}").contains(WORKFLOW_CREDENTIAL_CANARY));
}

#[tokio::test(flavor = "current_thread")]
async fn remote_workflow_submit_rejects_missing_or_locked_vault_before_transport() {
    crate::test_support::isolated_env_test!();
    for credential_state in [
        WorkflowCredentialState::MissingVault,
        WorkflowCredentialState::Locked,
    ] {
        let fixture = WorkflowSubmissionFixture::new(credential_state);
        assert!(fixture.dispatch.workflow_context.is_some());
        let error = fixture
            .submit_after_rejecting_vault_unlock()
            .await
            .expect_err("rejected vault unlock must stop before relay transport");
        assert!(
            crate::secret::is_chariox_vault_locked_error(&error)
                || error.to_string().contains("Vault unlock was cancelled")
                || error.to_string().contains("Unlock the kernel Vault"),
            "missing or locked vault should reject before sending: {error}"
        );
        assert!(!error.to_string().contains("relay_url is not configured"));
        assert!(!format!("{error:?}").contains(WORKFLOW_CREDENTIAL_CANARY));
    }
}

// UX: the person unlocks the Vault in the existing card and the held prompt goes on by itself.
#[tokio::test(flavor = "current_thread")]
async fn remote_workflow_submit_goes_on_by_itself_after_the_vault_unlock_card() {
    crate::test_support::isolated_env_test!();
    let _claude = crate::test_support::TestClaudeExecutable::new();
    let fixture = WorkflowSubmissionFixture::new(WorkflowCredentialState::Locked);
    let error = fixture
        .submit_after_unlocking_vault()
        .await
        .expect_err("the fixture worker is not the owner's enrolled kernel");
    assert!(
        error
            .to_string()
            .contains("not enrolled as your own kernel"),
        "the prompt passed the unlock without being sent again: {error}"
    );
    assert!(!format!("{error:?}").contains(WORKFLOW_CREDENTIAL_CANARY));
}

#[tokio::test(flavor = "current_thread")]
async fn remote_workflow_submit_copies_the_account_once_and_never_sends_the_token() {
    crate::test_support::isolated_env_test!();
    let _claude = crate::test_support::TestClaudeExecutable::new();
    // A live worker run needs no account step and reaches the transport boundary.
    let mut active = WorkflowSubmissionFixture::new(WorkflowCredentialState::ActiveWorkerRun);
    assert!(active.dispatch.workflow_context.is_some());
    let error = active
        .submit()
        .await
        .expect_err("fixture relay is absent after admission");
    assert!(
        error.to_string().contains("relay_url is not configured"),
        "a live worker run reaches the transport boundary: {error}"
    );
    // A cold launch with the owner's token and a worker that is not the owner's own enrolled
    // kernel is refused with the one step; the token is never in the refusal.
    let mut cold = WorkflowSubmissionFixture::new(WorkflowCredentialState::Unlocked);
    let error = cold
        .submit()
        .await
        .expect_err("a worker that is not the owner's kernel gets no copy");
    assert!(
        error
            .to_string()
            .contains("not enrolled as your own kernel"),
        "the refusal names the enrollment step: {error}"
    );
    for text in [error.to_string(), format!("{error:?}")] {
        assert!(!text.contains(WORKFLOW_CREDENTIAL_CANARY));
    }
}

fn leased_worker_fixture() -> (DaemonApp, crate::execution_lease::LeasedAgent) {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut app = DaemonApp::bootstrap(config).expect("worker boot");
    let lease = crate::app::RemoteLeaseRuntime::new(&mut app)
        .create_execution_lease(
            "handoff-home",
            "handoff-session",
            "handoff-agent",
            false,
            "handoff-user",
        )
        .expect("lease");
    let leased = crate::app::RemoteLeaseRuntime::new(&mut app)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            Some("sonnet".into()),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .expect("leased agent");
    (app, leased)
}

#[tokio::test]
async fn leased_response_before_delivery_acknowledgement_still_settles() {
    let (mut app, leased) = leased_worker_fixture();
    let (run, _) = crate::app::RemoteLeaseRuntime::new(&mut app)
        .submit_leased_prompt(&leased.id, "reply immediately", Vec::new())
        .expect("first worker prompt");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    // Admission starts tracking before the PTY write. The reader can run
    // before the writer acknowledges delivery of that same prompt.
    runtime.owned.note_prompt_response_content(&run);
    assert!(runtime.owned.prompt_has_response_content(&run));
    runtime.owned.note_prompt_started(&run);
    assert!(
        runtime
            .owned
            .prompt_output_quiet_after_response(&run, std::time::Duration::ZERO),
        "delivery acknowledgement must retain an early worker response"
    );

    let mut app = app.lock().await;
    app.prompt_owner_complete_active_prompt_only(
        &leased.backing_session_id,
        &leased.backing_agent_id,
    )
    .expect("retire first prompt");
    let next = PromptQueueItem::new(
        "next-worker-prompt",
        &leased.backing_attachment_id,
        &leased.backing_agent_id,
        "reply again",
        PromptStatus::Running,
    );
    let outcome = app
        .prompt_owner_submit_prepared_prompt(&leased.backing_session_id, next, false)
        .expect("second worker prompt");
    assert!(matches!(
        outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    drop(app);
    runtime.owned.note_prompt_started(&run);
    assert!(
        !runtime.owned.prompt_has_response_content(&run),
        "a new prompt on the same run must wait for its own response"
    );
    runtime.owned.note_prompt_response_content(&run);
    assert!(
        runtime
            .owned
            .prompt_output_quiet_after_response(&run, std::time::Duration::ZERO),
        "a response after acknowledgement must also reach settlement"
    );
}

#[tokio::test]
async fn leased_prompt_uses_shared_handoff_dispatch_before_provider_submission() {
    let (mut app, leased) = leased_worker_fixture();
    let entry = crate::history::SessionHistoryEntry::user_prompt(
        &leased.backing_session_id,
        &leased.backing_attachment_id,
        &leased.backing_agent_id,
        "Our earlier accepted constraint is PRESERVE_LEASED_CONVERSATION.",
    );
    let event = crate::history::HistoryEvent::transcript(
        app.operational_history_store().reserve_sequence(),
        &entry,
        crate::history::HistoryEventTurnContext {
            prompt_id: Some("earlier-worker-prompt".into()),
            ..Default::default()
        },
    );
    app.operational_history_store()
        .append(&event)
        .expect("earlier history");
    // Exercise submission to a ready worker run, rather than the separate
    // asynchronous launch path that admits this first prompt into its queue.
    let prepared = crate::app::RemoteLeaseRuntime::new(&mut app)
        .prepare_leased_prompt_submission(
            &leased.id,
            "Continue the investigation",
            "",
            Vec::new(),
            None,
            None,
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
            Default::default(),
        )
        .expect("prepare ready worker");
    if let crate::app::PreparedLeasedProviderRun::LaunchRequired(request) = prepared.provider_run {
        app.launch_leased_provider(request)
            .expect("ready worker run");
    }
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let (run, outcome) = runtime
        .submit_relay_leased_prompt(
            &leased.id,
            crate::transport::relay_peer::RelayAgentExecutionProfile {
                provider: leased.provider.clone(),
                account_profile: leased.account_profile.clone(),
                model: leased.model.clone(),
                effort: leased.effort.clone(),
                service_tier: None,
            },
            None,
            "Continue the investigation",
            "",
            Vec::new(),
            None,
            None,
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
            Default::default(),
        )
        .await
        .expect("worker submission");
    assert!(
        matches!(
            outcome,
            crate::session::PromptSubmissionOutcome::Started { .. }
        ),
        "ready worker must dispatch immediately"
    );
    let records = runtime.owned.terminal_stream.input_records();
    assert!(
        records.iter().any(|r| r.provider_run_id == run
            && String::from_utf8_lossy(&r.bytes).contains("PRESERVE_LEASED_CONVERSATION")),
        "worker submission must carry its earlier conversation through the shared dispatcher"
    );
    let session = runtime
        .owned
        .session_store
        .get_session(&leased.backing_session_id)
        .expect("session");
    assert_eq!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &leased.backing_agent_id)
            .expect("active")
            .prompt(),
        "Continue the investigation"
    );
}

#[path = "remote_prompt_worker_submission_runtime_handoff_tests.rs"]
mod handoff;

#[test]
fn a_worker_account_refusal_fails_the_prompt_instead_of_reconciling() {
    let refused = classify_error(
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "provider_account_unusable".to_string(),
            message: "selected claude account `work` is not authenticated".to_string(),
            retryable: false,
        },
        true,
    );
    assert!(matches!(
        &refused,
        RemotePromptSubmissionOutcome::RejectedBeforeAdmission(error)
            if !remote_prompt_error_should_retry_transport(error)
                && !remote_prompt_error_should_refresh_binding(error)
    ));
}

#[test]
fn a_worker_that_lost_the_account_is_refused_before_admission_and_handed_it_again() {
    let refused = classify_error(
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: crate::transport::relay_peer::REMOTE_PROVIDER_ACCOUNT_MISSING_CODE.to_string(),
            message: "the selected codex account is unavailable on the worker".to_string(),
            retryable: false,
        },
        true,
    );
    let RemotePromptSubmissionOutcome::RejectedBeforeAdmission(error) = &refused else {
        panic!("a missing worker account must be refused before admission, not reconciled");
    };
    assert!(remote_prompt_error_is_account_missing(error));
    assert!(!remote_prompt_error_is_account_missing(
        &DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "provider_account_unusable".to_string(),
            message: "not authenticated".to_string(),
            retryable: false,
        }
    ));
}

#[test]
fn a_prompt_for_a_worker_still_finishing_a_turn_is_sent_again() {
    let refused = classify_error(
        DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: crate::transport::relay_peer::LEASED_TURN_STILL_RUNNING_CODE.to_string(),
            message: "the worker still finishes the last turn".to_string(),
            retryable: true,
        },
        true,
    );
    assert!(matches!(
        &refused,
        RemotePromptSubmissionOutcome::RejectedBeforeAdmission(error)
            if remote_prompt_error_should_retry_transport(error)
                && !remote_prompt_error_should_refresh_binding(error)
    ));
}

#[test]
fn a_prompt_that_cannot_start_on_a_worker_says_why() {
    use super::super::remote_prompt_dispatch_settlement_runtime::remote_dispatch_failure_outcome;
    let missing_account = remote_dispatch_failure_outcome(
        &DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: crate::transport::relay_peer::REMOTE_PROVIDER_ACCOUNT_MISSING_CODE.to_string(),
            message: "the selected codex account is unavailable on the worker".to_string(),
            retryable: false,
        },
        "kernel-lab",
    );
    assert!(missing_account.is_error());
    assert!(missing_account.reason.contains("kernel-lab"));
    assert!(missing_account
        .reason
        .contains("does not hold the selected account"));

    let no_executable = remote_dispatch_failure_outcome(
        &DaemonError::RemotePromptRejected {
            reason: crate::transport::relay_peer::LeasedPromptRejection::ExecutableMissing,
        },
        "kernel-lab",
    );
    assert!(no_executable
        .reason
        .contains("not installed on worker kernel kernel-lab"));

    let unreachable = remote_dispatch_failure_outcome(
        &DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: "target_not_connected".to_string(),
            message: "target_not_connected".to_string(),
            retryable: true,
        },
        "kernel-lab",
    );
    assert!(unreachable.retryable);
    assert!(unreachable.reason.contains("is not connected"));

    // The machine restarted and is not listed yet, or it is off: no word about its provider.
    let not_found = |message: String| DaemonError::NoRemoteKernelAvailable {
        machine_ref: "machine-lab".to_string(),
        provider: "claude".to_string(),
        message,
    };
    for error in [
        not_found(
            crate::app::remote_kernel_selection::no_remote_kernel_available_message(
                &[],
                "machine-lab",
                "claude",
            ),
        ),
        DaemonError::LocalTransport {
            operation: "get_live_kernel",
            message: "kernel `kernel-lab` is not currently visible on relay".to_string(),
        },
    ] {
        let not_listed = remote_dispatch_failure_outcome(&error, "kernel-lab");
        assert!(not_listed.retryable);
        assert_eq!(
            not_listed.notice(),
            "The other machine (worker kernel kernel-lab) cannot be reached right now, so the message was not sent. It connects again by itself once Chariox is running there and the machine is online. Send the request again."
        );
    }
    // The other machine may be fine in these two: the sentence does not send the person there.
    for (error, notice) in [
        (
            DaemonError::CloudDiscoveryLimited { seconds: 37 },
            "Chariox Cloud asked this machine to wait before it looks for other machines again, so the message was not sent. Wait 37 seconds. Send the request again.",
        ),
        (
            DaemonError::LocalTransport {
                operation: "connect relay metadata socket",
                message: "timed out after 5000ms".to_string(),
            },
            "This machine cannot reach the relay right now, so the message was not sent. Check this machine's internet connection. Send the request again.",
        ),
    ] {
        let outcome = remote_dispatch_failure_outcome(&error, "kernel-lab");
        assert!(outcome.retryable);
        assert_eq!(outcome.notice(), notice);
    }
    let provider_failed = remote_dispatch_failure_outcome(
        &DaemonError::RemotePromptRejected {
            reason: crate::transport::relay_peer::LeasedPromptRejection::Other,
        },
        "kernel-lab",
    );
    assert!(provider_failed
        .reason
        .contains("Check the provider setup on that machine"));

    let no_answer = remote_dispatch_failure_outcome(
        &DaemonError::LocalTransport {
            operation: "reach the worker before sending",
            message: "timed out waiting for relay peer response after 60000ms".to_string(),
        },
        "kernel-lab",
    );
    assert!(no_answer.retryable);
    assert_eq!(
        no_answer.reason,
        "The other machine could not be reached in time, so the message was not sent. Send it again."
    );

    let last_turn_running = remote_dispatch_failure_outcome(
        &DaemonError::RelayTransport {
            operation: "read relay peer response",
            code: crate::transport::relay_peer::LEASED_TURN_STILL_RUNNING_CODE.to_string(),
            message: "the worker still finishes the last turn".to_string(),
            retryable: true,
        },
        "kernel-lab",
    );
    assert_eq!(
        last_turn_running.notice(),
        "Worker kernel kernel-lab was still finishing the agent's last turn, so this turn did not start. Send the request again."
    );

    let sentence = "The machine this agent works on does not answer, so this message was not sent.";
    let stopped_run_unfinished = remote_dispatch_failure_outcome(
        &DaemonError::LocalTransport {
            operation: super::super::remote_prompt_stop_runtime::EARLIER_RUN_NOT_STOPPED_OPERATION,
            message: sentence.to_string(),
        },
        "kernel-lab",
    );
    assert!(stopped_run_unfinished.retryable);
    assert!(stopped_run_unfinished.reason.contains(sentence));
}

#[test]
fn only_a_missing_answer_counts_as_a_worker_that_was_not_reached() {
    let renewed = |message: &str| {
        let error = super::unreached_before_send(DaemonError::LocalTransport {
            operation: "read temporary relay peer response",
            message: message.to_string(),
        });
        matches!(
            error,
            DaemonError::LocalTransport { operation, .. }
                if operation == super::UNREACHED_BEFORE_SEND_OPERATION
        )
    };
    assert!(renewed(
        "timed out waiting for relay peer response after 60000ms"
    ));
    assert!(!renewed(
        "local transport `remote runtime tool catalog reload` failed: not ready"
    ));
}

// MP-08/MP-10/MP-11: failed idle admission must retry through the real peer
// dispatch path, rather than consuming a resend with no dispatch left to run.
#[tokio::test]
async fn trigger_resend_idle_remote_admission_failure_retries_one_peer_submission() {
    let mut config = super::super::agent_trigger_runtime_state::tests::durable_state_config(
        "resend-remote-admission-failure",
    );
    config.relay_url = Some(CANCELLATION_GUARD_RELAY_URL.into());
    config.relay_token = Some("resend-worker-test-token".into());
    let (_worktree, runtime, config, session_id, agent_id, _) =
        super::super::agent_trigger_runtime_state::tests::durable_unconfirmed_trigger_delivery_with_config(config).await;
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &agent_id)
        .unwrap();
    runtime
        .owned
        .mirror_prompt_owner_agent_state(&session_id, &agent_id)
        .unwrap();
    runtime
        .owned
        .agent_store
        .write()
        .bind_remote_execution(
            &agent_id,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: CANCELLATION_GUARD_WORKER_ID.into(),
                worker_machine_id: "resend-worker-machine".into(),
                execution_lease_id: "resend-worker-lease".into(),
                leased_agent_id: CANCELLATION_GUARD_LEASED_AGENT_ID.into(),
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
    let worker_config = crate::config::DaemonConfig::for_tests();
    let relay_state = Arc::clone(runtime.owned.relay_state());
    let (outgoing_tx, mut peer_requests, _event_rx) =
        crate::transport::relay_client::RelayOutgoingSender::channel(8);
    {
        let mut relay = relay_state.write().await;
        relay.test_set_connected_sender(outgoing_tx, CANCELLATION_GUARD_RELAY_URL);
        relay.remember_peer_public_key(
            CANCELLATION_GUARD_WORKER_ID,
            worker_config.relay_public_key.clone(),
        );
    }
    let owner = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
    let request = crate::local::ResendTriggerDeliveryRequest {
        session_id: session_id.clone(),
        prompt_id: "original-firing".into(),
        visitor: None,
    };
    let connection = rusqlite::Connection::open(runtime.owned.durable_state_store.path()).unwrap();
    connection
        .execute_batch(
            "CREATE TRIGGER reject_remote_resend BEFORE INSERT ON durable_trigger_resends
             BEGIN SELECT RAISE(FAIL, 'injected remote resend admission failure'); END;",
        )
        .unwrap();
    let error = runtime
        .resend_trigger_delivery(request.clone(), owner.owner_user_id())
        .await
        .unwrap_err();
    assert!(error
        .to_string()
        .contains("injected remote resend admission failure"));
    assert!(peer_requests.try_recv().is_err());
    let session = runtime.owned.session_snapshot(&session_id).unwrap();
    let (active, queued) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&session, &agent_id);
    assert!(active.is_none() && queued.is_empty());
    connection
        .execute_batch("DROP TRIGGER reject_remote_resend;")
        .unwrap();
    let retry_runtime = runtime.clone();
    let retry_request = request.clone();
    let owner_user_id = owner.owner_user_id().to_string();
    let retry = tokio::spawn(async move {
        retry_runtime
            .resend_trigger_delivery(retry_request, &owner_user_id)
            .await
    });
    retry.await.unwrap().unwrap();
    let current = runtime.owned.session_snapshot(&session_id).unwrap();
    let pending = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&current, &agent_id)
        .expect("idle resend must admit a dispatchable prompt");
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while peer_requests.is_empty() { tokio::task::yield_now().await; }
    }).await.unwrap_or_else(|_| panic!("resend dispatch stalled at {}; interaction {:?}",
        super::super::remote_prompt_dispatch_execution_runtime::remote_prompt_dispatch_test_stages(pending.id()),
        runtime.owned.session_snapshot(&session_id).unwrap().active_interaction_for_agent(&agent_id).map(|item| item.title())));
    let (request_id, received) =
        receive_fake_worker_request(&mut peer_requests, &worker_config.relay_private_key).await;
    let crate::transport::relay_peer::RelayPeerRequest::SubmitLeasedPrompt {
        git_context: Some(context),
        prompt,
        ..
    } = received
    else {
        panic!("retry must submit one replacement to the worker");
    };
    assert_eq!(
        context.prompt_origin,
        Some(crate::session::PromptOrigin::Schedule)
    );
    let response = crate::transport::relay_peer::RelayPeerResponse::LeasedPromptSubmitted {
        provider_run_id: "resend-worker-run".into(),
        outcome: crate::session::PromptSubmissionOutcome::Started {
            prompt: PromptQueueItem::new(
                "resend-worker-prompt",
                "resend-worker-attachment",
                CANCELLATION_GUARD_LEASED_AGENT_ID,
                prompt,
                PromptStatus::Running,
            ),
        },
    };
    let encrypted = crate::transport::relay_crypto::encrypt_payload_for_peer(
        &worker_config.relay_private_key,
        &config.relay_public_key,
        &serde_json::to_vec(&response).unwrap(),
    )
    .unwrap();
    crate::transport::relay_client::resolve_pending_peer_response_for_test(
        &relay_state,
        request_id,
        CANCELLATION_GUARD_WORKER_ID.into(),
        encrypted,
    )
    .await;
    assert!(runtime
        .owned
        .durable_state_store
        .trigger_resend_admitted(&session_id, "original-firing")
        .unwrap());
    assert!(runtime
        .resend_trigger_delivery(request, owner.owner_user_id())
        .await
        .is_err());
}

#[tokio::test]
async fn row_3317_guest_turn_on_leased_worker_below_peer_500_is_refused_without_sending() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.relay_url = Some(CANCELLATION_GUARD_RELAY_URL.to_string());
    config.relay_token = Some("guest-peer-499-test-token".to_string());
    let home_public_key = config.relay_public_key.clone();
    let worker_config = crate::config::DaemonConfig::for_tests();

    let mut app = DaemonApp::bootstrap(config).expect("home app should bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "guest-peer-499-workspace",
            "guest-peer-499-worktree",
        ))
        .expect("home session should be created");
    let owner_attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "owner-client-499",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("owner attachment should be created");
    let mut guest_attach_req = AttachRequest::new(
        session.id(),
        "guest-client-499",
        ClientCapabilityLevel::FullTerminal,
    );
    guest_attach_req.owner_user_id = "guest-user-499".to_string();
    let guest_attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(guest_attach_req)
        .expect("guest attachment should be created");

    let peer_499 = 499_u32;
    app.agents
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: CANCELLATION_GUARD_WORKER_ID.to_string(),
                worker_machine_id: "worker-machine-peer-499".to_string(),
                execution_lease_id: "lease-peer-499".to_string(),
                leased_agent_id: CANCELLATION_GUARD_LEASED_AGENT_ID.to_string(),
                active_worker_provider_run_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(peer_499),
                worker_worktree_id: None,
            },
        )
        .expect("home agent should bind to the peer-499 worker");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let guest_attachment_id = guest_attachment.id().to_string();
    let owner_attachment_id = owner_attachment.id().to_string();

    let relay_state = Arc::clone(runtime.owned.relay_state());
    let (outgoing_tx, mut peer_requests, _event_rx) =
        crate::transport::relay_client::RelayOutgoingSender::channel(8);
    {
        let mut relay = relay_state.write().await;
        relay.test_set_connected_sender(outgoing_tx, CANCELLATION_GUARD_RELAY_URL);
        relay.remember_peer_public_key(
            CANCELLATION_GUARD_WORKER_ID,
            worker_config.relay_public_key.clone(),
        );
    }
    let worker_private_key = worker_config.relay_private_key.clone();
    let answer_ping = |request_id: String, value: String, version: u32| {
        let response = crate::transport::relay_peer::RelayPeerResponse::Pong {
            value,
            daemon_id: CANCELLATION_GUARD_WORKER_ID.to_string(),
            relay_peer_protocol_version: Some(version),
        };
        let encrypted = crate::transport::relay_crypto::encrypt_payload_for_peer(
            &worker_private_key,
            &home_public_key,
            &serde_json::to_vec(&response).unwrap(),
        )
        .unwrap();
        let relay = Arc::clone(&relay_state);
        async move {
            crate::transport::relay_client::resolve_pending_peer_response_for_test(
                &relay,
                request_id,
                CANCELLATION_GUARD_WORKER_ID.into(),
                encrypted,
            )
            .await;
        }
    };

    // 1. New guest turn on a worker reporting peer 499: only Ping format probe may be sent;
    //    must refuse with worker_update_required and send no SubmitLeasedPrompt or preparatory call.
    let mut submission = runtime
        .owned
        .submit_remote_prepared_prompt(&KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "pending:guest-peer-499-new",
                &guest_attachment_id,
                &agent_id,
                "guest prompt for peer 499 worker",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .expect("guest prompt should be admitted locally")
        .expect("guest prompt should produce a remote dispatch");
    let mut dispatch = submission
        .remote_dispatch
        .take()
        .expect("accepted guest prompt should carry a dispatch");
    let prompt = dispatch.prompt.clone();
    let submit_fut = submit_remote_prompt_to_worker_with_binding_refresh(
        &runtime,
        &mut dispatch,
        prompt,
        Vec::new(),
    );
    tokio::pin!(submit_fut);
    let submit_err = loop {
        tokio::select! {
            result = &mut submit_fut => {
                break result.expect_err("guest turn on peer-499 worker must be refused");
            }
            envelope = peer_requests.recv() => {
                let RelayEnvelope::DaemonPeerRequest { request_id, encrypted_request, .. } =
                    envelope.expect("relay channel open")
                else {
                    panic!("unexpected relay envelope");
                };
                let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
                    &worker_private_key,
                    &encrypted_request,
                )
                .expect("decrypt peer request");
                let request: crate::transport::relay_peer::RelayPeerRequest =
                    serde_json::from_slice(&decrypted.plaintext).expect("decode peer request");
                match request {
                    crate::transport::relay_peer::RelayPeerRequest::Ping { value } => {
                        answer_ping(request_id, value, peer_499).await;
                    }
                    other => panic!(
                        "guest turn on peer-499 worker sent non-Ping request instead of refusing: {other:?}"
                    ),
                }
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                panic!("guest turn on peer-499 worker timed out");
            }
        }
    };
    assert!(
        submit_err
            .to_string()
            .to_ascii_lowercase()
            .contains("update"),
        "refusal must tell the user to update the worker machine, got: {submit_err}"
    );
    assert!(
        peer_requests.try_recv().is_err(),
        "refused guest turn must leave no pending relay request"
    );

    // Clear the refused guest prompt and set up an active owner turn for steer testing.
    let current_session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .expect("session should remain available");
    runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&current_session, &agent_id);
    let owner_submission = runtime
        .owned
        .submit_remote_prepared_prompt(&KernelPreparedPromptSubmission {
            session_id: session_id.clone(),
            prompt: PromptQueueItem::new(
                "pending:owner-peer-499-active",
                &owner_attachment_id,
                &agent_id,
                "owner prompt active on peer 499",
                PromptStatus::Queued,
            ),
            force_queue: false,
            refresh_projection: true,
        })
        .expect("owner prompt should be admitted")
        .expect("owner prompt should produce a remote dispatch");
    let active_owner_prompt_id = owner_submission
        .remote_dispatch
        .as_ref()
        .expect("owner prompt should carry a remote dispatch")
        .prompt_id
        .clone();
    runtime
        .owned
        .agent_store
        .set_remote_execution_active_worker_provider_run_id(
            &agent_id,
            Some("worker-run-499".to_string()),
        )
        .expect("record active worker run id for steer test");

    // 2. Steered guest message into an active turn on a peer-499 worker must be refused as a
    //    definitive pre-send refusal (steer_was_refused() == true) so owner turn taint rolls back.
    let guest_steer = PromptQueueItem::new(
        "steer:guest-peer-499",
        &guest_attachment_id,
        &agent_id,
        "guest steer into peer 499 turn",
        PromptStatus::Queued,
    );
    let wrote = runtime.note_someone_writes(
        &session_id,
        &agent_id,
        Ok((
            crate::session::TurnWriter::Guest(crate::session::TurnGuest::named("guest-user-499")),
            Some(active_owner_prompt_id.as_str()),
        )),
    );
    let steer_fut = runtime.steer_remote_agent_message(
        &session_id,
        &guest_steer,
        Some(&active_owner_prompt_id),
        false,
    );
    tokio::pin!(steer_fut);
    let steer_err = loop {
        tokio::select! {
            result = &mut steer_fut => {
                break result.expect_err("guest steer on peer-499 worker must be refused");
            }
            envelope = peer_requests.recv() => {
                let RelayEnvelope::DaemonPeerRequest { request_id, encrypted_request, .. } =
                    envelope.expect("relay channel open")
                else {
                    panic!("unexpected relay envelope");
                };
                let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
                    &worker_private_key,
                    &encrypted_request,
                )
                .expect("decrypt peer request");
                let request: crate::transport::relay_peer::RelayPeerRequest =
                    serde_json::from_slice(&decrypted.plaintext).expect("decode peer request");
                match request {
                    crate::transport::relay_peer::RelayPeerRequest::Ping { value } => {
                        answer_ping(request_id, value, peer_499).await;
                    }
                    other => panic!(
                        "guest steer on peer-499 worker sent non-Ping request instead of refusing: {other:?}"
                    ),
                }
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                panic!("guest steer on peer-499 worker timed out");
            }
        }
    };
    assert!(
        steer_err
            .to_string()
            .to_ascii_lowercase()
            .contains("update"),
        "steer refusal must tell the user to update the worker machine, got: {steer_err}"
    );
    assert!(
        steer_err.steer_was_refused(),
        "worker_update_required must be classified as steer_was_refused() so callers roll back guest taint"
    );
    runtime.note_it_did_not_arrive(&session_id, &agent_id, wrote);
    let active_after = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("session available"),
            &agent_id,
        )
        .expect("active owner prompt remains");
    assert!(
        !active_after.a_guest_wrote(),
        "rolling back a refused guest steer must leave the active owner turn un-tainted"
    );
    assert!(
        peer_requests.try_recv().is_err(),
        "refused guest steer must leave no pending relay request"
    );

    // 3. After the worker is updated to peer 500, refreshing the binding version via Ping
    //    records 500 and lets leased_turn_is_for_a_guest succeed without rebinding.
    let refresh_fut = runtime.confirm_remote_worker_format_at_least(&agent_id, 500);
    tokio::pin!(refresh_fut);
    loop {
        tokio::select! {
            result = &mut refresh_fut => {
                result.expect("format refresh should succeed once worker answers Pong 500");
                break;
            }
            envelope = peer_requests.recv() => {
                let RelayEnvelope::DaemonPeerRequest { request_id, encrypted_request, .. } =
                    envelope.expect("relay channel open")
                else {
                    panic!("unexpected relay envelope");
                };
                let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
                    &worker_private_key,
                    &encrypted_request,
                )
                .expect("decrypt peer request");
                let request: crate::transport::relay_peer::RelayPeerRequest =
                    serde_json::from_slice(&decrypted.plaintext).expect("decode peer request");
                match request {
                    crate::transport::relay_peer::RelayPeerRequest::Ping { value } => {
                        answer_ping(request_id, value, 500).await;
                    }
                    other => panic!("expected Ping during format refresh, got {other:?}"),
                }
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                panic!("format refresh timed out");
            }
        }
    }
    let updated_agent = runtime
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("updated agent available");
    assert_eq!(
        updated_agent
            .remote_execution()
            .and_then(|binding| binding.relay_peer_protocol_version),
        Some(500)
    );
    assert!(
        runtime
            .owned
            .leased_turn_is_for_a_guest(&updated_agent, Some(&guest_steer))
            .expect("updated peer-500 worker must admit guest turn"),
        "updated peer-500 worker must mark guest turn as for_a_guest"
    );
}
