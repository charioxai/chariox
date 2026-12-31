// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 1216: a card the person has not answered outlives the call and the turn that raised it.
//! It closes when the person answers, when it expires, or when its asker withdraws it or is
//! removed, and its answer wakes the agent once.
use super::subtree::{world, World};
use super::*;
use crate::durable_state::agent_lifecycle::{InboxEvent, Operation};
use crate::transport::runtime_tools::{RuntimeToolResult, REQUEST_POPUP_TOOL};

const WHO: &str = "peer";

async fn begin_turn(world: &World) -> (String, String) {
    let (room, agent) = (world.room.clone(), world.ids[WHO].clone());
    let (owner, prompt, run) = {
        let mut app = world.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &room, &agent);
        let session = app.sessions().get_session(&room).unwrap();
        let prompt = session
            .active_prompt_for_agent(&agent)
            .unwrap()
            .id()
            .to_owned();
        let run = app
            .providers()
            .get_run_for_agent(&room, &agent)
            .unwrap()
            .id()
            .to_owned();
        (session.owner_user_id().to_owned(), prompt, run)
    };
    let store = world.router.runtime_state.durable_state_store();
    store
        .agent_lifecycle(Operation::Begin {
            owner,
            room: room.clone(),
            agent: agent.clone(),
            prompt: prompt.clone(),
            run: Some(run),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let task = store
        .agent_turn_task(&room, &agent, &prompt)
        .unwrap()
        .expect("the turn's work");
    (task.task_id, prompt)
}

async fn tool(world: &World, name: &str, args: serde_json::Value) -> RuntimeToolResult {
    world
        .router
        .dispatch_authenticated_runtime_tool_call(&world.tokens[WHO], name, args)
        .await
        .unwrap()
}

async fn end_turn(world: &World, stopped: bool) {
    world
        .router
        .runtime_state
        .end_agent_turn_for_tests(&world.room, &world.ids[WHO], stopped)
        .await
        .unwrap();
}

async fn open_cards(world: &World) -> Vec<String> {
    world
        .router
        .runtime_state
        .session_snapshot(&world.room)
        .await
        .unwrap()
        .active_interactions()
        .iter()
        .map(|card| card.id().to_owned())
        .collect()
}

fn inbox(world: &World) -> Vec<InboxEvent> {
    world
        .router
        .runtime_state
        .durable_state_store()
        .agent_inbox(&world.room, &world.ids[WHO], 0)
        .unwrap()
}

/// The person answers on a card, as any client does.
async fn person_answers(
    world: &World,
    id: &str,
    choice: &str,
) -> Result<crate::local::LocalDaemonResponse, DaemonError> {
    use crate::runtime::command::{KernelCaller, KernelCommand, KernelCommandSource};
    let owner = world
        .router
        .runtime_state
        .session_snapshot(&world.room)
        .await
        .unwrap()
        .owner_user_id()
        .to_owned();
    let mut caller = KernelCaller::for_source(&KernelCommandSource::LocalCli)
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    caller.caller_id = "owner-terminal".into();
    caller.client_id = Some("owner-terminal".into());
    caller.user_id = Some(owner);
    let request = crate::local::LocalDaemonRequest::RespondToInteraction(
        crate::local::RespondToInteractionRequest {
            session_id: world.room.clone(),
            interaction_id: id.into(),
            choice_id: choice.into(),
            custom_reply: None,
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        },
    );
    let command = KernelCommand::from_local_request_with_caller(
        "card-outlives-turn-answer",
        KernelCommandSource::LocalCli,
        caller,
        None,
        None,
        &request,
    );
    world.router.dispatch(command, request).await
}

/// The answer the agent's inbox holds for `source`, once it arrived; every row is returned so a
/// second delivery shows.
async fn answers_for(world: &World, source: &str) -> Vec<InboxEvent> {
    for _ in 0..80 {
        let rows: Vec<_> = inbox(world)
            .into_iter()
            .filter(|event| event.source_id == source && event.kind != "card_still_open")
            .filter(|event| !event.payload["public_answer"].is_null())
            .collect();
        if !rows.is_empty() {
            return rows;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    Vec::new()
}

fn popup_args(message: &str, wait: bool) -> serde_json::Value {
    serde_json::json!({
        "wait": wait,
        "message": message,
        "choices": [{"id": "yes", "label": "Yes", "reply": "Ship it."}],
    })
}

/// A card asked without waiting, by a turn that then waits on something else.
async fn ask_and_wait_on_a_timer(world: &World) -> String {
    let (task, prompt) = begin_turn(world).await;
    let asked = tool(
        world,
        REQUEST_POPUP_TOOL,
        popup_args("Ship the release?", false),
    )
    .await;
    assert!(asked.ok, "{asked:?}");
    let id = asked.payload["interaction_id"].as_str().unwrap().to_owned();
    let timer = tool(
        world,
        "chariox.events.timer",
        serde_json::json!({"work_id": task, "origin_prompt_id": prompt,
            "delay_ms": 600_000, "label": "check the build later"}),
    )
    .await;
    assert!(timer.ok, "{timer:?}");
    let yielded = tool(
        world,
        "chariox.events.yield",
        serde_json::json!({"work_id": task, "origin_prompt_id": prompt,
            "registration_ids": [timer.payload["registration_id"]],
            "inbox_cursor": 0, "reason": "waiting on the build"}),
    )
    .await;
    assert!(yielded.ok, "{yielded:?}");
    end_turn(world, false).await;
    id
}

/// The coordinator's case: a later turn of the same work ends with its answer and no wait, so the
/// work that raised the card completes while the card is still unanswered.
async fn ask_then_finish_the_work(world: &World) -> String {
    let id = ask_and_wait_on_a_timer(world).await;
    begin_turn(world).await;
    end_turn(world, false).await;
    id
}

#[test]
fn row1216_a_wait_false_card_outlives_its_turn_and_its_answer_wakes_the_agent_once() {
    run_large_stack_async_test("row1216-wait-false", wait_false_card_outlives_its_turn);
}
async fn wait_false_card_outlives_its_turn() {
    let world = world("row1216-wait-false").await;
    let id = ask_then_finish_the_work(&world).await;
    assert!(
        open_cards(&world).await.contains(&id),
        "the work that raised the card completed and left the person's card open"
    );
    let wake = world
        .router
        .runtime_state
        .durable_state_store()
        .agent_wake(&id)
        .unwrap()
        .unwrap();
    assert_eq!(
        wake.state, "running",
        "the card is still a source of the agent's work"
    );
    person_answers(&world, &id, "yes").await.unwrap();
    let rows = answers_for(&world, &id).await;
    assert_eq!(rows.len(), 1, "the answer reaches the agent once: {rows:?}");
    assert_eq!(rows[0].payload["public_answer"]["choice_id"], "yes");
    assert_eq!(rows[0].payload["public_answer"]["reply"], "Ship it.");
    assert_ne!(
        rows[0].state, "expired",
        "the answer wakes the agent: {rows:?}"
    );
    assert!(!open_cards(&world).await.contains(&id));
}

#[test]
fn row1216_stopping_the_turn_keeps_the_card_and_its_answer_still_wakes_the_agent() {
    run_large_stack_async_test("row1216-stop", stopped_turn_keeps_the_card);
}
async fn stopped_turn_keeps_the_card() {
    let world = world("row1216-stop").await;
    begin_turn(&world).await;
    let asked = tool(
        &world,
        REQUEST_POPUP_TOOL,
        popup_args("Ship the release?", false),
    )
    .await;
    let id = asked.payload["interaction_id"].as_str().unwrap().to_owned();
    end_turn(&world, true).await;
    assert!(
        open_cards(&world).await.contains(&id),
        "Stop ends the turn's work, not the person's card"
    );
    person_answers(&world, &id, "yes").await.unwrap();
    let rows = answers_for(&world, &id).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].payload["public_answer"]["reply"], "Ship it.");
    assert_eq!(
        rows[0].payload["after_turn"], true,
        "the answer wakes the agent, not the stopped turn"
    );
}

#[test]
fn row1216_a_blocking_card_whose_call_is_dropped_stays_open_as_a_registration() {
    run_large_stack_async_test("row1216-dropped-call", dropped_blocking_call_keeps_its_card);
}
async fn dropped_blocking_call_keeps_its_card() {
    let world = world("row1216-dropped-call").await;
    begin_turn(&world).await;
    // The provider gives up on the call while the person has not answered.
    let call = tool(&world, REQUEST_POPUP_TOOL, popup_args("Deploy now?", true));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(1_500), call)
            .await
            .is_err(),
        "a blocking card waits for the person"
    );
    let cards = open_cards(&world).await;
    assert_eq!(
        cards.len(),
        1,
        "the dropped call left its card open: {cards:?}"
    );
    let id = cards[0].clone();
    let still_open = inbox(&world)
        .into_iter()
        .find(|event| event.kind == "card_still_open")
        .expect("the agent is told its card is still open");
    assert_eq!(still_open.payload["interaction_id"], id);
    let registration = still_open.payload["registration_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let wake = registration.trim_start_matches("completion-").to_owned();
    end_turn(&world, false).await;
    assert!(
        open_cards(&world).await.contains(&id),
        "nor does the turn's end close it"
    );
    person_answers(&world, &id, "yes").await.unwrap();
    let rows = answers_for(&world, &wake).await;
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].payload["public_answer"]["interaction_id"], id);
    assert_eq!(rows[0].payload["public_answer"]["reply"], "Ship it.");
    assert_ne!(
        rows[0].state, "expired",
        "the answer wakes the agent: {rows:?}"
    );
}

#[test]
fn row1216_its_asker_withdraws_the_card_from_a_later_turn_everywhere() {
    run_large_stack_async_test("row1216-withdraw", asker_withdraws_from_a_later_turn);
}
async fn asker_withdraws_from_a_later_turn() {
    let world = world("row1216-withdraw").await;
    let id = ask_then_finish_the_work(&world).await;
    assert!(open_cards(&world).await.contains(&id));
    let (task, prompt) = begin_turn(&world).await;
    let withdrawn = tool(
        &world,
        "chariox.events.cancel_wake",
        serde_json::json!({"work_id": task, "origin_prompt_id": prompt, "wake_id": id}),
    )
    .await;
    assert!(withdrawn.ok, "{withdrawn:?}");
    assert!(
        !open_cards(&world).await.contains(&id),
        "withdrawn on every client"
    );
    assert!(person_answers(&world, &id, "yes").await.is_err());
    assert!(
        answers_for(&world, &id)
            .await
            .iter()
            .all(|event| event.payload["public_answer"]["reply"] != "Ship it."),
        "a withdrawn card carries no answer"
    );
}

#[test]
fn row1216_removing_its_asker_closes_the_card_and_says_so() {
    run_large_stack_async_test("row1216-removed", removed_asker_closes_the_card);
}
async fn removed_asker_closes_the_card() {
    let world = world("row1216-removed").await;
    begin_turn(&world).await;
    let asked = tool(
        &world,
        REQUEST_POPUP_TOOL,
        popup_args("Ship the release?", false),
    )
    .await;
    let id = asked.payload["interaction_id"].as_str().unwrap().to_owned();
    end_turn(&world, true).await;
    assert!(open_cards(&world).await.contains(&id));
    let owner = world
        .router
        .runtime_state
        .session_snapshot(&world.room)
        .await
        .unwrap()
        .owner_user_id()
        .to_owned();
    world
        .router
        .runtime_state
        .destroy_agent(&world.ids[WHO], &owner)
        .await
        .unwrap();
    assert!(!open_cards(&world).await.contains(&id));
    let notices = world
        .router
        .runtime_state
        .session_notices_for_test(&world.room);
    assert!(
        notices
            .iter()
            .any(|notice| notice.contains(&id)
                && notice.contains("the agent that asked it was removed")),
        "{notices:?}"
    );
}
