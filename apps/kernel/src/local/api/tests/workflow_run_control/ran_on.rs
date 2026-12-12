//! Row 723: a node run names the provider run that ended its turn: its
//! provider, model and account profile, which a turn substitute or a later
//! profile switch makes differ from the agent's stored profile.

use super::*;
use crate::session::{WorkflowNodeRunProvider, WorkflowRun};

struct OneNodeWorkflow {
    session_id: String,
    host_daemon_id: String,
    agent_id: String,
    workflow_id: String,
    endpoint_id: String,
}

fn one_node_workflow(
    harness: &LocalRouterTestHarness,
    worktree: &crate::test_support::TestWorktree,
) -> OneNodeWorkflow {
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("unexpected local response"),
    };
    let agent = harness.spawn_workflow_test_agent(session.id(), "solo");
    let workflow = match harness
        .dispatch(LocalDaemonRequest::CreateWorkflow(CreateWorkflowRequest {
            session_id: session.id().to_string(),
            alias: Some("ran-on".to_string()),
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
    OneNodeWorkflow {
        session_id: session.id().to_string(),
        host_daemon_id: session.host_daemon_id().to_string(),
        agent_id: agent.id().to_string(),
        workflow_id: workflow.id().to_string(),
        endpoint_id: endpoint.id().to_string(),
    }
}

fn invoke(harness: &LocalRouterTestHarness, flow: &OneNodeWorkflow) -> WorkflowRun {
    match harness
        .dispatch(LocalDaemonRequest::InvokeWorkflowEndpoint(
            InvokeWorkflowEndpointRequest {
                session_id: flow.session_id.clone(),
                workflow_ref: flow.workflow_id.clone(),
                endpoint_ref: flow.endpoint_id.clone(),
                prompt: Some("say done".to_string()),
                queue_ref: None,
                publication_invocation: None,
            },
        ))
        .expect("workflow invoke should succeed")
    {
        LocalDaemonResponse::WorkflowRunInvoked { workflow_run, .. } => workflow_run,
        _ => panic!("unexpected local response"),
    }
}

/// What the provider run that is serving the node right now says it runs on.
fn serving_run(
    harness: &LocalRouterTestHarness,
    flow: &OneNodeWorkflow,
    run_id: &str,
) -> WorkflowNodeRunProvider {
    for _ in 0..500 {
        let served = harness.with_app(|app| {
            let session = app.sessions().get_session(&flow.session_id).ok()?;
            let provider_run_id = session
                .active_prompt_for_agent(&flow.agent_id)
                .and_then(|prompt| prompt.durable_delivery_provider_run_id())
                .or_else(|| session.active_provider_run_id())?
                .to_string();
            let run = app.providers().get_run(&provider_run_id).ok()?;
            Some(WorkflowNodeRunProvider {
                provider_run_id: run.id().to_string(),
                provider: run.provider().to_string(),
                model: run.model().to_string(),
                account_profile: run.account_profile().to_string(),
            })
        });
        if let Some(served) = served {
            return served;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let run = harness.get_workflow_test_run(&flow.session_id, run_id);
    let notices = harness.with_app(|app| {
        app.terminal_stream_store()
            .notice_records()
            .into_iter()
            .map(|notice| notice.message)
            .collect::<Vec<_>>()
    });
    panic!(
        "no provider run serves the node: {:?}; notices: {notices:?}",
        run.node_runs()
    );
}

/// The run once it ended, as GetWorkflowRun returns it.
fn ended_run(
    harness: &LocalRouterTestHarness,
    flow: &OneNodeWorkflow,
    run_id: &str,
) -> WorkflowRun {
    for _ in 0..500 {
        let run = harness.get_workflow_test_run(&flow.session_id, run_id);
        if run.status().is_terminal() {
            return run;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("workflow run `{run_id}` should end");
}

fn listed_run(
    harness: &LocalRouterTestHarness,
    flow: &OneNodeWorkflow,
    run_id: &str,
) -> WorkflowRun {
    match harness
        .dispatch(LocalDaemonRequest::ListWorkflowRuns(
            ListWorkflowRunsRequest {
                session_id: flow.session_id.clone(),
                workflow_ref: Some(flow.workflow_id.clone()),
                cursor: None,
                limit: None,
            },
        ))
        .expect("workflow runs should list")
    {
        LocalDaemonResponse::WorkflowRunsListed { workflow_runs, .. } => workflow_runs
            .into_iter()
            .find(|run| run.id() == run_id)
            .expect("the run should be listed"),
        _ => panic!("unexpected local response"),
    }
}

fn durable_run(
    harness: &LocalRouterTestHarness,
    flow: &OneNodeWorkflow,
    run_id: &str,
) -> WorkflowRun {
    harness.with_app(|app| {
        app.durable_state_store()
            .resolve_workflow_run(&flow.host_daemon_id, &flow.session_id, run_id)
            .expect("durable workflow run should load")
            .expect("durable workflow run should exist")
    })
}

fn ran_on(run: &WorkflowRun) -> Option<WorkflowNodeRunProvider> {
    run.node_runs()[0].ran_on().cloned()
}

fn run_large_stack(name: &str, test: fn()) {
    let handle = std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(64 * 1024 * 1024)
        .spawn(test)
        .expect("large-stack test thread should spawn");
    if let Err(payload) = handle.join() {
        std::panic::resume_unwind(payload);
    }
}

// C1, C6, C7, C8: the run that ended the turn is named on the node run, the
// same in GetWorkflowRun, ListWorkflowRuns and the durable record a restart
// reads; a running node names nothing yet.
#[test]
fn a_completed_node_run_names_the_provider_run_that_ended_its_turn() {
    run_large_stack("ran-on-primary", || {
        let worktree = crate::test_support::TestWorktree::new("ran-on-primary");
        let harness = LocalRouterTestHarness::new();
        let flow = one_node_workflow(&harness, &worktree);
        let run = invoke(&harness, &flow);
        let served = serving_run(&harness, &flow, run.id());
        assert_eq!(served.provider, "dev-stub");
        assert_eq!(served.model, "workflow-test-idle");

        let running = harness.get_workflow_test_run(&flow.session_id, run.id());
        assert_eq!(ran_on(&running), None, "a running node names no run yet");

        harness.complete_workflow_test_prompt(&flow.session_id, "solo");
        let completed = ended_run(&harness, &flow, run.id());
        assert_eq!(format!("{:?}", completed.status()), "Completed");
        assert_eq!(ran_on(&completed), Some(served.clone()));
        let got = harness.get_workflow_test_run(&flow.session_id, run.id());
        assert_eq!(ran_on(&got), Some(served.clone()));
        assert_eq!(
            ran_on(&listed_run(&harness, &flow, run.id())),
            Some(served.clone())
        );
        assert_eq!(
            ran_on(&durable_run(&harness, &flow, run.id())),
            Some(served)
        );
    });
}

// C3: switching the agent's profile between two runs leaves each record its own.
#[test]
fn a_profile_switch_between_two_runs_leaves_each_record_its_own() {
    run_large_stack("ran-on-switch", || {
        let worktree = crate::test_support::TestWorktree::new("ran-on-switch");
        let harness = LocalRouterTestHarness::new();
        let flow = one_node_workflow(&harness, &worktree);
        let first = invoke(&harness, &flow);
        let first_served = serving_run(&harness, &flow, first.id());
        harness.complete_workflow_test_prompt(&flow.session_id, "first");
        let _ = ended_run(&harness, &flow, first.id());

        harness.with_app_mut(|app| {
            app.agents()
                .set_agent_runtime_profile_with_account_profile(
                    &flow.agent_id,
                    "dev-stub",
                    Some("model-source".to_string()),
                    None,
                    None,
                    crate::provider::ProviderResumeState::default(),
                )
                .unwrap();
            let _ = app.end_agent_provider_run(&flow.session_id, &flow.agent_id);
        });
        let second = invoke(&harness, &flow);
        let second_served = serving_run(&harness, &flow, second.id());
        assert_eq!(second_served.model, "model-source");
        harness.complete_workflow_test_prompt(&flow.session_id, "second");
        let second_done = ended_run(&harness, &flow, second.id());

        assert_eq!(ran_on(&second_done), Some(second_served));
        let first_after = harness.get_workflow_test_run(&flow.session_id, first.id());
        assert_eq!(ran_on(&first_after), Some(first_served.clone()));
        assert_eq!(first_served.model, "workflow-test-idle");
    });
}

// C5: a provider turn that ends with a terminal diagnostic fails the node and
// still names the run that failed it.
#[test]
fn a_node_run_failed_by_its_provider_turn_names_that_run() {
    run_large_stack("ran-on-provider-failure", || {
        let worktree = crate::test_support::TestWorktree::new("ran-on-provider-failure");
        let harness = LocalRouterTestHarness::new();
        let flow = one_node_workflow(&harness, &worktree);
        let run = invoke(&harness, &flow);
        let served = serving_run(&harness, &flow, run.id());
        harness.with_app(|app| {
            app.providers()
                .record_terminal_diagnostic(&served.provider_run_id, "provider quota exhausted")
                .expect("the diagnostic should record");
        });
        let _ = harness
            .dispatch(LocalDaemonRequest::CompletePrompt(CompletePromptRequest {
                session_id: flow.session_id.clone(),
            }))
            .expect("the failed turn should settle");
        let failed = ended_run(&harness, &flow, run.id());
        assert_eq!(format!("{:?}", failed.status()), "Failed");
        assert_eq!(ran_on(&failed), Some(served.clone()));
        assert_eq!(
            ran_on(&durable_run(&harness, &flow, run.id())),
            Some(served)
        );
    });
}
