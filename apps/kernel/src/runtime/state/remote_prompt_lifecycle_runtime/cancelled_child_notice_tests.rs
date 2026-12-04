//! Row 777: a leased child whose cancellation ends at home tells its parent then, not when a
//! later supervision sweep happens to ask its task again.
use super::*;
use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Outcome};

#[tokio::test]
async fn a_leased_child_cancelled_at_home_tells_its_parent_once_when_its_turn_clears() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let (session, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            "cancelled-child-notice",
            std::env::current_dir()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ))
        .unwrap();
    crate::test_support::admit_room_test_turn(&mut app, session.id(), parent.id());
    let child = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                .with_parent_agent_id(parent.id()),
        )
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "cancelled-child-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    app.agents
        .bind_remote_execution(
            child.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: WORKER_ID.to_string(),
                worker_machine_id: "worker-machine-cancelled-child".to_string(),
                execution_lease_id: "worker-lease-cancelled-child".to_string(),
                leased_agent_id: LEASED_AGENT_ID.to_string(),
                active_worker_provider_run_id: Some(WORKER_RUN_ID.to_string()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(
            session.id(),
            crate::session::PromptQueueItem::new(
                "home-prompt-cancelled-child",
                attachment.id(),
                child.id(),
                "run on the worker",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .unwrap()
    else {
        panic!("the leased child's turn should be running");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        child.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(WORKER_RUN_ID.to_string()),
        None,
    )
    .unwrap();
    let parent_run = app
        .providers()
        .get_run_for_agent(session.id(), parent.id())
        .expect("the admitted turn has a run");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let Outcome::Task(child_task) = store
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: child.id().into(),
            prompt: prompt.id().into(),
            run: Some(crate::provider::projected_leased_provider_run_id(
                LEASED_AGENT_ID,
                WORKER_RUN_ID,
            )),
            now: 1,
        })
        .unwrap()
    else {
        panic!("child task");
    };
    // The parent ended its turn and parked on its child.
    runtime
        .owned
        .complete_local_prompt_without_advance(session.id(), parent.id(), Some(parent_run.id()))
        .unwrap();

    // The supervision sweep cannot settle the child's task, as when its ask backoff holds it.
    let temp = crate::test_support::TestTempDir::new("cancelled-child-notice");
    let fault = temp.path().join("task-stall");
    std::fs::write(&fault, child.id()).unwrap();
    runtime
        .owned
        .agent_wakes
        .set_task_stall_fault(fault.clone());

    runtime
        .owned
        .begin_remote_prompt_cancellation(session.id(), child.id(), attachment.id())
        .unwrap();
    assert!(runtime
        .end_remote_cancellation_the_worker_never_answered(session.id(), child.id())
        .unwrap());

    let child_finished = || {
        store
            .agent_inbox(session.id(), parent.id(), 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "child_finished")
            .collect::<Vec<_>>()
    };
    // Only the settlement the cleared turn starts can tell the parent.
    for _ in 0..100 {
        if !child_finished().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let events = child_finished();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["outcome"]["kind"], "cancelled");
    assert_eq!(
        store
            .agent_task(&child_task.task_id)
            .unwrap()
            .unwrap()
            .state,
        ExecutionState::Cancelled
    );
    std::fs::remove_file(&fault).unwrap();
}
