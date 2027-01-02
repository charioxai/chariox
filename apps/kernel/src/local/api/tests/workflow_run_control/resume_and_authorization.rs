use super::*;

#[test]
fn local_request_api_pauses_and_resumes_active_workflow_node_runs() {
    let harness = LocalRouterTestHarness::new();
    let worktree = crate::test_support::TestWorktree::new("workflow-resume-api");
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("unexpected local response"),
    };
    let _attachment = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "resume-client".to_string(),
                capability_level: ClientCapabilityLevel::InteractiveStructured,
            },
        ))
        .expect("attachment should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };
    let agent = harness.spawn_workflow_test_agent(session.id(), "resume-node");
    let workflow = match harness
        .dispatch(LocalDaemonRequest::CreateWorkflow(CreateWorkflowRequest {
            session_id: session.id().to_string(),
            alias: Some("resume-flow".to_string()),
        }))
        .expect("workflow create should succeed")
    {
        LocalDaemonResponse::WorkflowCreated { workflow, .. } => workflow,
        _ => panic!("unexpected local response"),
    };
    let node = harness.add_workflow_test_node(session.id(), workflow.id(), agent.id());
    let endpoint = match harness
        .dispatch(LocalDaemonRequest::CreateWorkflowEndpoint(
            CreateWorkflowEndpointRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                entry_node_id: node.id().to_string(),
                alias: Some("entry".to_string()),
                expected_workflow_revision: None,
            },
        ))
        .expect("endpoint should be created")
    {
        LocalDaemonResponse::WorkflowEndpointCreated { endpoint, .. } => endpoint,
        _ => panic!("unexpected local response"),
    };
    let workflow_run = match harness
        .dispatch(LocalDaemonRequest::InvokeWorkflowEndpoint(
            InvokeWorkflowEndpointRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                endpoint_ref: endpoint.id().to_string(),
                prompt: Some("resume prompt".to_string()),
                queue_ref: None,
                publication_invocation: None,
            },
        ))
        .expect("workflow invoke should succeed")
    {
        LocalDaemonResponse::WorkflowRunInvoked { workflow_run, .. } => workflow_run,
        _ => panic!("unexpected local response"),
    };

    let paused = match harness
        .dispatch(LocalDaemonRequest::PauseWorkflowRun(
            PauseWorkflowRunRequest {
                session_id: session.id().to_string(),
                workflow_run_ref: workflow_run.id().to_string(),
            },
        ))
        .expect("workflow run should pause")
    {
        LocalDaemonResponse::WorkflowRunPaused { workflow_run, .. } => workflow_run,
        _ => panic!("unexpected local response"),
    };
    assert_eq!(paused.status(), crate::session::WorkflowRunStatus::Paused);
    // Cancellation may already have settled before the response is inspected.
    let paused_prompt = harness.with_app(|app| {
        app.sessions()
            .get_session(session.id())
            .expect("session should resolve")
            .active_prompt()
            .map(|prompt| prompt.status())
    });
    assert!(paused_prompt.is_none_or(|status| status == crate::session::PromptStatus::Cancelling));
    // Resume immediately. The request must wait for the provider cancellation to settle so the
    // old cancellation callback cannot stop the newly resumed workflow generation.
    let resumed = match harness
        .dispatch(LocalDaemonRequest::ResumeWorkflowRun(
            ResumeWorkflowRunRequest {
                session_id: session.id().to_string(),
                workflow_run_ref: workflow_run.id().to_string(),
            },
        ))
        .expect("workflow run should resume")
    {
        LocalDaemonResponse::WorkflowRunResumed { workflow_run, .. } => workflow_run,
        _ => panic!("unexpected local response"),
    };
    assert!(matches!(
        resumed.status(),
        crate::session::WorkflowRunStatus::Waiting
            | crate::session::WorkflowRunStatus::Running
            | crate::session::WorkflowRunStatus::Completed
    ));
    assert!(resumed.failure_events().iter().all(|event| !matches!(
        event.kind(),
        crate::session::WorkflowFailureKind::RunStopped
    )));
    let active_prompt = harness.with_app(|app| {
        app.sessions()
            .get_session(session.id())
            .expect("session should resolve")
            .active_prompt()
            .cloned()
    });
    if let Some(active_prompt) = active_prompt {
        assert!(active_prompt.prompt().contains("resume prompt"));
    }
    let resumed_run = resumed
        .node_runs()
        .iter()
        .find(|node_run| node_run.id() == workflow_run.node_runs()[0].id())
        .expect("node run should remain");
    assert!(matches!(
        resumed_run.status(),
        crate::session::WorkflowNodeRunStatus::Ready
            | crate::session::WorkflowNodeRunStatus::Running
            | crate::session::WorkflowNodeRunStatus::Completed
    ));
    assert!(resumed_run
        .turn_envelope()
        .and_then(|envelope| envelope.rendered_prompt())
        .is_some());
}

#[test]
fn local_request_api_rejects_workflow_run_when_agent_lacks_required_control_capability() {
    let harness = LocalRouterTestHarness::new();
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            harness.fixture_session_request("workspace-control"),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("unexpected local response"),
    };
    let unsupported_agent = match harness
        .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
            instructions: None,
            initial_task: None,
            notify: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: None,
            session_id: session.id().to_string(),
            alias: Some("unsupported-node".to_string()),
            provider: Some("dev-invalid-pty".to_string()),
            model: Some("default".to_string()),
            effort: None,
            service_tier: None,
            execution_mode: None,
            permission_level: None,
            worktree_id: None,
            kernel_ref: None,
            slice_ref: None,
            worktree_placement: None,
            metaagent: false,
        }))
        .expect("agent spawn should succeed")
    {
        LocalDaemonResponse::AgentSpawned { agent, .. } => agent,
        _ => panic!("unexpected local response"),
    };
    let workflow = match harness
        .dispatch(LocalDaemonRequest::CreateWorkflow(CreateWorkflowRequest {
            session_id: session.id().to_string(),
            alias: Some("control-check".to_string()),
        }))
        .expect("workflow create should succeed")
    {
        LocalDaemonResponse::WorkflowCreated { workflow, .. } => workflow,
        _ => panic!("unexpected local response"),
    };
    let node = harness.add_workflow_test_node(session.id(), workflow.id(), unsupported_agent.id());
    let endpoint = match harness
        .dispatch(LocalDaemonRequest::CreateWorkflowEndpoint(
            CreateWorkflowEndpointRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                entry_node_id: node.id().to_string(),
                alias: Some("entry".to_string()),
                expected_workflow_revision: None,
            },
        ))
        .expect("endpoint create should succeed")
    {
        LocalDaemonResponse::WorkflowEndpointCreated { endpoint, .. } => endpoint,
        _ => panic!("unexpected local response"),
    };
    let error = harness
        .dispatch(LocalDaemonRequest::InvokeWorkflowEndpoint(
            InvokeWorkflowEndpointRequest {
                session_id: session.id().to_string(),
                workflow_ref: workflow.id().to_string(),
                endpoint_ref: endpoint.id().to_string(),
                prompt: Some("hello".to_string()),
                queue_ref: None,
                publication_invocation: None,
            },
        ))
        .expect_err("workflow invoke should fail when controls are unsupported");
    assert!(matches!(
        error,
        DaemonError::WorkflowNodeControlUnsupported { operation, .. }
            if operation == "ack_workflow_turn"
    ));
}
