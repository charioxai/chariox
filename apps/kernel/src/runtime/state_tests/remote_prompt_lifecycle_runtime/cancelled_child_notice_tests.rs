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
        .end_stopped_remote_prompt(session.id(), child.id(), prompt.id())
        .unwrap()
        .is_some());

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
    assert!(events[0].payload["finished_at_ms"].as_u64().is_some());
    assert!(events[0].payload["delivered_at_ms"].as_u64().is_some());
    assert!(events[0].payload["finish_to_inbox_ms"].as_u64().is_some());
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

/// Row 777: when a cancelled child's task settles asynchronously (for example after an initial
/// cancellation left physical work pending, after a kernel restart, or while the child has
/// already advanced to another prompt and the sweep holds a 300 s ask backoff), the
/// finished-task publisher delivers `child_finished` immediately with complete outcome and
/// measured finish-to-inbox latency (`finished_at_ms`, `delivered_at_ms`, `finish_to_inbox_ms`).
#[tokio::test]
async fn row777_cancelled_child_publishes_immediately_via_finished_task_publisher_with_latency() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let (session, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            "row777-publisher-cancelled",
            std::env::current_dir()
                .unwrap()
                .to_string_lossy()
                .into_owned(),
        ))
        .unwrap();
    // Parent stays busy on an active turn (proving busy-parent inbox delivery is immediate too).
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
            "row777-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    // Child starts a newer unrelated prompt after the cancelled prompt already settled.
    let _next_prompt = app
        .prompt_owner_submit_prepared_prompt(
            session.id(),
            crate::session::PromptQueueItem::new(
                "child-next-prompt",
                attachment.id(),
                child.id(),
                "unrelated later turn",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let settled_at_ms = crate::session::unix_epoch_ms().saturating_sub(25);
    let Outcome::Task(child_task) = store
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: child.id().into(),
            prompt: "cancelled-child-prompt".into(),
            run: None,
            now: settled_at_ms,
        })
        .unwrap()
    else {
        panic!("child task");
    };
    let Outcome::Task(cancelled_task) = store
        .agent_lifecycle(Operation::CancelTask {
            task: child_task.task_id.clone(),
            owner: session.owner_user_id().into(),
            revision: child_task.revision,
        })
        .unwrap()
    else {
        panic!("cancelled child task");
    };
    // Simulate a 300 s ask backoff having been placed on this task by an earlier sweep timeout.
    let now = crate::session::unix_epoch_ms();
    let _ = runtime
        .owned
        .agent_wakes
        .task_did_not_settle(&cancelled_task.task_id, now);
    assert!(runtime
        .owned
        .agent_wakes
        .task_ask_held(&cancelled_task.task_id, now));

    // Record the child's prompt settlement timestamp (as local/remote cancellation does).
    runtime
        .owned
        .operational_history_store
        .append_prompt_settlement(
            false,
            session.id(),
            child.id(),
            "cancelled-child-prompt",
            None,
            settled_at_ms,
            "cancelled",
            None,
        )
        .unwrap();

    // Run the finished-task publisher (same entry point used on commit wake and on kernel restart).
    runtime.publish_due_finished_tasks();
    let child_finished = || {
        store
            .agent_inbox(session.id(), parent.id(), 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "child_finished")
            .collect::<Vec<_>>()
    };
    for _ in 0..100 {
        if !child_finished().is_empty() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    let events = child_finished();
    assert_eq!(events.len(), 1, "{events:?}");
    let payload = &events[0].payload;
    assert_eq!(payload["outcome"]["kind"], "cancelled");
    assert_eq!(payload["finished_at_ms"].as_u64(), Some(settled_at_ms));
    let delivered_at_ms = payload["delivered_at_ms"]
        .as_u64()
        .expect("delivered_at_ms recorded");
    let finish_to_inbox_ms = payload["finish_to_inbox_ms"]
        .as_u64()
        .expect("finish_to_inbox_ms recorded");
    assert_eq!(
        finish_to_inbox_ms,
        delivered_at_ms.saturating_sub(settled_at_ms)
    );
    assert!(
        !runtime
            .owned
            .agent_wakes
            .task_ask_held(&cancelled_task.task_id, crate::session::unix_epoch_ms()),
        "publishing the settled cancelled task clears any prior sweep backoff"
    );
}

#[tokio::test]
async fn row777_cancelled_child_waits_for_settlement_guard_before_publisher_notifies_parent() {
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = crate::app::DaemonApp::bootstrap(config).unwrap();
    let (session, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(crate::session::CreateSessionRequest::new(
            "row777-wait-settlement",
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
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let Outcome::Task(child_task) = store
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: child.id().into(),
            prompt: "child-failed-turn".into(),
            run: None,
            now: 1,
        })
        .unwrap()
    else {
        panic!("child task");
    };

    // Hold the settlement guard before committing Cancelled, mirroring provider_prompt_failure_runtime.
    let guard = runtime
        .hold_task_settlement(&child_task.task_id)
        .expect("settlement guard acquired");
    let Outcome::Task(cancelled_task) = store
        .agent_lifecycle(Operation::CancelTask {
            task: child_task.task_id.clone(),
            owner: session.owner_user_id().into(),
            revision: child_task.revision,
        })
        .unwrap()
    else {
        panic!("cancelled child task");
    };

    // While settlement is in flight, the finished-task publisher must NOT race ahead and tell the parent.
    runtime.publish_due_finished_tasks();
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let child_finished = || {
        store
            .agent_inbox(session.id(), parent.id(), 0)
            .unwrap()
            .into_iter()
            .filter(|event| event.kind == "child_finished")
            .collect::<Vec<_>>()
    };
    assert!(
        child_finished().is_empty(),
        "publisher must not notify parent before settlement finishes"
    );

    // Settlement completes with the real failure outcome and drops the guard.
    let failure = crate::provider::TurnOutcome::new(
        crate::provider::TurnOutcomeKind::ProviderCrashed,
        true,
        "Provider CLI exited with status 137.",
    );
    let source = crate::session::PromptQueueItem::new(
        "child-failed-turn",
        "kernel-supervisor",
        child.id(),
        "work",
        crate::session::PromptStatus::Completed,
    );
    runtime
        .finish_failed_agent_task_settlement(Some((cancelled_task, false)), &source, Some(&failure))
        .await
        .unwrap();
    drop(guard);

    let events = child_finished();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0].payload["outcome"]["kind"], "provider_crashed");
    assert_eq!(
        events[0].payload["outcome"]["reason"],
        "Provider CLI exited with status 137."
    );
}
