//! Row 910: a workflow entry whose primary account cannot run is admitted on
//! its substitute once; that one run is the turn's run from launch to
//! settlement, and it leaves no workspace claim behind.

use super::*;
use crate::provider::RuntimeProviderRun;
use crate::session::{WorkflowNodeRunStatus, WorkflowRun};

struct SubstituteEntry {
    session_id: String,
    agent_id: String,
    workflow_id: String,
    endpoint_id: String,
}

/// One-node workflow whose agent's primary is a signed-out managed Codex
/// account and whose one substitute is the dev stub.
fn substitute_entry(
    harness: &LocalRouterTestHarness,
    worktree: &crate::test_support::TestWorktree,
) -> SubstituteEntry {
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
    harness.with_app(|app| {
        if let Some(run) = app.providers().get_run_for_agent(session.id(), agent.id()) {
            panic!("the entry must launch cold, found {}", run.id());
        }
        let registry = app.provider_account_profile_registry();
        let owner = app
            .provider_account_authority_owner_for_agent(&agent)
            .unwrap();
        let primary = registry
            .create_managed(&owner, "codex", "Signed-out primary")
            .unwrap();
        registry
            .update_observation(
                &owner,
                "codex",
                &primary.profile_id,
                crate::account_profile::ProviderAccountAuthState::NotConfigured,
                None,
                None,
                None,
                None,
            )
            .unwrap();
        app.agents()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "codex",
                Some("primary-model".into()),
                None,
                Some(primary.profile_id),
                crate::provider::ProviderResumeState::default(),
            )
            .unwrap();
        app.agents()
            .add_agent_substitute(
                agent.id(),
                crate::agent::AgentSubstituteProfile::new("dev-stub", "workflow-test-idle", None),
            )
            .unwrap();
    });
    let workflow = match harness
        .dispatch(LocalDaemonRequest::CreateWorkflow(CreateWorkflowRequest {
            session_id: session.id().to_string(),
            alias: Some("substitute-entry".to_string()),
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
    SubstituteEntry {
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
        workflow_id: workflow.id().to_string(),
        endpoint_id: endpoint.id().to_string(),
    }
}

fn invoke(harness: &LocalRouterTestHarness, flow: &SubstituteEntry) -> WorkflowRun {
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

fn agent_runs(harness: &LocalRouterTestHarness, flow: &SubstituteEntry) -> Vec<RuntimeProviderRun> {
    harness.with_app(|app| {
        app.providers()
            .list_runs()
            .into_iter()
            .filter(|run| run.agent_instance_id() == Some(flow.agent_id.as_str()))
            .collect()
    })
}

fn notices(harness: &LocalRouterTestHarness) -> Vec<String> {
    harness.with_app(|app| {
        app.terminal_stream_store()
            .notice_records()
            .into_iter()
            .map(|notice| notice.message)
            .collect()
    })
}

/// Waits until the node's prompt is active on a provider run and returns it.
fn serving_run(
    harness: &LocalRouterTestHarness,
    flow: &SubstituteEntry,
    run_id: &str,
) -> RuntimeProviderRun {
    for _ in 0..500 {
        let served = harness.with_app(|app| {
            let session = app.sessions().get_session(&flow.session_id).ok()?;
            let provider_run_id = session
                .active_prompt_for_agent(&flow.agent_id)?
                .durable_delivery_provider_run_id()?
                .to_string();
            app.providers().get_run(&provider_run_id).ok()
        });
        if let Some(served) = served {
            return served;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let run = harness.get_workflow_test_run(&flow.session_id, run_id);
    panic!(
        "no provider run serves the node: {:?}; runs: {:?}; notices: {:?}",
        run.node_runs()
            .iter()
            .map(|node| (node.status(), node.workspace_claim_holding_run_id()))
            .collect::<Vec<_>>(),
        agent_runs(harness, flow)
            .iter()
            .map(|run| (run.id().to_string(), run.model().to_string(), run.state()))
            .collect::<Vec<_>>(),
        notices(harness)
    );
}

fn ended_run(
    harness: &LocalRouterTestHarness,
    flow: &SubstituteEntry,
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

// V1, V5, V7: the entry runs its turn on the substitute admission chose, with
// exactly one provider run per turn, and the next run of the same workflow
// starts on its own substitute run without waiting on a claim.
#[test]
fn a_workflow_entry_on_a_signed_out_primary_runs_its_turn_on_one_substitute_run() {
    run_large_stack("substitute-entry", || {
        let worktree = crate::test_support::TestWorktree::new("substitute-entry");
        let harness = LocalRouterTestHarness::new();
        let flow = substitute_entry(&harness, &worktree);

        for turn in 1..=2 {
            let run = invoke(&harness, &flow);
            let served = serving_run(&harness, &flow, run.id());
            assert_eq!(served.provider(), "dev-stub");
            assert_eq!(served.model(), "workflow-test-idle");
            harness.complete_workflow_test_prompt(&flow.session_id, "solo");
            let ended = ended_run(&harness, &flow, run.id());
            let node = &ended.node_runs()[0];
            assert_eq!(
                node.status(),
                WorkflowNodeRunStatus::Completed,
                "turn {turn}: the node completes on its substitute; notices: {:?}",
                notices(&harness)
            );
            assert_eq!(node.workspace_claim_holding_run_id(), None);

            let runs = agent_runs(&harness, &flow);
            assert_eq!(
                runs.len(),
                turn,
                "turn {turn}: one provider run per turn: {:?}",
                runs.iter()
                    .map(|run| (run.id().to_string(), run.model().to_string(), run.state()))
                    .collect::<Vec<_>>()
            );
            assert!(runs.iter().any(|run| run.id() == served.id()));
        }
        let notices = notices(&harness);
        assert_eq!(
            notices
                .iter()
                .filter(|notice| notice.starts_with("This turn runs on "))
                .count(),
            2,
            "one admission per turn: {notices:?}"
        );
        assert!(
            !notices
                .iter()
                .any(|notice| notice.starts_with("Your message is still waiting")),
            "promotion never re-admits on the primary: {notices:?}"
        );
    });
}

fn submit_follow_up(harness: &LocalRouterTestHarness, flow: &SubstituteEntry) -> String {
    let attachment = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: flow.session_id.clone(),
                client_id: "client-substitute-follow-up".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attachment should join")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };
    match harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: flow.session_id.clone(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(flow.agent_id.clone()),
            prompt: "and then?".to_string(),
            attachments: Vec::new(),
        }))
        .expect("the follow-up is admitted")
    {
        LocalDaemonResponse::PromptSubmitted {
            outcome: PromptSubmissionOutcome::Queued { prompt },
            ..
        } => prompt.id().to_string(),
        _ => panic!("the follow-up queues behind the running turn"),
    }
}

// V3, V7: a follow-up queued behind the substitute turn never disturbs that
// turn's run; once the turn ends it is admitted on its own, as its own turn.
#[test]
fn a_follow_up_queued_behind_a_substitute_entry_turn_is_its_own_admitted_turn() {
    run_large_stack("substitute-follow-up", || {
        let worktree = crate::test_support::TestWorktree::new("substitute-follow-up");
        let harness = LocalRouterTestHarness::new();
        let flow = substitute_entry(&harness, &worktree);
        let run = invoke(&harness, &flow);
        let entry_run = serving_run(&harness, &flow, run.id());
        submit_follow_up(&harness, &flow);
        assert_ne!(
            harness.with_app(|app| app.providers().get_run(entry_run.id()).unwrap().state()),
            crate::provider::ProviderRunState::Ended,
            "the queued follow-up leaves the running turn's run alone"
        );

        harness.complete_workflow_test_prompt(&flow.session_id, "solo");
        let ended = ended_run(&harness, &flow, run.id());
        assert_eq!(
            ended.node_runs()[0].status(),
            WorkflowNodeRunStatus::Completed
        );
        let mut follow_up_run = None;
        for _ in 0..500 {
            follow_up_run = harness.with_app(|app| {
                let session = app.sessions().get_session(&flow.session_id).ok()?;
                let active = session.active_prompt_for_agent(&flow.agent_id)?;
                let run = app
                    .providers()
                    .get_run_for_agent(&flow.session_id, &flow.agent_id)?;
                (active.workflow_run_id().is_none()
                    && run.state() == crate::provider::ProviderRunState::Running)
                    .then_some(run)
            });
            if follow_up_run.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let follow_up_run = follow_up_run.unwrap_or_else(|| {
            panic!(
                "the follow-up starts on its own run; runs: {:?}; notices: {:?}",
                agent_runs(&harness, &flow)
                    .iter()
                    .map(|run| (run.id().to_string(), run.model().to_string(), run.state()))
                    .collect::<Vec<_>>(),
                notices(&harness)
            )
        });
        assert_ne!(follow_up_run.id(), entry_run.id());
        assert_eq!(follow_up_run.model(), "workflow-test-idle");
        assert_eq!(
            agent_runs(&harness, &flow).len(),
            2,
            "one provider run per turn"
        );
        assert!(!notices(&harness)
            .iter()
            .any(|notice| notice.starts_with("Your message is still waiting")));
    });
}

// V1, V7: an entry invoked while the agent's turn holds it waits in the queue
// and is admitted once, when it starts.
#[test]
fn an_entry_queued_behind_a_running_turn_is_admitted_once() {
    run_large_stack("substitute-entry-queued", || {
        let worktree = crate::test_support::TestWorktree::new("substitute-entry-queued");
        let harness = LocalRouterTestHarness::new();
        let flow = substitute_entry(&harness, &worktree);
        let attachment = match harness
            .dispatch(LocalDaemonRequest::AttachToSession(
                AttachToSessionRequest {
                    session_id: flow.session_id.clone(),
                    client_id: "client-substitute-busy".to_string(),
                    capability_level: ClientCapabilityLevel::FullTerminal,
                },
            ))
            .expect("attachment should join")
        {
            LocalDaemonResponse::SessionAttached { attachment } => attachment,
            _ => panic!("unexpected local response"),
        };
        match harness
            .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                notify: None,
                session_id: flow.session_id.clone(),
                attachment_id: attachment.id().to_string(),
                target_agent_id: Some(flow.agent_id.clone()),
                prompt: "hold the agent".to_string(),
                attachments: Vec::new(),
            }))
            .expect("the plain turn is admitted")
        {
            LocalDaemonResponse::PromptSubmitted {
                outcome: PromptSubmissionOutcome::Started { .. },
                ..
            } => {}
            _ => panic!("the plain turn starts on the substitute"),
        }
        let run = invoke(&harness, &flow);
        let admissions = |harness: &LocalRouterTestHarness| {
            notices(harness)
                .iter()
                .filter(|notice| notice.starts_with("This turn runs on "))
                .count()
        };
        assert_eq!(
            admissions(&harness),
            1,
            "the queued entry announces nothing before it starts: {:?}",
            notices(&harness)
        );
        match harness.dispatch(LocalDaemonRequest::CompletePrompt(CompletePromptRequest {
            session_id: flow.session_id.clone(),
        })) {
            Ok(LocalDaemonResponse::PromptCompleted { .. }) => {}
            other => panic!("the plain turn should end: {other:?}"),
        }
        serving_run(&harness, &flow, run.id());
        harness.complete_workflow_test_prompt(&flow.session_id, "solo");
        let ended = ended_run(&harness, &flow, run.id());
        assert_eq!(
            ended.node_runs()[0].status(),
            WorkflowNodeRunStatus::Completed
        );
        assert_eq!(
            admissions(&harness),
            2,
            "one admission for each turn: {:?}",
            notices(&harness)
        );
        assert_eq!(
            agent_runs(&harness, &flow).len(),
            2,
            "one provider run per turn"
        );
    });
}
