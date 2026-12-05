// Row 599: an agent's `workflow run` that is queued names the run it becomes, so the agent
// can match that run's end when its notification arrives.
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

async fn owner(router: &CommandRouter, request: LocalDaemonRequest) -> LocalDaemonResponse {
    let mut command = KernelCommand::from_local_request("owner-599", None, None, &request);
    command.caller = command
        .caller
        .with_connection_class(crate::local::KernelConnectionClass::Terminal);
    router.dispatch(command, request).await.unwrap()
}

#[test]
fn a_queued_room_workflow_start_returns_its_run_id() {
    run_large_stack_async_test("room-workflow-queued-start", queued_start);
}

async fn queued_start() {
    let env = TestMetaRuntimeEnv::new("room-workflow-queued-start");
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

    for command in [
        "agent spawn b --provider dev-stub",
        "workflow new held",
        "workflow node add held b",
    ] {
        let result = room_command(&router, &auth_a, command).await;
        assert!(result.ok, "{command}: {result:?}");
    }
    let resolved = room_command(&router, &auth_a, "workflow resolve held").await;
    let node_id = resolved.payload["response"]["workflow"]["nodes"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let endpoint = room_command(
        &router,
        &auth_a,
        &format!("workflow endpoint new held {node_id} start"),
    )
    .await;
    assert!(endpoint.ok, "{endpoint:?}");
    owner(
        &router,
        LocalDaemonRequest::UpdateWorkflowPromptQueue(
            crate::local::UpdateWorkflowPromptQueueRequest {
                session_id: session.id().to_string(),
                workflow_ref: Some("held".into()),
                queue_ref: "default".into(),
                alias: None,
                priority: None,
                enabled: Some(false),
            },
        ),
    )
    .await;

    let started = room_command(&router, &auth_a, "workflow run held start hello").await;
    assert!(started.ok, "{started:?}");
    let response = &started.payload["response"];
    assert_eq!(response["type"], "WorkflowPromptEnqueued", "{started:?}");
    let run_id = response["workflow_run_id"]
        .as_str()
        .expect("a queued start names the run it becomes");
    let LocalDaemonResponse::QueuedWorkflowPromptsListed { queued_prompts } = owner(
        &router,
        LocalDaemonRequest::ListQueuedWorkflowPrompts(
            crate::local::ListQueuedWorkflowPromptsRequest {
                session_id: session.id().to_string(),
            },
        ),
    )
    .await
    else {
        panic!("queued prompts should list");
    };
    assert_eq!(queued_prompts.len(), 1);
    assert_eq!(queued_prompts[0].workflow_run_id(), Some(run_id));
    assert_eq!(response["queued_prompt_id"], queued_prompts[0].id());
}
