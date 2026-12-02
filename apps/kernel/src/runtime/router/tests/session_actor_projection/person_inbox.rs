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

/// Row 678: the kernel tells the person it acts for that it restarted itself. Its notice belongs to
/// no Room; a guest with a Room on this kernel never sees it.
#[tokio::test]
async fn the_kernels_own_notice_reaches_its_owner_and_no_guest() {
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
            folded: 0,
        })
        .unwrap();

    let cards = inbox(&router).await;
    assert_eq!(
        card_ids(&cards),
        [("kernel", "notice_kernel_restart")],
        "the owner sees the kernel's notice"
    );

    let request = LocalDaemonRequest::GetPersonInbox(GetPersonInboxRequest);
    let mut command = KernelCommand::from_local_request("guest-inbox", None, None, &request);
    command.caller.user_id = Some("someone-else".into());
    let guest_cards = match router.dispatch(command, request).await.unwrap() {
        LocalDaemonResponse::PersonInbox { cards, .. } => cards,
        other => panic!("expected the Inbox, got {other:?}"),
    };
    assert!(
        guest_cards
            .iter()
            .all(|card| card.card_id != "notice_kernel_restart"),
        "a guest never sees the kernel's notice"
    );
}

#[tokio::test]
async fn a_machine_event_from_the_connected_service_is_one_card_that_stays_one_after_a_read() {
    use crate::local::{
        ControlPlaneMachineRow, InboxCardChange, MachineEventReason, PersonInboxCardBody,
        SetInboxCardStateRequest,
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
        reason: Some(MachineEventReason::CopyFailed.code().to_owned()),
        class_id: None,
        region: None,
        created_at: None,
        hard_stop_at: None,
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

/// A Cloud that answers every machine list with one failed copy, on a real socket.
fn cloud_with_a_failed_copy() -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let api_url = format!("http://{}", listener.local_addr().unwrap());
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
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut request = Vec::new();
            let mut buffer = [0_u8; 4096];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                match stream.read(&mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => request.extend_from_slice(&buffer[..read]),
                }
            }
            // The body follows the headers: read what the length says so the client is not reset.
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    api_url
}

#[tokio::test(flavor = "multi_thread")]
async fn linking_cloud_after_the_kernel_started_raises_its_machine_events_without_a_machine_request(
) {
    let api_url = cloud_with_a_failed_copy();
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
            api_url,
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
