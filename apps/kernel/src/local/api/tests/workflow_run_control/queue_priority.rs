use super::*;

use crate::local::{CreateWorkflowPromptQueueRequest, UpdateQueuedWorkflowPromptRequest};

#[test]
fn urgent_queue_heads_start_before_older_default_heads() {
    std::thread::Builder::new()
        .name("urgent-queue-heads-start-first".to_string())
        .stack_size(64 * 1024 * 1024)
        .spawn(urgent_queue_heads_start_before_older_default_heads_inner)
        .expect("queue priority test thread should spawn")
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

// A catch-up replays many heads into a busy endpoint. Heads named urgent at
// invocation, or raised later by moving their queued prompt, start before
// every older head left in the default queue.
fn urgent_queue_heads_start_before_older_default_heads_inner() {
    let worktree = crate::test_support::TestWorktree::new("urgent-queue-heads");
    let harness = LocalRouterTestHarness::new();
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session should create")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("unexpected local response"),
    };
    let session_id = session.id().to_string();
    let agent = harness.spawn_workflow_test_agent(&session_id, "urgent-queue-agent");
    match harness
        .dispatch(LocalDaemonRequest::LaunchProviderRun(
            LaunchProviderRunRequest {
                session_id: session_id.clone(),
                agent_id: Some(agent.id().to_string()),
                adapter_key: "dev-stub".to_string(),
                provider: "slow-structured".to_string(),
                account_profile: "default".to_string(),
                model: "default".to_string(),
                variant: None,
                structured_endpoint: None,
                provider_session_id: None,
                native_tui: false,
                native_server_password: None,
                native_checkpoint_binding: None,
            },
        ))
        .expect("provider should launch")
    {
        LocalDaemonResponse::ProviderRunLaunched { .. }
        | LocalDaemonResponse::ProviderRunLaunchAccepted { .. } => {}
        _ => panic!("unexpected local response"),
    }
    let _ = harness.wait_for_active_provider_run(&session_id);
    let workflow = match harness
        .dispatch(LocalDaemonRequest::CreateWorkflow(CreateWorkflowRequest {
            session_id: session_id.clone(),
            alias: Some("reviewer".to_string()),
        }))
        .expect("workflow should create")
    {
        LocalDaemonResponse::WorkflowCreated { workflow, .. } => workflow,
        _ => panic!("unexpected local response"),
    };
    let node = harness.add_workflow_test_node(&session_id, workflow.id(), agent.id());
    let endpoint = match harness
        .dispatch(LocalDaemonRequest::CreateWorkflowEndpoint(
            CreateWorkflowEndpointRequest {
                session_id: session_id.clone(),
                workflow_ref: workflow.id().to_string(),
                entry_node_id: node.id().to_string(),
                alias: Some("entry".to_string()),
                expected_workflow_revision: None,
            },
        ))
        .expect("workflow endpoint should create")
    {
        LocalDaemonResponse::WorkflowEndpointCreated { endpoint, .. } => endpoint,
        _ => panic!("unexpected local response"),
    };
    let urgent_queue = match harness
        .dispatch(LocalDaemonRequest::CreateWorkflowPromptQueue(
            CreateWorkflowPromptQueueRequest {
                session_id: session_id.clone(),
                workflow_ref: Some(workflow.id().to_string()),
                alias: "urgent".to_string(),
                priority: 10,
            },
        ))
        .expect("urgent queue should create")
    {
        LocalDaemonResponse::WorkflowPromptQueueCreated { queue, .. } => queue,
        _ => panic!("unexpected local response"),
    };
    assert_eq!(urgent_queue.priority(), 10);
    let invoke = |prompt: String, queue_ref: Option<&str>| {
        harness
            .dispatch(LocalDaemonRequest::InvokeWorkflowEndpoint(
                InvokeWorkflowEndpointRequest {
                    session_id: session_id.clone(),
                    workflow_ref: workflow.id().to_string(),
                    endpoint_ref: endpoint.id().to_string(),
                    prompt: Some(prompt),
                    queue_ref: queue_ref.map(str::to_string),
                    publication_invocation: None,
                },
            ))
            .expect("head invocation should be accepted")
    };
    let blocking_run = match invoke("blocking head".to_string(), None) {
        LocalDaemonResponse::WorkflowRunInvoked { workflow_run, .. } => workflow_run,
        _ => panic!("the first head should start on the idle endpoint"),
    };

    let mut queued_heads = Vec::new();
    for head in 0..10 {
        let queue_ref = matches!(head, 3 | 7).then_some("urgent");
        match invoke(format!("head {head}"), queue_ref) {
            LocalDaemonResponse::WorkflowPromptEnqueued { queued_prompt, .. } => {
                queued_heads.push(queued_prompt);
            }
            _ => panic!("head {head} should wait behind the busy endpoint"),
        }
    }
    match harness
        .dispatch(LocalDaemonRequest::UpdateQueuedWorkflowPrompt(
            UpdateQueuedWorkflowPromptRequest {
                session_id: session_id.clone(),
                queue_item_ref: queued_heads[5].id().to_string(),
                prompt: None,
                queue_ref: Some("urgent".to_string()),
            },
        ))
        .expect("a queued head should move to the urgent queue")
    {
        LocalDaemonResponse::QueuedWorkflowPromptUpdated { queued_prompt, .. } => {
            assert_eq!(queued_prompt.queue_id(), urgent_queue.id());
        }
        _ => panic!("unexpected local response"),
    }

    let mut running = blocking_run.id().to_string();
    let mut started = Vec::new();
    for _ in 0..4 {
        match harness
            .dispatch(LocalDaemonRequest::CancelWorkflowRun(
                CancelWorkflowRunRequest {
                    session_id: session_id.clone(),
                    workflow_run_ref: running.clone(),
                },
            ))
            .expect("the running head should stop")
        {
            LocalDaemonResponse::WorkflowRunCancelled { .. } => {}
            _ => panic!("unexpected local response"),
        }
        let (next_run, prompt) = wait_for_next_running_head(&harness, &session_id, &running);
        running = next_run;
        started.push(prompt);
    }

    let mut first_three = started[..3].to_vec();
    first_three.sort();
    assert_eq!(
        first_three,
        vec!["head 3", "head 5", "head 7"],
        "urgent heads must start before older default heads; start order was {started:?}"
    );
    assert_eq!(
        started[3], "head 0",
        "the oldest default head starts once the urgent queue is empty; start order was {started:?}"
    );
}

#[test]
fn a_queue_that_opens_starts_its_waiting_head() {
    std::thread::Builder::new()
        .name("opened-queue-starts-its-head".to_string())
        .stack_size(64 * 1024 * 1024)
        .spawn(a_queue_that_opens_starts_its_waiting_head_inner)
        .expect("queue reopen test thread should spawn")
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

// Row 55: a person closes a queue while heads arrive, then opens it again. The waiting head starts
// when the queue opens; nothing else has to happen first.
fn a_queue_that_opens_starts_its_waiting_head_inner() {
    let worktree = crate::test_support::TestWorktree::new("urgent-queue-heads");
    let harness = LocalRouterTestHarness::new();
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session should create")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("unexpected local response"),
    };
    let session_id = session.id().to_string();
    let agent = harness.spawn_workflow_test_agent(&session_id, "urgent-queue-agent");
    match harness
        .dispatch(LocalDaemonRequest::LaunchProviderRun(
            LaunchProviderRunRequest {
                session_id: session_id.clone(),
                agent_id: Some(agent.id().to_string()),
                adapter_key: "dev-stub".to_string(),
                provider: "slow-structured".to_string(),
                account_profile: "default".to_string(),
                model: "default".to_string(),
                variant: None,
                structured_endpoint: None,
                provider_session_id: None,
                native_tui: false,
                native_server_password: None,
                native_checkpoint_binding: None,
            },
        ))
        .expect("provider should launch")
    {
        LocalDaemonResponse::ProviderRunLaunched { .. }
        | LocalDaemonResponse::ProviderRunLaunchAccepted { .. } => {}
        _ => panic!("unexpected local response"),
    }
    let _ = harness.wait_for_active_provider_run(&session_id);
    let workflow = match harness
        .dispatch(LocalDaemonRequest::CreateWorkflow(CreateWorkflowRequest {
            session_id: session_id.clone(),
            alias: Some("reviewer".to_string()),
        }))
        .expect("workflow should create")
    {
        LocalDaemonResponse::WorkflowCreated { workflow, .. } => workflow,
        _ => panic!("unexpected local response"),
    };
    let node = harness.add_workflow_test_node(&session_id, workflow.id(), agent.id());
    let endpoint = match harness
        .dispatch(LocalDaemonRequest::CreateWorkflowEndpoint(
            CreateWorkflowEndpointRequest {
                session_id: session_id.clone(),
                workflow_ref: workflow.id().to_string(),
                entry_node_id: node.id().to_string(),
                alias: Some("entry".to_string()),
                expected_workflow_revision: None,
            },
        ))
        .expect("workflow endpoint should create")
    {
        LocalDaemonResponse::WorkflowEndpointCreated { endpoint, .. } => endpoint,
        _ => panic!("unexpected local response"),
    };
    let set_enabled = |enabled: bool| {
        harness
            .dispatch(LocalDaemonRequest::UpdateWorkflowPromptQueue(
                crate::local::UpdateWorkflowPromptQueueRequest {
                    session_id: session_id.clone(),
                    workflow_ref: Some(workflow.id().to_string()),
                    queue_ref: "default".to_string(),
                    alias: None,
                    priority: None,
                    enabled: Some(enabled),
                },
            ))
            .expect("the default queue should update")
    };
    set_enabled(false);
    match harness
        .dispatch(LocalDaemonRequest::InvokeWorkflowEndpoint(
            InvokeWorkflowEndpointRequest {
                session_id: session_id.clone(),
                workflow_ref: workflow.id().to_string(),
                endpoint_ref: endpoint.id().to_string(),
                prompt: Some("waiting head".to_string()),
                queue_ref: None,
                publication_invocation: None,
            },
        ))
        .expect("the head should be accepted")
    {
        LocalDaemonResponse::WorkflowPromptEnqueued { .. } => {}
        _ => panic!("a head for a closed queue waits"),
    }
    set_enabled(true);
    let (_, prompt) = wait_for_next_running_head(&harness, &session_id, "");
    assert_eq!(prompt, "waiting head");
}

fn wait_for_next_running_head(
    harness: &LocalRouterTestHarness,
    session_id: &str,
    stopped_run_id: &str,
) -> (String, String) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        harness.pump_transport_runtime();
        let next = harness.with_app(|app| {
            let session = app
                .sessions()
                .get_session(session_id)
                .expect("session should remain available");
            session
                .workflow_runs()
                .iter()
                .find(|run| {
                    run.id() != stopped_run_id && run.status() == WorkflowRunStatus::Running
                })
                .map(|run| {
                    (
                        run.id().to_string(),
                        run.invocation_prompt().unwrap_or_default().to_string(),
                    )
                })
        });
        if let Some(next) = next {
            return next;
        }
        assert!(
            Instant::now() < deadline,
            "stopping the running head must start the next queued head"
        );
        thread::sleep(Duration::from_millis(10));
    }
}
