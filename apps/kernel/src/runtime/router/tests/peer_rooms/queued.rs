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

/// An idle agent that something will wake: its task is parked on a timer and it runs no turn, as
/// after `events.yield`. A message that is not urgent waits for that next turn. (An idle agent with
/// nothing armed has none coming, so the same message starts its turn: see
/// `a_message_to_an_idle_agent_with_nothing_armed_starts_its_turn`.) The task is made in the durable
/// store alone, so the session state the budget test reads holds no turn of the agent.
async fn spawn_waiting(rooms: &Rooms) -> crate::agent::AgentInstance {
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
            prompt: "armed-turn".into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .expect("the agent has a task");
    rooms.park_on_timer(&rooms.peer_room, agent.id()).await;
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
fn a_message_to_an_idle_agent_queues_and_starts_no_turn() {
    run_peer_test("queued-idle", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let idle = spawn_waiting(&rooms).await;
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
        let idle = spawn_waiting(&rooms).await;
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
        let idle = spawn_waiting(&rooms).await;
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
        let idle = spawn_waiting(&rooms).await;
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
        let idle = spawn_waiting(&rooms).await;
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
        // Its message waits for the armed turn. An agent with nothing armed gets its turn started
        // at once, and that delivery refuses an acknowledgement while it is being submitted.
        let idle = spawn_waiting(&rooms).await;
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
        let idle = spawn_waiting(&rooms).await;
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
        let idle = spawn_waiting(&rooms).await;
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
        let idle = spawn_waiting(&rooms).await;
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
        let idle = spawn_waiting(&rooms).await;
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
        let _idle = spawn_waiting(&rooms).await;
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
fn row3369_in_flight_urgent_message_states_waiting_reason_and_followup_notice() {
    run_peer_test("row3369-waiting-reason-followup", || async {
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let run_id = {
            let app = rooms.app.lock().await;
            let old = app
                .providers()
                .get_run_for_agent(&rooms.peer_room, rooms.peer.id())
                .unwrap();
            // Make the running turn unsteerable (no structured endpoint) so once the lane
            // releases, the background delivery defers to pending instead of steering.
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
            old.id().to_string()
        };

        // Hold the receiver's provider lane past the 750 ms receipt window so send_agent_message
        // returns an in-flight queued receipt while the turn is open.
        let held = rooms.router.provider_runtime_lanes.acquire(&run_id).await;
        let sent = send_to(&rooms, "peer", serde_json::json!({"urgent": true})).await;
        assert_eq!(sent["status"], "queued", "{sent}");
        let note = sent["note"].as_str().unwrap_or("");
        assert!(
            note.contains("open since"),
            "in-flight urgent receipt must tell the sender why it waits (turn open since ...), got: {sent}"
        );
        let seq = sent["sequence"].as_u64().unwrap();

        // Release the lane: background delivery tries to steer, gets refused, and defers to
        // pending. The sender must receive a plain follow-up notice explaining it is still waiting
        // and why, instead of hearing nothing back.
        drop(held);
        rooms
            .router
            .runtime_state
            .wait_for_inbox_deliveries_for_tests()
            .await;

        let sender_inbox = rooms
            .app
            .lock()
            .await
            .durable_state_store()
            .agent_inbox(&rooms.home, rooms.sender.id(), 0)
            .unwrap();
        let waiting_notices: Vec<_> = sender_inbox
            .iter()
            .filter(|event| {
                event.kind == crate::durable_state::agent_lifecycle::MESSAGE_WAITING
                    && event.payload["message_sequence"] == seq
                    && event.payload["delivery"] == "waiting"
            })
            .collect();
        assert_eq!(
            waiting_notices.len(),
            1,
            "sender must receive one passive waiting follow-up when an in-flight urgent message stays pending: {sender_inbox:?}"
        );
        assert!(
            waiting_notices[0].quiet_notice(),
            "waiting notice must be passive (quiet) so it never wakes an idle sender solely to hear still-waiting"
        );
        assert!(
            waiting_notices[0].payload["summary"]
                .as_str()
                .is_some_and(|s| s.contains("still waiting") && s.contains("open since")),
            "waiting follow-up must state still waiting and why: {:?}",
            waiting_notices[0].payload
        );
        // Passive waiting row must NOT become a waking front for the sender.
        let waking_front = rooms
            .app
            .lock()
            .await
            .durable_state_store()
            .agent_work_delivery_front(&rooms.home, rooms.sender.id(), None)
            .unwrap();
        assert!(
            waking_front.is_none(),
            "message_waiting must never start an extra wake turn on the sender: {waking_front:?}"
        );
        // On the sender's next real turn, the passive waiting notice rides along quoted in the
        // prompt and is marked shown (matching row 3368's quiet-notice rule).
        let dummy_real_lead = crate::durable_state::agent_lifecycle::occurrence(
            &rooms.home,
            rooms.sender.id(),
            rooms.peer.id(),
            "real-next-turn",
            "message",
            serde_json::json!({"message": "unrelated real event"}),
        );
        let next_turn_wake = rooms
            .router
            .runtime_state
            .inline_wake(&rooms.home, rooms.sender.id(), &dummy_real_lead, &[], 0)
            .expect("render next real turn wake");
        assert!(
            next_turn_wake
                .text
                .contains("Earlier notices in your inbox")
                && next_turn_wake.text.contains("still waiting"),
            "next real turn must quote passive waiting notice: {}",
            next_turn_wake.text
        );
        assert!(
            next_turn_wake.shown.contains(&waiting_notices[0].sequence),
            "next real turn must mark quoted waiting notice shown: {:?}",
            next_turn_wake.shown
        );

        // Once the recipient reads the message, the pending waiting notice expires and the sender
        // receives the final read notice with a concrete UTC timestamp.
        rooms
            .router
            .runtime_state
            .read_agent_inbox(
                &rooms.peer_room,
                rooms.peer.id(),
                None,
                &serde_json::json!({"sequence": seq}),
            )
            .expect("peer reads message");
        let sender_inbox_after = rooms
            .app
            .lock()
            .await
            .durable_state_store()
            .agent_inbox(&rooms.home, rooms.sender.id(), 0)
            .unwrap();
        assert!(
            sender_inbox_after.iter().all(|event| {
                !(event.kind == crate::durable_state::agent_lifecycle::MESSAGE_WAITING
                    && event.payload["message_sequence"] == seq)
                    || event.state == "expired"
            }),
            "arriving message must expire the pending message_waiting row so sender never sees both: {sender_inbox_after:?}"
        );
        let read_notices: Vec<_> = sender_inbox_after
            .iter()
            .filter(|event| {
                event.kind == crate::durable_state::agent_lifecycle::MESSAGE_DELIVERED
                    && event.payload["message_sequence"] == seq
                    && event.payload["delivery"] == "read_in_inbox"
            })
            .collect();
        assert_eq!(read_notices.len(), 1, "{sender_inbox_after:?}");
        assert!(
            read_notices[0].payload["delivered_at"]
                .as_str()
                .is_some_and(|ts| ts.ends_with('Z')),
            "final read notice must carry a UTC timestamp: {:?}",
            read_notices[0].payload
        );
    });
}

#[test]
fn row3369_antigravity_taken_steer_survives_cold_restart_without_duplicate() {
    run_peer_test("row3369-taken-steer-cold-restart", || async {
        use crate::durable_state::agent_lifecycle::Operation;
        // Real cold restart: boot DaemonApp #1 with on-disk SQLite state, stage steers, write
        // taken/*.json and continuation/*.json receipts, drop DaemonApp #1 completely (hard stop
        // before MarkShown commits), then boot a brand-new DaemonApp #2 from the same saved state
        // with an empty provider_store.
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let restart_config = config.clone();
        let hook_dir = crate::test_support::TestTempDir::new("row3369-taken-restart");
        let taken_dir = hook_dir.path().join("taken");
        let cont_dir = hook_dir.path().join("continuation");
        std::fs::create_dir_all(&taken_dir).unwrap();
        std::fs::create_dir_all(&cont_dir).unwrap();

        let (
            home,
            peer_room,
            sender_id,
            peer_id,
            active_prompt_id,
            run_id,
            taken_seq,
            cont_seq,
            untaken_seq,
        ) = {
            let mut app1 = DaemonApp::bootstrap(config).expect("daemon 1 should boot");
            let home = create_room(&mut app1, "restart-home", None);
            let peer_room = create_room(&mut app1, "restart-peer", None);
            let sender = spawn_with_level(&mut app1, &home, "sender", AgentPermissionLevel::Yolo);
            let peer = spawn_with_level(&mut app1, &peer_room, "peer", AgentPermissionLevel::Yolo);
            let (_, active_prompt_id) = running_turn(&mut app1, &peer_room, peer.id());
            let run_id = app1
                .providers()
                .get_run_for_agent(&peer_room, peer.id())
                .expect("peer run")
                .id()
                .to_string();

            let store = app1.durable_state_store();
            store
                .set_agent_steer_hook_dir(&peer_room, peer.id(), &hook_dir.path().to_string_lossy())
                .unwrap();
            let now = crate::session::unix_epoch_ms();
            let _ = store.agent_lifecycle(Operation::Begin {
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                room: peer_room.clone(),
                agent: peer.id().to_string(),
                prompt: active_prompt_id.clone(),
                run: Some(run_id.clone()),
                now,
            });
            // Three urgent steers accepted into active turn with deferred MarkShown:
            // - 0: hook wrote taken/*.json before hard stop
            // - 1: continuation session/prompt wrote continuation/*.json before hard stop
            // - 2: still in pending/ (neither taken/ nor continuation/) at hard stop
            let mut seqs = Vec::new();
            for (idx, body) in [
                "taken-before-restart",
                "continuation-before-restart",
                "still-pending-at-restart",
            ]
            .into_iter()
            .enumerate()
            {
                let mut msg = crate::durable_state::agent_lifecycle::occurrence(
                    &peer_room,
                    peer.id(),
                    sender.id(),
                    &format!("restart-steer-{idx}"),
                    "message",
                    serde_json::json!({
                        "message": body,
                        "sender_agent_id": sender.id(),
                        "sender_room_id": home,
                    }),
                );
                msg.urgent = true;
                let crate::durable_state::agent_lifecycle::Outcome::Event(sent) =
                    store.agent_lifecycle(Operation::Occur(msg)).unwrap()
                else {
                    unreachable!()
                };
                store
                    .agent_lifecycle(Operation::MarkDeliveryNotice {
                        room: peer_room.clone(),
                        agent: peer.id().to_string(),
                        sequence: sent.sequence,
                    })
                    .unwrap();
                let steer_prompt = format!("steer-prompt-{idx}");
                store
                    .agent_lifecycle(Operation::Attempt {
                        room: peer_room.clone(),
                        agent: peer.id().to_string(),
                        sequence: sent.sequence,
                        prompt: steer_prompt.clone(),
                        target: Some(active_prompt_id.clone()),
                        run: Some(run_id.clone()),
                        now,
                        work: None,
                        through: 0,
                    })
                    .unwrap();
                store
                    .agent_lifecycle(Operation::Receipt {
                        room: peer_room.clone(),
                        agent: peer.id().to_string(),
                        sequence: sent.sequence,
                        state: "accepted".into(),
                        now,
                    })
                    .unwrap();
                if idx == 0 {
                    std::fs::write(
                        taken_dir.join("00000000000000000001.json"),
                        serde_json::json!({"promptId": steer_prompt}).to_string(),
                    )
                    .unwrap();
                } else if idx == 1 {
                    std::fs::write(
                        cont_dir.join("0000-cont.json"),
                        serde_json::json!({"promptId": steer_prompt}).to_string(),
                    )
                    .unwrap();
                }
                seqs.push(sent.sequence);
            }
            // Simulate graceful stop / terminate trying to clean up the hook dir while taken/ and
            // continuation/ still hold unreconciled receipts: the folder and receipts MUST survive.
            crate::provider::cleanup_antigravity_steer_hook_dir(hook_dir.path());
            assert!(
                !crate::provider::read_taken_steer_prompt_ids(hook_dir.path()).is_empty(),
                "graceful stop cleanup must not delete unreconciled taken/ or continuation/ receipts"
            );
            (
                home,
                peer_room,
                sender.id().to_string(),
                peer.id().to_string(),
                active_prompt_id,
                run_id,
                seqs[0],
                seqs[1],
                seqs[2],
            )
            // app1 drops here: simulates kernel stop between receipt write and MarkShown.
        };

        // Boot a brand-new DaemonApp #2 from the saved SQLite state (empty provider_store!).
        let app2 = Arc::new(Mutex::new(
            DaemonApp::bootstrap(restart_config).expect("daemon 2 should boot from saved state"),
        ));
        assert!(
            app2.lock()
                .await
                .providers()
                .get_run_for_agent(&peer_room, &peer_id)
                .is_none(),
            "cold restart must start with an empty provider_store (no live run in memory)"
        );
        let router2 = CommandRouter::with_interactive_capacity(app2.clone(), 4);

        // Cold restart recovery reconciles taken/ and continuation/ receipts BEFORE settling the
        // interrupted turn (which runs unread_steers::turn_ended).
        router2
            .runtime_state
            .reconcile_taken_antigravity_steers_for_agent(&peer_room, &peer_id);
        let now = crate::session::unix_epoch_ms();
        app2.lock()
            .await
            .durable_state_store()
            .agent_lifecycle(Operation::Settle {
                room: peer_room.clone(),
                agent: peer_id.clone(),
                prompt: active_prompt_id,
                run: run_id,
                has_answer: false,
                cancelled: true,
                now,
            })
            .unwrap();

        let (taken_row, taken_shown, cont_row, cont_shown, untaken_row, untaken_shown) = {
            let app = app2.lock().await;
            let (t_row, t_shown) = app
                .durable_state_store()
                .agent_inbox_event(taken_seq)
                .unwrap()
                .unwrap();
            let (c_row, c_shown) = app
                .durable_state_store()
                .agent_inbox_event(cont_seq)
                .unwrap()
                .unwrap();
            let (u_row, u_shown) = app
                .durable_state_store()
                .agent_inbox_event(untaken_seq)
                .unwrap()
                .unwrap();
            (t_row, t_shown, c_row, c_shown, u_row, u_shown)
        };
        assert!(
            taken_shown && matches!(taken_row.state.as_str(), "accepted" | "acknowledged"),
            "steer positively recorded in taken/ before hard restart must stay shown and never revert/duplicate: {taken_row:?} shown={taken_shown}"
        );
        assert!(
            cont_shown && matches!(cont_row.state.as_str(), "accepted" | "acknowledged"),
            "continuation steer persisted before hard restart must stay shown and never resend: {cont_row:?} shown={cont_shown}"
        );
        assert!(
            !untaken_shown && untaken_row.state == "pending",
            "steer without a taken/ or continuation/ receipt must revert to pending after restart so it is never lost: {untaken_row:?} shown={untaken_shown}"
        );
        // Receipt files are removed ONLY after MarkShown committed durably.
        assert!(
            crate::provider::read_taken_steer_prompt_ids(hook_dir.path()).is_empty(),
            "reconciled taken/ and continuation/ receipt files should be cleaned up once MarkShown commits"
        );
        let sender_inbox = app2
            .lock()
            .await
            .durable_state_store()
            .agent_inbox(&home, &sender_id, 0)
            .unwrap();
        for seq in [taken_seq, cont_seq] {
            let notices: Vec<_> = sender_inbox
                .iter()
                .filter(|e| {
                    e.kind == crate::durable_state::agent_lifecycle::MESSAGE_DELIVERED
                        && e.payload["message_sequence"] == seq
                        && e.payload["delivery"] == "steered"
                })
                .collect();
            assert_eq!(
                notices.len(),
                1,
                "reconciled steer seq {seq} must notify sender once on MarkShown: {sender_inbox:?}"
            );
        }
    });
}

#[test]
fn row3369_same_machine_sender_hears_once_on_stop_archive_delete_and_room_delete() {
    run_peer_test("row3369-same-machine-undelivered-notices", || async {
        use crate::durable_state::agent_lifecycle::{
            Operation, MESSAGE_DELIVERED, MESSAGE_WAITING,
        };
        // 1) Stopped, Archived, Deleted (in peer_room while sender lives in home room), and
        // 2) RoomDeleted (peer_room deleted while sender survives in home room).
        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let runtime = rooms.router.runtime_state.clone();
        let now = crate::session::unix_epoch_ms();

        // Helper to record a pending delayed urgent message from sender -> peer with waiting notice.
        let stage_delayed = |target_room: &str, target_agent: &str, key: &str| {
            let store = runtime.owned.durable_state_store.clone();
            let mut msg = crate::durable_state::agent_lifecycle::occurrence(
                target_room,
                target_agent,
                rooms.sender.id(),
                key,
                "message",
                serde_json::json!({
                    "message": "urgent check",
                    "sender_agent_id": rooms.sender.id(),
                    "sender_room_id": rooms.home,
                }),
            );
            msg.urgent = true;
            let crate::durable_state::agent_lifecycle::Outcome::Event(sent) =
                store.agent_lifecycle(Operation::Occur(msg)).unwrap()
            else {
                unreachable!()
            };
            store
                .agent_lifecycle(Operation::MarkDeliveryNotice {
                    room: target_room.into(),
                    agent: target_agent.into(),
                    sequence: sent.sequence,
                })
                .unwrap();
            store
                .agent_lifecycle(Operation::NotifyMessageWaiting {
                    room: target_room.into(),
                    agent: target_agent.into(),
                    sequence: sent.sequence,
                    reason: "turn busy".into(),
                    now,
                })
                .unwrap();
            sent.sequence
        };

        // Case A: Stopped by owner -> sweep tells sender once with `stopped`.
        let stopped_seq = stage_delayed(&rooms.peer_room, rooms.peer.id(), "case-stopped");
        let stopped_task = {
            let store = runtime.owned.durable_state_store.clone();
            let crate::durable_state::agent_lifecycle::Outcome::Task(task) = store
                .agent_lifecycle(Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: rooms.peer_room.clone(),
                    agent: rooms.peer.id().to_string(),
                    prompt: "peer-stopped-turn".into(),
                    run: None,
                    now,
                })
                .unwrap()
            else {
                unreachable!()
            };
            store
                .agent_lifecycle(Operation::CancelTask {
                    task: task.task_id.clone(),
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    revision: task.revision,
                })
                .unwrap();
            task.task_id
        };
        let _ = stopped_task;
        runtime.sweep_agent_lifecycle().await.unwrap();
        runtime.sweep_agent_lifecycle().await.unwrap();
        let inbox_after_stop = runtime
            .owned
            .durable_state_store
            .agent_inbox(&rooms.home, rooms.sender.id(), 0)
            .unwrap();
        let stopped_notices: Vec<_> = inbox_after_stop
            .iter()
            .filter(|e| {
                e.kind == MESSAGE_DELIVERED
                    && e.payload["message_sequence"] == stopped_seq
                    && e.payload["undelivered_reason"] == "stopped"
            })
            .collect();
        assert_eq!(stopped_notices.len(), 1, "{inbox_after_stop:?}");

        // Case B: Archived agent -> sweep tells sender once and expires waiting notice.
        let archived_seq = stage_delayed(&rooms.peer_room, rooms.peer.id(), "case-archived");
        runtime.archive_agent_for_test(rooms.peer.id()).unwrap();
        runtime.sweep_agent_lifecycle().await.unwrap();
        runtime.sweep_agent_lifecycle().await.unwrap();

        let inbox = runtime
            .owned
            .durable_state_store
            .agent_inbox(&rooms.home, rooms.sender.id(), 0)
            .unwrap();
        let archived_notices: Vec<_> = inbox
            .iter()
            .filter(|e| {
                e.kind == MESSAGE_DELIVERED
                    && e.payload["message_sequence"] == archived_seq
                    && e.payload["undelivered_reason"] == "archived"
            })
            .collect();
        assert_eq!(archived_notices.len(), 1, "{inbox:?}");
        assert!(inbox.iter().all(|e| {
            !(e.kind == MESSAGE_WAITING && e.payload["message_sequence"] == archived_seq)
                || e.state == "expired"
        }));

        // Case C: Deleted agent (`destroy_agent`) -> sender hears once with `deleted`.
        let deleted_seq = stage_delayed(&rooms.peer_room, rooms.peer.id(), "case-deleted");
        runtime
            .destroy_agent(rooms.peer.id(), crate::session::DEFAULT_LOCAL_USER_ID)
            .await
            .expect("destroy peer agent");
        let inbox_after_delete = runtime
            .owned
            .durable_state_store
            .agent_inbox(&rooms.home, rooms.sender.id(), 0)
            .unwrap();
        let deleted_notices: Vec<_> = inbox_after_delete
            .iter()
            .filter(|e| {
                e.kind == MESSAGE_DELIVERED
                    && e.payload["message_sequence"] == deleted_seq
                    && e.payload["undelivered_reason"] == "deleted"
            })
            .collect();
        assert_eq!(deleted_notices.len(), 1, "{inbox_after_delete:?}");

        // Case D: Room deleted while a live peer inside it holds an unread delayed urgent message
        // from a sender in a surviving Room -> surviving sender hears once with `room_deleted`.
        let rooms_d = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let runtime_d = rooms_d.router.runtime_state.clone();
        let mut room_msg = crate::durable_state::agent_lifecycle::occurrence(
            &rooms_d.peer_room,
            rooms_d.peer.id(),
            rooms_d.sender.id(),
            "case-room-deleted",
            "message",
            serde_json::json!({
                "message": "urgent before room delete",
                "sender_agent_id": rooms_d.sender.id(),
                "sender_room_id": rooms_d.home,
            }),
        );
        room_msg.urgent = true;
        let crate::durable_state::agent_lifecycle::Outcome::Event(room_sent) = runtime_d
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Occur(room_msg))
            .unwrap()
        else {
            unreachable!()
        };
        runtime_d
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::MarkDeliveryNotice {
                room: rooms_d.peer_room.clone(),
                agent: rooms_d.peer.id().to_string(),
                sequence: room_sent.sequence,
            })
            .unwrap();
        runtime_d
            .delete_session_id(&rooms_d.peer_room)
            .await
            .expect("delete peer room");
        let inbox_after_room = runtime_d
            .owned
            .durable_state_store
            .agent_inbox(&rooms_d.home, rooms_d.sender.id(), 0)
            .unwrap();
        let room_del_notices: Vec<_> = inbox_after_room
            .iter()
            .filter(|e| {
                e.kind == MESSAGE_DELIVERED
                    && e.payload["message_sequence"] == room_sent.sequence
                    && e.payload["undelivered_reason"] == "room_deleted"
            })
            .collect();
        assert_eq!(room_del_notices.len(), 1, "{inbox_after_room:?}");
    });
}

#[test]
fn row2987_antigravity_yielded_turn_settles_only_on_positive_stop_and_protects_silence_and_bg_work()
{
    run_peer_test("row2987-agy-positive-yield-stop", || async {
        use crate::durable_state::agent_lifecycle::{AgentWake, ExecutionState, Operation};
        use crate::runtime::state::agent_inbox_delivery::YieldedTurnSettle;

        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let peer_id = rooms.peer.id().to_string();
        let peer_room = rooms.peer_room.clone();
        let hook_dir = crate::test_support::TestTempDir::new("row2987-agy-yield-stop");

        let initial_run_id = {
            let app = rooms.app.lock().await;
            app.providers()
                .get_run_for_agent(&peer_room, &peer_id)
                .expect("peer run")
                .id()
                .to_string()
        };
        let _ = rooms
            .router
            .runtime_state
            .pump_owned_provider_output(&peer_room, &initial_run_id, Vec::new(), false)
            .await;

        let now = crate::session::unix_epoch_ms();
        // 5 full minutes of silent thinking after yield.
        let five_min_ago = now.saturating_sub(300_000);
        let (active_prompt_id, task_id) = {
            let app = rooms.app.lock().await;
            let session = app.sessions().get_session(&peer_room).unwrap();
            let active = app
                .prompt_state_owner()
                .active_prompt_for_agent(&session, &peer_id)
                .expect("peer has an open running turn");
            let run = app
                .providers()
                .get_run_for_agent(&peer_room, &peer_id)
                .expect("peer run");
            let agy_run = run
                .clone()
                .with_provider_for_test("antigravity")
                .with_process_env_for_test(
                    crate::provider::ANTIGRAVITY_STEER_HOOK_DIR_ENV,
                    hook_dir.path().to_string_lossy().into_owned(),
                )
                .with_last_output_at_ms_for_test(five_min_ago);
            app.providers_mut().insert_run_for_test(agy_run.clone());
            app.update_provider_run_projection(agy_run);

            let store = app.durable_state_store();
            let crate::durable_state::agent_lifecycle::Outcome::Task(task) = store
                .agent_lifecycle(Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: peer_room.clone(),
                    agent: peer_id.clone(),
                    prompt: active.id().into(),
                    run: Some(run.id().into()),
                    now: five_min_ago,
                })
                .expect("begin yielded turn task")
            else {
                unreachable!()
            };
            let wake: AgentWake = serde_json::from_value(serde_json::json!({
                "id": "timer-yield-agy",
                "task_id": task.task_id,
                "room_id": peer_room,
                "agent_id": peer_id,
                "registration_id": "completion-timer-yield-agy",
                "kind": "timer",
                "label": "check build",
                "state": "scheduled",
                "created_at_ms": five_min_ago,
                "verified_at_ms": five_min_ago,
                "next_due_ms": five_min_ago + 1_000,
                "interval_ms": null,
                "command": [],
                "match_text": null,
                "matched_at_ms": null,
                "pid": null,
                "exit_code": null,
                "fire_count": 0,
                "missed_fires": 0,
                "last_fired_at_ms": null,
                "last_sequence": null,
                "last_delivery": null,
                "last_delivered_at_ms": null,
                "last_acknowledged_at_ms": null,
                "alerted_sequence": null
            }))
            .unwrap();
            store
                .agent_lifecycle(Operation::CreateWake {
                    task: task.task_id.clone(),
                    prompt: active.id().into(),
                    wake,
                })
                .expect("create wake");
            store
                .agent_lifecycle(Operation::Yield {
                    task: task.task_id.clone(),
                    prompt: active.id().into(),
                    registrations: vec!["completion-timer-yield-agy".into()],
                    cursor: 0,
                    deadline: Some(now + 600_000),
                    reason: "waiting on build".into(),
                    now: five_min_ago,
                })
                .expect("yield open turn");
            store
                .agent_lifecycle(Operation::FireWakes { now })
                .expect("fire due wake");
            (active.id().to_string(), task.task_id)
        };

        let runtime = rooms.router.runtime_state.clone();

        // 1. 5 minutes of silent thinking with NO Stop marker: stays undisturbed (no silence limit).
        assert_eq!(
            runtime
                .settle_open_yielded_turn_if_ready(&peer_room, &peer_id)
                .await
                .unwrap(),
            YieldedTurnSettle::NotYielded,
            "5 min silent thinking without a positive Stop marker must stay undisturbed"
        );

        // 2. Hook killed between PreInvocation and PostInvocation (model-in-flight present):
        // stays undisturbed even if a stale yield-stop-ready exists.
        std::fs::write(hook_dir.path().join("model-in-flight"), "1").unwrap();
        std::fs::write(hook_dir.path().join("yield-stop-ready"), "1").unwrap();
        assert_eq!(
            runtime
                .settle_open_yielded_turn_if_ready(&peer_room, &peer_id)
                .await
                .unwrap(),
            YieldedTurnSettle::NotYielded,
            "model-in-flight left by a killed hook must keep the yielded turn undisturbed"
        );
        std::fs::remove_file(hook_dir.path().join("model-in-flight")).unwrap();
        std::fs::remove_file(hook_dir.path().join("yield-stop-ready")).unwrap();

        // 3a. `continuation-paused` (fullyIdle=false) AND bare `stop-allowed` (Stop missing
        // terminationReason) must never settle an open yielded turn.
        std::fs::write(hook_dir.path().join("continuation-paused"), "1").unwrap();
        std::fs::write(hook_dir.path().join("stop-allowed"), "1").unwrap();
        assert_eq!(
            runtime
                .settle_open_yielded_turn_if_ready(&peer_room, &peer_id)
                .await
                .unwrap(),
            YieldedTurnSettle::NotYielded,
            "continuation-paused or bare stop-allowed without yield-stop-ready must never settle"
        );
        std::fs::remove_file(hook_dir.path().join("continuation-paused")).unwrap();

        // 3b. Background build or sub-agent in active_background_tools: stays undisturbed even
        // when yield-stop-ready is on disk.
        std::fs::write(hook_dir.path().join("yield-stop-ready"), "1").unwrap();
        {
            let mut activity = runtime.owned.prompt_activity.write();
            let entry = activity.entry(initial_run_id.clone()).or_default();
            entry.active_background_tools.insert(
                "bg-build-1".into(),
                chariox_kernel_base::app::prompt_activity::BackgroundToolActivity {
                    name: "run_command".into(),
                    started_at_ms: five_min_ago,
                    ephemeral: false,
                },
            );
        }
        assert_eq!(
            runtime
                .settle_open_yielded_turn_if_ready(&peer_room, &peer_id)
                .await
                .unwrap(),
            YieldedTurnSettle::NotYielded,
            "background build must keep the yielded turn undisturbed"
        );
        {
            let mut activity = runtime.owned.prompt_activity.write();
            let entry = activity.entry(initial_run_id.clone()).or_default();
            entry.active_background_tools.clear();
            entry.active_background_tools.insert(
                "subagent-1".into(),
                chariox_kernel_base::app::prompt_activity::BackgroundToolActivity {
                    name: "invoke_subagent".into(),
                    started_at_ms: five_min_ago,
                    ephemeral: false,
                },
            );
        }
        assert_eq!(
            runtime
                .settle_open_yielded_turn_if_ready(&peer_room, &peer_id)
                .await
                .unwrap(),
            YieldedTurnSettle::NotYielded,
            "running sub-agent must keep the yielded turn undisturbed"
        );
        {
            let mut activity = runtime.owned.prompt_activity.write();
            if let Some(entry) = activity.get_mut(&initial_run_id) {
                entry.active_background_tools.clear();
            }
        }

        // 3c. An in-flight (`submitting`) or `uncertain` urgent steer must block retirement so we
        // never tear down the active Antigravity run out from under a staged/unconfirmed steer.
        let submitting_seq = {
            let store = runtime.owned.durable_state_store.clone();
            let mut urgent = crate::durable_state::agent_lifecycle::occurrence(
                &peer_room,
                &peer_id,
                rooms.sender.id(),
                "row2987-submitting-urgent",
                "message",
                serde_json::json!({
                    "message": "steer in flight",
                    "sender_agent_id": rooms.sender.id(),
                    "sender_room_id": rooms.home,
                }),
            );
            urgent.urgent = true;
            let crate::durable_state::agent_lifecycle::Outcome::Event(sent) =
                store.agent_lifecycle(Operation::Occur(urgent)).unwrap()
            else {
                unreachable!()
            };
            store
                .agent_lifecycle(Operation::Attempt {
                    room: peer_room.clone(),
                    agent: peer_id.clone(),
                    sequence: sent.sequence,
                    prompt: "steer-submitting-1".into(),
                    target: Some(active_prompt_id.clone()),
                    run: Some(initial_run_id.clone()),
                    now,
                    work: None,
                    through: 0,
                })
                .unwrap();
            sent.sequence
        };
        let tasks_now = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(&peer_room), Some(&peer_id))
            .unwrap();
        assert!(
            !runtime
                .agent_has_deliverable_inbox_work(&peer_room, &peer_id, &tasks_now)
                .unwrap(),
            "submitting urgent steer must not count as deliverable inbox work"
        );
        assert_eq!(
            runtime
                .settle_open_yielded_turn_if_ready(&peer_room, &peer_id)
                .await
                .unwrap(),
            YieldedTurnSettle::NotYielded,
            "submitting urgent steer must block yielded-turn retirement"
        );
        // Move to `uncertain` via Receipt(state="uncertain") -> must STILL block retirement.
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Receipt {
                room: peer_room.clone(),
                agent: peer_id.clone(),
                sequence: submitting_seq,
                state: "uncertain".into(),
                now,
            })
            .unwrap();
        assert!(
            !runtime
                .agent_has_deliverable_inbox_work(&peer_room, &peer_id, &tasks_now)
                .unwrap(),
            "uncertain urgent steer must not count as deliverable inbox work"
        );
        assert_eq!(
            runtime
                .settle_open_yielded_turn_if_ready(&peer_room, &peer_id)
                .await
                .unwrap(),
            YieldedTurnSettle::NotYielded,
            "uncertain urgent steer must block yielded-turn retirement"
        );
        // Clear the synthetic urgent row (`uncertain` -> `shown` -> `handled`) so subsequent steps
        // test clean wake settlement.
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Receipt {
                room: peer_room.clone(),
                agent: peer_id.clone(),
                sequence: submitting_seq,
                state: "accepted".into(),
                now,
            })
            .unwrap();
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(Operation::Ack {
                room: peer_room.clone(),
                agent: peer_id.clone(),
                sequence: submitting_seq,
                handled: true,
                reader: None,
                now,
            })
            .unwrap();

        // 4. Single waiting timer per (room, agent) when the lane is contended: never a chain.
        {
            let _held_lane = runtime
                .provider_runtime_lanes
                .acquire(&initial_run_id)
                .await;
            let (first, second) = tokio::join!(
                runtime.settle_open_yielded_turn_if_ready(&peer_room, &peer_id),
                runtime.settle_open_yielded_turn_if_ready(&peer_room, &peer_id),
            );
            assert_eq!(first.unwrap(), YieldedTurnSettle::Deferred);
            assert_eq!(second.unwrap(), YieldedTurnSettle::Deferred);
            let timer_count = runtime
                .owned
                .yielded_turn_settle_timers
                .lock()
                .unwrap()
                .len();
            assert_eq!(
                timer_count, 1,
                "at most one waiting timer may exist per (room, agent)"
            );
        }

        // 5. Positive Stop sign with zero tools, zero background tools, zero model-in-flight:
        // deliver_agent_inbox settles the yielded turn cleanly and starts the next turn for the
        // agent's own wake.
        runtime
            .deliver_agent_inbox(&peer_room, &peer_id)
            .await
            .expect("deliver own wake past positive-Stop yielded Antigravity turn");

        let (current_prompt, task_after) = {
            let app = rooms.app.lock().await;
            let session = app.sessions().get_session(&peer_room).unwrap();
            let current = app
                .prompt_state_owner()
                .active_prompt_for_agent(&session, &peer_id)
                .map(|p| p.id().to_string());
            let task = app
                .durable_state_store()
                .agent_tasks(Some(&peer_room), Some(&peer_id))
                .unwrap()
                .into_iter()
                .find(|t| t.task_id == task_id)
                .expect("yielded task preserved");
            (current, task)
        };
        assert_ne!(
            current_prompt.as_deref(),
            Some(active_prompt_id.as_str()),
            "positive Stop sign must settle the open yielded Antigravity turn"
        );
        assert!(
            current_prompt.is_some(),
            "own wake must start the next turn on the agent"
        );
        assert_ne!(
            task_after.state,
            ExecutionState::Cancelled,
            "settling on positive Stop must never cancel the yielded task: {task_after:?}"
        );
    });
}

#[test]
fn row2987_yielded_claude_turn_with_open_tool_steers_urgent_message_directly() {
    run_peer_test("row2987-claude-yielded-open-tool", || async {
        use crate::durable_state::agent_lifecycle::Operation;
        use crate::runtime::state::agent_inbox_delivery::YieldedTurnSettle;

        let rooms = Rooms::new(AgentPermissionLevel::Yolo, AgentPermissionLevel::Yolo);
        let peer_id = rooms.peer.id().to_string();
        let peer_room = rooms.peer_room.clone();
        let hook_dir = crate::test_support::TestTempDir::new("row2987-claude-noop");
        std::fs::write(hook_dir.path().join("stop-allowed"), "1").unwrap();
        std::fs::write(hook_dir.path().join("yield-stop-ready"), "1").unwrap();

        let now = crate::session::unix_epoch_ms();
        let old_ms = now.saturating_sub(300_000);
        let (active_prompt_id, initial_run_id) = {
            let app = rooms.app.lock().await;
            let session = app.sessions().get_session(&peer_room).unwrap();
            let active = app
                .prompt_state_owner()
                .active_prompt_for_agent(&session, &peer_id)
                .expect("peer has an open running turn");
            let run = app
                .providers()
                .get_run_for_agent(&peer_room, &peer_id)
                .expect("peer run");
            let claude_run = run
                .clone()
                .with_provider_for_test("claude")
                .with_process_env_for_test(
                    crate::provider::ANTIGRAVITY_STEER_HOOK_DIR_ENV,
                    hook_dir.path().to_string_lossy().into_owned(),
                )
                .with_last_output_at_ms_for_test(old_ms);
            app.providers_mut().insert_run_for_test(claude_run.clone());
            app.update_provider_run_projection(claude_run);

            let store = app.durable_state_store();
            let crate::durable_state::agent_lifecycle::Outcome::Task(task) = store
                .agent_lifecycle(Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: peer_room.clone(),
                    agent: peer_id.clone(),
                    prompt: active.id().into(),
                    run: Some(run.id().into()),
                    now: old_ms,
                })
                .expect("begin claude task")
            else {
                unreachable!()
            };
            let wake: crate::durable_state::agent_lifecycle::AgentWake =
                serde_json::from_value(serde_json::json!({
                    "id": "timer-claude-open",
                    "task_id": task.task_id,
                    "room_id": peer_room,
                    "agent_id": peer_id,
                    "registration_id": "completion-timer-claude-open",
                    "kind": "timer",
                    "label": "check claude work",
                    "state": "scheduled",
                    "created_at_ms": old_ms,
                    "verified_at_ms": old_ms,
                    "next_due_ms": now + 600_000,
                    "interval_ms": null,
                    "command": [],
                    "match_text": null,
                    "matched_at_ms": null,
                    "pid": null,
                    "exit_code": null,
                    "fire_count": 0,
                    "missed_fires": 0,
                    "last_fired_at_ms": null,
                    "last_sequence": null,
                    "last_delivery": null,
                    "last_delivered_at_ms": null,
                    "last_acknowledged_at_ms": null,
                    "alerted_sequence": null
                }))
                .unwrap();
            store
                .agent_lifecycle(Operation::CreateWake {
                    task: task.task_id.clone(),
                    prompt: active.id().into(),
                    wake,
                })
                .expect("create claude wake");
            store
                .agent_lifecycle(Operation::Yield {
                    task: task.task_id,
                    prompt: active.id().into(),
                    registrations: vec!["completion-timer-claude-open".into()],
                    cursor: 0,
                    deadline: Some(now + 600_000),
                    reason: "waiting on tool".into(),
                    now: old_ms,
                })
                .expect("yield claude turn");
            (active.id().to_string(), run.id().to_string())
        };

        let runtime = rooms.router.runtime_state.clone();
        // Open tool in Claude's active turn.
        {
            let mut activity = runtime.owned.prompt_activity.write();
            let entry = activity.entry(initial_run_id.clone()).or_default();
            entry.active_tools.insert(
                "tool-1".into(),
                crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key: Some("tool-1".into()),
                    bytes: b"running".to_vec(),
                },
            );
        }

        // Settlement must NEVER touch Claude (behaves identically to main).
        assert_eq!(
            runtime
                .settle_open_yielded_turn_if_ready(&peer_room, &peer_id)
                .await
                .unwrap(),
            YieldedTurnSettle::NotYielded,
            "yielded Claude turn must never be settled by Antigravity yield-stop logic"
        );

        // Sending an urgent message steers straight into the running turn at once (not retired).
        let _ = send_to(
            &rooms,
            &peer_id,
            serde_json::json!({
                "message": "urgent-for-claude",
                "urgent": true,
            }),
        )
        .await;
        let current_prompt = {
            let app = rooms.app.lock().await;
            let session = app.sessions().get_session(&peer_room).unwrap();
            app.prompt_state_owner()
                .active_prompt_for_agent(&session, &peer_id)
                .map(|p| p.id().to_string())
        };
        assert_eq!(
            current_prompt.as_deref(),
            Some(active_prompt_id.as_str()),
            "Claude's yielded turn with an open tool must stay running and receive the urgent steer directly"
        );
    });
}
