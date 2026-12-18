// Row 1212: the Room list says what each agent is. Working: a turn is active, whatever the agent
// does in it. Waiting: the agent ended its turn and is registered for at least one kernel-controlled
// event (a timer, a wake, a subscription, a person's answer on a card).
use super::subtree::{world, World};
use super::*;
use crate::local::RoomListItemActivitySummary;

/// Starts a turn of `agent` and its task, as a prompt the kernel admitted does: (task id, prompt id).
async fn begin_turn(world: &World, agent: &str) -> (String, String) {
    let (owner, prompt_id, run_id) = {
        let mut app = world.app.lock().await;
        crate::test_support::admit_room_test_turn(&mut app, &world.room, agent);
        let session = app.sessions().get_session(&world.room).unwrap();
        let prompt_id = session
            .active_prompt_for_agent(agent)
            .unwrap()
            .id()
            .to_owned();
        let run_id = app
            .providers()
            .get_run_for_agent(&world.room, agent)
            .unwrap()
            .id()
            .to_owned();
        (session.owner_user_id().to_owned(), prompt_id, run_id)
    };
    let store = world.router.runtime_state.durable_state_store();
    store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner,
            room: world.room.clone(),
            agent: agent.to_owned(),
            prompt: prompt_id.clone(),
            run: Some(run_id),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    let task = store
        .agent_turn_task(&world.room, agent, &prompt_id)
        .unwrap()
        .expect("the turn's task");
    (task.task_id, prompt_id)
}

async fn tool(world: &World, who: &str, name: &str, input: serde_json::Value) -> serde_json::Value {
    let result = world
        .router
        .dispatch_authenticated_runtime_tool_call(&world.tokens[who], name, input)
        .await
        .unwrap();
    assert!(result.ok, "{name}: {result:?}");
    result.payload
}

/// What `ListRoomListSessions`, the request the Agents panel reads, says of `agent`.
async fn listed(world: &World, agent: &str) -> RoomListItemActivitySummary {
    let request =
        LocalDaemonRequest::ListRoomListSessions(crate::local::ListRoomListSessionsRequest {
            inventory_version: None,
            cursor: None,
            limit: None,
        });
    let command = KernelCommand::from_local_request("room-list-1212", None, None, &request);
    let LocalDaemonResponse::RoomListSessionsListed { page } =
        world.router.dispatch(command, request).await.unwrap()
    else {
        panic!("unexpected Room list response");
    };
    page.sessions
        .into_iter()
        .find(|session| session.id == world.room)
        .and_then(|session| session.agents.into_iter().find(|listed| listed.id == agent))
        .expect("the agent is listed")
        .activity
}

#[test]
fn a_running_turn_is_working_and_a_turn_yielded_on_a_timer_is_waiting() {
    run_large_stack_async_test("room-list-waiting-timer", || async {
        let world = world("room-list-waiting-timer").await;
        let agent = world.ids["a"].clone();
        let (task, prompt) = begin_turn(&world, &agent).await;
        let timer = tool(
            &world,
            "a",
            "chariox.events.timer",
            serde_json::json!({
                "work_id": task,
                "origin_prompt_id": prompt,
                "label": "check back",
                "delay_ms": 600_000,
            }),
        )
        .await;
        tool(
            &world,
            "a",
            "chariox.events.yield",
            serde_json::json!({
                "work_id": task,
                "origin_prompt_id": prompt,
                "registration_ids": [timer["registration_id"]],
                "inbox_cursor": 0,
                "reason": "check back later",
            }),
        )
        .await;
        let in_turn = listed(&world, &agent).await;
        assert!(
            in_turn.working && !in_turn.waiting,
            "a turn is active: {in_turn:?}"
        );
        world
            .router
            .runtime_state
            .end_agent_turn_for_tests(&world.room, &agent, false)
            .await
            .unwrap();
        let yielded = listed(&world, &agent).await;
        assert!(
            !yielded.working && yielded.waiting,
            "yielded on a timer: {yielded:?}"
        );
    });
}

#[test]
fn a_turn_that_ended_with_a_card_the_person_owes_is_waiting() {
    run_large_stack_async_test("room-list-waiting-card", || async {
        let world = world("room-list-waiting-card").await;
        let agent = world.ids["peer"].clone();
        begin_turn(&world, &agent).await;
        tool(
            &world,
            "peer",
            crate::transport::runtime_tools::REQUEST_POPUP_TOOL,
            serde_json::json!({
                "wait": false,
                "message": "Ship release now?",
                "choices": [
                    {"id": "yes", "label": "Yes", "reply": "Ship it."},
                    {"id": "no", "label": "No", "reply": "Wait."}
                ],
            }),
        )
        .await;
        let in_turn = listed(&world, &agent).await;
        assert!(
            in_turn.working && !in_turn.waiting,
            "a turn is active: {in_turn:?}"
        );
        world
            .router
            .runtime_state
            .end_agent_turn_for_tests(&world.room, &agent, false)
            .await
            .unwrap();
        let on_card = listed(&world, &agent).await;
        assert!(
            !on_card.working && on_card.waiting,
            "waits on the person's answer: {on_card:?}"
        );
    });
}
