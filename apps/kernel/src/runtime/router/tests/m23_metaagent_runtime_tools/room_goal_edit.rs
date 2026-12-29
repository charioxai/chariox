// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::subtree::{world, World};
use super::*;
use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

async fn start_running_goal(world: &World, agent: &str, objective: &str) -> String {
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
    let now = crate::session::unix_epoch_ms();
    let store = world.router.runtime_state.durable_state_store();
    store
        .agent_lifecycle(Operation::Begin {
            owner: owner.clone(),
            room: world.room.clone(),
            agent: agent.to_owned(),
            prompt: prompt_id.clone(),
            run: Some(run_id),
            now,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::StartGoal {
            task: prompt_id.clone(),
            owner,
            objective: objective.to_owned(),
            minutes: 10,
            now,
        })
        .unwrap();
    prompt_id
}

async fn run_room_command(world: &World, who: &str, command: &str) -> serde_json::Value {
    let result = world
        .router
        .dispatch_authenticated_runtime_tool_call(
            &world.tokens[who],
            "chariox.room.run_command",
            serde_json::json!({ "command": command }),
        )
        .await
        .unwrap();
    assert!(result.ok, "{command}: {result:?}");
    result.payload
}

#[test]
fn room_agent_goal_edit_continues_running_goal_and_keeps_paused_goal_paused() {
    run_large_stack_async_test("room-agent-goal-edit", || async {
        let world = world("room-agent-goal-edit").await;
        let target = world.ids["peer"].clone();
        let old_prompt = start_running_goal(&world, &target, "Original goal objective").await;

        let edited = run_room_command(
            &world,
            "a",
            "goal edit peer \"Updated objective from peer agent\"",
        )
        .await;
        let goal = &edited["response"]["goal"];
        assert_eq!(goal["state"], "working");
        assert_eq!(goal["paused"], false);
        assert_eq!(goal["objective"], "Updated objective from peer agent");

        let task = world
            .router
            .runtime_state
            .goal_status_for_room(&world.room, Some(&target))
            .unwrap()
            .into_iter()
            .next()
            .expect("goal task");
        assert_eq!(task.state, ExecutionState::Working);
        let continuation_id = task
            .pending_prompt_id
            .clone()
            .unwrap_or_else(|| task.prompt_id.clone());
        assert_ne!(
            continuation_id, old_prompt,
            "editing a running goal via room command must schedule or start a new continuation"
        );
        assert!(
            crate::durable_state::agent_lifecycle::goals::is_goal_continuation_prompt_id(
                &continuation_id
            ),
            "expected goal continuation prompt id, got {continuation_id}"
        );

        let session = world
            .router
            .runtime_state
            .owned
            .session_store
            .get_session(&world.room)
            .unwrap();
        let active = world
            .router
            .runtime_state
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &target);
        let queued = session
            .queued_prompts_for_agent(&target)
            .cloned()
            .unwrap_or_default();
        let has_continuation_in_queue = queued.iter().any(|p| {
            p.id() == continuation_id && p.prompt().contains("Updated objective from peer agent")
        });
        if let Some(active_prompt) = &active {
            if active_prompt.id() == old_prompt {
                assert_eq!(
                    active_prompt.status(),
                    crate::session::PromptStatus::Cancelling,
                    "old running turn must be cancelling"
                );
                assert!(
                    has_continuation_in_queue,
                    "updated goal continuation must be queued behind the cancelling turn: {queued:?}"
                );
            } else {
                assert_eq!(active_prompt.id(), continuation_id);
                assert!(active_prompt
                    .prompt()
                    .contains("Updated objective from peer agent"));
            }
        } else {
            assert!(
                has_continuation_in_queue || task.prompt_id == continuation_id,
                "expected continuation {continuation_id} in queue ({queued:?}) or already started (prompt_id={})",
                task.prompt_id
            );
        }

        // Now pause the goal and edit it while paused: only the text changes and it stays paused.
        let paused = run_room_command(&world, "a", "goal pause peer").await;
        assert_eq!(paused["response"]["goal"]["state"], "blocked");
        assert_eq!(paused["response"]["goal"]["paused"], true);

        let edited_paused = run_room_command(
            &world,
            "a",
            "goal edit peer \"Updated while paused by peer\"",
        )
        .await;
        let paused_goal = &edited_paused["response"]["goal"];
        assert_eq!(paused_goal["state"], "blocked");
        assert_eq!(paused_goal["paused"], true);
        assert_eq!(paused_goal["objective"], "Updated while paused by peer");

        let paused_task = world
            .router
            .runtime_state
            .goal_status_for_room(&world.room, Some(&target))
            .unwrap()
            .into_iter()
            .next()
            .expect("paused goal task");
        assert_eq!(paused_task.state, ExecutionState::Blocked);
        assert!(paused_task.pending_prompt_id.is_none());
        let session = world
            .router
            .runtime_state
            .owned
            .session_store
            .get_session(&world.room)
            .unwrap();
        let queued_after = session
            .queued_prompts_for_agent(&target)
            .cloned()
            .unwrap_or_default();
        assert!(
            !queued_after
                .iter()
                .any(|p| p.prompt().contains("Updated while paused by peer")),
            "editing a paused goal must not queue a new turn: {queued_after:?}"
        );
    });
}
