// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::local::{GetPersonInboxRequest, PersonInboxCard};
use crate::session::{RuntimeSession, DEFAULT_LOCAL_USER_ID};
use crate::transport::kernel_protocol::KernelEvent;

/// The revision and card ids of the next Inbox snapshot the watch pushes, within 2 s (well under
/// the 10 s unsignalled interval).
async fn next_snapshot(
    events: &mut tokio::sync::mpsc::UnboundedReceiver<KernelEvent>,
) -> (String, Vec<String>) {
    loop {
        let event = tokio::time::timeout(std::time::Duration::from_secs(2), events.recv())
            .await
            .expect("an Inbox change within 2 s, not the 10 s unsignalled interval")
            .unwrap();
        if let KernelEvent::KernelResourceChanged { revision, body, .. } = event {
            let body = serde_json::to_value(body).unwrap();
            let cards = body["snapshot"]["data"]["cards"]
                .as_array()
                .expect("an Inbox snapshot")
                .iter()
                .map(|card| card["card_id"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>();
            return (revision, cards);
        }
    }
}

async fn next_cards(events: &mut tokio::sync::mpsc::UnboundedReceiver<KernelEvent>) -> Vec<String> {
    next_snapshot(events).await.1
}

fn room(owner: &str) -> RuntimeSession {
    let mut session = RuntimeSession::new(
        format!("inbox-room-{:016x}", rand::random::<u64>()),
        crate::session::ProjectId::test(),
        None,
        "workspace",
        "worktree",
        "machine",
        "kernel",
    );
    session.set_owner_user_id(owner);
    session
}

fn decision(id: &str) -> RuntimeInteraction {
    RuntimeInteraction::for_kernel_operation(
        id,
        format!("operation-{id}"),
        "Install App?",
        "Review this release",
        vec![
            RuntimeInteractionChoice::new("deny", "Cancel", "deny", None),
            RuntimeInteractionChoice::new("allow", "Install", "allow", None),
        ],
    )
}

async fn inbox(router: &CommandRouter) -> Vec<PersonInboxCard> {
    let request = LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest);
    let command = KernelCommand::from_local_request("inbox", None, None, &request);
    match router.dispatch(command, request).await.unwrap() {
        LocalDaemonResponse::PersonInbox { cards, .. } => cards,
        other => panic!("expected the Inbox, got {other:?}"),
    }
}

/// After the update from v0.1.0 the Notification Center opens with what was in it.
#[tokio::test]
async fn row_1802_the_inbox_of_v0_1_0_opens_after_the_update() {
    let config = DaemonConfig::for_tests();
    let session = room(DEFAULT_LOCAL_USER_ID);
    let path = config.durable_state_path();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let released = rusqlite::Connection::open(&path).unwrap();
    // The table as v0.1.0 leaves it.
    released
        .execute_batch(
            "CREATE TABLE person_inbox_notices (
                card_id TEXT PRIMARY KEY, owner_user_id TEXT NOT NULL, session_id TEXT NOT NULL,
                agent_id TEXT NOT NULL, title TEXT NOT NULL, body TEXT, link TEXT,
                priority TEXT NOT NULL, created_at_ms INTEGER NOT NULL, read INTEGER NOT NULL,
                folded INTEGER NOT NULL, dismissed INTEGER NOT NULL DEFAULT 0, seen_at_ms INTEGER
            );",
        )
        .unwrap();
    released
        .execute(
            "INSERT INTO person_inbox_notices VALUES
             ('notice_1', ?1, ?2, 'agent-1', 'Call with Mia', 'She comes on Friday', NULL, 'normal', ?3, 0, 0, 0, NULL)",
            rusqlite::params![
                DEFAULT_LOCAL_USER_ID,
                session.id(),
                crate::session::unix_epoch_ms() as i64
            ],
        )
        .unwrap();
    drop(released);

    let app = DaemonApp::bootstrap(config).unwrap();
    let id = session.id().to_owned();
    app.sessions_mut().restore_session(session);
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let cards = inbox(&router).await;
    assert_eq!(card_ids(&cards), [(id.as_str(), "notice_1")]);
    let shown = serde_json::to_string(&cards).unwrap();
    assert!(shown.contains("She comes on Friday"), "{shown}");
}

fn card_ids(cards: &[PersonInboxCard]) -> Vec<(&str, &str)> {
    cards
        .iter()
        .map(|card| (card.session_id.as_str(), card.card_id.as_str()))
        .collect()
}

#[tokio::test]
async fn the_inbox_lists_the_owners_cards_from_every_room_newest_first_and_drops_an_answered_one() {
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let (first, second, guest) = (
        room(DEFAULT_LOCAL_USER_ID),
        room(DEFAULT_LOCAL_USER_ID),
        room("someone-else"),
    );
    let ids = [first.id(), second.id(), guest.id()].map(str::to_owned);
    for session in [first, second, guest] {
        app.sessions_mut().restore_session(session);
    }
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let mut pending = Vec::new();
    for (session, owner, id) in [
        (&ids[0], DEFAULT_LOCAL_USER_ID, "older"),
        (&ids[2], "someone-else", "guest"),
        (&ids[1], DEFAULT_LOCAL_USER_ID, "newer"),
    ] {
        pending.push(
            router
                .runtime_state
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                    session,
                    owner,
                    decision(id),
                )
                .await
                .unwrap(),
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }

    let cards = inbox(&router).await;
    assert_eq!(
        card_ids(&cards),
        [(ids[1].as_str(), "newer"), (ids[0].as_str(), "older")],
        "the owner's Rooms only, newest first"
    );

    let request =
        LocalDaemonRequest::RespondToInteraction(crate::local::RespondToInteractionRequest {
            session_id: ids[1].clone(),
            interaction_id: "newer".into(),
            choice_id: "allow".into(),
            custom_reply: None,
            passkey: None,
            passkey_remember_minutes: None,
        });
    let mut command = KernelCommand::from_local_request("answer", None, None, &request);
    command.caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
    router.dispatch(command, request).await.unwrap();
    assert_eq!(
        card_ids(&inbox(&router).await),
        [(ids[0].as_str(), "older")]
    );
}

#[tokio::test]
async fn a_watched_inbox_gets_a_raised_card_and_its_answer_within_two_seconds() {
    use crate::transport::kernel_resource_feed::{
        run_kernel_resource_feed, submit_watch_set, watch_inbox,
    };
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let session = room(DEFAULT_LOCAL_USER_ID);
    let session_id = session.id().to_owned();
    app.sessions_mut().restore_session(session);
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        1,
    ));
    let (watches, updates) = watch_inbox();
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(run_kernel_resource_feed(
        Arc::clone(&router),
        crate::runtime::command::KernelCommandSource::RelayClient,
        updates,
        std::time::Duration::from_secs(60),
        move |event| {
            let sent = events_tx.send(event).is_ok();
            async move { sent }
        },
    ));
    let owner = crate::runtime::command::KernelCaller::for_relay_request(Some(
        chariox_relay::protocol::RelayCallerIdentity {
            realm_id: "test".into(),
            subject: "client-owner".into(),
            subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
            expires_at_ms: u64::MAX,
            token_id: None,
            user_id: Some(DEFAULT_LOCAL_USER_ID.into()),
            public_key_thumbprint: None,
        },
    ));
    let watch = crate::local::KernelResourceWatch {
        resource: "person_inbox".into(),
        params: serde_json::json!({}),
        known_revision: None,
    };
    let refused = submit_watch_set(&watches, vec![watch], owner)
        .await
        .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    assert!(next_cards(&mut events).await.is_empty());

    let _pending = router
        .runtime_state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &session_id,
            DEFAULT_LOCAL_USER_ID,
            decision("raised"),
        )
        .await
        .unwrap();
    assert_eq!(next_cards(&mut events).await, ["raised"]);

    router
        .runtime_state
        .resolve_terminal_runtime_interaction(
            &session_id,
            "raised",
            "allow",
            None,
            Some(DEFAULT_LOCAL_USER_ID),
        )
        .await
        .unwrap();
    assert!(next_cards(&mut events).await.is_empty());

    let session = router
        .runtime_state
        .list_session_health_snapshots()
        .into_iter()
        .find(|session| session.id() == session_id)
        .unwrap();
    let card_id = crate::runtime::person_inbox::notify_person(
        &router.runtime_state,
        &session,
        "agent",
        DEFAULT_LOCAL_USER_ID,
        crate::runtime::person_inbox::PersonNotice {
            title: "Review done".into(),
            body: None,
            link: None,
            priority: crate::local::PersonInboxPriority::Normal,
        },
    )
    .unwrap();
    let (noticed, cards) = next_snapshot(&mut events).await;
    assert_eq!(
        cards,
        [card_id.as_str()],
        "a notice wakes the watched Inbox at once"
    );

    // What a subscription move, pause or removal records: the cards stay as they are.
    router.runtime_state.record_person_inbox_change();
    let (moved, cards) = next_snapshot(&mut events).await;
    assert_eq!(cards, [card_id]);
    assert_ne!(
        moved, noticed,
        "every client reads its Subscriptions again when one of them changes"
    );
}

/// Held and failed runs stay in Workflows; reading the Inbox never settles a run.
#[tokio::test]
async fn held_and_failed_workflow_runs_stay_in_workflows_without_an_inbox_card() {
    use crate::session::{
        WorkflowFailureEvent, WorkflowFailureKind, WorkflowNodeRun, WorkflowNodeRunStatus,
        WorkflowNodeWaitingReason, WorkflowRun, WorkflowRunStatus,
    };
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let session = room(DEFAULT_LOCAL_USER_ID);
    let session_id = session.id().to_owned();
    app.sessions_mut().restore_session(session);
    let workflow = app
        .sessions_mut()
        .create_workflow(&session_id, Some("release-pipeline".into()))
        .unwrap();
    let mut session = app.sessions_mut().get_session(&session_id).unwrap();
    for (run_id, kind) in [
        ("run-ok", "done"),
        ("run-failed", "failed"),
        ("run-3", "held"),
    ] {
        let mut run = WorkflowRun::new(
            run_id,
            workflow.id(),
            "endpoint",
            "node",
            None,
            None,
            vec![],
            vec![],
        );
        match kind {
            "failed" => {
                run.add_failure_event(WorkflowFailureEvent::new(
                    WorkflowFailureKind::StepNeedsHelp,
                    "node-run",
                    vec![],
                    "the deploy step needs a person",
                ));
                run.set_status(WorkflowRunStatus::Failed);
            }
            "held" => {
                let mut node_run = WorkflowNodeRun::new(
                    "node-run-held",
                    "node",
                    "agent",
                    0,
                    WorkflowNodeRunStatus::Ready,
                );
                node_run
                    .set_waiting_reason(WorkflowNodeWaitingReason::ProviderProfileUnauthenticated);
                run.add_node_run(node_run);
                run.set_status(WorkflowRunStatus::Running);
            }
            _ => run.set_status(WorkflowRunStatus::Completed),
        }
        session.create_workflow_run(run);
    }
    let expected_runs = session.workflow_runs().to_vec();
    app.sessions_mut().restore_session(session);
    let shared_app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(shared_app.clone(), 1);

    let cards = inbox(&router).await;
    assert!(
        cards.is_empty(),
        "neither held nor failed runs create an Inbox card"
    );
    assert_eq!(
        shared_app
            .lock()
            .await
            .sessions()
            .get_session(&session_id)
            .unwrap()
            .workflow_runs(),
        expected_runs,
        "reading Inbox preserves every run's state, attention and recovery details"
    );

    let open = LocalDaemonRequest::ClearWorkflowRunAttention(
        crate::local::ClearWorkflowRunAttentionRequest {
            session_id: session_id.clone(),
            run_ref: "run-3".into(),
        },
    );
    let command = KernelCommand::from_local_request("open", None, None, &open);
    router.dispatch(command, open).await.unwrap();
    assert!(
        inbox(&router).await.is_empty(),
        "opening Workflows still creates no Inbox card"
    );
}

/// Unregistered kernel notices (such as legacy watchdog notices) and normal-priority copied
/// account advisories are not part of the Notification center taxonomy and never appear in the
/// Inbox for any caller.
#[tokio::test]
async fn unregistered_kernel_notices_and_copied_account_advisories_do_not_appear_in_inbox() {
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let (mine, guests) = (room(DEFAULT_LOCAL_USER_ID), room("someone-else"));
    for session in [mine, guests] {
        app.sessions_mut().restore_session(session);
    }
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    router
        .runtime_state
        .durable_state_store()
        .record_person_notice(crate::durable_state::StoredNotice {
            card_id: "notice_kernel_restart".into(),
            owner_user_id: DEFAULT_LOCAL_USER_ID.into(),
            session_id: crate::durable_state::WORKFLOW_RELINK_ORIGIN.into(),
            agent_id: crate::durable_state::WORKFLOW_RELINK_ORIGIN.into(),
            title: "This kernel restarted itself".into(),
            body: Some("One of its operations did not finish.".into()),
            link: None,
            priority: crate::local::PersonInboxPriority::High,
            created_at_ms: crate::session::unix_epoch_ms(),
            read: false,
            seen_at_ms: None,
            folded: 0,
        })
        .unwrap();
    router
        .runtime_state
        .durable_state_store()
        .replace_person_notice(crate::durable_state::StoredNotice {
            card_id: format!("provider-account:{DEFAULT_LOCAL_USER_ID}:codex:copied-1"),
            owner_user_id: DEFAULT_LOCAL_USER_ID.into(),
            session_id: String::new(),
            agent_id: "provider-account:copied-1".into(),
            title: "Copied account copied-1 was copied to ns3042610".into(),
            body: Some("Sign in there once so the copies don't log each other out".into()),
            link: None,
            priority: crate::local::PersonInboxPriority::Normal,
            created_at_ms: crate::session::unix_epoch_ms(),
            read: false,
            seen_at_ms: None,
            folded: 0,
        })
        .unwrap();

    assert!(
        inbox(&router).await.is_empty(),
        "unregistered kernel notices and copied-account advisories must not appear in the owner Inbox"
    );

    let request = LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest);
    let mut command = KernelCommand::from_local_request("guest-inbox", None, None, &request);
    command.caller.user_id = Some("someone-else".into());
    let guest_cards = match router.dispatch(command, request).await.unwrap() {
        LocalDaemonResponse::PersonInbox { cards, .. } => cards,
        other => panic!("expected the Inbox, got {other:?}"),
    };
    assert!(
        guest_cards.is_empty(),
        "a guest never sees unregistered kernel notices or copied-account advisories"
    );
}

#[tokio::test]
async fn a_machine_event_from_the_connected_service_is_one_card_that_stays_one_after_a_read() {
    use crate::local::{
        ControlPlaneMachineRow, InboxCardChange, PersonInboxCardBody, SetInboxCardStateRequest,
    };
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let failed = ControlPlaneMachineRow {
        allocation_ref: "machine-1".into(),
        name: "Build box".into(),
        state: "failed".into(),
        revision: 4,
        since: chrono::Utc::now().to_rfc3339(),
        kernel_id: None,
        machine_id: None,
        available_actions: vec![],
        reason: Some("copy_failed".to_owned()),
        class_id: None,
        region: None,
        created_at: None,
        hard_stop_at: None,
        billed_cost: None,
    };
    router
        .runtime_state
        .reconcile_cloud_machine_notices(std::slice::from_ref(&failed))
        .unwrap();
    let cards = inbox(&router).await;
    assert_eq!(cards.len(), 1, "the person's Inbox shows the event");
    let card_id = cards[0].card_id.clone();
    let PersonInboxCardBody::Notice(notice) = &cards[0].body else {
        panic!("a notice")
    };
    assert_eq!(notice.title, "Copying to Build box failed");
    assert_eq!(
        notice.origin,
        crate::local::PersonInboxNoticeOrigin::Kernel,
        "cloud machine notices are kernel-originated so roomless cards parse cleanly"
    );

    let request = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
        card_ids: vec![card_id.clone()],
        change: InboxCardChange::Read { read: true },
    });
    let command = KernelCommand::from_local_request("read", None, None, &request);
    router.dispatch(command, request).await.unwrap();
    router
        .runtime_state
        .reconcile_cloud_machine_notices(std::slice::from_ref(&failed))
        .unwrap();
    let cards = inbox(&router).await;
    assert_eq!(card_ids(&cards), [("", card_id.as_str())]);
    let PersonInboxCardBody::Notice(notice) = &cards[0].body else {
        panic!("a notice")
    };
    assert!(
        notice.read,
        "reading it is kept, and no second card arrives"
    );

    let started = ControlPlaneMachineRow {
        state: "ready".into(),
        reason: None,
        ..failed
    };
    router
        .runtime_state
        .reconcile_cloud_machine_notices(&[started])
        .unwrap();
    assert!(
        inbox(&router).await.is_empty(),
        "the card leaves with the event"
    );
}

struct CloudWithAFailedCopy {
    api_url: String,
    addr: std::net::SocketAddr,
    stop: Arc<std::sync::atomic::AtomicBool>,
    received_bodies: Arc<std::sync::Mutex<Vec<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl CloudWithAFailedCopy {
    fn api_url(&self) -> String {
        self.api_url.clone()
    }

    fn received_bodies(&self) -> Vec<String> {
        self.received_bodies.lock().unwrap().clone()
    }
}

impl Drop for CloudWithAFailedCopy {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Release);
        let _ = std::net::TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A Cloud that answers every machine list with one failed copy, on a real socket.
fn cloud_with_a_failed_copy() -> CloudWithAFailedCopy {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let api_url = format!("http://{addr}");
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stop_flag = Arc::clone(&stop);
    let received_bodies = Arc::new(std::sync::Mutex::new(Vec::new()));
    let bodies_sink = Arc::clone(&received_bodies);
    let body = serde_json::json!({
        "kind": "machines",
        "machines": [{
            "allocation_ref": "machine-1", "name": "Build box", "state": "failed", "revision": 4,
            "since": chrono::Utc::now().to_rfc3339(), "kernel_id": null, "machine_id": null,
            "available_actions": [], "reason": "copy_failed"
        }],
        "saved_states": []
    })
    .to_string();
    let thread = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            if stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                return;
            }
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            let mut header_end = None;
            while header_end.is_none() {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => {
                        request.extend_from_slice(&buffer[..read]);
                        header_end = request
                            .windows(4)
                            .position(|window| window == b"\r\n\r\n")
                            .map(|pos| pos + 4);
                    }
                }
            }
            // The body follows the headers: read what content-length says so closing the socket
            // with unread bytes does not TCP-reset the client under load.
            if let Some(end) = header_end {
                let content_length = String::from_utf8_lossy(&request[..end])
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())
                            .flatten()
                    })
                    .unwrap_or(0);
                while request.len() < end + content_length {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => request.extend_from_slice(&buffer[..read]),
                    }
                }
                let req_body =
                    String::from_utf8_lossy(&request[end..request.len().min(end + content_length)])
                        .into_owned();
                bodies_sink.lock().unwrap().push(req_body);
            }
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Write);
        }
    });
    CloudWithAFailedCopy {
        api_url,
        addr,
        stop,
        received_bodies,
        thread: Some(thread),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn linking_cloud_after_the_kernel_started_raises_its_machine_events_without_a_machine_request(
) {
    let cloud = cloud_with_a_failed_copy();
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        1,
    ));
    let watcher = router.runtime_state.clone();
    let task = tokio::spawn(async move { watcher.run_cloud_machine_notices().await });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(
        inbox(&router).await.is_empty(),
        "an unlinked kernel has no machines to read"
    );

    router
        .runtime_state
        .persist_cloud_relay_profile(Some(crate::config::PersistedCloudRelayProfile {
            api_url: cloud.api_url(),
            account_id: "account-1".into(),
            kernel_credential: Some("synthetic-kernel-credential".into()),
            ..Default::default()
        }))
        .await
        .unwrap();

    let mut cards = Vec::new();
    for _ in 0..50 {
        cards = inbox(&router).await;
        if !cards.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    task.abort();
    assert_eq!(
        cards.len(),
        1,
        "linking an account with a failed copy raises its card within 5 s, with no machine request"
    );
}

#[test]
fn cloud_with_a_failed_copy_reads_delayed_post_body_without_resetting_client() {
    use std::io::{Read, Write};
    let cloud = cloud_with_a_failed_copy();
    let api_url = cloud.api_url();
    let addr = api_url.trim_start_matches("http://");
    let body = r#"{"accountId":"account-1","kernelCredential":"synthetic-kernel-credential","request":{"kind":"list"}}"#;
    let headers = format!(
        "POST /control-plane HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .unwrap();
    stream.write_all(headers.as_bytes()).unwrap();
    stream.flush().unwrap();
    // Simulate ureq writing headers and body in separate syscalls under CPU load.
    std::thread::sleep(std::time::Duration::from_millis(50));
    stream
        .write_all(&body.as_bytes()[..1])
        .expect("stand-in Cloud must stay open for the start of the POST body");
    stream.flush().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(25));
    stream
        .write_all(&body.as_bytes()[1..])
        .expect("stand-in Cloud must stay open to read the rest of the POST body");
    stream.flush().unwrap();
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .expect("stand-in Cloud must not TCP-reset the client after a delayed POST body");
    assert!(
        response.starts_with("HTTP/1.1 200 OK\r\n") && response.contains("\"copy_failed\""),
        "expected 200 OK JSON machine list, got: {response:?}"
    );
    assert_eq!(
        cloud.received_bodies(),
        vec![body.to_string()],
        "stand-in Cloud must consume the full content-length body before closing"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn linking_cloud_notices_wake_is_isolated_per_kernel() {
    let cloud = cloud_with_a_failed_copy();
    let other_app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let other_router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(other_app)),
        1,
    ));
    let other_watcher = other_router.runtime_state.clone();
    let other_task = tokio::spawn(async move { other_watcher.run_cloud_machine_notices().await });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;

    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        1,
    ));
    let watcher = router.runtime_state.clone();
    let task = tokio::spawn(async move { watcher.run_cloud_machine_notices().await });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;

    router
        .runtime_state
        .persist_cloud_relay_profile(Some(crate::config::PersistedCloudRelayProfile {
            api_url: cloud.api_url(),
            account_id: "account-1".into(),
            kernel_credential: Some("synthetic-kernel-credential".into()),
            ..Default::default()
        }))
        .await
        .unwrap();

    let mut cards = Vec::new();
    for _ in 0..30 {
        cards = inbox(&router).await;
        if !cards.is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    task.abort();
    other_task.abort();
    assert_eq!(
        cards.len(),
        1,
        "another kernel's machine-notice watcher must not steal this kernel's enrollment wake"
    );
}

/// Row 884: an agent's kernel access request lands in the Notification center (`person_inbox`)
/// for the kernel owner (never a guest), can be snoozed, and pushes immediately over the feed
/// when raised and when resolved.
#[tokio::test]
async fn kernel_access_request_lands_in_person_inbox_and_pushes_over_feed() {
    use crate::local::{InboxCardChange, PersonInboxCardBody, SetInboxCardStateRequest};
    use crate::runtime::kernel_access::ACCESS_INTERACTION_SCOPE;
    use crate::session::{RuntimeInteraction, RuntimeInteractionChoice};
    use crate::transport::kernel_resource_feed::{
        run_kernel_resource_feed, submit_watch_set, watch_inbox,
    };
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        1,
    ));
    let (watches, updates) = watch_inbox();
    let (events_tx, mut events) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(run_kernel_resource_feed(
        Arc::clone(&router),
        crate::runtime::command::KernelCommandSource::RelayClient,
        updates,
        std::time::Duration::from_secs(60),
        move |event| {
            let sent = events_tx.send(event).is_ok();
            async move { sent }
        },
    ));
    let owner = crate::runtime::command::KernelCaller::for_relay_request(Some(
        chariox_relay::protocol::RelayCallerIdentity {
            realm_id: "test".into(),
            subject: "client-owner".into(),
            subject_kind: chariox_relay::auth::RelaySubjectKind::Client,
            expires_at_ms: u64::MAX,
            token_id: None,
            user_id: Some(DEFAULT_LOCAL_USER_ID.into()),
            public_key_thumbprint: None,
        },
    ));
    let watch = crate::local::KernelResourceWatch {
        resource: "person_inbox".into(),
        params: serde_json::json!({}),
        known_revision: None,
    };
    let refused = submit_watch_set(&watches, vec![watch], owner)
        .await
        .unwrap();
    assert!(refused.is_empty(), "{refused:?}");
    assert!(next_cards(&mut events).await.is_empty());

    let mut interaction = RuntimeInteraction::for_kernel_operation(
        "access-deadbeef-grant",
        "access-grant:access-deadbeef",
        "Agent kernel access",
        "orch16 in Landing 18 asks for access to this kernel and your other kernels.",
        vec![
            RuntimeInteractionChoice::new("refuse", "Deny", "refuse", None),
            RuntimeInteractionChoice::new(
                "approve",
                "Approve",
                "approve",
                Some(crate::session::RuntimeInteractionChoiceStyle::Primary),
            )
            .requiring_passkey(),
        ],
    )
    .with_timeout_sec(300)
    .with_related_agent_id("agent-orch16".into());
    interaction.set_asker_name(Some("orch16".into()));
    let _answer = router
        .runtime_state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("kernel_access_grant"),
            ACCESS_INTERACTION_SCOPE,
            DEFAULT_LOCAL_USER_ID,
            interaction,
        )
        .await
        .unwrap();

    assert_eq!(
        next_cards(&mut events).await,
        vec!["access-deadbeef-grant"],
        "raising a kernel access request pushes it to the watched person_inbox feed"
    );
    let cards = inbox(&router).await;
    assert_eq!(
        card_ids(&cards),
        [(ACCESS_INTERACTION_SCOPE, "access-deadbeef-grant")]
    );
    let PersonInboxCardBody::NeedsYou { interaction } = &cards[0].body else {
        panic!("expected NeedsYou card for kernel access request");
    };
    assert_eq!(interaction.card_type(), "kernel_access_grant");
    assert_eq!(interaction.asker_name(), Some("orch16"));
    assert_eq!(interaction.related_agent_id(), Some("agent-orch16"));

    // Guests on the same kernel never see the owner's kernel access request.
    let guest_req = LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest);
    let mut guest_cmd = KernelCommand::from_local_request("guest-ka", None, None, &guest_req);
    guest_cmd.caller.user_id = Some("someone-else".into());
    let guest_cards = match router.dispatch(guest_cmd, guest_req).await.unwrap() {
        LocalDaemonResponse::PersonInbox { cards, .. } => cards,
        other => panic!("expected PersonInbox, got {other:?}"),
    };
    assert!(guest_cards.is_empty());

    // Snoozing the kernel-wide card succeeds via SetInboxCardState.
    let snooze_until = crate::session::unix_epoch_ms() + 3_600_000;
    let snooze = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
        card_ids: vec!["access-deadbeef-grant".into()],
        change: InboxCardChange::Snooze {
            until_ms: Some(snooze_until),
        },
    });
    let cmd = KernelCommand::from_local_request("snooze-ka", None, None, &snooze);
    let snoozed = match router.dispatch(cmd, snooze).await.unwrap() {
        LocalDaemonResponse::PersonInbox { cards, .. } => cards,
        other => panic!("expected PersonInbox, got {other:?}"),
    };
    assert_eq!(snoozed[0].snoozed_until_ms, Some(snooze_until));

    // Denying the kernel access request via RespondToInteraction resolves it and clears the feed.
    let deny =
        LocalDaemonRequest::RespondToInteraction(crate::local::RespondToInteractionRequest {
            session_id: ACCESS_INTERACTION_SCOPE.into(),
            interaction_id: "access-deadbeef-grant".into(),
            choice_id: "refuse".into(),
            custom_reply: None,
            passkey: None,
            passkey_remember_minutes: None,
        });
    let mut deny_cmd = KernelCommand::from_local_request("deny-ka", None, None, &deny);
    deny_cmd.caller.connection_class = Some(crate::local::KernelConnectionClass::Terminal);
    let denied = router.dispatch(deny_cmd, deny).await.unwrap();
    assert!(
        matches!(
            denied,
            LocalDaemonResponse::KernelAccessDecisionResponded { .. }
        ),
        "expected KernelAccessDecisionResponded, got {denied:?}"
    );
    let mut cleared = false;
    for _ in 0..3 {
        if next_cards(&mut events).await.is_empty() {
            cleared = true;
            break;
        }
    }
    assert!(
        cleared,
        "denying kernel access request clears it from the watched feed"
    );
    assert!(inbox(&router).await.is_empty());
}

/// Ended agents (archived, destroyed, or missing from agent_store) must retire their open
/// Question cards so stale questions disappear on their own without manual DB edits.
#[tokio::test]
async fn ended_agent_retires_open_blocked_question_from_person_inbox() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let session = room(DEFAULT_LOCAL_USER_ID);
    let session_id = session.id().to_owned();
    app.sessions_mut().restore_session(session);
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
                .with_owner_user_id(DEFAULT_LOCAL_USER_ID),
        )
        .unwrap();
    let agent_id = agent.id().to_owned();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let store = router.runtime_state.durable_state_store();
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Begin {
            owner: DEFAULT_LOCAL_USER_ID.into(),
            room: session_id.clone(),
            agent: agent_id.clone(),
            prompt: "prompt-q1".into(),
            run: None,
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::BlockForQuestion {
            task: "prompt-q1".into(),
            prompt: "prompt-q1".into(),
            reason: "Should I proceed with Landing 16?".into(),
            reply: None,
        })
        .unwrap();

    // While the agent is live, its question appears in the Inbox.
    router
        .runtime_state
        .sweep_agent_lifecycle_for_test()
        .await
        .unwrap();
    let cards = inbox(&router).await;
    assert_eq!(cards.len(), 1, "live agent's question appears in the Inbox");
    assert!(cards[0].card_id.starts_with("work-blocked-prompt-q1-"));

    // Once the agent is archived (ended), the Inbox drops its question immediately and the sweep
    // cancels the stale blocked task in durable state so it cannot resurrect.
    router
        .runtime_state
        .archive_agent_for_test(&agent_id)
        .unwrap();
    assert!(
        inbox(&router).await.is_empty(),
        "archived agent's question disappears from Inbox immediately"
    );
    router
        .runtime_state
        .sweep_agent_lifecycle_for_test()
        .await
        .unwrap();
    let task = store.agent_task("prompt-q1").unwrap().unwrap();
    assert_eq!(
        task.state,
        ExecutionState::Cancelled,
        "sweep cancels the archived agent's stale blocked question task"
    );
    assert!(inbox(&router).await.is_empty());
}

/// Row 1024: dismissing a cloud-machine notice keeps it closed across reconciliation polls, and
/// stale provider sign-in notices (removed, authenticated, or foreign-kernel accounts) clear
/// themselves automatically on Inbox read.
#[tokio::test]
async fn dismissed_machine_notice_stays_closed_and_stale_sign_in_notices_auto_clear() {
    use crate::account_profile::ProviderAccountAuthState;
    use crate::local::{
        ControlPlaneMachineRow, InboxCardChange, PersonInboxNoticeAction, SetInboxCardStateRequest,
    };
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);

    // 1. Dismissing a cloud-machine notice hides it across repeated reconciliations for the same event.
    let failed = ControlPlaneMachineRow {
        allocation_ref: "machine-dismiss-1".into(),
        name: "Build box".into(),
        state: "failed".into(),
        revision: 4,
        since: chrono::Utc::now().to_rfc3339(),
        kernel_id: None,
        machine_id: None,
        available_actions: vec![],
        reason: Some("copy_failed".to_owned()),
        class_id: None,
        region: None,
        created_at: None,
        hard_stop_at: None,
        billed_cost: None,
    };
    router
        .runtime_state
        .reconcile_cloud_machine_notices(std::slice::from_ref(&failed))
        .unwrap();
    let cards = inbox(&router).await;
    assert_eq!(cards.len(), 1);
    let card_id = cards[0].card_id.clone();

    let dismiss = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
        card_ids: vec![card_id.clone()],
        change: InboxCardChange::Dismiss {},
    });
    let cmd = KernelCommand::from_local_request("dismiss-machine", None, None, &dismiss);
    router.dispatch(cmd, dismiss).await.unwrap();
    assert!(inbox(&router).await.is_empty());

    // Reconciling the same unchanged failure must not resurrect the dismissed card.
    router
        .runtime_state
        .reconcile_cloud_machine_notices(&[failed])
        .unwrap();
    assert!(inbox(&router).await.is_empty());

    // 2. Stale sign-in notices clear themselves on Inbox read, while a genuinely expired profile keeps its notice.
    let registry = router.runtime_state.provider_account_profile_registry();
    let authenticated = registry
        .create_managed(DEFAULT_LOCAL_USER_ID, "codex", "healthy")
        .unwrap();
    registry
        .update_observation(
            DEFAULT_LOCAL_USER_ID,
            "codex",
            &authenticated.profile_id,
            ProviderAccountAuthState::Authenticated,
            None,
            None,
            None,
            None,
        )
        .unwrap();
    let expired = registry
        .create_managed(DEFAULT_LOCAL_USER_ID, "codex", "expired")
        .unwrap();
    let expired = registry
        .update_observation(
            DEFAULT_LOCAL_USER_ID,
            "codex",
            &expired.profile_id,
            ProviderAccountAuthState::Expired,
            None,
            None,
            None,
            None,
        )
        .unwrap();

    // Seed three high-priority sign-in notices: one for the authenticated profile, one for a removed
    // profile, and one for the genuinely expired profile.
    router
        .runtime_state
        .notify_provider_account_sign_in(&authenticated)
        .await
        .unwrap();
    router
        .runtime_state
        .notify_provider_account_sign_in(&expired)
        .await
        .unwrap();
    let removed_action = PersonInboxNoticeAction::ProviderSignIn {
        kernel_id: router.runtime_state.provider_login_kernel_id(),
        provider: "codex".into(),
        account_profile: "missing-profile".into(),
        label: "Sign in on ns3042610 (F897)".into(),
    };
    router
        .runtime_state
        .durable_state_store()
        .replace_person_notice(crate::durable_state::StoredNotice {
            card_id: format!("provider-account:{DEFAULT_LOCAL_USER_ID}:codex:missing-profile"),
            owner_user_id: DEFAULT_LOCAL_USER_ID.into(),
            session_id: String::new(),
            agent_id: "provider-account:missing-profile".into(),
            title: "Sign in on ns3042610 (F897)".into(),
            body: Some("Account copy sign-in".into()),
            link: Some(format!(
                "chariox://provider-sign-in/{}",
                URL_SAFE_NO_PAD.encode(serde_json::to_vec(&removed_action).unwrap())
            )),
            priority: crate::local::PersonInboxPriority::High,
            created_at_ms: crate::session::unix_epoch_ms(),
            read: false,
            seen_at_ms: None,
            folded: 0,
        })
        .unwrap();

    let cards = inbox(&router).await;
    assert_eq!(
        cards.len(),
        1,
        "authenticated and missing-profile sign-in notices must auto-clear, leaving only the expired profile"
    );
    assert_eq!(
        cards[0].card_id,
        format!(
            "provider-account:{DEFAULT_LOCAL_USER_ID}:codex:{}",
            expired.profile_id
        )
    );

    // Dismissing the remaining expired sign-in notice closes it and keeps it closed across reconciliation.
    let dismiss_expired = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
        card_ids: vec![cards[0].card_id.clone()],
        change: InboxCardChange::Dismiss {},
    });
    let cmd = KernelCommand::from_local_request("dismiss-signin", None, None, &dismiss_expired);
    router.dispatch(cmd, dismiss_expired).await.unwrap();
    assert!(inbox(&router).await.is_empty());

    router
        .runtime_state
        .reconcile_provider_account_sign_in_notice(&expired)
        .await
        .unwrap();
    assert!(
        inbox(&router).await.is_empty(),
        "reconciling the same unchanged auth error must not resurrect a dismissed sign-in notice"
    );

    // Once the account works again the dismissal is over: the next failure is news.
    let observe = |state| {
        registry
            .update_observation(
                DEFAULT_LOCAL_USER_ID,
                "codex",
                &expired.profile_id,
                state,
                None,
                None,
                None,
                None,
            )
            .unwrap()
    };
    observe(ProviderAccountAuthState::Authenticated);
    assert!(inbox(&router).await.is_empty());
    let expired_again = observe(ProviderAccountAuthState::Expired);
    router
        .runtime_state
        .notify_provider_account_sign_in(&expired_again)
        .await
        .unwrap();
    assert_eq!(inbox(&router).await.len(), 1, "a new failure is shown");
}

#[test]
fn person_inbox_warns_before_claude_setup_token_year_ends_and_clears_on_renewal() {
    use crate::local::{InboxCardChange, SetInboxCardStateRequest};

    crate::test_support::isolated_env_test!();
    let _guard = crate::env_lock::lock();
    let root = std::env::temp_dir().join(format!(
        "chariox-inbox-claude-expiry-{}",
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&root).unwrap();
    std::env::set_var("CHARIOX_HOME", &root);
    std::env::set_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT", "1");

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let mut config = DaemonConfig::for_tests();
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::ProcessMemory;
        let app = DaemonApp::bootstrap(config.clone()).unwrap();
        let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
        let profiles = router.runtime_state.provider_account_profile_registry();
        let profile = profiles
            .create_managed(DEFAULT_LOCAL_USER_ID, "claude", "Work")
            .unwrap();
        let authenticated = profiles
            .update_observation(
                DEFAULT_LOCAL_USER_ID,
                "claude",
                &profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        // Issue token 350 days ago (15 days left before the 1-year mark).
        let now_ms = crate::session::unix_epoch_ms();
        let issued_at = now_ms.saturating_sub(350 * 24 * 60 * 60 * 1_000);
        crate::provider::store_provider_account_credential_with_issued_at(
            &config,
            DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile.profile_id,
            "sk-ant-oat01-TESTONLY-inbox-expiry",
            true,
            Some(issued_at),
        )
        .unwrap();

        let end_date = chrono::DateTime::from_timestamp_millis(
            i64::try_from(issued_at + 365 * 24 * 60 * 60 * 1_000).unwrap(),
        )
        .unwrap()
        .format("%-d %B %Y")
        .to_string();

        let cards = inbox(&router).await;
        assert_eq!(
            cards.len(),
            1,
            "expiring Claude setup token must raise one Inbox warning"
        );
        let crate::local::PersonInboxCardBody::Notice(notice) = &cards[0].body else {
            panic!("expected Notice card");
        };
        assert!(
            notice.title.contains("Renew Claude setup token"),
            "title={}",
            notice.title
        );
        assert!(
            notice
                .body
                .as_deref()
                .is_some_and(|text| text.contains(&format!("expires on {end_date}."))),
            "body={:?}",
            notice.body
        );
        assert!(matches!(
            &notice.action,
            Some(crate::local::PersonInboxNoticeAction::ProviderSignIn { provider, account_profile, .. })
            if provider == "claude" && account_profile == &profile.profile_id
        ));

        // A reminder that was seen and dismissed stays closed for the rest of the year; the end of
        // the year is news.
        for (id, change) in [
            ("see-token-reminder", InboxCardChange::Seen {}),
            ("dismiss-token-reminder", InboxCardChange::Dismiss {}),
        ] {
            let request = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
                card_ids: vec![cards[0].card_id.clone()],
                change,
            });
            let cmd = KernelCommand::from_local_request(id, None, None, &request);
            router.dispatch(cmd, request).await.unwrap();
        }
        for day in [1, 2, 3, 8, 14] {
            crate::runtime::person_inbox::reconcile_claude_setup_token_expiry_notices(
                &router.runtime_state,
                &config,
                DEFAULT_LOCAL_USER_ID,
                now_ms + day * 24 * 60 * 60 * 1_000,
            );
            assert!(
                inbox(&router).await.is_empty(),
                "a dismissed reminder must stay closed on day {day}"
            );
        }
        crate::provider::store_provider_account_credential_with_issued_at(
            &config,
            DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile.profile_id,
            "sk-ant-oat01-TESTONLY-inbox-expiry",
            true,
            Some(now_ms - 366 * 24 * 60 * 60 * 1_000),
        )
        .unwrap();
        let cards = inbox(&router).await;
        assert_eq!(cards.len(), 1, "the token's end raises its own card");
        let crate::local::PersonInboxCardBody::Notice(notice) = &cards[0].body else {
            panic!("expected Notice card");
        };
        assert!(notice.title.contains("Claude setup token expired"));

        // Renewing the setup token resets the clock and clears the warning.
        crate::provider::store_provider_account_credential(
            &config,
            DEFAULT_LOCAL_USER_ID,
            "claude",
            &profile.profile_id,
            "sk-ant-oat01-TESTONLY-inbox-renewed",
            true,
        )
        .unwrap();
        router
            .runtime_state
            .reconcile_provider_account_sign_in_notice(&authenticated)
            .await
            .unwrap();
        assert!(
            inbox(&router).await.is_empty(),
            "renewing the Claude setup token must clear the expiry warning"
        );
    });

    std::env::remove_var("CHARIOX_HOME");
    std::env::remove_var("CHARIOX_ALLOW_VOLATILE_PROCESS_MEMORY_VAULT");
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn person_inbox_projects_origins_delivery_app_rules_and_missed_call_clearance() {
    use crate::local::{
        AppNotificationRule, CallAudioRoute, CallAudit, CallCommand, CallDirection, CallEndReason,
        CallHandler, CallRequest, CallResult, CallSnapshot, CallState, CallVoiceMode,
        InboxCardChange, PersonInboxCardBody, PersonInboxCardOriginKind, PersonInboxDelivery,
        SetAppNotificationRuleRequest, SetInboxCardStateRequest, BUILTIN_MAIL_APP_ID,
        BUILTIN_MESSAGES_APP_ID, BUILTIN_PHONE_APP_ID,
    };

    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let mut session = room(DEFAULT_LOCAL_USER_ID);
    session.set_alias(Some("Release Room".into()));
    let session_id = session.id().to_owned();
    app.sessions_mut().restore_session(session.clone());
    let mut room_req = crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
        .with_owner_user_id(DEFAULT_LOCAL_USER_ID);
    room_req.alias = Some("Reviewer".into());
    let room_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(room_req)
        .unwrap();
    let mut assist_req = crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
        .with_owner_user_id(DEFAULT_LOCAL_USER_ID);
    assist_req.alias = Some("Assistant".into());
    let assistant_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(assist_req)
        .unwrap();
    app.agents_mut()
        .activate_agent_meta_mode(assistant_agent.id(), None)
        .unwrap();
    let room_agent_id = room_agent.id().to_owned();
    let assistant_agent_id = assistant_agent.id().to_owned();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);

    // 1. Room agent notice (normal -> center_only)
    crate::runtime::person_inbox::notify_person(
        &router.runtime_state,
        &session,
        &room_agent_id,
        DEFAULT_LOCAL_USER_ID,
        crate::runtime::person_inbox::PersonNotice {
            title: "Build ready".into(),
            body: Some("All checks passed".into()),
            link: None,
            priority: crate::local::PersonInboxPriority::Normal,
        },
    )
    .unwrap();

    // 2. Assistant notice (high -> banner_and_sound)
    crate::runtime::person_inbox::notify_person(
        &router.runtime_state,
        &session,
        &assistant_agent_id,
        DEFAULT_LOCAL_USER_ID,
        crate::runtime::person_inbox::PersonNotice {
            title: "Flight check-in open".into(),
            body: None,
            link: None,
            priority: crate::local::PersonInboxPriority::High,
        },
    )
    .unwrap();

    // 3. Missed phone call (App Phone, default banner_and_sound)
    let missed = CallSnapshot {
        call_id: "call-missed-1".into(),
        direction: CallDirection::Incoming,
        number: Some("+491705550199".into()),
        contact_name: Some("Anna".into()),
        state: CallState::Ended {
            reason: CallEndReason::Missed,
        },
        handler: CallHandler::None,
        audio: CallAudioRoute::default(),
        audio_owner: None,
        started_at_ms: 1_700_000_000_000,
        answered_at_ms: None,
        ended_at_ms: Some(1_700_000_020_000),
        audit: CallAudit {
            handler_chosen_by: None,
            ended_by: None,
            instruction: None,
            voice_mode: CallVoiceMode::None,
            voice_services: Vec::new(),
            disclosure_played: false,
            tools_used: Vec::new(),
            summary: None,
            audio_kept: false,
            guidance: Vec::new(),
            voice_fallback: None,
            voice_timing: None,
            system_prompt_version: None,
        },
        agent_unavailable: None,
        text_locked: None,
    };
    router.runtime_state.publish_calls(vec![missed]).await;

    // 4. Incoming SMS (App Messages, default banner_and_sound)
    router
        .runtime_state
        .durable_state_store()
        .record_sms_message(crate::durable_state::StoredSmsRecord {
            message_id: "sms-msg-1".into(),
            thread_id: "thread-1".into(),
            owner_user_id: DEFAULT_LOCAL_USER_ID.into(),
            peer: "+491705550188".into(),
            can_reply: true,
            direction: crate::local::SmsDirection::Inbound,
            state: crate::local::SmsDeliveryState::Received,
            body: "On my way".into(),
            timestamp_ms: 1_700_000_000_100,
            read_at_ms: None,
            sent_by: crate::local::SmsSenderKind::Peer,
            agent_id: None,
            session_id: None,
            modem_sms_path: None,
            error_code: None,
            error_message: None,
        })
        .unwrap();
    router
        .runtime_state
        .notify_incoming_sms(DEFAULT_LOCAL_USER_ID, "thread-1", "sms-msg-1", "Sam")
        .await
        .unwrap();

    // 5. Mail notification (App Mail, default center_only)
    router
        .runtime_state
        .raise_app_notification(
            DEFAULT_LOCAL_USER_ID,
            BUILTIN_MAIL_APP_ID,
            "Mail",
            "mail-msg-42",
            "Alice: Contract signed",
            Some("Attached is the PDF.".into()),
            Some(serde_json::json!({"messageId": "mail-msg-42", "threadId": "thr-42"})),
        )
        .await
        .unwrap();

    let req = LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest);
    let cmd = KernelCommand::from_local_request("inbox-check", None, None, &req);
    let LocalDaemonResponse::PersonInbox {
        cards, app_rules, ..
    } = router.dispatch(cmd, req).await.unwrap()
    else {
        panic!("expected PersonInbox");
    };
    assert_eq!(cards.len(), 5);
    assert!(
        app_rules
            .iter()
            .any(|r| r.app_id == BUILTIN_PHONE_APP_ID
                && r.rule == AppNotificationRule::BannerAndSound)
    );
    assert!(app_rules
        .iter()
        .any(|r| r.app_id == BUILTIN_MESSAGES_APP_ID
            && r.rule == AppNotificationRule::BannerAndSound));

    let find = |needle: &str| {
        cards
            .iter()
            .find(|c| match &c.body {
                PersonInboxCardBody::Notice(n) => n.title.contains(needle),
                _ => false,
            })
            .unwrap_or_else(|| panic!("missing card containing {needle}"))
    };
    let room_card = find("Build ready");
    assert_eq!(room_card.origin.kind, PersonInboxCardOriginKind::RoomAgent);
    assert_eq!(room_card.origin.label, "Reviewer · Release Room");
    assert_eq!(room_card.delivery, PersonInboxDelivery::BannerAndSound);

    let assist_card = find("Flight check-in open");
    assert_eq!(
        assist_card.origin.kind,
        PersonInboxCardOriginKind::Assistant
    );
    assert_eq!(assist_card.origin.label, "Assistant");
    assert_eq!(assist_card.delivery, PersonInboxDelivery::BannerAndSound);

    let phone_card = find("Missed call from Anna");
    assert_eq!(phone_card.origin.kind, PersonInboxCardOriginKind::App);
    assert_eq!(
        phone_card.origin.app_id.as_deref(),
        Some(BUILTIN_PHONE_APP_ID)
    );
    assert_eq!(phone_card.delivery, PersonInboxDelivery::BannerAndSound);

    let sms_card = find("Message from Sam");
    assert_eq!(sms_card.origin.kind, PersonInboxCardOriginKind::App);
    assert_eq!(
        sms_card.origin.app_id.as_deref(),
        Some(BUILTIN_MESSAGES_APP_ID)
    );
    assert_eq!(sms_card.delivery, PersonInboxDelivery::BannerAndSound);

    let mail_card = find("Alice: Contract signed");
    assert_eq!(mail_card.origin.kind, PersonInboxCardOriginKind::App);
    assert_eq!(
        mail_card.origin.app_id.as_deref(),
        Some(BUILTIN_MAIL_APP_ID)
    );
    assert_eq!(mail_card.delivery, PersonInboxDelivery::BannerAndSound);

    // Mark the room notice seen via SetInboxCardState::Seen
    let seen_req = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
        card_ids: vec![room_card.card_id.clone()],
        change: InboxCardChange::Seen {},
    });
    let seen_cmd = KernelCommand::from_local_request("inbox-seen", None, None, &seen_req);
    let LocalDaemonResponse::PersonInbox {
        cards: after_seen, ..
    } = router.dispatch(seen_cmd, seen_req).await.unwrap()
    else {
        panic!("expected PersonInbox");
    };
    let seen_room = after_seen
        .iter()
        .find(|c| c.card_id == room_card.card_id)
        .unwrap();
    match &seen_room.body {
        PersonInboxCardBody::Notice(n) => assert!(n.seen_at_ms.is_some()),
        _ => panic!("expected Notice"),
    }

    // Set Mail rule to CenterOnly -> Mail delivery drops to CenterOnly; BannerAndSound restores it
    let quiet_mail_req =
        LocalDaemonRequest::SetAppNotificationRule(SetAppNotificationRuleRequest {
            app_id: BUILTIN_MAIL_APP_ID.into(),
            rule: AppNotificationRule::CenterOnly,
        });
    let quiet_mail_cmd =
        KernelCommand::from_local_request("rule-mail-quiet", None, None, &quiet_mail_req);
    let LocalDaemonResponse::PersonInbox {
        cards: after_quiet_mail,
        app_rules: quiet_rules,
        ..
    } = router
        .dispatch(quiet_mail_cmd, quiet_mail_req)
        .await
        .unwrap()
    else {
        panic!("expected PersonInbox");
    };
    assert!(quiet_rules
        .iter()
        .any(|r| r.app_id == BUILTIN_MAIL_APP_ID && r.rule == AppNotificationRule::CenterOnly));
    let quiet_mail = after_quiet_mail
        .iter()
        .find(|c| c.card_id == mail_card.card_id)
        .unwrap();
    assert_eq!(quiet_mail.delivery, PersonInboxDelivery::CenterOnly);

    let rule_req = LocalDaemonRequest::SetAppNotificationRule(SetAppNotificationRuleRequest {
        app_id: BUILTIN_MAIL_APP_ID.into(),
        rule: AppNotificationRule::BannerAndSound,
    });
    let rule_cmd = KernelCommand::from_local_request("rule-mail", None, None, &rule_req);
    let LocalDaemonResponse::PersonInbox {
        cards: after_mail_rule,
        app_rules: updated_rules,
        ..
    } = router.dispatch(rule_cmd, rule_req).await.unwrap()
    else {
        panic!("expected PersonInbox");
    };
    assert!(updated_rules
        .iter()
        .any(|r| r.app_id == BUILTIN_MAIL_APP_ID && r.rule == AppNotificationRule::BannerAndSound));
    let updated_mail = after_mail_rule
        .iter()
        .find(|c| c.card_id == mail_card.card_id)
        .unwrap();
    assert_eq!(updated_mail.delivery, PersonInboxDelivery::BannerAndSound);

    // Clearing Mail notification removes it from Inbox
    assert_eq!(
        router
            .runtime_state
            .clear_app_notifications(
                DEFAULT_LOCAL_USER_ID,
                BUILTIN_MAIL_APP_ID,
                &["mail-msg-42".into()],
            )
            .unwrap(),
        1
    );
    assert!(!inbox(&router)
        .await
        .iter()
        .any(|c| c.card_id == mail_card.card_id));

    // Phone status reports missed_count = 1; CallCommand::MarkMissedSeen drops it to 0 and clears Inbox card.
    let terminal_caller = crate::runtime::command::KernelCaller::default()
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    let status_req = LocalDaemonRequest::Call(CallRequest {
        command: CallCommand::Status,
    });
    let mut status_cmd = KernelCommand::from_local_request("call-status", None, None, &status_req);
    status_cmd.caller = terminal_caller.clone();
    let LocalDaemonResponse::Call {
        result: CallResult::Status { status },
    } = router.dispatch(status_cmd, status_req).await.unwrap()
    else {
        panic!("expected CallResult::Status");
    };
    assert_eq!(status.missed_count, 1);

    let mark_req = LocalDaemonRequest::Call(CallRequest {
        command: CallCommand::MarkMissedSeen,
    });
    let mut mark_cmd = KernelCommand::from_local_request("call-seen", None, None, &mark_req);
    mark_cmd.caller = terminal_caller;
    let LocalDaemonResponse::Call {
        result: CallResult::Status { status },
    } = router.dispatch(mark_cmd, mark_req).await.unwrap()
    else {
        panic!("expected CallResult::Status");
    };
    assert_eq!(status.missed_count, 0);
    assert!(!inbox(&router)
        .await
        .iter()
        .any(|c| c.card_id == phone_card.card_id));
}

#[tokio::test]
async fn assistant_and_room_normal_notices_deliver_as_banner_and_sound_until_read_or_muted() {
    use crate::local::{
        InboxCardChange, PersonInboxCardOriginKind, PersonInboxDelivery, PersonInboxOrigin,
        SetInboxCardStateRequest, SetInboxMuteRequest,
    };

    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let mut session = room(DEFAULT_LOCAL_USER_ID);
    session.set_alias(Some("Home".into()));
    let session_id = session.id().to_owned();
    app.sessions_mut().restore_session(session.clone());
    let mut room_req = crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
        .with_owner_user_id(DEFAULT_LOCAL_USER_ID);
    room_req.alias = Some("Reviewer".into());
    let room_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(room_req)
        .unwrap();
    let mut assist_req = crate::agent::CreateAgentRequest::new(&session_id, "dev-stub")
        .with_owner_user_id(DEFAULT_LOCAL_USER_ID);
    assist_req.alias = Some("Assistant".into());
    let assistant_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(assist_req)
        .unwrap();
    app.agents_mut()
        .activate_agent_meta_mode(assistant_agent.id(), None)
        .unwrap();
    let room_agent_id = room_agent.id().to_owned();
    let assistant_agent_id = assistant_agent.id().to_owned();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);

    // Room agent normal notice delivers as BannerAndSound while unread and unmuted.
    let room_card_id = crate::runtime::person_inbox::notify_person(
        &router.runtime_state,
        &session,
        &room_agent_id,
        DEFAULT_LOCAL_USER_ID,
        crate::runtime::person_inbox::PersonNotice {
            title: "Build ready".into(),
            body: None,
            link: None,
            priority: crate::local::PersonInboxPriority::Normal,
        },
    )
    .unwrap();

    // Assistant immediate notice and timer-fired reminder with default Normal priority both get BannerAndSound.
    let drink_card_id = crate::runtime::person_inbox::notify_person(
        &router.runtime_state,
        &session,
        &assistant_agent_id,
        DEFAULT_LOCAL_USER_ID,
        crate::runtime::person_inbox::PersonNotice {
            title: "Drink water".into(),
            body: None,
            link: None,
            priority: crate::local::PersonInboxPriority::Normal,
        },
    )
    .unwrap();
    let reminder_card_id = crate::runtime::person_inbox::notify_person(
        &router.runtime_state,
        &session,
        &assistant_agent_id,
        DEFAULT_LOCAL_USER_ID,
        crate::runtime::person_inbox::PersonNotice {
            title: "Timed reminder: stand up".into(),
            body: Some("Your 1-minute timer fired.".into()),
            link: None,
            priority: crate::local::PersonInboxPriority::Normal,
        },
    )
    .unwrap();

    let cards = inbox(&router).await;
    let find = |id: &str| {
        cards
            .iter()
            .find(|c| c.card_id == id)
            .unwrap_or_else(|| panic!("missing card {id}"))
    };
    assert_eq!(
        find(&room_card_id).delivery,
        PersonInboxDelivery::BannerAndSound,
        "unread unmuted Room agent Normal notice must raise a live banner"
    );
    assert_eq!(
        find(&drink_card_id).origin.kind,
        PersonInboxCardOriginKind::Assistant
    );
    assert_eq!(
        find(&drink_card_id).delivery,
        PersonInboxDelivery::BannerAndSound,
        "unread unmuted Assistant Normal notice must raise a live banner"
    );
    assert_eq!(
        find(&reminder_card_id).delivery,
        PersonInboxDelivery::BannerAndSound,
        "unread unmuted Assistant timer-fired reminder must raise a live banner"
    );

    // Marking read drops delivery to CenterOnly.
    let read_req = LocalDaemonRequest::SetInboxCardState(SetInboxCardStateRequest {
        card_ids: vec![drink_card_id.clone()],
        change: InboxCardChange::Read { read: true },
    });
    let read_cmd = KernelCommand::from_local_request("assist-read", None, None, &read_req);
    router.dispatch(read_cmd, read_req).await.unwrap();
    let after_read = inbox(&router).await;
    assert_eq!(
        after_read
            .iter()
            .find(|c| c.card_id == drink_card_id)
            .unwrap()
            .delivery,
        PersonInboxDelivery::CenterOnly
    );

    // Muting the Assistant drops remaining unread notice delivery to CenterOnly.
    let mute_req = LocalDaemonRequest::SetInboxMute(SetInboxMuteRequest {
        origin: PersonInboxOrigin {
            session_id,
            agent_id: assistant_agent_id,
        },
        muted: true,
    });
    let mute_cmd = KernelCommand::from_local_request("assist-mute", None, None, &mute_req);
    router.dispatch(mute_cmd, mute_req).await.unwrap();
    let after_mute = inbox(&router).await;
    assert_eq!(
        after_mute
            .iter()
            .find(|c| c.card_id == reminder_card_id)
            .unwrap()
            .delivery,
        PersonInboxDelivery::CenterOnly
    );

    // Installed App notice (e.g. ToDo "Notify me" via app-notify:*) banners by default and obeys SetAppNotificationRule.
    let todo_card_id = "notice_todo_1".to_owned();
    router
        .runtime_state
        .durable_state_store()
        .replace_person_notice(crate::durable_state::StoredNotice {
            card_id: todo_card_id.clone(),
            owner_user_id: DEFAULT_LOCAL_USER_ID.to_owned(),
            session_id: String::new(),
            agent_id: "app-notify:inst-todo".to_owned(),
            title: "ToDo: Buy milk".to_owned(),
            body: Some("Reminder due now".to_owned()),
            link: None,
            priority: crate::local::PersonInboxPriority::Normal,
            created_at_ms: crate::session::unix_epoch_ms(),
            read: false,
            seen_at_ms: None,
            folded: 0,
        })
        .unwrap();
    let cards_default = inbox(&router).await;
    let todo_default = cards_default
        .iter()
        .find(|c| c.card_id == todo_card_id)
        .expect("ToDo app-notify card must appear");
    assert_eq!(todo_default.origin.kind, PersonInboxCardOriginKind::App);
    assert_eq!(
        todo_default.origin.app_id.as_deref(),
        Some("install:inst-todo")
    );
    assert!(matches!(
        &todo_default.origin.item_target,
        Some(crate::local::PersonInboxItemTarget::OpenApp {
            app_id,
            item_id: None,
            item_data: None,
            ..
        }) if app_id == "install:inst-todo"
    ));
    assert_eq!(todo_default.delivery, PersonInboxDelivery::BannerAndSound);

    // Turning ToDo's Banner switch off (CenterOnly) drops delivery to CenterOnly.
    let todo_center_req =
        LocalDaemonRequest::SetAppNotificationRule(crate::local::SetAppNotificationRuleRequest {
            app_id: "install:inst-todo".into(),
            rule: crate::local::AppNotificationRule::CenterOnly,
        });
    let todo_center_cmd =
        KernelCommand::from_local_request("rule-todo-center", None, None, &todo_center_req);
    let LocalDaemonResponse::PersonInbox {
        cards: cards_center,
        ..
    } = router
        .dispatch(todo_center_cmd, todo_center_req)
        .await
        .unwrap()
    else {
        panic!("expected PersonInbox");
    };
    let todo_center = cards_center
        .iter()
        .find(|c| c.card_id == todo_card_id)
        .expect("ToDo card still in Notification Center");
    assert_eq!(todo_center.delivery, PersonInboxDelivery::CenterOnly);

    // Turning ToDo notifications Off suppresses the card entirely.
    let todo_off_req =
        LocalDaemonRequest::SetAppNotificationRule(crate::local::SetAppNotificationRuleRequest {
            app_id: "install:inst-todo".into(),
            rule: crate::local::AppNotificationRule::Off,
        });
    let todo_off_cmd =
        KernelCommand::from_local_request("rule-todo-off", None, None, &todo_off_req);
    let LocalDaemonResponse::PersonInbox {
        cards: cards_off, ..
    } = router.dispatch(todo_off_cmd, todo_off_req).await.unwrap()
    else {
        panic!("expected PersonInbox");
    };
    assert!(!cards_off.iter().any(|c| c.card_id == todo_card_id));
}
