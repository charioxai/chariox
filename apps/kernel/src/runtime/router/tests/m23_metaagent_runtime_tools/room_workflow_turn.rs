// Row 648: a command that starts work outside a turn the kernel started (the provider's own
// turn after a background command or a context handoff) is refused with the step that works.
use super::*;

async fn room_command(
    router: &CommandRouter,
    auth: &str,
    command: &str,
) -> crate::transport::runtime_tools::RuntimeToolResult {
    router
        .dispatch_authenticated_runtime_tool_call(
            auth,
            "chariox.room.run_command",
            serde_json::json!({"command":command}),
        )
        .await
        .unwrap()
}

#[test]
fn a_creator_runs_its_workflow_in_its_next_turn_after_a_turn_the_provider_started() {
    run_large_stack_async_test("room-workflow-turn", provider_started_turn);
}

async fn provider_started_turn() {
    let env = TestMetaRuntimeEnv::new("room-workflow-turn");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).unwrap();
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .unwrap();
    let a_run = launch_test_provider(
        &mut app,
        session.id(),
        a.id(),
        "dev-stub",
        "dev-stub",
        "room-model",
    );
    let auth_a = a_run.runtime_mcp_auth_token().unwrap().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    assert!(
        room_command(&router, &auth_a, "agent spawn b --provider dev-stub")
            .await
            .ok
    );
    assert!(
        room_command(&router, &auth_a, "workflow new dedupe")
            .await
            .ok
    );
    assert!(
        room_command(&router, &auth_a, "workflow node add dedupe b")
            .await
            .ok
    );
    let resolved = room_command(&router, &auth_a, "workflow resolve dedupe").await;
    let node_id = resolved.payload["response"]["workflow"]["nodes"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        room_command(
            &router,
            &auth_a,
            &format!("workflow endpoint new dedupe {node_id} start")
        )
        .await
        .ok
    );

    // The kernel's turn ends; the provider keeps running and starts a turn of its own.
    app.lock()
        .await
        .prompt_owner_complete_active_prompt_only(session.id(), a.id())
        .unwrap();
    for command in [
        "workflow run dedupe start check",
        "agent spawn c --provider dev-stub",
    ] {
        let refused = room_command(&router, &auth_a, command).await;
        assert!(!refused.ok, "{command}: {refused:?}");
        let text = refused.payload.to_string();
        assert!(
            !text.contains("no live creating turn") && text.contains("next Chariox turn"),
            "{command}: the refusal names the step that works: {refused:?}"
        );
    }
    assert!(
        router
            .runtime_state
            .session_snapshot(session.id())
            .await
            .unwrap()
            .workflow_runs()
            .is_empty(),
        "a refused run starts nothing"
    );

    // Its next turn runs the same workflow.
    crate::test_support::admit_room_test_turn(&mut *app.lock().await, session.id(), a.id());
    let run = room_command(&router, &auth_a, "workflow run dedupe start check").await;
    assert!(run.ok, "{run:?}");
}
