// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Row 1770: a client that tells several waiting messages to go now sends the requests one behind
//! the other. They stand in the agent's line in that order, however the kernel schedules them.
use super::*;
use crate::local::SteerQueuedPromptRequest;

const PRESSES: usize = 8;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn row_1770_send_now_requests_of_one_connection_keep_their_order() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let session = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .unwrap()
        .0;
    let agent_id = crate::app::KernelSessionReadService::new(&app)
        .session_snapshot(session.id())
        .unwrap()
        .agents()[0]
        .id()
        .to_string();
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        4,
    ));
    let mut order = router.send_now_order_for_test(&agent_id).await;
    let runtime = Arc::new(KernelTransportRuntime::new(router.transport_health_store()));
    let (priority_tx, mut priority_rx) = mpsc::channel(64);
    let (event_tx, _event_rx) = mpsc::channel(8);
    let outgoing = KernelOutgoingSender::new(priority_tx, event_tx);
    let (close_tx, _close_rx) = mpsc::unbounded_channel();
    let connection_state = Arc::new(Mutex::new(ConnectionState {
        same_computer: false,
        local_terminal_id: "row-1770".into(),
        terminal_lifetime: Default::default(),
        browser_terminal_contexts: Default::default(),
        subscription: None,
        watch_task: None,
        resource_watch: None,
        outside_wait_requests: Default::default(),
        local_owner_cloud_bootstrap_requests: Default::default(),
    }));
    let admission = InboundRequestAdmission::new(MIN_PROCESS_INBOUND_REQUEST_LIMIT);
    let permits = Arc::new(Semaphore::new(CONNECTION_INBOUND_REQUEST_LIMIT));
    let close_requested = Arc::new(AtomicBool::new(false));
    let bound_grant = Arc::default();
    for round in 0..50 {
        let pressed = (0..PRESSES)
            .map(|press| format!("message-{round}-{press}"))
            .collect::<Vec<_>>();
        for prompt_id in &pressed {
            let payload = serde_json::to_vec(&KernelIncomingFrame::Request {
                request_id: prompt_id.clone(),
                command_id: None,
                causation_id: None,
                correlation_id: None,
                kernel: None,
                request: LocalDaemonRequest::SteerQueuedPrompt(SteerQueuedPromptRequest {
                    session_id: session.id().into(),
                    attachment_id: "attachment".into(),
                    target_agent_id: agent_id.clone(),
                    prompt_id: prompt_id.clone(),
                }),
            })
            .unwrap();
            handle_incoming_payload(
                IncomingConnection {
                    runtime: &runtime,
                    router: &router,
                    connection_state: &connection_state,
                    inbound_request_admission: &admission,
                    connection_inbound_request_permits: &permits,
                    outgoing_tx: &outgoing,
                    close_tx: &close_tx,
                    close_requested: &close_requested,
                    connection_class: KernelConnectionClass::Terminal,
                    peer: None,
                    access_job_token: None,
                    agent_holder: None,
                    bound_grant: &bound_grant,
                },
                &payload,
            )
            .await;
        }
        let mut lined_up = Vec::new();
        for _ in 0..PRESSES {
            lined_up.push(
                timeout(Duration::from_secs(5), order.recv())
                    .await
                    .expect("every request reaches the agent's line")
                    .unwrap(),
            );
            // The answer: the line of this test takes no message, so the request is refused.
            timeout(Duration::from_secs(5), priority_rx.recv())
                .await
                .expect("every request is answered");
        }
        assert_eq!(lined_up, pressed, "round {round}");
    }
}
