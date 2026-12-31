// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Owner reach goes through the authenticated room command, including refusals.
use super::subtree::{launch, room_command, world, World};
use super::*;
use crate::provider::AgentPermissionLevel;
use crate::session::{
    RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionCustomChoice,
    RuntimeInteractionKind, RuntimeInteractionLevel,
};

async fn coordinator(label: &str) -> World {
    let mut world = world(label).await;
    let q = world
        .app
        .lock()
        .await
        .agents()
        .get_session_agents(&world.other_room)[0]
        .id()
        .to_owned();
    world.ids.insert("q", q);
    world
        .app
        .lock()
        .await
        .agents()
        .update_agent_config(
            &world.ids["a"],
            None,
            Some(Some(AgentPermissionLevel::Yolo)),
            None,
            None,
        )
        .unwrap();
    world
}

fn card(id: &str, asker: &str, secret: bool) -> RuntimeInteraction {
    RuntimeInteraction::new(
        id,
        asker,
        RuntimeInteractionKind::Choice,
        RuntimeInteractionLevel::Warning,
        Some("Allow command?".into()),
        "Run `ls`?",
        vec![RuntimeInteractionChoice::new(
            "allow", "Allow", "allow", None,
        )],
        secret.then(|| {
            RuntimeInteractionCustomChoice::secret("secret", "Passphrase", None, Some(1), None)
        }),
        None,
        None,
    )
}

#[test]
fn xroom_01_owner_lists_other_rooms_agents_and_turn_state() {
    run_large_stack_async_test("xroom-01", agents);
}
async fn agents() {
    let world = coordinator("xroom-01").await;
    let result = room_command(&world, "a", &format!("room agents {}", world.other_room)).await;
    assert!(result.ok, "{result:?}");
    let agents = result.payload["response"]["agents"].as_array().unwrap();
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0]["id"], world.ids["q"]);
    assert!(agents[0].get("state").is_some());
    assert!(agents[0].get("is_processing").is_some());
    assert!(agents[0].get("active_prompt_id").is_some());
    // Row 816: an agent reads the other Room's work as `work`, named by `work_id`.
    assert!(agents[0].get("work").is_some());
    assert!(agents[0].get("task").is_none());
}

#[test]
fn room_agents_pages_the_owners_agents_with_parent_links() {
    run_large_stack_async_test("owner-agents", owner_agents);
}
async fn owner_agents() {
    let world = coordinator("owner-agents").await;
    let sent = room_command(&world, "a", "prompt b keep working").await;
    assert!(sent.ok, "{sent:?}");
    let result = room_command(&world, "q", "room agents").await;
    assert!(result.ok, "{result:?}");
    let rows = result.payload["response"]["agents"].as_array().unwrap();
    let agent = |name: &str| {
        rows.iter()
            .find(|row| row["id"] == world.ids[name])
            .unwrap()
    };
    assert_eq!(agent("b")["is_processing"], true);
    assert_eq!(agent("s")["is_processing"], false);
    for (child, parent) in [("b", "a"), ("s", "a"), ("d", "b")] {
        let row = agent(child);
        assert_eq!(row["parent_agent_id"], world.ids[parent]);
        assert_eq!(row["room_id"], world.room);
        assert!(row.get("work").is_none());
    }
    assert!(rows
        .iter()
        .any(|row| row["id"] == world.ids["q"] && row["room_id"] == world.other_room));
    let cursor = format!(
        "{}:{}",
        rows[1]["room_id"].as_str().unwrap(),
        rows[1]["id"].as_str().unwrap()
    );
    let next = room_command(&world, "q", &format!("room agents --after {cursor}")).await;
    let remaining = next.payload["response"]["agents"].as_array().unwrap();
    assert!(remaining
        .iter()
        .map(|row| &row["id"])
        .eq(rows[2..].iter().map(|row| &row["id"])));
}

#[test]
fn xroom_02_owner_lists_pending_cards_with_their_choices() {
    run_large_stack_async_test("xroom-02", cards);
}
async fn cards() {
    let world = coordinator("xroom-02").await;
    let _answer = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.other_room,
            card("xroom-perm", &world.ids["q"], false),
        )
        .await
        .unwrap();
    let result = room_command(&world, "a", &format!("room cards {}", world.other_room)).await;
    assert!(result.ok, "{result:?}");
    let cards = result.payload["response"]["cards"].as_array().unwrap();
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0]["id"], "xroom-perm");
    assert_eq!(cards[0]["message"], "Run `ls`?");
    assert_eq!(cards[0]["choices"][0]["id"], "allow");
    assert_eq!(cards[0]["answerable"], true);
    let snapshot: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../../../fixtures/cross-room-cards-protocol.json"
    ))
    .unwrap();
    let mut actual = result.payload["response"].clone();
    actual["room_id"] = "room-other".into();
    actual["cards"][0]["agent_id"] = "asker".into();
    assert_eq!(actual, snapshot["response"]);
    assert_eq!(
        snapshot["local"],
        crate::local::LOCAL_DAEMON_PROTOCOL_VERSION
    );
    assert_eq!(
        snapshot["peer"],
        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION
    );
    use sha2::{Digest, Sha256};
    assert_eq!(
        format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&snapshot).unwrap())
        ),
        "9194dd7ef40f9b174be9e79ebd7f7c11ab3a6396fd2352f0bc2c4238c17fa5c6"
    );
}

#[test]
fn decisioncap_owner_lists_open_kernel_decision_metadata() {
    run_large_stack_async_test("decisioncap-owner-list", kernel_decision_metadata);
}

async fn kernel_decision_metadata() {
    let world = coordinator("decisioncap-owner-list").await;
    let owner = world
        .app
        .lock()
        .await
        .sessions()
        .get_session(&world.room)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let state = &world.router.runtime_state;
    let mut receivers = Vec::new();
    for (id, card_owner, asker) in [
        ("own-decision", owner.as_str(), world.ids["q"].as_str()),
        ("foreign-decision", "foreign-owner", world.ids["a"].as_str()),
        ("closed-decision", owner.as_str(), world.ids["q"].as_str()),
    ] {
        let decision = RuntimeInteraction::for_kernel_operation(
            id,
            format!("subject:{id}"),
            "Private decision title",
            "Private decision detail",
            vec![RuntimeInteractionChoice::new("deny", "Deny", "deny", None)],
        )
        .with_timeout_sec(300)
        .with_related_agent_id(asker.into());
        receivers.push(
            state
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                    "",
                    card_owner,
                    decision,
                )
                .await
                .unwrap(),
        );
    }
    drop(receivers.pop().unwrap());
    let result = room_command(&world, "a", "room cards").await;
    assert!(result.ok, "{result:?}");
    let cards = result.payload["response"]["cards"].as_array().unwrap();
    assert_eq!(cards.len(), 1, "{cards:?}");
    assert_eq!(cards[0]["id"], "own-decision");
    assert_eq!(cards[0]["kind"], "permission");
    assert!(cards[0]["age_ms"].as_u64().is_some());
    assert_eq!(cards[0]["requester"]["agent_id"], world.ids["q"]);
    assert!(cards[0].get("message").is_none());
}

#[test]
fn room_cards_pages_by_bytes_and_keeps_a_cursor_after_the_previous_card_closes() {
    run_large_stack_async_test("xroom-paged", paged);
}
async fn paged() {
    let world = coordinator("xroom-paged").await;
    let owner = world
        .app
        .lock()
        .await
        .sessions()
        .get_session(&world.other_room)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let mut answers = Vec::new();
    for index in 0..6 {
        let id = format!("page-card-{index}");
        let interaction = RuntimeInteraction::for_kernel_operation(
            &id,
            format!("access-grant:{id}"),
            "Allow command?",
            "Details ".repeat(600),
            vec![RuntimeInteractionChoice::new(
                "allow", "Allow", "allow", None,
            )],
        );
        answers.push(
            world
                .router
                .runtime_state
                .create_kernel_operation_interaction(
                    crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                    &world.other_room,
                    &owner,
                    interaction,
                )
                .await
                .unwrap(),
        );
    }

    let command = format!("room cards {}", world.other_room);
    let first = room_command(&world, "a", &command).await;
    assert!(first.ok, "{first:?}");
    assert!(first.payload.to_string().len() < 17 * 1024);
    let cursor = first.payload["response"]["next_after"]
        .as_str()
        .expect("first page cursor");
    let answered = room_command(
        &world,
        "a",
        &format!("agent answer {cursor} allow --room {}", world.other_room),
    )
    .await;
    assert!(answered.ok, "{answered:?}");

    let next = room_command(&world, "a", &format!("{command} --after {cursor}")).await;
    assert!(next.ok, "{next:?}");
    assert!(next.payload.to_string().len() < 17 * 1024);
    let cards = next.payload["response"]["cards"].as_array().unwrap();
    assert!(cards
        .iter()
        .all(|card| card["id"].as_str().unwrap() > cursor));
    assert_eq!(
        first.payload["response"]["cards"].as_array().unwrap().len() + cards.len(),
        6
    );
    assert!(next.payload["response"]["next_after"].is_null());
}

#[test]
fn xroom_03_owner_answers_once_and_the_asking_agent_receives_it() {
    run_large_stack_async_test("xroom-03", answer);
}
async fn answer() {
    let world = coordinator("xroom-03").await;
    let mut answer = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.other_room,
            card("xroom-answer", &world.ids["q"], false),
        )
        .await
        .unwrap();
    let command = format!(
        "agent answer xroom-answer allow --room {}",
        world.other_room
    );
    let result = room_command(&world, "a", &command).await;
    assert!(result.ok, "{result:?}");
    assert_eq!(result.payload["response"]["status"], "answered");
    assert_eq!(
        answer.try_recv().unwrap().choice_id.as_deref(),
        Some("allow")
    );
    let session = world
        .router
        .runtime_state
        .session_snapshot(&world.other_room)
        .await
        .unwrap();
    assert!(session.active_interactions().is_empty());
    let late = room_command(&world, "a", &command).await;
    assert!(!late.ok, "a second answer must lose: {late:?}");
}

#[test]
fn xroom_04_secret_cards_stay_owner_only() {
    run_large_stack_async_test("xroom-04", secrets);
}
async fn secrets() {
    let world = coordinator("xroom-04").await;
    let mut answer = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.other_room,
            card("xroom-secret", &world.ids["q"], true),
        )
        .await
        .unwrap();
    let listed = room_command(&world, "a", &format!("room cards {}", world.other_room)).await;
    assert!(listed.ok, "{listed:?}");
    assert_eq!(listed.payload["response"]["cards"][0]["answerable"], false);
    let result = room_command(
        &world,
        "a",
        &format!(
            "agent answer xroom-secret allow --room {}",
            world.other_room
        ),
    )
    .await;
    assert!(!result.ok, "{result:?}");
    assert!(
        result.payload.to_string().contains("owner-only"),
        "{result:?}"
    );
    assert!(answer.try_recv().is_err());
}

#[test]
fn xroom_05_a_guests_agent_cannot_inspect_or_answer_another_room() {
    run_large_stack_async_test("xroom-05", guest);
}
async fn guest() {
    let mut world = coordinator("xroom-05").await;
    let guest = {
        let mut app = world.app.lock().await;
        crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                CreateAgentRequest::new(&world.room, "dev-stub")
                    .with_alias("guest")
                    .with_owner_user_id("guest"),
            )
            .unwrap()
    };
    let token = launch(&world.app, &world.room, guest.id()).await;
    world.tokens.insert("guest", token);
    for command in [
        "room agents".to_owned(),
        format!("room agents {}", world.other_room),
        format!("room cards {}", world.other_room),
        "room cards".to_owned(),
        format!("agent answer xroom-perm allow --room {}", world.other_room),
    ] {
        let result = room_command(&world, "guest", &command).await;
        assert!(!result.ok, "{command}: {result:?}");
        assert!(
            result.payload.to_string().contains("guest"),
            "{command}: {result:?}"
        );
    }
}

#[test]
fn owner_card_authority_is_the_same_at_home_and_in_another_room() {
    run_large_stack_async_test("xroom-authority", authority);
}
async fn authority() {
    let world = coordinator("xroom-authority").await;
    for room in [&world.room, &world.other_room] {
        let id = format!("grant-{room}");
        let owner = world
            .app
            .lock()
            .await
            .sessions()
            .get_session(room)
            .unwrap()
            .owner_user_id()
            .to_owned();
        let interaction = RuntimeInteraction::for_kernel_operation(
            &id,
            format!("access-grant:{id}"),
            "Grant",
            "Allow this non-secret action?",
            vec![RuntimeInteractionChoice::new(
                "allow", "Allow", "allow", None,
            )],
        );
        let mut answer = world
            .router
            .runtime_state
            .create_kernel_operation_interaction(
                crate::runtime::state::InteractionSurface::named("provider_native_permission"),
                room,
                &owner,
                interaction,
            )
            .await
            .unwrap();
        let result = room_command(
            &world,
            "a",
            &format!("agent answer {id} allow --room {room}"),
        )
        .await;
        assert!(result.ok, "{result:?}");
        assert_eq!(
            answer.try_recv().unwrap().choice_id.as_deref(),
            Some("allow")
        );
    }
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
    let mut pending = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.other_room,
            card("limited", &world.ids["q"], false),
        )
        .await
        .unwrap();
    let result = room_command(
        &world,
        "a",
        &format!("agent answer limited allow --room {}", world.other_room),
    )
    .await;
    assert!(
        !result.ok,
        "current permission downgrade was ignored: {result:?}"
    );
    assert!(pending.try_recv().is_err());
}

#[test]
fn passkey_cards_are_owner_only_even_when_the_chosen_button_is_not_secret() {
    run_large_stack_async_test("xroom-passkey", passkey);
}
async fn passkey() {
    let world = coordinator("xroom-passkey").await;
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
        "passkey",
        "access-grant:test",
        "Grant",
        "Requires owner verification",
        vec![
            RuntimeInteractionChoice::new("allow", "Allow", "allow", None).requiring_passkey(),
            RuntimeInteractionChoice::new("deny", "Deny", "deny", None),
        ],
    );
    let mut pending = world
        .router
        .runtime_state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.other_room,
            &owner,
            interaction,
        )
        .await
        .unwrap();
    let result = room_command(
        &world,
        "a",
        &format!("agent answer passkey deny --room {}", world.other_room),
    )
    .await;
    assert!(!result.ok, "{result:?}");
    assert!(
        result.payload.to_string().contains("owner-only"),
        "{result:?}"
    );
    assert!(pending.try_recv().is_err());
}

#[test]
fn another_owners_room_and_hidden_subagents_are_not_exposed() {
    run_large_stack_async_test("xroom-visibility", visibility);
}
async fn visibility() {
    let world = coordinator("xroom-visibility").await;
    let foreign = {
        let mut app = world.app.lock().await;
        let workspace = world._env.root.join("workspace");
        let (room, _) = crate::app::KernelSessionService::new(&mut app)
            .create_session(
                CreateSessionRequest::new(workspace.to_string_lossy(), workspace.to_string_lossy())
                    .with_owner_user_id("another-owner"),
            )
            .unwrap();
        room.id().to_owned()
    };
    let page = room_command(&world, "a", "room agents").await;
    assert!(page.ok, "{page:?}");
    assert!(page.payload["response"]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["room_id"] != foreign));
    for verb in ["agents", "cards"] {
        let result = room_command(&world, "a", &format!("room {verb} {foreign}")).await;
        assert!(!result.ok, "{result:?}");
    }
    let result = room_command(&world, "q", &format!("room agents {}", world.room)).await;
    assert!(result.ok, "{result:?}");
    let agents = result.payload["response"]["agents"].as_array().unwrap();
    assert!(agents.iter().all(|agent| ["b", "s", "d"]
        .iter()
        .all(|hidden| agent["id"] != world.ids[*hidden])));
}

#[test]
fn competing_owner_answers_settle_one_shared_card_once() {
    run_large_stack_async_test("xroom-race", competing_answers);
}
async fn competing_answers() {
    let world = coordinator("xroom-race").await;
    world
        .app
        .lock()
        .await
        .agents()
        .update_agent_config(
            &world.ids["peer"],
            None,
            Some(Some(AgentPermissionLevel::Yolo)),
            None,
            None,
        )
        .unwrap();
    let mut answer = world
        .router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.other_room,
            card("race", &world.ids["q"], false),
        )
        .await
        .unwrap();
    let command = format!("agent answer race allow --room {}", world.other_room);
    let (a, b) = tokio::join!(
        room_command(&world, "a", &command),
        room_command(&world, "peer", &command)
    );
    assert_ne!(a.ok, b.ok, "exactly one answer must win: {a:?}, {b:?}");
    assert_eq!(
        answer.try_recv().unwrap().choice_id.as_deref(),
        Some("allow")
    );
}

#[test]
fn owner_room_answers_follow_the_kernel_owner_identity_rule() {
    run_large_stack_async_test("xroom-owner-identity", owner_identity);
}

async fn owner_identity() {
    let world = super::subtree::world_with_config("xroom-owner-identity", |config| {
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: "xroom-owner".into(),
            ..Default::default()
        });
    })
    .await;
    world
        .app
        .lock()
        .await
        .agents()
        .update_agent_config(
            &world.ids["a"],
            None,
            Some(Some(AgentPermissionLevel::Yolo)),
            None,
            None,
        )
        .unwrap();
    let target = {
        let mut app = world.app.lock().await;
        let workspace = world._env.root.join("workspace");
        let (room, _) = crate::app::KernelSessionService::new(&mut app)
            .create_session(
                CreateSessionRequest::new(workspace.to_string_lossy(), workspace.to_string_lossy())
                    .with_owner_user_id("xroom-owner"),
            )
            .unwrap();
        room.id().to_owned()
    };
    let interaction = RuntimeInteraction::for_kernel_operation(
        "owner-identity-grant",
        "access-grant:owner-identity",
        "Grant",
        "Allow this action?",
        vec![RuntimeInteractionChoice::new(
            "allow", "Allow", "allow", None,
        )],
    );
    let mut answer = world
        .router
        .runtime_state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &target,
            "xroom-owner",
            interaction,
        )
        .await
        .unwrap();
    let result = room_command(
        &world,
        "a",
        &format!("agent answer owner-identity-grant allow --room {target}"),
    )
    .await;
    assert!(
        result.ok,
        "one owner keeps its authority across both identities: {result:?}"
    );
    assert_eq!(
        answer.try_recv().unwrap().choice_id.as_deref(),
        Some("allow")
    );
}

#[test]
fn room_cards_excludes_pane_status_and_hidden_interactions() {
    run_large_stack_async_test("xroom-non-card-surfaces", non_card_surfaces);
}

async fn non_card_surfaces() {
    let world = coordinator("xroom-non-card-surfaces").await;
    let owner = world
        .app
        .lock()
        .await
        .sessions()
        .get_session(&world.other_room)
        .unwrap()
        .owner_user_id()
        .to_owned();
    let state = &world.router.runtime_state;

    // One real card, one expired-deadline PaneStatus (Row 2410: listed in ListOwnerInteractions),
    // one generic non-deadline PaneStatus, and one Hidden (usage-limit stop).
    let _real_card = state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &world.other_room,
            card("xroom-real-card", &world.ids["q"], false),
        )
        .await
        .unwrap();
    let deadline_id = format!("agent-deadline-ended-{}-1700000000000", world.ids["q"]);
    let deadline_status = RuntimeInteraction::for_kernel_operation(
        &deadline_id,
        &deadline_id,
        "Agent time limit ended",
        "q's time limit ended.",
        vec![
            RuntimeInteractionChoice::new(
                "extend_limit",
                "Extend limit by 1 hour",
                "extend_limit",
                None,
            ),
            RuntimeInteractionChoice::new("dismiss", "Dismiss", "dismiss", None),
        ],
    )
    .without_timeout()
    .with_related_agent_id(world.ids["q"].clone());
    let _deadline_rx = state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::PaneStatus,
            &world.other_room,
            &owner,
            deadline_status,
        )
        .await
        .unwrap();
    let generic_pane_status = card("xroom-generic-pane-status", &world.ids["a"], false);
    let _generic_pane_rx = state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::PaneStatus,
            &world.room,
            generic_pane_status,
        )
        .await
        .unwrap();
    let usage_id = format!("usage-limit-{}-1", world.ids["q"]);
    let usage_hidden = RuntimeInteraction::for_kernel_operation(
        &usage_id,
        &usage_id,
        "Usage limit reached",
        "Paused until reset.",
        vec![RuntimeInteractionChoice::new(
            "not_now", "Not now", "not_now", None,
        )],
    )
    .without_timeout()
    .with_related_agent_id(world.ids["q"].clone());
    let _usage_rx = state
        .create_kernel_operation_interaction(
            crate::runtime::state::InteractionSurface::Hidden,
            &world.other_room,
            &owner,
            usage_hidden,
        )
        .await
        .unwrap();

    let listed_room = room_command(&world, "a", &format!("room cards {}", world.other_room)).await;
    assert!(listed_room.ok, "{listed_room:?}");
    let room_card_ids: Vec<&str> = listed_room.payload["response"]["cards"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|card| card["id"].as_str())
        .collect();
    assert_eq!(room_card_ids, ["xroom-real-card"], "{listed_room:?}");

    let listed_kernel = room_command(&world, "a", "room cards").await;
    assert!(listed_kernel.ok, "{listed_kernel:?}");
    let kernel_card_ids: Vec<&str> = listed_kernel.payload["response"]["cards"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|card| card["id"].as_str())
        .collect();
    assert!(
        kernel_card_ids.is_empty(),
        "pane status and hidden interactions must not appear in kernel decisions: {listed_kernel:?}"
    );

    let inspect_pane = room_command(
        &world,
        "a",
        &format!("room card {deadline_id} {}", world.other_room),
    )
    .await;
    assert!(
        !inspect_pane.ok,
        "room card must not expose pane status as a card: {inspect_pane:?}"
    );

    let listed_owner_ids = state
        .list_owner_interactions(&owner)
        .into_iter()
        .map(|card| card.interaction_id)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        listed_owner_ids,
        std::collections::BTreeSet::from(["xroom-real-card".to_string(), deadline_id]),
        "ListOwnerInteractions must include real cards and expired deadline pane statuses, never generic PaneStatus or Hidden"
    );
}
