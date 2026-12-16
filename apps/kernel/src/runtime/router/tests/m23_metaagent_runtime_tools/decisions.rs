// MP-08 / MP-09 / MP-10 / MP-11 A3: `agent answer` and `agent pass` through the room command
// entry point. Tree from `world`: a -> {b -> {d}, s}; d raises, b holds, a does not.
use super::subtree::{launch, room_command, world};
use super::*;
use crate::provider::AgentPermissionLevel;
use crate::session::{
    RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionKind, RuntimeInteractionLevel,
};

#[test]
fn the_holder_answers_through_the_room_command_and_nobody_else() {
    run_large_stack_async_test("decision-commands", commands);
}

async fn commands() {
    let world = world("decision-commands").await;
    for agent in ["a", "b"] {
        world
            .app
            .lock()
            .await
            .agents()
            .update_agent_config(
                &world.ids[agent],
                None,
                Some(Some(AgentPermissionLevel::Yolo)),
                None,
                None,
            )
            .unwrap();
    }
    launch(&world.app, &world.room, &world.ids["d"]).await;
    let asked = RuntimeInteraction::new(
        "perm-cmd",
        &world.ids["d"],
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Warning,
        Some("Allow command?".into()),
        "Run `ls`?",
        vec![
            RuntimeInteractionChoice::new("allow", "Allow", "allow", None),
            RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
        ],
        None,
        None,
        None,
    );
    let mut answer = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.room,
            asked,
        )
        .await
        .unwrap();
    let refused = room_command(&world, "a", "agent answer perm-cmd allow").await;
    assert!(!refused.ok);
    assert_eq!(
        refused.payload["response"]["status"], "not_holder",
        "{refused:?}"
    );
    assert!(refused.payload.get("error").is_none(), "typed, no text");
    assert!(answer.try_recv().is_err());
    let done = room_command(&world, "b", "agent answer perm-cmd allow").await;
    assert!(done.ok, "{done:?}");
    assert_eq!(done.payload["response"]["status"], "answered");
    assert_eq!(
        answer.try_recv().unwrap().choice_id.as_deref(),
        Some("allow")
    );
    let late = room_command(&world, "b", "agent answer perm-cmd deny").await;
    assert_eq!(late.payload["response"]["status"], "settled_by_user");
}

#[test]
fn a_child_never_settles_its_parents_card_and_the_parent_may_pass_the_childs() {
    run_large_stack_async_test("decision-commands-child", child_and_parent_cards);
}

fn permission_card(id: &str, raised_by: &str) -> RuntimeInteraction {
    RuntimeInteraction::new(
        id,
        raised_by,
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Warning,
        Some("Allow command?".into()),
        "Run `ls`?",
        vec![RuntimeInteractionChoice::new(
            "allow", "Allow", "allow", None,
        )],
        None,
        None,
        None,
    )
}

async fn child_and_parent_cards() {
    let mut world = world("decision-commands-child").await;
    for agent in ["a", "b"] {
        world
            .app
            .lock()
            .await
            .agents()
            .update_agent_config(
                &world.ids[agent],
                None,
                Some(Some(AgentPermissionLevel::Yolo)),
                None,
                None,
            )
            .unwrap();
    }
    let d = world.ids["d"].clone();
    let token = launch(&world.app, &world.room, &d).await;
    world.tokens.insert("d", token);
    // b raises a card: its parent a holds it, and its own child d is not the holder.
    let mut parents = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.room,
            permission_card("perm-parent", &world.ids["b"]),
        )
        .await
        .unwrap();
    for command in ["agent pass perm-parent", "agent answer perm-parent allow"] {
        let refused = room_command(&world, "d", command).await;
        assert!(!refused.ok, "{command}: {refused:?}");
        assert_eq!(
            refused.payload["response"]["status"], "not_holder",
            "{command}: {refused:?}"
        );
    }
    assert!(parents.try_recv().is_err(), "the child settled nothing");
    let held = room_command(&world, "a", "agent answer perm-parent allow").await;
    assert_eq!(
        held.payload["response"]["status"], "answered",
        "the card stayed pending with its parent: {held:?}"
    );
    assert_eq!(
        parents.try_recv().unwrap().choice_id.as_deref(),
        Some("allow")
    );
    // d raises a card: its parent b holds it and may pass it up to a, who then answers.
    let mut childs = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.room,
            permission_card("perm-child", &d),
        )
        .await
        .unwrap();
    let passed = room_command(&world, "b", "agent pass perm-child").await;
    assert_eq!(passed.payload["response"]["status"], "passed", "{passed:?}");
    let again = room_command(&world, "b", "agent answer perm-child allow").await;
    assert_eq!(
        again.payload["response"]["status"], "not_holder",
        "{again:?}"
    );
    assert!(childs.try_recv().is_err());
    let done = room_command(&world, "a", "agent answer perm-child allow").await;
    assert_eq!(done.payload["response"]["status"], "answered", "{done:?}");
    assert_eq!(
        childs.try_recv().unwrap().choice_id.as_deref(),
        Some("allow")
    );
}

#[test]
fn a_decision_is_never_passed_to_another_room_or_answered_on_another_kernel() {
    run_large_stack_async_test("decision-commands-peer", peer_flags_and_unknown_ids);
}

async fn peer_flags_and_unknown_ids() {
    let world = world("decision-commands-peer").await;
    world
        .app
        .lock()
        .await
        .agents()
        .update_agent_config(
            &world.ids["b"],
            None,
            Some(Some(AgentPermissionLevel::Yolo)),
            None,
            None,
        )
        .unwrap();
    launch(&world.app, &world.room, &world.ids["d"]).await;
    let asked = RuntimeInteraction::new(
        "perm-peer",
        &world.ids["d"],
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Warning,
        Some("Allow command?".into()),
        "Run `ls`?",
        vec![RuntimeInteractionChoice::new(
            "allow", "Allow", "allow", None,
        )],
        None,
        None,
        None,
    );
    let mut answer = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.room,
            asked,
        )
        .await
        .unwrap();
    for command in [
        "agent answer perm-peer allow --kernel elsewhere".to_string(),
        format!(
            "agent pass perm-peer --room {} --kernel elsewhere",
            world.room
        ),
        "agent pass perm-peer --machine elsewhere".to_string(),
    ] {
        let refused = room_command(&world, "b", &command).await;
        assert!(!refused.ok, "{command}: {refused:?}");
        assert!(
            refused
                .payload
                .to_string()
                .contains("peer_decision_refused")
                || refused
                    .payload
                    .to_string()
                    .contains("agent pass stays in this room"),
            "{command}: {refused:?}"
        );
    }
    assert!(answer.try_recv().is_err(), "no flag settled the card");
    let unknown = room_command(&world, "b", "agent answer no-such-card allow").await;
    assert!(!unknown.ok);
    assert_eq!(
        unknown.payload["response"]["status"], "unknown_interaction",
        "{unknown:?}"
    );
    let unknown = room_command(&world, "b", "agent pass no-such-card").await;
    assert_eq!(unknown.payload["response"]["status"], "unknown_interaction");
    let done = room_command(&world, "b", "agent answer perm-peer allow").await;
    assert!(done.ok, "own-room answering is unchanged: {done:?}");
}

#[test]
fn required_parent_answers_cross_room_provider_stall_using_guided_room_command() {
    run_large_stack_async_test(
        "decision-commands-cross-room-stall",
        required_parent_cross_room_stall,
    );
}

async fn required_parent_cross_room_stall() {
    let world = world("decision-commands-cross-room-stall").await;
    for agent in ["a", "b"] {
        world
            .app
            .lock()
            .await
            .agents()
            .update_agent_config(
                &world.ids[agent],
                None,
                Some(Some(AgentPermissionLevel::Required)),
                None,
                None,
            )
            .unwrap();
    }
    let parent_b = world
        .app
        .lock()
        .await
        .agents()
        .get_agent(&world.ids["b"])
        .unwrap();
    let xchild = world
        .router
        .runtime_state
        .spawn_agent(
            CreateAgentRequest::new(&world.other_room, "dev-stub")
                .with_alias("xchild")
                .with_parent(&parent_b),
        )
        .await
        .unwrap()
        .id()
        .to_owned();
    launch(&world.app, &world.other_room, &xchild).await;

    let stall_id = "provider-stall-cross-room-test";
    let owner = world
        .app
        .lock()
        .await
        .sessions()
        .get_session(&world.other_room)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let interaction = RuntimeInteraction::for_kernel_operation(
        stall_id,
        stall_id,
        "Agent stalled",
        "xchild has been waiting for its provider for 10 minutes without progress.",
        vec![
            RuntimeInteractionChoice::new("resume", "Resume", "resume", None),
            RuntimeInteractionChoice::new("cancel", "Cancel", "cancel", None),
        ],
    )
    .without_timeout()
    .with_related_agent_id(xchild.clone())
    .with_level(RuntimeInteractionLevel::Critical);
    let mut answer = world
        .router
        .runtime_state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::PaneStatus,
            &world.other_room,
            &owner,
            interaction,
        )
        .await
        .unwrap();

    let inbox = world
        .router
        .runtime_state
        .read_agent_inbox(&world.room, &world.ids["b"], None, &serde_json::json!({}))
        .unwrap();
    let row = inbox["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| {
            event["kind"] == "child_decision" && event["payload"]["interaction_id"] == stall_id
        })
        .unwrap_or_else(|| panic!("missing child_decision {stall_id}: {inbox}"));
    let guided_cmd = format!(
        "agent answer {stall_id} <choice> --room {}",
        world.other_room
    );
    assert_eq!(row["payload"]["room_id"], world.other_room);
    assert!(
        row["guidance"].as_str().unwrap().contains(&guided_cmd),
        "{row}"
    );

    let result = room_command(
        &world,
        "b",
        &format!("agent answer {stall_id} cancel --room {}", world.other_room),
    )
    .await;
    assert!(
        result.ok,
        "Required-permission holder must answer its cross-room child's provider-stall decision via guided --room command: {result:?}"
    );
    assert_eq!(result.payload["response"]["status"], "answered");
    assert_eq!(
        answer.try_recv().unwrap().choice_id.as_deref(),
        Some("cancel")
    );
    let audit = world
        .router
        .runtime_state
        .durable_state_store()
        .load_subject_events_by_kind(stall_id, "interaction.answered", 10)
        .unwrap();
    assert_eq!(audit[0].payload["answered_by_agent"], world.ids["b"]);
}

#[test]
fn cross_room_held_decision_with_room_flag_reports_settled_by_user_and_promotes_on_authority_drop()
{
    run_large_stack_async_test(
        "decision-commands-cross-room-settled-drop",
        cross_room_settled_and_authority_drop,
    );
}

async fn cross_room_settled_and_authority_drop() {
    let world = world("decision-commands-cross-room-settled-drop").await;
    for agent in ["a", "b"] {
        world
            .app
            .lock()
            .await
            .agents()
            .update_agent_config(
                &world.ids[agent],
                None,
                Some(Some(AgentPermissionLevel::Yolo)),
                None,
                None,
            )
            .unwrap();
    }
    let parent_b = world
        .app
        .lock()
        .await
        .agents()
        .get_agent(&world.ids["b"])
        .unwrap();
    let xchild = world
        .router
        .runtime_state
        .spawn_agent(
            CreateAgentRequest::new(&world.other_room, "dev-stub")
                .with_alias("xchild")
                .with_parent(&parent_b),
        )
        .await
        .unwrap()
        .id()
        .to_owned();
    launch(&world.app, &world.other_room, &xchild).await;

    // 1. User settles a cross-room held decision before the holder runs the guided --room command.
    let mut settled_rx = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.other_room,
            permission_card("xroom-settled", &xchild),
        )
        .await
        .unwrap();
    world
        .router
        .runtime_state
        .resolve_runtime_interaction(&world.other_room, "xroom-settled", "allow", None)
        .await
        .unwrap();
    assert_eq!(
        settled_rx.try_recv().unwrap().choice_id.as_deref(),
        Some("allow")
    );
    let late = room_command(
        &world,
        "b",
        &format!(
            "agent answer xroom-settled allow --room {}",
            world.other_room
        ),
    )
    .await;
    assert!(!late.ok, "{late:?}");
    assert!(late.payload.get("error").is_none(), "{late:?}");
    assert_eq!(
        late.payload["response"]["status"], "settled_by_user",
        "already-settled cross-room held card must report settled_by_user: {late:?}"
    );
    let wrong_room = room_command(
        &world,
        "b",
        &format!("agent answer xroom-settled allow --room {}", world.room),
    )
    .await;
    assert_eq!(
        wrong_room.payload["response"]["status"], "unknown_interaction",
        "wrong --room must not match a settled card from another room: {wrong_room:?}"
    );

    // 2. Authority drop while holding a cross-room decision moves it up instead of denying.
    let mut drop_rx = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.other_room,
            permission_card("xroom-drop", &xchild),
        )
        .await
        .unwrap();
    world
        .app
        .lock()
        .await
        .agents()
        .update_agent_config(
            &world.ids["b"],
            None,
            Some(Some(AgentPermissionLevel::Required)),
            None,
            None,
        )
        .unwrap();
    let dropped = room_command(
        &world,
        "b",
        &format!("agent answer xroom-drop allow --room {}", world.other_room),
    )
    .await;
    assert!(!dropped.ok, "{dropped:?}");
    assert!(
        dropped.payload.get("error").is_none(),
        "authority drop must return typed not_holder, not a denial error: {dropped:?}"
    );
    assert_eq!(dropped.payload["response"]["status"], "not_holder");
    assert!(drop_rx.try_recv().is_err(), "card must remain pending");

    // Promoted to grandparent `a` (still Yolo), who can now answer it with --room.
    let a_inbox = world
        .router
        .runtime_state
        .read_agent_inbox(&world.room, &world.ids["a"], None, &serde_json::json!({}))
        .unwrap();
    assert!(
        a_inbox["events"].as_array().unwrap().iter().any(|event| {
            event["kind"] == "child_decision"
                && event["payload"]["interaction_id"] == "xroom-drop"
                && event["needs_answer"] == true
        }),
        "xroom-drop must move up to eligible ancestor a: {a_inbox}"
    );
    let answered = room_command(
        &world,
        "a",
        &format!("agent answer xroom-drop allow --room {}", world.other_room),
    )
    .await;
    assert!(answered.ok, "{answered:?}");
    assert_eq!(answered.payload["response"]["status"], "answered");
    assert_eq!(
        drop_rx.try_recv().unwrap().choice_id.as_deref(),
        Some("allow")
    );

    // 3. Authority drop with no eligible ancestor moves the cross-room card up to the user.
    let mut user_rx = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.other_room,
            permission_card("xroom-drop-user", &xchild),
        )
        .await
        .unwrap();
    world
        .app
        .lock()
        .await
        .agents()
        .update_agent_config(
            &world.ids["a"],
            None,
            Some(Some(AgentPermissionLevel::Required)),
            None,
            None,
        )
        .unwrap();
    let dropped_to_user = room_command(
        &world,
        "a",
        &format!(
            "agent answer xroom-drop-user allow --room {}",
            world.other_room
        ),
    )
    .await;
    assert!(!dropped_to_user.ok, "{dropped_to_user:?}");
    assert!(
        dropped_to_user.payload.get("error").is_none(),
        "{dropped_to_user:?}"
    );
    assert_eq!(dropped_to_user.payload["response"]["status"], "not_holder");
    assert!(user_rx.try_recv().is_err());
    let a_inbox_after = world
        .router
        .runtime_state
        .read_agent_inbox(&world.room, &world.ids["a"], None, &serde_json::json!({}))
        .unwrap();
    assert!(
        a_inbox_after["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|event| {
                !(event["kind"] == "child_decision"
                    && event["payload"]["interaction_id"] == "xroom-drop-user"
                    && event["needs_answer"] == true)
            }),
        "xroom-drop-user must no longer be held by a: {a_inbox_after}"
    );
}

#[test]
fn cross_room_held_async_popup_answer_schedules_immediate_wake_delivery() {
    run_large_stack_async_test(
        "decision-commands-cross-room-async-popup-wake",
        cross_room_async_popup_wake,
    );
}

async fn cross_room_async_popup_wake() {
    let world = world("decision-commands-cross-room-async-popup-wake").await;
    world
        .app
        .lock()
        .await
        .agents()
        .update_agent_config(
            &world.ids["b"],
            None,
            Some(Some(AgentPermissionLevel::Yolo)),
            None,
            None,
        )
        .unwrap();
    let parent_b = world
        .app
        .lock()
        .await
        .agents()
        .get_agent(&world.ids["b"])
        .unwrap();
    let xchild = world
        .router
        .runtime_state
        .spawn_agent(
            CreateAgentRequest::new(&world.other_room, "dev-stub")
                .with_alias("xchild")
                .with_parent(&parent_b),
        )
        .await
        .unwrap()
        .id()
        .to_owned();
    let xchild_token = launch(&world.app, &world.other_room, &xchild).await;
    let (owner, prompt_id, run_id) = {
        let mut app = world.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &world.other_room, &xchild);
        let session = app.sessions().get_session(&world.other_room).unwrap();
        let prompt_id = session
            .active_prompt_for_agent(&xchild)
            .unwrap()
            .id()
            .to_owned();
        let run_id = app
            .providers()
            .get_run_for_agent(&world.other_room, &xchild)
            .unwrap()
            .id()
            .to_owned();
        (session.owner_user_id().to_owned(), prompt_id, run_id)
    };
    let store = world.router.runtime_state.durable_state_store();
    store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner,
            room: world.other_room.clone(),
            agent: xchild.clone(),
            prompt: prompt_id.clone(),
            run: Some(run_id),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let task = store
        .agent_turn_task(&world.other_room, &xchild, &prompt_id)
        .unwrap()
        .expect("started child task");

    // Cross-room child asks an async request_popup(wait: false) and yields on it.
    let popup = world
        .router
        .dispatch_authenticated_runtime_tool_call(
            &xchild_token,
            crate::transport::runtime_tools::REQUEST_POPUP_TOOL,
            serde_json::json!({
                "wait": false,
                "message": "Ship release now?",
                "choices": [
                    {"id": "yes", "label": "Yes", "reply": "Ship it."},
                    {"id": "no", "label": "No", "reply": "Wait."}
                ]
            }),
        )
        .await
        .unwrap();
    assert!(popup.ok, "{popup:?}");
    let interaction_id = popup.payload["interaction_id"].as_str().unwrap().to_owned();
    let registration_id = popup.payload["registration_id"]
        .as_str()
        .unwrap()
        .to_owned();

    let yielded = world
        .router
        .dispatch_authenticated_runtime_tool_call(
            &xchild_token,
            "chariox.events.yield",
            serde_json::json!({
                "work_id": task.task_id,
                "origin_prompt_id": prompt_id,
                "registration_ids": [registration_id],
                "inbox_cursor": 0,
                "reason": "Waiting for parent decision",
                "deadline_ms": crate::session::unix_epoch_ms() + 600_000,
            }),
        )
        .await
        .unwrap();
    assert!(yielded.ok, "{yielded:?}");
    world
        .router
        .runtime_state
        .end_agent_turn_for_tests(&world.other_room, &xchild, false)
        .await
        .unwrap();

    // Parent b in world.room holds the cross-room question and answers it via guided --room.
    let inbox = world
        .router
        .runtime_state
        .read_agent_inbox(&world.room, &world.ids["b"], None, &serde_json::json!({}))
        .unwrap();
    let row = inbox["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|event| {
            event["kind"] == "child_decision"
                && event["payload"]["interaction_id"] == interaction_id
        })
        .unwrap_or_else(|| panic!("missing child_decision {interaction_id}: {inbox}"));
    assert_eq!(row["payload"]["room_id"], world.other_room);
    assert!(
        row["guidance"].as_str().unwrap().contains(&format!(
            "agent answer {interaction_id} <choice|text> --room {}",
            world.other_room
        )),
        "{row}"
    );

    let answered = room_command(
        &world,
        "b",
        &format!(
            "agent answer {interaction_id} yes --room {}",
            world.other_room
        ),
    )
    .await;
    assert!(answered.ok, "{answered:?}");
    assert_eq!(answered.payload["response"]["status"], "answered");

    // Immediate wake delivery must fire without waiting for the 30s reconciliation sweep.
    let mut delivered = false;
    for _ in 0..40 {
        let wake = store.agent_wake(&interaction_id).unwrap().unwrap();
        let receipt = store
            .agent_inbox(&world.other_room, &xchild, 0)
            .unwrap()
            .into_iter()
            .find(|event| event.source_id == interaction_id);
        if wake.last_delivered_at_ms.is_some()
            || receipt
                .as_ref()
                .is_some_and(|event| event.state != "pending")
        {
            delivered = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        delivered,
        "answering a cross-room held async request_popup(wait: false) must schedule immediate wake delivery"
    );
    let receipt = store
        .agent_inbox(&world.other_room, &xchild, 0)
        .unwrap()
        .into_iter()
        .find(|event| event.source_id == interaction_id)
        .expect("question answer receipt recorded in child inbox");
    assert_ne!(
        receipt.state, "pending",
        "child wake receipt must be delivered immediately: {receipt:?}"
    );
    assert_eq!(receipt.payload["public_answer"]["choice_id"], "yes");
    assert_eq!(receipt.payload["public_answer"]["reply"], "Ship it.");
}

/// Row 542: passing an unrecognized flag to `agent answer` or `agent pass` must fail with an
/// explicit unknown-flag usage error instead of treating the flag as an interaction id.
#[test]
fn unrecognized_flags_return_usage_error_instead_of_unknown_interaction() {
    run_large_stack_async_test(
        "decision-commands-unknown-flags",
        unknown_flags_are_rejected,
    );
}

async fn unknown_flags_are_rejected() {
    let world = world("decision-commands-unknown-flags").await;
    world
        .app
        .lock()
        .await
        .agents()
        .update_agent_config(
            &world.ids["b"],
            None,
            Some(Some(AgentPermissionLevel::Yolo)),
            None,
            None,
        )
        .unwrap();
    launch(&world.app, &world.room, &world.ids["d"]).await;
    let asked = RuntimeInteraction::new(
        "perm-flag",
        &world.ids["d"],
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Info,
        Some("Question?".into()),
        "Reply",
        vec![RuntimeInteractionChoice::new(
            "allow", "Allow", "allow", None,
        )],
        Some(crate::session::RuntimeInteractionCustomChoice::new(
            "reply",
            "Reply",
            Some("free text".into()),
            None,
            None,
        )),
        None,
        None,
    );
    let mut answer = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.room,
            asked,
        )
        .await
        .unwrap();

    for (command, expected_flag) in [
        (
            "agent answer --interaction perm-flag allow",
            "--interaction",
        ),
        (
            "agent answer --interaction=perm-flag allow",
            "--interaction=perm-flag",
        ),
        ("agent answer -i perm-flag allow", "-i"),
        ("agent answer perm-flag --choice allow", "--choice"),
        (
            &format!(
                "agent answer --interaction perm-flag allow --room {}",
                world.room
            ),
            "--interaction",
        ),
        ("agent pass --interaction perm-flag", "--interaction"),
        ("agent pass --bad", "--bad"),
    ] {
        let refused = room_command(&world, "b", command).await;
        assert!(!refused.ok, "{command}: {refused:?}");
        assert!(
            refused.payload.get("response").is_none(),
            "flag error must not return unknown_interaction response for {command}: {refused:?}"
        );
        let err = refused.payload["error"]
            .as_str()
            .unwrap_or_else(|| panic!("expected error string for {command}: {refused:?}"));
        assert!(
            err.contains(&format!("unknown flag `{expected_flag}`"))
                && err.contains("usage: agent answer"),
            "{command}: expected unknown flag `{expected_flag}` with usage, got: {err}"
        );
    }
    assert!(answer.try_recv().is_err(), "no flag error settled the card");

    // Genuine nonexistent card ids still return unknown_interaction.
    let unknown = room_command(&world, "b", "agent answer no-such-card allow").await;
    assert!(!unknown.ok);
    assert_eq!(unknown.payload["response"]["status"], "unknown_interaction");

    // `--` allows free-text replies that begin with `--`.
    let literal = room_command(&world, "b", "agent answer perm-flag -- --literal-reply").await;
    assert!(literal.ok, "{literal:?}");
    assert_eq!(literal.payload["response"]["status"], "answered");
    let resolved = answer.try_recv().unwrap();
    assert_eq!(resolved.reply.as_deref(), Some("--literal-reply"));
}

#[test]
fn agent_answer_delivers_free_text_with_apostrophes_quotes_and_newlines_unchanged() {
    run_large_stack_async_test("decision-commands-free-text", agent_answer_free_text_cases);
}

async fn agent_answer_free_text_cases() {
    let world = world("decision-commands-free-text").await;
    launch(&world.app, &world.room, &world.ids["d"]).await;
    let parent_b = world
        .app
        .lock()
        .await
        .agents()
        .get_agent(&world.ids["b"])
        .unwrap();
    let xchild = world
        .router
        .runtime_state
        .spawn_agent(
            CreateAgentRequest::new(&world.other_room, "dev-stub")
                .with_alias("xchild-free-text")
                .with_parent(&parent_b),
        )
        .await
        .unwrap()
        .id()
        .to_owned();
    launch(&world.app, &world.other_room, &xchild).await;

    let free_text_question = |asker: &str, id: &str| {
        RuntimeInteraction::new(
            id,
            asker,
            RuntimeInteractionKind::Choice,
            RuntimeInteractionLevel::Info,
            Some("Need details".into()),
            "What should I do next?",
            Vec::new(),
            Some(crate::session::RuntimeInteractionCustomChoice::new(
                "reply",
                "Reply",
                Some("free text".into()),
                None,
                None,
            )),
            None,
            None,
        )
    };

    let cases = [
        (
            "row69-apostrophe",
            "agent answer row69-apostrophe don't stop — it's fine",
            "don't stop — it's fine",
        ),
        (
            "row69-quotes",
            r#"agent answer row69-quotes say "hello" and don't drop "quotes""#,
            r#"say "hello" and don't drop "quotes""#,
        ),
        (
            "row69-multiline",
            "agent answer row69-multiline line one: don't\nline two: \"quoted\"\nline three",
            "line one: don't\nline two: \"quoted\"\nline three",
        ),
        (
            "row69-double-quoted",
            r#"agent answer row69-double-quoted "yes, don't stop""#,
            "yes, don't stop",
        ),
        (
            "row69-single-quoted",
            "agent answer row69-single-quoted 'single quoted'",
            "single quoted",
        ),
    ];

    for (id, command, expected) in cases {
        let mut rx = world
            .router
            .runtime_state
            .create_runtime_interaction(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                &world.room,
                free_text_question(&world.ids["d"], id),
            )
            .await
            .unwrap();
        let res = room_command(&world, "b", command).await;
        assert!(res.ok, "{id}: {res:?}");
        assert_eq!(res.payload["response"]["status"], "answered");
        let resolved = rx.try_recv().expect("answer must reach asking agent");
        assert_eq!(resolved.reply.as_deref(), Some(expected), "case {id}");
    }

    // Cross-room free text with apostrophe, quotes, and newline + trailing `--room`.
    let mut xrx = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.other_room,
            free_text_question(&xchild, "row69-xroom"),
        )
        .await
        .unwrap();
    let xcmd = format!(
        "agent answer row69-xroom don't forget \"quotes\"\nline two --room {}",
        world.other_room
    );
    let xres = room_command(&world, "b", &xcmd).await;
    assert!(xres.ok, "cross-room free text: {xres:?}");
    assert_eq!(xres.payload["response"]["status"], "answered");
    let xresolved = xrx.try_recv().expect("cross-room answer must arrive");
    assert_eq!(
        xresolved.reply.as_deref(),
        Some("don't forget \"quotes\"\nline two")
    );
}
