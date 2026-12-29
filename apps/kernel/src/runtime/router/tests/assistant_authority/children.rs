// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Row 2525. Exercise the assistant's own tools and both ways answers return.
use super::*;

fn router_on(home: &crate::test_support::TestWorktree) -> (Arc<Mutex<DaemonApp>>, CommandRouter) {
    let mut config = DaemonConfig::for_tests();
    config.user_config_path = home.path().join("config.toml");
    config.room_agent_tools = true;
    let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    (app, router)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn assistant_starts_two_helpers_and_gets_both_answers() {
    let home = crate::test_support::TestWorktree::new("assistant_helper");
    let (app, router) = router_on(&home);
    let (assistant, token, _) = ensure_assistant_and_sitter(&home, &app, &router).await;
    let state = router.runtime_state();
    let room = &assistant.thread.session_id;
    let root = &assistant.thread.agent_id;
    let session = state.session_snapshot(room).await.unwrap();
    let prompt = session.active_prompt_for_agent(root).unwrap();
    let run = router.dispatch_authenticated_runtime_tool_call(
        &token,
        "chariox.agents.run",
        serde_json::json!({
            "origin_prompt_id": prompt.id(),
            "workers": [
                {"name": "checker", "brief": "Check the change"},
                {"name": "reader", "brief": "Read the notes"},
            ],
        }),
    );
    let answer = async {
        let mut finished = 0;
        loop {
            let session = state.session_snapshot(room).await.unwrap();
            for agent in state.session_agents(room) {
                let reply = match agent.alias() {
                    Some("checker") => "checked",
                    Some("reader") => "read",
                    _ => continue,
                };
                assert_eq!(agent.parent_agent_id(), Some(root.as_str()));
                if let Some(turn) = session.active_prompt_for_agent(agent.id()) {
                    if state.worker_brief_recorded_for_test(room, agent.id(), turn.id()) {
                        let run = app
                            .lock()
                            .await
                            .providers()
                            .get_run_for_agent(room, agent.id())
                            .unwrap();
                        assert!(!run.is_assistant());
                        let detach = serde_json::json!({"SetAgentParent": {
                            "session_id": room,
                            "agent_id": agent.id(),
                            "parent_agent_id": null,
                        }});
                        let error = owner(&router, detach).await.unwrap_err();
                        assert!(error.to_string().contains("only root"), "{error}");
                        state
                            .end_agent_turn_for_test(room, agent.id(), reply)
                            .await
                            .unwrap();
                        finished += 1;
                        if finished == 2 {
                            return;
                        }
                    }
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    let result = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::pin!(run);
        tokio::select! {
            result = &mut run => result,
            () = answer => run.await,
        }
    })
    .await
    .unwrap()
    .unwrap();
    let workers = result.payload["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 2);
    assert_ne!(workers[0]["agent"], workers[1]["agent"]);
    for (name, reply) in [("checker", "checked"), ("reader", "read")] {
        assert!(
            workers.iter().any(|worker| worker["name"] == name
                && worker["status"] == "done"
                && worker["answer"] == reply),
            "{}",
            result.payload
        );
    }
    assert_eq!(
        state
            .session_snapshot(room)
            .await
            .unwrap()
            .focused_agent_id(),
        Some(root.as_str())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn assistant_adopts_a_running_lane_and_gets_its_answer() {
    let home = crate::test_support::TestWorktree::new("assistant_adopt");
    let (app, router) = router_on(&home);
    let (assistant, token, sitter) = ensure_assistant_and_sitter(&home, &app, &router).await;
    let state = router.runtime_state();
    let (_, room, lane) = state.metaagent_context_for_auth_token(&sitter).unwrap();
    let turn = room.active_prompt_for_agent(lane.id()).unwrap();
    kernel_request(
        &router,
        &token,
        serde_json::json!({
            "SetAgentParent": {
                "session_id": room.id(),
                "agent_id": lane.id(),
                "parent_agent_id": assistant.thread.agent_id,
            }
        }),
    )
    .await
    .unwrap();
    let (current, adopted) = state.session_agent_snapshot(room.id(), lane.id()).unwrap();
    assert_eq!(
        adopted.parent_agent_id(),
        Some(assistant.thread.agent_id.as_str())
    );
    assert_eq!(
        adopted.parent_room_id(),
        Some(assistant.thread.session_id.as_str())
    );
    assert!(adopted.is_room_agent());
    assert_eq!(
        current.active_prompt_for_agent(lane.id()).unwrap().id(),
        turn.id()
    );
    state
        .end_agent_turn_for_test(room.id(), lane.id(), "lane finished")
        .await
        .unwrap();
    let inbox = app
        .lock()
        .await
        .durable_state_store()
        .agent_inbox(&assistant.thread.session_id, &assistant.thread.agent_id, 0)
        .unwrap();
    assert!(
        inbox.iter().any(|event| event.kind == "child_finished"
            && event.payload["child_agent_id"] == lane.id()
            && event.payload["public_answer"]
                .to_string()
                .contains("lane finished")),
        "{inbox:?}"
    );
    kernel_request(
        &router,
        &token,
        serde_json::json!({"SetAgentParent": {
            "session_id": room.id(),
            "agent_id": lane.id(),
            "parent_agent_id": null,
        }}),
    )
    .await
    .unwrap();
    let (_, released) = state.session_agent_snapshot(room.id(), lane.id()).unwrap();
    assert_eq!(released.session_id(), room.id());
    assert_eq!(released.parent_agent_id(), None);
}
