// Row 790: a parent whose turn ended while children it started still run is waiting on them, in
// the session state every client reads; a child's end wakes it, and it is idle once none is left.
use super::subtree::{room_command, world, World};
use super::*;
use crate::runtime::projection::{AgentRuntimeActivity, AgentRuntimeStatus};

/// The parent's activity as GetSessionState gives it.
fn activity_of(world: &World, agent: &str) -> AgentRuntimeActivity {
    let response = world
        .router
        .runtime_state
        .session_state_response(crate::local::GetSessionStateRequest {
            session_id: world.room.clone(),
        })
        .unwrap();
    let LocalDaemonResponse::SessionState {
        mut agent_activity, ..
    } = response
    else {
        panic!("unexpected session state response");
    };
    agent_activity
        .remove(agent)
        .expect("the agent has activity")
}

/// What the agent is listed as waiting on, by label.
fn waits_of(activity: &AgentRuntimeActivity) -> Vec<String> {
    let mut labels = activity
        .liveness
        .waiting_events
        .iter()
        .map(|event| event.label.clone())
        .collect::<Vec<_>>();
    labels.sort();
    labels
}

async fn inspected_state(world: &World, agent: &str) -> String {
    let inspected = world
        .router
        .dispatch_authenticated_runtime_tool_call(
            &world.tokens["peer"],
            crate::transport::runtime_tools::GET_SESSION_AGENT_TOOL,
            serde_json::json!({ "agent": agent }),
        )
        .await
        .unwrap();
    assert!(inspected.ok, "{inspected:?}");
    inspected.payload["agent"]["state"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

async fn spawn_child(world: &World, name: &str, room: Option<&str>) -> String {
    let room = room.map_or_else(String::new, |room| format!(" --room {room}"));
    let spawned = room_command(
        world,
        "a",
        &format!("agent spawn {name} --provider dev-stub{room} --task 'work on {name}'"),
    )
    .await;
    assert!(spawned.ok, "{spawned:?}");
    spawned.payload["response"]["agent"]["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn has_running_turn(world: &World, room: &str, agent: &str) -> bool {
    world
        .router
        .runtime_state
        .session_for_state_read(room)
        .unwrap()
        .active_prompt_for_agent(agent)
        .is_some()
}

/// Ends every turn the parent is given (a child's end wakes it) until it has none.
async fn settle_parent(world: &World) {
    let parent = &world.ids["a"];
    for _ in 0..50 {
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        if has_running_turn(world, &world.room, parent) {
            world
                .router
                .runtime_state
                .end_agent_turn_for_test(&world.room, parent, "noted")
                .await
                .unwrap();
        }
    }
    assert!(!has_running_turn(world, &world.room, parent));
}

/// The shared world, with the turn its fixture gives sub-agent b ended: a's only running children
/// are the ones a test starts.
async fn world_of_idle_children(label: &str) -> World {
    let world = world(label).await;
    world
        .router
        .runtime_state
        .end_agent_turn_for_test(&world.room, &world.ids["b"], "fixture turn")
        .await
        .unwrap();
    world
}

async fn parent_ends_its_turn(world: &World) {
    world
        .router
        .runtime_state
        .end_agent_turn_for_test(&world.room, &world.ids["a"], "started the children")
        .await
        .unwrap();
    settle_parent(world).await;
}

#[test]
fn a_parent_that_ended_its_turn_waits_on_both_running_children() {
    run_large_stack_async_test("parent-waits-on-children", || async {
        let world = world_of_idle_children("parent-waits-on-children").await;
        let parent = world.ids["a"].clone();
        spawn_child(&world, "w1", None).await;
        spawn_child(&world, "w2", None).await;
        parent_ends_its_turn(&world).await;

        let activity = activity_of(&world, &parent);
        assert_eq!(activity.status, AgentRuntimeStatus::Idle, "{activity:?}");
        assert!(activity.waiting, "{activity:?}");
        assert!(activity.liveness.waiting_on.is_some(), "{activity:?}");
        assert_eq!(waits_of(&activity), ["sub-agent w1", "sub-agent w2"]);
        assert_eq!(inspected_state(&world, &parent).await, "waiting");
    });
}

#[test]
fn a_parent_still_waits_on_the_child_left_after_one_is_cancelled() {
    run_large_stack_async_test("parent-waits-after-cancel", || async {
        let world = world_of_idle_children("parent-waits-after-cancel").await;
        let parent = world.ids["a"].clone();
        spawn_child(&world, "w1", None).await;
        spawn_child(&world, "w2", None).await;
        parent_ends_its_turn(&world).await;

        let cancelled = room_command(&world, "a", "agent cancel w1").await;
        assert!(cancelled.ok, "{cancelled:?}");
        settle_parent(&world).await;

        let activity = activity_of(&world, &parent);
        assert_eq!(waits_of(&activity), ["sub-agent w2"], "{activity:?}");
        assert_eq!(inspected_state(&world, &parent).await, "waiting");
    });
}

#[test]
fn the_last_child_end_wakes_the_parent_and_then_it_is_idle() {
    run_large_stack_async_test("parent-wakes-on-last-child", || async {
        let world = world_of_idle_children("parent-wakes-on-last-child").await;
        let parent = world.ids["a"].clone();
        let child = spawn_child(&world, "w1", None).await;
        parent_ends_its_turn(&world).await;
        assert_eq!(inspected_state(&world, &parent).await, "waiting");

        world
            .router
            .runtime_state
            .end_agent_turn_for_test(&world.room, &child, "w1 answer")
            .await
            .unwrap();
        let mut woke = false;
        for _ in 0..250 {
            if has_running_turn(&world, &world.room, &parent) {
                woke = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(woke, "the child's end wakes its parent");
        let working = activity_of(&world, &parent);
        assert_eq!(working.status, AgentRuntimeStatus::Working, "{working:?}");
        assert!(!working.waiting, "{working:?}");

        settle_parent(&world).await;
        let idle = activity_of(&world, &parent);
        assert_eq!(idle.status, AgentRuntimeStatus::Idle, "{idle:?}");
        assert!(!idle.waiting, "{idle:?}");
        assert!(idle.liveness.is_quiet(), "{idle:?}");
        assert_eq!(inspected_state(&world, &parent).await, "idle");
    });
}

#[test]
fn a_parent_whose_children_are_all_cancelled_is_idle() {
    run_large_stack_async_test("parent-idle-after-cancel-all", || async {
        let world = world_of_idle_children("parent-idle-after-cancel-all").await;
        let parent = world.ids["a"].clone();
        spawn_child(&world, "w1", None).await;
        spawn_child(&world, "w2", None).await;
        parent_ends_its_turn(&world).await;
        assert_eq!(inspected_state(&world, &parent).await, "waiting");

        for child in ["w1", "w2"] {
            let cancelled = room_command(&world, "a", &format!("agent cancel {child}")).await;
            assert!(cancelled.ok, "{cancelled:?}");
        }
        settle_parent(&world).await;

        let activity = activity_of(&world, &parent);
        assert_eq!(activity.status, AgentRuntimeStatus::Idle, "{activity:?}");
        assert!(!activity.waiting, "{activity:?}");
        assert!(activity.liveness.is_quiet(), "{activity:?}");
        assert_eq!(inspected_state(&world, &parent).await, "idle");
    });
}

#[test]
fn a_child_placed_in_another_room_keeps_its_parent_waiting() {
    run_large_stack_async_test("parent-waits-on-placed-child", || async {
        let world = world_of_idle_children("parent-waits-on-placed-child").await;
        let parent = world.ids["a"].clone();
        let other_room = world.other_room.clone();
        spawn_child(&world, "away", Some(&other_room)).await;
        parent_ends_its_turn(&world).await;

        let activity = activity_of(&world, &parent);
        assert_eq!(activity.status, AgentRuntimeStatus::Idle, "{activity:?}");
        assert_eq!(waits_of(&activity), ["sub-agent away"], "{activity:?}");
        assert_eq!(inspected_state(&world, &parent).await, "waiting");
    });
}
