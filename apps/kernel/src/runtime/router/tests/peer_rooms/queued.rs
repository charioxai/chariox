//! A message that is not urgent waits in its receiver's queue and is delivered in the receiver's
//! next turn; only an urgent one steers a running turn or starts one. The sender can promote its
//! queued message, and the person cancels it or sends it from the receiver's queue.
use super::*;

const QUEUED_NOTE: &str =
    "queued for idle's next turn; send with urgent: true to start or steer now";

async fn spawn_idle(rooms: &Rooms) -> crate::agent::AgentInstance {
    let mut app = rooms.app.lock().await;
    spawn_with_level(
        &mut app,
        &rooms.peer_room,
        "idle",
        AgentPermissionLevel::Yolo,
    )
}

/// An idle agent parked on a timer (resting, with no running turn), as after `events.yield`.
/// A normal message starts this resting agent while keeping its timer intact.
async fn spawn_waiting(rooms: &Rooms) -> crate::agent::AgentInstance {
    use crate::durable_state::agent_lifecycle::Operation;
    let agent = spawn_idle(rooms).await;
    let now = crate::session::unix_epoch_ms();
    rooms
        .app
        .lock()
        .await
        .durable_state_store()
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: rooms.peer_room.clone(),
            agent: agent.id().into(),
            prompt: "armed-turn".into(),
            run: None,
            now,
        })
        .expect("the agent has a task");
    rooms.park_on_timer(&rooms.peer_room, agent.id()).await;
    rooms
        .app
        .lock()
        .await
        .durable_state_store()
        .agent_lifecycle(Operation::Settle {
            room: rooms.peer_room.clone(),
            agent: agent.id().into(),
            prompt: "armed-turn".into(),
            run: "run".into(),
            has_answer: true,
            cancelled: false,
            now,
        })
        .expect("settling yielded timer turn parks the task in Waiting");
    agent
}

/// An agent with an unsettled working durable task (so normal messages queue for its next turn),
/// without adding a turn to the session state read by the size-budget test.
async fn spawn_busy(rooms: &Rooms) -> crate::agent::AgentInstance {
    use crate::durable_state::agent_lifecycle::Operation;
    let agent = spawn_idle(rooms).await;
    rooms
        .app
        .lock()
        .await
        .durable_state_store()
        .agent_lifecycle(Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: rooms.peer_room.clone(),
            agent: agent.id().into(),
            prompt: "working-turn".into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .expect("the agent has a working task");
    agent
}

async fn send_to(rooms: &Rooms, agent: &str, extra: serde_json::Value) -> serde_json::Value {
    let mut args = serde_json::json!({
        "agent": agent,
        "room": rooms.peer_room,
        "message": "compare notes on the parser",
    });
    for (key, value) in extra.as_object().unwrap() {
        args[key] = value.clone();
    }
    rooms.send(args).await.expect("message across rooms")
}

async fn stripe(rooms: &Rooms) -> Vec<crate::session::QueuedAgentMessage> {
    rooms
        .router
        .runtime_state
        .session_snapshot(&rooms.peer_room)
        .await
        .expect("the room snapshot")
        .queued_agent_messages()
        .to_vec()
}

async fn states(rooms: &Rooms, agent: &str) -> Vec<String> {
    rooms
        .inbox(&rooms.peer_room, agent)
        .await
        .into_iter()
        .map(|event| event.state)
        .collect()
}

#[test]
fn a_message_to_a_busy_agent_queues_and_starts_no_turn() {
    run_peer_test("queued-busy", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_busy(&rooms).await;
        let sent = send_to(&rooms, "idle", serde_json::json!({})).await;
        assert_eq!(sent["status"], "queued");
        assert_eq!(sent["note"], QUEUED_NOTE);
        assert!(sent["message_id"].as_str().is_some_and(|id| !id.is_empty()));
        assert!(
            !rooms.turn_running(&rooms.peer_room, idle.id()).await,
            "a queued message starts nothing"
        );
        assert!(
            !rooms
                .message_was_delivered(&rooms.peer_room, idle.id())
                .await
        );
        let stripe = stripe(&rooms).await;
        assert_eq!(stripe.len(), 1);
        assert_eq!(stripe[0].agent_id, idle.id());
        assert_eq!(stripe[0].sender, "sender");
        assert_eq!(stripe[0].preview, "compare notes on the parser");
        assert!(!stripe[0].truncated);
        assert_eq!(states(&rooms, idle.id()).await, vec!["pending"]);
    });
}

#[test]
fn a_message_to_an_idle_agent_with_nothing_armed_starts_its_turn() {
    run_peer_test("queued-idle-nothing-armed", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_idle(&rooms).await;
        let sent = send_to(&rooms, "idle", serde_json::json!({})).await;
        assert_eq!(sent["status"], "starting");
        assert_eq!(
            sent["note"],
            "idle was idle with nothing armed, so this message starts its turn now; no urgent flag needed"
        );
        assert!(
            rooms
                .wait_for_message_delivery(&rooms.peer_room, idle.id())
                .await
        );
        assert!(stripe(&rooms).await.is_empty(), "nothing is left queued");
    });
}

#[test]
fn a_message_to_a_running_agent_queues_and_does_not_steer_it() {
    run_peer_test("queued-running", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let sent = send_to(&rooms, "peer", serde_json::json!({})).await;
        assert_eq!(sent["status"], "queued");
        assert!(rooms.turn_running(&rooms.peer_room, rooms.peer.id()).await);
        assert!(
            !rooms
                .message_was_delivered(&rooms.peer_room, rooms.peer.id())
                .await
        );
        assert_eq!(states(&rooms, rooms.peer.id()).await, vec!["pending"]);
        assert_eq!(stripe(&rooms).await.len(), 1);
    });
}

/// Sends an urgent message to an idle agent and waits for the detached inbox delivery
/// to settle whenever the inline 750 ms receipt window reports `"queued"` (still in flight).
/// Uses the runtime's delivery completion watch — no sleeps and no raised product timeouts.
async fn send_urgent_and_await_start(
    rooms: &Rooms,
    target: &str,
    agent_id: &str,
    extra: serde_json::Value,
    context: &str,
) -> serde_json::Value {
    let sent = send_to(rooms, target, extra).await;
    match sent["status"].as_str() {
        Some("started") => {
            assert!(sent["prompt_id"].as_str().is_some(), "{context}: {sent}");
        }
        Some("queued") => {
            let note = sent["note"].as_str().unwrap_or("");
            assert!(
                note.contains("Delivery has not been confirmed"),
                "{context}: unexpected queued urgent reply: {sent}"
            );
            rooms
                .router
                .runtime_state
                .wait_for_inbox_deliveries_for_tests()
                .await;
            let seq = sent["sequence"]
                .as_u64()
                .unwrap_or_else(|| panic!("{context}: missing sequence: {sent}"));
            assert_eq!(
                rooms.inline_message_row(seq).await.0.state,
                "acknowledged",
                "{context}: in-flight urgent delivery must acknowledge once settled: {sent}"
            );
        }
        _ => panic!("{context}: expected started or in-flight queued urgent reply: {sent}"),
    }
    assert!(
        rooms.turn_running(&rooms.peer_room, agent_id).await,
        "{context}: idle agent must be running the urgent message's turn: {sent}"
    );
    sent
}

#[test]
fn an_urgent_message_to_an_idle_agent_starts_its_turn() {
    run_peer_test("queued-urgent-idle", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_idle(&rooms).await;
        send_urgent_and_await_start(
            &rooms,
            "idle",
            idle.id(),
            serde_json::json!({"urgent": true}),
            "urgent message to idle agent",
        )
        .await;
        assert!(
            rooms
                .message_was_delivered(&rooms.peer_room, idle.id())
                .await
        );
        assert!(stripe(&rooms).await.is_empty());
    });
}

#[test]
fn the_person_cancels_a_queued_message_from_the_queue() {
    run_peer_test("queued-person-cancel", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_busy(&rooms).await;
        send_to(&rooms, "idle", serde_json::json!({})).await;
        let id = stripe(&rooms).await[0].id.clone();
        let cancelled = rooms
            .router
            .runtime_state
            .cancel_queued_prompt(&rooms.peer_room, idle.id(), "client", &id)
            .await
            .expect("the person cancels it");
        assert_eq!(cancelled.prompt.id(), id);
        assert!(stripe(&rooms).await.is_empty());
        assert_eq!(states(&rooms, idle.id()).await, vec!["expired"]);
        assert!(
            !rooms
                .message_was_delivered(&rooms.peer_room, idle.id())
                .await
        );
        let again = rooms
            .router
            .runtime_state
            .cancel_queued_prompt(&rooms.peer_room, idle.id(), "client", &id)
            .await;
        assert!(again.is_err(), "it is gone: a second cancel says so");
    });
}

#[test]
fn the_person_sends_a_queued_message_now_and_the_turn_starts() {
    run_peer_test("queued-person-send", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_busy(&rooms).await;
        send_to(&rooms, "idle", serde_json::json!({})).await;
        let id = stripe(&rooms).await[0].id.clone();
        rooms
            .router
            .runtime_state
            .steer_queued_prompt_with_external_authority(
                &rooms.peer_room,
                idle.id(),
                "client",
                &id,
                None,
            )
            .await
            .expect("the person sends it now");
        assert!(
            rooms
                .wait_for_message_delivery(&rooms.peer_room, idle.id())
                .await
        );
        assert!(stripe(&rooms).await.is_empty());
    });
}

#[test]
fn the_sender_promotes_its_queued_message_in_place_and_it_is_delivered_once() {
    run_peer_test("queued-promote", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_busy(&rooms).await;
        let sent = send_to(&rooms, "idle", serde_json::json!({})).await;
        let promoted = rooms.promote(sent["message_id"].as_str().unwrap()).await;
        assert_eq!(promoted["status"], "promoted");
        assert!(
            rooms
                .wait_for_message_delivery(&rooms.peer_room, idle.id())
                .await
        );
        assert!(stripe(&rooms).await.is_empty(), "the stripe is gone");
        assert_eq!(
            rooms.inbox(&rooms.peer_room, idle.id()).await.len(),
            1,
            "the same message, not a second one"
        );
        let again = rooms.promote(sent["message_id"].as_str().unwrap()).await;
        assert_eq!(again["status"], "already_delivered");
        assert_eq!(rooms.inbox(&rooms.peer_room, idle.id()).await.len(), 1);
    });
}

#[test]
fn sending_the_same_key_again_as_urgent_promotes_the_queued_message() {
    run_peer_test("queued-resend-urgent", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_busy(&rooms).await;
        let key = serde_json::json!({"idempotency_key": "notes-1"});
        let queued = send_to(&rooms, "idle", key.clone()).await;
        let plain = send_to(&rooms, "idle", key).await;
        assert_eq!(plain, queued, "a repeat is answered as the first send was");
        assert_eq!(plain["sequence"], queued["sequence"]);
        let promoted = send_to(
            &rooms,
            "idle",
            serde_json::json!({"idempotency_key": "notes-1", "urgent": true}),
        )
        .await;
        assert_eq!(promoted["status"], "started");
        assert_eq!(promoted["sequence"], queued["sequence"]);
        assert!(
            rooms
                .wait_for_message_delivery(&rooms.peer_room, idle.id())
                .await
        );
        assert_eq!(rooms.inbox(&rooms.peer_room, idle.id()).await.len(), 1);
    });
}

#[test]
fn an_urgent_resend_of_a_message_already_read_says_it_was_delivered() {
    run_peer_test("queued-resend-after-read", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        // Its message waits for the running task. An agent with nothing armed gets its turn started
        // at once, and that delivery refuses an acknowledgement while it is being submitted.
        let idle = spawn_busy(&rooms).await;
        let key = serde_json::json!({"idempotency_key": "notes-2"});
        let queued = send_to(&rooms, "idle", key).await;
        // The recipient read and acknowledged it in a turn that gave it no prompt of its own.
        rooms
            .router
            .runtime_state
            .ack_agent_inbox(
                &rooms.peer_room,
                idle.id(),
                None,
                &serde_json::json!({"sequence": queued["sequence"], "handled": true}),
                1,
            )
            .await
            .expect("the recipient acknowledges it");
        let resent = send_to(
            &rooms,
            "idle",
            serde_json::json!({"idempotency_key": "notes-2", "urgent": true}),
        )
        .await;
        assert_eq!(
            resent["status"], "already_delivered",
            "a consumed message is never reported as still queued: {resent}"
        );
        assert_eq!(resent["sequence"], queued["sequence"]);
    });
}

#[test]
fn only_the_sender_promotes_a_queued_message() {
    run_peer_test("queued-promote-sender-only", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_busy(&rooms).await;
        let sent = send_to(&rooms, "idle", serde_json::json!({})).await;
        let (stranger_token, _) = {
            let mut app = rooms.app.lock().await;
            let stranger = spawn_with_level(
                &mut app,
                &rooms.home,
                "stranger",
                AgentPermissionLevel::Yolo,
            );
            running_turn(&mut app, &rooms.home, stranger.id())
        };
        let refused = rooms
            .router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &stranger_token,
                crate::transport::runtime_tools::PROMOTE_AGENT_MESSAGE_TOOL,
                serde_json::json!({"message_id": sent["message_id"]}),
            )
            .await;
        assert!(
            refused.is_err() || !refused.unwrap().ok,
            "another agent cannot promote it"
        );
        assert!(
            !rooms
                .message_was_delivered(&rooms.peer_room, idle.id())
                .await
        );
        assert_eq!(stripe(&rooms).await.len(), 1);
    });
}

#[test]
fn a_promotion_after_the_person_cancelled_says_so() {
    run_peer_test("queued-promote-after-cancel", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_busy(&rooms).await;
        let sent = send_to(&rooms, "idle", serde_json::json!({})).await;
        let id = stripe(&rooms).await[0].id.clone();
        rooms
            .router
            .runtime_state
            .cancel_queued_prompt(&rooms.peer_room, idle.id(), "client", &id)
            .await
            .expect("the person cancels it");
        let promoted = rooms.promote(sent["message_id"].as_str().unwrap()).await;
        assert_eq!(promoted["status"], "withdrawn");
        assert!(
            !rooms
                .message_was_delivered(&rooms.peer_room, idle.id())
                .await
        );
    });
}

/// The Room's state as `GetSessionState` answers it: its size in bytes and its JSON.
async fn session_state(rooms: &Rooms, command: &str) -> (usize, serde_json::Value) {
    let request = LocalDaemonRequest::GetSessionState(crate::local::GetSessionStateRequest {
        session_id: rooms.peer_room.clone(),
    });
    let command = KernelCommand::from_local_request(command, None, None, &request);
    let response = rooms
        .router
        .dispatch(command, request)
        .await
        .expect("the room state");
    let bytes = serde_json::to_vec(&response).unwrap().len();
    (bytes, serde_json::to_value(&response).unwrap())
}

/// What a client opening the Room pays: the state plus the latest turns.
async fn attach_view_size(rooms: &Rooms, client: &str) -> usize {
    let request = LocalDaemonRequest::AttachSessionView(crate::local::AttachSessionViewRequest {
        session_id: rooms.peer_room.clone(),
        client_id: client.into(),
        capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
        preferred_agent_id: None,
        latest_prompt_count: None,
    });
    let command = KernelCommand::from_local_request(client, None, None, &request);
    let response = rooms
        .router
        .dispatch(command, request)
        .await
        .expect("the attach view");
    assert!(matches!(
        response,
        crate::local::LocalDaemonResponse::SessionViewAttached { .. }
    ));
    serde_json::to_vec(&response).unwrap().len()
}

/// Sends `count` long messages to each of the two agents, numbered from `first`.
async fn send_long_messages(rooms: &Rooms, first: usize, count: usize) {
    for (index, agent) in std::iter::repeat_n(["idle", "peer"], count)
        .flatten()
        .enumerate()
    {
        let message = format!("{:02} {}", first * 2 + index, "x".repeat(3997));
        send_to(rooms, agent, serde_json::json!({ "message": message })).await;
    }
}

/// A Room whose agents queue many long messages still answers its state in a small read: the session
/// shows a preview of the first few per agent, and the recipient reads the whole text from its inbox.
/// What the queue adds is what the budgets bound: the Room's state without any queued message is
/// the fixed cost of its agents (a turn, a parked task and its wake), which does not grow with the
/// messages. So each budget is read on the growth the messages cause, and that growth must not grow
/// with their number: twice the messages cost the same.
#[test]
fn many_long_queued_messages_keep_the_session_state_small() {
    run_peer_test("queued-bounded", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_busy(&rooms).await;
        let (state_empty, _) = session_state(&rooms, "cmd-queued-empty").await;
        let attach_empty = attach_view_size(&rooms, "perf-budget-empty").await;

        send_long_messages(&rooms, 0, 35).await;
        let (state_full, response) = session_state(&rooms, "cmd-queued-bounded").await;
        let queued = response["SessionState"]["session"]["queued_agent_messages"]
            .as_array()
            .expect("the queued messages");
        let budget = crate::transport::perf_budget::budget("session_state_bytes");
        let growth = state_full - state_empty;
        assert!(
            growth <= budget,
            "35 queued messages per agent add {growth} bytes ({state_empty} without them, {state_full} with), over kernel.session_state_bytes {budget}"
        );
        for agent in [idle.id(), rooms.peer.id()] {
            let shown: Vec<_> = queued
                .iter()
                .filter(|message| message["agent_id"] == agent)
                .collect();
            assert_eq!(shown.len(), 10, "{agent} shows its next ten messages");
            assert!(shown[0]["preview"].as_str().unwrap().starts_with("0"));
            assert_eq!(shown[0]["preview"].as_str().unwrap().chars().count(), 200);
            assert_eq!(shown[0]["truncated"], true);
        }
        assert_eq!(rooms.inbox(&rooms.peer_room, idle.id()).await.len(), 35);

        // A client opening the Room pays one attach view: the state above plus the latest turns.
        let attach_full = attach_view_size(&rooms, "perf-budget").await;
        let attach_growth = attach_full - attach_empty;
        let budget = crate::transport::perf_budget::budget("attach_view_bytes");
        assert!(
            attach_growth <= budget,
            "35 queued messages per agent add {attach_growth} bytes to the attach view ({attach_empty} without them, {attach_full} with), over kernel.attach_view_bytes {budget}"
        );

        // Twice the messages cost the same: the state shows a preview of the first ten per agent.
        send_long_messages(&rooms, 35, 35).await;
        let (state_double, _) = session_state(&rooms, "cmd-queued-double").await;
        let double_growth = state_double - state_empty;
        assert!(
            double_growth <= growth + GROWTH_TOLERANCE,
            "70 queued messages per agent add {double_growth} bytes, 35 add {growth}: the state grows with the number of messages"
        );
        assert_eq!(rooms.inbox(&rooms.peer_room, idle.id()).await.len(), 70);
    });
}

/// The measurement of a Room's state varies by a few bytes (ids and times differ in length).
const GROWTH_TOLERANCE: usize = 64;

#[test]
fn an_unwatched_room_view_attachment_lapses() {
    run_peer_test("unwatched-room-view-attachment", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let request =
            LocalDaemonRequest::AttachSessionView(crate::local::AttachSessionViewRequest {
                session_id: rooms.peer_room.clone(),
                client_id: "unwatched-room-view".into(),
                capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
                preferred_agent_id: None,
                latest_prompt_count: None,
            });
        let command =
            KernelCommand::from_local_request("unwatched-room-view", None, None, &request);
        let crate::local::LocalDaemonResponse::SessionViewAttached { attachment, .. } =
            rooms.router.dispatch(command, request).await.unwrap()
        else {
            panic!("the Room view should attach");
        };
        let after_lapse = crate::session::unix_epoch_ms() + 31_000;
        rooms
            .router
            .runtime_state
            .sweep_stale_terminal_attachments(after_lapse)
            .await;
        assert!(matches!(
            rooms
                .router
                .record_terminal_attachment_heartbeat(
                    attachment.session_id(),
                    attachment.id(),
                    after_lapse
                )
                .await,
            Err(crate::error::DaemonError::AttachmentNotFound { .. })
        ));
    });
}

#[test]
fn a_room_with_long_task_history_fits_the_state_budget() {
    run_peer_test("long-room-state", || async {
        use crate::durable_state::agent_lifecycle::Operation;

        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let room = &rooms.peer_room;
        let mut app = rooms.app.lock().await;
        let present = app
            .agents()
            .get_session_agents(room)
            .into_iter()
            .filter(crate::agent::AgentInstance::is_room_agent)
            .count();
        for index in present..20 {
            spawn_with_level(
                &mut app,
                room,
                &format!("long-room-agent-{index}"),
                AgentPermissionLevel::Yolo,
            );
        }
        let history = app.durable_state_store();
        for index in 0..1000 {
            let prompt = format!("finished-{index}");
            history
                .agent_lifecycle(Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: room.clone(),
                    agent: rooms.peer.id().into(),
                    prompt: prompt.clone(),
                    run: Some("fixture-run".into()),
                    now: index,
                })
                .unwrap();
            history
                .agent_lifecycle(Operation::Settle {
                    room: room.clone(),
                    agent: rooms.peer.id().into(),
                    prompt,
                    run: "fixture-run".into(),
                    has_answer: true,
                    cancelled: false,
                    now: index,
                })
                .unwrap();
        }
        for index in 0..24 {
            app.sessions_mut()
                .create_workflow(
                    room,
                    Some(format!("workflow-{index}-{}", "x".repeat(24_000))),
                )
                .unwrap();
        }
        drop(app);

        let request = LocalDaemonRequest::GetSessionState(crate::local::GetSessionStateRequest {
            session_id: room.clone(),
        });
        let command = KernelCommand::from_local_request("long-room-state", None, None, &request);
        let response = rooms
            .router
            .dispatch(command, request)
            .await
            .expect("read Room state");
        let bytes = serde_json::to_vec(&response).unwrap().len();
        let budget = crate::transport::perf_budget::budget("long_room_state_bytes");
        assert!(
            bytes <= budget,
            "Room state is {bytes} bytes, over kernel.long_room_state_bytes {budget}"
        );
        let value = serde_json::to_value(response).unwrap();
        let state = &value["SessionState"];
        assert_eq!(state["session"]["agents"].as_array().unwrap().len(), 20);
        assert_eq!(state["room_workflows"]["workflow_count"], 24);
        assert!(state["session"].get("workflows").is_none());
        assert!(state["session"].get("attachment_ids").is_none());
        assert!(state.get("disk_usage").is_none());
        assert_eq!(
            history
                .agent_tasks(Some(room), Some(rooms.peer.id()))
                .unwrap()
                .into_iter()
                .filter(|task| task.state
                    == crate::durable_state::agent_lifecycle::ExecutionState::Done)
                .count(),
            1000
        );
    });
}

#[test]
fn receipt_unconfirmed_inline_message_waits_for_local_provider_acceptance() {
    run_peer_test("receipt-inline-local-held", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        rooms.use_receipt_provider("slow-structured").await;
        let key = serde_json::json!({"urgent":true,"idempotency_key":"inline-held"});
        let sent = send_to(&rooms, "peer", key.clone()).await;
        let sequence = sent["sequence"].as_u64().unwrap();
        let (event, read) = rooms.inline_message_row(sequence).await;
        assert!(
            read,
            "the message text was included in the wake before acceptance"
        );
        assert_eq!(event.state, "submitting");
        let promoted = rooms.promote(sent["message_id"].as_str().unwrap()).await;
        assert_eq!(
            promoted["status"], "queued",
            "an in-flight promotion stays unconfirmed: {promoted}"
        );
        assert_eq!(
            sent["status"], "queued",
            "inline text is not provider acceptance: {sent}"
        );
        assert!(sent["note"]
            .as_str()
            .unwrap()
            .contains("not been confirmed"));
        let resent = send_to(&rooms, "peer", key.clone()).await;
        assert_eq!(resent["sequence"], sequence);
        assert_eq!(resent["status"], "queued");
        // Inline text settles on the actual provider receipt in the same transaction.
        rooms.wait_for_message_state(sequence, "acknowledged").await;
        let accepted = send_to(&rooms, "peer", key).await;
        assert_eq!(accepted["sequence"], sequence);
        assert!(matches!(
            accepted["status"].as_str(),
            Some("steered" | "started")
        ));
        assert_eq!(
            rooms.inbox(&rooms.peer_room, rooms.peer.id()).await.len(),
            1
        );
    });
}

#[test]
fn receipt_unconfirmed_inline_message_keeps_a_lost_local_ack_unconfirmed() {
    run_peer_test("receipt-inline-local-lost-ack", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        rooms.use_receipt_provider("lost-ack-structured").await;
        let key = serde_json::json!({"urgent":true,"idempotency_key":"inline-lost"});
        let sent = send_to(&rooms, "peer", key.clone()).await;
        let sequence = sent["sequence"].as_u64().unwrap();
        rooms.wait_for_message_state(sequence, "uncertain").await;
        let (event, read) = rooms.inline_message_row(sequence).await;
        assert!(read, "the inline wake was prepared");
        assert_eq!(event.state, "uncertain");
        let promoted = rooms.promote(sent["message_id"].as_str().unwrap()).await;
        assert_eq!(
            promoted["status"], "queued",
            "an in-flight promotion stays unconfirmed: {promoted}"
        );
        assert_eq!(
            sent["status"], "queued",
            "a lost acknowledgement is unconfirmed: {sent}"
        );
        let resent = send_to(&rooms, "peer", key).await;
        assert_eq!(resent["sequence"], sequence);
        assert_eq!(resent["status"], "queued");
        assert_eq!(
            rooms.inbox(&rooms.peer_room, rooms.peer.id()).await.len(),
            1
        );
    });
}

#[test]
fn receipt_explicit_read_before_ack_is_delivered_on_local_urgent_resend() {
    run_peer_test("receipt-explicit-local", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_busy(&rooms).await;
        let sent = send_to(
            &rooms,
            "idle",
            serde_json::json!({"idempotency_key":"explicit-read"}),
        )
        .await;
        let sequence = sent["sequence"].as_u64().unwrap();
        let rejected = rooms.router.runtime_state.read_agent_inbox(
            &rooms.peer_room,
            idle.id(),
            None,
            &serde_json::json!({"sequence":sequence,"offset":1_000_000}),
        );
        assert!(rejected.is_err(), "invalid payload windows are not reads");
        assert!(!rooms.inline_message_row(sequence).await.1);
        rooms
            .router
            .runtime_state
            .read_agent_inbox(
                &rooms.peer_room,
                idle.id(),
                None,
                &serde_json::json!({"sequence":sequence}),
            )
            .expect("the recipient explicitly reads the message");
        assert_eq!(
            rooms.inline_message_row(sequence).await.0.state,
            "pending",
            "the recipient has not acknowledged it"
        );
        let resent = send_to(
            &rooms,
            "idle",
            serde_json::json!({"idempotency_key":"explicit-read","urgent":true}),
        )
        .await;
        assert_eq!(resent["status"], "already_delivered");
        assert_eq!(resent["sequence"], sequence);
        assert_eq!(rooms.inbox(&rooms.peer_room, idle.id()).await.len(), 1);
    });
}

#[test]
fn receipt_explicit_promotions_report_failed_and_blocked_deliveries() {
    run_peer_test("receipt-terminal-promotions", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let _idle = spawn_busy(&rooms).await;
        for (state, expected) in [("failed", "undelivered"), ("blocked", "queued")] {
            let sent = send_to(&rooms, "idle", serde_json::json!({"idempotency_key":state})).await;
            let sequence = sent["sequence"].as_u64().unwrap();
            let path = rooms
                .app
                .lock()
                .await
                .durable_state_store()
                .path()
                .to_path_buf();
            // Lifecycle tests cover producing these states; this fixture exercises the
            // authenticated sender's receipt for an already settled or blocked delivery.
            rusqlite::Connection::open(path).unwrap().execute(
                "UPDATE agent_inbox SET payload=json_set(payload,'$.state',?2) WHERE sequence=?1",
                rusqlite::params![i64::try_from(sequence).unwrap(), state],
            ).unwrap();
            assert_eq!(rooms.inline_message_row(sequence).await.0.state, state);
            let promoted = rooms.promote(sent["message_id"].as_str().unwrap()).await;
            assert_eq!(promoted["status"], expected, "{state}: {promoted}");
            assert_eq!(promoted["sequence"], sequence);
            assert_eq!(
                rooms.inline_message_row(sequence).await.0.state,
                state,
                "promotion does not erase its outcome"
            );
        }
    });
}

#[test]
fn urgent_message_wakes_idle_agent_past_quarantined_blocked_delivery() {
    use crate::durable_state::agent_lifecycle::{occurrence, ExecutionState, Operation, Outcome};
    run_peer_test("urgent-past-quarantined-blocked", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_idle(&rooms).await;
        let blocked_seq = {
            let app = rooms.app.lock().await;
            let store = app.durable_state_store();
            let Outcome::Event(old) = store
                .agent_lifecycle(Operation::Occur(occurrence(
                    &rooms.peer_room,
                    idle.id(),
                    "peer",
                    "corrupt-old-delivery",
                    "peer_event",
                    serde_json::json!({}),
                )))
                .unwrap()
            else {
                panic!("event")
            };
            rusqlite::Connection::open(store.path())
                .unwrap()
                .execute(
                    "UPDATE agent_inbox SET payload='broken' WHERE sequence=?1",
                    [i64::try_from(old.sequence).unwrap()],
                )
                .unwrap();
            store
                .agent_lifecycle(Operation::Sweep {
                    now: crate::session::unix_epoch_ms(),
                    vault_wait_recipients: Vec::new(),
                    busy_recipients: Vec::new(),
                    held_work: Vec::new(),
                })
                .unwrap();
            old.sequence
        };

        send_urgent_and_await_start(
            &rooms,
            "idle",
            idle.id(),
            serde_json::json!({"urgent": true, "message": "wake up for new work"}),
            "urgent message must wake idle agent past a quarantined blocked delivery",
        )
        .await;
        assert_eq!(
            rooms.inline_message_row(blocked_seq).await.0.state,
            "blocked",
            "the older quarantined delivery stays blocked for owner reconciliation"
        );
        let blocked_task = rooms
            .app
            .lock()
            .await
            .durable_state_store()
            .agent_task(&format!("delivery-{blocked_seq}"))
            .unwrap()
            .expect("the older blocked task remains recorded");
        assert_eq!(blocked_task.state, ExecutionState::Blocked);
    });
}

#[test]
fn urgent_message_wakes_idle_agent_past_blocked_task_with_stale_pending_prompt() {
    use crate::durable_state::agent_lifecycle::{occurrence, ExecutionState, Operation};
    run_peer_test("urgent-past-blocked-stale-pending", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_idle(&rooms).await;
        let now = crate::session::unix_epoch_ms();
        {
            let app = rooms.app.lock().await;
            let store = app.durable_state_store();
            store
                .agent_lifecycle(Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: rooms.peer_room.clone(),
                    agent: idle.id().into(),
                    prompt: "old-blocked-task".into(),
                    run: Some("old-run".into()),
                    now,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::BlockInterrupted {
                    task: "old-blocked-task".into(),
                    prompt: "old-blocked-task".into(),
                    reason: "Interrupted before it finished.".into(),
                })
                .unwrap();
            // Simulate a blocked task whose interrupted wake left a stale pending_prompt_id.
            rusqlite::Connection::open(store.path())
                .unwrap()
                .execute(
                    "UPDATE agent_tasks SET payload=json_set(payload,'$.pending_prompt_id','stale-wake') WHERE task_id='old-blocked-task'",
                    [],
                )
                .unwrap();
            store
                .agent_lifecycle(Operation::Occur(occurrence(
                    &rooms.peer_room,
                    idle.id(),
                    "peer",
                    "after-turn-wake-on-blocked",
                    "source_completed",
                    serde_json::json!({"task_id": "old-blocked-task", "after_turn": true}),
                )))
                .unwrap();
        }

        send_urgent_and_await_start(
            &rooms,
            "idle",
            idle.id(),
            serde_json::json!({"urgent": true, "message": "new urgent assignment"}),
            "urgent message must wake idle agent past blocked task with stale pending_prompt_id",
        )
        .await;
        let old = rooms
            .app
            .lock()
            .await
            .durable_state_store()
            .agent_task("old-blocked-task")
            .unwrap()
            .unwrap();
        assert_eq!(old.state, ExecutionState::Cancelled);
        assert!(old.pending_prompt_id.is_none());
        assert!(
            old.reason.starts_with("Superseded by a later turn"),
            "an interrupted blocked task with no open work is cleanly superseded: {}",
            old.reason
        );
    });
}

#[test]
fn urgent_message_wakes_idle_agent_past_settled_blocked_prompt_in_same_call() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    run_peer_test("urgent-past-settled-blocked-prompt", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_idle(&rooms).await;
        let now = crate::session::unix_epoch_ms();
        {
            let app = rooms.app.lock().await;
            let store = app.durable_state_store();
            let mut old_event = occurrence(
                &rooms.peer_room,
                idle.id(),
                rooms.sender.id(),
                "pre-restart-message",
                "message",
                serde_json::json!({"message": "earlier work", "sender_room_id": rooms.home}),
            );
            old_event.urgent = true;
            let Outcome::Event(old) = store.agent_lifecycle(Operation::Occur(old_event)).unwrap()
            else {
                panic!("event")
            };
            let old_prompt = old.transport_prompt_id(false);
            store
                .agent_lifecycle(Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: rooms.peer_room.clone(),
                    agent: idle.id().into(),
                    prompt: old_prompt.clone(),
                    run: Some("old-run".into()),
                    now,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::BlockInterrupted {
                    task: old_prompt.clone(),
                    prompt: old_prompt,
                    reason: "interrupted by restart".into(),
                })
                .unwrap();
        }

        send_urgent_and_await_start(
            &rooms,
            "idle",
            idle.id(),
            serde_json::json!({"urgent": true, "message": "wake after restart"}),
            "reconciling an older settled blocked row must advance to the new urgent message",
        )
        .await;
    });
}

#[test]
fn urgent_message_reports_not_delivered_when_idle_agent_cannot_wake() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    run_peer_test("urgent-reports-not-delivered", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        // Case 1: Owner-stopped idle agent refuses automatic wakes — sender must see undelivered + "not delivered".
        let stopped = {
            let mut app = rooms.app.lock().await;
            let agent = spawn_with_level(
                &mut app,
                &rooms.peer_room,
                "stopped",
                AgentPermissionLevel::Yolo,
            );
            running_turn(&mut app, &rooms.peer_room, agent.id());
            agent
        };
        rooms.owner_stop(&rooms.peer_room, stopped.id()).await;
        rooms
            .router
            .runtime_state
            .end_agent_turn_for_tests(&rooms.peer_room, stopped.id(), true)
            .await
            .expect("the stopped turn settles");
        let stopped_sent = send_to(
            &rooms,
            "stopped",
            serde_json::json!({"urgent": true, "message": "are you there?"}),
        )
        .await;
        assert_eq!(
            stopped_sent["status"], "undelivered",
            "urgent send to an owner-stopped agent must report undelivered: {stopped_sent}"
        );
        assert_eq!(stopped_sent["held"], true, "{stopped_sent}");
        assert!(
            stopped_sent["note"]
                .as_str()
                .is_some_and(|n| n.to_ascii_lowercase().contains("not delivered")
                    && n.contains("stopped by its owner")),
            "sender note must clearly say not delivered and why: {stopped_sent}"
        );
        assert!(!rooms.turn_running(&rooms.peer_room, stopped.id()).await);

        // Case 2: Earlier unresolved `uncertain` delivery blocks the inbox — sender must see undelivered + "not delivered".
        let idle = spawn_idle(&rooms).await;
        {
            let app = rooms.app.lock().await;
            let store = app.durable_state_store();
            let now = crate::session::unix_epoch_ms();
            let Outcome::Event(prior) = store
                .agent_lifecycle(Operation::Occur(occurrence(
                    &rooms.peer_room,
                    idle.id(),
                    "peer",
                    "uncertain-prior",
                    "peer_event",
                    serde_json::json!({}),
                )))
                .unwrap()
            else {
                panic!("event")
            };
            store
                .agent_lifecycle(Operation::Attempt {
                    room: rooms.peer_room.clone(),
                    agent: idle.id().into(),
                    sequence: prior.sequence,
                    prompt: "prior-prompt".into(),
                    target: None,
                    run: Some("prior-run".into()),
                    now,
                    work: None,
                    through: prior.sequence,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::Receipt {
                    room: rooms.peer_room.clone(),
                    agent: idle.id().into(),
                    sequence: prior.sequence,
                    state: "uncertain".into(),
                    now,
                })
                .unwrap();
        }
        let blocked_sent = send_to(
            &rooms,
            "idle",
            serde_json::json!({"urgent": true, "message": "cannot pass uncertain"}),
        )
        .await;
        assert_eq!(
            blocked_sent["status"], "undelivered",
            "urgent send blocked by an unconfirmed delivery must report undelivered: {blocked_sent}"
        );
        assert!(
            blocked_sent["note"]
                .as_str()
                .is_some_and(|n| n.to_ascii_lowercase().contains("not delivered")),
            "sender note must clearly say not delivered: {blocked_sent}"
        );
        assert!(!rooms.turn_running(&rooms.peer_room, idle.id()).await);
    });
}

#[test]
fn promote_agent_message_reports_undelivered_when_target_cannot_wake() {
    run_peer_test("promote-reports-undelivered", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let stopped = {
            let mut app = rooms.app.lock().await;
            let agent = spawn_with_level(
                &mut app,
                &rooms.peer_room,
                "stopped",
                AgentPermissionLevel::Yolo,
            );
            running_turn(&mut app, &rooms.peer_room, agent.id());
            agent
        };
        rooms.owner_stop(&rooms.peer_room, stopped.id()).await;
        rooms
            .router
            .runtime_state
            .end_agent_turn_for_tests(&rooms.peer_room, stopped.id(), true)
            .await
            .expect("the stopped turn settles");
        let queued = send_to(
            &rooms,
            "stopped",
            serde_json::json!({"message": "queued before promote"}),
        )
        .await;
        let promoted = rooms.promote(queued["message_id"].as_str().unwrap()).await;
        assert_eq!(
            promoted["status"], "undelivered",
            "promoting a message to an owner-stopped agent must report undelivered: {promoted}"
        );
        assert!(
            promoted["note"]
                .as_str()
                .is_some_and(|n| n.to_ascii_lowercase().contains("not delivered")
                    && n.contains("stopped by its owner")),
            "promote note must report why it was not delivered: {promoted}"
        );
        assert!(!rooms.turn_running(&rooms.peer_room, stopped.id()).await);
    });
}

#[test]
fn urgent_past_blocked_front_reconciles_settled_urgent_candidate_and_wakes_next_urgent() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    run_peer_test("urgent-past-blocked-reconciles-settled", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_idle(&rooms).await;
        {
            let app = rooms.app.lock().await;
            let store = app.durable_state_store();
            let now = crate::session::unix_epoch_ms();
            // Seq 1: quarantined `blocked` front delivery.
            let Outcome::Event(front) = store
                .agent_lifecycle(Operation::Occur(occurrence(
                    &rooms.peer_room,
                    idle.id(),
                    "peer",
                    "quarantined-front-r2",
                    "peer_event",
                    serde_json::json!({}),
                )))
                .unwrap()
            else {
                panic!("event")
            };
            rusqlite::Connection::open(store.path())
                .unwrap()
                .execute(
                    "UPDATE agent_inbox SET payload='broken' WHERE sequence=?1",
                    [i64::try_from(front.sequence).unwrap()],
                )
                .unwrap();
            store
                .agent_lifecycle(Operation::Sweep {
                    now,
                    vault_wait_recipients: Vec::new(),
                    busy_recipients: Vec::new(),
                    held_work: Vec::new(),
                })
                .unwrap();

            // Seq 2: older urgent pending message whose deterministic transport prompt already settled.
            let mut stale = occurrence(
                &rooms.peer_room,
                idle.id(),
                rooms.sender.id(),
                "stale-settled-urgent-r2",
                "message",
                serde_json::json!({"message": "old urgent", "sender_room_id": rooms.home}),
            );
            stale.urgent = true;
            let Outcome::Event(stale) = store.agent_lifecycle(Operation::Occur(stale)).unwrap()
            else {
                panic!("event")
            };
            let stale_prompt = stale.transport_prompt_id(false);
            store
                .agent_lifecycle(Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: rooms.peer_room.clone(),
                    agent: idle.id().into(),
                    prompt: stale_prompt.clone(),
                    run: Some("old-run-r2".into()),
                    now,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::BlockInterrupted {
                    task: stale_prompt.clone(),
                    prompt: stale_prompt,
                    reason: "interrupted by restart".into(),
                })
                .unwrap();
        }

        // Seq 3: fresh urgent message must reconcile seq 2 and immediately wake idle.
        send_urgent_and_await_start(
            &rooms,
            "idle",
            idle.id(),
            serde_json::json!({"urgent": true, "message": "fresh urgent behind settled"}),
            "urgent_past_held_front must reconcile settled seq 2 and deliver seq 3",
        )
        .await;
    });
}

#[test]
fn peer_urgent_resend_promotion_reports_undelivered_for_stopped_target() {
    use crate::transport::relay_peer::RelayPeerResponse;
    use crate::transport::relay_peer_agents::{AgentMessageDelivery, PeerAgentStamp};
    run_peer_test("peer-resend-promotion-undelivered", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let stopped = {
            let mut app = rooms.app.lock().await;
            let agent = spawn_with_level(
                &mut app,
                &rooms.peer_room,
                "stopped",
                AgentPermissionLevel::Yolo,
            );
            running_turn(&mut app, &rooms.peer_room, agent.id());
            agent
        };
        rooms.owner_stop(&rooms.peer_room, stopped.id()).await;
        rooms
            .router
            .runtime_state
            .end_agent_turn_for_tests(&rooms.peer_room, stopped.id(), true)
            .await
            .expect("the stopped turn settles");
        let sender = PeerAgentStamp {
            kernel_id: "remote-k".into(),
            room_id: "remote-room".into(),
            agent_id: "remote-sender".into(),
        };
        let queued = rooms
            .router
            .runtime_state
            .admit_peer_agent_message(
                "remote-k",
                "req-promote-1",
                &sender,
                &stopped,
                "queued from peer".into(),
                false,
                false,
            )
            .await
            .expect("initial queued peer message should be admitted");
        assert!(matches!(
            queued,
            RelayPeerResponse::PeerAgentAccepted {
                duplicate: false,
                ..
            }
        ));
        let promoted = rooms
            .router
            .runtime_state
            .admit_peer_agent_message(
                "remote-k",
                "req-promote-1",
                &sender,
                &stopped,
                String::new(),
                true,
                false,
            )
            .await
            .expect("urgent peer resend should be admitted");
        assert!(
            matches!(
                promoted,
                RelayPeerResponse::PeerAgentAccepted {
                    duplicate: true,
                    delivery: Some(AgentMessageDelivery::Undelivered),
                    ..
                }
            ),
            "urgent resend promotion to an owner-stopped agent must return Undelivered, got: {promoted:?}"
        );
    });
}

#[test]
fn urgent_not_delivered_note_reports_unconfirmed_past_quarantined_blocked_front() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    run_peer_test("urgent-note-unconfirmed-past-blocked", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_idle(&rooms).await;
        {
            let app = rooms.app.lock().await;
            let store = app.durable_state_store();
            let now = crate::session::unix_epoch_ms();
            // Seq 1: quarantined `blocked` row.
            let Outcome::Event(blocked) = store
                .agent_lifecycle(Operation::Occur(occurrence(
                    &rooms.peer_room,
                    idle.id(),
                    "peer",
                    "quarantined-before-uncertain",
                    "peer_event",
                    serde_json::json!({}),
                )))
                .unwrap()
            else {
                panic!("event")
            };
            rusqlite::Connection::open(store.path())
                .unwrap()
                .execute(
                    "UPDATE agent_inbox SET payload='broken' WHERE sequence=?1",
                    [i64::try_from(blocked.sequence).unwrap()],
                )
                .unwrap();
            store
                .agent_lifecycle(Operation::Sweep {
                    now,
                    vault_wait_recipients: Vec::new(),
                    busy_recipients: Vec::new(),
                    held_work: Vec::new(),
                })
                .unwrap();
            // Seq 2: urgent row that bypassed the quarantined `blocked` row and became `uncertain`.
            let mut uncertain_event = occurrence(
                &rooms.peer_room,
                idle.id(),
                "peer",
                "uncertain-after-blocked",
                "message",
                serde_json::json!({"message": "earlier urgent", "sender_room_id": rooms.home}),
            );
            uncertain_event.urgent = true;
            let Outcome::Event(uncertain) = store
                .agent_lifecycle(Operation::Occur(uncertain_event))
                .unwrap()
            else {
                panic!("event")
            };
            store
                .agent_lifecycle(Operation::Attempt {
                    room: rooms.peer_room.clone(),
                    agent: idle.id().into(),
                    sequence: uncertain.sequence,
                    prompt: "uncertain-prompt".into(),
                    target: None,
                    run: Some("uncertain-run".into()),
                    now,
                    work: None,
                    through: uncertain.sequence,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::Receipt {
                    room: rooms.peer_room.clone(),
                    agent: idle.id().into(),
                    sequence: uncertain.sequence,
                    state: "uncertain".into(),
                    now,
                })
                .unwrap();
        }
        let sent = send_to(
            &rooms,
            "idle",
            serde_json::json!({"urgent": true, "message": "blocked by uncertain behind blocked"}),
        )
        .await;
        assert_eq!(sent["status"], "undelivered", "{sent}");
        assert!(
            sent["note"]
                .as_str()
                .is_some_and(|n| n.contains("still unconfirmed")),
            "note must mention still unconfirmed even when a quarantined blocked row precedes it: {sent}"
        );
    });
}

#[test]
fn row_1609_repro_30x_under_load() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    };
    struct LoadWorkersGuard {
        stop: Arc<AtomicBool>,
        workers: Vec<std::thread::JoinHandle<()>>,
    }
    impl Drop for LoadWorkersGuard {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            for worker in self.workers.drain(..) {
                let _ = worker.join();
            }
        }
    }
    let io_dir = Arc::new(crate::test_temp_dir::TestTempDir::new("row1609-load"));
    let stop = Arc::new(AtomicBool::new(false));
    let mut load_guard = LoadWorkersGuard {
        stop: Arc::clone(&stop),
        workers: Vec::new(),
    };
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    for _ in 0..(cpus * 6) {
        let stop = Arc::clone(&stop);
        load_guard.workers.push(std::thread::spawn(move || {
            let mut acc: u64 = 1;
            while !stop.load(Ordering::Relaxed) {
                acc = acc.wrapping_mul(6364136223846793005).wrapping_add(1);
                std::hint::black_box(acc);
            }
        }));
    }
    for worker in 0..2 {
        let stop = Arc::clone(&stop);
        let io_dir = Arc::clone(&io_dir);
        load_guard.workers.push(std::thread::spawn(move || {
            let path = io_dir.path().join(format!("load-{worker}.bin"));
            let buf = vec![0x5au8; 64 * 1024];
            while !stop.load(Ordering::Relaxed) {
                if let Ok(mut f) = std::fs::File::create(&path) {
                    use std::io::Write;
                    let _ = f.write_all(&buf);
                    let _ = f.sync_all();
                }
                let _ = std::process::Command::new("/bin/sh")
                    .args(["-c", "true"])
                    .status();
            }
        }));
    }
    let mut started_count = 0usize;
    let mut queued_count = 0usize;
    let mut other_count = 0usize;
    for iter in 0..30 {
        let (status, elapsed_ms, note, state_after, eventually_running) =
            std::thread::Builder::new()
                .name(format!("row1609-repro-{iter}"))
                .stack_size(32 * 1024 * 1024)
                .spawn(move || {
                    let rt = tokio::runtime::Builder::new_multi_thread()
                        .worker_threads(2)
                        .thread_stack_size(
                            crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE,
                        )
                        .enable_all()
                        .build()
                        .unwrap();
                    rt.block_on(async {
                        use crate::durable_state::agent_lifecycle::{
                            occurrence, Operation, Outcome,
                        };
                        let rooms =
                            Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
                        let idle = spawn_idle(&rooms).await;
                        {
                            let app = rooms.app.lock().await;
                            let store = app.durable_state_store();
                            let Outcome::Event(old) = store
                                .agent_lifecycle(Operation::Occur(occurrence(
                                    &rooms.peer_room,
                                    idle.id(),
                                    "peer",
                                    "corrupt-old-delivery",
                                    "peer_event",
                                    serde_json::json!({}),
                                )))
                                .unwrap()
                            else {
                                panic!("event")
                            };
                            rusqlite::Connection::open(store.path())
                                .unwrap()
                                .execute(
                                    "UPDATE agent_inbox SET payload='broken' WHERE sequence=?1",
                                    [i64::try_from(old.sequence).unwrap()],
                                )
                                .unwrap();
                            store
                                .agent_lifecycle(Operation::Sweep {
                                    now: crate::session::unix_epoch_ms(),
                                    vault_wait_recipients: Vec::new(),
                                    busy_recipients: Vec::new(),
                                    held_work: Vec::new(),
                                })
                                .unwrap();
                        }
                        let t0 = std::time::Instant::now();
                        let sent = send_urgent_and_await_start(
                            &rooms,
                            "idle",
                            idle.id(),
                            serde_json::json!({"urgent": true, "message": "wake up for new work"}),
                            "row 1609 green 30x under load",
                        )
                        .await;
                        let elapsed_ms = t0.elapsed().as_millis();
                        let seq = sent["sequence"].as_u64().unwrap();
                        let state_after = rooms.inline_message_row(seq).await.0.state;
                        let status = sent["status"].as_str().unwrap_or("").to_string();
                        let note = sent["note"].as_str().unwrap_or("").to_string();
                        let eventually_running =
                            rooms.turn_running(&rooms.peer_room, idle.id()).await;
                        (status, elapsed_ms, note, state_after, eventually_running)
                    })
                })
                .unwrap()
                .join()
                .unwrap();
        match status.as_str() {
            "started" => started_count += 1,
            "queued" => queued_count += 1,
            _ => other_count += 1,
        }
        assert!(eventually_running, "iter={iter:02} must be running");
        eprintln!(
            "ROW1609_GREEN iter={iter:02} status={status} elapsed_ms={elapsed_ms} state_after={state_after} eventually_running={eventually_running} note={note:?}"
        );
    }
    drop(load_guard);
    eprintln!(
        "ROW1609_GREEN SUMMARY: started={started_count} queued={queued_count} other={other_count}"
    );
}

#[test]
fn row2987_unsteerable_urgent_message_gives_way_out_honest_resend_and_arrival_notice() {
    run_peer_test("row2987-unsteerable-urgent-wayout", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        // Make peer's running turn unable to accept a mid-turn steer (provider run not running).
        {
            let app = rooms.app.lock().await;
            let old = app
                .providers()
                .get_run_for_agent(&rooms.peer_room, rooms.peer.id())
                .unwrap();
            let request = crate::provider::LaunchProviderRequest::new(
                &rooms.peer_room,
                "dev-stub",
                "dev-stub",
                "default",
                "model",
            )
            .with_agent_id(rooms.peer.id());
            let run = crate::provider::RuntimeProviderRun::new(
                old.id(),
                &request,
                crate::provider::ProviderLaunchResult {
                    endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                    process_label: "unsteerable-turn".into(),
                    pty_target: None,
                    pty_program: None,
                    pty_args: Vec::new(),
                    pty_env: std::collections::BTreeMap::new(),
                    pty_env_remove: Vec::new(),
                    working_directory: None,
                    structured_endpoint: None,
                },
            );
            app.providers_mut().insert_run_for_test(run.clone());
            app.update_provider_run_projection(run);
        }

        let key = serde_json::json!({"urgent": true, "idempotency_key": "r2987-wayout"});
        let sent = send_to(&rooms, "peer", key.clone()).await;
        assert_eq!(sent["status"], "undelivered", "{sent}");
        let note = sent["note"].as_str().unwrap_or("");
        assert!(
            note.contains("could not accept a steer")
                && note.contains("Stop peer's running turn")
                && note.contains("start its next turn")
                && note.contains("notice when it arrives"),
            "plain-word way out and arrival promise missing: {sent}"
        );
        let seq = sent["sequence"].as_u64().unwrap();

        // Resending with the same idempotency key and urgent:true must stay honestly undelivered
        // with the same way-out note, not flip to "Delivery has not been confirmed".
        let resent = send_to(&rooms, "peer", key).await;
        assert_eq!(resent["sequence"], seq);
        assert_eq!(resent["status"], "undelivered", "{resent}");
        assert!(
            resent["note"]
                .as_str()
                .is_some_and(|n| n.contains("Stop peer's running turn")),
            "resend must keep the plain-word way out: {resent}"
        );

        // Once the recipient reads or starts its next turn for the delayed urgent message, the
        // sender receives one `message_delivered` arrival line in its inbox (and reading again
        // does not duplicate it).
        rooms
            .router
            .runtime_state
            .read_agent_inbox(
                &rooms.peer_room,
                rooms.peer.id(),
                None,
                &serde_json::json!({"sequence": seq}),
            )
            .expect("peer reads the delayed urgent message");
        rooms
            .router
            .runtime_state
            .read_agent_inbox(
                &rooms.peer_room,
                rooms.peer.id(),
                None,
                &serde_json::json!({"sequence": seq}),
            )
            .expect("second inbox read is idempotent");
        let sender_inbox = rooms
            .app
            .lock()
            .await
            .durable_state_store()
            .agent_inbox(&rooms.home, rooms.sender.id(), 0)
            .unwrap();
        let delivered_rows: Vec<_> = sender_inbox
            .iter()
            .filter(|event| {
                event.kind == crate::durable_state::agent_lifecycle::MESSAGE_DELIVERED
                    && event.payload["message_sequence"] == seq
            })
            .collect();
        assert_eq!(
            delivered_rows.len(),
            1,
            "sender must receive exactly one message_delivered line: {sender_inbox:?}"
        );
        let delivered = delivered_rows[0];
        assert_eq!(delivered.source_id, rooms.peer.id());
        assert!(
            delivered.payload["summary"]
                .as_str()
                .is_some_and(|s| s.contains(&seq.to_string()) && s.contains("arrived")),
            "arrival notice summary must be plain words naming sequence {seq}: {delivered:?}"
        );
        let read_view = rooms
            .router
            .runtime_state
            .read_agent_inbox(
                &rooms.home,
                rooms.sender.id(),
                None,
                &serde_json::json!({"sequence": delivered.sequence}),
            )
            .expect("sender reads arrival notice through chariox.events.inbox");
        let notice = &read_view["events"][0];
        assert_eq!(notice["kind"], "message_delivered", "{read_view}");
        assert_eq!(
            notice["payload"]["delivery"], "read_in_inbox",
            "{read_view}"
        );
        assert!(
            notice["payload"]["summary"]
                .as_str()
                .is_some_and(|s| s.contains(&seq.to_string()) && s.contains("arrived")),
            "inbox view must carry plain-word arrival summary: {read_view}"
        );
    });
}

#[test]
fn row2987_promoted_nonurgent_message_emits_arrival_notice_once_delivered() {
    run_peer_test("row2987-promoted-nonurgent-arrival", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        // Make peer's running turn unable to accept a mid-turn steer (provider run not running).
        {
            let app = rooms.app.lock().await;
            let old = app
                .providers()
                .get_run_for_agent(&rooms.peer_room, rooms.peer.id())
                .unwrap();
            let request = crate::provider::LaunchProviderRequest::new(
                &rooms.peer_room,
                "dev-stub",
                "dev-stub",
                "default",
                "model",
            )
            .with_agent_id(rooms.peer.id());
            let run = crate::provider::RuntimeProviderRun::new(
                old.id(),
                &request,
                crate::provider::ProviderLaunchResult {
                    endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                    process_label: "unsteerable-turn".into(),
                    pty_target: None,
                    pty_program: None,
                    pty_args: Vec::new(),
                    pty_env: std::collections::BTreeMap::new(),
                    pty_env_remove: Vec::new(),
                    working_directory: None,
                    structured_endpoint: None,
                },
            );
            app.providers_mut().insert_run_for_test(run.clone());
            app.update_provider_run_projection(run);
        }

        // Case 1: non-urgent send promoted via chariox.promote_agent_message.
        let queued = send_to(&rooms, "peer", serde_json::json!({})).await;
        assert_eq!(queued["status"], "queued", "{queued}");
        let seq1 = queued["sequence"].as_u64().unwrap();
        let promoted = rooms.promote(queued["message_id"].as_str().unwrap()).await;
        assert_eq!(promoted["status"], "undelivered", "{promoted}");
        assert!(
            promoted["note"]
                .as_str()
                .is_some_and(|n| n.contains("notice when it arrives")),
            "promoted refusal must promise arrival notice: {promoted}"
        );

        // Case 2: non-urgent send promoted via urgent resend with same idempotency key.
        let queued2 = send_to(
            &rooms,
            "peer",
            serde_json::json!({"idempotency_key": "r2987-promote-resend"}),
        )
        .await;
        assert_eq!(queued2["status"], "queued", "{queued2}");
        let seq2 = queued2["sequence"].as_u64().unwrap();
        let resent = send_to(
            &rooms,
            "peer",
            serde_json::json!({"urgent": true, "idempotency_key": "r2987-promote-resend"}),
        )
        .await;
        assert_eq!(resent["sequence"], seq2);
        assert_eq!(resent["status"], "undelivered", "{resent}");
        assert!(
            resent["note"]
                .as_str()
                .is_some_and(|n| n.contains("notice when it arrives")),
            "urgent resend promotion must promise arrival notice: {resent}"
        );

        // Recipient reads both delayed promoted messages -> sender gets exactly one notice for each.
        for seq in [seq1, seq2] {
            rooms
                .router
                .runtime_state
                .read_agent_inbox(
                    &rooms.peer_room,
                    rooms.peer.id(),
                    None,
                    &serde_json::json!({"sequence": seq}),
                )
                .expect("peer reads promoted message");
            rooms
                .router
                .runtime_state
                .read_agent_inbox(
                    &rooms.peer_room,
                    rooms.peer.id(),
                    None,
                    &serde_json::json!({"sequence": seq}),
                )
                .expect("repeat read stays idempotent");
        }
        let sender_inbox = rooms
            .app
            .lock()
            .await
            .durable_state_store()
            .agent_inbox(&rooms.home, rooms.sender.id(), 0)
            .unwrap();
        for seq in [seq1, seq2] {
            let notices: Vec<_> = sender_inbox
                .iter()
                .filter(|event| {
                    event.kind == crate::durable_state::agent_lifecycle::MESSAGE_DELIVERED
                        && event.payload["message_sequence"] == seq
                })
                .collect();
            assert_eq!(
                notices.len(),
                1,
                "sender must receive exactly one message_delivered for promoted seq {seq}: {sender_inbox:?}"
            );
        }
    });
}

#[test]
fn row_3234_old_blocked_task_starts_on_quiet_message_while_question_limit_and_stop_hold() {
    use crate::agent::{UsageLimitStop, UsageLimitStopState};
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    run_peer_test("row3234-old-blocked-and-counters", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let now = crate::session::unix_epoch_ms();

        // 1. Idle agent with an old stale Blocked task (interrupted turn / old quota, no open
        // owner question and no active usage limit), nothing armed: one quiet message MUST start
        // its turn immediately.
        let stale_blocked = {
            let mut app = rooms.app.lock().await;
            let agent = spawn_with_level(
                &mut app,
                &rooms.peer_room,
                "oldblocked",
                AgentPermissionLevel::Yolo,
            );
            let store = app.durable_state_store();
            store
                .agent_lifecycle(Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: rooms.peer_room.clone(),
                    agent: agent.id().into(),
                    prompt: "stale-blocked-task".into(),
                    run: None,
                    now: now.saturating_sub(86_400_000),
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::Block {
                    task: "stale-blocked-task".into(),
                    prompt: "stale-blocked-task".into(),
                    reason: "old turn ended before work finished".into(),
                })
                .unwrap();
            agent
        };
        assert_eq!(
            rooms
                .router
                .runtime_state
                .owned
                .what_arms_agent(&rooms.peer_room, stale_blocked.id())
                .unwrap(),
            None,
            "an old stale Blocked task with no owner question or active limit must not arm the agent"
        );
        let sent_stale = send_to(
            &rooms,
            "oldblocked",
            serde_json::json!({"message": "wake-past-old-blocked-3234"}),
        )
        .await;
        assert_eq!(
            sent_stale["status"], "starting",
            "quiet message must start an idle agent with an old stale Blocked task: {sent_stale}"
        );
        assert!(
            rooms
                .wait_for_message_delivery(&rooms.peer_room, stale_blocked.id())
                .await,
            "quiet message must be delivered to agent with old stale Blocked task"
        );

        // 2. Counter-test A: a present question to the owner (`BlockForQuestion`) keeps holding.
        let with_question = {
            let mut app = rooms.app.lock().await;
            let agent = spawn_with_level(
                &mut app,
                &rooms.peer_room,
                "askhold",
                AgentPermissionLevel::Yolo,
            );
            let store = app.durable_state_store();
            store
                .agent_lifecycle(Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: rooms.peer_room.clone(),
                    agent: agent.id().into(),
                    prompt: "open-question-task".into(),
                    run: None,
                    now,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::BlockForQuestion {
                    task: "open-question-task".into(),
                    prompt: "open-question-task".into(),
                    reason: "Need owner approval for step?".into(),
                    reply: None,
                })
                .unwrap();
            agent
        };
        assert!(
            rooms
                .router
                .runtime_state
                .owned
                .what_arms_agent(&rooms.peer_room, with_question.id())
                .unwrap()
                .is_some(),
            "a present question to the owner must keep arming/holding the agent"
        );
        let sent_q = send_to(
            &rooms,
            "askhold",
            serde_json::json!({"message": "hold-behind-owner-question"}),
        )
        .await;
        assert_eq!(
            sent_q["status"], "queued",
            "quiet message must stay queued while a present owner question is open: {sent_q}"
        );
        assert!(
            !rooms
                .message_was_delivered(&rooms.peer_room, with_question.id())
                .await
        );
        {
            let app = rooms.app.lock().await;
            let q_task = app
                .durable_state_store()
                .agent_task("open-question-task")
                .unwrap()
                .expect("question task exists");
            assert_eq!(q_task.state, ExecutionState::Blocked);
        }

        // 3. Counter-test B: an active provider usage limit still running keeps holding.
        let with_limit = {
            let mut app = rooms.app.lock().await;
            let mut agent = spawn_with_level(
                &mut app,
                &rooms.peer_room,
                "limithold",
                AgentPermissionLevel::Yolo,
            );
            agent.set_usage_limit_stop(Some(UsageLimitStop {
                prompt_id: "limited-turn".into(),
                provider: agent.provider().to_string(),
                account_profile: agent.provider_account_profile().to_string(),
                account_label: "default".into(),
                stopped_at_ms: now,
                resumes_at_ms: Some(now + 3_600_000),
                refused: 0,
                state: UsageLimitStopState::Armed {
                    at_ms: now + 3_600_000,
                },
            }));
            app.agents_mut().restore_agent(agent.clone());
            agent
        };
        assert!(
            rooms
                .router
                .runtime_state
                .owned
                .what_arms_agent(&rooms.peer_room, with_limit.id())
                .unwrap()
                .is_some(),
            "an active usage limit must hold quiet messages"
        );
        let sent_limit = send_to(
            &rooms,
            "limithold",
            serde_json::json!({"message": "hold-behind-usage-limit"}),
        )
        .await;
        assert_eq!(
            sent_limit["status"], "queued",
            "quiet message must stay queued while usage limit is active: {sent_limit}"
        );
        assert_eq!(sent_limit["held"], true);
        assert!(
            !rooms
                .message_was_delivered(&rooms.peer_room, with_limit.id())
                .await
        );

        // 4. Counter-test C: an agent the owner stopped stays stopped.
        let stopped = {
            let mut app = rooms.app.lock().await;
            let agent = spawn_with_level(
                &mut app,
                &rooms.peer_room,
                "stopped3234",
                AgentPermissionLevel::Yolo,
            );
            running_turn(&mut app, &rooms.peer_room, agent.id());
            agent
        };
        rooms.owner_stop(&rooms.peer_room, stopped.id()).await;
        match rooms
            .router
            .runtime_state
            .end_agent_turn_for_tests(&rooms.peer_room, stopped.id(), true)
            .await
        {
            Ok(()) | Err(DaemonError::NoActivePrompt { .. }) => {}
            Err(error) => panic!("the cancelled turn settles: {error}"),
        }
        let sent_stopped = send_to(
            &rooms,
            "stopped3234",
            serde_json::json!({"message": "stay-stopped-3234"}),
        )
        .await;
        assert_eq!(sent_stopped["status"], "queued");
        assert_eq!(sent_stopped["held"], true);
        assert!(
            !rooms.turn_running(&rooms.peer_room, stopped.id()).await,
            "owner-stopped agent must stay stopped"
        );
        assert!(
            !rooms
                .message_was_delivered(&rooms.peer_room, stopped.id())
                .await
        );
    });
}

#[test]
fn row_3234_resting_timer_and_program_waits_start_and_keep_waits_intact() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    run_peer_test("row3234-resting-waits", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let now = crate::session::unix_epoch_ms();

        // 1. Resting agent with a scheduled timer: quiet message starts turn, timer stays scheduled.
        let with_timer = spawn_waiting(&rooms).await;
        let sent_timer = send_to(
            &rooms,
            "idle",
            serde_json::json!({"message": "wake-resting-timer-3234"}),
        )
        .await;
        assert_eq!(
            sent_timer["status"], "starting",
            "quiet message must start a resting agent waiting on a timer: {sent_timer}"
        );
        assert!(
            rooms
                .wait_for_message_delivery(&rooms.peer_room, with_timer.id())
                .await
        );
        {
            let app = rooms.app.lock().await;
            let store = app.durable_state_store();
            let timer_wake = store
                .agent_wakes(Some(&rooms.peer_room), Some(with_timer.id()))
                .unwrap()
                .into_iter()
                .find(|w| w.id == "timer-parked")
                .expect("timer wake must remain");
            assert_eq!(timer_wake.state, "scheduled");
            let waiting_task = store.agent_task("armed-turn").unwrap().unwrap();
            assert_eq!(waiting_task.state, ExecutionState::Waiting);
        }

        // 2. Resting agent with a running program wait: quiet message starts turn, process wait stays running.
        let with_prog = {
            let mut app = rooms.app.lock().await;
            let agent = spawn_with_level(
                &mut app,
                &rooms.peer_room,
                "progwait",
                AgentPermissionLevel::Yolo,
            );
            let store = app.durable_state_store();
            store
                .agent_lifecycle(Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: rooms.peer_room.clone(),
                    agent: agent.id().into(),
                    prompt: "prog-task-3234".into(),
                    run: None,
                    now,
                })
                .unwrap();
            let wake: crate::durable_state::agent_lifecycle::AgentWake =
                serde_json::from_value(serde_json::json!({
                    "id": "proc-3234", "task_id": "prog-task-3234", "room_id": rooms.peer_room,
                    "agent_id": agent.id(), "registration_id": "completion-proc-3234",
                    "kind": "process", "label": "long-compile", "state": "running",
                    "created_at_ms": now, "verified_at_ms": now, "next_due_ms": null,
                    "interval_ms": null, "command": ["sleep", "60"], "match_text": null,
                    "matched_at_ms": null, "pid": 4242, "exit_code": null, "fire_count": 0,
                    "missed_fires": 0, "last_fired_at_ms": null, "last_sequence": null,
                    "last_delivery": null, "last_delivered_at_ms": null,
                    "last_acknowledged_at_ms": null, "alerted_sequence": null
                }))
                .unwrap();
            store
                .agent_lifecycle(Operation::CreateWake {
                    task: "prog-task-3234".into(),
                    prompt: "prog-task-3234".into(),
                    wake,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::Yield {
                    task: "prog-task-3234".into(),
                    prompt: "prog-task-3234".into(),
                    registrations: vec!["completion-proc-3234".into()],
                    cursor: 0,
                    reason: "waiting for long-compile".into(),
                    deadline: Some(now + 3_600_000),
                    now,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::Settle {
                    room: rooms.peer_room.clone(),
                    agent: agent.id().into(),
                    prompt: "prog-task-3234".into(),
                    run: "run".into(),
                    has_answer: true,
                    cancelled: false,
                    now,
                })
                .unwrap();
            agent
        };
        let sent_prog = send_to(
            &rooms,
            "progwait",
            serde_json::json!({"message": "wake-resting-prog-3234"}),
        )
        .await;
        assert_eq!(
            sent_prog["status"], "starting",
            "quiet message must start a resting agent waiting on a program: {sent_prog}"
        );
        assert!(
            rooms
                .wait_for_message_delivery(&rooms.peer_room, with_prog.id())
                .await
        );
        {
            let app = rooms.app.lock().await;
            let store = app.durable_state_store();
            let proc_wake = store
                .agent_wakes(Some(&rooms.peer_room), Some(with_prog.id()))
                .unwrap()
                .into_iter()
                .find(|w| w.id == "proc-3234")
                .expect("program wake must remain");
            assert!(matches!(proc_wake.state.as_str(), "starting" | "running"));
            let prog_task = store.agent_task("prog-task-3234").unwrap().unwrap();
            assert_eq!(prog_task.state, ExecutionState::Waiting);
        }
    });
}

async fn wait_for_prompt_id(rooms: &Rooms, room: &str, agent: &str, prompt_id: &str) -> bool {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let found = rooms
                .app
                .lock()
                .await
                .durable_state_store()
                .agent_tasks(Some(room), Some(agent))
                .unwrap()
                .iter()
                .any(|task| task.prompt_id == prompt_id);
            if found {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .is_ok()
}

#[test]
fn row_3234_ten_waiting_messages_deliver_in_one_turn_and_overflow_in_next_turn() {
    run_peer_test("row3234-batch-and-overflow", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let peer_id = rooms.peer.id().to_string();

        // 1. Row 2772 preserved: 10 waiting messages while a turn runs become ONE single turn once
        // the running turn ends, NOT 10 turns; list_session_agents reports all 10 while queued.
        let mut ten_seqs = Vec::new();
        for i in 1..=10 {
            let sent = send_to(
                &rooms,
                "peer",
                serde_json::json!({"message": format!("batch-ten-msg-{i:02}")}),
            )
            .await;
            assert_eq!(sent["status"], "queued", "msg {i} waits while peer runs");
            ten_seqs.push(sent["sequence"].as_u64().unwrap());
        }
        let peer_token = {
            let app = rooms.app.lock().await;
            app.providers()
                .get_run_for_agent(&rooms.peer_room, &peer_id)
                .unwrap()
                .runtime_mcp_auth_token()
                .unwrap()
                .to_owned()
        };
        let listed = rooms
            .router
            .runtime_state
            .dispatch_authenticated_runtime_tool_call(
                &peer_token,
                "chariox.list_session_agents",
                serde_json::json!({}),
            )
            .await
            .unwrap();
        let peer_row = listed.payload["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == peer_id)
            .expect("peer listed");
        assert_eq!(
            peer_row["queued_prompt_count"].as_u64(),
            Some(10),
            "list_session_agents must show all 10 waiting messages: {peer_row}"
        );

        // End the running turn -> turn-end sweep delivers all 10 in ONE single wake turn.
        rooms
            .router
            .runtime_state
            .end_agent_turn_for_tests(&rooms.peer_room, &peer_id, false)
            .await
            .unwrap();
        rooms
            .router
            .runtime_state
            .deliver_agent_inbox_for_test(&rooms.peer_room, &peer_id)
            .await
            .unwrap();
        assert!(
            wait_for_prompt_id(
                &rooms,
                &rooms.peer_room,
                &peer_id,
                &format!("agent-event-{peer_id}-{}", ten_seqs[0]),
            )
            .await,
            "turn-end delivery must start the wake turn for the 10 waiting messages"
        );
        let turn1_prompt = {
            let app = rooms.app.lock().await;
            let session = app.sessions().get_session(&rooms.peer_room).unwrap();
            session
                .active_prompt_for_agent(&peer_id)
                .expect("one wake turn active for all 10 messages")
                .clone()
        };
        for i in 1..=10 {
            let marker = format!("batch-ten-msg-{i:02}");
            assert!(
                turn1_prompt.prompt().contains(&marker),
                "single wake turn must include {marker}"
            );
        }
        {
            let app = rooms.app.lock().await;
            let store = app.durable_state_store();
            let prompt_ids: std::collections::BTreeSet<_> = ten_seqs
                .iter()
                .map(|seq| {
                    store
                        .agent_inbox_event(*seq)
                        .unwrap()
                        .unwrap()
                        .0
                        .prompt_id
                        .unwrap()
                })
                .collect();
            assert_eq!(
                prompt_ids.len(),
                1,
                "all 10 waiting messages must share one turn, not 10: {prompt_ids:?}"
            );
        }

        // 2. Overflow past the 18,000-char inline limit: while Turn 1 runs, queue 24 messages of
        // ~1,200 chars each (~28,800 chars). Only what fits in Turn 2 is admitted; overflow stays
        // `pending` (not prematurely marked `accepted` behind a pointer) and arrives in Turn 3.
        let mut overflow_seqs = Vec::new();
        let pad = "x".repeat(1_150);
        for i in 1..=24 {
            let sent = send_to(
                &rooms,
                "peer",
                serde_json::json!({"message": format!("overflow-msg-{i:02}:{pad}")}),
            )
            .await;
            assert_eq!(sent["status"], "queued", "overflow msg {i} waits");
            overflow_seqs.push(sent["sequence"].as_u64().unwrap());
        }
        // Finish Turn 1 -> deliver Turn 2 (first chunk up to 18k limit).
        rooms
            .router
            .runtime_state
            .end_agent_turn_for_tests(&rooms.peer_room, &peer_id, false)
            .await
            .unwrap();
        rooms
            .router
            .runtime_state
            .deliver_agent_inbox_for_test(&rooms.peer_room, &peer_id)
            .await
            .unwrap();
        assert!(
            wait_for_prompt_id(
                &rooms,
                &rooms.peer_room,
                &peer_id,
                &format!("agent-event-{peer_id}-{}", overflow_seqs[0]),
            )
            .await,
            "Turn 2 must start with the first chunk of overflow messages"
        );
        let turn2_text = {
            let app = rooms.app.lock().await;
            let session = app.sessions().get_session(&rooms.peer_room).unwrap();
            session
                .active_prompt_for_agent(&peer_id)
                .expect("Turn 2 active")
                .prompt()
                .to_string()
        };
        let (admitted_in_turn2, still_pending_after_turn2): (Vec<u64>, Vec<u64>) = {
            let app = rooms.app.lock().await;
            let store = app.durable_state_store();
            let mut admitted = Vec::new();
            let mut pending = Vec::new();
            for seq in &overflow_seqs {
                let (ev, _) = store.agent_inbox_event(*seq).unwrap().unwrap();
                if ev.state == "pending" {
                    assert!(
                        !ev.urgent,
                        "unshown overflow seq {seq} must stay non-urgent so it does not steer Turn 2"
                    );
                    pending.push(*seq);
                } else {
                    admitted.push(*seq);
                }
            }
            (admitted, pending)
        };
        assert!(
            !admitted_in_turn2.is_empty() && !still_pending_after_turn2.is_empty(),
            "Turn 2 must admit only the inline prefix and leave overflow pending (admitted={}, pending={})",
            admitted_in_turn2.len(),
            still_pending_after_turn2.len()
        );
        assert!(
            turn2_text.contains("overflow-msg-01:"),
            "Turn 2 must include the first overflow message"
        );
        let notice = rooms
            .router
            .runtime_state
            .owned
            .queued_messages_notice(&rooms.peer_room, &peer_id)
            .unwrap()
            .expect("queued_messages_notice must still name overflow messages left pending");
        assert!(
            notice.contains("queued for this turn"),
            "notice must tell the agent overflow messages remain: {notice}"
        );

        // Finish Turn 2 -> deliver remaining overflow across subsequent turn(s) until zero remain.
        let mut delivered_texts = vec![turn2_text];
        for _ in 0..4 {
            let next_pending_seq = {
                let app = rooms.app.lock().await;
                let store = app.durable_state_store();
                overflow_seqs.iter().copied().find(|seq| {
                    store.agent_inbox_event(*seq).unwrap().unwrap().0.state == "pending"
                })
            };
            let Some(next_seq) = next_pending_seq else {
                break;
            };
            rooms
                .router
                .runtime_state
                .end_agent_turn_for_tests(&rooms.peer_room, &peer_id, false)
                .await
                .unwrap();
            rooms
                .router
                .runtime_state
                .deliver_agent_inbox_for_test(&rooms.peer_room, &peer_id)
                .await
                .unwrap();
            assert!(
                wait_for_prompt_id(
                    &rooms,
                    &rooms.peer_room,
                    &peer_id,
                    &format!("agent-event-{peer_id}-{next_seq}"),
                )
                .await,
                "remaining overflow starting at seq {next_seq} must start its turn"
            );
            let app = rooms.app.lock().await;
            let session = app.sessions().get_session(&rooms.peer_room).unwrap();
            if let Some(active) = session.active_prompt_for_agent(&peer_id) {
                delivered_texts.push(active.prompt().to_string());
            }
        }
        assert!(
            delivered_texts.len() >= 2,
            "overflow messages must span at least two turns: {}",
            delivered_texts.len()
        );
        for i in 1..=24 {
            let marker = format!("overflow-msg-{i:02}:");
            let count = delivered_texts
                .iter()
                .filter(|text| text.contains(&marker))
                .count();
            assert_eq!(
                count, 1,
                "every overflow message ({marker}) must be delivered exactly once across turns"
            );
        }
    });
}

#[test]
fn row_3234_waiting_message_keeps_attachments_and_urgent_wake_precedes_old_long_message() {
    run_peer_test("row3234-attachments-and-priority", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let peer_id = rooms.peer.id().to_string();

        // 1. A quiet message with an attachment arrives while a turn runs; when the turn ends,
        // the wake turn carries both the message text and its materialized attachment.
        let sent_att = send_to(
            &rooms,
            "peer",
            serde_json::json!({
                "message": "check attached note",
                "attachments": [{
                    "url": "data:text/plain;base64,aGVsbG8gd29ybGQ=",
                    "mime": "text/plain",
                    "filename": "note.txt"
                }]
            }),
        )
        .await;
        assert_eq!(sent_att["status"], "queued");
        rooms
            .router
            .runtime_state
            .end_agent_turn_for_tests(&rooms.peer_room, &peer_id, false)
            .await
            .unwrap();
        rooms
            .router
            .runtime_state
            .deliver_agent_inbox_for_test(&rooms.peer_room, &peer_id)
            .await
            .unwrap();
        assert!(
            rooms
                .wait_for_message_delivery(&rooms.peer_room, &peer_id)
                .await,
            "waiting message with attachment must start its turn"
        );
        {
            let app = rooms.app.lock().await;
            let session = app.sessions().get_session(&rooms.peer_room).unwrap();
            let active = session
                .active_prompt_for_agent(&peer_id)
                .expect("wake prompt active");
            assert!(active.prompt().contains("check attached note"));
            assert!(
                !active.attachments().is_empty(),
                "waiting message attachment must reach the agent's prompt"
            );
        }

        // 2. While a turn runs, an old long waiting message (15,000 chars) arrives, then an urgent
        // message is already pending at the front when the turn ends: the urgent wake runs first
        // (not pushed behind the old long message), and the old long message runs on the next turn.
        let long_old = format!("old-long-waiting:{}", "z".repeat(15_000));
        let sent_long = send_to(&rooms, "peer", serde_json::json!({"message": long_old})).await;
        assert_eq!(sent_long["status"], "queued");
        let long_seq = sent_long["sequence"].as_u64().unwrap();
        // Inject a pending timer wake after the long waiting message so both sit pending when
        // the running turn ends.
        let wake_seq = {
            let app = rooms.app.lock().await;
            let crate::durable_state::agent_lifecycle::Outcome::Event(ev) = app
                .durable_state_store()
                .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Occur(
                    crate::durable_state::agent_lifecycle::occurrence(
                        &rooms.peer_room,
                        &peer_id,
                        "timer-urgent-3234",
                        "timer-urgent-3234-fire",
                        "timer_fired",
                        serde_json::json!({"label": "urgent-timer-reason"}),
                    ),
                ))
                .unwrap()
            else {
                unreachable!()
            };
            ev.sequence
        };
        assert!(wake_seq > long_seq);

        rooms
            .router
            .runtime_state
            .end_agent_turn_for_tests(&rooms.peer_room, &peer_id, false)
            .await
            .unwrap();
        rooms
            .router
            .runtime_state
            .deliver_agent_inbox_for_test(&rooms.peer_room, &peer_id)
            .await
            .unwrap();
        assert!(
            wait_for_prompt_id(
                &rooms,
                &rooms.peer_room,
                &peer_id,
                &format!("agent-event-{peer_id}-{wake_seq}"),
            )
            .await,
            "timer wake must run first"
        );
        {
            let app = rooms.app.lock().await;
            let session = app.sessions().get_session(&rooms.peer_room).unwrap();
            let active = session
                .active_prompt_for_agent(&peer_id)
                .expect("timer wake turn active");
            assert!(
                active.prompt().contains("urgent-timer-reason"),
                "timer wake reason must not be pushed behind an older long waiting message: {}",
                active.prompt()
            );
            let (long_row, _) = app
                .durable_state_store()
                .agent_inbox_event(long_seq)
                .unwrap()
                .unwrap();
            assert_eq!(
                long_row.state, "pending",
                "older long waiting message stays pending for the following turn"
            );
        }
        // Finish the timer wake turn -> the older long waiting message delivers immediately next.
        rooms
            .router
            .runtime_state
            .end_agent_turn_for_tests(&rooms.peer_room, &peer_id, false)
            .await
            .unwrap();
        rooms
            .router
            .runtime_state
            .deliver_agent_inbox_for_test(&rooms.peer_room, &peer_id)
            .await
            .unwrap();
        assert!(
            wait_for_prompt_id(
                &rooms,
                &rooms.peer_room,
                &peer_id,
                &format!("agent-event-{peer_id}-{long_seq}"),
            )
            .await,
            "older long waiting message must start its own turn right after the timer wake"
        );
        {
            let app = rooms.app.lock().await;
            let session = app.sessions().get_session(&rooms.peer_room).unwrap();
            let active = session
                .active_prompt_for_agent(&peer_id)
                .expect("long waiting message turn active");
            assert!(
                active.prompt().contains("old-long-waiting:"),
                "older long waiting message must arrive on the following turn"
            );
        }
    });
}
