// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::super::remote_prompt_claim_runtime::{
    RemotePromptAgentClaim, RemotePromptProjectionDrainClaim,
};
use super::super::remote_prompt_projection_drain_runtime::{
    completed_receipt_projection_matches, remote_prompt_projection_error_should_refresh_binding,
    RemotePromptRunBindingRecovery,
};
use super::super::remote_prompt_receipt_reconciliation_runtime::{
    remote_prompt_receipt_action, remote_prompt_receipt_action_requires_projection,
    RemotePromptReceiptAction,
};
use super::super::remote_prompt_worker_submission_runtime::{
    query_remote_prompt_worker_receipt_with_transport, remote_prompt_transport_retry_delay,
};
use super::*;
use crate::transport::relay_discovery;
use crate::transport::relay_peer::RelayPeerEvent;
use chariox_relay::protocol::{RelayEnvelope, RelayMetadataQuery};
use futures_util::{SinkExt, StreamExt};
use std::sync::Arc;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use tokio_tungstenite::{accept_async, tungstenite::Message, WebSocketStream};

mod harvest_route;
mod rejection_settlement_tests;
mod successor_acknowledgement;

#[derive(Clone)]
struct ClaimTestRelayLifecycleProbe {
    started: std::time::Instant,
    events: Arc<std::sync::Mutex<Vec<String>>>,
}

impl ClaimTestRelayLifecycleProbe {
    fn new() -> Self {
        Self {
            started: std::time::Instant::now(),
            events: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    fn record(&self, stage: &str, peer: Option<std::net::SocketAddr>) {
        let event = match peer {
            Some(peer) => format!(
                "+{}us:{stage}:peer={peer}",
                self.started.elapsed().as_micros()
            ),
            None => format!("+{}us:{stage}", self.started.elapsed().as_micros()),
        };
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event);
    }

    fn snapshot(&self) -> String {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .join(";")
    }
}

async fn receive_claim_test_envelope(
    socket: &mut WebSocketStream<TcpStream>,
    stage: &'static str,
) -> RelayEnvelope {
    let message = tokio::time::timeout(std::time::Duration::from_secs(2), socket.next())
        .await
        .expect("temporary relay should receive a client envelope before timeout")
        .expect("temporary relay socket should remain open")
        .unwrap_or_else(|error| panic!("{stage}: {error:?}"));
    serde_json::from_str(
        message
            .to_text()
            .expect("temporary relay envelope should be text"),
    )
    .expect("temporary relay envelope should deserialize")
}

async fn receive_claim_test_envelope_with_diagnostics(
    socket: &mut WebSocketStream<TcpStream>,
    stage: &'static str,
    diagnostics: impl Fn() -> String,
) -> RelayEnvelope {
    let message = match tokio::time::timeout(std::time::Duration::from_secs(2), socket.next()).await
    {
        Err(_) => panic!(
            "temporary relay did not receive a client envelope at {stage} [{}]",
            diagnostics()
        ),
        Ok(None) => panic!(
            "temporary relay socket closed at {stage} [{}]",
            diagnostics()
        ),
        Ok(Some(Err(error))) => panic!("{stage}: {error:?} [{}]", diagnostics()),
        Ok(Some(Ok(message))) => message,
    };
    serde_json::from_str(
        message
            .to_text()
            .expect("temporary relay envelope should be text"),
    )
    .expect("temporary relay envelope should deserialize")
}

fn claim_test_successor_state_tags(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    successor_prompt: &str,
) -> String {
    let (active, queued) = runtime
        .owned
        .session_store
        .get_session(session_id)
        .ok()
        .map(|session| {
            runtime
                .owned
                .prompt_state_owner
                .state_parts(&session, agent_id)
        })
        .unwrap_or_default();
    let successor_active = active
        .as_ref()
        .is_some_and(|prompt| prompt.prompt() == successor_prompt);
    let successor_queued = queued
        .iter()
        .any(|prompt| prompt.prompt() == successor_prompt);
    let cancelling = active
        .as_ref()
        .is_some_and(|prompt| prompt.status() == crate::session::PromptStatus::Cancelling);
    let phase = active
        .as_ref()
        .and_then(|prompt| prompt.durable_delivery_phase());
    let recovery_claim_held = runtime
        .owned
        .remote_prompt_recoveries
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_key(&(session_id.to_string(), agent_id.to_string()));
    let projection_claim_held = runtime
        .owned
        .remote_prompt_projection_drains
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains_key(&(session_id.to_string(), agent_id.to_string()));
    let dispatch_stages = active
            .as_ref()
            .filter(|prompt| prompt.prompt() == successor_prompt)
            .map(|prompt| {
                super::super::remote_prompt_dispatch_execution_runtime::remote_prompt_dispatch_test_stages(
                    prompt.id(),
                )
            })
            .unwrap_or_default();
    format!(
            "successor_active={successor_active},successor_queued={successor_queued},active_cancelling={cancelling},active_dispatching={},active_delivered={},reconciliation_pending={},recovery_claim_held={recovery_claim_held},projection_claim_held={projection_claim_held},dispatch_stages=[{dispatch_stages}]",
            phase == Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
            phase == Some(crate::session::DurablePromptDeliveryPhase::Delivered),
            active.as_ref().is_some_and(|prompt| prompt.durable_delivery_reconciliation_pending()),
        )
}

async fn send_claim_test_envelope(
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

async fn close_claim_test_discovery(
    socket: &mut WebSocketStream<TcpStream>,
    lifecycle_probe: Option<(&ClaimTestRelayLifecycleProbe, &'static str)>,
) {
    if let Some((probe, operation)) = lifecycle_probe {
        probe.record(&format!("{operation}_discovery_close_started"), None);
    }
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
    if let Some((probe, operation)) = lifecycle_probe {
        probe.record(&format!("{operation}_discovery_close_completed"), None);
    }
}

fn claim_test_envelope_kind(envelope: &RelayEnvelope) -> &'static str {
    match envelope {
        RelayEnvelope::ClientMetadataRequest { .. } => "ClientMetadataRequest",
        RelayEnvelope::DaemonRegister { .. } => "DaemonRegister",
        RelayEnvelope::DaemonPeerRequest { .. } => "DaemonPeerRequest",
        RelayEnvelope::ClientMetadataResponse { .. } => "ClientMetadataResponse",
        RelayEnvelope::DaemonPeerResponse { .. } => "DaemonPeerResponse",
        _ => "other relay envelope",
    }
}

async fn accept_claim_test_worker_metadata(
    listener: &TcpListener,
    worker_id: &str,
    home_relay_token: &str,
    stage: &'static str,
    trace_checkpoint: Option<relay_discovery::RelayDiscoveryTestTraceCheckpoint>,
    lifecycle_probe: Option<&ClaimTestRelayLifecycleProbe>,
    diagnostics: impl Fn() -> String,
) -> (WebSocketStream<TcpStream>, String, std::net::SocketAddr) {
    // A normal temporary peer call writes GetLiveKernel on this discovery socket before it
    // opens its separately registered peer socket. Report a reset here immediately rather
    // than treating an unlabelled abandoned connection as a metadata retry.
    if let Some(probe) = lifecycle_probe {
        probe.record("successor_discovery_accept_started", None);
    }
    let (stream, peer_addr) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            listener.accept(),
        )
        .await
        .unwrap_or_else(|_| {
            let relay_trace = trace_checkpoint
                .map(|checkpoint| {
                    relay_discovery::take_relay_discovery_test_trace(checkpoint, None)
                })
                .unwrap_or_else(|| "not captured".to_string());
            panic!(
                "{stage}: relay did not accept discovery socket; relay_trace={relay_trace}; lifecycle=[{}]",
                lifecycle_probe
                    .map(ClaimTestRelayLifecycleProbe::snapshot)
                    .unwrap_or_else(|| "not captured".to_string())
            )
        })
        .unwrap_or_else(|error| panic!("{stage}: relay listener failed: {error}"));
    if let Some(probe) = lifecycle_probe {
        probe.record("successor_discovery_tcp_accepted", Some(peer_addr));
        probe.record("successor_discovery_upgrade_started", Some(peer_addr));
    }
    let mut discovery = accept_async(stream)
            .await
            .unwrap_or_else(|error| {
                let relay_trace = trace_checkpoint
                    .map(|checkpoint| {
                        relay_discovery::take_relay_discovery_test_trace(
                            checkpoint,
                            Some(peer_addr),
                        )
                    })
                    .unwrap_or_else(|| "not captured".to_string());
                panic!(
                    "{stage}: relay discovery upgrade failed: {error}; peer={peer_addr}; relay_trace={relay_trace}; lifecycle=[{}]",
                    lifecycle_probe
                        .map(ClaimTestRelayLifecycleProbe::snapshot)
                        .unwrap_or_else(|| "not captured".to_string())
                );
            });
    if let Some(probe) = lifecycle_probe {
        probe.record("successor_discovery_upgrade_completed", Some(peer_addr));
    }
    let envelope = receive_claim_test_envelope_with_diagnostics(
        &mut discovery,
        "temporary discovery first envelope",
        || {
            format!(
                "operation={stage},socket=discovery,peer={peer_addr},relay_trace={},{}",
                trace_checkpoint
                    .map(|checkpoint| {
                        relay_discovery::take_relay_discovery_test_trace(
                            checkpoint,
                            Some(peer_addr),
                        )
                    })
                    .unwrap_or_else(|| "not captured".to_string()),
                diagnostics(),
            )
        },
    )
    .await;
    if let Some(probe) = lifecycle_probe {
        probe.record(
            "successor_discovery_first_envelope_received",
            Some(peer_addr),
        );
    }
    let request_id = match envelope {
        RelayEnvelope::ClientMetadataRequest {
            request_id,
            query,
            auth_token,
        } => {
            assert_eq!(
                auth_token, home_relay_token,
                "{stage}: metadata query should use the configured home relay token"
            );
            assert!(
                matches!(
                    query,
                    chariox_relay::protocol::RelayMetadataQuery::GetLiveKernel {
                        kernel_ref
                    } if kernel_ref == worker_id
                ),
                "{stage}: discovery should query the exact worker kernel"
            );
            request_id
        }
        other => {
            let relay_trace = trace_checkpoint
                .map(|checkpoint| {
                    relay_discovery::take_relay_discovery_test_trace(checkpoint, Some(peer_addr))
                })
                .unwrap_or_else(|| "not captured".to_string());
            panic!(
                    "{stage}: discovery socket's first envelope was {}, expected ClientMetadataRequest; peer={peer_addr}; relay_trace={relay_trace}; {}",
                    claim_test_envelope_kind(&other),
                    diagnostics(),
                );
        }
    };
    (discovery, request_id, peer_addr)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Names independent relay identity, failure and ordering controls for this fixture."
)]
async fn accept_claim_test_prompt(
    listener: &TcpListener,
    worker_id: &str,
    machine_id: &str,
    home_relay_token: &str,
    home_public_key: &str,
    worker_public_key: &str,
    worker_private_key: &str,
    stage: &'static str,
    trace_checkpoint: Option<relay_discovery::RelayDiscoveryTestTraceCheckpoint>,
    lifecycle_probe: Option<&ClaimTestRelayLifecycleProbe>,
    diagnostics: impl Fn() -> String,
) -> (WebSocketStream<TcpStream>, String, String, String, String) {
    let (mut discovery, request_id, _) = accept_claim_test_worker_metadata(
        listener,
        worker_id,
        home_relay_token,
        stage,
        trace_checkpoint,
        lifecycle_probe,
        &diagnostics,
    )
    .await;
    let presence = serde_json::from_value(serde_json::json!({
        "kernel_id": worker_id,
        "machine_id": machine_id,
        "public_key": worker_public_key,
    }))
    .expect("fake worker presence should deserialize");
    send_claim_test_envelope(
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
    close_claim_test_discovery(
        &mut discovery,
        lifecycle_probe.map(|probe| (probe, "successor")),
    )
    .await;

    let (stream, peer_addr) =
        tokio::time::timeout(std::time::Duration::from_secs(2), listener.accept())
            .await
            .unwrap_or_else(|_| panic!("{stage}: relay did not accept peer socket"))
            .unwrap_or_else(|error| panic!("{stage}: relay listener failed: {error}"));
    let mut peer = crate::transport::relay_socket_connect::accept_as_relay(stream)
        .await
        .unwrap_or_else(|error| panic!("{stage}: relay peer upgrade failed: {error}"));
    let registration = receive_claim_test_envelope_with_diagnostics(
        &mut peer,
        "temporary peer first envelope",
        || {
            format!(
                "operation={stage},socket=peer,peer={peer_addr},{}",
                diagnostics()
            )
        },
    )
    .await;
    match registration {
        RelayEnvelope::DaemonRegister { registration, .. } => {
            assert_eq!(
                registration.auth_token, home_relay_token,
                "{stage}: temporary peer registration should use the configured relay token"
            );
            assert_eq!(
                registration.public_key, home_public_key,
                "{stage}: temporary peer registration should use the home kernel identity"
            );
        }
        other => panic!(
            "{stage}: peer socket's first envelope was {}, expected DaemonRegister",
            claim_test_envelope_kind(&other)
        ),
    }
    let request_envelope = receive_claim_test_envelope_with_diagnostics(
        &mut peer,
        "temporary peer request after registration",
        || {
            format!(
                "operation={stage},socket=peer,peer={peer_addr},{}",
                diagnostics()
            )
        },
    )
    .await;
    let (request_id, target, encrypted_request) = match request_envelope {
        RelayEnvelope::DaemonPeerRequest {
            request_id,
            target,
            encrypted_request,
        } => (request_id, target, encrypted_request),
        other => panic!(
            "{stage}: peer socket's second envelope was {}, expected DaemonPeerRequest",
            claim_test_envelope_kind(&other)
        ),
    };
    let target_id = target
        .daemon_id
        .or(target.daemon_alias)
        .expect("claim test peer request should identify its worker");
    assert_eq!(target_id, worker_id, "{stage} target mismatch");
    let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
        worker_private_key,
        &encrypted_request,
    )
    .unwrap_or_else(|error| panic!("{stage}: worker could not decrypt peer request: {error}"));
    assert_eq!(
        decrypted.sender_public_key, home_public_key,
        "{stage}: temporary peer request should use the same authenticated home identity"
    );
    let request: RelayPeerRequest = serde_json::from_slice(&decrypted.plaintext)
        .unwrap_or_else(|error| panic!("{stage}: worker request did not decode: {error}"));
    let crate::transport::relay_peer::RelayPeerRequest::SubmitLeasedPrompt {
        leased_agent_id,
        prompt,
        git_context: Some(git_context),
        ..
    } = request
    else {
        panic!("{stage}: expected SubmitLeasedPrompt with home turn context");
    };
    (
        peer,
        request_id,
        decrypted.sender_public_key,
        git_context.home_prompt_id,
        format!("{leased_agent_id}\n{prompt}"),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "Names independent relay identity, failure and ordering controls for this fixture."
)]
async fn acknowledge_claim_test_prompt(
    peer: &mut WebSocketStream<TcpStream>,
    request_id: String,
    sender_public_key: &str,
    worker_id: &str,
    worker_private_key: &str,
    prompt_id: &str,
    leased_agent_id: &str,
    prompt: &str,
    run_id: &str,
) {
    let response = crate::transport::relay_peer::RelayPeerResponse::LeasedPromptSubmitted {
        provider_run_id: run_id.to_string(),
        outcome: crate::session::PromptSubmissionOutcome::Started {
            prompt: crate::session::PromptQueueItem::new(
                format!("worker-{prompt_id}"),
                "worker-attachment",
                leased_agent_id,
                prompt,
                crate::session::PromptStatus::Running,
            ),
        },
    };
    let encrypted_response = crate::transport::relay_crypto::encrypt_payload_for_peer(
        worker_private_key,
        sender_public_key,
        &serde_json::to_vec(&response).expect("fake worker response should encode"),
    )
    .expect("fake worker should encrypt the response");
    send_claim_test_envelope(
        peer,
        RelayEnvelope::DaemonPeerResponse {
            request_id,
            from_daemon_id: worker_id.to_string(),
            encrypted_response: Some(encrypted_response),
            error: None,
        },
    )
    .await;
}

async fn assert_no_duplicate_claim_submission(
    listener: &TcpListener,
    worker_id: &str,
    machine_id: &str,
    worker_public_key: &str,
    worker_private_key: &str,
) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(300);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        let Ok(Ok((stream, _))) = tokio::time::timeout(remaining, listener.accept()).await else {
            return;
        };
        let mut socket = crate::transport::relay_socket_connect::accept_as_relay(stream)
            .await
            .expect("temporary relay should upgrade observation connection");
        match receive_claim_test_envelope(&mut socket, "post-success observation frame").await {
            RelayEnvelope::ClientMetadataRequest { request_id, .. } => {
                let presence = serde_json::from_value(serde_json::json!({
                    "kernel_id": worker_id,
                    "machine_id": machine_id,
                    "public_key": worker_public_key,
                }))
                .expect("fake worker presence should deserialize");
                send_claim_test_envelope(
                    &mut socket,
                    RelayEnvelope::ClientMetadataResponse {
                        request_id,
                        machines: None,
                        kernels: None,
                        kernel: Some(presence),
                        error: None,
                    },
                )
                .await;
            }
            RelayEnvelope::DaemonRegister { .. } => {
                let RelayEnvelope::DaemonPeerRequest {
                    request_id,
                    encrypted_request,
                    ..
                } = receive_claim_test_envelope(
                    &mut socket,
                    "post-success registered peer request",
                )
                .await
                else {
                    panic!("expected a fake worker peer request after registration");
                };
                let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
                    worker_private_key,
                    &encrypted_request,
                )
                .expect("fake worker should decrypt the observed request");
                let request: crate::transport::relay_peer::RelayPeerRequest =
                    serde_json::from_slice(&decrypted.plaintext)
                        .expect("observed worker request should decode");
                match request {
                        crate::transport::relay_peer::RelayPeerRequest::SubmitLeasedPrompt {
                            ..
                        } => panic!("the same active successor must not be submitted twice"),
                        crate::transport::relay_peer::RelayPeerRequest::DrainLeasedRuntimeProjection {
                            ..
                        } => {
                            let response = crate::transport::relay_peer::RelayPeerResponse::LeasedRuntimeProjectionDrained {
                                projection_sequence: None,
                                event: None,
                            };
                            let encrypted_response =
                                crate::transport::relay_crypto::encrypt_payload_for_peer(
                                    worker_private_key,
                                    &decrypted.sender_public_key,
                                    &serde_json::to_vec(&response)
                                        .expect("projection response should encode"),
                                )
                                .expect("fake worker should encrypt projection response");
                            send_claim_test_envelope(
                                &mut socket,
                                RelayEnvelope::DaemonPeerResponse {
                                    request_id,
                                    from_daemon_id: worker_id.to_string(),
                                    encrypted_response: Some(encrypted_response),
                                    error: None,
                                },
                            )
                            .await;
                        }
                        other => panic!("unexpected observed worker request: {other:?}"),
                    }
            }
            other => panic!("unexpected fake relay observation envelope: {other:?}"),
        }
    }
}

struct FakeRelayPeerRequest {
    socket: WebSocketStream<TcpStream>,
    request_id: String,
    target_id: String,
    request: RelayPeerRequest,
}

async fn receive_fake_relay_envelope(socket: &mut WebSocketStream<TcpStream>) -> RelayEnvelope {
    let message = tokio::time::timeout(std::time::Duration::from_secs(3), socket.next())
        .await
        .expect("fake relay frame should arrive before timeout")
        .expect("fake relay socket should remain open")
        .expect("fake relay frame should decode");
    serde_json::from_str(
        message
            .to_text()
            .expect("fake relay envelope should be text"),
    )
    .expect("fake relay envelope should deserialize")
}

async fn send_fake_relay_envelope(
    socket: &mut WebSocketStream<TcpStream>,
    envelope: RelayEnvelope,
) {
    socket
        .send(Message::Text(
            serde_json::to_string(&envelope)
                .expect("fake relay envelope should serialize")
                .into(),
        ))
        .await
        .expect("fake relay envelope should send");
}

// A lost turn on a cold home asks for a display name before promoting its
// successor. There is no named machine in this fixture.
async fn answer_lost_turn_inventory(listener: &TcpListener) {
    let (stream, _) = tokio::time::timeout(std::time::Duration::from_secs(3), listener.accept())
        .await
        .expect("home should ask for the lost worker's machine name")
        .expect("fake relay should accept the inventory connection");
    let mut socket = accept_async(stream)
        .await
        .expect("upgrade inventory connection");
    let RelayEnvelope::ClientMetadataRequest {
        request_id,
        query: RelayMetadataQuery::ListLiveMachines,
        ..
    } = receive_fake_relay_envelope(&mut socket).await
    else {
        panic!("expected machine inventory before successor dispatch");
    };
    send_fake_relay_envelope(
        &mut socket,
        RelayEnvelope::ClientMetadataResponse {
            request_id,
            machines: Some(Vec::new()),
            kernels: None,
            kernel: None,
            error: None,
        },
    )
    .await;
    close_claim_test_discovery(&mut socket, None).await;
}

async fn receive_fake_worker_peer_request(
    listener: &TcpListener,
    worker_id: &str,
    worker_machine_id: &str,
    worker_public_key: &str,
    worker_private_key: &str,
    lifecycle_probe: Option<(&ClaimTestRelayLifecycleProbe, &'static str)>,
) -> FakeRelayPeerRequest {
    if let Some((probe, operation)) = lifecycle_probe {
        probe.record(&format!("{operation}_worker_request_receive_started"), None);
    }
    let (stream, _) = tokio::time::timeout(std::time::Duration::from_secs(3), listener.accept())
        .await
        .expect("fake relay should accept metadata connection")
        .expect("fake relay metadata listener should accept");
    let mut discovery = accept_async(stream)
        .await
        .expect("fake relay should upgrade metadata connection");
    let RelayEnvelope::ClientMetadataRequest {
        request_id,
        query: RelayMetadataQuery::GetLiveKernel { .. },
        ..
    } = receive_fake_relay_envelope(&mut discovery).await
    else {
        panic!("expected public kernel metadata request");
    };
    let presence = serde_json::from_value(serde_json::json!({
        "kernel_id": worker_id,
        "machine_id": worker_machine_id,
        "public_key": worker_public_key,
    }))
    .expect("fake worker presence should deserialize");
    send_fake_relay_envelope(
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
    close_claim_test_discovery(&mut discovery, lifecycle_probe).await;

    let (stream, _) = tokio::time::timeout(std::time::Duration::from_secs(3), listener.accept())
        .await
        .expect("fake relay should accept temporary peer connection")
        .expect("fake relay peer listener should accept");
    let mut socket = crate::transport::relay_socket_connect::accept_as_relay(stream)
        .await
        .expect("fake relay should upgrade peer connection");
    assert!(matches!(
        receive_fake_relay_envelope(&mut socket).await,
        RelayEnvelope::DaemonRegister { .. }
    ));
    let RelayEnvelope::DaemonPeerRequest {
        request_id,
        target,
        encrypted_request,
    } = receive_fake_relay_envelope(&mut socket).await
    else {
        panic!("expected a public kernel peer request");
    };
    let target_id = target
        .daemon_id
        .or(target.daemon_alias)
        .expect("kernel peer request should identify its target");
    let decrypted = crate::transport::relay_crypto::decrypt_payload_for_private_key(
        worker_private_key,
        &encrypted_request,
    )
    .expect("fake worker should decrypt the public kernel request");
    let request = serde_json::from_slice(&decrypted.plaintext)
        .expect("fake worker request should deserialize");
    if let Some((probe, operation)) = lifecycle_probe {
        probe.record(&format!("{operation}_worker_request_received"), None);
    }
    FakeRelayPeerRequest {
        socket,
        request_id,
        target_id,
        request,
    }
}

async fn send_fake_worker_peer_error(
    request: FakeRelayPeerRequest,
    worker_id: &str,
    code: &str,
    message: &str,
) {
    let mut socket = request.socket;
    send_fake_relay_envelope(
        &mut socket,
        RelayEnvelope::DaemonPeerResponse {
            request_id: request.request_id,
            from_daemon_id: worker_id.to_string(),
            encrypted_response: None,
            error: Some(chariox_relay::protocol::RelayError {
                code: code.to_string(),
                message: message.to_string(),
                retryable: false,
            }),
        },
    )
    .await;
}

async fn send_fake_worker_peer_response(
    request: FakeRelayPeerRequest,
    worker_id: &str,
    worker_private_key: &str,
    home_public_key: &str,
    response: RelayPeerResponse,
) {
    let encrypted_response = crate::transport::relay_crypto::encrypt_payload_for_peer(
        worker_private_key,
        home_public_key,
        &serde_json::to_vec(&response).expect("fake worker response should serialize"),
    )
    .expect("fake worker should encrypt its public kernel response");
    let mut socket = request.socket;
    send_fake_relay_envelope(
        &mut socket,
        RelayEnvelope::DaemonPeerResponse {
            request_id: request.request_id,
            from_daemon_id: worker_id.to_string(),
            encrypted_response: Some(encrypted_response),
            error: None,
        },
    )
    .await;
}

struct ReceiptReconciliationFixture {
    app: Arc<Mutex<DaemonApp>>,
    runtime: KernelRuntimeState,
    session_id: String,
    agent_id: String,
    dispatch: crate::app::KernelRemotePromptDispatch,
    successor_prompt: crate::session::PromptQueueItem,
    successor_prompt_id: String,
    home_relay_token: String,
    home_public_key: String,
    worker_id: String,
    worker_machine_id: String,
    worker_public_key: String,
    worker_private_key: String,
    leased_agent_id: String,
}

async fn make_receipt_reconciliation_fixture(
    relay_url: &str,
    suffix: &str,
) -> ReceiptReconciliationFixture {
    build_receipt_reconciliation_fixture(relay_url, suffix, None, None).await
}

/// The uncertain prompt is the running turn of workflow node run `node_run_id` of workflow run
/// `workflow_run_id`.
async fn make_receipt_reconciliation_fixture_with_workflow_original(
    relay_url: &str,
    suffix: &str,
    workflow_run_id: &str,
    node_run_id: &str,
) -> ReceiptReconciliationFixture {
    build_receipt_reconciliation_fixture(
        relay_url,
        suffix,
        Some((workflow_run_id, node_run_id)),
        None,
    )
    .await
}

/// The queued successor is the prompt of workflow node run `node_run_id` of workflow run
/// `workflow_run_id`, whose turn is prepared and not yet started.
async fn make_receipt_reconciliation_fixture_with_workflow_successor(
    relay_url: &str,
    suffix: &str,
    workflow_run_id: &str,
    node_run_id: &str,
) -> ReceiptReconciliationFixture {
    build_receipt_reconciliation_fixture(
        relay_url,
        suffix,
        None,
        Some((workflow_run_id, node_run_id)),
    )
    .await
}

/// A workflow run whose only node run `node_run_id`, for `agent_id`, has `status`.
fn create_fixture_workflow_run(
    app: &mut DaemonApp,
    session_id: &str,
    agent_id: &str,
    (workflow_run_id, node_run_id): (&str, &str),
    status: crate::session::WorkflowNodeRunStatus,
) {
    let workflow = app
        .sessions_mut()
        .create_workflow(session_id, Some(format!("workflow-{workflow_run_id}")))
        .expect("fixture workflow should be created");
    let mut node_run =
        crate::session::WorkflowNodeRun::new(node_run_id, "node-fixture", agent_id, 1, status);
    node_run.set_turn_envelope(Some(crate::session::WorkflowTurnEnvelope::new(
        format!("workflow-ack:{node_run_id}"),
        "workflow node prompt".to_string(),
        None,
        None,
    )));
    let mut workflow_run = crate::session::WorkflowRun::new(
        workflow_run_id,
        workflow.id(),
        "endpoint-fixture",
        "node-fixture",
        Some("invoke".to_string()),
        None,
        vec![node_run],
        Vec::new(),
    );
    workflow_run.set_active_node_run(node_run_id);
    let mut session = app
        .sessions()
        .get_session(session_id)
        .expect("home session should exist");
    session.create_workflow_run(workflow_run);
    app.sessions_mut().restore_session(session);
}

async fn build_receipt_reconciliation_fixture(
    relay_url: &str,
    suffix: &str,
    workflow_original: Option<(&str, &str)>,
    workflow_successor: Option<(&str, &str)>,
) -> ReceiptReconciliationFixture {
    let mut home_config = crate::config::DaemonConfig::for_tests();
    home_config.relay_url = Some(relay_url.to_string());
    let home_relay_token = format!("receipt-home-token-{suffix}");
    home_config.relay_token = Some(home_relay_token.clone());
    home_config.relay_request_timeout_ms = 3_000;
    let home_public_key = home_config.relay_public_key.clone();
    let worker_config = crate::config::DaemonConfig::for_tests();
    let worker_public_key = worker_config.relay_public_key.clone();
    let worker_private_key = worker_config.relay_private_key.clone();
    let worker_id = format!("worker-receipt-{suffix}");
    let worker_machine_id = format!("machine-receipt-{suffix}");
    let leased_agent_id = format!("leased-agent-receipt-{suffix}");

    let mut app = crate::test_support::bootstrap_authenticated_app(home_config)
        .expect("home app should bootstrap with authenticated Codex test profiles");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            crate::session::CreateSessionRequest::new(
                format!("workspace-receipt-{suffix}"),
                format!("worktree-receipt-{suffix}"),
            )
            .with_agent_defaults(
                crate::session::SessionAgentDefaults::new("codex").with_model("gpt-test"),
            ),
        )
        .expect("home session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            format!("receipt-client-{suffix}"),
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("home attachment should be created");
    app.agents
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: worker_id.clone(),
                worker_machine_id: worker_machine_id.clone(),
                execution_lease_id: format!("lease-receipt-{suffix}"),
                leased_agent_id: leased_agent_id.clone(),
                active_worker_provider_run_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .expect("home agent should bind to fake worker");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let requested_prompt_id = format!("uncertain-prompt-{suffix}");
    let original = match workflow_original {
        None => crate::session::PromptQueueItem::new(
            &requested_prompt_id,
            &attachment_id,
            &agent_id,
            "exact prompt whose worker admission is uncertain",
            crate::session::PromptStatus::Queued,
        ),
        Some(ids) => {
            create_fixture_workflow_run(
                &mut app,
                &session_id,
                &agent_id,
                ids,
                crate::session::WorkflowNodeRunStatus::Running,
            );
            crate::session::PromptQueueItem::new(
                &requested_prompt_id,
                crate::scheduler::runtime::workflow_prompt_source_attachment_id(ids.0),
                &agent_id,
                "exact workflow prompt whose worker admission is uncertain",
                crate::session::PromptStatus::Queued,
            )
            .with_workflow_context(ids.0, ids.1)
        }
    };
    let started = app
        .prompt_owner_submit_prepared_prompt(&session_id, original, false)
        .expect("uncertain home prompt should start");
    let crate::session::PromptSubmissionOutcome::Started {
        prompt: active_prompt,
    } = started
    else {
        panic!("uncertain home prompt should be active");
    };
    let prompt_id = active_prompt.id().to_string();
    app.mark_active_prompt_delivery(
        &session_id,
        &agent_id,
        &prompt_id,
        crate::session::DurablePromptDeliveryPhase::Dispatching,
        None,
        None,
    )
    .expect("home prompt should persist its uncertain Dispatching phase");

    let successor = match workflow_successor {
        None => crate::session::PromptQueueItem::new(
            format!("successor-input-{suffix}"),
            &attachment_id,
            &agent_id,
            "one successor must remain ordered behind the uncertain prompt",
            crate::session::PromptStatus::Queued,
        ),
        Some((workflow_run_id, node_run_id)) => {
            create_fixture_workflow_run(
                &mut app,
                &session_id,
                &agent_id,
                (workflow_run_id, node_run_id),
                crate::session::WorkflowNodeRunStatus::Ready,
            );
            crate::session::PromptQueueItem::new(
                format!("successor-input-{suffix}"),
                crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run_id),
                &agent_id,
                "workflow node prompt",
                crate::session::PromptStatus::Queued,
            )
            .with_workflow_context(workflow_run_id, node_run_id)
        }
    };
    let queued = app
        .prompt_owner_submit_prepared_prompt(&session_id, successor, true)
        .expect("successor should queue");
    let crate::session::PromptSubmissionOutcome::Queued {
        prompt: successor_prompt,
    } = queued
    else {
        panic!("successor should remain queued behind Dispatching prompt");
    };
    let successor_prompt_id = successor_prompt.id().to_string();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let agent_instance = runtime
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("home agent should remain available");
    // Row 713: the lease's placement made the worker its tracked copy of the Codex account,
    // so a turn that starts without a live worker run sends only its prompt.
    let owner = runtime.provider_account_authority_owner_user_id(agent_instance.owner_user_id());
    let profile = runtime
        .owned
        .provider_account_profiles
        .get(&owner, "codex", agent_instance.provider_account_profile())
        .expect("the leased agent's Codex account should exist");
    runtime
        .owned
        .provider_account_profiles
        .update_materialization_status(
            &owner,
            "codex",
            &profile.profile_id,
            crate::account_profile::ProviderAccountMaterializationStatus {
                target_kind: crate::account_profile::ProviderAccountMaterializationTargetKind::Copy,
                target_ref: worker_id.clone(),
                state: crate::account_profile::ProviderAccountMaterializationState::Materialized,
                observed_at_ms: crate::session::unix_epoch_ms(),
                last_error: None,
            },
        )
        .expect("the worker's tracked account copy should record");
    let dispatch = runtime
        .remote_prompt_recovery_dispatch(&agent_instance)
        .expect("recovery dispatch should reconstruct")
        .expect("uncertain prompt should remain active");

    ReceiptReconciliationFixture {
        app,
        runtime,
        session_id,
        agent_id,
        dispatch,
        successor_prompt,
        successor_prompt_id,
        home_relay_token,
        home_public_key,
        worker_id,
        worker_machine_id,
        worker_public_key,
        worker_private_key,
        leased_agent_id,
    }
}

mod receipt_reconciliation {
    use super::*;

    // Completion projection synchronously bridges its best-effort worker git
    // observation through `block_on_relay_future`; keep this fake relay on a
    // second executor worker so it can answer that request while the bridge waits.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn claimed_receipt_recovery_routes_one_cancellation_then_drains_completion() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "cancel-claimed").await;
        let trace_relay_url = relay_url.clone();
        fixture
            .runtime
            .owned
            .begin_remote_prompt_cancellation(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
            )
            .expect("cancellation intent should persist before receipt recovery");

        let (cancel_seen_tx, cancel_seen_rx) = tokio::sync::oneshot::channel();
        let (release_cancel_tx, release_cancel_rx) = tokio::sync::oneshot::channel();
        let (drain_seen_tx, drain_seen_rx) = tokio::sync::oneshot::channel();
        let (release_drain_tx, release_drain_rx) = tokio::sync::oneshot::channel();
        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_relay_token = fixture.home_relay_token.clone();
        let home_public_key = fixture.home_public_key.clone();
        let leased_agent_id = fixture.leased_agent_id.clone();
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let successor_prompt = fixture.successor_prompt.prompt().to_string();
        let state_tags_successor_prompt = successor_prompt.clone();
        let state_tags_runtime = fixture.runtime.clone();
        let state_tags_session_id = fixture.session_id.clone();
        let state_tags_agent_id = fixture.agent_id.clone();
        let run_id = "worker-run-cancel-claimed".to_string();
        let relay_lifecycle_probe = ClaimTestRelayLifecycleProbe::new();
        let server_lifecycle_probe = relay_lifecycle_probe.clone();
        let heartbeat_probe = relay_lifecycle_probe.clone();
        let executor_heartbeat = tokio::spawn(async move {
            for beat in 1..=4 {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                heartbeat_probe.record(&format!("fake_relay_executor_heartbeat_{beat}"), None);
            }
        });
        let server = tokio::spawn(async move {
            let receipt_request = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                Some((&server_lifecycle_probe, "receipt")),
            )
            .await;
            assert_eq!(receipt_request.target_id, worker_id);
            assert!(matches!(
                &receipt_request.request,
                RelayPeerRequest::ReconcileLeasedPromptReceipt {
                    leased_agent_id: requested_agent,
                    home_prompt_id: requested_prompt,
                    ..
                } if requested_agent == &leased_agent_id && requested_prompt == &prompt_id
            ));
            server_lifecycle_probe.record("receipt_response_send_started", None);
            send_fake_worker_peer_response(
                receipt_request,
                &worker_id,
                &worker_private_key,
                &home_public_key,
                RelayPeerResponse::LeasedPromptReceiptQueried {
                    receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                        home_prompt_id: prompt_id.clone(),
                        worker_provider_run_id: run_id.clone(),
                        phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                        target_home_prompt_id: None,
                        execution_lease_id: Some("lease-receipt-cancel-claimed".to_string()),
                    }),
                },
            )
            .await;
            server_lifecycle_probe.record("receipt_response_send_completed", None);

            let cancel_request = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                Some((&server_lifecycle_probe, "cancel")),
            )
            .await;
            assert_eq!(cancel_request.target_id, worker_id);
            assert!(matches!(
                &cancel_request.request,
                RelayPeerRequest::CancelLeasedPrompt {
                    leased_agent_id: requested_agent,
                    home_prompt_id: requested_prompt,
                    worker_provider_run_id: requested_run,
                } if requested_agent == &leased_agent_id
                    && requested_prompt == &prompt_id
                    && requested_run == &run_id
            ));
            cancel_seen_tx
                .send(())
                .expect("test should still be waiting for the cancellation request");
            release_cancel_rx
                .await
                .expect("test should release the cancellation response");
            server_lifecycle_probe.record("cancel_response_send_started", None);
            send_fake_worker_peer_response(
                cancel_request,
                &worker_id,
                &worker_private_key,
                &home_public_key,
                RelayPeerResponse::LeasedPromptCancelled {
                    cancellation: crate::session::PromptCancellation {
                        prompt: crate::session::PromptQueueItem::new(
                            "worker-local-cancel-claimed",
                            "worker-attachment-cancel-claimed",
                            &leased_agent_id,
                            "exact prompt whose worker admission is uncertain",
                            crate::session::PromptStatus::Cancelling,
                        ),
                        started_next: None,
                    },
                },
            )
            .await;
            server_lifecycle_probe.record("cancel_response_send_completed", None);

            // Requiring the projection request next proves concurrent callers did not issue a
            // second cancellation request after the claimed send was acknowledged.
            let drain_request = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                Some((&server_lifecycle_probe, "drain")),
            )
            .await;
            assert_eq!(drain_request.target_id, worker_id);
            assert!(matches!(
                &drain_request.request,
                RelayPeerRequest::DrainLeasedRuntimeProjection {
                    leased_agent_id: requested_agent,
                    provider_run_id: requested_run,
                    pump_output: true,
                    ..
                } if requested_agent == &leased_agent_id && requested_run == &run_id
            ));
            drain_seen_tx
                .send(())
                .expect("test should still be waiting for the projection drain");
            release_drain_rx
                .await
                .expect("test should release the terminal projection");
            let successor_trace_checkpoint =
                relay_discovery::relay_discovery_test_trace_checkpoint(&trace_relay_url);
            server_lifecycle_probe.record("drain_response_send_started", None);
            send_fake_worker_peer_response(
                drain_request,
                &worker_id,
                &worker_private_key,
                &home_public_key,
                RelayPeerResponse::LeasedRuntimeProjectionDrained {
                    projection_sequence: None,
                    event: Some(RelayPeerEvent::LeasedRuntimeProjection {
                        home_session_id: session_id,
                        home_agent_id: agent_id,
                        provider_run_id: run_id.clone(),
                        provider_run: None,
                        prompts: Vec::new(),
                        output_chunks: Vec::new(),
                        notices: Vec::new(),
                        completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                            model_usage: Vec::new(),
                            background_notifications: Vec::new(),
                            failure: None,
                            message_id: "cancel-claimed-completion".to_string(),
                            completed_at_ms: 1,
                            home_prompt_id: Some(prompt_id.clone()),
                            provider_termination: None,
                        }],
                        claimed_steer_prompt_ids: Vec::new(),
                    }),
                },
            )
            .await;
            server_lifecycle_probe.record("drain_response_send_completed", None);

            let observation_request = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                Some((&server_lifecycle_probe, "completion_observation")),
            )
            .await;
            assert_eq!(observation_request.target_id, worker_id);
            assert!(matches!(
                &observation_request.request,
                RelayPeerRequest::ObserveLeasedGitAfter {
                    leased_agent_id: requested_agent,
                    provider_run_id: requested_run,
                } if requested_agent == &leased_agent_id && requested_run == &run_id
            ));
            server_lifecycle_probe.record("completion_observation_response_send_started", None);
            send_fake_worker_peer_response(
                observation_request,
                &worker_id,
                &worker_private_key,
                &home_public_key,
                RelayPeerResponse::LeasedGitObserved {
                    provider_run_id: run_id.clone(),
                    git_observations: Vec::new(),
                    workspace_live_sync_change: None,
                },
            )
            .await;
            server_lifecycle_probe.record("completion_observation_response_send_completed", None);

            let (
                mut successor_peer,
                successor_request_id,
                successor_sender_key,
                successor_home_prompt_id,
                successor_identity,
            ) = accept_claim_test_prompt(
                &listener,
                &worker_id,
                &worker_machine_id,
                &home_relay_token,
                &home_public_key,
                &worker_public_key,
                &worker_private_key,
                "queued successor submission",
                Some(successor_trace_checkpoint),
                Some(&server_lifecycle_probe),
                {
                    let lifecycle_for_diagnostics = server_lifecycle_probe.clone();
                    move || {
                        format!(
                            "{};relay_lifecycle=[{}]",
                            claim_test_successor_state_tags(
                                &state_tags_runtime,
                                &state_tags_session_id,
                                &state_tags_agent_id,
                                &state_tags_successor_prompt,
                            ),
                            lifecycle_for_diagnostics.snapshot(),
                        )
                    }
                },
            )
            .await;
            assert_ne!(successor_home_prompt_id, prompt_id);
            assert_eq!(
                successor_identity,
                format!("{leased_agent_id}\n{successor_prompt}")
            );
            acknowledge_claim_test_prompt(
                &mut successor_peer,
                successor_request_id,
                &successor_sender_key,
                &worker_id,
                &worker_private_key,
                &successor_home_prompt_id,
                &leased_agent_id,
                &successor_prompt,
                "worker-run-cancel-successor",
            )
            .await;
            assert_no_duplicate_claim_submission(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
            )
            .await;
        });

        fixture
            .runtime
            .spawn_remote_prompt_receipt_reconciliation(fixture.dispatch.clone());
        tokio::time::timeout(std::time::Duration::from_secs(3), cancel_seen_rx)
            .await
            .expect("claimed receipt recovery should route cancellation before timeout")
            .expect("fake worker should report the exact cancellation request");

        let duplicate_cancellation = fixture
            .runtime
            .cancel_remote_agent_prompt_if_remote(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
                None,
                None,
            )
            .await
            .expect("concurrent cancellation should preserve the durable intent")
            .expect("the remote prompt should remain held for terminal projection");
        assert_eq!(
            duplicate_cancellation.cancellation.prompt.id(),
            fixture.dispatch.prompt_id,
            "the concurrent request must retain the same home prompt"
        );
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .expect("home session should remain available");
        let pending_prompt = fixture
            .runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &fixture.agent_id)
            .expect("the worker run should remain held until terminal projection");
        assert_eq!(pending_prompt.id(), fixture.dispatch.prompt_id);
        assert_eq!(
            pending_prompt.status(),
            crate::session::PromptStatus::Cancelling
        );
        assert_eq!(
            pending_prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        );
        assert_eq!(
            pending_prompt.durable_delivery_provider_run_id(),
            Some("worker-run-cancel-claimed")
        );
        release_cancel_tx
            .send(())
            .expect("fake worker should still be waiting to acknowledge cancellation");

        tokio::time::timeout(std::time::Duration::from_secs(3), drain_seen_rx)
            .await
            .expect("successful cancellation must start an authoritative projection drain")
            .expect("fake worker should report the projection request");
        release_drain_tx
            .send(())
            .expect("fake worker should still be waiting to publish terminal projection");
        server
            .await
            .expect("fake worker should serve receipt, cancellation, and terminal projection");
        executor_heartbeat.abort();

        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let session = fixture
                    .runtime
                    .owned
                    .session_store
                    .get_session(&fixture.session_id)
                    .unwrap();
                let (active, queued) = fixture
                    .runtime
                    .owned
                    .prompt_state_owner
                    .state_parts(&session, &fixture.agent_id);
                if active.as_ref().is_some_and(|prompt| {
                    prompt.id() != fixture.dispatch.prompt_id
                        && prompt.prompt() == fixture.successor_prompt.prompt()
                        && prompt.durable_delivery_phase()
                            == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                }) && queued.is_empty()
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("terminal projection should durably promote the queued successor once");
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .expect("home session should remain available");
        let (active, queued) = fixture
            .runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &fixture.agent_id);
        let active = active.expect("successor should be active after cancellation drain");
        assert_eq!(active.prompt(), fixture.successor_prompt.prompt());
        assert!(
            queued.is_empty(),
            "the queued successor should advance exactly once"
        );
        assert_eq!(
            active.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered),
            "the successor should dispatch once after terminal projection drain"
        );
    }

    #[tokio::test]
    async fn claimed_successor_handoff_reconstructs_current_intent_and_prunes_stale_phases() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "claim-handoff").await;
        let mut claim = RemotePromptAgentClaim::try_acquire(
            Arc::clone(&fixture.runtime.owned.remote_prompt_recoveries),
            &fixture.session_id,
            &fixture.agent_id,
        )
        .expect("the test should own the production recovery claim");
        claim.mark_active_prompt(&fixture.dispatch.prompt_id);
        fixture
            .runtime
            .owned
            .begin_remote_prompt_cancellation(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
            )
            .expect("cancellation intent should persist before advancement");
        fixture
            .runtime
            .finalize_expected_remote_prompt_cancellation_and_advance(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
                None,
            )
            .expect("settled cancellation should promote the queued successor");

        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .expect("home session should remain available");
        let active = fixture
            .runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &fixture.agent_id)
            .expect("queued successor should be active");
        assert_eq!(active.prompt(), fixture.successor_prompt.prompt());
        assert_eq!(active.id(), fixture.successor_prompt_id.as_str());
        assert_eq!(active.pending_prompt_id(), None);
        // The ending of the stopped turn comes once more: its successor goes on.
        let late = fixture
            .runtime
            .finalize_expected_remote_prompt_cancellation_and_advance(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
                Some(&fixture.dispatch.prompt_id),
            );
        assert!(matches!(
            late,
            Err(crate::error::DaemonError::NoActivePrompt { .. })
        ));
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .expect("home session should remain available");
        let still_active = fixture
            .runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &fixture.agent_id)
            .expect("the successor should still be active");
        assert_eq!(still_active.id(), active.id());
        assert_eq!(still_active.status(), active.status());
        assert!(
            claim.release_or_restart(),
            "queued dispatch should wake its owner"
        );
        let pending = claim
            .take_pending_dispatch()
            .expect("claim should retain the exact promoted dispatch intent");
        assert_eq!(pending.prompt_id.as_str(), active.id());
        assert_eq!(
            pending.source_attachment_id,
            fixture.dispatch.source_attachment_id
        );

        let rebuilt = fixture
            .runtime
            .remote_prompt_dispatch_after_claim_restart(&fixture.session_id, &fixture.agent_id)
            .await
            .expect("claim restart should inspect current prompt state")
            .expect("current accepted successor should remain dispatchable");
        assert_eq!(rebuilt.prompt_id.as_str(), active.id());
        assert_eq!(rebuilt.worker_kernel_id, fixture.worker_id);
        assert_eq!(rebuilt.leased_agent_id, fixture.leased_agent_id);

        fixture
            .app
            .lock()
            .await
            .mark_active_prompt_delivery(
                &fixture.session_id,
                &fixture.agent_id,
                &rebuilt.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                None,
                None,
            )
            .expect("dispatch phase should persist before transport");
        assert!(fixture
            .runtime
            .remote_prompt_dispatch_after_claim_restart(&fixture.session_id, &fixture.agent_id)
            .await
            .expect("dispatching successor should remain held for reconciliation")
            .is_none());
    }

    #[tokio::test]
    async fn completed_worker_receipt_drains_projection_and_durably_promotes_one_successor() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "completed").await;
        // Completion admits the queued successor and normally starts its network
        // dispatch. Hold the per-agent claim so this test ends at the durable,
        // observable admission boundary without issuing a second prompt request.
        let _dispatch_claim = RemotePromptAgentClaim::try_acquire(
            Arc::clone(&fixture.runtime.owned.remote_prompt_recoveries),
            &fixture.session_id,
            &fixture.agent_id,
        )
        .expect("test should hold the successor dispatch claim");

        let app = Arc::clone(&fixture.app);
        let listener_worker_id = fixture.worker_id.clone();
        let listener_worker_machine_id = fixture.worker_machine_id.clone();
        let listener_worker_public_key = fixture.worker_public_key.clone();
        let listener_worker_private_key = fixture.worker_private_key.clone();
        let listener_home_public_key = fixture.home_public_key.clone();
        let listener_leased_agent_id = fixture.leased_agent_id.clone();
        let listener_prompt_id = fixture.dispatch.prompt_id.clone();
        let listener_session_id = fixture.session_id.clone();
        let listener_agent_id = fixture.agent_id.clone();
        let server = tokio::spawn(async move {
            let receipt_request = receive_fake_worker_peer_request(
                &listener,
                &listener_worker_id,
                &listener_worker_machine_id,
                &listener_worker_public_key,
                &listener_worker_private_key,
                None,
            )
            .await;
            assert_eq!(receipt_request.target_id, listener_worker_id);
            assert!(
                app.try_lock().is_ok(),
                "receipt query must not hold DaemonApp"
            );
            assert!(matches!(
                &receipt_request.request,
                RelayPeerRequest::ReconcileLeasedPromptReceipt {
                    leased_agent_id,
                    home_prompt_id,
                    ..
                } if leased_agent_id == &listener_leased_agent_id
                    && home_prompt_id == &listener_prompt_id
            ));
            send_fake_worker_peer_response(
                receipt_request,
                &listener_worker_id,
                &listener_worker_private_key,
                &listener_home_public_key,
                RelayPeerResponse::LeasedPromptReceiptQueried {
                    receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                        home_prompt_id: listener_prompt_id.clone(),
                        worker_provider_run_id: "worker-run-completed-receipt".to_string(),
                        phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Completed,
                        target_home_prompt_id: None,
                        execution_lease_id: Some("lease-receipt-completed".to_string()),
                    }),
                },
            )
            .await;

            let projection_request = receive_fake_worker_peer_request(
                &listener,
                &listener_worker_id,
                &listener_worker_machine_id,
                &listener_worker_public_key,
                &listener_worker_private_key,
                None,
            )
            .await;
            assert_eq!(projection_request.target_id, listener_worker_id);
            assert!(
                app.try_lock().is_ok(),
                "projection drain must not hold DaemonApp"
            );
            assert!(matches!(
                &projection_request.request,
                RelayPeerRequest::DrainLeasedRuntimeProjection {
                    leased_agent_id,
                    provider_run_id,
                    pump_output: true,
                    ..
                } if leased_agent_id == &listener_leased_agent_id
                    && provider_run_id.as_str() == "worker-run-completed-receipt"
            ));
            send_fake_worker_peer_response(
                projection_request,
                &listener_worker_id,
                &listener_worker_private_key,
                &listener_home_public_key,
                RelayPeerResponse::LeasedRuntimeProjectionDrained {
                    projection_sequence: None,
                    event: Some(RelayPeerEvent::LeasedRuntimeProjection {
                        home_session_id: listener_session_id,
                        home_agent_id: listener_agent_id,
                        provider_run_id: "worker-run-completed-receipt".to_string(),
                        provider_run: None,
                        prompts: Vec::new(),
                        output_chunks: Vec::new(),
                        notices: Vec::new(),
                        completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                            model_usage: Vec::new(),
                            background_notifications: Vec::new(),
                            failure: None,
                            message_id: "completed-receipt-assistant-message".to_string(),
                            completed_at_ms: 1,
                            home_prompt_id: Some(listener_prompt_id),
                            provider_termination: None,
                        }],
                        claimed_steer_prompt_ids: Vec::new(),
                    }),
                },
            )
            .await;
        });

        assert!(fixture
            .runtime
            .recover_remote_prompt_after_kernel_restart(
                &fixture.session_id,
                &fixture.agent_id,
                Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
                None,
            )
            .await
            .expect("completed worker receipt should reconcile"));
        server
            .await
            .expect("fake relay should serve receipt and projection");

        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .expect("home session should remain available");
        let (active, queued) = fixture
            .runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &fixture.agent_id);
        let active = active.expect("exactly one queued successor should be admitted");
        assert_eq!(active.id(), fixture.successor_prompt_id);
        assert_eq!(active.pending_prompt_id(), None);
        assert_eq!(active.prompt(), fixture.successor_prompt.prompt());
        assert!(queued.is_empty(), "the successor should be promoted once");

        let events = fixture
            .runtime
            .owned
            .operational_history_store
            .load_session_events_for_agent_sequence_range(
                &fixture.session_id,
                &fixture.agent_id,
                0,
                i64::MAX as u64,
            )
            .expect("durable home history should load");
        let settlements = events
            .iter()
            .filter(|event| {
                event.prompt_id.as_deref() == Some(fixture.dispatch.prompt_id.as_str())
                    && event
                        .metadata
                        .contains_key(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)
            })
            .count();
        assert_eq!(
            settlements, 1,
            "home settlement should be durable exactly once"
        );
    }

    #[tokio::test]
    async fn waiting_worker_receipt_requeues_exact_prompt_after_home_restart() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "memory").await;
        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_public_key = fixture.home_public_key.clone();
        let leased_agent_id = fixture.leased_agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let server = tokio::spawn(async move {
            let request = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                None,
            )
            .await;
            assert!(matches!(
                &request.request,
                RelayPeerRequest::ReconcileLeasedPromptReceipt {
                    leased_agent_id: queried_agent_id,
                    home_prompt_id,
                    ..
                } if queried_agent_id == &leased_agent_id && home_prompt_id == &prompt_id
            ));
            send_fake_worker_peer_response(
                request,
                &worker_id,
                &worker_private_key,
                &home_public_key,
                RelayPeerResponse::LeasedPromptReceiptQueried {
                    receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                        home_prompt_id: prompt_id,
                        worker_provider_run_id: String::new(),
                        phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::WaitingForMemory,
                        target_home_prompt_id: None,
                        execution_lease_id: Some("lease-receipt-memory".into()),
                    }),
                },
            )
            .await;
        });

        assert!(fixture
            .runtime
            .recover_remote_prompt_after_kernel_restart(
                &fixture.session_id,
                &fixture.agent_id,
                Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
                None,
            )
            .await
            .unwrap());
        server.await.unwrap();

        let owned = &fixture.runtime.owned;
        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let restored = crate::runtime::prompt_state::PromptStateOwner::default();
        restored.restore_session_state(&session);
        let (active, queued) = restored.state_parts(&session, &fixture.agent_id);
        assert!(active.is_none());
        assert_eq!(queued[0].id(), fixture.dispatch.prompt_id);
        assert_eq!(
            queued[0].launch_wait(),
            Some("Waiting for the other machine")
        );
        assert!(!queued[0].durable_delivery_reconciliation_pending());
        assert_eq!(queued[1].id(), fixture.successor_prompt_id);
        assert_eq!(
            owned
                .advance_next_queued_remote_prompt_dispatch(&fixture.session_id, &fixture.agent_id)
                .unwrap()
                .unwrap()
                .remote_dispatch
                .unwrap()
                .prompt_id,
            fixture.dispatch.prompt_id
        );
    }

    #[tokio::test]
    async fn rejected_original_worker_receipt_settles_once_cases() {
        {
            eprintln!(
            "case: rejected_original_worker_receipt_settles_once_and_preserves_queued_successor"
        );
            rejected_original_worker_receipt_settles_once(
                None,
                crate::transport::relay_peer::LeasedPromptRejection::ExecutableMissing,
                "Install it on that machine.",
                false,
                false,
            )
            .await;
            // Row 787: a submit lost on the relay ends once with its reason, never left Running.
        }
        {
            eprintln!("case: a_prompt_the_worker_never_received_settles_once_with_its_reason");
            rejected_original_worker_receipt_settles_once(
                None,
                crate::transport::relay_peer::LeasedPromptRejection::NotReceived,
                "nothing ran. Send it again.",
                false,
                false,
            )
            .await;
            // Row 787 (live cell F after C): the worker restarted and lost the leased agent. A relay
            // error reporting that is not authenticated by the worker, so the prompt stays in
            // reconciliation; it settles once only on the worker's own encrypted answer.
        }
        {
            eprintln!("case: a_lost_leased_agent_settles_only_on_the_workers_authenticated_answer");
            rejected_original_worker_receipt_settles_once(
                Some("leased_agent_not_found"),
                crate::transport::relay_peer::LeasedPromptRejection::NotReceived,
                "nothing ran. Send it again.",
                false,
                false,
            )
            .await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rejected_original_worker_receipt_settles_once_more_cases() {
        // The worker restarted after its durable Dispatching receipt, once the provider run was
        // bound: the turn may have started. Like a lost accepted turn it ends once, failed and
        // never replayed, says so, and the queue moves on to its successor without an owner card.
        {
            eprintln!("case: an_interrupted_worker_admission_settles_once_with_its_reason");
            rejected_original_worker_receipt_settles_once(
                None,
                crate::transport::relay_peer::LeasedPromptRejection::Interrupted,
                "restarted while starting this turn, so it may have partly run.",
                true,
                false,
            )
            .await;
            // Review P1 (#1850): home fails once to commit the interrupted turn's ending. The exact
            // prompt stays held and in reconciliation, so the retry ends it once, its task and the
            // queued successor finish, and durable state no longer holds the original prompt.
        }
        {
            eprintln!("case: an_interrupted_admission_whose_home_commit_fails_once_still_ends_once_and_runs_its_successor");
            rejected_original_worker_receipt_settles_once(
                None,
                crate::transport::relay_peer::LeasedPromptRejection::Interrupted,
                "restarted while starting this turn, so it may have partly run.",
                true,
                true,
            )
            .await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row2159_interrupted_remote_agent_message_never_auto_resends_and_tells_sender() {
        use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "row2159-msg").await;
        let store = &fixture.runtime.owned.durable_state_store;
        let now = crate::session::unix_epoch_ms();
        let sender_id = "agent-sender-row2159";

        // Register the sender's task so delivery_failure::tell_sender knows it is a local agent.
        store
            .agent_lifecycle(Operation::Begin {
                room: fixture.session_id.clone(),
                owner: String::new(),
                agent: sender_id.to_string(),
                prompt: "sender-prompt".to_string(),
                run: Some("sender-run".to_string()),
                now,
            })
            .expect("sender task should start");

        // Enqueue an urgent message from sender -> leased recipient and bind it to the interrupted prompt.
        let mut msg = occurrence(
            &fixture.session_id,
            &fixture.agent_id,
            sender_id,
            "row2159-msg-1",
            "message",
            serde_json::json!({
                "message": "Run the release script once",
                "sender_room_id": fixture.session_id,
            }),
        );
        msg.urgent = true;
        let Outcome::Event(enqueued) = store
            .agent_lifecycle(Operation::Send {
                task: "sender-prompt".to_string(),
                prompt: "sender-prompt".to_string(),
                event: msg,
            })
            .expect("message should enqueue")
        else {
            panic!("expected enqueued event");
        };
        store
            .agent_lifecycle(Operation::Attempt {
                room: fixture.session_id.clone(),
                agent: fixture.agent_id.clone(),
                sequence: enqueued.sequence,
                prompt: fixture.dispatch.prompt_id.clone(),
                target: None,
                run: None,
                now,
                work: None,
                through: enqueued.sequence,
            })
            .expect("message attempt should bind to interrupted prompt");

        let reason = format!(
            "Worker kernel {} restarted while starting this turn, so it may have partly run.",
            fixture.worker_id
        );
        let outcome = crate::provider::TurnOutcome::new(
            crate::provider::TurnOutcomeKind::InterruptedByRestart,
            false,
            &reason,
        );
        fixture
            .runtime
            .end_interrupted_remote_prompt_admission(&fixture.dispatch, outcome)
            .await
            .expect("interrupted remote prompt admission should settle");

        let recipient_inbox = store
            .agent_inbox(&fixture.session_id, &fixture.agent_id, 0)
            .expect("recipient inbox should load");
        let settled_msg = recipient_inbox
            .iter()
            .find(|event| event.sequence == enqueued.sequence)
            .expect("sent message row should remain in inbox");
        assert_eq!(
            settled_msg.state, "failed",
            "interrupted remote agent message must never return to pending for auto-resend"
        );

        let sender_inbox = store
            .agent_inbox(&fixture.session_id, sender_id, 0)
            .expect("sender inbox should load");
        let lost = sender_inbox
            .iter()
            .find(|event| event.kind == "source_lost")
            .expect("sender must receive source_lost explaining the restart");
        assert_eq!(
            lost.payload["public_answer"]["reason"], "interrupted_by_restart",
            "sender source_lost must identify interrupted_by_restart: {lost:?}"
        );
        let detail = lost.payload["public_answer"]["detail"]
            .as_str()
            .unwrap_or_default();
        assert!(
            detail.contains("restarted while starting this turn, so it may have partly run"),
            "sender source_lost must carry the restart sentence: {lost:?}"
        );

        // Sender can explicitly send the message again after being told.
        let mut resend = occurrence(
            &fixture.session_id,
            &fixture.agent_id,
            sender_id,
            "row2159-msg-2",
            "message",
            serde_json::json!({
                "message": "Run the release script once",
                "sender_room_id": fixture.session_id,
            }),
        );
        resend.urgent = true;
        let Outcome::Event(resent) = store
            .agent_lifecycle(Operation::Send {
                task: "sender-prompt".to_string(),
                prompt: "sender-prompt".to_string(),
                event: resend,
            })
            .expect("sender should be able to send the message again")
        else {
            panic!("expected resent event");
        };
        assert_eq!(resent.state, "pending");
    }

    // The interrupted admission's queued successor is a workflow node's prompt: it starts like
    // any promoted workflow prompt, its node runs and the worker gets its workflow context.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_interrupted_admissions_workflow_successor_starts_its_workflow_node() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let workflow_run_id = "workflow-run-successor";
        let node_run_id = "node-run-successor";
        let fixture = make_receipt_reconciliation_fixture_with_workflow_successor(
            &relay_url,
            "interrupted-workflow",
            workflow_run_id,
            node_run_id,
        )
        .await;
        {
            let owned = &fixture.runtime.owned;
            let mut config = owned.config_projection.snapshot();
            config.room_agent_tools = true;
            owned.config_projection.update(config);
        }

        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_public_key = fixture.home_public_key.clone();
        let leased_agent_id = fixture.leased_agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let successor_prompt_id = fixture.successor_prompt_id.clone();
        let (submitted_tx, submitted_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let mut submitted_tx = Some(submitted_tx);
            loop {
                let next = receive_fake_worker_peer_request(
                    &listener,
                    &worker_id,
                    &worker_machine_id,
                    &worker_public_key,
                    &worker_private_key,
                    None,
                )
                .await;
                let response = match &next.request {
                    RelayPeerRequest::ReconcileLeasedPromptReceipt { home_prompt_id, .. }
                        if home_prompt_id == &prompt_id =>
                    {
                        RelayPeerResponse::LeasedPromptReceiptQueried {
                            receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                                home_prompt_id: prompt_id.clone(),
                                worker_provider_run_id: String::new(),
                                phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::AdmissionRejected(
                                    crate::transport::relay_peer::LeasedPromptRejection::Interrupted,
                                ),
                                target_home_prompt_id: None,
                                execution_lease_id: Some(
                                    "lease-receipt-interrupted-workflow".to_string(),
                                ),
                            }),
                        }
                    }
                    RelayPeerRequest::SubmitLeasedPrompt {
                        workflow_context, ..
                    } => {
                        assert_eq!(
                            super::lost_worker_run::submitted_home_prompt(&next.request)
                                .map(|(_, prompt)| prompt),
                            Some(successor_prompt_id.as_str()),
                            "after an interrupted admission home may only submit its successor"
                        );
                        if let Some(tx) = submitted_tx.take() {
                            let _ = tx.send(workflow_context.clone());
                        }
                        super::lost_worker_run::submitted(
                            &successor_prompt_id,
                            &leased_agent_id,
                            "worker-run-workflow-successor",
                        )
                    }
                    RelayPeerRequest::DrainLeasedRuntimeProjection { .. } => {
                        RelayPeerResponse::LeasedRuntimeProjectionDrained {
                            event: None,
                            projection_sequence: None,
                        }
                    }
                    RelayPeerRequest::ObserveLeasedGitAfter { .. } => {
                        RelayPeerResponse::LeasedGitObserved {
                            provider_run_id: "worker-run-workflow-successor".to_string(),
                            git_observations: Vec::new(),
                            workspace_live_sync_change: None,
                        }
                    }
                    other => panic!("unexpected worker request {other:?}"),
                };
                send_fake_worker_peer_response(
                    next,
                    &worker_id,
                    &worker_private_key,
                    &home_public_key,
                    response,
                )
                .await;
            }
        });

        assert!(fixture
            .runtime
            .recover_remote_prompt_after_kernel_restart(
                &fixture.session_id,
                &fixture.agent_id,
                Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
                None,
            )
            .await
            .expect("the interrupted admission should reconcile"));
        let workflow_context =
            tokio::time::timeout(std::time::Duration::from_secs(30), submitted_rx)
                .await
                .expect("home should submit the workflow successor")
                .expect("fake worker should report the successor's submission");
        server.abort();

        let workflow_context =
            workflow_context.expect("the workflow successor reaches the worker with its context");
        assert_eq!(workflow_context.workflow_run_id, workflow_run_id);
        assert_eq!(workflow_context.workflow_node_run_id, node_run_id);
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .expect("home session should remain available");
        let node_status = session
            .workflow_run(workflow_run_id)
            .and_then(|run| run.node_runs().iter().find(|node| node.id() == node_run_id))
            .map(|node| node.status());
        assert_eq!(
            node_status,
            Some(crate::session::WorkflowNodeRunStatus::Running),
            "the promoted workflow prompt starts its node"
        );
    }

    /// Where the home stops while it settles a leased turn its worker interrupted.
    #[derive(Clone, Copy, Debug)]
    enum SettlementStop {
        /// Right after the one write that removed the prompt and recorded its settlement.
        AfterCommit,
        /// After the turn's terminal history event, before its task and workflow node.
        AfterHistory,
        /// Before the turn's git turn and completion message, right after its terminal event.
        BeforeGitTurn,
    }

    /// What finishes the committed ending.
    #[derive(Clone, Copy, Debug)]
    enum SettlementResume {
        /// The home restarts.
        Restart,
        /// The same home retries the turn's receipt and finds the exact prompt gone.
        ReceiptRetry,
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restarted_home_finishes_the_committed_ending_cases() {
        // Review P1 (#1850 r4): the home stops after committing the turn's ending and before its
        // history. The restarted home finishes it from its record: one terminal event, its task
        // ended, and the queued successor goes to the worker once.
        {
            eprintln!("case: a_home_stopped_after_committing_a_leased_turns_ending_finishes_it_once_after_restart");
            restarted_home_finishes_the_committed_ending(
                SettlementStop::AfterCommit,
                false,
                SettlementResume::Restart,
            )
            .await;
            // The same home's receipt retry finds the exact prompt gone: it finishes the recorded ending
            // instead of stopping there.
        }
        {
            eprintln!("case: a_receipt_retry_finishes_the_committed_ending_of_its_exact_prompt");
            restarted_home_finishes_the_committed_ending(
                SettlementStop::AfterCommit,
                true,
                SettlementResume::ReceiptRetry,
            )
            .await;
            // Same stop for a workflow node's turn: its node also ends, failed with the turn.
        }
        {
            eprintln!(
            "case: a_workflow_turn_whose_home_stopped_after_its_commit_ends_its_node_after_restart"
        );
            restarted_home_finishes_the_committed_ending(
                SettlementStop::AfterCommit,
                true,
                SettlementResume::Restart,
            )
            .await;
            // The home stops after the terminal event: the restart ends the task and node without a
            // second terminal event.
        }
        {
            eprintln!(
            "case: a_home_stopped_after_a_leased_turns_history_finishes_it_without_a_second_event"
        );
            restarted_home_finishes_the_committed_ending(
                SettlementStop::AfterHistory,
                true,
                SettlementResume::Restart,
            )
            .await;
            // Review P1 (#1869 r9): the home stops right after appending the terminal history event,
            // before the turn's git turn and completion message. The restarted home still shows both,
            // and writes no second terminal event.
        }
        {
            eprintln!("case: a_home_stopped_right_after_a_leased_turns_terminal_event_shows_its_end_after_restart");
            restarted_home_finishes_the_committed_ending(
                SettlementStop::BeforeGitTurn,
                false,
                SettlementResume::Restart,
            )
            .await;
        }
    }

    // The terminal history write of a leased turn's ending fails once: the ending keeps its
    // record, and the receipt retry writes one terminal event and finishes it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_leased_turns_ending_whose_terminal_event_failed_is_finished_by_the_receipt_retry() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "terminal-event-fails").await;
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let reason = "The worker restarted while starting this turn, so it may have partly run.";
        let owned = &fixture.runtime.owned;
        let mut config = owned.config_projection.snapshot();
        config.room_agent_tools = true;
        owned.config_projection.update(config);
        let binding = owned
            .agent_store
            .get_agent(&agent_id)
            .expect("home agent should exist")
            .remote_execution()
            .cloned()
            .expect("home agent should be leased");
        let fault = rusqlite::Connection::open(owned.operational_history_store.path())
            .expect("home history should open");
        fault
            .execute_batch(&format!(
                "CREATE TRIGGER fail_terminal_event BEFORE INSERT ON history_events
                 WHEN NEW.prompt_id = '{prompt_id}'
                   AND json_extract(NEW.event_json, '$.metadata.{}') IS NOT NULL
                 BEGIN SELECT RAISE(FAIL, 'injected terminal event failure'); END;",
                crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY
            ))
            .expect("fault trigger should install");
        let mut termination = crate::provider::ProviderRunTermination::host_lost(
            reason,
            crate::session::unix_epoch_ms(),
        );
        termination.failure = Some(crate::provider::TurnOutcome::new(
            crate::provider::TurnOutcomeKind::ProviderCrashed,
            false,
            reason,
        ));
        // Whatever this run reports, its terminal event failed: the retry must finish the rest.
        let _ = fixture
            .runtime
            .settle_remote_prompt_receipt(
                &session_id,
                &agent_id,
                super::super::super::remote_prompt_lifecycle_runtime::RemotePromptReceipt {
                    prompt_id: &prompt_id,
                    binding: &binding,
                    provider_run_id: &format!("remote-dispatch:{prompt_id}"),
                    termination: Some(termination),
                    diagnostic: None,
                },
                None,
            )
            .await;
        assert!(
            owned
                .durable_state_store
                .pending_remote_prompt_settlement(&session_id, &prompt_id)
                .expect("settlement records should load")
                .is_some(),
            "the ending whose terminal event failed keeps its record"
        );
        fault
            .execute_batch("DROP TRIGGER fail_terminal_event;")
            .expect("fault trigger should drop");
        fixture
            .runtime
            .spawn_remote_prompt_receipt_reconciliation(fixture.dispatch.clone());
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        while owned
            .durable_state_store
            .pending_remote_prompt_settlement(&session_id, &prompt_id)
            .expect("settlement records should load")
            .is_some()
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the receipt retry never finished the ending"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_committed_ending_finished(
            &fixture.runtime,
            &session_id,
            &agent_id,
            &prompt_id,
            reason,
            None,
        );
    }

    /// A host-lost failure of the fixture's turn, as the worker reports it.
    fn lost_worker_termination(reason: &str) -> crate::provider::ProviderRunTermination {
        let mut termination = crate::provider::ProviderRunTermination::host_lost(
            reason,
            crate::session::unix_epoch_ms(),
        );
        termination.failure = Some(crate::provider::TurnOutcome::new(
            crate::provider::TurnOutcomeKind::ProviderCrashed,
            false,
            reason,
        ));
        termination
    }

    /// Fails every write that clears `agent_id`'s worker run, until the trigger is dropped.
    fn fail_worker_run_unbinding(
        runtime: &KernelRuntimeState,
        agent_id: &str,
    ) -> rusqlite::Connection {
        let fault = rusqlite::Connection::open(runtime.owned.durable_state_store.path())
            .expect("durable store should open");
        fault
            .execute_batch(&format!(
                "CREATE TRIGGER fail_worker_run_unbinding BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'agent.updated' AND NEW.subject_id = '{agent_id}'
                   AND json_extract(NEW.payload_json, '$.source') = 'remote_worker_run_changed'
                   AND json_extract(NEW.payload_json,
                       '$.agent.remote_execution.active_worker_provider_run_id') IS NULL
                 BEGIN SELECT RAISE(FAIL, 'injected worker run unbinding failure'); END;"
            ))
            .expect("fault trigger should install");
        fault
    }

    /// Fails `prompt_id`'s terminal history event, until the trigger is dropped.
    fn fail_terminal_event(runtime: &KernelRuntimeState, prompt_id: &str) -> rusqlite::Connection {
        let fault = rusqlite::Connection::open(runtime.owned.operational_history_store.path())
            .expect("home history should open");
        fault
            .execute_batch(&format!(
                "CREATE TRIGGER fail_terminal_event BEFORE INSERT ON history_events
                 WHEN NEW.prompt_id = '{prompt_id}'
                   AND json_extract(NEW.event_json, '$.metadata.{}') IS NOT NULL
                 BEGIN SELECT RAISE(FAIL, 'injected terminal event failure'); END;",
                crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY
            ))
            .expect("fault trigger should install");
        fault
    }

    fn bound_worker_run(runtime: &KernelRuntimeState, agent_id: &str) -> Option<String> {
        runtime
            .owned
            .agent_store
            .get_agent(agent_id)
            .expect("home agent should exist")
            .remote_execution()
            .and_then(|binding| binding.active_worker_provider_run_id.clone())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_ended_turns_successor_on_the_same_run_stays_bound_cases() {
        // Review P1 (#1850 r9): turn A ends while bound to its worker run and its ending cannot
        // finish yet (its terminal event and any separate unbinding write fail); its successor B
        // starts and the worker acknowledges B on the SAME provider run. Finishing A afterwards
        // leaves B bound: B's forwarded tools are admitted and its cancellation finds its run.
        {
            eprintln!("case: finishing_an_ended_turn_keeps_its_successor_on_the_same_run_bound");
            an_ended_turns_successor_on_the_same_run_stays_bound(false).await;
            // The same, then the home restarts: replaying A's ending before B's acknowledgement keeps
            // B bound.
        }
        {
            eprintln!(
                "case: a_restarted_home_keeps_an_ended_turns_successor_on_the_same_run_bound"
            );
            an_ended_turns_successor_on_the_same_run_stays_bound(true).await;
        }
    }

    async fn an_ended_turns_successor_on_the_same_run_stays_bound(restart: bool) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        // B stays open and nobody answers for its worker, so the home asks until its program ends.
        let home = crate::test_support::HomeProgram::start();
        let fixture = home
            .run(make_receipt_reconciliation_fixture(
                &relay_url,
                &format!("same-run-{restart}"),
            ))
            .await;
        let config = fixture.app.lock().await.config().clone();
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let successor_prompt_id = fixture.successor_prompt_id.clone();
        let reason = "The worker restarted while starting this turn, so it may have partly run.";
        let worker_run = "worker-run-reused";
        let owned = &fixture.runtime.owned;
        let mut room_config = owned.config_projection.snapshot();
        room_config.room_agent_tools = true;
        owned.config_projection.update(room_config);
        owned
            .agent_store
            .set_remote_execution_active_worker_provider_run_id(
                &agent_id,
                Some(worker_run.to_string()),
            )
            .expect("the worker run should bind");
        let binding = owned
            .agent_store
            .get_agent(&agent_id)
            .expect("home agent should exist")
            .remote_execution()
            .cloned()
            .expect("home agent should be leased");
        let unbinding = fail_worker_run_unbinding(&fixture.runtime, &agent_id);
        let terminal_event = fail_terminal_event(&fixture.runtime, &prompt_id);
        let _ = home
            .run(fixture.runtime.settle_remote_prompt_receipt(
                &session_id,
                &agent_id,
                super::super::super::remote_prompt_lifecycle_runtime::RemotePromptReceipt {
                    prompt_id: &prompt_id,
                    binding: &binding,
                    provider_run_id: worker_run,
                    termination: Some(lost_worker_termination(reason)),
                    diagnostic: None,
                },
                None,
            ))
            .await;
        assert!(
            owned
                .durable_state_store
                .pending_remote_prompt_settlement(&session_id, &prompt_id)
                .expect("settlement records should load")
                .is_some(),
            "A's ending is committed and not finished yet"
        );
        let successor = owned
            .advance_next_queued_remote_prompt_dispatch(&session_id, &agent_id)
            .expect("the successor should advance")
            .and_then(|submission| submission.remote_dispatch)
            .expect("the queued successor starts behind the ended turn");
        assert_eq!(successor.prompt_id, successor_prompt_id);
        owned
            .mark_active_prompt_delivery(
                &session_id,
                &agent_id,
                &successor_prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                None,
                None,
            )
            .expect("the successor is dispatching");
        home.run(
            fixture
                .runtime
                .finish_remote_prompt_dispatch(successor, Ok(worker_run.to_string())),
        )
        .await
        .expect("the worker's acknowledgement of B on A's run should settle");
        unbinding
            .execute_batch("DROP TRIGGER fail_worker_run_unbinding;")
            .expect("fault trigger should drop");
        terminal_event
            .execute_batch("DROP TRIGGER fail_terminal_event;")
            .expect("fault trigger should drop");
        // Nothing else starts a retry here: the home finishes A's recorded ending itself.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        while owned
            .durable_state_store
            .pending_remote_prompt_settlement(&session_id, &prompt_id)
            .expect("settlement records should load")
            .is_some()
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the home never finished A's ending"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        if restart {
            drop((home, fixture));
            let restarted = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                loop {
                    match crate::test_support::bootstrap_authenticated_app(config.clone()) {
                        Ok(app) => return app,
                        Err(DaemonError::LocalTransport {
                            operation: "durable_state.acquire_owner",
                            ..
                        }) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                        Err(error) => panic!("the home should restart: {error}"),
                    }
                }
            })
            .await
            .expect("the stopped home's owners should exit");
            assert_eq!(
                restarted
                    .agents()
                    .get_agent(&agent_id)
                    .expect("the home agent is restored")
                    .remote_execution()
                    .and_then(|binding| binding.active_worker_provider_run_id.clone())
                    .as_deref(),
                Some(worker_run),
                "the restarted home keeps B bound to its run"
            );
            // A failed and B was acknowledged after it: the replayed acknowledgement shows B,
            // not A's Error.
            assert_ne!(
                restarted
                    .agents()
                    .get_agent(&agent_id)
                    .expect("the home agent is restored")
                    .state(),
                crate::agent::AgentState::Error,
                "the restarted home does not put A's Error over the acknowledged B"
            );
            return;
        }
        assert_eq!(
            bound_worker_run(&fixture.runtime, &agent_id).as_deref(),
            Some(worker_run),
            "finishing A leaves B bound to its run"
        );
        // B's cancellation checks that B is delivered on the run its agent holds.
        let session = owned
            .session_store
            .get_session(&session_id)
            .expect("home session should remain");
        let active = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .expect("B is the agent's turn");
        assert_eq!(active.id(), successor_prompt_id);
        assert_eq!(
            active.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        );
        assert_eq!(active.durable_delivery_provider_run_id(), Some(worker_run));
        // B's ordinary forwarded tools need its run bound.
        let admitted = fixture.runtime.with_relay_peer_authority(
            crate::runtime::relay_peer_authority::test_peer_authority(&binding.worker_kernel_id),
        );
        admitted
            .authorize_forwarded_workspace_context(
                &crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext {
                    home_kernel_id: owned.config_projection.snapshot().daemon_id,
                    home_session_id: session_id.clone(),
                    home_agent_id: agent_id.clone(),
                    home_prompt_id: Some(successor_prompt_id.clone()),
                    leased_agent_id: binding.leased_agent_id.clone(),
                    worker_kernel_id: binding.worker_kernel_id.clone(),
                    worker_machine_id: binding.worker_machine_id.clone(),
                    worker_provider_run_id: worker_run.into(),
                    worker_worktree_path: "fixture".into(),
                    worker_workspace_identity: crate::io::WorkspaceIdentity::local("fixture"),
                },
            )
            .expect("B's forwarded tool is admitted on its run");
    }

    // Review P2 (#1869 r9): the failed ending's Error lives in memory and in its own durable
    // event. A home that stops right after the failed ending committed, before any successor,
    // replays that event and shows the agent in Error again.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_home_restarted_right_after_a_failed_ending_shows_its_agent_in_error() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture =
            make_receipt_reconciliation_fixture(&relay_url, "failed-ending-restart").await;
        let config = fixture.app.lock().await.config().clone();
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let worker_run = "worker-run-failed";
        let owned = &fixture.runtime.owned;
        owned
            .agent_store
            .set_remote_execution_active_worker_provider_run_id(
                &agent_id,
                Some(worker_run.to_string()),
            )
            .expect("the worker run should bind");
        let binding = owned
            .agent_store
            .get_agent(&agent_id)
            .expect("home agent should exist")
            .remote_execution()
            .cloned()
            .expect("home agent should be leased");
        let _ = fixture
            .runtime
            .settle_remote_prompt_receipt(
                &session_id,
                &agent_id,
                super::super::super::remote_prompt_lifecycle_runtime::RemotePromptReceipt {
                    prompt_id: &prompt_id,
                    binding: &binding,
                    provider_run_id: worker_run,
                    termination: Some(lost_worker_termination(
                        "The worker restarted while starting this turn, so it may have partly run.",
                    )),
                    diagnostic: None,
                },
                None,
            )
            .await;
        assert_eq!(
            owned
                .agent_store
                .get_agent(&agent_id)
                .expect("home agent should exist")
                .state(),
            crate::agent::AgentState::Error,
            "the failed ending puts its agent in Error"
        );
        drop(fixture);
        let restarted = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match crate::test_support::bootstrap_authenticated_app(config.clone()) {
                    Ok(app) => return app,
                    Err(DaemonError::LocalTransport {
                        operation: "durable_state.acquire_owner",
                        ..
                    }) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                    Err(error) => panic!("the home should restart: {error}"),
                }
            }
        })
        .await
        .expect("the stopped home's owners should exit");
        assert_eq!(
            restarted
                .agents()
                .get_agent(&agent_id)
                .expect("the home agent is restored")
                .state(),
            crate::agent::AgentState::Error,
            "the restarted home shows the failed turn's agent in Error"
        );
    }

    // Review P2 (#1869 r9): A fails, then the worker defers its successor B for memory: home
    // requeues B and the agent waits Idle. A home restarted before B is acknowledged keeps B
    // queued and does not show A's Error.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_restarted_home_keeps_a_memory_deferred_successor_out_of_a_failed_turns_error() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "failed-then-memory").await;
        let config = fixture.app.lock().await.config().clone();
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let successor_prompt_id = fixture.successor_prompt_id.clone();
        let worker_run = "worker-run-failed";
        let owned = &fixture.runtime.owned;
        owned
            .agent_store
            .set_remote_execution_active_worker_provider_run_id(
                &agent_id,
                Some(worker_run.to_string()),
            )
            .expect("the worker run should bind");
        let binding = owned
            .agent_store
            .get_agent(&agent_id)
            .expect("home agent should exist")
            .remote_execution()
            .cloned()
            .expect("home agent should be leased");
        let _ = fixture
            .runtime
            .settle_remote_prompt_receipt(
                &session_id,
                &agent_id,
                super::super::super::remote_prompt_lifecycle_runtime::RemotePromptReceipt {
                    prompt_id: &prompt_id,
                    binding: &binding,
                    provider_run_id: worker_run,
                    termination: Some(lost_worker_termination(
                        "The worker restarted while starting this turn, so it may have partly run.",
                    )),
                    diagnostic: None,
                },
                None,
            )
            .await;
        assert_eq!(
            owned
                .agent_store
                .get_agent(&agent_id)
                .expect("home agent should exist")
                .state(),
            crate::agent::AgentState::Error,
            "the failed ending puts its agent in Error"
        );
        let successor = owned
            .advance_next_queued_remote_prompt_dispatch(&session_id, &agent_id)
            .expect("B should start")
            .expect("B is next")
            .remote_dispatch
            .expect("B goes to the worker");
        assert_eq!(successor.prompt_id, successor_prompt_id);
        assert!(matches!(
            owned
                .defer_remote_dispatch_for_memory(&successor, "Waiting for memory on the worker")
                .expect("the deferral commits"),
            super::super::super::remote_prompt_owned_state::RemotePromptDispatchSettlement::Settled(
                _
            )
        ));
        assert_eq!(
            owned
                .agent_store
                .get_agent(&agent_id)
                .expect("home agent should exist")
                .state(),
            crate::agent::AgentState::Idle,
            "the deferral leaves the agent waiting, not in Error"
        );
        drop(fixture);
        let restarted = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match crate::test_support::bootstrap_authenticated_app(config.clone()) {
                    Ok(app) => return app,
                    Err(DaemonError::LocalTransport {
                        operation: "durable_state.acquire_owner",
                        ..
                    }) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                    Err(error) => panic!("the home should restart: {error}"),
                }
            }
        })
        .await
        .expect("the stopped home's owners should exit");
        assert_ne!(
            restarted
                .agents()
                .get_agent(&agent_id)
                .expect("the home agent is restored")
                .state(),
            crate::agent::AgentState::Error,
            "the restarted home does not put A's Error over B waiting for memory"
        );
        let session = restarted
            .sessions()
            .get_session(&session_id)
            .expect("home session is restored");
        assert!(session.active_prompt_for_agent(&agent_id).is_none());
        assert_eq!(
            session
                .queued_prompts_for_agent(&agent_id)
                .and_then(|queued| queued.front())
                .map(|prompt| prompt.id()),
            Some(successor_prompt_id.as_str()),
            "the restarted home keeps B queued"
        );
    }

    // Row 1894: a message the worker puts back starts again later. The conversation shows it once,
    // where it started last; one behind it that has not started is not shown.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_message_the_worker_put_back_is_in_the_conversation_once() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "put-back-once").await;
        let (session_id, agent_id) = (&fixture.session_id, &fixture.agent_id);
        let owned = &fixture.runtime.owned;
        let shown = |prompt_id: &str| {
            owned
                .operational_history_store
                .load_latest_user_prompt_events(session_id, agent_id, None, 50)
                .expect("the conversation should load")
                .iter()
                .filter(|event| event.prompt_id.as_deref() == Some(prompt_id))
                .map(|event| event.sequence)
                .collect::<Vec<_>>()
        };
        let put_back = |dispatch: &crate::app::KernelRemotePromptDispatch| {
            assert!(matches!(
                owned
                    .defer_remote_dispatch_for_memory(dispatch, "Waiting for the other machine")
                    .expect("the message goes back into the queue"),
                super::super::super::remote_prompt_owned_state::RemotePromptDispatchSettlement::Settled(_)
            ));
        };
        let start_next = || {
            owned
                .advance_next_queued_remote_prompt_dispatch(session_id, agent_id)
                .expect("the next message should start")
                .expect("a message waits")
                .remote_dispatch
                .expect("it goes to the worker")
        };
        let first = fixture.dispatch.prompt_id.clone();
        put_back(&fixture.dispatch);
        let again = start_next();
        assert_eq!(again.prompt_id, first, "it keeps its place");
        let second_start = shown(&first);
        assert_eq!(second_start.len(), 1);
        put_back(&again);
        assert_eq!(start_next().prompt_id, first);
        let third_start = shown(&first);
        assert_eq!(third_start.len(), 1);
        assert!(
            third_start > second_start,
            "it stands where it started last"
        );
        assert_eq!(
            shown(&fixture.successor_prompt_id),
            Vec::<u64>::new(),
            "the message behind it has not started"
        );
    }

    // Review P2 (#1850 r9): a failed turn puts its agent in Error in the commit that ends it,
    // under the lock its successor's acknowledgement takes; no finisher sets Error later. So
    // the successor acknowledged right after the commit, before any finisher of the old ending
    // ran, is never put back in Error.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failed_turns_error_is_set_by_its_commit_and_never_over_its_successor() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "error-in-commit").await;
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let successor_prompt_id = fixture.successor_prompt_id.clone();
        let reason = "The worker restarted while starting this turn, so it may have partly run.";
        let owned = &fixture.runtime.owned;
        let binding = owned
            .agent_store
            .get_agent(&agent_id)
            .expect("home agent should exist")
            .remote_execution()
            .cloned()
            .expect("home agent should be leased");
        let agent_state = || {
            owned
                .agent_store
                .get_agent(&agent_id)
                .expect("home agent should exist")
                .state()
        };
        let termination = lost_worker_termination(reason);
        let outcome = termination.failure.clone();
        owned
            .commit_remote_prompt_ending(
                &session_id,
                &agent_id,
                &format!("remote-dispatch:{prompt_id}"),
                Some(termination),
                outcome,
                None,
                Some((&prompt_id, &binding)),
            )
            .expect("the ending should commit");
        assert_eq!(
            agent_state(),
            crate::agent::AgentState::Error,
            "the failed turn's commit puts its agent in Error"
        );
        let successor = owned
            .advance_next_queued_remote_prompt_dispatch(&session_id, &agent_id)
            .expect("the successor should advance")
            .and_then(|submission| submission.remote_dispatch)
            .expect("the successor should start on the worker");
        assert_eq!(successor.prompt_id, successor_prompt_id);
        owned
            .mark_active_prompt_delivery(
                &session_id,
                &agent_id,
                &successor_prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                None,
                None,
            )
            .expect("the successor is dispatching");
        fixture
            .runtime
            .finish_remote_prompt_dispatch(successor, Ok("worker-run-successor".to_string()))
            .await
            .expect("the worker's acknowledgement should settle");
        assert_ne!(agent_state(), crate::agent::AgentState::Error);
        fixture
            .runtime
            .resume_remote_prompt_settlement(&session_id, &prompt_id)
            .await
            .expect("the old ending finishes");
        assert!(owned
            .durable_state_store
            .pending_remote_prompt_settlement(&session_id, &prompt_id)
            .expect("settlement records should load")
            .is_none());
        assert_ne!(
            agent_state(),
            crate::agent::AgentState::Error,
            "finishing the old ending never puts Error over its running successor"
        );
    }

    // Review P2 (#1850 r9): the restart resume reads the pending ending and pauses before it
    // claims it; the receipt retry finishes the ending meanwhile. The resume then finds nothing
    // left to finish: one finished event.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_overlapping_finishers_of_one_ending_write_one_finished_event() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture =
            make_receipt_reconciliation_fixture(&relay_url, "overlapping-finishers").await;
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let reason = "The worker restarted while starting this turn, so it may have partly run.";
        let owned = &fixture.runtime.owned;
        let mut config = owned.config_projection.snapshot();
        config.room_agent_tools = true;
        owned.config_projection.update(config);
        let binding = owned
            .agent_store
            .get_agent(&agent_id)
            .expect("home agent should exist")
            .remote_execution()
            .cloned()
            .expect("home agent should be leased");
        let termination = lost_worker_termination(reason);
        let outcome = termination.failure.clone();
        owned
            .commit_remote_prompt_ending(
                &session_id,
                &agent_id,
                &format!("remote-dispatch:{prompt_id}"),
                Some(termination),
                outcome,
                None,
                Some((&prompt_id, &binding)),
            )
            .expect("the ending should commit");
        let (reached, release) =
            super::super::super::remote_prompt_ending_runtime::finisher_pause::pause_next(
                &prompt_id,
            );
        let resuming = fixture.runtime.clone();
        let resume = tokio::spawn(async move {
            resuming
                .resume_remote_prompt_settlements_after_restart(&BTreeSet::new())
                .await;
        });
        tokio::time::timeout(std::time::Duration::from_secs(30), reached.notified())
            .await
            .expect("the restart resume reaches the ending's claim");
        fixture
            .runtime
            .resume_remote_prompt_settlement(&session_id, &prompt_id)
            .await
            .expect("the receipt retry finishes the ending");
        release.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(30), resume)
            .await
            .expect("the restart resume ends")
            .expect("the restart resume does not panic");
        let finished = owned
            .durable_state_store
            .load_events_by_kind("session.remote_prompt_settlement.finished")
            .expect("durable events should load")
            .into_iter()
            .filter(|event| {
                event
                    .payload
                    .get("prompt_id")
                    .and_then(serde_json::Value::as_str)
                    == Some(prompt_id.as_str())
            })
            .count();
        assert_eq!(finished, 1, "one finished event for the ending");
        assert_committed_ending_finished(
            &fixture.runtime,
            &session_id,
            &agent_id,
            &prompt_id,
            reason,
            None,
        );
    }

    // A leased turn fails and its terminal event cannot be written, so its ending stays
    // recorded; its successor then starts and the worker acknowledges it. Finishing the old
    // ending does not put the agent back in Error over that successor.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn finishing_an_old_failed_ending_does_not_error_its_acknowledged_successor() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "error-scope").await;
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let successor_prompt_id = fixture.successor_prompt_id.clone();
        let reason = "The worker restarted while starting this turn, so it may have partly run.";
        let owned = &fixture.runtime.owned;
        let binding = owned
            .agent_store
            .get_agent(&agent_id)
            .expect("home agent should exist")
            .remote_execution()
            .cloned()
            .expect("home agent should be leased");
        let fault = rusqlite::Connection::open(owned.operational_history_store.path())
            .expect("home history should open");
        fault
            .execute_batch(&format!(
                "CREATE TRIGGER fail_terminal_event BEFORE INSERT ON history_events
                 WHEN NEW.prompt_id = '{prompt_id}'
                   AND json_extract(NEW.event_json, '$.metadata.{}') IS NOT NULL
                 BEGIN SELECT RAISE(FAIL, 'injected terminal event failure'); END;",
                crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY
            ))
            .expect("fault trigger should install");
        let mut termination = crate::provider::ProviderRunTermination::host_lost(
            reason,
            crate::session::unix_epoch_ms(),
        );
        termination.failure = Some(crate::provider::TurnOutcome::new(
            crate::provider::TurnOutcomeKind::ProviderCrashed,
            false,
            reason,
        ));
        let _ = fixture
            .runtime
            .settle_remote_prompt_receipt(
                &session_id,
                &agent_id,
                super::super::super::remote_prompt_lifecycle_runtime::RemotePromptReceipt {
                    prompt_id: &prompt_id,
                    binding: &binding,
                    provider_run_id: &format!("remote-dispatch:{prompt_id}"),
                    termination: Some(termination),
                    diagnostic: None,
                },
                None,
            )
            .await;
        assert!(
            owned
                .durable_state_store
                .pending_remote_prompt_settlement(&session_id, &prompt_id)
                .expect("settlement records should load")
                .is_some(),
            "the ending whose terminal event failed keeps its record"
        );
        // The successor starts and its worker acknowledges it.
        let successor = owned
            .advance_next_queued_remote_prompt_dispatch(&session_id, &agent_id)
            .expect("the successor should advance")
            .and_then(|submission| submission.remote_dispatch)
            .expect("the successor should start on the worker");
        assert_eq!(successor.prompt_id, successor_prompt_id);
        owned
            .mark_active_prompt_delivery(
                &session_id,
                &agent_id,
                &successor_prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                None,
                None,
            )
            .expect("the successor is dispatching");
        fixture
            .runtime
            .finish_remote_prompt_dispatch(successor, Ok("worker-run-successor".to_string()))
            .await
            .expect("the worker's acknowledgement should settle");
        assert_ne!(
            owned
                .agent_store
                .get_agent(&agent_id)
                .expect("home agent should exist")
                .state(),
            crate::agent::AgentState::Error,
            "the acknowledged successor no longer holds the agent in Error"
        );
        fault
            .execute_batch("DROP TRIGGER fail_terminal_event;")
            .expect("fault trigger should drop");
        // Nothing else starts a retry here: the home retries the recorded ending itself.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        while owned
            .durable_state_store
            .pending_remote_prompt_settlement(&session_id, &prompt_id)
            .expect("settlement records should load")
            .is_some()
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "the home never finished the old ending"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(
            owned
                .operational_history_store
                .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
                .expect("history should load")
                .is_some(),
            "the old ending's terminal event is written"
        );
        let session = owned
            .session_store
            .get_session(&session_id)
            .expect("home session should remain");
        assert_eq!(
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
                .map(|prompt| prompt.id().to_string()),
            Some(successor_prompt_id),
            "the acknowledged successor is still the agent's turn"
        );
        assert_ne!(
            owned
                .agent_store
                .get_agent(&agent_id)
                .expect("home agent should exist")
                .state(),
            crate::agent::AgentState::Error,
            "finishing the old ending does not put Error over the running successor"
        );
    }

    async fn restarted_home_finishes_the_committed_ending(
        stop: SettlementStop,
        workflow_original: bool,
        resume: SettlementResume,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let suffix = format!("stop-{stop:?}-{workflow_original}-{resume:?}").to_lowercase();
        let (workflow_run_id, node_run_id) = ("workflow-run-stopped", "node-run-stopped");
        let fixture = if workflow_original {
            make_receipt_reconciliation_fixture_with_workflow_original(
                &relay_url,
                &suffix,
                workflow_run_id,
                node_run_id,
            )
            .await
        } else {
            make_receipt_reconciliation_fixture(&relay_url, &suffix).await
        };
        let config = fixture.app.lock().await.config().clone();
        let session_id = fixture.session_id.clone();
        let agent_id = fixture.agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let successor_prompt_id = fixture.successor_prompt_id.clone();
        let reason = "The worker restarted while starting this turn, so it may have partly run.";

        // What the home writes for the interrupted admission, up to where it stops.
        {
            let owned = &fixture.runtime.owned;
            let mut config = owned.config_projection.snapshot();
            config.room_agent_tools = true;
            owned.config_projection.update(config);
            let agent = owned
                .agent_store
                .get_agent(&agent_id)
                .expect("home agent should exist");
            // The lease's binding and the workflow run are durable, as when they were made.
            owned
                .durable_state_store
                .append_event(
                    "agent.updated",
                    Some(agent_id.clone()),
                    serde_json::json!({ "agent": &agent, "source": "remote_agent_bound" }),
                )
                .expect("the leased binding should persist");
            let session = owned
                .session_store
                .get_session(&session_id)
                .expect("home session should exist");
            owned
                .durable_state_store
                .append_event(
                    "session.updated",
                    Some(session_id.clone()),
                    serde_json::json!({ "session": &session }),
                )
                .expect("the session should persist");
            let binding = agent
                .remote_execution()
                .cloned()
                .expect("home agent should be leased");
            let outcome = crate::provider::TurnOutcome::new(
                crate::provider::TurnOutcomeKind::ProviderCrashed,
                false,
                reason,
            );
            let mut termination = crate::provider::ProviderRunTermination::host_lost(
                reason,
                crate::session::unix_epoch_ms(),
            );
            termination.failure = Some(outcome.clone());
            let run = format!("remote-dispatch:{prompt_id}");
            match stop {
                SettlementStop::AfterCommit => {
                    owned
                        .commit_remote_prompt_ending(
                            &session_id,
                            &agent_id,
                            &run,
                            Some(termination),
                            Some(outcome),
                            None,
                            Some((&prompt_id, &binding)),
                        )
                        .expect("the ending should commit");
                }
                SettlementStop::AfterHistory => {
                    owned
                        .complete_remote_prompt_owner_for_receipt(
                            &session_id,
                            &agent_id,
                            &run,
                            None,
                            Some(termination),
                            Some(outcome),
                            None,
                            Some((&prompt_id, &binding)),
                        )
                        .expect("the ending should commit and write its history");
                }
                SettlementStop::BeforeGitTurn => {
                    let settlement = owned
                        .commit_remote_prompt_ending(
                            &session_id,
                            &agent_id,
                            &run,
                            Some(termination),
                            Some(outcome),
                            None,
                            Some((&prompt_id, &binding)),
                        )
                        .expect("the ending should commit");
                    owned
                        .operational_history_store
                        .append_prompt_settlement(
                            false,
                            &session_id,
                            &agent_id,
                            &prompt_id,
                            Some(&run),
                            settlement.settled_at_ms,
                            crate::git_observer::CompletedTurnSettlementStatus::Failed.as_str(),
                            settlement.failure.as_ref(),
                        )
                        .expect("the terminal event should append");
                }
            }
        }
        if let SettlementResume::ReceiptRetry = resume {
            fixture
                .runtime
                .spawn_remote_prompt_receipt_reconciliation(fixture.dispatch.clone());
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
            while fixture
                .runtime
                .owned
                .durable_state_store
                .pending_remote_prompt_settlement(&session_id, &prompt_id)
                .expect("settlement records should load")
                .is_some()
            {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the receipt retry never finished the committed ending"
                );
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            assert_committed_ending_finished(
                &fixture.runtime,
                &session_id,
                &agent_id,
                &prompt_id,
                reason,
                workflow_original.then_some((workflow_run_id, node_run_id)),
            );
            return;
        }
        drop(fixture);

        let restarted = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match crate::test_support::bootstrap_authenticated_app(config.clone()) {
                    Ok(app) => return app,
                    Err(DaemonError::LocalTransport {
                        operation: "durable_state.acquire_owner",
                        ..
                    }) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                    Err(error) => panic!("the home should restart: {error}"),
                }
            }
        })
        .await
        .expect("the stopped home's owners should exit");
        let mut restarted = restarted;
        // A client attached to the restarted home hears the turn's completion.
        let observer_id = crate::app::KernelSessionService::new(&mut restarted)
            .attach(crate::attachment::AttachRequest::new(
                &session_id,
                format!("restarted-client-{suffix}"),
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("a client should attach to the restarted home")
            .id()
            .to_string();
        let restarted = Arc::new(Mutex::new(restarted));
        let runtime = owned_runtime_state(&restarted).await;
        {
            let mut config = runtime.owned.config_projection.snapshot();
            config.room_agent_tools = true;
            runtime.owned.config_projection.update(config);
        }
        let _recovery = runtime.spawn_durable_restart_recovery();
        // The relay listener stays open and silent: the successor's own dispatch is not this
        // test's subject, only that the restarted home starts the exact successor.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .expect("home session should restore");
            let (active, queued) = runtime
                .owned
                .prompt_state_owner
                .state_parts(&session, &agent_id);
            if let Some(active) = active {
                assert_eq!(
                    active.id(),
                    successor_prompt_id,
                    "the restarted home starts only the queued successor"
                );
                assert!(queued.is_empty(), "nothing else was queued: {queued:?}");
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                let agent = runtime.owned.agent_store.get_agent(&agent_id);
                panic!(
                    "the restarted home never started the queued successor {queued:?}; agent {:?}; a direct advance gives {:?}",
                    agent.map(|agent| (agent.state(), agent.remote_execution().cloned())),
                    runtime
                        .owned
                        .advance_next_queued_remote_prompt_dispatch(&session_id, &agent_id)
                        .map(|submission| submission.map(|submission| submission.outcome)),
                );
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert_committed_ending_finished(
            &runtime,
            &session_id,
            &agent_id,
            &prompt_id,
            reason,
            workflow_original.then_some((workflow_run_id, node_run_id)),
        );
        // The turn's end shows in the restarted home: its git turn and its completion message.
        let projection = runtime
            .owned
            .completed_git_turn_snapshots
            .latest_projection_for_agent(&session_id, &agent_id)
            .expect("the restarted home shows the ended turn's git turn");
        assert_eq!(projection.prompt_id, prompt_id);
        assert_eq!(
            projection.settlement_status,
            crate::git_observer::CompletedTurnSettlementStatus::Failed
        );
        let completion_id = format!("prompt-complete:{prompt_id}");
        assert!(
            runtime
                .owned
                .terminal_stream
                .drain_completion_records(&session_id, &observer_id)
                .iter()
                .any(|record| record.message_id == completion_id),
            "the restarted home sends the ended turn's completion"
        );
    }

    /// One terminal event with `reason`, the turn's task ended, its workflow node failed, and no
    /// settlement record left.
    fn assert_committed_ending_finished(
        runtime: &KernelRuntimeState,
        session_id: &str,
        agent_id: &str,
        prompt_id: &str,
        reason: &str,
        workflow: Option<(&str, &str)>,
    ) {
        let owned = &runtime.owned;
        let events = owned
            .operational_history_store
            .load_session_events_for_agent_sequence_range(session_id, agent_id, 0, i64::MAX as u64)
            .expect("home history should load");
        let settlements = events
            .iter()
            .filter(|event| {
                event.prompt_id.as_deref() == Some(prompt_id)
                    && event
                        .metadata
                        .contains_key(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)
            })
            .collect::<Vec<_>>();
        assert_eq!(settlements.len(), 1, "one terminal event: {settlements:?}");
        let recorded_reason = settlements[0].metadata[crate::history::TURN_OUTCOME_METADATA_KEY]
            ["reason"]
            .as_str()
            .expect("the terminal event carries the turn's reason");
        assert!(recorded_reason.contains(reason), "{recorded_reason}");
        let tasks = owned
            .durable_state_store
            .agent_tasks(Some(session_id), Some(agent_id))
            .expect("agent tasks should load")
            .into_iter()
            .filter(|task| task.prompt_id == prompt_id)
            .collect::<Vec<_>>();
        assert_eq!(tasks.len(), 1, "one task for the turn: {tasks:?}");
        assert_eq!(
            tasks[0].state,
            crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
            "the turn's task ends with it: {:?}",
            tasks[0]
        );
        if let Some((workflow_run_id, node_run_id)) = workflow {
            let node_status = owned
                .session_store
                .get_session(session_id)
                .expect("home session should restore")
                .workflow_run(workflow_run_id)
                .and_then(|run| run.node_runs().iter().find(|node| node.id() == node_run_id))
                .map(|node| node.status());
            assert_eq!(
                node_status,
                Some(crate::session::WorkflowNodeRunStatus::Failed),
                "the turn's workflow node ends with it"
            );
        }
        assert_eq!(
            owned
                .durable_state_store
                .pending_remote_prompt_settlement(session_id, prompt_id)
                .expect("settlement records should load"),
            None,
            "the finished ending leaves no record"
        );
    }

    /// `relay_error_first` is a relay error code the first query receives instead of the worker's
    /// answer; reconciliation retries it and settles on the worker's encrypted rejection.
    /// `successor_runs` says the turn ends like a lost accepted one, so home submits the queued
    /// successor next; otherwise the failed admission holds the queue for the owner.
    /// `fail_settlement_once` fails home's durable commit of that ending once; the kernel's own
    /// reconciliation retry (no claim held by the test) must then end it.
    async fn rejected_original_worker_receipt_settles_once(
        relay_error_first: Option<&'static str>,
        rejection: crate::transport::relay_peer::LeasedPromptRejection,
        expected_reason: &str,
        successor_runs: bool,
        fail_settlement_once: bool,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "rejected").await;
        if successor_runs {
            let owned = &fixture.runtime.owned;
            let mut config = owned.config_projection.snapshot();
            config.room_agent_tools = true;
            owned.config_projection.update(config);
        }
        let dispatch_claim = (!fail_settlement_once).then(|| {
            RemotePromptAgentClaim::try_acquire(
                Arc::clone(&fixture.runtime.owned.remote_prompt_recoveries),
                &fixture.session_id,
                &fixture.agent_id,
            )
            .expect("test should hold the agent's dispatch claim")
        });

        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_public_key = fixture.home_public_key.clone();
        let leased_agent_id = fixture.leased_agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let successor_prompt_id = fixture.successor_prompt_id.clone();
        let successor_session_id = fixture.session_id.clone();
        let successor_agent_id = fixture.agent_id.clone();
        let original_receipt = RelayPeerResponse::LeasedPromptReceiptQueried {
            receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                home_prompt_id: prompt_id.clone(),
                worker_provider_run_id: String::new(),
                phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::AdmissionRejected(
                    rejection,
                ),
                target_home_prompt_id: None,
                execution_lease_id: Some("lease-receipt-rejected".to_string()),
            }),
        };
        let original_retried = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let original_retried_seen = Arc::clone(&original_retried);
        // The worker answers the retry only once the test removed the fault and saw the prompt
        // held, so the retry cannot settle it before that assertion.
        let (fault_removed_tx, fault_removed_rx) = tokio::sync::oneshot::channel::<()>();
        let mut fault_removed = Some(fault_removed_rx);
        let server = tokio::spawn(async move {
            if let Some(code) = relay_error_first {
                let request = receive_fake_worker_peer_request(
                    &listener,
                    &worker_id,
                    &worker_machine_id,
                    &worker_public_key,
                    &worker_private_key,
                    None,
                )
                .await;
                send_fake_worker_peer_error(
                    request,
                    &worker_id,
                    code,
                    "leased agent was not found",
                )
                .await;
            }
            let request = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                None,
            )
            .await;
            assert!(matches!(
                &request.request,
                RelayPeerRequest::ReconcileLeasedPromptReceipt {
                    leased_agent_id: queried_agent_id,
                    home_prompt_id,
                    execution_lease_id,
                } if queried_agent_id == &leased_agent_id
                    && home_prompt_id == &prompt_id
                    && execution_lease_id == "lease-receipt-rejected"
            ));
            send_fake_worker_peer_response(
                request,
                &worker_id,
                &worker_private_key,
                &home_public_key,
                original_receipt.clone(),
            )
            .await;
            if !successor_runs {
                return;
            }
            // The successor's own dispatch: its acknowledgement is lost, its exact receipt says
            // the worker runs it, and its drain brings its end home (no worker push).
            let completion = RelayPeerResponse::LeasedRuntimeProjectionDrained {
                event: Some(RelayPeerEvent::LeasedRuntimeProjection {
                    home_session_id: successor_session_id.clone(),
                    home_agent_id: successor_agent_id.clone(),
                    provider_run_id: "worker-run-successor".to_string(),
                    provider_run: None,
                    prompts: Vec::new(),
                    output_chunks: Vec::new(),
                    notices: Vec::new(),
                    completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                        model_usage: Vec::new(),
                        background_notifications: Vec::new(),
                        message_id: "successor-completion".to_string(),
                        completed_at_ms: 1,
                        home_prompt_id: Some(successor_prompt_id.clone()),
                        provider_termination: None,
                        failure: None,
                    }],
                    claimed_steer_prompt_ids: Vec::new(),
                }),
                projection_sequence: Some(1),
            };
            let mut seen = Vec::new();
            loop {
                let next = receive_fake_worker_peer_request(
                    &listener,
                    &worker_id,
                    &worker_machine_id,
                    &worker_public_key,
                    &worker_private_key,
                    None,
                )
                .await;
                let response = match &next.request {
                    request if super::lost_worker_run::submitted_home_prompt(request).is_some() => {
                        assert_eq!(
                            super::lost_worker_run::submitted_home_prompt(request),
                            Some((leased_agent_id.as_str(), successor_prompt_id.as_str())),
                            "after an interrupted admission home may only submit its queued successor"
                        );
                        assert!(
                            !seen.contains(&"submit"),
                            "the successor is never submitted twice"
                        );
                        seen.push("submit");
                        drop(next);
                        continue;
                    }
                    RelayPeerRequest::ReconcileLeasedPromptReceipt { home_prompt_id, .. }
                        if home_prompt_id == &prompt_id =>
                    {
                        assert!(
                            fail_settlement_once && !seen.contains(&"original retry"),
                            "home asks again for the original only after its commit failed once"
                        );
                        seen.push("original retry");
                        original_retried_seen.store(true, std::sync::atomic::Ordering::SeqCst);
                        if let Some(fault_removed) = fault_removed.take() {
                            let _ = fault_removed.await;
                        }
                        original_receipt.clone()
                    }
                    RelayPeerRequest::ReconcileLeasedPromptReceipt { home_prompt_id, .. } => {
                        assert_eq!(
                            home_prompt_id, &successor_prompt_id,
                            "the successor's lost acknowledgement is reconciled by its own id"
                        );
                        seen.push("receipt");
                        RelayPeerResponse::LeasedPromptReceiptQueried {
                            receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                                home_prompt_id: successor_prompt_id.clone(),
                                worker_provider_run_id: "worker-run-successor".to_string(),
                                phase:
                                    crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                                target_home_prompt_id: None,
                                execution_lease_id: Some("lease-receipt-rejected".to_string()),
                            }),
                        }
                    }
                    RelayPeerRequest::DrainLeasedRuntimeProjection { .. }
                        if !seen.contains(&"drain") =>
                    {
                        seen.push("drain");
                        completion.clone()
                    }
                    RelayPeerRequest::DrainLeasedRuntimeProjection { .. } => {
                        RelayPeerResponse::LeasedRuntimeProjectionDrained {
                            event: None,
                            projection_sequence: None,
                        }
                    }
                    RelayPeerRequest::ObserveLeasedGitAfter { .. } => {
                        RelayPeerResponse::LeasedGitObserved {
                            provider_run_id: "worker-run-successor".to_string(),
                            git_observations: Vec::new(),
                            workspace_live_sync_change: None,
                        }
                    }
                    other => panic!("unexpected worker request {other:?}"),
                };
                send_fake_worker_peer_response(
                    next,
                    &worker_id,
                    &worker_private_key,
                    &home_public_key,
                    response,
                )
                .await;
            }
        });

        if relay_error_first.is_some() {
            assert!(fixture
                .runtime
                .recover_remote_prompt_after_kernel_restart(
                    &fixture.session_id,
                    &fixture.agent_id,
                    Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
                    None,
                )
                .await
                .expect("a relay error keeps the prompt in reconciliation"));
            let session = fixture
                .runtime
                .owned
                .session_store
                .get_session(&fixture.session_id)
                .expect("home session should remain available");
            let held = fixture
                .runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &fixture.agent_id)
                .expect("a relay error must not settle the uncertain prompt");
            assert_eq!(held.id(), fixture.dispatch.prompt_id);
            assert_eq!(
                held.durable_delivery_phase(),
                Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
            );
            let history = fixture
                .runtime
                .owned
                .operational_history_store
                .load_session_history_entries(&fixture.session_id, Some(&fixture.agent_id))
                .expect("home history should load");
            let key = format!("remote-dispatch-uncertain:{}", fixture.dispatch.prompt_id);
            let notice = history
                .iter()
                .find(|entry| entry.merge_key.as_deref() == Some(key.as_str()))
                .expect("a person sees that the message is not confirmed");
            assert_eq!(
                notice.text,
                crate::runtime::state::remote_prompt_receipt_reconciliation_runtime::REMOTE_PROMPT_UNCONFIRMED
            );
            // A page folds a provider error away while the turn is open: the person reads the
            // sentence as a note in that turn, once however often the kernel asks again.
            let notes = || {
                fixture
                    .runtime
                    .owned
                    .operational_history_store
                    .load_session_history_entries(&fixture.session_id, Some(&fixture.agent_id))
                    .expect("home history should load")
                    .into_iter()
                    .filter(|entry| {
                        entry.kind == crate::history::SessionHistoryEntryKind::Notice
                            && entry.text == crate::runtime::state::remote_prompt_receipt_reconciliation_runtime::REMOTE_PROMPT_UNCONFIRMED
                    })
                    .count()
            };
            assert_eq!(notes(), 1, "the person reads what is going on");
            fixture
                .runtime
                .report_remote_prompt_reconciliation_pending(&fixture.dispatch, "still no answer");
            assert_eq!(notes(), 1, "asking again adds no second note");
        }
        // The append that would drop the original prompt from durable state fails, once.
        let fault = fail_settlement_once.then(|| {
            let connection =
                rusqlite::Connection::open(fixture.runtime.owned.durable_state_store.path())
                    .expect("durable store should open");
            connection
                .execute_batch(&format!(
                    "CREATE TRIGGER fail_interrupted_settlement BEFORE INSERT ON durable_state_events
                     WHEN NEW.kind = 'session.prompt_state.updated'
                       AND json_extract(NEW.payload_json, '$.remote_settlement.prompt.id') = '{}'
                     BEGIN SELECT RAISE(FAIL, 'injected interrupted settlement append failure'); END;",
                    fixture.dispatch.prompt_id
                ))
                .expect("fault trigger should install");
            connection
        });
        assert!(fixture
            .runtime
            .recover_remote_prompt_after_kernel_restart(
                &fixture.session_id,
                &fixture.agent_id,
                Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
                None,
            )
            .await
            .expect("definitive worker rejection should reconcile"));
        if let Some(connection) = fault {
            let session = fixture
                .runtime
                .owned
                .session_store
                .get_session(&fixture.session_id)
                .expect("home session should remain available");
            assert_eq!(
                fixture
                    .runtime
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &fixture.agent_id)
                    .map(|prompt| prompt.id().to_string()),
                Some(fixture.dispatch.prompt_id.clone()),
                "an ending home failed to commit keeps its exact prompt held for the retry"
            );
            connection
                .execute_batch("DROP TRIGGER fail_interrupted_settlement;")
                .expect("fault trigger should drop");
        }
        drop(fault_removed_tx);
        if successor_runs {
            // The claim's owner goes on with whatever the settlement left queued for it.
            if let Some(dispatch_claim) = dispatch_claim {
                fixture
                    .runtime
                    .clone()
                    .run_remote_prompt_dispatch_with_claim(dispatch_claim, None)
                    .await;
            }
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
            loop {
                let session = fixture
                    .runtime
                    .owned
                    .session_store
                    .get_session(&fixture.session_id)
                    .expect("home session should remain available");
                let (active, queued) = fixture
                    .runtime
                    .owned
                    .prompt_state_owner
                    .state_parts(&session, &fixture.agent_id);
                // History settlement is written directly after `sessions` unlocks (never under the
                // lock), so wait for the settled row alongside the cleared queue before asserting.
                let successor_settled = active.is_none()
                    && queued.is_empty()
                    && fixture
                        .runtime
                        .owned
                        .operational_history_store
                        .load_session_events_for_agent_sequence_range(
                            &fixture.session_id,
                            &fixture.agent_id,
                            0,
                            i64::MAX as u64,
                        )
                        .expect("durable home history should load")
                        .iter()
                        .any(|event| {
                            event.prompt_id.as_deref() == Some(fixture.successor_prompt_id.as_str())
                                && event
                                    .metadata
                                    .contains_key(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)
                        });
                if successor_settled {
                    break;
                }
                if server.is_finished() {
                    panic!("fake worker stopped: {:?}", server.await);
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "the successor's end never reached home: active {:?}",
                    active.map(|prompt| (prompt.id().to_string(), prompt.durable_delivery_phase()))
                );
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
            server.abort();
        } else {
            drop(dispatch_claim);
            tokio::time::timeout(std::time::Duration::from_secs(10), server)
                .await
                .expect("fake worker should see every request home sends")
                .expect("fake relay should serve the receipt and only the successor");
        }

        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .expect("home session should remain available");
        let (active, queued) = fixture
            .runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &fixture.agent_id);
        let agent_state = fixture
            .runtime
            .owned
            .agent_store
            .get_agent(&fixture.agent_id)
            .expect("failed agent should remain available")
            .state();
        if successor_runs {
            assert!(
                active.is_none() && queued.is_empty(),
                "the successor ran to its end: {active:?} {queued:?}"
            );
            assert!(
                fixture
                    .runtime
                    .owned
                    .operational_history_store
                    .load_session_events_for_agent_sequence_range(
                        &fixture.session_id,
                        &fixture.agent_id,
                        0,
                        i64::MAX as u64,
                    )
                    .expect("durable home history should load")
                    .iter()
                    .any(|event| event.prompt_id.as_deref()
                        == Some(fixture.successor_prompt_id.as_str())
                        && event
                            .metadata
                            .contains_key(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)),
                "the successor settles at home by its own id"
            );
            assert_ne!(
                agent_state,
                crate::agent::AgentState::Error,
                "an interrupted turn ends without holding the agent in Error"
            );
            assert!(
                !session
                    .active_interactions()
                    .iter()
                    .any(|i| i.id().starts_with("task-blocked-")),
                "an interrupted turn ends without an owner card"
            );
            let ended = fixture
                .runtime
                .owned
                .durable_state_store
                .agent_tasks(Some(&fixture.session_id), Some(&fixture.agent_id))
                .expect("agent tasks should load")
                .into_iter()
                .find(|task| task.prompt_id == fixture.dispatch.prompt_id)
                .expect("the interrupted turn keeps its task");
            assert_eq!(
                ended.state,
                crate::durable_state::agent_lifecycle::ExecutionState::Cancelled,
                "the interrupted turn's task ends with its outcome: {ended:?}"
            );
        } else {
            assert!(
                active.is_none(),
                "the rejected original prompt must not stay held"
            );
            assert_eq!(queued.len(), 1, "the successor must remain ordered");
            assert_eq!(queued[0].prompt(), fixture.successor_prompt.prompt());
            assert_eq!(
                agent_state,
                crate::agent::AgentState::Error,
                "a provider-admission failure must remain visible"
            );
        }

        let events = fixture
            .runtime
            .owned
            .operational_history_store
            .load_session_events_for_agent_sequence_range(
                &fixture.session_id,
                &fixture.agent_id,
                0,
                i64::MAX as u64,
            )
            .expect("durable home history should load");
        let mut settlements = events.iter().filter(|event| {
            event.prompt_id.as_deref() == Some(fixture.dispatch.prompt_id.as_str())
                && event
                    .metadata
                    .contains_key(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)
        });
        let settlement = settlements
            .next()
            .expect("definitive rejection should settle the exact prompt");
        assert!(
            settlements.next().is_none(),
            "definitive rejection should settle the exact prompt once"
        );
        assert_eq!(
            original_retried.load(std::sync::atomic::Ordering::SeqCst),
            fail_settlement_once,
            "the kernel's reconciliation retry, and only it, asks for the original again"
        );
        if successor_runs {
            // A restart restores prompt state from the latest durable event: the ended original
            // must be gone from it, never restored as Dispatching. Check exact prompt ids rather
            // than raw JSON substring because a successor's random `pending-prompt-1...` id in
            // `remote_settlement` contains `"prompt-1"` 1/16 of the time.
            let latest = fixture
                .runtime
                .owned
                .durable_state_store
                .load_events_by_kind("session.prompt_state.updated")
                .expect("durable prompt state should load")
                .into_iter()
                .rfind(|event| event.subject_id.as_deref() == Some(fixture.session_id.as_str()))
                .expect("the settlement is durable");
            let state: crate::durable_prompt_state::DurablePromptStateEventPayload =
                serde_json::from_value(latest.payload.clone())
                    .expect("durable prompt state payload should decode");
            let ended_id = fixture.dispatch.prompt_id.as_str();
            assert!(
                state.active_prompt.as_ref().map(|p| p.id()) != Some(ended_id)
                    && !state.queued_prompts.iter().any(|p| p.id() == ended_id)
                    && state.remote_settlement.as_ref().map(|s| s.prompt.id()) != Some(ended_id)
                    && state.ended_turn.as_ref().map(|s| s.prompt.id()) != Some(ended_id)
                    && !state.private_states.iter().any(|s| s.prompt_id == ended_id),
                "durable state still holds the ended prompt {ended_id}: {}",
                latest.payload
            );
        }
        let reason = settlement.metadata[crate::history::TURN_OUTCOME_METADATA_KEY]["reason"]
            .as_str()
            .expect("the failed admission should save its turn outcome reason");
        assert!(reason.contains(expected_reason), "{reason}");
    }

    #[tokio::test]
    async fn transient_receipt_query_failure_retries_without_replaying_the_prompt() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "retry").await;
        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_public_key = fixture.home_public_key.clone();
        let expected_leased_agent_id = fixture.leased_agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let server = tokio::spawn(async move {
            let first = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                None,
            )
            .await;
            assert!(matches!(
                &first.request,
                RelayPeerRequest::ReconcileLeasedPromptReceipt { .. }
            ));
            drop(first);

            let second = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                None,
            )
            .await;
            assert!(matches!(
                &second.request,
                RelayPeerRequest::ReconcileLeasedPromptReceipt { leased_agent_id, home_prompt_id, .. }
                    if leased_agent_id == &expected_leased_agent_id && home_prompt_id == &prompt_id
            ));
            send_fake_worker_peer_response(
                second,
                &worker_id,
                &worker_private_key,
                &home_public_key,
                RelayPeerResponse::LeasedPromptReceiptQueried {
                    receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                        home_prompt_id: prompt_id,
                        worker_provider_run_id: "worker-run-after-retry".to_string(),
                        phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                        target_home_prompt_id: None,
                        execution_lease_id: Some("lease-receipt-retry".to_string()),
                    }),
                },
            )
            .await;
        });

        assert!(fixture
            .runtime
            .recover_remote_prompt_after_kernel_restart(
                &fixture.session_id,
                &fixture.agent_id,
                Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
                None,
            )
            .await
            .expect("the uncertain prompt must remain held"));
        tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("receipt reconciliation must retry after a transient failure")
            .expect("fake worker should serve the second receipt query");
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            loop {
                let agent = fixture
                    .runtime
                    .owned
                    .agent_store
                    .get_agent(&fixture.agent_id)
                    .unwrap();
                let run_matches = agent
                    .remote_execution()
                    .unwrap()
                    .active_worker_provider_run_id
                    .as_deref()
                    == Some("worker-run-after-retry");
                let session = fixture
                    .runtime
                    .owned
                    .session_store
                    .get_session(&fixture.session_id)
                    .unwrap();
                let delivered = fixture
                    .runtime
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &fixture.agent_id)
                    .is_some_and(|prompt| {
                        prompt.id() == fixture.dispatch.prompt_id
                            && prompt.durable_delivery_phase()
                                == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                    });
                if run_matches && delivered {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("verified worker receipt must settle the same home prompt");
        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let (active, queued) = fixture
            .runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &fixture.agent_id);
        let active = active.expect("the original prompt must remain active");
        assert_eq!(active.id(), fixture.dispatch.prompt_id);
        assert_eq!(
            active.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        );
        assert_eq!(queued.len(), 1, "the successor must not be replayed");
        assert_eq!(queued[0].id(), fixture.successor_prompt_id);
    }

    #[tokio::test]
    async fn conflicting_worker_receipt_keeps_same_prompt_held_without_replay() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "conflict").await;
        let app = Arc::clone(&fixture.app);
        let listener_worker_id = fixture.worker_id.clone();
        let listener_worker_machine_id = fixture.worker_machine_id.clone();
        let listener_worker_public_key = fixture.worker_public_key.clone();
        let listener_worker_private_key = fixture.worker_private_key.clone();
        let listener_home_public_key = fixture.home_public_key.clone();
        let listener_leased_agent_id = fixture.leased_agent_id.clone();
        let listener_prompt_id = fixture.dispatch.prompt_id.clone();
        let server = tokio::spawn(async move {
            let receipt_request = receive_fake_worker_peer_request(
                &listener,
                &listener_worker_id,
                &listener_worker_machine_id,
                &listener_worker_public_key,
                &listener_worker_private_key,
                None,
            )
            .await;
            assert_eq!(receipt_request.target_id, listener_worker_id);
            assert!(
                app.try_lock().is_ok(),
                "receipt query must not hold DaemonApp"
            );
            assert!(matches!(
                &receipt_request.request,
                RelayPeerRequest::ReconcileLeasedPromptReceipt {
                    leased_agent_id,
                    home_prompt_id,
                    ..
                } if leased_agent_id == &listener_leased_agent_id
                    && home_prompt_id == &listener_prompt_id
            ));
            send_fake_worker_peer_response(
                receipt_request,
                &listener_worker_id,
                &listener_worker_private_key,
                &listener_home_public_key,
                RelayPeerResponse::LeasedPromptReceiptQueried {
                    receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                        home_prompt_id: "different-home-prompt".to_string(),
                        worker_provider_run_id: "worker-run-conflicting-receipt".to_string(),
                        phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                        target_home_prompt_id: None,
                        execution_lease_id: None,
                    }),
                },
            )
            .await;

            // A conflict schedules a read-only receipt retry. Decrypt it so the fixture
            // distinguishes reconciliation from a replayed SubmitLeasedPrompt.
            let retry_request = receive_fake_worker_peer_request(
                &listener,
                &listener_worker_id,
                &listener_worker_machine_id,
                &listener_worker_public_key,
                &listener_worker_private_key,
                None,
            )
            .await;
            assert_eq!(retry_request.target_id, listener_worker_id);
            assert!(matches!(
                &retry_request.request,
                RelayPeerRequest::ReconcileLeasedPromptReceipt {
                    leased_agent_id,
                    home_prompt_id,
                    ..
                } if leased_agent_id == &listener_leased_agent_id
                    && home_prompt_id == &listener_prompt_id
            ));
            send_fake_worker_peer_response(
                retry_request,
                &listener_worker_id,
                &listener_worker_private_key,
                &listener_home_public_key,
                RelayPeerResponse::LeasedPromptReceiptQueried {
                    receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                        home_prompt_id: "different-home-prompt".to_string(),
                        worker_provider_run_id: "worker-run-conflicting-receipt".to_string(),
                        phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                        target_home_prompt_id: None,
                        execution_lease_id: None,
                    }),
                },
            )
            .await;
        });

        assert!(fixture
            .runtime
            .recover_remote_prompt_after_kernel_restart(
                &fixture.session_id,
                &fixture.agent_id,
                Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
                None,
            )
            .await
            .expect("conflicting receipt should leave recovery handled"));
        server
            .await
            .expect("fake relay should verify read-only retry");

        let session = fixture
            .runtime
            .owned
            .session_store
            .get_session(&fixture.session_id)
            .expect("home session should remain available");
        let (active, queued) = fixture
            .runtime
            .owned
            .prompt_state_owner
            .state_parts(&session, &fixture.agent_id);
        let active = active.expect("uncertain prompt should remain active");
        assert_eq!(active.id(), fixture.dispatch.prompt_id);
        assert_eq!(
            active.prompt(),
            "exact prompt whose worker admission is uncertain"
        );
        assert_eq!(
            active.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
        );
        assert!(active.durable_delivery_reconciliation_pending());
        assert_eq!(queued.len(), 1, "successor must remain queued");
        assert_eq!(queued[0].id(), fixture.successor_prompt_id);
        assert_eq!(queued[0].prompt(), fixture.successor_prompt.prompt());
        assert!(fixture
            .runtime
            .owned
            .agent_store
            .get_agent(&fixture.agent_id)
            .expect("home agent should remain available")
            .remote_execution()
            .expect("home agent should remain remote")
            .active_worker_provider_run_id
            .is_none());
        let events = fixture
            .runtime
            .owned
            .operational_history_store
            .load_session_events_for_agent_sequence_range(
                &fixture.session_id,
                &fixture.agent_id,
                0,
                i64::MAX as u64,
            )
            .expect("durable home history should load");
        assert!(!events.iter().any(|event| {
            event.prompt_id.as_deref() == Some(fixture.dispatch.prompt_id.as_str())
                && event
                    .metadata
                    .contains_key(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)
        }));
    }

    #[test]
    fn exact_worker_receipt_selects_active_association_completed_drain_or_hold() {
        let active = crate::transport::relay_peer::LeasedPromptReceipt {
            home_prompt_id: "home-prompt-1".to_string(),
            worker_provider_run_id: "worker-run-1".to_string(),
            phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
            target_home_prompt_id: None,
            execution_lease_id: Some("lease-1".to_string()),
        };
        assert_eq!(
            remote_prompt_receipt_action("home-prompt-1", "lease-1", Some(active.clone())),
            Ok(RemotePromptReceiptAction::AssociateActiveRun(
                "worker-run-1".to_string()
            ))
        );
        let active_action =
            remote_prompt_receipt_action("home-prompt-1", "lease-1", Some(active)).unwrap();
        assert!(!remote_prompt_receipt_action_requires_projection(
            &active_action
        ));
        let completed = crate::transport::relay_peer::LeasedPromptReceipt {
            home_prompt_id: "home-prompt-1".to_string(),
            worker_provider_run_id: "worker-run-2".to_string(),
            phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Completed,
            target_home_prompt_id: None,
            execution_lease_id: Some("lease-1".to_string()),
        };
        assert_eq!(
            remote_prompt_receipt_action("home-prompt-1", "lease-1", Some(completed.clone())),
            Ok(RemotePromptReceiptAction::DrainCompletedProjection(
                "worker-run-2".to_string()
            ))
        );
        let completed_action =
            remote_prompt_receipt_action("home-prompt-1", "lease-1", Some(completed)).unwrap();
        assert!(remote_prompt_receipt_action_requires_projection(
            &completed_action
        ));
        for phase in [
            crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
            crate::transport::relay_peer::LeasedPromptReceiptPhase::Completed,
        ] {
            for lease in [None, Some("old-lease".to_string())] {
                assert_eq!(
                    remote_prompt_receipt_action(
                        "home-prompt-1",
                        "lease-1",
                        Some(crate::transport::relay_peer::LeasedPromptReceipt {
                            home_prompt_id: "home-prompt-1".to_string(),
                            worker_provider_run_id: "worker-run-1".to_string(),
                            phase,
                            target_home_prompt_id: None,
                            execution_lease_id: lease,
                        }),
                    ),
                    Err("worker receipt has a different execution lease")
                );
            }
            assert_eq!(
                remote_prompt_receipt_action(
                    "home-prompt-1",
                    "lease-1",
                    Some(crate::transport::relay_peer::LeasedPromptReceipt {
                        home_prompt_id: "home-prompt-1".to_string(),
                        worker_provider_run_id: "worker-run-1".to_string(),
                        phase,
                        target_home_prompt_id: Some("other-home-prompt".to_string()),
                        execution_lease_id: Some("lease-1".to_string()),
                    }),
                ),
                Err("worker receipt names a queued steer while reconciling an active prompt")
            );
        }
        assert_eq!(
            remote_prompt_receipt_action("home-prompt-1", "lease-1", None),
            Err("worker returned no receipt for the exact home prompt")
        );
        assert_eq!(
            remote_prompt_receipt_action(
                "home-prompt-1",
                "lease-1",
                Some(crate::transport::relay_peer::LeasedPromptReceipt {
                    home_prompt_id: "other-prompt".to_string(),
                    worker_provider_run_id: "worker-run-3".to_string(),
                    phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                    target_home_prompt_id: None,
                    execution_lease_id: None,
                })
            ),
            Err("worker receipt names a different home prompt")
        );
    }

    #[test]
    fn exact_unadmitted_worker_receipt_rejects_only_the_original_prompt_and_lease() {
        let rejected = crate::transport::relay_peer::LeasedPromptReceipt {
            home_prompt_id: "home-prompt-1".to_string(),
            worker_provider_run_id: String::new(),
            phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::AdmissionRejected(
                crate::transport::relay_peer::LeasedPromptRejection::ExecutableMissing,
            ),
            target_home_prompt_id: None,
            execution_lease_id: Some("lease-1".to_string()),
        };
        assert_eq!(
            remote_prompt_receipt_action("home-prompt-1", "lease-1", Some(rejected.clone())),
            Ok(RemotePromptReceiptAction::RejectUnadmitted(
                crate::transport::relay_peer::LeasedPromptRejection::ExecutableMissing
            ))
        );
        assert_eq!(
            remote_prompt_receipt_action(
                "home-prompt-1",
                "lease-1",
                Some(crate::transport::relay_peer::LeasedPromptReceipt {
                    phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::SteerDispatching,
                    ..rejected.clone()
                }),
            ),
            Err("worker admission of the exact prompt is still Dispatching with no accepted or rejected outcome")
        );
        for conflicting in [
            crate::transport::relay_peer::LeasedPromptReceipt {
                target_home_prompt_id: Some("active-prompt".to_string()),
                ..rejected.clone()
            },
            crate::transport::relay_peer::LeasedPromptReceipt {
                execution_lease_id: Some("old-lease".to_string()),
                ..rejected.clone()
            },
            crate::transport::relay_peer::LeasedPromptReceipt {
                execution_lease_id: None,
                ..rejected.clone()
            },
            crate::transport::relay_peer::LeasedPromptReceipt {
                worker_provider_run_id: "worker-run".to_string(),
                ..rejected.clone()
            },
        ] {
            assert!(
                remote_prompt_receipt_action("home-prompt-1", "lease-1", Some(conflicting))
                    .is_err(),
                "ambiguous evidence must leave the prompt held"
            );
        }
    }

    #[tokio::test]
    async fn receipt_query_targets_exact_prompt_after_releasing_the_app_lock() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-receipt-query",
                "worktree-receipt-query",
            ))
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "receipt-query-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-receipt-query".to_string(),
                    worker_machine_id: "machine-receipt-query".to_string(),
                    execution_lease_id: "lease-receipt-query".to_string(),
                    leased_agent_id: "leased-receipt-query".to_string(),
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
        let submitted = app
            .prompt_owner_submit_prepared_prompt(
                session.id(),
                crate::session::PromptQueueItem::new(
                    "home-prompt-receipt-query",
                    attachment.id(),
                    agent.id(),
                    "uncertain prompt",
                    crate::session::PromptStatus::Queued,
                ),
                false,
            )
            .unwrap();
        let prompt_id = match submitted {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt.id().to_string(),
            crate::session::PromptSubmissionOutcome::Queued { .. } => {
                panic!("receipt query prompt should start")
            }
        };
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            &prompt_id,
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            None,
            None,
        )
        .unwrap();

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let agent = runtime.owned.agent_store.get_agent(agent.id()).unwrap();
        let dispatch = runtime
            .remote_prompt_recovery_dispatch(&agent)
            .unwrap()
            .unwrap();
        let app_during_send = Arc::clone(&app);
        let active_prompt_id = prompt_id.clone();
        let receipt = query_remote_prompt_worker_receipt_with_transport(
            &runtime,
            &dispatch,
            true,
            move |_config, target, request| async move {
                assert!(
                    app_during_send.try_lock().is_ok(),
                    "receipt transport must not run while DaemonApp is locked"
                );
                assert_eq!(target.daemon_id.as_deref(), Some("worker-receipt-query"));
                assert!(matches!(
                    request,
                    RelayPeerRequest::ReconcileLeasedPromptReceipt {
                        leased_agent_id,
                        home_prompt_id,
                        ..
                    } if leased_agent_id == "leased-receipt-query"
                        && home_prompt_id == active_prompt_id
                ));
                Ok(RelayPeerResponse::LeasedPromptReceiptQueried {
                    receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                        home_prompt_id: active_prompt_id,
                        worker_provider_run_id: "worker-receipt-run".to_string(),
                        phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                        target_home_prompt_id: None,
                        execution_lease_id: None,
                    }),
                })
            },
        )
        .await
        .unwrap();
        assert_eq!(
            receipt.unwrap().worker_provider_run_id,
            "worker-receipt-run"
        );
        let completed_receipt = query_remote_prompt_worker_receipt_with_transport(
            &runtime,
            &dispatch,
            true,
            move |_config, _target, _request| async move {
                assert!(app.try_lock().is_ok());
                Ok(RelayPeerResponse::LeasedPromptReceiptQueried {
                    receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                        home_prompt_id: prompt_id.to_string(),
                        worker_provider_run_id: "worker-completed-run".to_string(),
                        phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Completed,
                        target_home_prompt_id: None,
                        execution_lease_id: None,
                    }),
                })
            },
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            completed_receipt.phase,
            crate::transport::relay_peer::LeasedPromptReceiptPhase::Completed
        );
        let no_receipt = query_remote_prompt_worker_receipt_with_transport(
            &runtime,
            &dispatch,
            true,
            |_config, _target, _request| async move {
                Ok(RelayPeerResponse::LeasedPromptReceiptQueried { receipt: None })
            },
        )
        .await
        .unwrap();
        assert!(no_receipt.is_none());
        let completion_event = RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id: dispatch.session_id.clone(),
            home_agent_id: dispatch.agent_id.clone(),
            provider_run_id: "worker-receipt-run".to_string(),
            provider_run: None,
            prompts: Vec::new(),
            output_chunks: Vec::new(),
            notices: Vec::new(),
            completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                model_usage: Vec::new(),
                background_notifications: Vec::new(),
                failure: None,
                message_id: "assistant-message-1".to_string(),
                completed_at_ms: 1,
                home_prompt_id: Some(dispatch.prompt_id.clone()),
                provider_termination: None,
            }],
            claimed_steer_prompt_ids: Vec::new(),
        };
        assert!(completed_receipt_projection_matches(
            &dispatch,
            "worker-receipt-run",
            &completion_event
        ));
        let conflicting_event = RelayPeerEvent::LeasedRuntimeProjection {
            home_session_id: dispatch.session_id.clone(),
            home_agent_id: dispatch.agent_id.clone(),
            provider_run_id: "worker-receipt-run".to_string(),
            provider_run: None,
            prompts: Vec::new(),
            output_chunks: Vec::new(),
            notices: Vec::new(),
            completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
                model_usage: Vec::new(),
                background_notifications: Vec::new(),
                failure: None,
                message_id: "assistant-message-other".to_string(),
                completed_at_ms: 2,
                home_prompt_id: Some("another-home-prompt".to_string()),
                provider_termination: None,
            }],
            claimed_steer_prompt_ids: Vec::new(),
        };
        assert!(!completed_receipt_projection_matches(
            &dispatch,
            "worker-receipt-run",
            &conflicting_event
        ));
    }

    #[tokio::test]
    async fn recovered_queued_remote_prompt_echo_uses_durable_queue_origin() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-1",
                "worktree-1",
            ))
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "queued-recovery-source",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-1".into(),
                    worker_machine_id: "machine-1".into(),
                    execution_lease_id: "lease-1".into(),
                    leased_agent_id: "leased-agent-1".into(),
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
        runtime
            .owned
            .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                session_id: session.id().to_string(),
                prompt: crate::session::PromptQueueItem::new(
                    "pending",
                    attachment.id(),
                    agent.id(),
                    "queued recovery prompt",
                    crate::session::PromptStatus::Queued,
                ),
                force_queue: true,
                refresh_projection: true,
            })
            .unwrap()
            .unwrap();
        let promoted = runtime
            .owned
            .advance_next_queued_remote_prompt_dispatch(session.id(), agent.id())
            .unwrap()
            .unwrap();
        let original_dispatch = promoted.remote_dispatch.unwrap();
        let session = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, agent.id())
            .unwrap();
        assert_eq!(active.durable_initially_queued(), Some(true));
        assert!(
            active.durable_operation_id().is_none(),
            "ordinary queue origins must not require a command operation ID"
        );
        let private =
            crate::session::DurablePromptPrivateState::from_prompt(session.id(), &active).unwrap();
        let private: crate::session::DurablePromptPrivateState =
            serde_json::from_value(serde_json::to_value(private).unwrap()).unwrap();
        let mut restored: crate::session::PromptQueueItem =
            serde_json::from_value(serde_json::to_value(&active).unwrap()).unwrap();
        assert_eq!(restored.durable_initially_queued(), None);
        restored.restore_durable_private_state(&private);
        assert!(runtime
            .owned
            .prompt_state_owner
            .replace_active_prompt_if_matches(&session, agent.id(), &active, restored));
        // Discard the original dispatch intent, as happens on restart. Recovery
        // must reconstruct its echo policy from durable prompt ownership alone.
        drop(original_dispatch);
        let recovered = runtime
            .remote_prompt_recovery_dispatch(
                &runtime.owned.agent_store.get_agent(agent.id()).unwrap(),
            )
            .unwrap()
            .unwrap();
        assert_eq!(recovered.prompt_id, active.id());
        assert!(runtime
            .owned
            .terminal_stream
            .drain_output_records(session.id(), attachment.id())
            .iter()
            .all(|record| record.kind != crate::terminal::TerminalOutputKind::PromptEcho));
        runtime
            .finish_remote_prompt_dispatch(recovered, Ok("worker-run-recovered".into()))
            .await
            .unwrap();
        let echoes = runtime
            .owned
            .terminal_stream
            .drain_output_records(session.id(), attachment.id())
            .into_iter()
            .filter(|record| record.kind == crate::terminal::TerminalOutputKind::PromptEcho)
            .collect::<Vec<_>>();
        assert_eq!(
            echoes.len(),
            1,
            "recovered queued prompt must echo once to its submitting attachment"
        );
        assert_eq!(echoes[0].prompt_id.as_deref(), Some(active.id()));
        assert_eq!(
            echoes[0].agent_id.as_deref(),
            Some(agent.id()),
            "MP-08 MP-10 remote echo must retain its home agent scope"
        );
        let prompt_row = runtime
            .owned
            .operational_history_store
            .load_latest_user_prompt_events(session.id(), agent.id(), None, 8)
            .unwrap()
            .into_iter()
            .find(|event| event.prompt_id.as_deref() == Some(active.id()))
            .map(|event| event.sequence);
        assert!(prompt_row.is_some(), "recovered prompt should be stored");
        assert_eq!(
            echoes[0].sequence, prompt_row,
            "MP-08 MP-10 (chariox#987 review) remote echo carries its prompt row's history sequence"
        );
        assert_eq!(
            echoes[0].provider_run_id,
            crate::provider::projected_leased_provider_run_id(
                "leased-agent-1",
                "worker-run-recovered"
            )
        );
    }

    #[tokio::test]
    async fn dispatching_remote_prompt_without_durable_ack_is_held_on_restart() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-uncertain-restart",
                "worktree-uncertain-restart",
            ))
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "uncertain-restart-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-uncertain".to_string(),
                    worker_machine_id: "machine-uncertain".to_string(),
                    execution_lease_id: "lease-uncertain".to_string(),
                    leased_agent_id: "leased-uncertain".to_string(),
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
        let started = runtime
            .owned
            .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                session_id: session.id().to_string(),
                prompt: crate::session::PromptQueueItem::new(
                    "uncertain-active",
                    attachment.id(),
                    agent.id(),
                    "prompt that may have been accepted",
                    crate::session::PromptStatus::Queued,
                ),
                force_queue: false,
                refresh_projection: true,
            })
            .unwrap()
            .unwrap();
        let dispatch = started.remote_dispatch.unwrap();
        runtime
            .owned
            .mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                &dispatch.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                None,
                None,
            )
            .unwrap();
        let queued_successor_submission = runtime
            .owned
            .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                session_id: session.id().to_string(),
                prompt: crate::session::PromptQueueItem::new(
                    "queued-successor",
                    attachment.id(),
                    agent.id(),
                    "must remain queued",
                    crate::session::PromptStatus::Queued,
                ),
                force_queue: true,
                refresh_projection: true,
            })
            .unwrap()
            .expect("queued successor should be handled");
        let queued_successor_id = match queued_successor_submission.outcome {
            crate::session::PromptSubmissionOutcome::Queued { prompt } => prompt.id().to_string(),
            crate::session::PromptSubmissionOutcome::Started { .. } => {
                panic!("forced successor should remain queued")
            }
        };
        let session_before_recovery = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        assert!(!runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session_before_recovery, agent.id())
            .unwrap()
            .durable_delivery_reconciliation_pending());

        let recovered = runtime
            .recover_remote_prompt_after_kernel_restart(
                session.id(),
                agent.id(),
                Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
                None,
            )
            .await
            .unwrap();

        assert!(
            recovered,
            "uncertain dispatch should be handled without replay"
        );
        let session_after = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        let (active, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session_after, agent.id());
        let active = active.expect("same active prompt should remain");
        assert_eq!(active.id(), dispatch.prompt_id);
        assert_eq!(
            active.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Dispatching)
        );
        assert!(active.durable_delivery_reconciliation_pending());
        assert_eq!(queued.len(), 1, "successor must not be promoted");
        assert_eq!(queued[0].id(), queued_successor_id);
        assert_eq!(queued[0].prompt(), "must remain queued");
        assert!(runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .unwrap()
            .remote_execution()
            .unwrap()
            .active_worker_provider_run_id
            .is_none());
        let errors = runtime
            .owned
            .terminal_stream
            .drain_output_records(session.id(), attachment.id())
            .into_iter()
            .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
            .collect::<Vec<_>>();
        let key = format!("remote-dispatch-uncertain:{}", dispatch.prompt_id);
        let notice = crate::runtime::state::remote_prompt_receipt_reconciliation_runtime::REMOTE_PROMPT_UNCONFIRMED;
        assert!(errors.iter().any(|record| {
            record.merge_key.as_deref() == Some(key.as_str()) && record.bytes == notice.as_bytes()
        }));
    }
}

fn completed_worker_projection(
    session_id: &str,
    agent_id: &str,
    provider_run_id: &str,
    home_prompt_id: &str,
) -> crate::transport::relay_peer::RelayPeerEvent {
    crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
        home_session_id: session_id.to_string(),
        home_agent_id: agent_id.to_string(),
        provider_run_id: provider_run_id.to_string(),
        provider_run: None,
        prompts: Vec::new(),
        output_chunks: Vec::new(),
        notices: Vec::new(),
        completions: vec![crate::transport::relay_peer::RelayProjectedCompletion {
            model_usage: Vec::new(),
            background_notifications: Vec::new(),
            failure: None,
            message_id: "assistant-completed".to_string(),
            completed_at_ms: crate::session::unix_epoch_ms(),
            home_prompt_id: Some(home_prompt_id.to_string()),
            provider_termination: None,
        }],
        claimed_steer_prompt_ids: Vec::new(),
    }
}

fn actual_worker_output_then_completion(
    home_session_id: &str,
    home_agent_id: &str,
    home_prompt_id: &str,
) -> (
    crate::agent::RemoteAgentBinding,
    String,
    crate::transport::relay_peer::RelayPeerEvent,
    crate::transport::relay_peer::RelayPeerEvent,
) {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut worker = DaemonApp::bootstrap(config).expect("worker bootstrap should succeed");
    let lease = crate::app::RemoteLeaseRuntime::new(&mut worker)
        .create_execution_lease(
            "home-kernel-live-recovery",
            home_session_id,
            home_agent_id,
            false,
            "owner-live-recovery",
        )
        .expect("worker lease should be created");
    let leased_agent = crate::app::RemoteLeaseRuntime::new(&mut worker)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            Some("default".to_string()),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .expect("worker leased agent should be created");
    let (provider_run_id, outcome) = crate::app::RemoteLeaseRuntime::new(&mut worker)
        .submit_leased_prompt_with_workflow_context(
            &leased_agent.id,
            "remote prompt\n",
            Vec::new(),
            None,
            Some(crate::transport::relay_peer::RemoteGitTurnContext {
                home_session_id: home_session_id.to_string(),
                home_agent_id: home_agent_id.to_string(),
                home_prompt_id: home_prompt_id.to_string(),
                home_turn_id: home_prompt_id.to_string(),
                source_attachment_id: None,
                workspace_live_sync_mode: None,
                prompt_origin: Some(crate::session::PromptOrigin::Chariox),
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                prompt_summary: "remote prompt".to_string(),
            }),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
        )
        .expect("worker prompt should submit");
    assert!(matches!(
        outcome,
        crate::session::PromptSubmissionOutcome::Started { .. }
    ));
    crate::app::RemoteLeaseRuntime::new(&mut worker)
        .set_leased_agent_provider_for_test(&leased_agent.id, "codex");
    let launch_request = crate::provider::LaunchProviderRequest::new(
        &leased_agent.backing_session_id,
        "codex",
        "codex",
        "default",
        "gpt-5.4",
    )
    .with_agent_id(&leased_agent.backing_agent_id)
    .with_client_interface(crate::provider::ProviderClientInterface::Chariox);
    let mut running_provider = crate::provider::RuntimeProviderRun::new(
        &provider_run_id,
        &launch_request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "codex:codex:gpt-5.4".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    running_provider.mark_running();
    worker.providers_mut().insert_run_for_test(running_provider);
    worker.fan_out_output_for_agent(
        &leased_agent.backing_session_id,
        &provider_run_id,
        Some(&leased_agent.backing_agent_id),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("assistant-output".to_string()),
        vec![leased_agent.backing_attachment_id.clone()],
        b"LIVE_RECOVERY_OUTPUT_ONCE",
    );
    worker.record_notice_for_agent(
        &leased_agent.backing_session_id,
        Some(&provider_run_id),
        Some(&leased_agent.backing_agent_id),
        vec![leased_agent.backing_attachment_id.clone()],
        "LIVE_RECOVERY_NOTICE_ONCE",
    );
    let output_event = crate::app::RemoteLeaseRuntime::new(&mut worker)
        .drain_leased_runtime_projection_with_recovery(
            &leased_agent.id,
            &provider_run_id,
            false,
            true,
        )
        .expect("worker output drain should succeed")
        .expect("worker output should project")
        .1;
    if let Some((_, duplicate_event)) = crate::app::RemoteLeaseRuntime::new(&mut worker)
        .drain_leased_runtime_projection_with_recovery(
            &leased_agent.id,
            &provider_run_id,
            false,
            true,
        )
        .expect("worker duplicate drain should succeed")
    {
        let crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            output_chunks,
            notices,
            ..
        } = duplicate_event;
        assert!(output_chunks.is_empty(), "worker output must not repeat");
        assert!(notices.is_empty(), "worker notice must not repeat");
    }
    worker
        .complete_active_prompt(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            Some(&provider_run_id),
        )
        .expect("worker prompt should settle");
    let completion_event = crate::app::RemoteLeaseRuntime::new(&mut worker)
        .drain_leased_runtime_projection_with_recovery(
            &leased_agent.id,
            &provider_run_id,
            false,
            true,
        )
        .expect("worker completion drain should succeed")
        .expect("worker completion should project")
        .1;
    let binding = crate::agent::RemoteAgentBinding {
        worker_kernel_id: "worker-kernel-live-recovery".to_string(),
        worker_machine_id: "worker-machine-live-recovery".to_string(),
        execution_lease_id: lease.id,
        leased_agent_id: leased_agent.id,
        active_worker_provider_run_id: None,
        relay_url: None,
        relay_token: None,
        relay_peer_protocol_version: Some(
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        ),
        worker_worktree_id: None,
    };
    (binding, provider_run_id, output_event, completion_event)
}

/// A real worker whose provider login recovery retired the run the home still names: the
/// replacement run carries the retained home prompt, its output and its completion.
struct WorkerAfterLoginRecovery {
    app: DaemonApp,
    leased_agent_id: String,
    retired_run_id: String,
    replacement_run_id: String,
}

fn worker_after_login_recovery(
    home_session_id: &str,
    home_agent_id: &str,
    home_prompt_id: &str,
    replacement_ended: bool,
) -> WorkerAfterLoginRecovery {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.accept_remote_leases = true;
    let mut worker = DaemonApp::bootstrap(config).expect("worker bootstrap should succeed");
    let lease = crate::app::RemoteLeaseRuntime::new(&mut worker)
        .create_execution_lease(
            "home-kernel-login-recovery",
            home_session_id,
            home_agent_id,
            false,
            "owner-login-recovery",
        )
        .expect("worker lease should be created");
    let leased_agent = crate::app::RemoteLeaseRuntime::new(&mut worker)
        .create_leased_agent(
            &lease.id,
            "managed-dev-stub",
            "default",
            Some("default".to_string()),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .expect("worker leased agent should be created");
    let (retired_run_id, _) = crate::app::RemoteLeaseRuntime::new(&mut worker)
        .submit_leased_prompt_with_workflow_context(
            &leased_agent.id,
            "remote prompt\n",
            Vec::new(),
            None,
            Some(crate::transport::relay_peer::RemoteGitTurnContext {
                home_session_id: home_session_id.to_string(),
                home_agent_id: home_agent_id.to_string(),
                home_prompt_id: home_prompt_id.to_string(),
                home_turn_id: home_prompt_id.to_string(),
                source_attachment_id: None,
                workspace_live_sync_mode: None,
                prompt_origin: Some(crate::session::PromptOrigin::Chariox),
                external_provider: None,
                external_provider_session_id: None,
                external_provider_turn_id: None,
                prompt_summary: "remote prompt".to_string(),
            }),
            Vec::new(),
            crate::extension::RemoteExtensionManifest::default(),
        )
        .expect("worker prompt should submit");
    crate::app::RemoteLeaseRuntime::new(&mut worker)
        .set_leased_agent_provider_for_test(&leased_agent.id, "codex");
    let worker_run = |run_id: &str| {
        let launch_request = crate::provider::LaunchProviderRequest::new(
            &leased_agent.backing_session_id,
            "codex",
            "codex",
            "default",
            "gpt-5.4",
        )
        .with_agent_id(&leased_agent.backing_agent_id)
        .with_client_interface(crate::provider::ProviderClientInterface::Chariox);
        let mut run = crate::provider::RuntimeProviderRun::new(
            run_id,
            &launch_request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "codex:codex:gpt-5.4".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        run.mark_running();
        run
    };
    let mut retired = worker_run(&retired_run_id);
    worker.providers_mut().insert_run_for_test(retired.clone());
    retired.mark_ended();
    worker.providers_mut().insert_run_for_test(retired);
    let replacement_run_id = "worker-run-after-login".to_string();
    let mut replacement = worker_run(&replacement_run_id);
    worker
        .providers_mut()
        .insert_run_for_test(replacement.clone());
    worker.fan_out_output_for_agent(
        &leased_agent.backing_session_id,
        &replacement_run_id,
        Some(&leased_agent.backing_agent_id),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("assistant-output".to_string()),
        vec![leased_agent.backing_attachment_id.clone()],
        b"AFTER_LOGIN_OUTPUT_ONCE",
    );
    worker
        .complete_active_prompt(
            &leased_agent.backing_session_id,
            &leased_agent.backing_agent_id,
            Some(&replacement_run_id),
        )
        .expect("worker prompt should settle on the replacement run");
    if replacement_ended {
        replacement.mark_ended();
        worker.providers_mut().insert_run_for_test(replacement);
    }
    WorkerAfterLoginRecovery {
        app: worker,
        leased_agent_id: leased_agent.id,
        retired_run_id,
        replacement_run_id,
    }
}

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

mod projection_drain {
    use super::*;

    #[tokio::test]
    async fn remote_prompt_projection_drain_respects_durable_delivery_phase() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-1",
                "worktree-1",
            ))
            .expect("session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-remote-projection-drain",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel-1".to_string(),
                    worker_machine_id: "worker-machine-1".to_string(),
                    execution_lease_id: "lease-1".to_string(),
                    leased_agent_id: "leased-agent-1".to_string(),
                    active_worker_provider_run_id: Some("provider-run-worker-1".to_string()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("agent should bind to remote execution");
        let prompt = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            attachment.id(),
            agent.id(),
            "remote prompt\n",
            crate::session::PromptStatus::Queued,
        );
        let outcome = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("remote prompt should start locally");
        let crate::session::PromptSubmissionOutcome::Started { prompt } = outcome else {
            panic!("remote prompt should start locally");
        };
        assert_eq!(
            app.prompt_owner_queued_prompt_count_for_agent(session.id(), agent.id())
                .expect("queue count should load"),
            0
        );

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(
                &runtime
                    .owned
                    .session_store
                    .get_session(session.id())
                    .expect("session should remain available"),
                agent.id(),
            )
            .expect("remote prompt should remain active");
        assert_eq!(
            active.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Accepted)
        );
        assert!(
            runtime
                .remote_prompt_projection_drain_target(session.id(), agent.id())
                .is_none(),
            "an accepted prompt must not drain the prior worker run"
        );

        runtime
            .owned
            .mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some("provider-run-worker-1".to_string()),
                None,
            )
            .expect("delivered phase should persist");
        assert!(
            runtime
                .remote_prompt_projection_drain_target(session.id(), agent.id())
                .is_some(),
            "a delivered prompt should drain its worker run"
        );
    }

    #[tokio::test]
    async fn concurrent_projection_drains_reach_the_worker_one_at_a_time() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "serial-drain").await;
        fixture
            .app
            .lock()
            .await
            .mark_active_prompt_delivery(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some("worker-run-serial-drain".to_string()),
                None,
            )
            .expect("delivered phase should persist");
        let drain = || {
            let runtime = fixture.runtime.clone();
            let (session_id, agent_id) = (fixture.session_id.clone(), fixture.agent_id.clone());
            tokio::spawn(async move {
                runtime
                    .drain_remote_prompt_projection_once(&session_id, &agent_id)
                    .await
            })
        };
        let next_request = || {
            receive_fake_worker_peer_request(
                &listener,
                &fixture.worker_id,
                &fixture.worker_machine_id,
                &fixture.worker_public_key,
                &fixture.worker_private_key,
                None,
            )
        };
        let answer = |request| {
            send_fake_worker_peer_response(
                request,
                &fixture.worker_id,
                &fixture.worker_private_key,
                &fixture.home_public_key,
                RelayPeerResponse::LeasedRuntimeProjectionDrained {
                    event: None,
                    projection_sequence: None,
                },
            )
        };

        // A reply applied out of order would put a later output chunk before an
        // earlier one, so a second drain must wait for the first reply.
        let first = drain();
        let first_request = next_request().await;
        let second = drain();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(500), next_request())
                .await
                .is_err(),
            "a second drain reached the worker while the first reply was outstanding"
        );
        answer(first_request).await;
        assert!(first.await.unwrap().unwrap());
        answer(next_request().await).await;
        assert!(second.await.unwrap().unwrap());
    }

    #[tokio::test]
    async fn delivered_remote_prompt_restores_worker_run_before_restart_drain() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-remote-restart",
                "worktree-remote-restart",
            ))
            .expect("session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-remote-restart",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel-1".to_string(),
                    worker_machine_id: "worker-machine-1".to_string(),
                    execution_lease_id: "lease-1".to_string(),
                    leased_agent_id: "leased-agent-1".to_string(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("agent should bind to remote execution");
        let prompt = crate::session::PromptQueueItem::new(
            "prompt-remote-restart",
            attachment.id(),
            agent.id(),
            "remote prompt",
            crate::session::PromptStatus::Queued,
        );
        let prompt_id = match app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("remote prompt should start")
        {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt.id().to_string(),
            crate::session::PromptSubmissionOutcome::Queued { .. } => {
                panic!("remote prompt should start")
            }
        };
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            &prompt_id,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some("provider-run-worker-1".to_string()),
            None,
        )
        .expect("delivery metadata should persist");

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        assert!(runtime
            .recover_remote_prompt_after_kernel_restart(
                session.id(),
                agent.id(),
                Some(crate::session::DurablePromptDeliveryPhase::Delivered),
                Some("provider-run-worker-1"),
            )
            .await
            .expect("remote recovery should start"));
        let restored = runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("agent should remain available");
        assert_eq!(
            restored
                .remote_execution()
                .and_then(|binding| binding.active_worker_provider_run_id.as_deref()),
            Some("provider-run-worker-1")
        );
    }

    /// After a provider sign-in the worker answers the retained prompt on a successor run: the
    /// home follows it, but only from a reply about the run its delivered prompt is bound to.
    #[tokio::test]
    async fn home_follows_a_worker_successor_run_only_for_the_delivered_prompt() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-successor",
                "worktree-successor",
            ))
            .expect("session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-successor",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let prompt = crate::session::PromptQueueItem::new(
            "prompt-successor",
            attachment.id(),
            agent.id(),
            "remote prompt",
            crate::session::PromptStatus::Queued,
        );
        let prompt_id = match app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("remote prompt should start")
        {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt.id().to_string(),
            crate::session::PromptSubmissionOutcome::Queued { .. } => {
                panic!("remote prompt should start")
            }
        };
        let (binding, provider_run_id, output_event, _) =
            actual_worker_output_then_completion(session.id(), agent.id(), &prompt_id);
        let crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            provider_run: Some(worker_run),
            ..
        } = &output_event
        else {
            panic!("the worker projects its run");
        };
        let successor_event = |session_id: &str, run_id: &str| {
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: session_id.to_string(),
                home_agent_id: agent.id().to_string(),
                provider_run_id: run_id.to_string(),
                provider_run: Some(worker_run.clone().projected_for_home_agent_with_id(
                    run_id.to_string(),
                    session_id.to_string(),
                    agent.id().to_string(),
                )),
                prompts: Vec::new(),
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: Vec::new(),
                claimed_steer_prompt_ids: Vec::new(),
            }
        };
        let bound = crate::agent::RemoteAgentBinding {
            active_worker_provider_run_id: Some(provider_run_id.clone()),
            ..binding
        };
        app.agents
            .bind_remote_execution(agent.id(), bound.clone())
            .expect("agent should bind to the worker");
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            &prompt_id,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(provider_run_id.clone()),
            None,
        )
        .expect("delivery metadata should persist");
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let rebind = |previous: &str, event: &crate::transport::relay_peer::RelayPeerEvent| {
            runtime
                .rebind_remote_prompt_to_successor_run(
                    session.id(),
                    agent.id(),
                    &bound,
                    previous,
                    event,
                )
                .expect("rebind should not error")
        };

        assert_eq!(
            rebind(
                &provider_run_id,
                &successor_event("other-session", "run-next")
            ),
            None,
            "a reply about another session is not followed"
        );
        assert_eq!(
            rebind(
                &provider_run_id,
                &successor_event(session.id(), &provider_run_id)
            ),
            None,
            "the run the home already follows is not a successor"
        );
        assert_eq!(
            rebind("some-older-run", &successor_event(session.id(), "run-next")),
            None,
            "only the run the delivered prompt is bound to may hand over"
        );
        assert_eq!(
            rebind(&provider_run_id, &successor_event(session.id(), "run-next")),
            Some("run-next".to_string())
        );
        let agent_binding = runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .unwrap()
            .remote_execution()
            .cloned()
            .unwrap();
        assert_eq!(
            agent_binding.active_worker_provider_run_id.as_deref(),
            Some("run-next")
        );
        let session_now = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        let delivered_on = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session_now, agent.id())
            .and_then(|prompt| {
                prompt
                    .durable_delivery_provider_run_id()
                    .map(str::to_string)
            });
        assert_eq!(delivered_on.as_deref(), Some("run-next"));
        assert_eq!(
            rebind(
                &provider_run_id,
                &successor_event(session.id(), "run-again")
            ),
            None,
            "the old run no longer owns the binding"
        );

        // A successor that fails during its first drain arrives already ended: follow it only with
        // the completion it ended with.
        let ended_event =
            |completions: Vec<crate::transport::relay_peer::RelayProjectedCompletion>| {
                let crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                    home_session_id,
                    home_agent_id,
                    provider_run_id,
                    provider_run: Some(run),
                    ..
                } = successor_event(session.id(), "run-final")
                else {
                    unreachable!()
                };
                let mut run = run;
                run.mark_ended();
                crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                    home_session_id,
                    home_agent_id,
                    provider_run_id,
                    provider_run: Some(run),
                    prompts: Vec::new(),
                    output_chunks: Vec::new(),
                    notices: Vec::new(),
                    completions,
                    claimed_steer_prompt_ids: Vec::new(),
                }
            };
        assert_eq!(
            rebind("run-next", &ended_event(Vec::new())),
            None,
            "an ended successor without its completion is not followed"
        );
        assert_eq!(
            rebind(
                "run-next",
                &ended_event(vec![
                    crate::transport::relay_peer::RelayProjectedCompletion {
                        model_usage: Vec::new(),
                        background_notifications: Vec::new(),
                        failure: None,
                        message_id: "completion-final".to_string(),
                        completed_at_ms: 1,
                        home_prompt_id: Some(prompt_id.clone()),
                        provider_termination: None,
                    }
                ])
            ),
            Some("run-final".to_string())
        );
    }

    #[tokio::test]
    async fn delivered_remote_prompt_uses_durable_run_for_live_projection_drain() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-live-recovery",
                "worktree-live-recovery",
            ))
            .expect("session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-live-recovery",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let prompt = crate::session::PromptQueueItem::new(
            "prompt-live-recovery",
            attachment.id(),
            agent.id(),
            "remote prompt",
            crate::session::PromptStatus::Queued,
        );
        let prompt_id = match app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("remote prompt should start")
        {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt.id().to_string(),
            crate::session::PromptSubmissionOutcome::Queued { .. } => {
                panic!("remote prompt should start")
            }
        };
        let (binding, provider_run_id, output_event, completion_event) =
            actual_worker_output_then_completion(session.id(), agent.id(), &prompt_id);
        let crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            provider_run,
            output_chunks,
            notices,
            completions,
            ..
        } = &output_event;
        assert!(provider_run.is_some(), "worker status should project");
        assert_eq!(output_chunks.len(), 1);
        assert_eq!(
            notices,
            &[crate::transport::relay_peer::RelayProjectedNotice::status(
                "LIVE_RECOVERY_NOTICE_ONCE",
            )]
        );
        assert!(completions.is_empty());
        let crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
            output_chunks,
            notices,
            completions,
            ..
        } = &completion_event;
        assert!(
            output_chunks.is_empty(),
            "worker output must be deduplicated"
        );
        assert!(notices.is_empty(), "worker notice must be consumed once");
        assert_eq!(completions.len(), 1);
        assert_eq!(
            completions[0].home_prompt_id.as_deref(),
            Some(prompt_id.as_str())
        );
        app.agents
            .bind_remote_execution(agent.id(), binding.clone())
            .expect("agent should bind to the worker projection source");
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            &prompt_id,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(provider_run_id.clone()),
            None,
        )
        .expect("delivery metadata should persist");

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let (drain_binding, drain_provider_run_id) = runtime
            .remote_prompt_projection_drain_target(session.id(), agent.id())
            .expect("live drain must recover the durable delivered worker run");

        assert_eq!(drain_binding, binding);
        assert_eq!(drain_provider_run_id, provider_run_id);
        let mismatched_prompt = completed_worker_projection(
            session.id(),
            agent.id(),
            &provider_run_id,
            "other-home-prompt",
        );
        assert_eq!(
            runtime
                .recover_remote_prompt_run_binding_from_projection(
                    session.id(),
                    agent.id(),
                    &binding,
                    &provider_run_id,
                    &mismatched_prompt,
                )
                .expect("mismatched prompt projection should be rejected safely"),
            RemotePromptRunBindingRecovery::Rejected,
        );
        let stale_run =
            completed_worker_projection(session.id(), agent.id(), "provider-run-stale", &prompt_id);
        assert_eq!(
            runtime
                .recover_remote_prompt_run_binding_from_projection(
                    session.id(),
                    agent.id(),
                    &binding,
                    &provider_run_id,
                    &stale_run,
                )
                .expect("stale run projection should be rejected safely"),
            RemotePromptRunBindingRecovery::Rejected,
        );
        assert_eq!(
            runtime
                .recover_remote_prompt_run_binding_from_projection(
                    session.id(),
                    agent.id(),
                    &binding,
                    &provider_run_id,
                    &output_event,
                )
                .expect("output-only worker projection should recover the binding"),
            RemotePromptRunBindingRecovery::Recovered,
        );
        runtime
            .project_remote_runtime_projection_event(
                crate::runtime::relay_peer_authority::test_projection_authority(
                    "worker-kernel-live-recovery",
                ),
                output_event,
            )
            .await
            .expect("output-only worker projection should reach the home session");
        let first_output = runtime
            .owned
            .terminal_stream
            .drain_output_records(session.id(), attachment.id());
        assert_eq!(
            first_output
                .iter()
                .filter(|record| record.bytes == b"LIVE_RECOVERY_OUTPUT_ONCE")
                .count(),
            1
        );
        let first_notices = runtime
            .owned
            .terminal_stream
            .drain_notice_records(session.id(), attachment.id());
        assert_eq!(
            first_notices
                .iter()
                .filter(|record| record.message == "LIVE_RECOVERY_NOTICE_ONCE")
                .count(),
            1
        );
        let projected_provider_run_id = crate::provider::projected_leased_provider_run_id(
            &binding.leased_agent_id,
            &provider_run_id,
        );
        assert!(runtime
            .owned
            .provider_run_projection
            .get(&projected_provider_run_id)
            .is_some());
        assert!(runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(
                &runtime
                    .owned
                    .session_store
                    .get_session(session.id())
                    .expect("home session should remain available"),
                agent.id(),
            )
            .is_some());

        runtime
            .owned
            .agent_store
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    execution_lease_id: "lease-other".to_string(),
                    leased_agent_id: "leased-agent-other".to_string(),
                    ..binding.clone()
                },
            )
            .expect("test should replace the current lease binding");
        assert_eq!(
            runtime
                .recover_remote_prompt_run_binding_from_projection(
                    session.id(),
                    agent.id(),
                    &binding,
                    &provider_run_id,
                    &completion_event,
                )
                .expect("other lease projection should be rejected safely"),
            RemotePromptRunBindingRecovery::Rejected,
        );
        runtime
            .owned
            .agent_store
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    active_worker_provider_run_id: Some(provider_run_id.clone()),
                    ..binding.clone()
                },
            )
            .expect("test should restore the recovered worker binding");

        runtime
            .project_remote_runtime_projection_event(
                crate::runtime::relay_peer_authority::test_projection_authority(
                    "worker-kernel-live-recovery",
                ),
                completion_event,
            )
            .await
            .expect("worker completion should settle the home prompt");
        assert!(runtime
            .owned
            .terminal_stream
            .drain_output_records(session.id(), attachment.id())
            .is_empty());
        assert!(runtime
            .owned
            .terminal_stream
            .drain_notice_records(session.id(), attachment.id())
            .is_empty());
        assert!(runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(
                &runtime
                    .owned
                    .session_store
                    .get_session(session.id())
                    .expect("home session should remain available"),
                agent.id(),
            )
            .is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn home_shows_the_replacement_run_cases() {
        // A worker provider login retires the run the home still names and finishes the retained
        // prompt on a replacement run: the home must show that run's output and one completion.
        {
            eprintln!("case: home_shows_the_replacement_run_after_worker_provider_login_recovery");
            home_shows_the_replacement_run(false).await;
            // The replacement may exit before the home's first drain; its output, termination and
            // completion must still reach the home through the retired run id the home asks about.
        }
        {
            eprintln!("case: home_shows_an_already_ended_replacement_run_after_worker_provider_login_recovery");
            home_shows_the_replacement_run(true).await;
        }
    }

    async fn home_shows_the_replacement_run(replacement_ended: bool) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let mut home_config = crate::config::DaemonConfig::for_tests();
        home_config.relay_url = Some(relay_url);
        home_config.relay_token = Some("login-recovery-home-token".to_string());
        home_config.relay_request_timeout_ms = 3_000;
        let home_public_key = home_config.relay_public_key.clone();
        let worker_config = crate::config::DaemonConfig::for_tests();
        let (worker_public_key, worker_private_key) = (
            worker_config.relay_public_key.clone(),
            worker_config.relay_private_key.clone(),
        );
        let (worker_id, worker_machine_id) = ("worker-login-recovery", "machine-login-recovery");
        let mut app = crate::test_support::bootstrap_authenticated_app(home_config)
            .expect("home app should bootstrap with authenticated Codex test profiles");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-login-recovery",
                "worktree-login-recovery",
            ))
            .expect("home session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-login-recovery",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("home attachment should be created");
        let prompt = crate::session::PromptQueueItem::new(
            "prompt-login-recovery",
            attachment.id(),
            agent.id(),
            "remote prompt",
            crate::session::PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("remote prompt should start")
        else {
            panic!("remote prompt should start");
        };
        let prompt_id = prompt.id().to_string();
        let worker =
            worker_after_login_recovery(session.id(), agent.id(), &prompt_id, replacement_ended);
        let binding = crate::agent::RemoteAgentBinding {
            worker_kernel_id: worker_id.to_string(),
            worker_machine_id: worker_machine_id.to_string(),
            execution_lease_id: "lease-login-recovery".to_string(),
            leased_agent_id: worker.leased_agent_id.clone(),
            active_worker_provider_run_id: Some(worker.retired_run_id.clone()),
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        };
        app.agents
            .bind_remote_execution(agent.id(), binding)
            .expect("home agent should bind to the worker");
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            &prompt_id,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(worker.retired_run_id.clone()),
            None,
        )
        .expect("delivery metadata should persist");
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let (session_id, agent_id) = (session.id().to_string(), agent.id().to_string());

        let drain = {
            let runtime = runtime.clone();
            let (session_id, agent_id) = (session_id.clone(), agent_id.clone());
            tokio::spawn(async move {
                runtime
                    .drain_remote_prompt_projection_once(&session_id, &agent_id)
                    .await
            })
        };
        let drain_request = receive_fake_worker_peer_request(
            &listener,
            worker_id,
            worker_machine_id,
            &worker_public_key,
            &worker_private_key,
            None,
        )
        .await;
        // The home still asks about the run it knew when the worker retired it.
        assert!(matches!(
            &drain_request.request,
            RelayPeerRequest::DrainLeasedRuntimeProjection {
                leased_agent_id,
                provider_run_id,
                ..
            } if leased_agent_id == &worker.leased_agent_id
                && provider_run_id == &worker.retired_run_id
        ));
        let mut worker_app = worker.app;
        let (_, event) = crate::app::RemoteLeaseRuntime::new(&mut worker_app)
            .drain_leased_runtime_projection_with_recovery(
                &worker.leased_agent_id,
                &worker.retired_run_id,
                false,
                true,
            )
            .expect("worker drain should succeed")
            .expect("worker should project the replacement run");
        send_fake_worker_peer_response(
            drain_request,
            worker_id,
            &worker_private_key,
            &home_public_key,
            RelayPeerResponse::LeasedRuntimeProjectionDrained {
                event: Some(event),
                projection_sequence: None,
            },
        )
        .await;
        let observation_request = receive_fake_worker_peer_request(
            &listener,
            worker_id,
            worker_machine_id,
            &worker_public_key,
            &worker_private_key,
            None,
        )
        .await;
        let RelayPeerRequest::ObserveLeasedGitAfter {
            provider_run_id: observed_run_id,
            ..
        } = &observation_request.request
        else {
            panic!("the completion should observe the worker's git state");
        };
        let observed_run_id = observed_run_id.clone();
        send_fake_worker_peer_response(
            observation_request,
            worker_id,
            &worker_private_key,
            &home_public_key,
            RelayPeerResponse::LeasedGitObserved {
                provider_run_id: observed_run_id.clone(),
                git_observations: Vec::new(),
                workspace_live_sync_change: None,
            },
        )
        .await;
        assert!(drain.await.unwrap().unwrap());

        assert_eq!(observed_run_id, worker.replacement_run_id);
        let output = runtime
            .owned
            .terminal_stream
            .drain_output_records(&session_id, attachment.id());
        assert_eq!(
            output
                .iter()
                .filter(|record| record.bytes == b"AFTER_LOGIN_OUTPUT_ONCE")
                .count(),
            1,
            "the replacement run's output must reach the home once"
        );
        let watch_result = {
            let mut app = runtime.app.lock().await;
            crate::runtime_transport::watch_subscription_state(
                &mut app,
                &session_id,
                attachment.id(),
                false,
                None,
                0,
            )
        };
        let crate::runtime_transport::WatchResult::Ok { completions, .. } = watch_result else {
            panic!("home subscription should remain available");
        };
        assert_eq!(
            completions.len(),
            1,
            "the home must settle the turn with exactly one completion"
        );
        assert_eq!(
            completions[0].provider_run_id,
            crate::provider::projected_leased_provider_run_id(
                &worker.leased_agent_id,
                &worker.replacement_run_id
            )
        );
        assert!(runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(
                &runtime
                    .owned
                    .session_store
                    .get_session(&session_id)
                    .expect("home session should remain available"),
                &agent_id,
            )
            .is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row2076_missing_active_worker_run_binding_follows_successor_run_and_settles_prompt() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let mut home_config = crate::config::DaemonConfig::for_tests();
        home_config.relay_url = Some(relay_url);
        home_config.relay_token = Some("row2076-recovery-token".to_string());
        home_config.relay_request_timeout_ms = 3_000;
        let home_public_key = home_config.relay_public_key.clone();
        let worker_config = crate::config::DaemonConfig::for_tests();
        let (worker_public_key, worker_private_key) = (
            worker_config.relay_public_key.clone(),
            worker_config.relay_private_key.clone(),
        );
        let (worker_id, worker_machine_id) =
            ("worker-row2076-recovery", "machine-row2076-recovery");
        let mut app = crate::test_support::bootstrap_authenticated_app(home_config)
            .expect("home app should bootstrap");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-row2076-recovery",
                "worktree-row2076-recovery",
            ))
            .expect("home session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-row2076-recovery",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("home attachment should be created");
        let prompt = crate::session::PromptQueueItem::new(
            "prompt-row2076-recovery",
            attachment.id(),
            agent.id(),
            "remote prompt after restart",
            crate::session::PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("remote prompt should start")
        else {
            panic!("remote prompt should start");
        };
        let prompt_id = prompt.id().to_string();
        let worker = worker_after_login_recovery(session.id(), agent.id(), &prompt_id, false);
        // Home has durable delivery on the retired run, but active_worker_provider_run_id is None
        // (e.g. after a home restart or binding refresh), triggering recover_missing_run_binding.
        let binding = crate::agent::RemoteAgentBinding {
            worker_kernel_id: worker_id.to_string(),
            worker_machine_id: worker_machine_id.to_string(),
            execution_lease_id: "lease-login-recovery".to_string(),
            leased_agent_id: worker.leased_agent_id.clone(),
            active_worker_provider_run_id: None,
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        };
        app.agents
            .bind_remote_execution(agent.id(), binding.clone())
            .expect("home agent should bind to the worker");
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            &prompt_id,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(worker.retired_run_id.clone()),
            None,
        )
        .expect("delivery metadata should persist");
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let (session_id, agent_id) = (session.id().to_string(), agent.id().to_string());

        // Negative check: a successor completion for a different home prompt must NOT rebind.
        let wrong_prompt_event = completed_worker_projection(
            &session_id,
            &agent_id,
            &worker.replacement_run_id,
            "other-home-prompt",
        );
        assert_eq!(
            runtime
                .rebind_remote_prompt_to_successor_run(
                    &session_id,
                    &agent_id,
                    &binding,
                    &worker.retired_run_id,
                    &wrong_prompt_event,
                )
                .expect("mismatched prompt completion should not error"),
            None,
            "a completion for another prompt must not rebind a missing active run binding"
        );

        let drain = {
            let runtime = runtime.clone();
            let (session_id, agent_id) = (session_id.clone(), agent_id.clone());
            tokio::spawn(async move {
                runtime
                    .drain_remote_prompt_projection_once(&session_id, &agent_id)
                    .await
            })
        };
        let drain_request = receive_fake_worker_peer_request(
            &listener,
            worker_id,
            worker_machine_id,
            &worker_public_key,
            &worker_private_key,
            None,
        )
        .await;
        assert!(matches!(
            &drain_request.request,
            RelayPeerRequest::DrainLeasedRuntimeProjection {
                leased_agent_id,
                provider_run_id,
                ..
            } if leased_agent_id == &worker.leased_agent_id
                && provider_run_id == &worker.retired_run_id
        ));
        let mut worker_app = worker.app;
        let (_, event) = crate::app::RemoteLeaseRuntime::new(&mut worker_app)
            .drain_leased_runtime_projection_with_recovery(
                &worker.leased_agent_id,
                &worker.retired_run_id,
                false,
                true,
            )
            .expect("worker drain should succeed")
            .expect("worker should project the replacement run");
        send_fake_worker_peer_response(
            drain_request,
            worker_id,
            &worker_private_key,
            &home_public_key,
            RelayPeerResponse::LeasedRuntimeProjectionDrained {
                event: Some(event),
                projection_sequence: None,
            },
        )
        .await;
        tokio::pin!(drain);
        let drain_result = tokio::select! {
            result = &mut drain => result.unwrap(),
            observation_request = receive_fake_worker_peer_request(
                &listener,
                worker_id,
                worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                None,
            ) => {
                send_fake_worker_peer_response(
                    observation_request,
                    worker_id,
                    &worker_private_key,
                    &home_public_key,
                    RelayPeerResponse::LeasedGitObserved {
                        provider_run_id: worker.replacement_run_id.clone(),
                        git_observations: Vec::new(),
                        workspace_live_sync_change: None,
                    },
                )
                .await;
                drain.await.unwrap()
            }
        };
        assert!(drain_result
            .expect("drain with missing active_worker_provider_run_id must follow successor run"),);
        let output = runtime
            .owned
            .terminal_stream
            .drain_output_records(&session_id, attachment.id());
        assert_eq!(
            output
                .iter()
                .filter(|record| record.bytes == b"AFTER_LOGIN_OUTPUT_ONCE")
                .count(),
            1,
            "the replacement run's output must reach home once"
        );
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(
                    &runtime
                        .owned
                        .session_store
                        .get_session(&session_id)
                        .expect("home session should remain available"),
                    &agent_id,
                )
                .is_none(),
            "home prompt must settle instead of staying on Writing"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn row2076_completed_receipt_reconciliation_follows_successor_run_and_settles_prompt() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let mut home_config = crate::config::DaemonConfig::for_tests();
        home_config.relay_url = Some(relay_url);
        home_config.relay_token = Some("row2076-receipt-token".to_string());
        home_config.relay_request_timeout_ms = 3_000;
        let home_public_key = home_config.relay_public_key.clone();
        let worker_config = crate::config::DaemonConfig::for_tests();
        let (worker_public_key, worker_private_key) = (
            worker_config.relay_public_key.clone(),
            worker_config.relay_private_key.clone(),
        );
        let (worker_id, worker_machine_id) = ("worker-row2076-receipt", "machine-row2076-receipt");
        let mut app = crate::test_support::bootstrap_authenticated_app(home_config)
            .expect("home app should bootstrap");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-row2076-receipt",
                "worktree-row2076-receipt",
            ))
            .expect("home session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-row2076-receipt",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("home attachment should be created");
        let prompt = crate::session::PromptQueueItem::new(
            "prompt-row2076-receipt",
            attachment.id(),
            agent.id(),
            "remote prompt whose ack was lost before relaunch",
            crate::session::PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("remote prompt should start")
        else {
            panic!("remote prompt should start");
        };
        let prompt_id = prompt.id().to_string();
        let worker = worker_after_login_recovery(session.id(), agent.id(), &prompt_id, false);
        let leased_info = worker
            .app
            .leased_agents
            .get(&worker.leased_agent_id)
            .expect("worker leased agent should exist")
            .clone();
        let backing_prompt_id = worker
            .app
            .completed_git_turn_snapshot_store()
            .latest_projection_for_agent(
                &leased_info.backing_session_id,
                &leased_info.backing_agent_id,
            )
            .map(|turn| turn.prompt_id);
        let binding = crate::agent::RemoteAgentBinding {
            worker_kernel_id: worker_id.to_string(),
            worker_machine_id: worker_machine_id.to_string(),
            execution_lease_id: leased_info.lease_id.clone(),
            leased_agent_id: worker.leased_agent_id.clone(),
            active_worker_provider_run_id: None,
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        };
        app.agents
            .bind_remote_execution(agent.id(), binding)
            .expect("home agent should bind to the worker");
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            &prompt_id,
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            None,
            None,
        )
        .expect("dispatching state should persist");
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let dispatch = crate::app::KernelRemotePromptDispatch {
            session_id: session.id().to_string(),
            agent_id: agent.id().to_string(),
            prompt_id: prompt_id.clone(),
            worker_kernel_id: worker_id.to_string(),
            leased_agent_id: worker.leased_agent_id.clone(),
            relay_url: None,
            relay_token: None,
            source_attachment_id: attachment.id().to_string(),
            prompt: "remote prompt whose ack was lost before relaunch".to_string(),
            hidden_system_context: String::new(),
            attachments: Vec::new(),
            workspace_live_sync_mode: None,
            prompt_origin: crate::session::PromptOrigin::Chariox,
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            workflow_context: None,
        };
        let mut worker_app = worker.app;
        // Record the real worker admission receipt naming the retired run (as submit_relay_leased_prompt does).
        worker_app
            .worker_prompt_receipts
            .persist(
                crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptRecord {
                    leased_agent_id: worker.leased_agent_id.clone(),
                    receipt: crate::durable_state::worker_prompt_receipts::WorkerPromptReceipt {
                        home_prompt_id: prompt_id.clone(),
                        worker_provider_run_id: Some(worker.retired_run_id.clone()),
                        execution_lease_id: leased_info.lease_id.clone(),
                        phase: crate::durable_state::worker_prompt_receipts::WorkerPromptReceiptPhase::Accepted,
                    },
                    caller: None,
                    backing_prompt_id,
                },
            )
            .expect("worker receipt should persist");
        // Worker has already completed on the replacement run; first drain clears active_home_prompt_id
        // and leaves replayable_completion so the worker's receipt reports Completed on retired_run_id.
        let (_, _) = crate::app::RemoteLeaseRuntime::new(&mut worker_app)
            .drain_leased_runtime_projection_with_recovery(
                &worker.leased_agent_id,
                &worker.retired_run_id,
                false,
                true,
            )
            .expect("initial worker drain should succeed")
            .expect("worker should produce completion replay");
        let worker_receipt = crate::app::RemoteLeaseRuntime::new(&mut worker_app)
            .leased_prompt_receipt(&worker.leased_agent_id, &prompt_id)
            .expect("receipt query should succeed")
            .expect("worker must have a completed receipt");
        assert_eq!(
            worker_receipt.phase,
            crate::transport::relay_peer::LeasedPromptReceiptPhase::Completed
        );
        assert_eq!(worker_receipt.worker_provider_run_id, worker.retired_run_id);

        let reconcile = {
            let runtime = runtime.clone();
            let dispatch = dispatch.clone();
            tokio::spawn(async move {
                runtime
                    .reconcile_remote_prompt_worker_receipt(&dispatch)
                    .await
            })
        };
        let receipt_req = receive_fake_worker_peer_request(
            &listener,
            worker_id,
            worker_machine_id,
            &worker_public_key,
            &worker_private_key,
            None,
        )
        .await;
        send_fake_worker_peer_response(
            receipt_req,
            worker_id,
            &worker_private_key,
            &home_public_key,
            RelayPeerResponse::LeasedPromptReceiptQueried {
                receipt: Some(worker_receipt),
            },
        )
        .await;

        let drain_req = receive_fake_worker_peer_request(
            &listener,
            worker_id,
            worker_machine_id,
            &worker_public_key,
            &worker_private_key,
            None,
        )
        .await;
        let (_, replay_event) = crate::app::RemoteLeaseRuntime::new(&mut worker_app)
            .drain_leased_runtime_projection_with_recovery(
                &worker.leased_agent_id,
                &worker.retired_run_id,
                false,
                true,
            )
            .expect("worker replay drain should succeed")
            .expect("worker should replay completion on replacement run");
        send_fake_worker_peer_response(
            drain_req,
            worker_id,
            &worker_private_key,
            &home_public_key,
            RelayPeerResponse::LeasedRuntimeProjectionDrained {
                event: Some(replay_event),
                projection_sequence: None,
            },
        )
        .await;

        tokio::pin!(reconcile);
        let reconcile_result = tokio::select! {
            result = &mut reconcile => result.unwrap(),
            obs_req = receive_fake_worker_peer_request(
                &listener,
                worker_id,
                worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                None,
            ) => {
                send_fake_worker_peer_response(
                    obs_req,
                    worker_id,
                    &worker_private_key,
                    &home_public_key,
                    RelayPeerResponse::LeasedGitObserved {
                        provider_run_id: worker.replacement_run_id.clone(),
                        git_observations: Vec::new(),
                        workspace_live_sync_change: None,
                    },
                )
                .await;
                reconcile.await.unwrap()
            }
        };

        let ended_on = reconcile_result
            .expect("reconciliation must follow the completed receipt to its successor run");
        assert_eq!(ended_on, worker.replacement_run_id);
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(
                    &runtime
                        .owned
                        .session_store
                        .get_session(session.id())
                        .expect("home session should remain available"),
                    agent.id(),
                )
                .is_none(),
            "home prompt must settle after reconciling the successor completion"
        );
    }

    #[tokio::test]
    async fn settlement_projection_order_remote_completion_publishes_bound_idle_snapshot_after_completion_event(
    ) {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-settlement-projection-order-remote",
                "worktree-settlement-projection-order-remote",
            ))
            .expect("session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-settlement-projection-order-remote",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let prompt = crate::session::PromptQueueItem::new(
            "prompt-settlement-projection-order-remote",
            attachment.id(),
            agent.id(),
            "remote prompt",
            crate::session::PromptStatus::Queued,
        );
        let prompt_id = match app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .expect("remote prompt should start")
        {
            crate::session::PromptSubmissionOutcome::Started { prompt } => prompt.id().to_string(),
            crate::session::PromptSubmissionOutcome::Queued { .. } => {
                panic!("remote prompt should start")
            }
        };
        let (binding, provider_run_id, output_event, completion_event) =
            actual_worker_output_then_completion(session.id(), agent.id(), &prompt_id);
        let home_binding = crate::agent::RemoteAgentBinding {
            active_worker_provider_run_id: Some(provider_run_id.clone()),
            ..binding.clone()
        };
        app.agents
            .bind_remote_execution(agent.id(), home_binding)
            .expect("home agent should bind to the worker projection source");
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            &prompt_id,
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(provider_run_id.clone()),
            None,
        )
        .expect("delivery metadata should persist");

        // This is a real run binding for flow-control, not a manually inserted active turn. The
        // run is ended only after the pre-completion snapshot so the public watch cannot invoke a
        // second local PTY settlement while the worker completion is being projected.
        let request = crate::provider::LaunchProviderRequest::new(
            session.id(),
            "managed-dev-stub",
            "managed-dev-stub",
            "default",
            "test-model",
        )
        .with_agent_id(agent.id());
        let home_provider_run_id = crate::provider::projected_leased_provider_run_id(
            &binding.leased_agent_id,
            &provider_run_id,
        );
        let mut home_run = crate::provider::RuntimeProviderRun::new(
            &home_provider_run_id,
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::External,
                process_label: "remote-worker-settlement-projection-order".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: std::collections::BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        home_run.mark_running();
        app.providers_mut().insert_run_for_test(home_run.clone());
        app.sessions_mut()
            .set_active_provider_run(session.id(), Some(home_provider_run_id.clone()))
            .expect("home run should be selected for the pre-completion snapshot");
        app.update_provider_run_projection(home_run.clone());
        crate::transport::flow_control::note_prompt_started(&mut app, &home_provider_run_id);

        let initial_snapshot =
            crate::runtime::projection::SessionSnapshotProjection::from_daemon_app(
                &mut app,
                session.id(),
                0,
            )
            .expect("public pre-completion snapshot should be available");
        let initial_activity = initial_snapshot
            .agent_activity
            .get(agent.id())
            .expect("agent activity should be present before remote output");
        assert_eq!(
            initial_activity.status,
            crate::runtime::projection::AgentRuntimeStatus::Working
        );
        assert!(initial_activity.busy);
        assert_eq!(initial_activity.active_prompt_count, 1);
        assert!(initial_activity.active_turn.is_some());

        let mut ended_home_run = home_run;
        ended_home_run.mark_ended();
        app.providers_mut()
            .insert_run_for_test(ended_home_run.clone());
        app.update_provider_run_projection(ended_home_run);

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        runtime
            .project_remote_runtime_projection_event(
                crate::runtime::relay_peer_authority::test_projection_authority(
                    "worker-kernel-live-recovery",
                ),
                output_event,
            )
            .await
            .expect("worker output projection should reach the home session");
        let output_records = runtime
            .owned
            .terminal_stream
            .drain_output_records(session.id(), attachment.id());
        assert_eq!(
            output_records
                .iter()
                .filter(|record| record.bytes == b"LIVE_RECOVERY_OUTPUT_ONCE")
                .count(),
            1,
            "the remote callback must deliver the worker output before completion"
        );
        let output_snapshot = {
            let mut app = runtime.app.lock().await;
            crate::runtime::projection::SessionSnapshotProjection::from_daemon_app(
                &mut app,
                session.id(),
                0,
            )
            .expect("public output snapshot should be available")
        };
        let output_activity = output_snapshot
            .agent_activity
            .get(agent.id())
            .expect("agent activity should remain present after output");
        assert_eq!(
            output_activity.status,
            crate::runtime::projection::AgentRuntimeStatus::Working,
            "a completion projection must not publish idle before its completion callback"
        );
        assert!(output_activity.busy);
        assert_eq!(output_activity.active_prompt_count, 1);
        assert!(output_activity.active_turn.is_some());
        let projection_before_completion = runtime.owned.session_projection.change_sequence();

        runtime
            .project_remote_runtime_projection_event(
                crate::runtime::relay_peer_authority::test_projection_authority(
                    "worker-kernel-live-recovery",
                ),
                completion_event,
            )
            .await
            .expect("worker completion projection should settle the home prompt");
        assert!(
            runtime.owned.session_projection.change_sequence() > projection_before_completion,
            "remote completion must invalidate the public session projection"
        );

        // This is the same public watch boundary used by the transport loop: completion records
        // are drained before the activity snapshot is projected. Requiring both in this result
        // catches an idle snapshot emitted before the completion event, not only eventual idle.
        let watch_result = {
            let mut app = runtime.app.lock().await;
            crate::runtime_transport::watch_subscription_state(
                &mut app,
                session.id(),
                attachment.id(),
                true,
                Some(output_snapshot.clone()),
                0,
            )
        };
        let crate::runtime_transport::WatchResult::Ok {
            records,
            completions,
            workflow_run_updates,
            snapshot,
            ..
        } = watch_result
        else {
            panic!("remote settlement subscription should remain available");
        };
        assert!(records.is_empty(), "remote output was already observed");
        assert!(
            workflow_run_updates.is_empty(),
            "the non-workflow settlement should not select a workflow-run event instead of the public activity/snapshot path"
        );
        assert_eq!(
            completions.len(),
            1,
            "the worker completion callback must expose exactly one public completion"
        );
        assert_eq!(
            completions[0].provider_run_id,
            crate::provider::projected_leased_provider_run_id(
                &binding.leased_agent_id,
                &provider_run_id
            )
        );
        assert_eq!(
            completions[0].agent_id.as_deref(),
            Some(agent.id()),
            "the completion event must retain the remote run's home agent binding"
        );
        let settled_snapshot = snapshot
            .as_ref()
            .clone()
            .expect("remote settlement should carry a changed public snapshot");
        let settled_activity = settled_snapshot
            .agent_activity
            .get(agent.id())
            .expect("settled public snapshot should include the remote agent");
        assert_eq!(
            settled_activity.status,
            crate::runtime::projection::AgentRuntimeStatus::Idle
        );
        assert!(!settled_activity.busy);
        assert_eq!(settled_activity.active_prompt_count, 0);
        assert!(settled_activity.active_turn.is_none());
        // The public subscription emits a narrow activity delta when the session permits one.
        // Otherwise its actual transport loop falls back to the snapshot payload above. Check
        // the same selection boundary without manufacturing a fallback event in this test.
        match crate::transport::kernel_protocol::agent_activity_changed_event(
            &settled_snapshot,
            Some(&output_snapshot),
        ) {
            Some(crate::transport::kernel_protocol::KernelEvent::AgentActivityChanged {
                agent_activity,
                ..
            }) => {
                let activity = agent_activity
                    .get(agent.id())
                    .expect("idle event should include the settled remote agent");
                assert_eq!(
                    activity.status,
                    crate::runtime::projection::AgentRuntimeStatus::Idle
                );
                assert!(!activity.busy);
                assert_eq!(activity.active_prompt_count, 0);
                assert!(activity.active_turn.is_none());
            }
            Some(event) => panic!("unexpected public remote settlement event: {event:?}"),
            None => {
                assert!(
                    crate::transport::kernel_protocol::provider_run_changed_event(
                        &settled_snapshot,
                        Some(&output_snapshot),
                    )
                    .is_none(),
                    "the public transport must use the full snapshot when no activity delta applies"
                );
                assert!(
                    crate::transport::kernel_protocol::session_metadata_changed_event(
                        &settled_snapshot,
                        Some(&output_snapshot),
                    )
                    .is_none(),
                    "the public transport must use the full snapshot when no metadata delta applies"
                );
                assert!(
                    crate::transport::kernel_protocol::runtime_interactions_changed_event(
                        &settled_snapshot,
                        Some(&output_snapshot),
                    )
                    .is_none(),
                    "the public transport must use the full snapshot when no interaction delta applies"
                );
                assert!(
                    crate::transport::kernel_protocol::workflow_run_updated_events(
                        &settled_snapshot,
                        Some(&output_snapshot),
                    )
                    .is_empty()
                        && !crate::transport::kernel_protocol::workflow_run_only_changed(
                            &settled_snapshot,
                            Some(&output_snapshot),
                        ),
                    "the public transport must use the full snapshot when no narrow projection applies"
                );
                let fallback_activity = settled_snapshot
                    .agent_activity
                    .get(agent.id())
                    .expect("full snapshot fallback should include the settled remote agent");
                assert_eq!(
                    fallback_activity.status,
                    crate::runtime::projection::AgentRuntimeStatus::Idle
                );
                assert!(!fallback_activity.busy);
                assert_eq!(fallback_activity.active_prompt_count, 0);
                assert!(fallback_activity.active_turn.is_none());
            }
        }
    }

    #[test]
    fn live_run_binding_recovery_never_refreshes_the_lease() {
        let missing_lease = DaemonError::ExecutionLeaseNotFound {
            lease_id: "lease-2".to_string(),
        };

        assert!(!remote_prompt_projection_error_should_refresh_binding(
            true,
            &missing_lease,
        ));
        assert!(remote_prompt_projection_error_should_refresh_binding(
            false,
            &missing_lease,
        ));
    }

    #[test]
    fn remote_prompt_projection_drain_claims_coalesce_restart_before_release() {
        let claims = Arc::new(std::sync::Mutex::new(BTreeMap::new()));
        let mut first = RemotePromptProjectionDrainClaim::try_acquire(
            Arc::clone(&claims),
            "session-1",
            "agent-1",
        )
        .expect("first drain should claim the agent");

        let other_agent = RemotePromptProjectionDrainClaim::try_acquire(
            Arc::clone(&claims),
            "session-2",
            "agent-2",
        )
        .expect("a different agent must remain independently dispatchable");

        assert!(
            RemotePromptProjectionDrainClaim::try_acquire(
                Arc::clone(&claims),
                "session-1",
                "agent-1",
            )
            .is_none(),
            "a duplicate drain must not start while the first owner is alive"
        );
        assert!(
            first.release_or_restart(),
            "the active owner must consume a start request that arrived before release"
        );
        assert!(
            !first.release_or_restart(),
            "the owner must release once no newer start request remains"
        );

        assert!(
            RemotePromptProjectionDrainClaim::try_acquire(claims, "session-1", "agent-1",)
                .is_some(),
            "an atomically released claim must allow reconnect recovery to start a new drain"
        );
        drop(other_agent);
    }

    #[test]
    fn remote_prompt_projection_transport_retry_delay_is_bounded() {
        assert_eq!(
            remote_prompt_transport_retry_delay(1),
            std::time::Duration::from_millis(250)
        );
        assert_eq!(
            remote_prompt_transport_retry_delay(2),
            std::time::Duration::from_millis(500)
        );
        assert_eq!(
            remote_prompt_transport_retry_delay(4),
            std::time::Duration::from_millis(2_000)
        );
        assert_eq!(
            remote_prompt_transport_retry_delay(100),
            std::time::Duration::from_millis(2_000)
        );
    }
}

mod dispatch_settlement {
    use super::super::super::remote_prompt_owned_state::RemotePromptDispatchSettlement;
    use super::*;

    #[tokio::test]
    async fn remote_prompt_dispatch_success_refreshes_session_projection() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-1",
                "worktree-1",
            ))
            .expect("session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-remote-dispatch-projection",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel-1".to_string(),
                    worker_machine_id: "worker-machine-1".to_string(),
                    execution_lease_id: "lease-1".to_string(),
                    leased_agent_id: "leased-agent-1".to_string(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("agent should bind to remote execution");

        let projection_store = app.session_state_projection_store();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let prompt = crate::session::PromptQueueItem::new(
            "pending:remote-dispatch-projection",
            attachment.id(),
            agent.id(),
            "remote prompt",
            crate::session::PromptStatus::Queued,
        );
        let submission = runtime
            .owned
            .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                session_id: session.id().to_string(),
                prompt,
                force_queue: false,
                refresh_projection: true,
            })
            .expect("remote prompt should submit")
            .expect("remote prompt should be handled");
        let dispatch = submission
            .remote_dispatch
            .expect("started remote prompt should dispatch");

        runtime
            .finish_remote_prompt_dispatch(dispatch, Ok("provider-run-worker-1".to_string()))
            .await
            .expect("remote prompt dispatch should settle");

        let projected = projection_store
            .get(session.id())
            .expect("session projection should remain available");
        let projected_agent = projected
            .agents()
            .iter()
            .find(|candidate| candidate.id() == agent.id())
            .expect("remote agent should remain projected");
        assert_eq!(
            projected_agent
                .remote_execution()
                .and_then(|remote| remote.active_worker_provider_run_id.as_deref()),
            Some("provider-run-worker-1"),
            "dispatch settlement must refresh the warm session projection"
        );
    }

    #[tokio::test]
    async fn remote_prompt_dispatch_failure_projects_agent_error() {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-1",
                "worktree-1",
            ))
            .expect("session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-remote-dispatch-error",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel-1".to_string(),
                    worker_machine_id: "worker-machine-1".to_string(),
                    execution_lease_id: "lease-1".to_string(),
                    leased_agent_id: "leased-agent-1".to_string(),
                    active_worker_provider_run_id: None,
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("agent should bind to remote execution");

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let prompt = crate::session::PromptQueueItem::new(
            "pending:remote-dispatch-error",
            attachment.id(),
            agent.id(),
            "remote prompt",
            crate::session::PromptStatus::Queued,
        );
        let submission = runtime
            .owned
            .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                session_id: session.id().to_string(),
                prompt,
                force_queue: false,
                refresh_projection: true,
            })
            .expect("remote prompt should submit")
            .expect("remote prompt should be handled");
        let dispatch = submission
            .remote_dispatch
            .expect("started remote prompt should dispatch");

        let result = runtime
            .finish_remote_prompt_dispatch(
                dispatch,
                Err(crate::error::DaemonError::LocalTransport {
                    operation: "submit remote prompt",
                    message: "provider rejected the prompt".to_string(),
                }),
            )
            .await;

        assert!(result.is_err(), "dispatch failure must be preserved");
        let failed_agent = runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("failed agent should remain available");
        assert_eq!(failed_agent.state(), crate::agent::AgentState::Error);
        assert!(!failed_agent.is_processing());
        {
            let mut sessions = runtime.owned.session_store.write();
            runtime
                .owned
                .agent_store
                .focus_agent(session.id(), agent.id(), &mut sessions)
                .expect("failed agent should remain focusable");
        }
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(agent.id())
                .expect("focused failed agent should remain available")
                .state(),
            crate::agent::AgentState::Error,
            "focusing or restoring a failed pane must not erase its error badge",
        );
        let snapshot = runtime
            .owned
            .session_snapshot(session.id())
            .expect("failed session should remain projectable");
        assert_eq!(
            runtime
                .agent_activity_for_session(&snapshot)
                .get(agent.id())
                .expect("failed agent activity should remain projected")
                .status,
            crate::runtime::projection::AgentRuntimeStatus::Error,
        );
        assert!(runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(
                &runtime
                    .owned
                    .session_store
                    .get_session(session.id())
                    .expect("session should remain available"),
                agent.id(),
            )
            .is_none());
    }

    #[tokio::test]
    async fn dispatch_claim_releases_to_successor_after_predecessor_ack_once() {
        const WORKER_ID: &str = "worker-claim-restart";
        const MACHINE_ID: &str = "machine-claim-restart";
        const LEASED_AGENT_ID: &str = "leased-agent-claim-restart";

        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("temporary relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let mut config = crate::config::DaemonConfig::for_tests();
        config.relay_url = Some(relay_url);
        config.relay_token = Some("claim-restart-test-token".to_string());
        config.relay_request_timeout_ms = 2_000;
        let home_public_key = config.relay_public_key.clone();
        let worker_config = crate::config::DaemonConfig::for_tests();
        let worker_private_key = worker_config.relay_private_key.clone();
        let worker_public_key = worker_config.relay_public_key.clone();

        let mut app = DaemonApp::bootstrap(config).expect("home app should bootstrap");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "claim-restart-workspace",
                "claim-restart-worktree",
            ))
            .expect("home session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "claim-restart-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("home attachment should be created");
        app.agents
            .bind_remote_execution(
                agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: WORKER_ID.to_string(),
                    worker_machine_id: MACHINE_ID.to_string(),
                    execution_lease_id: "lease-claim-restart".to_string(),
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

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let make_submission = |prompt_id: &str, prompt: &str| {
            runtime
                .owned
                .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                    session_id: session.id().to_string(),
                    prompt: crate::session::PromptQueueItem::new(
                        prompt_id,
                        attachment.id(),
                        agent.id(),
                        prompt,
                        crate::session::PromptStatus::Queued,
                    ),
                    force_queue: false,
                    refresh_projection: true,
                })
                .expect("remote prompt admission should succeed")
                .expect("remote prompt should be handled")
                .remote_dispatch
                .expect("started remote prompt should have a dispatch")
        };
        let predecessor = make_submission("home-prompt-claim-a", "predecessor prompt");
        let predecessor_id = predecessor.prompt_id.clone();
        let state_tags_runtime = runtime.clone();
        let state_tags_session_id = session.id().to_string();
        let state_tags_agent_id = agent.id().to_string();
        runtime.spawn_remote_prompt_dispatch(predecessor);

        let (predecessor_seen_tx, predecessor_seen_rx) = tokio::sync::oneshot::channel();
        let (release_predecessor_tx, release_predecessor_rx) =
            tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let (
                mut predecessor_peer,
                predecessor_request_id,
                predecessor_sender_key,
                predecessor_home_prompt_id,
                predecessor_identity,
            ) = accept_claim_test_prompt(
                &listener,
                WORKER_ID,
                MACHINE_ID,
                "claim-restart-test-token",
                &home_public_key,
                &worker_public_key,
                &worker_private_key,
                "predecessor submission",
                None,
                None,
                || "state_tags_available=false".to_string(),
            )
            .await;
            predecessor_seen_tx
                .send((
                    predecessor_home_prompt_id.clone(),
                    predecessor_identity.clone(),
                ))
                .expect("test should still await the predecessor request");
            release_predecessor_rx
                .await
                .expect("test should release the predecessor acknowledgement");
            acknowledge_claim_test_prompt(
                &mut predecessor_peer,
                predecessor_request_id,
                &predecessor_sender_key,
                WORKER_ID,
                &worker_private_key,
                &predecessor_home_prompt_id,
                LEASED_AGENT_ID,
                "predecessor prompt",
                "worker-run-claim-a",
            )
            .await;

            // The held claim now belongs to the current successor. The worker fixture follows
            // the observed wire sequence directly: submit B after acknowledging A, without
            // inventing an extra cancellation or completion for A.
            let (
                mut successor_peer,
                successor_request_id,
                successor_sender_key,
                successor_home_prompt_id,
                successor_identity,
            ) = accept_claim_test_prompt(
                &listener,
                WORKER_ID,
                MACHINE_ID,
                "claim-restart-test-token",
                &home_public_key,
                &worker_public_key,
                &worker_private_key,
                "successor submission",
                None,
                None,
                move || {
                    claim_test_successor_state_tags(
                        &state_tags_runtime,
                        &state_tags_session_id,
                        &state_tags_agent_id,
                        "successor prompt",
                    )
                },
            )
            .await;
            acknowledge_claim_test_prompt(
                &mut successor_peer,
                successor_request_id,
                &successor_sender_key,
                WORKER_ID,
                &worker_private_key,
                &successor_home_prompt_id,
                LEASED_AGENT_ID,
                "successor prompt",
                "worker-run-claim-b",
            )
            .await;
            assert_no_duplicate_claim_submission(
                &listener,
                WORKER_ID,
                MACHINE_ID,
                &worker_public_key,
                &worker_private_key,
            )
            .await;
            vec![
                (predecessor_home_prompt_id, predecessor_identity),
                (successor_home_prompt_id, successor_identity),
            ]
        });

        let (seen_predecessor_id, seen_predecessor_identity) =
            tokio::time::timeout(std::time::Duration::from_secs(2), predecessor_seen_rx)
                .await
                .expect("fake relay should receive predecessor before timeout")
                .expect("fake relay should report predecessor request");
        assert_eq!(seen_predecessor_id, predecessor_id);
        assert_eq!(
            seen_predecessor_identity,
            format!("{LEASED_AGENT_ID}\npredecessor prompt")
        );

        let cancelled = runtime
            .owned
            .cancel_active_prompt_only(session.id(), agent.id())
            .expect("predecessor should be locally cancelled");
        assert_eq!(cancelled.id(), predecessor_id);
        let successor = make_submission("home-prompt-claim-b", "successor prompt");
        let successor_id = successor.prompt_id.clone();
        assert_ne!(successor_id, predecessor_id);
        // This duplicate start only bumps the in-flight claim generation. The task
        // holding A's ACK must observe it and dispatch the now-current B exactly once.
        runtime.spawn_remote_prompt_dispatch(successor);
        release_predecessor_tx
            .send(())
            .expect("fake relay should still hold predecessor ACK");

        let requests = tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .expect("temporary relay requests should complete before timeout")
            .expect("temporary relay fixture should join");
        assert_eq!(
            requests,
            vec![
                (
                    predecessor_id,
                    format!("{LEASED_AGENT_ID}\npredecessor prompt")
                ),
                (
                    successor_id.clone(),
                    format!("{LEASED_AGENT_ID}\nsuccessor prompt")
                ),
            ],
            "predecessor and exact current successor should each be submitted once"
        );

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let session_state = runtime
                    .owned
                    .session_store
                    .get_session(session.id())
                    .expect("home session should remain available");
                if runtime
                    .owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session_state, agent.id())
                    .is_some_and(|prompt| {
                        prompt.id() == successor_id
                            && prompt.durable_delivery_phase()
                                == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
                    })
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("successor ACK should become the durable active prompt");
    }

    async fn superseded_remote_dispatch_fixture(
        rebind: bool,
    ) -> (KernelRuntimeState, crate::app::KernelRemotePromptDispatch) {
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(crate::session::CreateSessionRequest::new(
                "workspace-1",
                "worktree-1",
            ))
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-late-remote-dispatch",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let binding = crate::agent::RemoteAgentBinding {
            worker_kernel_id: "worker-a".to_string(),
            worker_machine_id: "machine-a".to_string(),
            execution_lease_id: "lease-a".to_string(),
            leased_agent_id: "leased-agent-a".to_string(),
            active_worker_provider_run_id: None,
            relay_url: None,
            relay_token: None,
            relay_peer_protocol_version: Some(
                crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
            ),
            worker_worktree_id: None,
        };
        app.agents
            .bind_remote_execution(agent.id(), binding.clone())
            .unwrap();
        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        runtime
            .ensure_managed_activity_tracking("remote-dispatch-settlement-fixture")
            .unwrap();
        let submit = |text: &str| {
            runtime
                .owned
                .submit_remote_prepared_prompt(&crate::app::KernelPreparedPromptSubmission {
                    session_id: session.id().to_string(),
                    prompt: crate::session::PromptQueueItem::new(
                        "pending-fixture",
                        attachment.id(),
                        agent.id(),
                        text,
                        crate::session::PromptStatus::Queued,
                    ),
                    force_queue: false,
                    refresh_projection: true,
                })
                .unwrap()
                .unwrap()
                .remote_dispatch
                .unwrap()
        };
        let stale_dispatch = submit("prompt A");
        runtime
            .owned
            .mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                &stale_dispatch.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                None,
                None,
            )
            .unwrap();
        let cancelled = runtime
            .owned
            .cancel_active_prompt_only(session.id(), agent.id())
            .unwrap();
        assert_eq!(cancelled.id(), stale_dispatch.prompt_id);
        let mut successor_binding = binding;
        if rebind {
            successor_binding.worker_kernel_id = "worker-b".to_string();
            successor_binding.worker_machine_id = "machine-b".to_string();
            successor_binding.execution_lease_id = "lease-b".to_string();
            successor_binding.leased_agent_id = "leased-agent-b".to_string();
        }
        successor_binding.active_worker_provider_run_id = Some("worker-run-b".to_string());
        runtime
            .owned
            .agent_store
            .bind_remote_execution(agent.id(), successor_binding)
            .unwrap();
        let successor = submit("prompt B");
        assert_ne!(successor.prompt_id, stale_dispatch.prompt_id);
        runtime
            .owned
            .mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                &successor.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some("worker-run-b".to_string()),
                None,
            )
            .unwrap();
        runtime.owned.session_snapshot(session.id()).unwrap();
        (runtime, stale_dispatch)
    }

    async fn assert_late_remote_dispatch_preserves_successor(
        result: Result<String, DaemonError>,
        rebind: bool,
    ) {
        let (runtime, stale_dispatch) = superseded_remote_dispatch_fixture(rebind).await;
        let session_id = stale_dispatch.session_id.clone();
        let agent_id = stale_dispatch.agent_id.clone();
        let before_agent = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
        let before_session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let before_prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&before_session, &agent_id)
            .unwrap();
        let before_history = runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&session_id, Some(&agent_id))
            .unwrap();

        // Exercise the actual async dispatch settlement entry point after A has
        // lost ownership. Whether the stale result is reported or ignored is
        // secondary; it must not mutate B's state or transcript.
        let _ = runtime
            .finish_remote_prompt_dispatch(stale_dispatch, result)
            .await;

        let after_agent = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
        let after_session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let after_prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&after_session, &agent_id);
        let after_history = runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&session_id, Some(&agent_id))
            .unwrap();
        assert_eq!(
            after_prompt.as_ref(),
            Some(&before_prompt),
            "late A settlement must preserve B's active prompt"
        );
        assert_eq!(
            after_agent.remote_execution(),
            before_agent.remote_execution(),
            "late A settlement must preserve B's worker binding"
        );
        assert_eq!(after_agent.state(), before_agent.state());
        assert_eq!(after_agent.is_processing(), before_agent.is_processing());
        assert_eq!(
            after_history, before_history,
            "late A settlement must not append an error to B's transcript"
        );
        assert_eq!(
            after_prompt.unwrap().durable_delivery_provider_run_id(),
            Some("worker-run-b")
        );
    }

    #[tokio::test]
    async fn late_remote_dispatch_preserves_successor_cases() {
        {
            eprintln!("case: late_remote_dispatch_success_preserves_successor");
            assert_late_remote_dispatch_preserves_successor(
                Ok("worker-run-a-late".to_string()),
                true,
            )
            .await;
        }
        {
            eprintln!("case: late_remote_dispatch_success_on_same_binding_preserves_successor");
            assert_late_remote_dispatch_preserves_successor(
                Ok("worker-run-a-late".to_string()),
                false,
            )
            .await;
        }
    }

    async fn assert_duplicate_remote_settlement_is_inert(result: Result<String, DaemonError>) {
        let (runtime, mut dispatch) = superseded_remote_dispatch_fixture(false).await;
        let session = runtime
            .owned
            .session_store
            .get_session(&dispatch.session_id)
            .unwrap();
        let before_prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &dispatch.agent_id)
            .unwrap();
        assert_eq!(
            before_prompt.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        );
        dispatch.prompt_id = before_prompt.id().to_string();
        dispatch.prompt = before_prompt.prompt().to_string();
        {
            let mut app = runtime.app.lock().await;
            crate::app::KernelSessionService::new(&mut app)
                .attach(crate::attachment::AttachRequest::new(
                    &dispatch.session_id,
                    "duplicate-dispatch-observer",
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ))
                .unwrap();
        }
        let before_agent = runtime
            .owned
            .agent_store
            .get_agent(&dispatch.agent_id)
            .unwrap();
        let before_history = runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&dispatch.session_id, Some(&dispatch.agent_id))
            .unwrap();
        let before_terminal_count = runtime.owned.terminal_stream.output_records().len();
        let before_terminal_sequence = runtime.owned.terminal_stream.change_sequence();
        let session_id = dispatch.session_id.clone();
        let agent_id = dispatch.agent_id.clone();
        let _ = runtime
            .finish_remote_prompt_dispatch(dispatch, result)
            .await;
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        assert_eq!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id),
            Some(before_prompt)
        );
        let after_agent = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
        assert_eq!(
            after_agent.remote_execution(),
            before_agent.remote_execution()
        );
        assert_eq!(after_agent.state(), before_agent.state());
        assert_eq!(after_agent.is_processing(), before_agent.is_processing());
        assert_eq!(
            runtime
                .owned
                .operational_history_store
                .load_session_history_entries(&session_id, Some(&agent_id))
                .unwrap(),
            before_history
        );
        assert_eq!(
            runtime.owned.terminal_stream.output_records().len(),
            before_terminal_count
        );
        assert_eq!(
            runtime.owned.terminal_stream.change_sequence(),
            before_terminal_sequence,
            "duplicate settlement must not echo or notify terminal output"
        );
    }

    #[tokio::test]
    async fn duplicate_remote_settlement_is_inert_cases() {
        {
            eprintln!("case: duplicate_remote_dispatch_success_after_delivered_is_inert");
            assert_duplicate_remote_settlement_is_inert(Ok("worker-run-b".to_string())).await;
        }
        {
            eprintln!("case: late_remote_dispatch_error_after_delivered_is_inert");
            assert_duplicate_remote_settlement_is_inert(Err(DaemonError::LocalTransport {
                operation: "submit remote prompt",
                message: "late transport error after delivery".to_string(),
            }))
            .await;
        }
    }

    async fn pending_remote_settlement_fixture(
    ) -> (KernelRuntimeState, crate::app::KernelRemotePromptDispatch) {
        let (runtime, mut dispatch) = superseded_remote_dispatch_fixture(false).await;
        let session = runtime
            .owned
            .session_store
            .get_session(&dispatch.session_id)
            .unwrap();
        let prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &dispatch.agent_id)
            .unwrap();
        dispatch.prompt_id = prompt.id().to_string();
        dispatch.prompt = prompt.prompt().to_string();
        runtime
            .owned
            .mark_active_prompt_delivery(
                &dispatch.session_id,
                &dispatch.agent_id,
                &dispatch.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Dispatching,
                None,
                None,
            )
            .unwrap();
        (runtime, dispatch)
    }

    #[tokio::test]
    async fn remote_dispatch_durable_append_failure_rolls_back_then_manual_settlement_succeeds() {
        let (runtime, dispatch) = pending_remote_settlement_fixture().await;
        let session_id = dispatch.session_id.clone();
        let agent_id = dispatch.agent_id.clone();
        let prompt_id = dispatch.prompt_id.clone();
        let before_session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let before_prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&before_session, &agent_id)
            .unwrap();
        let before_agent = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
        let before_history = runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&session_id, Some(&agent_id))
            .unwrap();
        let before_terminal = runtime.owned.terminal_stream.change_sequence();
        let before_activity = runtime.managed_activity_change_sequence();
        let event_count = || {
            runtime
                .owned
                .durable_state_store
                .load_events_by_kind("session.prompt_state.updated")
                .unwrap()
                .len()
        };
        let before_events = event_count();
        let connection =
            rusqlite::Connection::open(runtime.owned.durable_state_store.path()).unwrap();
        connection
            .execute_batch(
                "CREATE TRIGGER fail_remote_settlement_append BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'session.prompt_state.updated'
             BEGIN SELECT RAISE(FAIL, 'injected remote settlement append failure'); END;",
            )
            .unwrap();
        let result = runtime
            .finish_remote_prompt_dispatch(dispatch, Ok("worker-run-after-retry".to_string()))
            .await;
        connection
            .execute_batch("DROP TRIGGER fail_remote_settlement_append;")
            .unwrap();
        assert!(result
            .unwrap_err()
            .to_string()
            .contains("injected remote settlement append failure"));
        let after_session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        assert_eq!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&after_session, &agent_id),
            Some(before_prompt.clone())
        );
        assert_eq!(
            after_session.active_prompt_for_agent(&agent_id),
            Some(&before_prompt)
        );
        let after_agent = runtime.owned.agent_store.get_agent(&agent_id).unwrap();
        assert_eq!(
            after_agent.remote_execution(),
            before_agent.remote_execution()
        );
        assert_eq!(after_agent.state(), before_agent.state());
        assert_eq!(after_agent.is_processing(), before_agent.is_processing());
        assert_eq!(
            runtime
                .owned
                .operational_history_store
                .load_session_history_entries(&session_id, Some(&agent_id))
                .unwrap(),
            before_history
        );
        assert_eq!(
            runtime.owned.terminal_stream.change_sequence(),
            before_terminal
        );
        assert_eq!(runtime.managed_activity_change_sequence(), before_activity);
        assert_eq!(event_count(), before_events);

        let retry = runtime
            .remote_prompt_recovery_dispatch(&after_agent)
            .unwrap()
            .unwrap();
        assert_eq!(retry.prompt_id, prompt_id);
        runtime
            .finish_remote_prompt_dispatch(retry, Ok("worker-run-after-retry".to_string()))
            .await
            .unwrap();
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let delivered = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .unwrap();
        assert_eq!(delivered.id(), prompt_id);
        assert_eq!(
            delivered.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        );
        assert_eq!(
            delivered.durable_delivery_provider_run_id(),
            Some("worker-run-after-retry")
        );
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .unwrap()
                .remote_execution()
                .unwrap()
                .active_worker_provider_run_id
                .as_deref(),
            Some("worker-run-after-retry")
        );
        assert_eq!(
            event_count(),
            before_events + 1,
            "retry must publish exactly one prompt-state settlement"
        );
    }

    #[tokio::test]
    async fn acknowledged_remote_dispatch_retries_only_durable_settlement() {
        let (runtime, dispatch) = pending_remote_settlement_fixture().await;
        let session_id = dispatch.session_id.clone();
        let agent_id = dispatch.agent_id.clone();
        let prompt_id = dispatch.prompt_id.clone();
        let before_events = runtime
            .owned
            .durable_state_store
            .load_events_by_kind("session.prompt_state.updated")
            .unwrap()
            .len();
        let connection =
            rusqlite::Connection::open(runtime.owned.durable_state_store.path()).unwrap();
        connection
            .execute_batch(
                "CREATE TRIGGER fail_first_remote_ack BEFORE INSERT ON durable_state_events
                 WHEN NEW.kind = 'session.prompt_state.updated'
                 BEGIN SELECT RAISE(FAIL, 'injected transient acknowledgement failure'); END;",
            )
            .unwrap();
        let injected_failures = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let retry_count = std::sync::Arc::clone(&injected_failures);
        let durable_path = runtime.owned.durable_state_store.path().to_path_buf();
        runtime
            .finish_remote_prompt_dispatch_with_retry_hook(
                dispatch,
                Ok("worker-run-accepted".to_string()),
                move || {
                    retry_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    rusqlite::Connection::open(&durable_path)
                        .unwrap()
                        .execute_batch("DROP TRIGGER fail_first_remote_ack;")
                        .unwrap();
                },
            )
            .await
            .unwrap();
        assert_eq!(
            injected_failures.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the first ACK append alone must fail"
        );
        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let delivered = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &agent_id)
            .unwrap();
        assert_eq!(delivered.id(), prompt_id);
        assert_eq!(
            delivered.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        );
        assert_eq!(
            delivered.durable_delivery_provider_run_id(),
            Some("worker-run-accepted")
        );
        assert_eq!(
            runtime
                .owned
                .durable_state_store
                .load_events_by_kind("session.prompt_state.updated")
                .unwrap()
                .len(),
            before_events + 1,
            "retry must persist exactly one acknowledgement for the already accepted run"
        );
    }

    #[tokio::test]
    async fn remote_dispatch_success_preserves_cancellation_in_flight() {
        let (runtime, dispatch) = pending_remote_settlement_fixture().await;
        let session_id = dispatch.session_id.clone();
        let agent_id = dispatch.agent_id.clone();
        let prompt_id = dispatch.prompt_id.clone();
        runtime
            .owned
            .begin_remote_prompt_cancellation(
                &session_id,
                &agent_id,
                &dispatch.source_attachment_id,
            )
            .unwrap();
        runtime
            .finish_remote_prompt_dispatch(dispatch, Ok("worker-run-cancelling".to_string()))
            .await
            .unwrap();
        // Nobody answers the stop, so the home ends the turn and keeps the exact run it owes the
        // worker a stop for: the acknowledgement was recorded under the cancellation.
        let active = || {
            let session = runtime
                .owned
                .session_store
                .get_session(&session_id)
                .unwrap();
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id)
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while let Some(prompt) = active() {
                assert_eq!(prompt.id(), prompt_id);
                assert_eq!(prompt.status(), crate::session::PromptStatus::Cancelling);
                assert_eq!(
                    prompt.durable_delivery_provider_run_id(),
                    Some("worker-run-cancelling")
                );
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("a stop nobody answers ends the turn at home");
        let owed = runtime
            .owned
            .durable_state_store
            .unstopped_worker_runs()
            .unwrap();
        assert_eq!(
            owed.iter()
                .map(|run| (
                    run.home_prompt_id.as_str(),
                    run.worker_provider_run_id.as_str()
                ))
                .collect::<Vec<_>>(),
            [(prompt_id.as_str(), "worker-run-cancelling")]
        );
    }

    #[tokio::test]
    async fn current_remote_dispatch_binding_change_is_not_silently_settled() {
        let (runtime, dispatch) = pending_remote_settlement_fixture().await;
        let session_id = dispatch.session_id.clone();
        let agent_id = dispatch.agent_id.clone();
        let prompt_id = dispatch.prompt_id.clone();
        let before_session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        let before_prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&before_session, &agent_id)
            .unwrap();
        assert_eq!(before_prompt.id(), prompt_id);
        assert!(before_prompt.delivery_pending());
        let mut replacement = runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .remote_execution()
            .unwrap()
            .clone();
        replacement.worker_kernel_id = "replacement-worker".to_string();
        replacement.leased_agent_id = "replacement-leased-agent".to_string();
        replacement.execution_lease_id = "replacement-lease".to_string();
        replacement.active_worker_provider_run_id = None;
        runtime
            .owned
            .agent_store
            .bind_remote_execution(&agent_id, replacement.clone())
            .unwrap();
        let before_history = runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&session_id, Some(&agent_id))
            .unwrap();
        let source_attachment_id = dispatch.source_attachment_id.clone();
        let before_terminal = runtime
            .owned
            .terminal_stream
            .attachment_change_sequence(&session_id, &source_attachment_id);

        assert!(matches!(
            runtime.owned.settle_remote_dispatch_if_current(&dispatch, Ok("old-worker-run")).unwrap(),
            RemotePromptDispatchSettlement::BindingChanged(ref prompt)
                if prompt.id() == prompt_id && prompt.delivery_pending()
        ));
        let result = runtime
            .finish_remote_prompt_dispatch(dispatch, Ok("old-worker-run".to_string()))
            .await;

        let session = runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap();
        assert_eq!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &agent_id),
            Some(before_prompt)
        );
        assert_eq!(
            runtime
                .owned
                .agent_store
                .get_agent(&agent_id)
                .unwrap()
                .remote_execution(),
            Some(&replacement)
        );
        let after_history = runtime
            .owned
            .operational_history_store
            .load_session_history_entries(&session_id, Some(&agent_id))
            .unwrap();
        // The provider error, and the line a person reads in the open turn.
        assert_eq!(after_history.len(), before_history.len() + 2);
        let shown = after_history
            .iter()
            .filter(|entry| entry.kind == crate::history::SessionHistoryEntryKind::Notice)
            .map(|entry| entry.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            shown,
            [crate::runtime::state::remote_prompt_receipt_reconciliation_runtime::REMOTE_PROMPT_UNCONFIRMED_CONNECTION_REPLACED]
        );
        let warning = after_history
            .iter()
            .find(|entry| {
                entry.merge_key.as_deref()
                    == Some(format!("remote-dispatch-uncertain:{prompt_id}").as_str())
            })
            .expect("delivery-uncertain diagnostic must be durable");
        assert_eq!(
            warning.text,
            crate::runtime::state::remote_prompt_receipt_reconciliation_runtime::REMOTE_PROMPT_UNCONFIRMED_CONNECTION_REPLACED
        );
        assert!(
            runtime
                .owned
                .terminal_stream
                .attachment_change_sequence(&session_id, &source_attachment_id)
                > before_terminal
        );
        assert!(
            runtime
                .remote_prompt_projection_drain_target(&session_id, &agent_id)
                .is_none(),
            "ordinary projection drain cannot reconcile pending delivery after a binding change"
        );
        assert!(result.is_ok());
        assert!(
            runtime
                .owned
                .remote_prompt_recoveries
                .lock()
                .unwrap()
                .is_empty(),
            "uncertain delivery must not replay the original prompt"
        );
    }

    #[tokio::test]
    async fn late_remote_dispatch_preserves_successor_more_cases() {
        {
            eprintln!("case: late_remote_dispatch_error_preserves_successor");
            assert_late_remote_dispatch_preserves_successor(
                Err(DaemonError::LocalTransport {
                    operation: "submit remote prompt",
                    message: "late rejection of prompt A".to_string(),
                }),
                true,
            )
            .await;
        }
        {
            eprintln!("case: late_remote_dispatch_error_on_same_binding_preserves_successor");
            assert_late_remote_dispatch_preserves_successor(
                Err(DaemonError::LocalTransport {
                    operation: "submit remote prompt",
                    message: "late rejection of prompt A on the same binding".to_string(),
                }),
                false,
            )
            .await;
        }
    }
}

// MP-08 / MP-09 / MP-10 / MP-11 A10/G03: real partition/stop left the durable task Working.
#[tokio::test]
async fn a10_settled_remote_cancellation_cancels_only_its_durable_task() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    let fixture = make_receipt_reconciliation_fixture("ws://127.0.0.1:9", "task-cancel").await;
    let mut config = fixture.runtime.owned.config_projection.snapshot();
    config.room_agent_tools = true;
    fixture.runtime.owned.config_projection.update(config);
    let owner = fixture
        .runtime
        .owned
        .session_store
        .get_session(&fixture.session_id)
        .unwrap()
        .owner_user_id()
        .to_string();
    for prompt in [&fixture.dispatch.prompt_id, &fixture.successor_prompt_id] {
        fixture
            .runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner: owner.clone(),
                room: fixture.session_id.clone(),
                agent: fixture.agent_id.clone(),
                prompt: prompt.clone(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
    }
    fixture
        .runtime
        .owned
        .finalize_remote_prompt_cancellation_after_worker_settled(
            &fixture.session_id,
            &fixture.agent_id,
            &fixture.dispatch.source_attachment_id,
            None,
        )
        .unwrap();
    let tasks = fixture
        .runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(&fixture.session_id), Some(&fixture.agent_id))
        .unwrap();
    assert_eq!(
        tasks
            .iter()
            .find(|t| t.task_id == fixture.dispatch.prompt_id)
            .unwrap()
            .state,
        ExecutionState::Cancelled
    );
    assert_eq!(
        tasks
            .iter()
            .find(|t| t.task_id == fixture.successor_prompt_id)
            .unwrap()
            .state,
        ExecutionState::Working
    );
}

mod lost_worker_run {
    use super::*;
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

    pub(super) async fn delivered_fixture(
        relay_url: &str,
        suffix: &str,
        worker_run: &str,
    ) -> ReceiptReconciliationFixture {
        let fixture = make_receipt_reconciliation_fixture(relay_url, suffix).await;
        let owned = &fixture.runtime.owned;
        let mut config = owned.config_projection.snapshot();
        config.room_agent_tools = true;
        owned.config_projection.update(config);
        owned
            .mark_active_prompt_delivery(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(worker_run.to_string()),
                None,
            )
            .expect("the worker accepted the home prompt");
        owned
            .agent_store
            .set_remote_execution_active_worker_provider_run_id(
                &fixture.agent_id,
                Some(worker_run.to_string()),
            )
            .expect("the agent binding names the accepted worker run");
        let owner = owned
            .session_store
            .get_session(&fixture.session_id)
            .expect("home session should exist")
            .owner_user_id()
            .to_string();
        owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner,
                room: fixture.session_id.clone(),
                agent: fixture.agent_id.clone(),
                prompt: fixture.dispatch.prompt_id.clone(),
                run: Some(crate::provider::projected_leased_provider_run_id(
                    &fixture.leased_agent_id,
                    worker_run,
                )),
                now: crate::session::unix_epoch_ms(),
            })
            .expect("the accepted turn has a working task");
        fixture
    }

    pub(super) fn submitted(
        prompt_id: &str,
        leased_agent_id: &str,
        run: &str,
    ) -> RelayPeerResponse {
        RelayPeerResponse::LeasedPromptSubmitted {
            provider_run_id: run.to_string(),
            outcome: crate::session::PromptSubmissionOutcome::Started {
                prompt: crate::session::PromptQueueItem::new(
                    format!("worker-{prompt_id}"),
                    "worker-attachment",
                    leased_agent_id,
                    "worker copy",
                    crate::session::PromptStatus::Running,
                ),
            },
        }
    }

    pub(super) fn submitted_home_prompt(request: &RelayPeerRequest) -> Option<(&str, &str)> {
        let RelayPeerRequest::SubmitLeasedPrompt {
            leased_agent_id,
            git_context,
            ..
        } = request
        else {
            return None;
        };
        Some((
            leased_agent_id.as_str(),
            git_context.as_ref()?.home_prompt_id.as_str(),
        ))
    }

    /// The test takes home's place in following the turn: a home still asking its worker keeps
    /// running, and a test that restarts it must let it stop.
    pub(super) fn follow_in_place_of_home(
        fixture: &ReceiptReconciliationFixture,
    ) -> RemotePromptProjectionDrainClaim {
        RemotePromptProjectionDrainClaim::try_acquire(
            Arc::clone(&fixture.runtime.owned.remote_prompt_projection_drains),
            &fixture.session_id,
            &fixture.agent_id,
        )
        .expect("nobody follows the turn yet")
    }

    /// The fake worker answers home's drain with the lease gone, then accepts
    /// home's queued successor.
    pub(super) async fn lose_the_accepted_turn(
        listener: TcpListener,
        fixture: &ReceiptReconciliationFixture,
        lost_run: &'static str,
    ) {
        assert!(
            lose_the_accepted_turn_answering_after(listener, fixture, lost_run, None)
                .await
                .expect("the drain reports the lost lease")
        );
    }

    /// The same, returning the drain's result; with `hold`, the fake worker notifies its first
    /// `Notify` once it has the successor and answers it only after the second.
    pub(super) async fn lose_the_accepted_turn_answering_after(
        listener: TcpListener,
        fixture: &ReceiptReconciliationFixture,
        lost_run: &'static str,
        hold: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    ) -> Result<bool, DaemonError> {
        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_public_key = fixture.home_public_key.clone();
        let leased_agent_id = fixture.leased_agent_id.clone();
        let successor_prompt_id = fixture.successor_prompt_id.clone();
        let server_successor_prompt_id = successor_prompt_id.clone();
        let server = tokio::spawn(async move {
            let successor_prompt_id = server_successor_prompt_id;
            let drain = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                None,
            )
            .await;
            assert!(matches!(
                &drain.request,
                RelayPeerRequest::DrainLeasedRuntimeProjection { provider_run_id, .. }
                    if provider_run_id == lost_run
            ));
            send_fake_worker_peer_error(
                drain,
                &worker_id,
                "leased_agent_not_found",
                &format!("leased agent `{leased_agent_id}` was not found"),
            )
            .await;
            answer_lost_turn_inventory(&listener).await;
            let next = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                None,
            )
            .await;
            assert_eq!(
                submitted_home_prompt(&next.request).map(|(_, prompt)| prompt),
                Some(successor_prompt_id.as_str()),
                "after a lost turn home may only submit its queued successor: {:?}",
                next.request
            );
            if let Some((received, answer)) = hold {
                received.notify_one();
                answer.notified().await;
            }
            send_fake_worker_peer_response(
                next,
                &worker_id,
                &worker_private_key,
                &home_public_key,
                submitted(
                    &successor_prompt_id,
                    &leased_agent_id,
                    "worker-run-successor",
                ),
            )
            .await;
        });

        let drained = fixture
            .runtime
            .drain_remote_prompt_projection_once(&fixture.session_id, &fixture.agent_id)
            .await;
        tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("fake worker should see the drain and the successor")
            .expect("fake worker assertions should hold");
        drained
    }

    // MP-08 / MP-10 / MP-11 A10-S02: a tool the worker was running when it lost
    // the turn stayed RUNNING at home; the worker that owned it will never close it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn worker_lost_accepted_turn_ends_its_running_tool_rows() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let lost_run = "worker-run-lost";
        let fixture = delivered_fixture(&relay_url, "lost-tool", lost_run).await;
        let owned = &fixture.runtime.owned;
        let projected =
            crate::provider::projected_leased_provider_run_id(&fixture.leased_agent_id, lost_run);
        let running = serde_json::json!({
            "id": "call-1", "type": "commandExecution", "command": "sleep 600", "status": "inProgress",
        });
        owned.append_history_entries(
            &fixture.session_id,
            vec![crate::history::SessionHistoryEntry::provider_output(
                &fixture.session_id,
                &projected,
                Some(&fixture.agent_id),
                crate::terminal::TerminalOutputKind::ProviderTool,
                Some("call-1".to_string()),
                running.to_string(),
            )],
        );

        lose_the_accepted_turn(listener, &fixture, lost_run).await;

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let statuses = owned
                .operational_history_store
                .load_provider_tool_entries_for_run(&fixture.session_id, &projected)
                .unwrap()
                .into_iter()
                .map(|entry| {
                    let row: serde_json::Value = serde_json::from_str(&entry.text).unwrap();
                    row["status"].as_str().unwrap().to_string()
                })
                .collect::<Vec<_>>();
            if statuses == ["inProgress", "error"] {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "the lost turn's running tool must end with it: {statuses:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }

    // MP-08 / MP-10 / MP-11 A10-S02: Ctrl+C on a leased turn whose worker never
    // comes back stayed Cancelling forever: nothing could reach the worker and
    // home has no lease expiry. Home ends it and owes the worker the stop.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancel_the_worker_never_answers_ends_the_turn_and_owes_the_stop() {
        // A relay nobody answers on: the worker is gone for good.
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let gone_run = "worker-run-gone";
        let fixture = delivered_fixture(&relay_url, "cancel-gone", gone_run).await;
        let owned = &fixture.runtime.owned;
        let projected =
            crate::provider::projected_leased_provider_run_id(&fixture.leased_agent_id, gone_run);
        let running =
            serde_json::json!({"id": "call-1", "type": "commandExecution", "status": "inProgress"});
        owned.append_history_entries(
            &fixture.session_id,
            vec![crate::history::SessionHistoryEntry::provider_output(
                &fixture.session_id,
                &projected,
                Some(&fixture.agent_id),
                crate::terminal::TerminalOutputKind::ProviderTool,
                Some("call-1".to_string()),
                running.to_string(),
            )],
        );
        owned
            .begin_remote_prompt_cancellation_if_matches(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
                Some(&fixture.dispatch.prompt_id),
            )
            .expect("Ctrl+C starts the cancellation")
            .expect("the delivered prompt is cancelling");

        assert!(fixture
            .runtime
            .end_stopped_remote_prompt(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.prompt_id,
            )
            .expect("home ends the cancellation")
            .is_some());

        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let active = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &fixture.agent_id);
        assert_ne!(
            active.map(|prompt| prompt.id().to_string()).as_deref(),
            Some(fixture.dispatch.prompt_id.as_str()),
            "the cancelled turn is no longer active"
        );
        let task = owned
            .durable_state_store
            .agent_tasks(Some(&fixture.session_id), Some(&fixture.agent_id))
            .unwrap()
            .into_iter()
            .find(|task| task.prompt_id == fixture.dispatch.prompt_id)
            .expect("the turn's task");
        assert_eq!(task.state, ExecutionState::Cancelled, "{task:?}");
        let history = owned
            .operational_history_store
            .load_session_history_entries(&fixture.session_id, Some(&fixture.agent_id))
            .unwrap();
        let last_tool = history
            .iter()
            .rfind(|entry| entry.kind == crate::history::SessionHistoryEntryKind::ProviderTool)
            .map(|entry| serde_json::from_str::<serde_json::Value>(&entry.text).unwrap());
        assert_eq!(
            last_tool.as_ref().map(|row| row["status"].clone()),
            Some("cancelled".into())
        );
        assert_eq!(fixture.runtime.unstopped_worker_runs_for_test(), 1);
        drop(listener);
    }

    /// The person pressed Stop, then the home restarted: the turn ends although nobody answers.
    async fn a_restart_ends_the_stopped_turn(
        fixture: ReceiptReconciliationFixture,
        observed: crate::session::DurablePromptDeliveryPhase,
    ) {
        let owned = &fixture.runtime.owned;
        owned
            .begin_remote_prompt_cancellation_if_matches(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
                Some(&fixture.dispatch.prompt_id),
            )
            .expect("Stop starts the cancellation")
            .expect("the prompt is cancelling");
        fixture
            .runtime
            .detach_attachment(&fixture.dispatch.source_attachment_id)
            .expect("no window is attached to a home that just started");
        let restarted = std::time::Instant::now();
        let recovery = tokio::spawn({
            let runtime = fixture.runtime.clone();
            let (session_id, agent_id) = (fixture.session_id.clone(), fixture.agent_id.clone());
            async move {
                runtime
                    .recover_remote_prompt_after_kernel_restart(
                        &session_id,
                        &agent_id,
                        Some(observed),
                        None,
                    )
                    .await
            }
        });
        loop {
            let session = owned
                .session_store
                .get_session(&fixture.session_id)
                .unwrap();
            // The waiting message starts right after the ending, so an agent without any turn is
            // seen by chance only.
            let active = owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &fixture.agent_id)
                .map(|prompt| prompt.id().to_string());
            if active.as_deref() == Some(fixture.successor_prompt_id.as_str()) {
                break;
            }
            assert!(
                restarted.elapsed() < std::time::Duration::from_secs(2),
                "the waiting message has not started after the restart; active is {active:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(
            fixture.runtime.unstopped_worker_runs_for_test(),
            1,
            "the worker is still owed the stop"
        );
        recovery
            .await
            .expect("recovery should not panic")
            .expect("recovery runs");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_restart_ends_a_stopped_turn_whose_worker_stays_silent() {
        // A relay nobody answers on.
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = delivered_fixture(&relay_url, "restart-silent", "worker-run-silent").await;
        a_restart_ends_the_stopped_turn(
            fixture,
            crate::session::DurablePromptDeliveryPhase::Delivered,
        )
        .await;
        drop(listener);
    }

    /// What is stored about the turn's delivery contradicts itself.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_restart_ends_a_stopped_turn_whose_delivery_is_unclear() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = make_receipt_reconciliation_fixture(&relay_url, "restart-unclear").await;
        fixture
            .runtime
            .owned
            .mark_active_prompt_delivery(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Accepted,
                None,
                None,
            )
            .expect("the turn is stored as accepted");
        a_restart_ends_the_stopped_turn(
            fixture,
            crate::session::DurablePromptDeliveryPhase::Dispatching,
        )
        .await;
        drop(listener);
    }

    // MP-08 / MP-10 / MP-11 A10-S02 / A10-S04: a worker that restarts during an
    // accepted turn loses it. Home never runs that instruction again on its own:
    // the turn ends failed, its task is cancelled with that outcome (no owner
    // card), and the queue moves on.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn worker_lost_accepted_turn_ends_failed_instead_of_replaying_it() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let lost_run = "worker-run-lost";
        let fixture = delivered_fixture(&relay_url, "lost-run", lost_run).await;
        let config = fixture.app.lock().await.config().clone();
        let _following = follow_in_place_of_home(&fixture);
        lose_the_accepted_turn(listener, &fixture, lost_run).await;
        let successor_prompt_id = fixture.successor_prompt_id.clone();

        let owned = &fixture.runtime.owned;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let session = owned
                .session_store
                .get_session(&fixture.session_id)
                .unwrap();
            let active = owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &fixture.agent_id);
            let ended = owned
                .durable_state_store
                .agent_tasks(Some(&fixture.session_id), Some(&fixture.agent_id))
                .unwrap()
                .into_iter()
                .find(|task| task.prompt_id == fixture.dispatch.prompt_id)
                .filter(|task| task.state == ExecutionState::Cancelled);
            if active.as_ref().is_some_and(|prompt| {
                prompt.id() == successor_prompt_id
                    && prompt.durable_delivery_phase()
                        == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
            }) && ended.is_some()
            {
                assert!(
                    !session
                        .active_interactions()
                        .iter()
                        .any(|i| i.id().starts_with("work-blocked-")),
                    "a lost turn ends without an owner card"
                );
                assert_ne!(
                    owned.agent_store.get_agent(&fixture.agent_id).unwrap().state(),
                    crate::agent::AgentState::Error,
                    "the worker took the successor, so the lost turn no longer holds the agent in Error"
                );
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "lost turn must end cancelled with the successor active; active={:?} ended={ended:?}",
                active.map(|prompt| prompt.id().to_string()),
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        // Review P2 (#1850 r9): the home restarts after the successor reached Delivered. The
        // replayed log keeps the successor bound and the agent out of the lost turn's Error.
        let agent_id = fixture.agent_id.clone();
        drop(fixture);
        let restarted = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match crate::test_support::bootstrap_authenticated_app(config.clone()) {
                    Ok(app) => return app,
                    Err(DaemonError::LocalTransport {
                        operation: "durable_state.acquire_owner",
                        ..
                    }) => tokio::time::sleep(std::time::Duration::from_millis(10)).await,
                    Err(error) => panic!("the home should restart: {error}"),
                }
            }
        })
        .await
        .expect("the stopped home's owners should exit");
        let agent = restarted
            .agents()
            .get_agent(&agent_id)
            .expect("the home agent is restored");
        assert_eq!(
            agent
                .remote_execution()
                .and_then(|binding| binding.active_worker_provider_run_id.as_deref()),
            Some("worker-run-successor"),
            "the restarted home keeps the successor bound to its run"
        );
        assert_ne!(
            agent.state(),
            crate::agent::AgentState::Error,
            "the restarted home does not put the lost turn's Error over its delivered successor"
        );
    }

    // MP-08 / MP-10 / MP-11 A10-S02: a check replayed onto a refreshed lease is
    // acknowledged there, so its completion drains instead of the prompt staying
    // Dispatching with an unreconcilable receipt.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn replayed_prompt_is_acknowledged_on_its_refreshed_lease() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let lost_run = "worker-run-lost";
        let fixture = delivered_fixture(&relay_url, "replay-ack", lost_run).await;
        let owned = &fixture.runtime.owned;
        let stale_binding = owned
            .agent_store
            .get_agent(&fixture.agent_id)
            .unwrap()
            .remote_execution()
            .cloned()
            .expect("agent is leased");
        let mut refreshed = stale_binding.clone();
        refreshed.execution_lease_id = "lease-replacement".to_string();
        refreshed.leased_agent_id = "leased-agent-replacement".to_string();
        refreshed.active_worker_provider_run_id = None;
        owned
            .agent_store
            .bind_remote_execution(&fixture.agent_id, refreshed)
            .expect("refresh binds the replacement lease");
        let rebound = owned.agent_store.get_agent(&fixture.agent_id).unwrap();

        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_public_key = fixture.home_public_key.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let server = tokio::spawn(async move {
            let submit = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                None,
            )
            .await;
            assert_eq!(
                submitted_home_prompt(&submit.request),
                Some(("leased-agent-replacement", prompt_id.as_str())),
            );
            send_fake_worker_peer_response(
                submit,
                &worker_id,
                &worker_private_key,
                &home_public_key,
                submitted(
                    &prompt_id,
                    "leased-agent-replacement",
                    "worker-run-replayed",
                ),
            )
            .await;
        });
        fixture
            .runtime
            .replay_active_prompt_on_refreshed_binding(
                &fixture.session_id,
                &fixture.agent_id,
                &stale_binding,
                lost_run,
                &rebound,
                "leased agent was not found",
            )
            .await
            .expect("replay reaches the replacement lease");
        tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("fake worker should see the replay")
            .expect("fake worker assertions should hold");

        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        let active = owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &fixture.agent_id)
            .expect("the replayed prompt stays active");
        assert_eq!(
            active.durable_delivery_phase(),
            Some(crate::session::DurablePromptDeliveryPhase::Delivered)
        );
        assert_eq!(
            active.durable_delivery_provider_run_id(),
            Some("worker-run-replayed")
        );
        assert!(!active.durable_delivery_reconciliation_pending());
        let (_, drain_run) = fixture
            .runtime
            .remote_prompt_projection_drain_target(&fixture.session_id, &fixture.agent_id)
            .expect("the replacement run drains");
        assert_eq!(drain_run, "worker-run-replayed");
    }
}

// MP-08 / MP-10 A10-S02: the home names the last projection it applied in every
// drain, so a worker can answer a lost reply again; it records a projection only
// after applying it.
mod projection_acknowledgement {
    use super::lost_worker_run::delivered_fixture;
    use super::*;

    fn final_text(fixture: &ReceiptReconciliationFixture, text: &str) -> RelayPeerResponse {
        RelayPeerResponse::LeasedRuntimeProjectionDrained {
            event: Some(RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: fixture.session_id.clone(),
                home_agent_id: fixture.agent_id.clone(),
                provider_run_id: "worker-run-ack".to_string(),
                provider_run: None,
                prompts: Vec::new(),
                output_chunks: vec![crate::transport::relay_peer::RelayProjectedOutputChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("final-answer".to_string()),
                    bytes: text.as_bytes().to_vec(),
                }],
                notices: Vec::new(),
                completions: Vec::new(),
                claimed_steer_prompt_ids: Vec::new(),
            }),
            projection_sequence: Some(1),
        }
    }

    fn acknowledged(request: &RelayPeerRequest) -> u64 {
        let RelayPeerRequest::DrainLeasedRuntimeProjection {
            acknowledged_projection_sequence,
            ..
        } = request
        else {
            panic!("expected a projection drain, got {request:?}");
        };
        *acknowledged_projection_sequence
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn home_acknowledges_a_projection_only_after_applying_it() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = delivered_fixture(&relay_url, "ack", "worker-run-ack").await;
        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_public_key = fixture.home_public_key.clone();
        let reply = final_text(&fixture, "PART_DONE");
        let server = tokio::spawn(async move {
            let mut seen = Vec::new();
            for answer in [None, Some(reply.clone()), None] {
                let request = receive_fake_worker_peer_request(
                    &listener,
                    &worker_id,
                    &worker_machine_id,
                    &worker_public_key,
                    &worker_private_key,
                    None,
                )
                .await;
                seen.push(acknowledged(&request.request));
                match answer {
                    // The reply to the first drain is lost at reconnect.
                    None if seen.len() == 1 => {
                        send_fake_relay_envelope(
                            &mut { request.socket },
                            RelayEnvelope::DaemonPeerResponse {
                                request_id: request.request_id,
                                from_daemon_id: worker_id.clone(),
                                encrypted_response: None,
                                error: Some(chariox_relay::protocol::RelayError {
                                    code: "target_not_connected".to_string(),
                                    message: "kernel relay connection is reconnecting".into(),
                                    retryable: true,
                                }),
                            },
                        )
                        .await
                    }
                    Some(response) => {
                        send_fake_worker_peer_response(
                            request,
                            &worker_id,
                            &worker_private_key,
                            &home_public_key,
                            response,
                        )
                        .await
                    }
                    None => {
                        send_fake_worker_peer_response(
                            request,
                            &worker_id,
                            &worker_private_key,
                            &home_public_key,
                            RelayPeerResponse::LeasedRuntimeProjectionDrained {
                                event: None,
                                projection_sequence: None,
                            },
                        )
                        .await
                    }
                }
            }
            seen
        });

        let runtime = &fixture.runtime;
        assert!(runtime
            .drain_remote_prompt_projection_once(&fixture.session_id, &fixture.agent_id)
            .await
            .is_err());
        for _ in 0..2 {
            assert!(runtime
                .drain_remote_prompt_projection_once(&fixture.session_id, &fixture.agent_id)
                .await
                .expect("the drain applies the worker reply"));
        }
        let seen = tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("fake worker should see three drains")
            .expect("fake worker assertions should hold");
        assert_eq!(
            seen,
            vec![0, 0, 1],
            "a lost reply is not acknowledged; an applied one is"
        );
        let finals = runtime
            .owned
            .operational_history_store
            .load_session_events(&fixture.session_id, Some(&fixture.agent_id))
            .expect("home history should load")
            .into_iter()
            .filter_map(|event| event.to_session_history_entry())
            .filter(|entry| entry.text.contains("PART_DONE"))
            .count();
        assert_eq!(finals, 1, "the final text reaches the home exactly once");
    }

    fn projection(
        fixture: &ReceiptReconciliationFixture,
        run: &str,
        sequence: u64,
        completed: bool,
    ) -> RelayPeerResponse {
        RelayPeerResponse::LeasedRuntimeProjectionDrained {
            event: Some(RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: fixture.session_id.clone(),
                home_agent_id: fixture.agent_id.clone(),
                provider_run_id: run.to_string(),
                provider_run: None,
                prompts: Vec::new(),
                output_chunks: if completed {
                    Vec::new()
                } else {
                    vec![crate::transport::relay_peer::RelayProjectedOutputChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                        merge_key: Some("final-answer".to_string()),
                        bytes: b"PART_DONE".to_vec(),
                    }]
                },
                notices: Vec::new(),
                completions: if completed {
                    vec![crate::transport::relay_peer::RelayProjectedCompletion {
                        model_usage: Vec::new(),
                        background_notifications: Vec::new(),
                        message_id: "ack-cancel-completion".to_string(),
                        completed_at_ms: 1,
                        home_prompt_id: Some(fixture.dispatch.prompt_id.clone()),
                        provider_termination: None,
                        failure: None,
                    }]
                } else {
                    Vec::new()
                },
                claimed_steer_prompt_ids: Vec::new(),
            }),
            projection_sequence: Some(sequence),
        }
    }

    /// What a restarted home asks the worker of a stopped turn, without the home's own ending half
    /// a second later: on a busy machine that would cut the exchange short. The ending has its own
    /// tests (`a_restart_ends_a_stopped_turn_...`).
    async fn resume_the_cancellation_with_the_worker(fixture: &ReceiptReconciliationFixture) {
        if fixture
            .runtime
            .resume_delivered_remote_prompt_cancellation_after_restart(&fixture.dispatch)
            .await
            .is_err()
        {
            fixture
                .runtime
                .spawn_delivered_remote_cancellation_resume(fixture.dispatch.clone());
        }
    }

    // MP-08 / MP-10 A10-S02 (#1065 review P1): the worker keeps an output-only
    // projection whose drain reply was lost, then settles the turn. A home that
    // restarts while cancelling it must apply that output before the completion
    // behind it; rejecting it held the cancellation forever.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restarted_cancellation_applies_retained_output_before_the_completion() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let run = "worker-run-ack-cancel";
        let fixture = delivered_fixture(&relay_url, "ack-cancel", run).await;
        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_public_key = fixture.home_public_key.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let output = projection(&fixture, run, 1, false);
        let completion = projection(&fixture, run, 2, true);
        let server = tokio::spawn(async move {
            let mut drains = Vec::new();
            loop {
                let request = receive_fake_worker_peer_request(
                    &listener,
                    &worker_id,
                    &worker_machine_id,
                    &worker_public_key,
                    &worker_private_key,
                    None,
                )
                .await;
                let response = match &request.request {
                    RelayPeerRequest::DrainLeasedRuntimeProjection { .. } if drains.is_empty() => {
                        drains.push(acknowledged(&request.request));
                        // The reply carrying the output is lost at reconnect.
                        send_fake_relay_envelope(
                            &mut { request.socket },
                            RelayEnvelope::DaemonPeerResponse {
                                request_id: request.request_id,
                                from_daemon_id: worker_id.clone(),
                                encrypted_response: None,
                                error: Some(chariox_relay::protocol::RelayError {
                                    code: "target_not_connected".to_string(),
                                    message: "kernel relay connection is reconnecting".into(),
                                    retryable: true,
                                }),
                            },
                        )
                        .await;
                        continue;
                    }
                    RelayPeerRequest::ReconcileLeasedPromptReceipt { .. } => {
                        RelayPeerResponse::LeasedPromptReceiptQueried {
                            receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                                home_prompt_id: prompt_id.clone(),
                                worker_provider_run_id: run.to_string(),
                                phase:
                                    crate::transport::relay_peer::LeasedPromptReceiptPhase::Completed,
                                target_home_prompt_id: None,
                                execution_lease_id: Some("lease-receipt-ack-cancel".to_string()),
                            }),
                        }
                    }
                    RelayPeerRequest::DrainLeasedRuntimeProjection { .. } => {
                        let acknowledged = acknowledged(&request.request);
                        drains.push(acknowledged);
                        // The worker answers with its retained output until the home
                        // acknowledges it; the settled completion comes after.
                        if acknowledged < 1 {
                            output.clone()
                        } else {
                            completion.clone()
                        }
                    }
                    RelayPeerRequest::ObserveLeasedGitAfter { .. } => {
                        RelayPeerResponse::LeasedGitObserved {
                            provider_run_id: run.to_string(),
                            git_observations: Vec::new(),
                            workspace_live_sync_change: None,
                        }
                    }
                    other => panic!("unexpected worker request {other:?}"),
                };
                let done = matches!(
                    &request.request,
                    RelayPeerRequest::ObserveLeasedGitAfter { .. }
                );
                send_fake_worker_peer_response(
                    request,
                    &worker_id,
                    &worker_private_key,
                    &home_public_key,
                    response,
                )
                .await;
                if done || drains.len() > 3 {
                    return drains;
                }
            }
        });

        let runtime = &fixture.runtime;
        let owned = &runtime.owned;
        assert!(runtime
            .drain_remote_prompt_projection_once(&fixture.session_id, &fixture.agent_id)
            .await
            .is_err());
        owned
            .begin_remote_prompt_cancellation_if_matches(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
                Some(&fixture.dispatch.prompt_id),
            )
            .expect("Ctrl+C starts the cancellation")
            .expect("the delivered prompt is cancelling");
        resume_the_cancellation_with_the_worker(&fixture).await;
        let drains = tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("fake worker should see the recovery drains")
            .expect("fake worker assertions should hold");
        assert_eq!(
            drains,
            vec![0, 0, 1],
            "recovery applies and acknowledges the retained output, then drains the completion"
        );

        let session = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap();
        assert_ne!(
            owned
                .prompt_state_owner
                .active_prompt_for_agent(&session, &fixture.agent_id)
                .map(|prompt| prompt.id().to_string())
                .as_deref(),
            Some(fixture.dispatch.prompt_id.as_str()),
            "the cancellation settles"
        );
        let finals = owned
            .operational_history_store
            .load_session_events(&fixture.session_id, Some(&fixture.agent_id))
            .expect("home history should load")
            .into_iter()
            .filter_map(|event| event.to_session_history_entry())
            .filter(|entry| entry.text.contains("PART_DONE"))
            .count();
        assert_eq!(finals, 1, "the retained output is applied exactly once");
    }

    // MP-08 / MP-10 A10-S02 (#1065 review P1 @2a7b19e4e): a home restarted during
    // Ctrl+C whose first worker-receipt query failed only drained output, so a
    // worker that came back still running never got the cancellation and the
    // home prompt stayed Cancelling. The exact receipt recovery is retried.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restarted_cancellation_retries_the_receipt_until_the_cancel_lands() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let run = "worker-run-restart-retry";
        let fixture = delivered_fixture(&relay_url, "restart-retry", run).await;
        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_public_key = fixture.home_public_key.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let leased_agent_id = fixture.leased_agent_id.clone();
        let completion = projection(&fixture, run, 1, true);
        let server = tokio::spawn(async move {
            let mut seen = Vec::new();
            let mut cancelled = false;
            loop {
                let request = receive_fake_worker_peer_request(
                    &listener,
                    &worker_id,
                    &worker_machine_id,
                    &worker_public_key,
                    &worker_private_key,
                    None,
                )
                .await;
                let response = match &request.request {
                    RelayPeerRequest::ReconcileLeasedPromptReceipt { .. }
                        if !seen.contains(&"receipt lost") =>
                    {
                        // The worker is still reconnecting: no answer reaches the home.
                        seen.push("receipt lost");
                        drop(request);
                        continue;
                    }
                    RelayPeerRequest::ReconcileLeasedPromptReceipt { .. } => {
                        seen.push("receipt");
                        RelayPeerResponse::LeasedPromptReceiptQueried {
                            receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                                home_prompt_id: prompt_id.clone(),
                                worker_provider_run_id: run.to_string(),
                                phase:
                                    crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                                target_home_prompt_id: None,
                                execution_lease_id: Some("lease-receipt-restart-retry".to_string()),
                            }),
                        }
                    }
                    RelayPeerRequest::CancelLeasedPrompt {
                        home_prompt_id,
                        worker_provider_run_id,
                        ..
                    } => {
                        assert_eq!(home_prompt_id, &prompt_id);
                        assert_eq!(worker_provider_run_id, run);
                        seen.push("cancel");
                        cancelled = true;
                        RelayPeerResponse::LeasedPromptCancelled {
                            cancellation: crate::session::PromptCancellation {
                                prompt: crate::session::PromptQueueItem::new(
                                    "worker-local-restart-retry",
                                    "worker-attachment-restart-retry",
                                    &leased_agent_id,
                                    "long leased turn",
                                    crate::session::PromptStatus::Cancelling,
                                ),
                                started_next: None,
                            },
                        }
                    }
                    RelayPeerRequest::DrainLeasedRuntimeProjection { .. } if !cancelled => {
                        RelayPeerResponse::LeasedRuntimeProjectionDrained {
                            event: None,
                            projection_sequence: None,
                        }
                    }
                    RelayPeerRequest::DrainLeasedRuntimeProjection { .. } => {
                        seen.push("drain");
                        completion.clone()
                    }
                    RelayPeerRequest::ObserveLeasedGitAfter { .. } => {
                        seen.push("observe");
                        RelayPeerResponse::LeasedGitObserved {
                            provider_run_id: run.to_string(),
                            git_observations: Vec::new(),
                            workspace_live_sync_change: None,
                        }
                    }
                    other => panic!("unexpected worker request {other:?}"),
                };
                let done = matches!(
                    &request.request,
                    RelayPeerRequest::ObserveLeasedGitAfter { .. }
                );
                send_fake_worker_peer_response(
                    request,
                    &worker_id,
                    &worker_private_key,
                    &home_public_key,
                    response,
                )
                .await;
                if done {
                    return seen;
                }
            }
        });

        let runtime = &fixture.runtime;
        let owned = &runtime.owned;
        owned
            .begin_remote_prompt_cancellation_if_matches(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
                Some(&fixture.dispatch.prompt_id),
            )
            .expect("Ctrl+C starts the cancellation")
            .expect("the delivered prompt is cancelling");
        resume_the_cancellation_with_the_worker(&fixture).await;
        let seen = tokio::time::timeout(std::time::Duration::from_secs(20), server)
            .await
            .expect("the cancellation should reach the worker once it answers")
            .expect("fake worker assertions should hold");
        assert_eq!(
            seen,
            vec!["receipt lost", "receipt", "cancel", "drain", "observe"]
        );

        let settled = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let session = owned
                    .session_store
                    .get_session(&fixture.session_id)
                    .unwrap();
                if owned
                    .prompt_state_owner
                    .active_prompt_for_agent(&session, &fixture.agent_id)
                    .is_none_or(|prompt| prompt.id() != fixture.dispatch.prompt_id)
                {
                    return;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await;
        assert!(
            settled.is_ok(),
            "the cancellation settles without another user action"
        );
    }

    // MP-08 / MP-10 A10-S02 (#1065 review P1 @28edc7354): while a restarted home
    // retries its Ctrl+C, a drain follows the worker onto a successor run (provider
    // sign-in relaunch). The retry kept asking about the original run, failed the
    // binding check every time and ended the turn at home after 120 s while the
    // worker kept running the cancelled work. The cancel must reach the successor.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restarted_cancellation_follows_a_successor_run_found_by_its_drain() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let run = "worker-run-restart-first";
        let successor = "worker-run-restart-successor";
        let fixture = delivered_fixture(&relay_url, "restart-successor", run).await;
        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_public_key = fixture.home_public_key.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let leased_agent_id = fixture.leased_agent_id.clone();
        let (_, _, output_event, _) = actual_worker_output_then_completion(
            &fixture.session_id,
            &fixture.agent_id,
            &prompt_id,
        );
        let RelayPeerEvent::LeasedRuntimeProjection {
            provider_run: Some(worker_run),
            ..
        } = &output_event
        else {
            panic!("the worker projects its run");
        };
        let successor_projection = RelayPeerResponse::LeasedRuntimeProjectionDrained {
            event: Some(RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: fixture.session_id.clone(),
                home_agent_id: fixture.agent_id.clone(),
                provider_run_id: successor.to_string(),
                provider_run: Some(worker_run.clone().projected_for_home_agent_with_id(
                    successor.to_string(),
                    fixture.session_id.clone(),
                    fixture.agent_id.clone(),
                )),
                prompts: Vec::new(),
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: Vec::new(),
                claimed_steer_prompt_ids: Vec::new(),
            }),
            projection_sequence: Some(1),
        };
        let completion = projection(&fixture, successor, 2, true);
        let server = tokio::spawn(async move {
            let mut seen = Vec::new();
            let mut cancelled = false;
            loop {
                let request = receive_fake_worker_peer_request(
                    &listener,
                    &worker_id,
                    &worker_machine_id,
                    &worker_public_key,
                    &worker_private_key,
                    None,
                )
                .await;
                let response = match &request.request {
                    RelayPeerRequest::ReconcileLeasedPromptReceipt { .. }
                        if !seen.contains(&"receipt lost") =>
                    {
                        seen.push("receipt lost");
                        drop(request);
                        continue;
                    }
                    RelayPeerRequest::ReconcileLeasedPromptReceipt { .. } => {
                        seen.push("receipt");
                        RelayPeerResponse::LeasedPromptReceiptQueried {
                            receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                                home_prompt_id: prompt_id.clone(),
                                worker_provider_run_id: successor.to_string(),
                                phase:
                                    crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                                target_home_prompt_id: None,
                                execution_lease_id: Some(
                                    "lease-receipt-restart-successor".to_string(),
                                ),
                            }),
                        }
                    }
                    RelayPeerRequest::CancelLeasedPrompt {
                        home_prompt_id,
                        worker_provider_run_id,
                        ..
                    } => {
                        assert_eq!(home_prompt_id, &prompt_id);
                        assert_eq!(worker_provider_run_id, successor);
                        seen.push("cancel");
                        cancelled = true;
                        RelayPeerResponse::LeasedPromptCancelled {
                            cancellation: crate::session::PromptCancellation {
                                prompt: crate::session::PromptQueueItem::new(
                                    "worker-local-restart-successor",
                                    "worker-attachment-restart-successor",
                                    &leased_agent_id,
                                    "long leased turn",
                                    crate::session::PromptStatus::Cancelling,
                                ),
                                started_next: None,
                            },
                        }
                    }
                    RelayPeerRequest::DrainLeasedRuntimeProjection { .. }
                        if !seen.contains(&"successor") =>
                    {
                        seen.push("successor");
                        successor_projection.clone()
                    }
                    RelayPeerRequest::DrainLeasedRuntimeProjection { .. } if !cancelled => {
                        RelayPeerResponse::LeasedRuntimeProjectionDrained {
                            event: None,
                            projection_sequence: None,
                        }
                    }
                    RelayPeerRequest::DrainLeasedRuntimeProjection { .. } => {
                        seen.push("drain");
                        completion.clone()
                    }
                    RelayPeerRequest::ObserveLeasedGitAfter { .. } => {
                        seen.push("observe");
                        RelayPeerResponse::LeasedGitObserved {
                            provider_run_id: successor.to_string(),
                            git_observations: Vec::new(),
                            workspace_live_sync_change: None,
                        }
                    }
                    other => panic!("unexpected worker request {other:?}"),
                };
                let done = matches!(
                    &request.request,
                    RelayPeerRequest::ObserveLeasedGitAfter { .. }
                );
                send_fake_worker_peer_response(
                    request,
                    &worker_id,
                    &worker_private_key,
                    &home_public_key,
                    response,
                )
                .await;
                if done {
                    return seen;
                }
            }
        });

        let runtime = &fixture.runtime;
        let owned = &runtime.owned;
        owned
            .begin_remote_prompt_cancellation_if_matches(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
                Some(&fixture.dispatch.prompt_id),
            )
            .expect("Ctrl+C starts the cancellation")
            .expect("the delivered prompt is cancelling");
        resume_the_cancellation_with_the_worker(&fixture).await;
        let seen = tokio::time::timeout(std::time::Duration::from_secs(20), server)
            .await
            .expect("the cancellation should reach the successor run")
            .expect("fake worker assertions should hold");
        assert_eq!(
            seen,
            vec![
                "receipt lost",
                "successor",
                "receipt",
                "cancel",
                "drain",
                "observe"
            ]
        );
    }

    // MP-08 / MP-10 A10-S02 (amint r18): a delivery persisted by an older kernel has
    // no worker run id, so its receipt cannot be reconciled after a restart. The
    // retry must still drain the worker's output instead of leaving the turn held.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restarted_cancellation_without_a_durable_run_still_drains() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let run = "worker-run-restart-no-run";
        let fixture = delivered_fixture(&relay_url, "restart-no-run", run).await;
        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_public_key = fixture.home_public_key.clone();
        let completion = projection(&fixture, run, 1, true);
        let server = tokio::spawn(async move {
            let mut seen = Vec::new();
            loop {
                let request = receive_fake_worker_peer_request(
                    &listener,
                    &worker_id,
                    &worker_machine_id,
                    &worker_public_key,
                    &worker_private_key,
                    None,
                )
                .await;
                let response = match &request.request {
                    RelayPeerRequest::DrainLeasedRuntimeProjection { .. } => {
                        seen.push("drain");
                        completion.clone()
                    }
                    RelayPeerRequest::ObserveLeasedGitAfter { .. } => {
                        seen.push("observe");
                        RelayPeerResponse::LeasedGitObserved {
                            provider_run_id: run.to_string(),
                            git_observations: Vec::new(),
                            workspace_live_sync_change: None,
                        }
                    }
                    other => panic!("unexpected worker request {other:?}"),
                };
                let done = matches!(
                    &request.request,
                    RelayPeerRequest::ObserveLeasedGitAfter { .. }
                );
                send_fake_worker_peer_response(
                    request,
                    &worker_id,
                    &worker_private_key,
                    &home_public_key,
                    response,
                )
                .await;
                if done {
                    return seen;
                }
            }
        });

        let runtime = &fixture.runtime;
        let owned = &runtime.owned;
        owned
            .mark_active_prompt_delivery(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                None,
                None,
            )
            .expect("an older kernel recorded the delivery without its run");
        owned
            .begin_remote_prompt_cancellation_if_matches(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
                Some(&fixture.dispatch.prompt_id),
            )
            .expect("Ctrl+C starts the cancellation")
            .expect("the delivered prompt is cancelling");
        resume_the_cancellation_with_the_worker(&fixture).await;
        let seen = tokio::time::timeout(std::time::Duration::from_secs(20), server)
            .await
            .expect("the worker output should still be drained")
            .expect("fake worker assertions should hold");
        assert_eq!(seen, vec!["drain", "observe"]);
    }

    // MP-08 / MP-10 A10-S02 (amint r17 live): the binding's worker run id lived in
    // memory only, so a home restarted during a leased turn came back without it
    // and its Ctrl+C was refused as "no longer owns the delivered prompt run".
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_restarted_home_keeps_the_binding_worker_run() {
        let run = "worker-run-durable-binding";
        let worker_run = |app: &DaemonApp, agent_id: &str| {
            app.agents()
                .get_agent(agent_id)
                .expect("the home agent is restored")
                .remote_execution()
                .and_then(|binding| binding.active_worker_provider_run_id.clone())
        };
        let (config, agent_id) = {
            let fixture = delivered_fixture("ws://127.0.0.1:9", "durable-binding", run).await;
            let config = fixture.app.lock().await.config().clone();
            (config, fixture.agent_id.clone())
        };
        {
            let app = DaemonApp::bootstrap(config.clone()).expect("the home restarts");
            assert_eq!(worker_run(&app, &agent_id).as_deref(), Some(run));
            app.agents()
                .set_remote_execution_active_worker_provider_run_id(&agent_id, None)
                .expect("the worker run settles");
        }
        let app = DaemonApp::bootstrap(config).expect("the home restarts again");
        assert_eq!(worker_run(&app, &agent_id), None);
    }

    // Row 832 (r8 live, 7b): the home's program is replaced while a drain reply is on its way.
    // Its stop has interrupted the turn the reply belongs to, so the stopping program cannot
    // apply it; acknowledging it anyway let the worker drop the turn's last output, and the next
    // program settled the turn "without a text answer". The projection stays with the worker.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stopping_home_leaves_a_drained_projection_with_the_worker() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture = delivered_fixture(&relay_url, "ack-stop", "worker-run-ack").await;
        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_public_key = fixture.home_public_key.clone();
        let reply = final_text(&fixture, "HRELOAD_PART");
        let (asked, asked_rx) = tokio::sync::oneshot::channel();
        let (answer, answer_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let request = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                None,
            )
            .await;
            let _ = asked.send(acknowledged(&request.request));
            let _ = answer_rx.await;
            send_fake_worker_peer_response(
                request,
                &worker_id,
                &worker_private_key,
                &home_public_key,
                reply,
            )
            .await;
        });

        let drain = tokio::spawn({
            let runtime = fixture.runtime.clone();
            let (session_id, agent_id) = (fixture.session_id.clone(), fixture.agent_id.clone());
            async move {
                runtime
                    .drain_remote_prompt_projection_once(&session_id, &agent_id)
                    .await
            }
        });
        let asked = tokio::time::timeout(std::time::Duration::from_secs(10), asked_rx)
            .await
            .expect("the worker is asked for the projection")
            .expect("the fake worker reports the drain");
        assert_eq!(asked, 0, "nothing was acknowledged before");
        // The home stops for its hot reload before the reply arrives.
        fixture
            .runtime
            .shutdown_cleanup()
            .await
            .expect("the home stops");
        let _ = answer.send(());
        let _ = tokio::time::timeout(std::time::Duration::from_secs(10), drain)
            .await
            .expect("the drain ends once the reply arrives");
        tokio::time::timeout(std::time::Duration::from_secs(10), server)
            .await
            .expect("the fake worker answers")
            .expect("fake worker assertions should hold");

        let acknowledged = fixture
            .runtime
            .owned
            .operational_history_store
            .load_remote_projection_acknowledgement(&format!(
                "{}:{}",
                fixture.worker_id, fixture.leased_agent_id
            ))
            .expect("the acknowledgement reads");
        assert_eq!(
            acknowledged, 0,
            "the stopping home acknowledged a projection it could not apply: the worker drops the \
             turn's last output and the next program never gets it"
        );
    }

    // Design F: a leased turn's ending event is also its worker run's unbinding. No separate
    // write clears the run, and a restarted home replays the ending as the run cleared.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_restarted_home_replays_a_leased_turns_ending_as_its_unbinding() {
        let run = "worker-run-ended";
        let (config, agent_id) = {
            let fixture = delivered_fixture("ws://127.0.0.1:9", "ended-binding", run).await;
            let owned = &fixture.runtime.owned;
            let binding = owned
                .agent_store
                .get_agent(&fixture.agent_id)
                .expect("home agent should exist")
                .remote_execution()
                .cloned()
                .expect("home agent should be leased");
            owned
                .commit_remote_prompt_ending(
                    &fixture.session_id,
                    &fixture.agent_id,
                    run,
                    None,
                    None,
                    None,
                    Some((&fixture.dispatch.prompt_id, &binding)),
                )
                .expect("the ending should commit");
            assert_eq!(
                owned
                    .agent_store
                    .get_agent(&fixture.agent_id)
                    .expect("home agent should exist")
                    .remote_execution()
                    .and_then(|binding| binding.active_worker_provider_run_id.clone()),
                None,
                "the ending's commit clears the run"
            );
            let unbindings = owned
                .durable_state_store
                .load_events_by_kind("agent.updated")
                .expect("agent updates should load")
                .into_iter()
                .filter(|event| {
                    event.payload["source"] == "remote_worker_run_changed"
                        && event.payload["agent"]["remote_execution"]
                            ["active_worker_provider_run_id"]
                            .is_null()
                })
                .count();
            assert_eq!(unbindings, 0, "no write besides the ending clears the run");
            let config = fixture.app.lock().await.config().clone();
            (config, fixture.agent_id.clone())
        };
        let app = DaemonApp::bootstrap(config).expect("the home restarts");
        assert_eq!(
            app.agents()
                .get_agent(&agent_id)
                .expect("the home agent is restored")
                .remote_execution()
                .and_then(|binding| binding.active_worker_provider_run_id.clone()),
            None
        );
    }
}

// A peer's cancel of a remote turn ends the task, not the agent: whichever remote path later
// settles it keeps the recorded initiator, and only a real new owner Stop takes it over.
mod agent_issued_remote_cancel {
    use super::lost_worker_run::delivered_fixture;
    use super::*;
    use crate::durable_state::agent_lifecycle::{AgentTaskExecution, ExecutionState, Operation};

    async fn agent_attachment(fixture: &ReceiptReconciliationFixture) -> String {
        let mut app = fixture.app.lock().await;
        crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                &fixture.session_id,
                "agent:peer-reviewer",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("the peer's seat attaches")
            .id()
            .to_string()
    }

    fn turn_task(fixture: &ReceiptReconciliationFixture) -> AgentTaskExecution {
        fixture
            .runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&fixture.session_id), Some(&fixture.agent_id))
            .unwrap()
            .into_iter()
            .find(|task| task.prompt_id == fixture.dispatch.prompt_id)
            .expect("the turn's task")
    }

    fn assert_agent_cancelled(task: &AgentTaskExecution) {
        assert_eq!(task.state, ExecutionState::Cancelled, "{task:?}");
        assert_eq!(task.reason, "Stopped by an agent");
        assert!(
            !task.stopped_by_owner(),
            "later messages run on an agent-cancelled task"
        );
    }

    async fn peer_cancels(fixture: &ReceiptReconciliationFixture) {
        let peer = agent_attachment(fixture).await;
        fixture
            .runtime
            .owned
            .begin_remote_prompt_cancellation_if_matches(
                &fixture.session_id,
                &fixture.agent_id,
                &peer,
                Some(&fixture.dispatch.prompt_id),
            )
            .expect("the peer's cancel begins")
            .expect("the prompt is cancelling");
        assert_eq!(turn_task(fixture).reason, "Stopped by an agent");
    }

    #[tokio::test]
    async fn recovery_after_a_pending_ack_keeps_a_peers_cancel_of_an_owner_prompt() {
        let fixture =
            make_receipt_reconciliation_fixture("ws://127.0.0.1:9", "peer-recovery").await;
        let owned = &fixture.runtime.owned;
        let mut config = owned.config_projection.snapshot();
        config.room_agent_tools = true;
        owned.config_projection.update(config);
        let owner = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap()
            .owner_user_id()
            .to_string();
        owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner,
                room: fixture.session_id.clone(),
                agent: fixture.agent_id.clone(),
                prompt: fixture.dispatch.prompt_id.clone(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
        // The prompt is the owner's, and its delivery ACK is still pending when the peer cancels.
        peer_cancels(&fixture).await;
        owned
            .mark_active_prompt_delivery(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.prompt_id,
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some("worker-run-acked".to_string()),
                None,
            )
            .unwrap();
        owned
            .agent_store
            .set_remote_execution_active_worker_provider_run_id(
                &fixture.agent_id,
                Some("worker-run-acked".to_string()),
            )
            .unwrap();
        let mut claim = RemotePromptAgentClaim::try_acquire(
            Arc::clone(&owned.remote_prompt_recoveries),
            &fixture.session_id,
            &fixture.agent_id,
        )
        .expect("the test owns the recovery claim");
        claim.mark_active_prompt(&fixture.dispatch.prompt_id);

        fixture
            .runtime
            .resume_remote_prompt_cancellation_with_claim(
                &fixture.session_id,
                &fixture.agent_id,
                &mut claim,
            )
            .await
            .expect("recovery resumes the cancellation");
        assert_eq!(
            turn_task(&fixture).reason,
            "Stopped by an agent",
            "recovery is not a new owner Stop"
        );

        owned
            .finalize_remote_prompt_cancellation_after_worker_settled(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
                None,
            )
            .unwrap();
        assert_agent_cancelled(&turn_task(&fixture));
    }

    async fn begin_owner_turn_task(fixture: &ReceiptReconciliationFixture) {
        let owned = &fixture.runtime.owned;
        let mut config = owned.config_projection.snapshot();
        config.room_agent_tools = true;
        owned.config_projection.update(config);
        let owner = owned
            .session_store
            .get_session(&fixture.session_id)
            .unwrap()
            .owner_user_id()
            .to_string();
        owned
            .durable_state_store
            .agent_lifecycle(Operation::Begin {
                owner,
                room: fixture.session_id.clone(),
                agent: fixture.agent_id.clone(),
                prompt: fixture.dispatch.prompt_id.clone(),
                run: None,
                now: crate::session::unix_epoch_ms(),
            })
            .unwrap();
    }

    #[tokio::test]
    async fn the_dispatch_ack_keeps_a_peers_cancel_of_an_owner_prompt() {
        let fixture = make_receipt_reconciliation_fixture("ws://127.0.0.1:9", "peer-ack").await;
        begin_owner_turn_task(&fixture).await;
        // The peer cancels while the owner's prompt is still waiting for the worker's ACK.
        peer_cancels(&fixture).await;

        fixture
            .runtime
            .finish_remote_prompt_dispatch(
                fixture.dispatch.clone(),
                Ok("worker-run-peer-ack".to_string()),
            )
            .await
            .expect("the ACK settles the held dispatch");

        assert_eq!(
            turn_task(&fixture).reason,
            "Stopped by an agent",
            "settling the ACK is not a new owner Stop"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn restart_recovery_keeps_a_peers_cancel_when_the_receipt_is_active() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("fake relay listener should bind");
        let relay_url = format!("ws://{}", listener.local_addr().unwrap());
        let fixture =
            delivered_fixture(&relay_url, "peer-receipt", "worker-run-peer-receipt").await;
        peer_cancels(&fixture).await;

        let worker_id = fixture.worker_id.clone();
        let worker_machine_id = fixture.worker_machine_id.clone();
        let worker_public_key = fixture.worker_public_key.clone();
        let worker_private_key = fixture.worker_private_key.clone();
        let home_public_key = fixture.home_public_key.clone();
        let leased_agent_id = fixture.leased_agent_id.clone();
        let prompt_id = fixture.dispatch.prompt_id.clone();
        let server = tokio::spawn(async move {
            let receipt_request = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                None,
            )
            .await;
            assert!(matches!(
                &receipt_request.request,
                RelayPeerRequest::ReconcileLeasedPromptReceipt { .. }
            ));
            send_fake_worker_peer_response(
                receipt_request,
                &worker_id,
                &worker_private_key,
                &home_public_key,
                RelayPeerResponse::LeasedPromptReceiptQueried {
                    receipt: Some(crate::transport::relay_peer::LeasedPromptReceipt {
                        home_prompt_id: prompt_id,
                        worker_provider_run_id: "worker-run-peer-receipt".to_string(),
                        phase: crate::transport::relay_peer::LeasedPromptReceiptPhase::Active,
                        target_home_prompt_id: None,
                        execution_lease_id: Some("lease-receipt-peer-receipt".to_string()),
                    }),
                },
            )
            .await;
            let cancel_request = receive_fake_worker_peer_request(
                &listener,
                &worker_id,
                &worker_machine_id,
                &worker_public_key,
                &worker_private_key,
                None,
            )
            .await;
            assert!(matches!(
                &cancel_request.request,
                RelayPeerRequest::CancelLeasedPrompt { .. }
            ));
            send_fake_worker_peer_response(
                cancel_request,
                &worker_id,
                &worker_private_key,
                &home_public_key,
                RelayPeerResponse::LeasedPromptCancelled {
                    cancellation: crate::session::PromptCancellation {
                        prompt: crate::session::PromptQueueItem::new(
                            "worker-local-peer-receipt",
                            "worker-attachment-peer-receipt",
                            &leased_agent_id,
                            "the peer-cancelled prompt",
                            crate::session::PromptStatus::Cancelling,
                        ),
                        started_next: None,
                    },
                },
            )
            .await;
        });

        assert!(fixture
            .runtime
            .recover_remote_prompt_after_kernel_restart(
                &fixture.session_id,
                &fixture.agent_id,
                Some(crate::session::DurablePromptDeliveryPhase::Delivered),
                None,
            )
            .await
            .expect("restart recovery resumes the delivered cancellation"));
        server.abort();

        assert_eq!(
            turn_task(&fixture).reason,
            "Stopped by an agent",
            "re-sending the cancel after a restart is not a new owner Stop"
        );
    }

    #[tokio::test]
    async fn a_worker_that_already_settled_leaves_a_peers_cancel_agent_cancelled() {
        let fixture =
            delivered_fixture("ws://127.0.0.1:9", "peer-settled", "worker-run-settled").await;
        peer_cancels(&fixture).await;
        fixture
            .runtime
            .owned
            .finalize_remote_prompt_cancellation_after_worker_settled(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
                None,
            )
            .unwrap();
        assert_agent_cancelled(&turn_task(&fixture));
    }

    #[tokio::test]
    async fn a_silent_worker_leaves_a_peers_cancel_agent_cancelled() {
        let fixture =
            delivered_fixture("ws://127.0.0.1:9", "peer-deadline", "worker-run-silent").await;
        peer_cancels(&fixture).await;
        assert!(fixture
            .runtime
            .end_stopped_remote_prompt(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.prompt_id,
            )
            .expect("home ends the cancellation")
            .is_some());
        assert_agent_cancelled(&turn_task(&fixture));
    }

    #[tokio::test]
    async fn an_owner_stop_after_a_peers_cancel_still_wins_through_settlement() {
        let fixture =
            delivered_fixture("ws://127.0.0.1:9", "peer-then-owner", "worker-run-owner").await;
        peer_cancels(&fixture).await;
        fixture
            .runtime
            .owned
            .begin_remote_prompt_cancellation_if_matches(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
                Some(&fixture.dispatch.prompt_id),
            )
            .unwrap()
            .unwrap();
        assert_eq!(turn_task(&fixture).reason, "Stopped by you");
        fixture
            .runtime
            .owned
            .finalize_remote_prompt_cancellation_after_worker_settled(
                &fixture.session_id,
                &fixture.agent_id,
                &fixture.dispatch.source_attachment_id,
                None,
            )
            .unwrap();
        let task = turn_task(&fixture);
        assert_eq!(task.state, ExecutionState::Cancelled);
        assert!(task.stopped_by_owner());
    }
}
