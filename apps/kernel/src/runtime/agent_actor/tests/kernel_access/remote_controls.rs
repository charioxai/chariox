use std::sync::Arc;
use tokio::sync::Mutex;
use tokio::time::{timeout, Duration};

use crate::agent::RemoteAgentBinding;
use crate::attachment::{AttachRequest, ClientCapabilityLevel};
use crate::durable_state::agent_lifecycle::{self, InboxEvent};
use crate::local::{
    CancelActivePromptRequest, CompletePromptRequest, KernelConnectionClass, LocalDaemonRequest,
    LocalDaemonResponse, SteerQueuedPromptRequest,
};
use crate::provider::ProviderRunOperationLanes;
use crate::runtime::agent_actor::AgentRuntime;
use crate::runtime::command::KernelCommand;
use crate::runtime::session_actor::FocusedAgentProjection;
use crate::runtime::state::KernelRuntimeState;
use crate::session::{PromptQueueItem, PromptStatus};
use crate::test_support::TestWorktree;
use crate::transport::{
    relay_crypto,
    relay_peer::{RelayPeerRequest, RelayPeerResponse, RELAY_PEER_PROTOCOL_VERSION},
};
use crate::{DaemonApp, DaemonConfig, DaemonError};
use chariox_relay::protocol::RelayEnvelope;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message;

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

#[tokio::test]
async fn kernel_access_committed_remote_cancellation_survives_revocation_at_app_wait() {
    assert_revoked_remote_control(RemoteControl::Cancel).await;
}

#[tokio::test]
async fn kernel_access_revocation_refuses_remote_steering_waiting_for_app_lock() {
    assert_revoked_remote_control(RemoteControl::Steer).await;
}

#[tokio::test]
async fn kernel_access_revocation_refuses_remote_completion_waiting_for_app_lock() {
    assert_revoked_remote_control(RemoteControl::Complete).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RemoteControl {
    Cancel,
    Steer,
    Complete,
}

/// A home whose agent works on the `worker` machine, on a lease made when that machine spoke
/// `format`: the first of `prompts` is its turn, the others wait.
fn home_with_agent_on(
    worktree: &TestWorktree,
    worker: &WorkerSpy,
    format: u32,
    prompts: &[&str],
) -> (
    DaemonApp,
    crate::session::RuntimeSession,
    crate::agent::AgentInstance,
    crate::attachment::RuntimeAttachment,
) {
    let mut config = DaemonConfig::for_tests();
    config.relay_url = Some(worker.url.clone());
    config.relay_token = Some("remote-control-fixture".into());
    if matches!(*worker.format.lock().unwrap(), FormatAnswer::Silence) {
        config.relay_request_timeout_ms = 2_000;
    }
    let mut daemon = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut daemon)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut daemon)
        .attach(AttachRequest::new(
            session.id(),
            "remote-holder",
            ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    daemon
        .agents_mut()
        .bind_remote_execution(
            agent.id(),
            RemoteAgentBinding {
                worker_kernel_id: "worker".into(),
                worker_machine_id: "fixture-machine".into(),
                execution_lease_id: "fixture-lease".into(),
                leased_agent_id: "leased-agent".into(),
                active_worker_provider_run_id: Some("worker-run".into()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(format),
                worker_worktree_id: None,
            },
        )
        .unwrap();
    // Seed owned home prompt state without dispatching a worker submission.
    for text in prompts {
        let prompt = PromptQueueItem::new(
            daemon.sessions_mut().reserve_prompt_id(),
            attachment.id(),
            agent.id(),
            *text,
            PromptStatus::Queued,
        );
        daemon
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .unwrap();
    }
    (daemon, session, agent, attachment)
}

async fn assert_revoked_remote_control(operation: RemoteControl) {
    let worktree = TestWorktree::new("access-remote-control");
    let worker = WorkerSpy::new(RELAY_PEER_PROTOCOL_VERSION);
    let prompts: &[&str] = if operation == RemoteControl::Complete {
        &["active"]
    } else {
        &["active", "steering"]
    };
    let (mut daemon, session, agent, attachment) =
        home_with_agent_on(&worktree, &worker, RELAY_PEER_PROTOCOL_VERSION, prompts);
    if operation == RemoteControl::Cancel {
        let prompt = daemon
            .prompt_state_owner()
            .active_prompt_for_agent(&session, agent.id())
            .unwrap();
        daemon
            .mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some("worker-run".into()),
                None,
            )
            .unwrap();
    }
    let projection = daemon.session_state_projection_store();
    let agent_projection = daemon.agent_runtime_projection_store();
    let prompts = daemon.prompt_state_owner();
    let app = Arc::new(Mutex::new(daemon));
    let mut state = owned_runtime_state(&app).await;
    let probe = Arc::new(tokio::sync::Notify::new());
    state.observe_app_lock_wait_for_test(probe.clone());
    let before = state.session_snapshot(session.id()).await.unwrap();
    let active_id = before
        .active_prompt_for_agent(agent.id())
        .unwrap()
        .id()
        .to_owned();
    let queued_id = before
        .queued_prompts_for_agent(agent.id())
        .and_then(|prompts| prompts.front())
        .map(|prompt| prompt.id().to_owned());
    let grant = state.insert_access_grant_for_test(session.id());
    let runtime = AgentRuntime::new(
        state.clone(),
        ProviderRunOperationLanes::default(),
        FocusedAgentProjection::default(),
        projection,
        agent_projection,
        prompts,
        Default::default(),
    );
    let local_request = if operation == RemoteControl::Complete {
        LocalDaemonRequest::CompletePrompt(CompletePromptRequest {
            session_id: session.id().into(),
        })
    } else if operation == RemoteControl::Steer {
        LocalDaemonRequest::SteerQueuedPrompt(SteerQueuedPromptRequest {
            session_id: session.id().into(),
            attachment_id: attachment.id().into(),
            target_agent_id: agent.id().into(),
            prompt_id: queued_id.clone().unwrap(),
        })
    } else {
        LocalDaemonRequest::CancelActivePrompt(CancelActivePromptRequest {
            session_id: session.id().into(),
            attachment_id: attachment.id().into(),
            target_agent_id: Some(agent.id().into()),
            expected_prompt_id: Some(active_id.clone()),
            expected_stop_ends: None,
        })
    };
    let mut command =
        KernelCommand::from_local_request("external-remote-control", None, None, &local_request);
    command.caller.connection_class = Some(KernelConnectionClass::ExternalAgent);
    command.caller.caller_id = grant.clone();
    // MP-08 / MP-10 / MP-11: stale and foreign exact-prompt controls stay home.
    if operation == RemoteControl::Cancel {
        let mut stale = match local_request.clone() {
            LocalDaemonRequest::CancelActivePrompt(request) => request,
            _ => unreachable!(),
        };
        stale.expected_prompt_id = Some("settled-prompt-A".into());
        assert!(matches!(
            runtime
                .dispatch_prompt_cancel(&command, stale.clone())
                .await,
            Err(DaemonError::NoActivePrompt { .. })
        ));
        stale.expected_prompt_id = Some(active_id.clone());
        stale.attachment_id = "foreign-attachment".into();
        assert!(runtime
            .dispatch_prompt_cancel(&command, stale)
            .await
            .is_err());
        assert_eq!(worker.request_count(), 0);
        assert_eq!(state.session_snapshot(session.id()).await.unwrap(), before);
    }
    let locked_app = app.lock().await;
    let pending = tokio::spawn({
        let runtime = runtime.clone();
        let request = local_request.clone();
        async move { dispatch_control(&runtime, &command, request).await }
    });
    timeout(Duration::from_secs(3), probe.notified())
        .await
        .unwrap();
    state
        .revoke_kernel_access(None, Some(&grant), "explicit_revoke")
        .unwrap();
    drop(locked_app);
    let result = timeout(Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();
    let after = state.session_snapshot(session.id()).await.unwrap();
    if operation == RemoteControl::Cancel
        && after
            .active_prompt_for_agent(agent.id())
            .is_none_or(|prompt| prompt.id() != active_id)
    {
        // The worker had no time to answer within the grace of a Stop, so the home ended the turn
        // itself. The committed stop is not lost: it reached the worker or is still owed to it.
        let owed = state.unstopped_worker_runs_for_test();
        assert!(
            owed == 1 || worker.request_count() > 0,
            "a committed cancellation reaches the worker despite the revocation"
        );
        let next = after
            .active_prompt_for_agent(agent.id())
            .into_iter()
            .chain(
                after
                    .queued_prompts_for_agent(agent.id())
                    .into_iter()
                    .flatten(),
            )
            .filter(|prompt| prompt.prompt() == "steering")
            .count();
        assert_eq!(next, 1, "the waiting message is kept once");
        result.unwrap();
        return;
    }
    assert_eq!(
        worker.request_count(),
        usize::from(operation == RemoteControl::Cancel),
        "only an already committed cancellation may reach the worker after revocation"
    );
    assert_eq!(
        after.active_prompt_for_agent(agent.id()).unwrap().id(),
        active_id
    );
    assert_eq!(
        after.active_prompt_for_agent(agent.id()).unwrap().status(),
        if operation == RemoteControl::Cancel {
            PromptStatus::Cancelling
        } else {
            before.active_prompt_for_agent(agent.id()).unwrap().status()
        }
    );
    if let Some(queued_id) = queued_id {
        assert!(after
            .queued_prompts_for_agent(agent.id())
            .unwrap()
            .iter()
            .any(|prompt| prompt.id() == queued_id));
    }
    if operation == RemoteControl::Cancel {
        result.unwrap();
        return;
    }
    let error = result.unwrap_err();
    assert!(
        error.to_string().contains("grant revoked or expired"),
        "{error}"
    );
    let terminal =
        KernelCommand::from_local_request("terminal-remote-control", None, None, &local_request);
    dispatch_control(&runtime, &terminal, local_request)
        .await
        .unwrap();
    assert_eq!(
        worker.request_count(),
        1,
        "terminal control must reach the worker"
    );
}

/// A home whose agent runs a turn on another machine while one more message waits.
struct HomeWithWaitingMessage {
    _worktree: TestWorktree,
    state: KernelRuntimeState,
    store: crate::durable_state::DurableKernelStateStore,
    runtime: AgentRuntime,
    room: String,
    agent: String,
    request: LocalDaemonRequest,
}

impl HomeWithWaitingMessage {
    async fn new(worker: &WorkerSpy, leased_at: u32, a_guest_wrote: bool) -> Self {
        let worktree = TestWorktree::new("remote-steer-writer");
        let (daemon, session, agent, attachment) =
            home_with_agent_on(&worktree, worker, leased_at, &["active", "steering"]);
        let projection = daemon.session_state_projection_store();
        let agent_projection = daemon.agent_runtime_projection_store();
        let prompts = daemon.prompt_state_owner();
        let store = daemon.durable_state_store();
        let app = Arc::new(Mutex::new(daemon));
        let state = owned_runtime_state(&app).await;
        if a_guest_wrote {
            state
                .note_someone_writes(
                    session.id(),
                    agent.id(),
                    Ok((crate::session::PromptWriter::Guest, None)),
                )
                .expect("the turn runs");
        }
        let runtime = AgentRuntime::new(
            state.clone(),
            ProviderRunOperationLanes::default(),
            FocusedAgentProjection::default(),
            projection,
            agent_projection,
            prompts,
            Default::default(),
        );
        let room = state.session_snapshot(session.id()).await.unwrap();
        let waiting = room
            .queued_prompts_for_agent(agent.id())
            .and_then(|prompts| prompts.front())
            .unwrap();
        Self {
            _worktree: worktree,
            state,
            store,
            runtime,
            room: session.id().into(),
            agent: agent.id().into(),
            request: LocalDaemonRequest::SteerQueuedPrompt(SteerQueuedPromptRequest {
                session_id: session.id().into(),
                attachment_id: attachment.id().into(),
                target_agent_id: agent.id().into(),
                prompt_id: waiting.id().into(),
            }),
        }
    }

    /// Sends the waiting message into the turn.
    async fn steer(&self) -> Result<LocalDaemonResponse, DaemonError> {
        let command = KernelCommand::from_local_request("steer-writer", None, None, &self.request);
        dispatch_control(&self.runtime, &command, self.request.clone()).await
    }

    async fn waiting(&self) -> PromptQueueItem {
        let room = self.state.session_snapshot(&self.room).await.unwrap();
        let waiting = room.queued_prompts_for_agent(&self.agent).unwrap();
        assert_eq!(waiting.len(), 1, "the message waits once: {waiting:?}");
        waiting[0].clone()
    }

    /// An agent of a guest writes an urgent message, which goes into the turn at once.
    async fn a_guests_agent_writes(&self) -> InboxEvent {
        let mut message = agent_lifecycle::occurrence(
            &self.room,
            &self.agent,
            "of-a-guest",
            "steer-writer",
            "message",
            serde_json::json!({"message": "words of a guest", "for_a_guest": true}),
        );
        message.urgent = true;
        self.store
            .agent_lifecycle(agent_lifecycle::Operation::Occur(message))
            .unwrap();
        self.state
            .deliver_agent_inbox_for_test(&self.room, &self.agent)
            .await
            .unwrap();
        let mut inbox = self.store.agent_inbox(&self.room, &self.agent, 0).unwrap();
        assert_eq!(inbox.len(), 1, "{inbox:?}");
        inbox.remove(0)
    }
}

/// A waiting message sent into a running leased turn marks `for_a_guest: true` when a guest wrote
/// it or wrote in the turn, and omits it when only the person wrote.
#[tokio::test]
async fn a_guests_message_into_a_running_turn_marks_for_a_guest_and_the_persons_does_not() {
    let peer = crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION;
    let worker = WorkerSpy::new(peer);
    let home = HomeWithWaitingMessage::new(&worker, peer, false).await;
    home.steer().await.unwrap();
    assert_eq!(worker.steered().get("for_a_guest"), None);

    let worker = WorkerSpy::new(peer);
    let home = HomeWithWaitingMessage::new(&worker, peer, true).await;
    home.steer().await.unwrap();
    assert_eq!(worker.steered()["for_a_guest"], true);
}

/// Once the message itself went out, a lost answer leaves it in doubt: it may be in the turn.
#[tokio::test]
async fn a_guests_message_whose_own_answer_is_lost_stays_in_doubt() {
    let peer = crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION;
    let worker = WorkerSpy::new(peer);
    worker
        .loses_steer_answers
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let home = HomeWithWaitingMessage::new(&worker, peer, true).await;
    let error = home.steer().await.unwrap_err();
    assert!(
        matches!(
            error,
            DaemonError::RemoteQueuedSteerUnconfirmed { held: true, .. }
        ),
        "{error}"
    );
    assert_eq!(worker.steered()["for_a_guest"], true);
    assert!(home
        .waiting()
        .await
        .remote_steer_outcome_uncertainty()
        .is_some());

    let worker = WorkerSpy::new(peer);
    worker
        .loses_steer_answers
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let home = HomeWithWaitingMessage::new(&worker, peer, false).await;
    let event = home.a_guests_agent_writes().await;
    assert_eq!(event.state, "uncertain", "{event:?}");
    assert_eq!(worker.steered()["for_a_guest"], true);
}

async fn dispatch_control(
    runtime: &AgentRuntime,
    command: &KernelCommand,
    request: LocalDaemonRequest,
) -> Result<LocalDaemonResponse, DaemonError> {
    match request {
        LocalDaemonRequest::CompletePrompt(request) => {
            runtime.dispatch_prompt_complete(command, request).await
        }
        LocalDaemonRequest::CancelActivePrompt(request) => {
            runtime.dispatch_prompt_cancel(command, request).await
        }
        LocalDaemonRequest::SteerQueuedPrompt(request) => {
            runtime.dispatch_prompt_steer_queued(command, request).await
        }
        _ => unreachable!(),
    }
}

/// What the worker answers when it is asked for its format.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)]
enum FormatAnswer {
    Speaks(u32),
    Silence,
    ToAnotherQuestion(u32),
    WithoutFormat,
}

// Exercise the real discovery and encrypted peer-request wire surfaces. The
// worker records decoded control requests and acknowledges them without a provider.
struct WorkerSpy {
    url: String,
    requests: Arc<std::sync::Mutex<usize>>,
    steered: Arc<std::sync::Mutex<Vec<Value>>>,
    format: Arc<std::sync::Mutex<FormatAnswer>>,
    loses_steer_answers: Arc<std::sync::atomic::AtomicBool>,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl WorkerSpy {
    fn new(speaks: u32) -> Self {
        Self::answering(FormatAnswer::Speaks(speaks))
    }

    fn answering(format: FormatAnswer) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let requests = Arc::new(std::sync::Mutex::new(0));
        let counter = requests.clone();
        let steered = Arc::new(std::sync::Mutex::new(Vec::new()));
        let steers = steered.clone();
        let format = Arc::new(std::sync::Mutex::new(format));
        let answers = format.clone();
        let loses_steer_answers = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let loses = loses_steer_answers.clone();
        let (shutdown, stopped) = tokio::sync::oneshot::channel();
        let thread = std::thread::spawn(move || {
            tokio::runtime::Runtime::new().unwrap().block_on(async move {
                let worker = DaemonConfig::for_tests();
                let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                tokio::pin!(stopped);
                loop {
                    let stream = tokio::select! { _ = &mut stopped => break, accepted = listener.accept() => accepted.unwrap().0 };
                    tokio::select! {
                        _ = &mut stopped => break,
                        _ = async {
                    let mut socket = crate::transport::relay_socket_connect::accept_as_relay(stream).await.unwrap();
                    let first = receive(&mut socket).await;
                    match first {
                        RelayEnvelope::ClientMetadataRequest { request_id, .. } => {
                            let presence = serde_json::from_value(serde_json::json!({"kernel_id":"worker", "machine_id":"fixture-machine", "public_key":worker.relay_public_key})).unwrap();
                            send(&mut socket, RelayEnvelope::ClientMetadataResponse { request_id, machines: None, kernels: None, kernel: Some(presence), error: None }).await;
                        }
                        RelayEnvelope::DaemonRegister { registration, .. } => {
                            let RelayEnvelope::DaemonPeerRequest { request_id, encrypted_request, .. } = receive(&mut socket).await else { panic!("expected peer request") };
                            let decoded = relay_crypto::decrypt_payload_for_private_key(&worker.relay_private_key, &encrypted_request).unwrap();
                            let request: RelayPeerRequest = serde_json::from_slice(&decoded.plaintext).unwrap();
                            if matches!(&request, RelayPeerRequest::SteerLeasedPrompt { .. }) {
                                steers.lock().unwrap().push(serde_json::from_slice(&decoded.plaintext).unwrap());
                            }
                            if !matches!(&request, RelayPeerRequest::DrainLeasedRuntimeProjection { .. } | RelayPeerRequest::Ping { .. }) {
                                *counter.lock().unwrap() += 1;
                            }
                            let response = match request {
                                RelayPeerRequest::Ping { value } => {
                                    let answer = *answers.lock().unwrap();
                                    let (value, format) = match answer {
                                        FormatAnswer::Speaks(format) => (value, Some(format)),
                                        FormatAnswer::ToAnotherQuestion(format) => ("another question".into(), Some(format)),
                                        FormatAnswer::WithoutFormat => (value, None),
                                        FormatAnswer::Silence => {
                                            // The line stays open until the asker gives up.
                                            while matches!(socket.next().await, Some(Ok(_))) {}
                                            return;
                                        }
                                    };
                                    RelayPeerResponse::Pong { value, daemon_id: "worker".into(), relay_peer_protocol_version: format }
                                }
                                RelayPeerRequest::SteerLeasedPrompt { .. } if loses.load(std::sync::atomic::Ordering::SeqCst) => return,
                                RelayPeerRequest::ReconcileLeasedPromptSteerReceipt { .. } => RelayPeerResponse::LeasedPromptReceiptQueried { receipt: None },
                                RelayPeerRequest::DrainLeasedRuntimeProjection { .. } => RelayPeerResponse::LeasedRuntimeProjectionDrained { event: None, projection_sequence: None },
                                RelayPeerRequest::CompleteLeasedPrompt { .. } => RelayPeerResponse::LeasedPromptCompleted {
                                    provider_run_id: Some("worker-run".into()), provider_diagnostic: None, provider_termination: None,
                                    git_observations: vec![], workspace_live_sync_change: None,
                                    completion: crate::session::PromptCompletion { completed: PromptQueueItem::new("worker-active", "worker-attachment", "leased-agent", "active", PromptStatus::Completed), started_next: None },
                                },
                                RelayPeerRequest::CancelLeasedPrompt { .. } => RelayPeerResponse::LeasedPromptCancelled { cancellation: crate::session::PromptCancellation { prompt: PromptQueueItem::new("worker-active", "worker-attachment", "leased-agent", "active", PromptStatus::Cancelling), started_next: None } },
                                RelayPeerRequest::SteerLeasedPrompt { steer_id, .. } => RelayPeerResponse::LeasedPromptSteered { provider_run_id: "worker-run".into(), steer_id, replayed: false },
                                _ => panic!("unexpected worker request"),
                            };
                            send(&mut socket, RelayEnvelope::DaemonPeerResponse { request_id, from_daemon_id: "worker".into(), encrypted_response: Some(relay_crypto::encrypt_payload_for_peer(&worker.relay_private_key, &registration.public_key, &serde_json::to_vec(&response).unwrap()).unwrap()), error: None }).await;
                        }
                        _ => panic!("unexpected relay request"),
                    }
                    let _ = socket.close(None).await;
                        } => {}
                    }
                }
            });
        });
        Self {
            url,
            requests,
            steered,
            format,
            loses_steer_answers,
            shutdown: Some(shutdown),
            thread: Some(thread),
        }
    }

    /// The messages this machine was sent into a running turn, as they travelled.
    fn steers(&self) -> Vec<Value> {
        self.steered.lock().unwrap().clone()
    }

    /// The one message this machine was sent into a running turn.
    fn steered(&self) -> Value {
        let steered = self.steers();
        assert_eq!(steered.len(), 1, "{steered:?}");
        steered[0].clone()
    }

    fn request_count(&self) -> usize {
        *self.requests.lock().unwrap()
    }
}

impl Drop for WorkerSpy {
    fn drop(&mut self) {
        let _ = self.shutdown.take().unwrap().send(());
        let _ = self.thread.take().unwrap().join();
    }
}

async fn receive(
    socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
) -> RelayEnvelope {
    let message = timeout(Duration::from_secs(3), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

async fn send(
    socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    envelope: RelayEnvelope,
) {
    socket
        .send(Message::Text(
            serde_json::to_string(&envelope).unwrap().into(),
        ))
        .await
        .unwrap();
}
