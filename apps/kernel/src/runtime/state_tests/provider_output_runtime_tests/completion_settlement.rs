use super::*;

mod inbox_recovery;
mod lost_delegates;
mod workflow_claim_release;

#[tokio::test]
async fn a02_native_settlement_never_reacquires_held_provider_lane() {
    use crate::durable_state::agent_lifecycle::{InboxEvent, Operation, Outcome};
    let worktree = crate::test_support::TestWorktree::new("am2-held-settlement-lane");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "am2-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "read actual source",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!()
    };
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Begin {
            owner: "local".into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: prompt.id().into(),
            run: Some(run.id().into()),
            now: 1,
        })
        .unwrap();
    let Outcome::Settled { task, correction } = store
        .agent_lifecycle(Operation::Settle {
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: prompt.id().into(),
            run: run.id().into(),
            has_answer: true,
            cancelled: false,
            now: 2,
        })
        .unwrap()
    else {
        panic!()
    };
    runtime
        .owned
        .complete_local_prompt_without_advance(session.id(), agent.id(), Some(run.id()))
        .unwrap();
    store
        .agent_lifecycle(Operation::Occur(InboxEvent {
            sequence: 0,
            room_id: session.id().into(),
            agent_id: agent.id().into(),
            source_id: "peer".into(),
            occurrence_id: "next-turn".into(),
            kind: "message".into(),
            payload: serde_json::json!({"text":"Review the completed source finding"}),
            urgent: false,
            reply_requested: false,
            state: "pending".into(),
            prompt_id: None,
            target_prompt_id: None,
            provider_run_id: None,
            arrived_at_ms: None,
            attempted_at_ms: None,
            submit_epoch: None,
            resumed_at_ms: None,
        }))
        .unwrap();
    let held = runtime.provider_runtime_lanes.acquire(run.id()).await;
    // Output pumping holds this permit until native settlement returns. Its
    // completion wake must not wait for the same permit on the same stack.
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        runtime.finish_agent_task_settlement(Some((task, correction)), &prompt),
    )
    .await
    .expect("native settlement must release its caller's provider lane before wake dispatch")
    .unwrap();
    drop(held);
}

#[tokio::test]
async fn a02_review_non_structured_delivery_is_accepted_not_escalated() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    let worktree = crate::test_support::TestWorktree::new("am2-non-structured-receipt");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    assert!(!crate::provider::provider_run_uses_structured_prompt_io(
        &run
    ));
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let Outcome::Event(event) = store
        .agent_lifecycle(Operation::Occur({
            // Only an urgent message starts its idle recipient.
            let mut message = occurrence(
                session.id(),
                agent.id(),
                "peer",
                "plain-message",
                "message",
                serde_json::json!({"message":"Review the PTY finding"}),
            );
            message.urgent = true;
            message
        }))
        .unwrap()
    else {
        panic!()
    };
    runtime
        .deliver_agent_inbox(session.id(), agent.id())
        .await
        .unwrap();
    let delivered = store
        .agent_event_for_prompt(
            session.id(),
            agent.id(),
            &format!("agent-event-{}-{}", agent.id(), event.sequence),
        )
        .unwrap()
        .expect("delivery attempt must be recorded");
    // The PTY write is the only receipt this adapter has; an `uncertain`
    // receipt would block every task of the recipient after two minutes.
    // The prompt carried the message text, so the write settles it.
    assert_eq!(delivered.state, "acknowledged");
}

// accam A02-S03: an explicitly stopped agent stays stopped. A later urgent
// message stays pending; it runs once the owner prompts the agent again.
#[tokio::test]
async fn stopped_agent_keeps_messages_pending_until_the_owner_prompts_it() {
    use crate::durable_state::agent_lifecycle::{occurrence, ExecutionState, Operation, Outcome};
    let worktree = crate::test_support::TestWorktree::new("a02-s03-stopped-receiver");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    app.launch_provider(
        crate::provider::LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "claude-code",
            "default",
            "sonnet",
        )
        .with_agent_id(agent.id()),
    )
    .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let turn = |prompt: &str, cancelled: bool| {
        store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: session.id().into(),
                agent: agent.id().into(),
                prompt: prompt.into(),
                run: Some("run".into()),
                now: 1,
            })
            .unwrap();
        let Outcome::Settled { task, .. } = store
            .agent_lifecycle(Operation::Settle {
                room: session.id().into(),
                agent: agent.id().into(),
                prompt: prompt.into(),
                run: "run".into(),
                has_answer: !cancelled,
                cancelled,
                now: 2,
            })
            .unwrap()
        else {
            panic!()
        };
        task
    };
    assert_eq!(turn("stopped-turn", true).state, ExecutionState::Cancelled);
    let mut message = occurrence(
        session.id(),
        agent.id(),
        "peer",
        "urgent-message",
        "message",
        serde_json::json!({"message":"Urgent: rerun the build"}),
    );
    message.urgent = true;
    let Outcome::Event(event) = store.agent_lifecycle(Operation::Occur(message)).unwrap() else {
        panic!()
    };
    let prompt = format!("agent-event-{}-{}", agent.id(), event.sequence);
    runtime
        .deliver_agent_inbox(session.id(), agent.id())
        .await
        .unwrap();
    assert!(
        store
            .agent_event_for_prompt(session.id(), agent.id(), &prompt)
            .unwrap()
            .is_none(),
        "a stopped agent must not run the message"
    );
    assert!(store
        .agent_pending_inbox_recipients()
        .unwrap()
        .contains(&(session.id().to_string(), agent.id().to_string())));
    assert_eq!(turn("owner-prompt", false).state, ExecutionState::Done);
    runtime
        .deliver_agent_inbox(session.id(), agent.id())
        .await
        .unwrap();
    assert_eq!(
        store
            .agent_event_for_prompt(session.id(), agent.id(), &prompt)
            .unwrap()
            .expect("the owner's prompt ends the stop")
            .state,
        "acknowledged"
    );
}

// The owner's Stop of a turn that ended Done with a process still running keeps the agent
// stopped like any other owner Stop: a later message waits for the owner's next prompt.
#[tokio::test]
async fn owner_stop_of_work_a_done_turn_retains_keeps_messages_pending_until_the_owner_prompts() {
    use crate::durable_state::agent_lifecycle::{occurrence, ExecutionState, Operation, Outcome};
    let worktree = crate::test_support::TestWorktree::new("stopped-done-retained-work");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    app.launch_provider(
        crate::provider::LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "claude-code",
            "default",
            "sonnet",
        )
        .with_agent_id(agent.id()),
    )
    .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let begin = |prompt: &str| {
        store
            .agent_lifecycle(Operation::Begin {
                owner: "local".into(),
                room: session.id().into(),
                agent: agent.id().into(),
                prompt: prompt.into(),
                run: Some("run".into()),
                now: 1,
            })
            .unwrap();
    };
    let settle = |prompt: &str| {
        let Outcome::Settled { task, .. } = store
            .agent_lifecycle(Operation::Settle {
                room: session.id().into(),
                agent: agent.id().into(),
                prompt: prompt.into(),
                run: "run".into(),
                has_answer: true,
                cancelled: false,
                now: 2,
            })
            .unwrap()
        else {
            panic!()
        };
        task
    };
    begin("retaining-turn");
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: "local".into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: "retaining-turn".into(),
            run: Some("run".into()),
            id: "long-process".into(),
            kind: "process".into(),
            resource: Some("wake-long".into()),
            now: 1,
        })
        .unwrap();
    let done = settle("retaining-turn");
    assert_eq!(done.state, ExecutionState::Done);
    // A later turn ends while the process runs: the newest task is not the one retaining work.
    begin("intervening-turn");
    assert_eq!(settle("intervening-turn").state, ExecutionState::Done);
    let Outcome::Task(stopped) = store
        .agent_lifecycle(Operation::CancelTask {
            task: done.task_id.clone(),
            owner: "local".into(),
            revision: done.revision,
        })
        .unwrap()
    else {
        panic!()
    };
    assert_eq!(stopped.state, ExecutionState::Done);
    let Outcome::Event(event) = store
        .agent_lifecycle(Operation::Occur({
            // Urgent, so only the owner's Stop keeps it from starting the idle agent.
            let mut message = occurrence(
                session.id(),
                agent.id(),
                "peer",
                "message-after-stop",
                "message",
                serde_json::json!({"message":"Rerun the build"}),
            );
            message.urgent = true;
            message
        }))
        .unwrap()
    else {
        panic!()
    };
    let prompt = format!("agent-event-{}-{}", agent.id(), event.sequence);
    runtime
        .deliver_agent_inbox(session.id(), agent.id())
        .await
        .unwrap();
    assert!(
        store
            .agent_event_for_prompt(session.id(), agent.id(), &prompt)
            .unwrap()
            .is_none(),
        "an agent the owner stopped must not run the message"
    );
    begin("owner-prompt");
    assert_eq!(settle("owner-prompt").state, ExecutionState::Done);
    runtime
        .deliver_agent_inbox(session.id(), agent.id())
        .await
        .unwrap();
    assert_eq!(
        store
            .agent_event_for_prompt(session.id(), agent.id(), &prompt)
            .unwrap()
            .expect("the owner's prompt ends the stop")
            .state,
        "acknowledged",
        "the wake that delivers the message settles it"
    );
}

// MP-08/MP-10/MP-11 #914 round 3: exercise admission, withdrawal and periodic retry.
#[tokio::test]
async fn a02_r3_pre_io_rejection_retries_without_tasks_or_client_notice() {
    use crate::durable_state::agent_lifecycle::{occurrence, Operation, Outcome};
    let worktree = crate::test_support::TestWorktree::new("am2-r3-rejected-message");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree.session_request().with_agent_defaults(
                crate::session::SessionAgentDefaults::new("codex")
                    .with_account_profile("am2-r3-unlinked"),
            ),
        )
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "am2-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let Outcome::Event(e) = store
        .agent_lifecycle(Operation::Occur({
            // Only an urgent message starts its idle recipient.
            let mut message = occurrence(
                session.id(),
                agent.id(),
                "peer",
                "first-message",
                "message",
                serde_json::json!({"message":"Review the rejected launch"}),
            );
            message.urgent = true;
            message
        }))
        .unwrap()
    else {
        panic!()
    };
    // This official Codex profile is unauthenticated in the isolated test home.
    assert!(runtime
        .deliver_agent_inbox(session.id(), agent.id())
        .await
        .is_err());
    assert!(store
        .agent_tasks(Some(session.id()), Some(agent.id()))
        .unwrap()
        .is_empty());
    let rejected = store
        .agent_delivery_front(session.id(), agent.id())
        .unwrap()
        .unwrap();
    assert_eq!(rejected.state, "pending");
    assert_eq!(rejected.sequence, e.sequence);
    let quiet = runtime
        .owned
        .terminal_stream
        .drain_notice_records(session.id(), attachment.id())
        .iter()
        .all(|r| !r.message.contains("not accepted now"));
    // Make provider availability change, with no task rows to drive the retry.
    app.lock()
        .await
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    // #1577: a failed start waits out its backoff; let it be due.
    store.agent_ledger_sql_for_test(&format!(
        "UPDATE agent_inbox_start_failures SET retry_at_ms=1 WHERE sequence={}",
        e.sequence
    ));
    runtime.sweep_agent_lifecycle().await.unwrap();
    runtime.task_work_settled().await;
    let retried = store
        .agent_inbox(session.id(), agent.id(), 0)
        .unwrap()
        .remove(0);
    assert_eq!(
        (retried.state.as_str(), quiet),
        ("acknowledged", true),
        "periodic sweep must retry taskless recipients without a rejection notice"
    );
}

#[tokio::test]
async fn a_taskless_rejected_delivery_settles_without_an_owner_decision() {
    use crate::durable_state::agent_lifecycle::{
        occurrence, Operation, Outcome, DELIVERY_TIMEOUT_MS,
    };
    let worktree = crate::test_support::TestWorktree::new("am2-r3-rejected-timeout");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "am2-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let Outcome::Event(e) = store
        .agent_lifecycle(Operation::Occur(occurrence(
            session.id(),
            agent.id(),
            "peer",
            "timed-out-message",
            "message",
            serde_json::json!({"message":"Review the rejected launch"}),
        )))
        .unwrap()
    else {
        panic!()
    };
    store
        .agent_lifecycle(Operation::Attempt {
            room: session.id().into(),
            agent: agent.id().into(),
            sequence: e.sequence,
            prompt: "refused-prompt".into(),
            target: None,
            run: None,
            now: crate::session::unix_epoch_ms() - DELIVERY_TIMEOUT_MS,
            work: None,
            through: 0,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::Receipt {
            room: session.id().into(),
            agent: agent.id().into(),
            sequence: e.sequence,
            state: "rejected".into(),
            now: crate::session::unix_epoch_ms() - DELIVERY_TIMEOUT_MS,
        })
        .unwrap();
    assert!(store.agent_tasks(None, None).unwrap().is_empty());
    runtime.sweep_agent_lifecycle().await.unwrap();
    let inbox = store.agent_inbox(session.id(), agent.id(), 0).unwrap();
    let receipt = inbox
        .iter()
        .find(|entry| entry.sequence == e.sequence)
        .unwrap();
    assert_eq!(receipt.state, "failed");
    assert!(store.agent_tasks(None, None).unwrap().is_empty());
    assert!(runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap()
        .active_interactions()
        .iter()
        .all(|card| !card.id().starts_with("work-blocked-")));
    assert!(runtime
        .owned
        .terminal_stream
        .drain_notice_records(session.id(), attachment.id())
        .iter()
        .all(|notice| !notice.message.contains("Needs your help.")));
}

// Archive cancels the blocked goal and withdraws its decision; unarchive starts no work.
#[tokio::test]
async fn managed_activity_reaches_zero_only_after_prompt_settlement_is_durable() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-managed");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-managed-activity-settlement",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(run.clone());
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "finish the managed turn",
            Vec::new(),
        )
        .expect("prompt should start")
    else {
        panic!("first prompt should start immediately");
    };

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime.owned.note_prompt_started(run.id());
    assert_eq!(runtime.managed_working_agent_count(), 1);
    let response = "managed response persisted before idle";
    runtime.owned.fan_out_terminal_output(
        session.id(),
        run.id(),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("managed-activity-response".to_string()),
        vec![attachment.id().to_string()],
        response.as_bytes(),
    );
    runtime.owned.record_assistant_message_completion(
        session.id(),
        run.id(),
        vec![attachment.id().to_string()],
        "managed-activity-completion",
        crate::session::unix_epoch_ms(),
    );
    assert_eq!(runtime.managed_working_agent_count(), 1);
    let before_settlement = runtime.managed_activity_change_sequence();

    runtime
        .owned
        .complete_local_prompt_without_advance(session.id(), agent.id(), Some(run.id()))
        .expect("prompt completion should settle")
        .expect("active prompt should complete");

    assert!(runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(session.id(), agent.id(), prompt.id())
        .expect("settlement history should load")
        .is_some());
    assert!(runtime
        .owned
        .operational_history_store
        .load_session_history_entries(session.id(), Some(agent.id()))
        .expect("durable response history should load")
        .iter()
        .any(|entry| entry.text.contains(response)));
    assert_eq!(runtime.managed_working_agent_count(), 0);
    assert!(runtime.managed_activity_change_sequence() > before_settlement);
}

#[test]
fn workflow_completion_failure_and_restart_cases() {
    {
        eprintln!("case: workflow_prompt_completion_append_failure_retains_retry_ownership");
        assert_workflow_completion_failure_and_restart("workflow.runtime.updated", false);
    }
    {
        eprintln!("case: workflow_prompt_state_append_failure_retains_retry_ownership");
        assert_workflow_completion_failure_and_restart("session.prompt_state.updated", false);
    }
    {
        eprintln!("case: codex_workflow_completion_retries_without_replaying_turn_completed");
        assert_workflow_completion_failure_and_restart("workflow.runtime.updated", true);
    }
}

#[test]
fn authoritative_provider_finish_survives_delayed_workflow_completion_retry() {
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test executor should start");
    executor.block_on(assert_workflow_completion_failure_is_retryable(
        "workflow.runtime.updated",
        true,
        true,
        false,
    ));
}

#[test]
fn completion_retry_does_not_backdate_idle_past_another_agents_finish() {
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test executor should start");
    executor.block_on(assert_workflow_completion_failure_is_retryable(
        "workflow.runtime.updated",
        true,
        true,
        true,
    ));
}

fn assert_workflow_completion_failure_and_restart(event_kind: &str, codex: bool) {
    let executor = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test executor should start");
    let (config, session_id, agent_id, _worktree) = executor.block_on(
        assert_workflow_completion_failure_is_retryable(event_kind, codex, false, false),
    );
    // Drop all first-kernel async owners without a shutdown cleanup that could
    // rewrite prompt state and hide a failed composite commit.
    drop(executor);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let restored = loop {
        match DaemonApp::bootstrap(config.clone()) {
            Ok(app) => break app,
            Err(crate::DaemonError::LocalTransport {
                operation: "durable_state.acquire_owner",
                ..
            }) if std::time::Instant::now() < deadline => std::thread::yield_now(),
            Err(error) => panic!("kernel state should restore: {error}"),
        }
    };
    let restored_session = restored
        .sessions()
        .get_session(&session_id)
        .expect("session should restore");
    assert!(
        restored_session
            .active_prompt_for_agent(&agent_id)
            .is_none(),
        "restart must not resurrect the completed provider prompt"
    );
}

fn inert_codex_settlement_run(
    app: &mut DaemonApp,
    session_id: &str,
    agent_id: &str,
    model: &str,
) -> crate::provider::RuntimeProviderRun {
    let request =
        crate::provider::LaunchProviderRequest::new(session_id, "codex", "codex", "default", model)
            .with_agent_id(agent_id);
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-codex-completion-retry",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "test-codex-completion-retry".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("ws://test-codex-completion-retry".to_string()),
        },
    );
    run.mark_running();
    spawn_inert_pty_for_run(app, run.id());
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session_id, Some(run.id().to_string()))
        .expect("active provider run should be set");
    run
}

async fn assert_workflow_completion_failure_is_retryable(
    event_kind: &str,
    codex: bool,
    verify_original_finish: bool,
    intervening_turn: bool,
) -> (
    crate::config::DaemonConfig,
    String,
    String,
    crate::test_support::TestWorktree,
) {
    let worktree = crate::test_support::TestWorktree::new("workflow-settlement-append-retry");
    let config = crate::config::DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let run = if codex {
        inert_codex_settlement_run(&mut app, session.id(), agent.id(), "gpt-5.6")
    } else {
        app.launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch")
    };
    app.update_provider_run_projection(run.clone());
    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("settlement-retry".to_string()))
        .expect("workflow should be created");
    let node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent.id())
        .expect("workflow node should be added");
    app.sessions_mut()
        .set_workflow_node_can_complete_run(session.id(), workflow.id(), node.id(), true)
        .expect("durability fixture should have a final output");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node.id(),
            Some("entry".to_string()),
        )
        .expect("workflow endpoint should be created");
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("finish durably".to_string()),
        )
        .expect("workflow run should be created");
    let node_run_id = workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            workflow_run.id(),
            &node_run_id,
            format!("workflow-ack:{node_run_id}"),
            "finish durably".to_string(),
            None,
            None,
        )
        .expect("workflow turn should prepare");
    app.sessions_mut()
        .start_workflow_node_run(session.id(), workflow_run.id(), &node_run_id)
        .expect("workflow node should start");
    // Keep this drill about completion persistence; missing output now takes
    // the independent bounded-reminder path before completion is attempted.
    app.sessions_mut()
        .submit_workflow_run_final_output(
            session.id(),
            workflow_run.id(),
            &node_run_id,
            crate::session::WorkflowOutputPayload::new("{}", Vec::new()),
            true,
            None,
        )
        .expect("final output should be staged before the append failure");

    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
        agent.id(),
        "finish durably".to_string(),
        crate::session::PromptStatus::Queued,
    )
    .with_workflow_context(workflow_run.id(), &node_run_id);
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("workflow prompt should start")
    else {
        panic!("workflow prompt should start immediately");
    };
    let prompt = app
        .mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(run.id().to_string()),
            run.provider_session_id().map(str::to_string),
        )
        .expect("workflow prompt should be delivered");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());

    let app = Arc::new(Mutex::new(app));
    let _pty_cleanup = codex.then(|| InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: run.id().to_string(),
    });
    let runtime = owned_runtime_state(&app).await;
    if verify_original_finish {
        runtime
            .ensure_managed_activity_tracking("completion-original-finish")
            .expect("activity tracking should activate before runtime mutations");
    }
    runtime
        .owned
        .persist_workflow_runtime_session(session.id(), "completion_failure_test_baseline")
        .expect("running workflow baseline should persist");
    runtime
        .owned
        .session_snapshot(session.id())
        .expect("baseline projection should publish");
    if verify_original_finish {
        assert!(
            !runtime
                .reconcile_provider_run_exit(session.id(), run.id())
                .await
                .expect("provider liveness preflight should succeed"),
            "fixture provider must remain live before authoritative completion"
        );
        let live_session = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        let live_prompt = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&live_session, agent.id())
            .expect("liveness preflight must preserve the active prompt");
        assert_eq!(live_prompt.id(), prompt.id());
        assert!(
            !live_prompt.delivery_pending(),
            "liveness preflight must preserve delivery acknowledgement: {live_prompt:?}"
        );
    }
    let projection_sequence = runtime.owned.session_projection.change_sequence();
    let activity_sequence = runtime.managed_activity_change_sequence();
    let connection = rusqlite::Connection::open(runtime.owned.durable_state_store.path())
        .expect("durable database should open for failure injection");
    connection
        .execute_batch(&format!(
            "CREATE TRIGGER fail_workflow_prompt_completion
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = '{event_kind}'
               AND ('{event_kind}' = 'session.prompt_state.updated'
                 OR json_extract(NEW.payload_json, '$.reason') = 'workflow_prompt_completed')
             BEGIN
               SELECT RAISE(FAIL, 'injected workflow prompt completion failure');
             END;"
        ))
        .expect("workflow completion failure trigger should install");

    let finish_observed_from_ms = crate::session::unix_epoch_ms();
    let error = if verify_original_finish {
        runtime
            .apply_owned_structured_output_batch(
                session.id(),
                run.id(),
                Vec::new(),
                crate::provider::ProviderPromptSignalBatch {
                    prompt_completed: true,
                    ..Default::default()
                },
            )
            .await
            .expect_err(&format!(
                "failed workflow append must reject the actual provider-end batch: prompt={:?}, turn={:?}, run={:?}",
                runtime.owned.prompt_state_owner.active_prompt_for_agent(
                    &runtime.owned.session_store.get_session(session.id()).unwrap(), agent.id()),
                runtime.owned.active_turns.get(run.id()),
                runtime.owned.provider_store.get_run(run.id()),
            ))
    } else {
        runtime
            .settle_owned_provider_prompt(session.id(), run.id(), true, false, !codex)
            .await
            .expect_err("failed workflow append must reject provider settlement")
    };
    let finish_observed_by_ms = crate::session::unix_epoch_ms();
    assert!(
        error
            .to_string()
            .contains("injected workflow prompt completion failure"),
        "{error}"
    );
    let retained = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should remain available");
    let retained_prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&retained, agent.id())
        .expect("failed completion must retain the active prompt");
    assert_eq!(retained_prompt.id(), prompt.id());
    assert_eq!(retained_prompt.status(), prompt.status());
    let durable_prompt_events = runtime
        .owned
        .durable_state_store
        .load_events_by_kind(crate::durable_prompt_state::DURABLE_PROMPT_STATE_EVENT_KIND)
        .expect("durable prompt events should load");
    assert_eq!(
        durable_prompt_events
            .last()
            .expect("delivered prompt should be durable")
            .payload["active_prompt"]["id"],
        prompt.id(),
        "a rejected composite completion must retain its durable prompt ownership"
    );
    assert_eq!(
        retained
            .workflow_run(workflow_run.id())
            .expect("workflow run should remain retryable")
            .node_runs()[0]
            .status(),
        crate::session::WorkflowNodeRunStatus::Running
    );
    assert_eq!(runtime.managed_working_agent_count(), 1);
    assert_eq!(
        runtime.managed_activity_change_sequence(),
        activity_sequence
    );
    assert_eq!(
        runtime.owned.session_projection.change_sequence(),
        projection_sequence,
        "a rejected completion must not publish a terminal projection"
    );
    assert!(runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(session.id(), agent.id(), prompt.id())
        .expect("settlement history should load")
        .is_none());

    connection
        .execute_batch("DROP TRIGGER fail_workflow_prompt_completion;")
        .expect("workflow completion failure trigger should clear");
    if verify_original_finish {
        // Separate the first authoritative end from the later durable commit.
        // This delay is part of the failure scenario, not a provider quiet-time signal.
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
    }
    let intervening_finish = if intervening_turn {
        // A still owns its active turn after the durable completion failed.
        // B starts and finishes through the production activity boundaries;
        // the aggregate stays busy, so no binary transition records B's end.
        runtime.start_active_turn_with_trace_id(
            session.id(),
            "agent-b",
            "prompt-b",
            "provider-run-b",
            "trace-b",
        );
        assert_eq!(runtime.owned.active_turns.snapshot().len(), 2);
        let from = crate::session::unix_epoch_ms();
        runtime.owned.clear_prompt_activity("provider-run-b");
        let through = crate::session::unix_epoch_ms();
        assert_eq!(runtime.owned.active_turns.snapshot().len(), 1);
        assert_eq!(
            runtime
                .managed_activity_report_snapshot()
                .unwrap()
                .1
                .working_agent_count,
            1
        );
        Some((from, through))
    } else {
        None
    };
    let settled = runtime
        .settle_owned_provider_prompt(session.id(), run.id(), !codex, false, !codex)
        .await
        .expect("the retained completion should retry after storage recovery");
    assert!(settled.had_active_prompt);
    assert!(!settled.started_next_prompt);
    assert!(runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &runtime
                .owned
                .session_store
                .get_session(session.id())
                .expect("session should remain available"),
            agent.id(),
        )
        .is_none());
    assert_eq!(runtime.managed_working_agent_count(), 0);
    if verify_original_finish {
        let (_, idle) = runtime
            .managed_activity_report_snapshot()
            .expect("idle must have a durable activity observation");
        assert_eq!(idle.working_agent_count, 0);
        let (finish_from, finish_through) =
            intervening_finish.unwrap_or((finish_observed_from_ms, finish_observed_by_ms));
        assert!(
            (finish_from..=finish_through).contains(&idle.changed_at_ms),
            "idle time {} must retain the authoritative finish observation {}..={}, not the retry commit time",
            idle.changed_at_ms,
            finish_from,
            finish_through,
        );
    }
    assert!(runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(session.id(), agent.id(), prompt.id())
        .expect("settlement history should load")
        .is_some());
    let completion_events = runtime
        .owned
        .durable_state_store
        .load_events_by_kind("workflow.runtime.updated")
        .expect("workflow events should load")
        .into_iter()
        .filter(|event| event.payload["reason"] == "workflow_prompt_completed")
        .count();
    assert_eq!(
        completion_events, 1,
        "completion should commit exactly once"
    );
    drop(connection);
    drop(runtime);
    drop(app);
    (
        config,
        session.id().to_string(),
        agent.id().to_string(),
        worktree,
    )
}

#[tokio::test]
async fn provider_settlement_starts_metaagent_task_queued_behind_completed_turn() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-metaagent");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent = app
        .agents_mut()
        .activate_agent_meta_mode(agent.id(), None)
        .expect("agent should enter Meta mode");
    app.sessions_mut()
        .start_or_update_metaagent_task(session.id(), agent.id(), "first Meta task")
        .expect("first Meta task should start");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-metaagent-settlement-fifo",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "complete the first Meta task",
        Vec::new(),
    )
    .expect("first Meta prompt should start");
    app.sessions_mut()
        .enqueue_metaagent_task(
            session.id(),
            agent.id(),
            attachment.id(),
            "second Meta task",
            Vec::new(),
        )
        .expect("second Meta task should queue");
    app.detach(attachment.id())
        .expect("the submitting browser attachment should be allowed to disappear");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .session_store
        .write()
        .complete_metaagent_task(session.id(), agent.id(), Some("done".to_string()))
        .expect("first Meta task should complete");
    runtime
        .deactivate_meta_mode_for_terminal_task(session.id(), agent.id(), "test completion")
        .await
        .expect("terminal Meta task should deactivate");
    assert!(
        runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("agent should remain available")
            .is_metaagent(),
        "Meta policy must remain loaded while another Meta task is queued"
    );

    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), true, false, true)
        .await
        .expect("provider settlement should complete the active turn");

    let mut second_started = false;
    for _ in 0..50 {
        let snapshot = runtime
            .owned
            .session_store
            .get_session(session.id())
            .expect("session should remain available");
        second_started = snapshot
            .metaagent_task(agent.id())
            .is_some_and(|task| task.task_markdown() == "second Meta task")
            && snapshot.queued_metaagent_tasks().is_empty();
        if second_started {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert!(
        second_started,
        "provider settlement must start the next queued Meta task"
    );
}

#[tokio::test]
async fn duplicate_completion_before_promoted_workflow_dispatch_is_ignored() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-duplicate");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-stale-poll-workflow-promotion",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "direct user prompt",
        Vec::new(),
    )
    .expect("direct prompt should start");
    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("queued-after-user".to_string()))
        .expect("workflow should be created");
    let node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent.id())
        .expect("workflow node should be added");
    app.sessions_mut()
        .set_workflow_node_can_complete_run(session.id(), workflow.id(), node.id(), true)
        .expect("workflow node should complete the run");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node.id(),
            Some("entry".to_string()),
        )
        .expect("workflow endpoint should be created");
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("finish the workflow".to_string()),
        )
        .expect("workflow run should be created");
    let node_run_id = workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            workflow_run.id(),
            &node_run_id,
            format!("workflow-ack:{node_run_id}"),
            "workflow prompt".to_string(),
            None,
            None,
        )
        .expect("workflow turn should be prepared");
    let workflow_prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
        agent.id(),
        "workflow prompt",
        crate::session::PromptStatus::Queued,
    )
    .with_workflow_context(workflow_run.id(), &node_run_id)
    .with_durable_operation("workflow-operation-1", "workflow-fingerprint-1");
    let crate::session::PromptSubmissionOutcome::Queued { .. } = app
        .prompt_owner_submit_prepared_prompt(session.id(), workflow_prompt, false)
        .expect("workflow prompt should queue behind direct prompt")
    else {
        panic!("workflow prompt should remain queued");
    };

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime.owned.note_prompt_started(run.id());
    runtime.owned.mark_prompt_completion_recorded(run.id());
    runtime.owned.note_prompt_settlement_requested(run.id());
    let current_session = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should exist");
    runtime
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&current_session, agent.id())
        .expect("direct prompt should complete");
    let promoted = runtime
        .owned
        .prompt_state_owner
        .activate_next_queued_prompt_for_dispatch(&current_session, agent.id(), None)
        .expect("workflow prompt promotion should succeed")
        .expect("workflow prompt should promote");
    assert_eq!(promoted.workflow_node_run_id(), Some(node_run_id.as_str()));
    assert_eq!(promoted.status(), crate::session::PromptStatus::Dispatching);
    assert_eq!(
        promoted.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Accepted)
    );
    runtime
        .owned
        .prompt_state_owner
        .mark_active_prompt_running(&current_session, agent.id())
        .expect(
            "promoted prompt should be representable as running before provider acknowledgement",
        );
    runtime
        .owned
        .mirror_prompt_owner_agent_state(session.id(), agent.id())
        .expect("running prompt state should persist");
    let promoted = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&current_session, agent.id())
        .expect("promoted workflow prompt should remain active");
    assert_eq!(promoted.status(), crate::session::PromptStatus::Running);
    let promoted_prompt_id = promoted.id().to_string();

    runtime
        .owned
        .structured_output_records
        .mark_poll_enqueued(run.id(), Some(promoted_prompt_id.clone()));
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_output_poll_for_test(
            run.id().to_string(),
            Ok(Some(crate::provider::ProviderPromptSignalBatch {
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "stale-direct-completion".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            })),
        );
    runtime
        .pump_owned_structured_provider_output(session.id(), run.id(), Vec::new())
        .await
        .expect("duplicate completion should be drained before submit acknowledgement");
    tokio::time::sleep(std::time::Duration::from_millis(
        crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 75,
    ))
    .await;
    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), false, false, false)
        .await
        .expect("stale completion must not settle the promoted workflow prompt");

    let session_state = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should exist");
    assert_eq!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session_state, agent.id())
            .map(|prompt| prompt.id().to_string()),
        Some(promoted_prompt_id.clone())
    );
    assert_eq!(
        session_state
            .workflow_run(workflow_run.id())
            .expect("workflow run should exist")
            .node_runs()[0]
            .status(),
        crate::session::WorkflowNodeRunStatus::Ready
    );
    runtime
        .owned
        .workflow_mark_prompt_started(session.id(), &promoted)
        .expect("promoted workflow prompt should enter workflow dispatch");
    let dispatched_session = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("dispatched session should exist");
    assert_eq!(
        dispatched_session
            .workflow_run(workflow_run.id())
            .expect("workflow run should exist")
            .node_runs()[0]
            .turn_envelope()
            .expect("workflow turn envelope should exist")
            .state(),
        crate::session::WorkflowTurnRuntimeState::Dispatched
    );
    runtime
        .owned
        .mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            promoted.id(),
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            Some(run.id().to_string()),
            run.provider_session_id().map(str::to_string),
        )
        .expect("guarded workflow prompt should enter provider dispatch");
    runtime.owned.note_prompt_started(run.id());
    let started_session = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("started session should exist");
    let started_node_run = &started_session
        .workflow_run(workflow_run.id())
        .expect("workflow run should exist")
        .node_runs()[0];
    assert_eq!(
        started_node_run.status(),
        crate::session::WorkflowNodeRunStatus::Running
    );
    assert!(started_node_run.started_at_ms().is_some());
}

#[tokio::test]
async fn provider_settlement_rotates_context_before_promoting_queued_workflow() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-rotation");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "runtime-fresh-queue-client",
            crate::attachment::ClientCapabilityLevel::InteractiveStructured,
        ))
        .expect("client should attach");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("runtime-fresh-queue-agent")
                .with_model("test-model"),
        )
        .expect("workflow agent should be created");
    let stale_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "test-model",
            )
            .with_agent_id(agent.id()),
        )
        .expect("existing provider run should launch");
    let direct_prompt = crate::session::PromptQueueItem::new(
        "runtime-user-before-workflow",
        attachment.id(),
        agent.id(),
        "finish the direct request first",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started {
        prompt: direct_prompt,
    } = app
        .prompt_owner_submit_prepared_prompt(session.id(), direct_prompt, false)
        .expect("direct prompt should start")
    else {
        panic!("direct prompt should start immediately");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        direct_prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(stale_run.id().to_string()),
        stale_run.provider_session_id().map(str::to_string),
    )
    .expect("direct prompt should be delivered");

    let workflow = app
        .sessions_mut()
        .create_workflow(
            session.id(),
            Some("fresh-after-runtime-settlement".to_string()),
        )
        .expect("workflow should be created");
    let node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent.id())
        .expect("workflow node should be created");
    let _endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node.id(),
            Some("entry".to_string()),
        )
        .expect("workflow endpoint should be created");
    let (workflow_run, _, _) = app
        .invoke_workflow_endpoint_and_schedule(
            session.id(),
            workflow.id(),
            "entry",
            Some("run with a fresh provider context".to_string()),
        )
        .expect("workflow run should be admitted behind the direct prompt");
    let workflow_run_id = workflow_run.id().to_string();
    let workflow_node_run_id = workflow_run.node_runs()[0].id().to_string();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let settlement = runtime
        .settle_owned_provider_prompt(session.id(), stale_run.id(), true, false, true)
        .await
        .expect("direct prompt should settle and advance the queued workflow");
    assert!(settlement.had_active_prompt);
    assert!(
        !settlement.started_next_prompt,
        "the queued workflow must not promote onto the stale provider"
    );

    let fresh_run = runtime
        .owned
        .provider_store
        .get_run_for_agent(session.id(), agent.id())
        .expect("fresh workflow provider should replace the stale provider");
    assert_ne!(fresh_run.id(), stale_run.id());
    assert!(fresh_run.workflow_tools_enabled());
    assert_eq!(
        fresh_run.workflow_fresh_context_node_run_id(),
        Some(workflow_node_run_id.as_str())
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(stale_run.id())
            .expect("stale provider should remain auditable")
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    let active = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &runtime
                .owned
                .session_store
                .get_session(session.id())
                .expect("session should resolve"),
            agent.id(),
        )
        .expect("queued workflow should promote after provider rotation");
    assert_eq!(active.workflow_run_id(), Some(workflow_run_id.as_str()));
}

#[tokio::test]
async fn provider_completed_signal_settles_matching_active_prompt_after_quiet_interval() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-quiet");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "status\n",
        Vec::new(),
    )
    .expect("prompt should start");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let in_flight_tool = runtime.owned.runtime_tool_call_activity.begin(
        [run.id().to_string()],
        runtime.owned.provider_output_deadlines.clone(),
    );
    let first_settlement = runtime
        .settle_owned_provider_prompt(session.id(), run.id(), true, false, false)
        .await
        .expect("provider completion signal should be accepted");
    assert!(first_settlement.had_active_prompt);
    assert!(!first_settlement.started_next_prompt);
    assert!(runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should exist")
        .active_prompt_for_agent(agent.id())
        .is_some());

    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    let blocked = runtime
        .settle_owned_provider_prompt(session.id(), run.id(), false, false, false)
        .await
        .expect("in-flight MCP request must not settle its originating prompt");
    assert!(blocked.had_active_prompt);
    assert!(runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should exist")
        .active_prompt_for_agent(agent.id())
        .is_some());
    drop(in_flight_tool);
    assert!(runtime.owned.provider_output_deadlines.contains(run.id()));
    let settled = runtime
        .settle_owned_provider_prompt(session.id(), run.id(), false, false, false)
        .await
        .expect("quiet completion follow-up should settle");
    assert!(settled.had_active_prompt);
    assert!(!settled.started_next_prompt);
    assert!(runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should exist")
        .active_prompt_for_agent(agent.id())
        .is_none());
    let settlement_events = runtime
        .owned
        .operational_history_store
        .load_session_events_for_agent_sequence_range(session.id(), agent.id(), 0, i64::MAX as u64)
        .expect("operational prompt history should load");
    let settlement = settlement_events
        .iter()
        .find(|event| {
            event
                .metadata
                .contains_key(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)
        })
        .expect("authoritative prompt settlement should be persisted");
    assert_eq!(settlement.prompt_id.as_deref(), Some("prompt-1"));
    assert_eq!(settlement.content, None, "settlement marker stays hidden");
}

#[tokio::test]
async fn stopped_sender_cannot_finish_an_already_admitted_agent_message() {
    let worktree = crate::test_support::TestWorktree::new("agent-message-stop-race");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, sender) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let recipient = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(crate::agent::CreateAgentRequest::new(
            session.id(),
            "dev-stub",
        ))
        .expect("recipient should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-stop-race",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("sender should attach");
    let sender_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "sender-model",
            )
            .with_agent_id(sender.id()),
        )
        .expect("sender run should launch");
    app.update_provider_run_projection(sender_run.clone());
    let recipient_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "recipient-model",
            )
            .with_agent_id(recipient.id()),
        )
        .expect("recipient run should launch");
    app.update_provider_run_projection(recipient_run);
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(sender.id()),
            "sender task",
            Vec::new(),
        )
        .expect("sender prompt should start")
    else {
        panic!("sender prompt must start immediately");
    };
    let origin_prompt_id = prompt.id().to_string();
    let auth_token = sender_run
        .runtime_mcp_auth_token()
        .expect("sender should have MCP auth")
        .to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let idempotency_gate = runtime.owned.agent_message_idempotency.lock().await;
    let runtime_for_call = runtime.clone();
    let recipient_id = recipient.id().to_string();
    let call = tokio::spawn(async move {
        runtime_for_call
            .dispatch_authenticated_runtime_tool_call(
                &auth_token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({
                    "agent": recipient_id,
                    "message": "must not arrive after stop",
                    "origin_prompt_id": origin_prompt_id,
                    "idempotency_key": "stop-race",
                }),
            )
            .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while runtime
            .owned
            .runtime_tool_call_activity
            .active_count(sender_run.id())
            == 0
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("runtime MCP handler should be in flight");

    runtime
        .settle_owned_provider_prompt(session.id(), sender_run.id(), false, false, true)
        .await
        .expect("forced sender settlement should complete");
    drop(idempotency_gate);
    let result = call
        .await
        .expect("MCP handler should finish")
        .expect("MCP transport should respond");
    assert!(
        !result.ok,
        "stopped sender must not deliver: {:?}",
        result.payload
    );
    let snapshot = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should remain");
    assert!(snapshot.active_prompt_for_agent(recipient.id()).is_none());
    assert!(snapshot
        .queued_prompts_for_agent(recipient.id())
        .is_none_or(|queued| queued.is_empty()));
}

#[tokio::test]
async fn detached_session_completes_active_and_two_queued_prompts_without_transient_backlog() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-detached");
    let owner_user_id = "user-detached-queue";
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request().with_owner_user_id(owner_user_id))
        .expect("session should be created");
    let agent = app
        .agents_mut()
        .activate_agent_meta_mode(agent.id(), None)
        .expect("agent should enter Meta mode");
    let source_client_id = format!("metaagent:{}:detached-queue", agent.id());
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::for_user(
            session.id(),
            &source_client_id,
            crate::attachment::ClientCapabilityLevel::FullTerminal,
            owner_user_id,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(run.clone());

    for prompt in [
        "first detached turn",
        "second detached turn",
        "third detached turn",
    ] {
        app.submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            prompt,
            Vec::new(),
        )
        .expect("prompt should be admitted");
    }
    app.detach(attachment.id())
        .expect("the only terminal should detach while prompts remain queued");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    assert!(runtime
        .owned
        .attachment_store
        .list_session_attachment_ids(session.id())
        .is_empty());

    for (index, expected_prompt) in [
        "first detached turn",
        "second detached turn",
        "third detached turn",
    ]
    .into_iter()
    .enumerate()
    {
        let current = runtime
            .owned
            .session_store
            .get_session(session.id())
            .expect("session should remain available");
        let active = current
            .active_prompt_for_agent(agent.id())
            .expect("the next detached prompt should be active");
        assert_eq!(active.prompt(), expected_prompt);
        assert_eq!(active.source_attachment_id(), attachment.id());
        assert_eq!(active.source_client_id(), Some(source_client_id.as_str()));
        assert_eq!(active.source_user_id(), Some(owner_user_id));
        let (resolved_client_id, resolved_user_id) = runtime
            .owned
            .active_prompt_source_attribution(session.id(), agent.id())
            .expect("structured dispatch attribution should resolve without a live attachment");
        assert_eq!(
            resolved_client_id.as_deref(),
            Some(source_client_id.as_str())
        );
        assert_eq!(resolved_user_id.as_deref(), Some(owner_user_id));
        assert_eq!(resolved_user_id.as_deref(), Some(agent.owner_user_id()));
        assert_eq!(
            crate::prompt_assembly::provider_turn_mode_for_prompt(
                agent.id(),
                agent.is_metaagent(),
                resolved_client_id.as_deref(),
                "",
            ),
            crate::prompt_assembly::PromptAssemblyMode::MetaagentProviderTurn,
            "detached structured dispatch should retain the original client mode",
        );

        let response_text = format!("completed {expected_prompt}");
        runtime.owned.fan_out_terminal_output(
            session.id(),
            run.id(),
            crate::terminal::TerminalOutputKind::ProviderOutput,
            Some(format!("detached-response-{index}")),
            Vec::new(),
            response_text.as_bytes(),
        );
        runtime.owned.record_assistant_message_completion(
            session.id(),
            run.id(),
            Vec::new(),
            &format!("detached-message-{index}"),
            crate::session::unix_epoch_ms(),
        );
        assert!(
            runtime.owned.terminal_stream.output_records().is_empty(),
            "zero-recipient terminal output must not accumulate transient records",
        );
        assert_eq!(
            runtime
                .owned
                .terminal_stream
                .health_store()
                .snapshot()
                .pending_completion_records,
            0,
            "zero-recipient assistant completions must not accumulate transient records",
        );

        let settled = runtime
            .settle_owned_provider_prompt(session.id(), run.id(), true, false, true)
            .await
            .expect("detached provider completion should settle and advance the queue");
        assert!(settled.had_active_prompt);
        assert_eq!(settled.started_next_prompt, index < 2);
    }

    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let session_is_idle = runtime
                .owned
                .session_store
                .get_session(session.id())
                .expect("detached session should remain")
                .active_provider_run_id()
                .is_none();
            let provider_is_parked = runtime
                .owned
                .provider_store
                .get_run(run.id())
                .expect("detached provider run should remain")
                .state()
                == crate::provider::ProviderRunState::Parked;
            if session_is_idle && provider_is_parked {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("completed detached provider should park");

    let completed = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("completed detached session should remain available");
    assert!(completed.active_prompt_for_agent(agent.id()).is_none());
    assert!(completed
        .queued_prompts_for_agent(agent.id())
        .is_none_or(|queued| queued.is_empty()));
    assert!(runtime.owned.terminal_stream.output_records().is_empty());
    assert_eq!(
        runtime
            .owned
            .terminal_stream
            .health_store()
            .snapshot()
            .pending_completion_records,
        0,
    );
    let history = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(session.id(), Some(agent.id()))
        .expect("durable detached history should load");
    for prompt in [
        "first detached turn",
        "second detached turn",
        "third detached turn",
    ] {
        assert!(
            history.iter().any(|entry| entry.text.contains(prompt)),
            "durable history should contain `{prompt}`",
        );
    }
    for (index, response) in [
        "completed first detached turn",
        "completed second detached turn",
        "completed third detached turn",
    ]
    .into_iter()
    .enumerate()
    {
        let entry = history
            .iter()
            .find(|entry| entry.merge_key.as_deref() == Some(&format!("detached-response-{index}")))
            .expect("detached agent response should be recoverable from durable history");
        assert_eq!(entry.text, response);
        assert_eq!(entry.source_attachment_id.as_deref(), Some(attachment.id()));
    }
}

#[tokio::test]
async fn failed_prompt_dispatch_persists_terminal_prompt_settlement() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-dispatch-failure");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-dispatch-failure-settlement",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "prompt whose delivery will fail\n",
        Vec::new(),
    )
    .expect("prompt should start");
    let prompt_id = app
        .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
        .expect("active prompt should load")
        .expect("prompt should be active")
        .id()
        .to_string();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let dispatch = crate::app::KernelPromptDispatch {
        session_id: session.id().to_string(),
        provider_run_id: run.id().to_string(),
        agent_id: agent.id().to_string(),
        prompt_id: prompt_id.clone(),
        target_active_prompt_id: None,
        source_attachment_id: attachment.id().to_string(),
        prompt: "prompt whose delivery will fail\n".to_string(),
        hidden_system_context: String::new(),
        attachments: Vec::new(),
        prompt_origin: crate::session::PromptOrigin::Chariox,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        steering: false,
    };
    let result = runtime
        .fail_prompt_dispatch(
            dispatch,
            crate::error::DaemonError::LocalTransport {
                operation: "test prompt dispatch",
                message: "provider did not acknowledge".to_string(),
            },
        )
        .await;
    assert!(result.is_err(), "dispatch failure should remain observable");
    assert!(runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should exist")
        .active_prompt_for_agent(agent.id())
        .is_none());

    let events = runtime
        .owned
        .operational_history_store
        .load_session_events_for_agent_sequence_range(session.id(), agent.id(), 0, i64::MAX as u64)
        .expect("operational prompt history should load");
    let settlement = events
        .iter()
        .find(|event| {
            event.prompt_id.as_deref() == Some(prompt_id.as_str())
                && event
                    .metadata
                    .contains_key(crate::history::PROMPT_SETTLED_AT_MS_METADATA_KEY)
        })
        .expect("failed dispatch should persist a terminal settlement marker");
    assert_eq!(
        settlement
            .metadata
            .get(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
            .and_then(serde_json::Value::as_str),
        Some("cancelled")
    );
}

#[tokio::test]
async fn failed_prompt_dispatch_advances_the_next_queued_prompt() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-dispatch-queue");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-dispatch-failure-queue-advance",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "first prompt whose delivery will fail\n",
        Vec::new(),
    )
    .expect("first prompt should start");
    let first_prompt = app
        .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
        .expect("active prompt should load")
        .expect("first prompt should be active");
    let queued = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "second prompt should advance\n",
            Vec::new(),
        )
        .expect("second prompt should queue");
    let queued_prompt_id = match queued {
        crate::session::PromptSubmissionOutcome::Queued { prompt } => prompt.id().to_string(),
        other => panic!("expected queued prompt, got {other:?}"),
    };

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let dispatch = crate::app::KernelPromptDispatch {
        session_id: session.id().to_string(),
        provider_run_id: run.id().to_string(),
        agent_id: agent.id().to_string(),
        prompt_id: first_prompt.id().to_string(),
        target_active_prompt_id: None,
        source_attachment_id: attachment.id().to_string(),
        prompt: first_prompt.prompt().to_string(),
        hidden_system_context: String::new(),
        attachments: Vec::new(),
        prompt_origin: crate::session::PromptOrigin::Chariox,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        steering: false,
    };
    let result = runtime
        .fail_prompt_dispatch(
            dispatch,
            crate::error::DaemonError::LocalTransport {
                operation: "test queued prompt dispatch",
                message: "provider did not acknowledge".to_string(),
            },
        )
        .await;
    assert!(
        result.is_err(),
        "original dispatch failure should remain observable"
    );

    let projected = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should exist");
    let active = projected
        .active_prompt_for_agent(agent.id())
        .expect("queued prompt should become active");
    assert_eq!(active.id(), queued_prompt_id);
    assert_eq!(active.pending_prompt_id(), None);
    assert_eq!(active.prompt(), "second prompt should advance\n");
    assert!(projected
        .queued_prompts_for_agent(agent.id())
        .is_none_or(|queued| queued.is_empty()));
}

#[tokio::test]
async fn provider_completion_signal_preserves_external_active_prompt_and_queue() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-external");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-external-settlement",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(run.clone());
    let (external_prompt_id, queued_prompt_id) =
        sync_external_active_prompt_and_queue_chariox_prompt(
            &mut app,
            session.id(),
            attachment.id(),
            agent.id(),
        );

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let settlement = runtime
        .settle_owned_provider_prompt(session.id(), run.id(), true, false, false)
        .await
        .expect("provider completion signal should be accepted");
    assert!(!settlement.had_active_prompt);
    assert!(!settlement.started_next_prompt);
    assert_external_active_prompt_and_queued_chariox_prompt(
        &runtime,
        session.id(),
        agent.id(),
        &external_prompt_id,
        &queued_prompt_id,
    );
}

#[tokio::test]
async fn provider_terminal_failure_preserves_external_active_prompt_and_queue() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-external-failure");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-external-terminal-failure",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "codex",
        "codex",
        "default",
        "gpt-5.3-codex-spark",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-external-terminal-failure",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "test-codex".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("test-codex-runtime".to_string()),
        },
    );
    run.mark_running();
    spawn_inert_pty_for_run(&mut app, run.id());
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());
    let (external_prompt_id, queued_prompt_id) =
        sync_external_active_prompt_and_queue_chariox_prompt(
            &mut app,
            session.id(),
            attachment.id(),
            agent.id(),
        );

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch {
                terminal_failure: Some("external provider stderr".to_string()),
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("terminal failure batch should be accepted");
    assert_external_active_prompt_and_queued_chariox_prompt(
        &runtime,
        session.id(),
        agent.id(),
        &external_prompt_id,
        &queued_prompt_id,
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .expect("external provider run should remain available")
            .state(),
        crate::provider::ProviderRunState::Running,
        "observed external prompt failures must not mutate provider-owned lifecycle state"
    );
}

#[tokio::test]
async fn provider_completion_with_output_waits_for_a_quiet_poll_before_settling() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-drain");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-completion-drain",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "status\n",
        Vec::new(),
    )
    .expect("prompt should start");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let records = runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("assistant-final".to_string()),
                    bytes: b"final output".to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "assistant-final".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("completion batch with output should be accepted");
    assert_eq!(records.len(), 1);

    let streaming_session = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(
        streaming_session
            .active_prompt_for_agent(agent.id())
            .is_some(),
        "a completion signal cannot settle while provider output is still arriving"
    );

    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch::default(),
        )
        .await
        .expect("immediate quiet follow-up batch should be accepted");
    let still_draining_session = runtime
        .owned
        .session_snapshot(session.id())
        .expect("draining session snapshot should exist");
    assert!(still_draining_session
        .active_prompt_for_agent(agent.id())
        .is_some());

    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch::default(),
        )
        .await
        .expect("quiet follow-up after the drain interval should settle completion");
    let settled_session = runtime
        .owned
        .session_snapshot(session.id())
        .expect("settled session snapshot should exist");
    assert!(settled_session
        .active_prompt_for_agent(agent.id())
        .is_none());
}

#[tokio::test]
async fn provider_output_records_carry_active_external_prompt_origin() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-external-origin");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-external-origin",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(run.clone());
    sync_external_active_prompt_and_queue_chariox_prompt(
        &mut app,
        session.id(),
        attachment.id(),
        agent.id(),
    );

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let records = runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("external-output".to_string()),
                    bytes: b"external output".to_vec(),
                }],
                prompt_completed: false,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("external active output batch should be accepted");

    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].prompt_origin,
        Some(crate::session::PromptOrigin::External)
    );
    assert_eq!(
        records[0].source_attachment_id.as_deref(),
        Some("external:claude")
    );

    // Streaming delivery precedes writer acknowledgement; check persisted
    // attribution after the same ordered barrier used by turn settlement.
    runtime.flush_provider_history(run.id()).await.unwrap();
    let history_entries = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(session.id(), Some(agent.id()))
        .expect("canonical operational history should load");
    let output_entry = history_entries
        .iter()
        .find(|entry| entry.merge_key.as_deref() == Some("external-output"))
        .expect("structured output should be persisted as history");
    assert_eq!(
        output_entry.prompt_origin,
        Some(crate::session::PromptOrigin::External)
    );
    assert_eq!(
        output_entry.source_attachment_id.as_deref(),
        Some("external:claude")
    );
}

fn spawn_shared_worktree_agent(
    app: &mut DaemonApp,
    session_id: &str,
    alias: &str,
    worktree_path: &std::path::Path,
) -> String {
    crate::app::KernelSessionService::new(app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session_id, "dev-stub")
                .with_alias(alias)
                .with_model("test-model")
                .with_worktree(worktree_path.to_string_lossy().into_owned()),
        )
        .expect("shared-worktree agent should spawn")
        .id()
        .to_string()
}

fn invoke_single_node_workflow(
    app: &mut DaemonApp,
    session_id: &str,
    alias: &str,
    agent_id: &str,
) -> (crate::session::WorkflowRun, String) {
    let workflow = app
        .sessions_mut()
        .create_workflow(session_id, Some(alias.to_string()))
        .expect("workflow should be created");
    app.sessions_mut()
        .set_workflow_flush_agent_context_before_run(session_id, workflow.id(), false)
        .expect("workflow flush context should update");
    let node = app
        .sessions_mut()
        .add_workflow_node(session_id, workflow.id(), agent_id)
        .expect("workflow node should be added");
    app.sessions_mut()
        .create_workflow_endpoint(
            session_id,
            workflow.id(),
            node.id(),
            Some("entry".to_string()),
        )
        .expect("workflow endpoint should be created");
    let (run, _, _) = app
        .invoke_workflow_endpoint_and_schedule(
            session_id,
            workflow.id(),
            "entry",
            Some("run".to_string()),
        )
        .expect("workflow run should be created and scheduled");
    let node_run_id = run
        .node_runs()
        .first()
        .expect("workflow run should contain its entry node")
        .id()
        .to_string();
    (run, node_run_id)
}

// MP-08 / MP-10 / MP-11: a prompt (for example a completion check) that waited behind another turn
// is admitted without a run; promotion must bind the run that carries it, or the check's private
// result is dropped and its verdict is lost.
#[tokio::test]
async fn promoted_queued_prompt_binds_its_task_to_the_provider_run() {
    use crate::durable_state::agent_lifecycle::Operation;
    let worktree = crate::test_support::TestWorktree::new("promotion-binds-task-run");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "promotion-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "slow-structured",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(run.clone());
    for prompt in ["active turn", "queued turn"] {
        app.submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            prompt,
            Vec::new(),
        )
        .expect("prompt should be admitted");
    }
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let queued = runtime
        .owned
        .prompt_state_owner
        .peek_next_queued_prompt(
            &runtime
                .owned
                .session_store
                .get_session(session.id())
                .unwrap(),
            agent.id(),
        )
        .expect("the second prompt should be queued");
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: queued.id().into(),
            run: None,
            now: crate::session::unix_epoch_ms(),
        })
        .expect("the queued prompt is admitted without a run");

    settle_and_promote_next_queued_prompt(&runtime, session.id(), agent.id(), run.id()).await;

    let task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(session.id()), Some(agent.id()))
        .unwrap()
        .into_iter()
        .find(|task| task.prompt_id == queued.id())
        .expect("the promoted prompt keeps its task");
    assert_eq!(task.provider_run_id.as_deref(), Some(run.id()));
}

async fn settle_and_promote_next_queued_prompt(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    _provider_run_id: &str,
) -> crate::session::PromptCompletion {
    let expected_active = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(
            &runtime
                .owned
                .session_store
                .get_session(session_id)
                .expect("session should exist"),
            agent_id,
        )
        .expect("active prompt should exist before promotion");
    let next = runtime
        .owned
        .prompt_state_owner
        .peek_next_queued_prompt(
            &runtime
                .owned
                .session_store
                .get_session(session_id)
                .expect("session should exist"),
            agent_id,
        )
        .expect("next queued prompt should exist");
    let completion = runtime
        .owned
        .complete_local_prompt_with_queued_advance_if_matches(
            session_id,
            agent_id,
            None,
            &next,
            Some(expected_active.id()),
        )
        .expect("claim-aware completion should succeed")
        .expect("completion should match the active prompt");
    completion.completion
}

#[tokio::test]
async fn failed_workflow_dispatch_retries_a_node_blocked_on_its_released_claim() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-blocked-retry");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let holder =
        spawn_shared_worktree_agent(&mut app, session.id(), "failed-holder", worktree.path());
    let worker =
        spawn_shared_worktree_agent(&mut app, session.id(), "blocked-worker", worktree.path());

    let (holder_run, holder_node) =
        invoke_single_node_workflow(&mut app, session.id(), "wf-failed-holder", &holder);
    let holder_provider_run = app
        .providers()
        .get_run_for_agent(session.id(), &holder)
        .expect("holder provider run should exist");
    let holder_prompt = app
        .prompt_owner_active_prompt_for_agent(session.id(), &holder)
        .expect("holder prompt state should load")
        .expect("holder workflow prompt should be active");
    let (blocked_run, blocked_node) =
        invoke_single_node_workflow(&mut app, session.id(), "wf-blocked-worker", &worker);
    assert_eq!(
        app.sessions()
            .resolve_workflow_run_ref(session.id(), blocked_run.id())
            .expect("blocked run should resolve")
            .node_runs()
            .first()
            .expect("blocked run should have an entry node")
            .status(),
        crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim,
    );

    let dispatch = crate::app::KernelPromptDispatch {
        session_id: session.id().to_string(),
        provider_run_id: holder_provider_run.id().to_string(),
        agent_id: holder.clone(),
        prompt_id: holder_prompt.id().to_string(),
        target_active_prompt_id: None,
        source_attachment_id: holder_prompt.source_attachment_id().to_string(),
        prompt: holder_prompt.prompt().to_string(),
        hidden_system_context: holder_prompt.hidden_system_context().to_string(),
        attachments: Vec::new(),
        prompt_origin: crate::session::PromptOrigin::Chariox,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        steering: false,
    };
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    let result = runtime
        .fail_prompt_dispatch(
            dispatch,
            crate::error::DaemonError::LocalTransport {
                operation: "test failed workflow dispatch",
                message: "provider did not acknowledge".to_string(),
            },
        )
        .await;
    assert!(result.is_err(), "dispatch failure should remain observable");

    let projected = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should still exist");
    let retried = projected
        .workflow_run(blocked_run.id())
        .expect("blocked run should remain in the hot session");
    assert_eq!(
        retried
            .node_runs()
            .iter()
            .find(|node| node.id() == blocked_node)
            .expect("blocked node should resolve")
            .status(),
        crate::session::WorkflowNodeRunStatus::Running,
        "asynchronous failure settlement must retry the node after releasing the claim",
    );
    let holder_claim_id =
        runtime
            .owned
            .workflow_dispatch_claim_id(session.id(), holder_run.id(), &holder_node);
    assert!(
        !runtime
            .owned
            .prompt_workspace_claims
            .contains(&holder_claim_id),
        "failed holder claim must be removed",
    );
}

#[tokio::test]
async fn failed_workflow_turn_retries_queued_work_after_provider_replacement_in_fifo_order() {
    let worktree =
        crate::test_support::TestWorktree::new("output-settlement-workflow-failure-fifo");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let worker = spawn_shared_worktree_agent(&mut app, session.id(), "worker", worktree.path());
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-workflow-failure-fifo",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let (failed_workflow_run, failed_node) =
        invoke_single_node_workflow(&mut app, session.id(), "wf-failed", &worker);
    let failed_prompt = app
        .prompt_owner_active_prompt_for_agent(session.id(), &worker)
        .expect("failed workflow prompt state should load")
        .expect("failed workflow prompt should be active");
    assert_eq!(
        failed_prompt.workflow_run_id(),
        Some(failed_workflow_run.id())
    );
    // MP-08/MP-10: the workflow prepares its own provider configuration.
    // Inject failure into its actual run, rather than an earlier launch.
    let failed_provider_run = app
        .providers()
        .get_run_for_agent(session.id(), &worker)
        .expect("workflow provider run should exist");

    let crate::session::PromptSubmissionOutcome::Queued {
        prompt: first_queued_user_prompt,
    } = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(&worker),
            "first queued user turn\n",
            Vec::new(),
        )
        .expect("first user prompt should queue behind the workflow turn")
    else {
        panic!("first user prompt should queue behind the active workflow turn");
    };
    let (queued_workflow_run, queued_node) =
        invoke_single_node_workflow(&mut app, session.id(), "wf-next", &worker);
    let before_failure = app
        .sessions()
        .get_session(session.id())
        .expect("session should resolve");
    let queued_workflow_invocation_prompt = queued_workflow_run
        .invocation_prompt()
        .expect("queued workflow run should retain its endpoint prompt")
        .to_string();
    assert_eq!(queued_workflow_invocation_prompt, "run");
    let rendered_workflow_turn_prompt = before_failure
        .workflow_run(queued_workflow_run.id())
        .expect("queued workflow run should exist")
        .node_runs()
        .iter()
        .find(|node| node.id() == queued_node)
        .and_then(|node| node.turn_envelope())
        .and_then(|envelope| envelope.rendered_prompt())
        .expect("blocked workflow node should retain its queued prompt text")
        .to_string();
    assert!(rendered_workflow_turn_prompt.contains(&format!(
        "<endpoint-prompt>\n{queued_workflow_invocation_prompt}\n</endpoint-prompt>"
    )));
    assert!(matches!(
        before_failure
            .workflow_run(queued_workflow_run.id())
            .expect("queued workflow run should exist")
            .node_runs()
            .iter()
            .find(|node| node.id() == queued_node)
            .map(|node| node.status()),
        Some(crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim),
    ));

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .fail_owned_provider_prompt(
            session.id(),
            failed_provider_run.id(),
            "provider produced no output before timeout",
            false,
        )
        .await
        .expect("failed workflow turn should settle and retry eligible work");

    let replacement_provider_run = runtime
        .owned
        .provider_store
        .get_run_for_agent(session.id(), &worker)
        .expect("replacement provider run should be available");
    assert_ne!(replacement_provider_run.id(), failed_provider_run.id());
    assert_eq!(
        replacement_provider_run.state(),
        crate::provider::ProviderRunState::Running
    );
    let failed_claim_id = runtime.owned.workflow_dispatch_claim_id(
        session.id(),
        failed_workflow_run.id(),
        &failed_node,
    );
    let queued_claim_id = runtime.owned.workflow_dispatch_claim_id(
        session.id(),
        queued_workflow_run.id(),
        &queued_node,
    );
    assert!(
        !runtime
            .owned
            .prompt_workspace_claims
            .contains(&failed_claim_id),
        "the failed workflow must release its workspace claim"
    );
    assert!(
        !runtime
            .owned
            .prompt_workspace_claims
            .contains(&queued_claim_id),
        "a queued workflow prompt must not retain a workspace claim"
    );

    let recovered_session = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should exist");
    let recovered_user_prompt = recovered_session
        .active_prompt_for_agent(&worker)
        .expect("first queued user prompt should be active");
    // Promotion replaces the temporary pending ID with the canonical active prompt ID.
    assert_eq!(
        recovered_user_prompt.prompt(),
        first_queued_user_prompt.prompt()
    );
    assert_eq!(
        recovered_user_prompt.target_agent_id(),
        first_queued_user_prompt.target_agent_id()
    );
    assert_eq!(
        recovered_user_prompt.source_attachment_id(),
        first_queued_user_prompt.source_attachment_id()
    );
    assert_eq!(recovered_user_prompt.workflow_run_id(), None);
    assert_eq!(recovered_user_prompt.workflow_node_run_id(), None);
    let (_, worker_queue) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&recovered_session, &worker);
    assert_eq!(worker_queue.len(), 1);
    assert_eq!(
        worker_queue[0].workflow_run_id(),
        Some(queued_workflow_run.id())
    );
    assert_eq!(
        worker_queue[0].workflow_node_run_id(),
        Some(queued_node.as_str())
    );
    assert_eq!(
        worker_queue[0].prompt(),
        queued_workflow_invocation_prompt,
        "the provider queue retains the visible endpoint prompt, not the full node envelope"
    );
    let queued_workflow_hidden_context = worker_queue[0].hidden_system_context().to_string();
    assert!(queued_workflow_hidden_context.contains("<workflow-runtime-instructions>"));
    assert_eq!(
        worker_queue
            .iter()
            .filter(|prompt| prompt.workflow_run_id() == Some(queued_workflow_run.id()))
            .count(),
        1,
        "the recovered workflow prompt must be queued exactly once"
    );

    let settlement = runtime
        .settle_owned_provider_prompt(
            session.id(),
            replacement_provider_run.id(),
            true,
            false,
            true,
        )
        .await
        .expect("the older user turn should settle through provider runtime");
    assert!(settlement.had_active_prompt);

    let mut final_session = None;
    for _ in 0..50 {
        let session_snapshot = runtime
            .owned
            .session_store
            .get_session(session.id())
            .expect("session should exist");
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session_snapshot, &worker);
        let node_running = session_snapshot
            .workflow_run(queued_workflow_run.id())
            .and_then(|run| run.node_runs().iter().find(|node| node.id() == queued_node))
            .is_some_and(|node| node.status() == crate::session::WorkflowNodeRunStatus::Running);
        let (_, queued) = runtime
            .owned
            .prompt_state_owner
            .state_parts(&session_snapshot, &worker);
        let workflow_prompt_delivered = active.as_ref().is_some_and(|prompt| {
            prompt.workflow_run_id() == Some(queued_workflow_run.id())
                && prompt.workflow_node_run_id() == Some(queued_node.as_str())
                && !prompt.delivery_pending()
        });
        if workflow_prompt_delivered && node_running && queued.is_empty() {
            final_session = Some(session_snapshot);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let final_session = final_session
        .expect("provider settlement should dispatch the queued workflow exactly once");
    let final_active = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&final_session, &worker)
        .expect("recovered workflow prompt should be active");
    assert!(
        !final_active.delivery_pending(),
        "the recovered workflow prompt should be acknowledged by its provider"
    );
    assert_eq!(
        final_active.workflow_run_id(),
        Some(queued_workflow_run.id())
    );
    assert_eq!(
        final_active.workflow_node_run_id(),
        Some(queued_node.as_str())
    );
    assert_eq!(final_active.prompt(), queued_workflow_invocation_prompt);
    assert_eq!(
        final_active.hidden_system_context(),
        queued_workflow_hidden_context
    );
    let (_, final_queue) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&final_session, &worker);
    assert!(final_queue.is_empty());
    let recovered_node = final_session
        .workflow_run(queued_workflow_run.id())
        .expect("recovered workflow run should preserve its identity")
        .node_runs()
        .iter()
        .find(|node| node.id() == queued_node)
        .expect("recovered workflow node should preserve its identity");
    assert_eq!(
        recovered_node.status(),
        crate::session::WorkflowNodeRunStatus::Running
    );
    assert_eq!(
        recovered_node
            .turn_envelope()
            .expect("recovered workflow turn should be dispatched")
            .state(),
        crate::session::WorkflowTurnRuntimeState::Dispatched
    );
}

#[tokio::test]
async fn blocked_claim_retry_queued_behind_work_advances_in_fifo_order() {
    let worktree = crate::test_support::TestWorktree::new("output-settlement-blocked-fifo");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let holder = spawn_shared_worktree_agent(&mut app, session.id(), "holder", worktree.path());
    let worker = spawn_shared_worktree_agent(&mut app, session.id(), "worker", worktree.path());
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-blocked-retry-fifo",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let _holder_provider_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "sonnet",
            )
            .with_agent_id(&holder),
        )
        .expect("holder provider run should launch");
    let worker_provider_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "sonnet",
            )
            .with_agent_id(&worker),
        )
        .expect("worker provider run should launch");

    let (holder_run, holder_node) =
        invoke_single_node_workflow(&mut app, session.id(), "wf-holder", &holder);
    let holder_session = app
        .sessions()
        .get_session(session.id())
        .expect("session should resolve");
    assert!(
        holder_session.active_prompt_for_agent(&holder).is_some(),
        "holder workflow prompt should start while the shared worktree is free"
    );

    // The worker is idle but the holder owns the shared-worktree write claim, so its
    // entry node blocks instead of queueing a prompt.
    let (blocked_run, blocked_node) =
        invoke_single_node_workflow(&mut app, session.id(), "wf-blocked", &worker);
    let blocked_before = app
        .sessions()
        .get_session(session.id())
        .expect("session should resolve");
    assert!(matches!(
        blocked_before
            .workflow_run(blocked_run.id())
            .expect("blocked run should exist")
            .node_runs()
            .iter()
            .find(|node| node.id() == blocked_node)
            .map(|node| node.status()),
        Some(crate::session::WorkflowNodeRunStatus::BlockedOnWorkspaceClaim),
    ));

    // Model holder settlement without immediately running the global retry pass. This
    // leaves the blocked node eligible while we first place older work in the worker's
    // own FIFO queue.
    assert!(app.release_workflow_node_workspace_claim(session.id(), holder_run.id(), &holder_node,));

    // Give the worker an active turn plus a queued workflow invocation so the later
    // retry lands at the tail of a non-empty per-agent queue.
    let crate::session::PromptSubmissionOutcome::Started {
        prompt: _first_user,
    } = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(&worker),
            "first user turn\n",
            Vec::new(),
        )
        .expect("worker user turn should start")
    else {
        panic!("worker user turn should start immediately");
    };
    let (_queued_run, _) =
        invoke_single_node_workflow(&mut app, session.id(), "wf-queued", &worker);
    assert_eq!(
        app.prompt_owner_queued_prompt_count_for_agent(session.id(), &worker)
            .expect("worker queue should resolve"),
        1
    );

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    // Retry the blocked claim while the worker still has queued work: the retried
    // prompt must queue behind `wf-queued` without retaining its workspace claim.
    let retries = runtime.owned.workflow_retry_blocked_claims();
    assert!(
        retries.local.is_empty(),
        "retry admission into a busy queue must not produce a concrete dispatch"
    );
    let blocked_claim_id =
        runtime
            .owned
            .workflow_dispatch_claim_id(session.id(), blocked_run.id(), &blocked_node);
    assert!(
        !runtime
            .owned
            .prompt_workspace_claims
            .contains(&blocked_claim_id),
        "a queued retry admission must release its workspace claim"
    );
    let retried_session = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should exist");
    let (_, worker_queue) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&retried_session, &worker);
    assert_eq!(worker_queue.len(), 2);
    assert_eq!(worker_queue[0].workflow_run_id(), Some(_queued_run.id()));
    assert_eq!(worker_queue[1].workflow_run_id(), Some(blocked_run.id()));

    // FIFO resume: the head (`wf-queued`) promotes first now that no stale claim holds
    // the shared worktree, then the retried prompt follows.
    let first_completion = settle_and_promote_next_queued_prompt(
        &runtime,
        session.id(),
        &worker,
        worker_provider_run.id(),
    )
    .await;
    assert_eq!(
        first_completion
            .started_next
            .as_ref()
            .and_then(|p| p.workflow_run_id()),
        Some(_queued_run.id()),
        "the earlier queued workflow must resume before the retried one"
    );

    let second_completion = settle_and_promote_next_queued_prompt(
        &runtime,
        session.id(),
        &worker,
        worker_provider_run.id(),
    )
    .await;
    assert_eq!(
        second_completion
            .started_next
            .as_ref()
            .and_then(|p| p.workflow_run_id()),
        Some(blocked_run.id()),
        "the retried workflow must resume after the earlier queued workflow"
    );

    let final_session = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should exist");
    let final_active = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&final_session, &worker)
        .expect("retried workflow prompt should be active");
    assert_eq!(final_active.workflow_run_id(), Some(blocked_run.id()));
    let (_, final_queue) = runtime
        .owned
        .prompt_state_owner
        .state_parts(&final_session, &worker);
    assert!(final_queue.is_empty());
}

#[tokio::test]
async fn a02_r4_busy_message_survives_timeout_cases() {
    // MP-08/MP-10/MP-11: refused steering waits through long busy turns and wakes afterward.
    {
        eprintln!("case: a02_r4_busy_refused_message_survives_timeout");
        a02_r4_busy_message_survives_timeout(false).await;
    }
    {
        eprintln!("case: a02_r4_busy_deferred_message_survives_timeout");
        a02_r4_busy_message_survives_timeout(true).await;
    }
}
async fn a02_r4_busy_message_survives_timeout(deferred: bool) {
    use crate::durable_state::agent_lifecycle::{
        occurrence, Operation, Outcome, DELIVERY_TIMEOUT_MS,
    };
    let worktree = crate::test_support::TestWorktree::new("am2-r4-busy-refusal");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "am2-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "Continue the existing turn",
        Vec::new(),
    )
    .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let mut message = occurrence(
        session.id(),
        agent.id(),
        "peer",
        "busy-message",
        "message",
        serde_json::json!({"message":"Review after the current turn"}),
    );
    message.urgent = true;
    let Outcome::Event(e) = store.agent_lifecycle(Operation::Occur(message)).unwrap() else {
        panic!()
    };
    let now = crate::session::unix_epoch_ms() - 3 * DELIVERY_TIMEOUT_MS;
    if deferred {
        store
            .agent_lifecycle(Operation::Defer {
                room: session.id().into(),
                agent: agent.id().into(),
                sequence: e.sequence,
                now,
            })
            .unwrap();
    } else {
        store
            .agent_lifecycle(Operation::Attempt {
                room: session.id().into(),
                agent: agent.id().into(),
                sequence: e.sequence,
                prompt: "refused-steer".into(),
                target: Some("old-active-prompt".into()),
                run: Some(run.id().into()),
                now,
                work: None,
                through: 0,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::Receipt {
                room: session.id().into(),
                agent: agent.id().into(),
                sequence: e.sequence,
                state: "rejected".into(),
                now,
            })
            .unwrap();
    }
    store
        .agent_lifecycle(Operation::Occur(occurrence(
            session.id(),
            agent.id(),
            "peer",
            "normal-message",
            "message",
            serde_json::json!({"message":"Queued nonurgent work"}),
        )))
        .unwrap();
    runtime.sweep_agent_lifecycle().await.unwrap();
    assert_eq!(
        store
            .agent_delivery_front(session.id(), agent.id())
            .unwrap()
            .unwrap()
            .state,
        "pending",
        "busy refusal must remain queued, never become cancel-only"
    );
    assert!(store
        .agent_tasks(Some(session.id()), Some(agent.id()))
        .unwrap()
        .iter()
        .all(|t| t.state != crate::durable_state::agent_lifecycle::ExecutionState::Blocked));
    assert!(runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap()
        .active_interactions()
        .is_empty());
    let mut urgent = occurrence(
        session.id(),
        agent.id(),
        "peer",
        "new-urgent-message",
        "message",
        serde_json::json!({"message":"Urgent work for the existing turn"}),
    );
    urgent.urgent = true;
    store.agent_lifecycle(Operation::Occur(urgent)).unwrap();
    runtime
        .deliver_agent_inbox(session.id(), agent.id())
        .await
        .unwrap();
    let inbox = store.agent_inbox(session.id(), agent.id(), 0).unwrap();
    assert_eq!(
        inbox[2].state, "acknowledged",
        "later urgent work must still steer the active turn"
    );
    assert_eq!(inbox[0].state, "pending");
    assert_eq!(inbox[1].state, "pending");
    runtime
        .owned
        .complete_local_prompt_without_advance(session.id(), agent.id(), Some(run.id()))
        .unwrap();
    runtime.sweep_agent_lifecycle().await.unwrap();
    runtime.task_work_settled().await;
    assert_eq!(
        store.agent_inbox(session.id(), agent.id(), 0).unwrap()[0].state,
        "acknowledged",
        "the refused message must wake when the existing turn ends"
    );
    let inbox = store.agent_inbox(session.id(), agent.id(), 0).unwrap();
    assert_eq!(
        inbox[1].state, "acknowledged",
        "the wake that ends the existing turn carries every pending row"
    );
    assert_eq!(inbox[1].prompt_id, inbox[0].prompt_id);
}

// Interrupted delivery belongs to the kernel's retry, never an owner decision.
#[tokio::test]
async fn a02_r6_interrupted_delivery_retries_without_an_owner_interaction() {
    use crate::durable_state::agent_lifecycle::{
        occurrence, InboxEvent, Operation, Outcome, DELIVERY_TIMEOUT_MS,
    };
    let worktree = crate::test_support::TestWorktree::new("am2-r6-late-receipt");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        // A start with this account is refused at once, whatever programs this machine has.
        .create_session(
            worktree.session_request().with_agent_defaults(
                crate::session::SessionAgentDefaults::new("codex")
                    .with_account_profile("am2-r6-unlinked"),
            ),
        )
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let Outcome::Event(e) = store
        .agent_lifecycle(Operation::Occur(occurrence(
            session.id(),
            agent.id(),
            "peer",
            "late-accepted",
            "message",
            serde_json::json!({}),
        )))
        .unwrap()
    else {
        panic!()
    };
    store
        .agent_lifecycle(Operation::Attempt {
            room: session.id().into(),
            agent: agent.id().into(),
            sequence: e.sequence,
            prompt: "late-prompt".into(),
            target: Some("old-turn".into()),
            run: Some("old-run".into()),
            // Strictly older than one delivery window, even when the sweep runs in the same millisecond.
            now: crate::session::unix_epoch_ms() - DELIVERY_TIMEOUT_MS - 1,
            work: None,
            through: 0,
        })
        .unwrap();
    // The start that a sweep tries can still run after the sweep's own work has ended; it hands the
    // message back when it fails, on a busy machine only later.
    let pending_again = || async {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        loop {
            runtime.task_work_settled().await;
            let inbox = store.agent_inbox(session.id(), agent.id(), 0).unwrap();
            if inbox.iter().all(|event| event.state == "pending")
                || std::time::Instant::now() > until
            {
                return inbox;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    };
    runtime.sweep_agent_lifecycle().await.unwrap();
    let retry = pending_again().await;
    assert_eq!(retry.len(), 1, "recovery must retain the same inbox event");
    assert_eq!(retry[0].sequence, e.sequence);
    assert_eq!(retry[0].state, "pending");
    assert!(retry[0].prompt_id.is_none());
    assert!(retry[0].target_prompt_id.is_none());
    assert!(retry[0].provider_run_id.is_none());
    assert!(
        store
            .agent_lifecycle(Operation::Receipt {
                room: session.id().into(),
                agent: agent.id().into(),
                sequence: e.sequence,
                state: "accepted".into(),
                now: crate::session::unix_epoch_ms(),
            })
            .is_err(),
        "a receipt for the interrupted attempt must not settle its pending retry"
    );
    runtime.sweep_agent_lifecycle().await.unwrap();
    let after_another_sweep = pending_again().await;
    // Row 554: the agent is idle with nothing armed, so the message starts its turn and every
    // sweep tries again until the provider takes it: only the time of the last try moves.
    let untimed = |mut events: Vec<InboxEvent>| {
        events.iter_mut().for_each(|e| e.attempted_at_ms = None);
        events
    };
    assert_eq!(untimed(after_another_sweep), untimed(retry.clone()));
    assert!(
        store
            .agent_tasks(Some(session.id()), Some(agent.id()))
            .unwrap()
            .is_empty(),
        "delivery recovery must not manufacture provider work"
    );
    assert!(
        runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_interactions()
            .is_empty(),
        "delivery recovery must not manufacture an owner choice"
    );
}

// MP-08 / MP-09 / MP-10 / MP-11 A12-S02: deletion wakes a bound Goal source promptly.
#[tokio::test]
async fn a12_destroyed_bound_goal_source_reconciles_without_periodic_poll() {
    use crate::durable_state::agent_lifecycle::Operation;
    let worktree = crate::test_support::TestWorktree::new("amgoal-deleted-source");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let child = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(crate::agent::CreateAgentRequest::new(
            session.id(),
            "dev-stub",
        ))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let owner = session.owner_user_id().to_string();
    for (agent, prompt) in [(parent.id(), "parent-task"), (child.id(), "child-task")] {
        store
            .agent_lifecycle(Operation::Begin {
                owner: owner.clone(),
                room: session.id().into(),
                agent: agent.into(),
                prompt: prompt.into(),
                run: None,
                now: 1,
            })
            .unwrap();
    }
    store
        .agent_lifecycle(Operation::StartGoal {
            task: "parent-task".into(),
            owner: owner.clone(),
            objective: "Verify the independent result".into(),
            minutes: 1,
            now: 1,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: owner.clone(),
            room: session.id().into(),
            agent: parent.id().into(),
            prompt: "parent-task".into(),
            run: None,
            id: "delegate-source".into(),
            kind: "delegate".into(),
            resource: Some(child.id().into()),
            now: 1,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::DispatchReceipt {
            id: "delegate-source".into(),
            accepted: true,
            resource: Some(child.id().into()),
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::BindDelegate {
            parent_task: "parent-task".into(),
            child_task: "child-task".into(),
        })
        .unwrap();
    runtime.destroy_agent(child.id(), &owner).await.unwrap();
    let reconciled = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let inbox = store.agent_inbox(session.id(), parent.id(), 0).unwrap();
            if inbox
                .iter()
                .any(|event| event.kind == "source_lost" && event.source_id == "child-task")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        reconciled.is_ok(),
        "deletion must wake the bound source without a 30-second periodic sweep"
    );
    let task = store
        .agent_tasks(Some(session.id()), Some(parent.id()))
        .unwrap()
        .remove(0);
    assert_eq!(task.obligations[0].status, "failed");
    assert!(task.goal.is_some());
}

/// A parent that deletes a sub-agent it never gave work is not left with a
/// failed delegation that needs its owner: there was nothing to lose.
#[tokio::test]
async fn deleting_a_sub_agent_that_was_never_prompted_releases_the_spawn() {
    use crate::durable_state::agent_lifecycle::Operation;
    let worktree = crate::test_support::TestWorktree::new("spawn-deleted-unprompted");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let child = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(crate::agent::CreateAgentRequest::new(
            session.id(),
            "dev-stub",
        ))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let owner = session.owner_user_id().to_string();
    store
        .agent_lifecycle(Operation::Begin {
            owner: owner.clone(),
            room: session.id().into(),
            agent: parent.id().into(),
            prompt: "parent-task".into(),
            run: None,
            now: 1,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::RegisterObligation {
            owner: owner.clone(),
            room: session.id().into(),
            agent: parent.id().into(),
            prompt: "parent-task".into(),
            run: None,
            id: "spawn".into(),
            kind: "delegate".into(),
            resource: Some(child.id().into()),
            now: 1,
        })
        .unwrap();
    store
        .agent_lifecycle(Operation::DispatchReceipt {
            id: "spawn".into(),
            accepted: true,
            resource: Some(child.id().into()),
        })
        .unwrap();
    runtime.destroy_agent(child.id(), &owner).await.unwrap();
    let status = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let task = store
                .agent_tasks(Some(session.id()), Some(parent.id()))
                .unwrap()
                .remove(0);
            if task.obligations[0].status != "open" {
                return task.obligations[0].status.clone();
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the deletion settles the spawn without a periodic sweep");
    assert_eq!(
        status, "cancelled",
        "nothing was delegated, so nothing failed"
    );
    assert!(
        store
            .agent_inbox(session.id(), parent.id(), 0)
            .unwrap()
            .is_empty(),
        "the parent deleted it itself: no lost-source event"
    );
}

/// Releasing a never-prompted spawn is narrow: a sub-agent that had taken delegated work still
/// settles that work as failed when it is deleted, in the same task as a released spawn.
#[tokio::test]
async fn deleting_a_prompted_sub_agent_still_fails_its_delegated_work() {
    use crate::durable_state::agent_lifecycle::Operation;
    let worktree = crate::test_support::TestWorktree::new("spawn-deleted-prompted");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, parent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let mut spawn = || {
        crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(crate::agent::CreateAgentRequest::new(
                session.id(),
                "dev-stub",
            ))
            .unwrap()
    };
    let (idle, worker) = (spawn(), spawn());
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let store = &runtime.owned.durable_state_store;
    let owner = session.owner_user_id().to_string();
    for (agent, prompt) in [(parent.id(), "parent-task"), (worker.id(), "worker-task")] {
        store
            .agent_lifecycle(Operation::Begin {
                owner: owner.clone(),
                room: session.id().into(),
                agent: agent.into(),
                prompt: prompt.into(),
                run: None,
                now: 1,
            })
            .unwrap();
    }
    for (id, child) in [("spawn", idle.id()), ("delegate", worker.id())] {
        store
            .agent_lifecycle(Operation::RegisterObligation {
                owner: owner.clone(),
                room: session.id().into(),
                agent: parent.id().into(),
                prompt: "parent-task".into(),
                run: None,
                id: id.into(),
                kind: "delegate".into(),
                resource: Some(child.into()),
                now: 1,
            })
            .unwrap();
        store
            .agent_lifecycle(Operation::DispatchReceipt {
                id: id.into(),
                accepted: true,
                resource: Some(child.into()),
            })
            .unwrap();
    }
    store
        .agent_lifecycle(Operation::BindDelegate {
            parent_task: "parent-task".into(),
            child_task: "worker-task".into(),
        })
        .unwrap();
    runtime.destroy_agent(idle.id(), &owner).await.unwrap();
    runtime.destroy_agent(worker.id(), &owner).await.unwrap();
    let statuses = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            let task = store
                .agent_tasks(Some(session.id()), Some(parent.id()))
                .unwrap()
                .remove(0);
            let statuses: Vec<(String, String)> = task
                .obligations
                .iter()
                .map(|o| (o.id.clone(), o.status.clone()))
                .collect();
            if statuses.iter().all(|(_, status)| status != "open") {
                return statuses;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("both deletions settle without a periodic sweep");
    assert_eq!(
        statuses,
        vec![
            ("spawn".to_string(), "cancelled".to_string()),
            ("delegate".to_string(), "failed".to_string()),
        ],
        "only the work the deleted agent had taken fails"
    );
}

/// G18: a durable write refused while a completed turn settles keeps that turn
/// pending; after the writer recovers the retry settles it instead of leaving
/// the agent busy for good.
#[tokio::test]
async fn g18_completed_turn_settles_after_a_refused_durable_write() {
    check_refused_turn_settlement(Refusal::Writer).await;
}

#[tokio::test]
async fn row2628_history_full_while_writing_the_answer_keeps_it_exactly_once() {
    check_refused_turn_settlement(Refusal::History).await;
}

#[tokio::test]
async fn row2628_history_full_keeps_the_provider_failure() {
    check_refused_turn_settlement(Refusal::Failed).await;
}

#[tokio::test]
async fn row2628_history_full_for_an_hour_mid_answer_preserves_order() {
    check_refused_turn_settlement(Refusal::MidAnswer).await;
}

#[tokio::test]
async fn row2628_restart_after_refused_answer_recovers_without_redispatch() {
    check_refused_turn_settlement(Refusal::Restart).await;
}

#[tokio::test]
async fn row2628_restart_after_history_retry_does_not_duplicate_the_answer() {
    check_refused_turn_settlement(Refusal::RestartAfterCommit).await;
}

#[tokio::test]
async fn row2628_restart_after_stop_does_not_restore_or_repeat_the_turn() {
    check_refused_turn_settlement(Refusal::RestartAfterStop).await;
}

#[tokio::test]
async fn row2628_restart_after_refused_failure_keeps_the_provider_reason() {
    check_refused_turn_settlement(Refusal::RestartAfterFailure).await;
}

#[tokio::test]
async fn row2628_open_history_during_disk_wait_reads_only_committed_rows() {
    check_refused_turn_settlement(Refusal::Outline).await;
}

#[tokio::test]
async fn row2628_restart_full_waits_beyond_window_for_a_saved_answer() {
    check_refused_turn_settlement(Refusal::RestartFull).await;
}

#[tokio::test]
async fn row2628_restart_full_waits_beyond_window_for_an_incomplete_answer() {
    check_refused_turn_settlement(Refusal::RestartFullIncomplete).await;
}

#[tokio::test]
async fn row2628_stopped_writer_requires_a_restart() {
    check_refused_turn_settlement(Refusal::Fenced).await;
}

#[tokio::test]
async fn row2628_late_poll_is_not_saved_for_a_replacement_prompt() {
    check_refused_turn_settlement(Refusal::LatePoll).await;
}

enum Refusal {
    Fenced,
    LatePoll,
    RestartFull,
    RestartFullIncomplete,
    Outline,
    RestartAfterFailure,
    RestartAfterStop,
    RestartAfterCommit,
    Restart,
    Writer,
    History,
    Failed,
    MidAnswer,
}

async fn check_refused_turn_settlement(refusal: Refusal) {
    let history_full = !matches!(refusal, Refusal::Writer);
    let incomplete = matches!(refusal, Refusal::RestartFullIncomplete);
    let restart_full = incomplete || matches!(refusal, Refusal::RestartFull);
    let mid_answer = incomplete || matches!(refusal, Refusal::MidAnswer);
    let failure = matches!(refusal, Refusal::Failed | Refusal::RestartAfterFailure);
    let restart = restart_full
        || matches!(
            refusal,
            Refusal::Restart
                | Refusal::RestartAfterFailure
                | Refusal::RestartAfterStop
                | Refusal::RestartAfterCommit
        );
    let stopped = matches!(refusal, Refusal::RestartAfterStop);
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    let temp = crate::test_support::TestTempDir::new("refused-settlement");
    let faults = temp.path();
    let guard = crate::durable_state::agent_lifecycle::faults::TestFaultDir::set(faults);
    let worktree = crate::test_support::TestWorktree::new("g18-refused-settlement");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap should succeed");
    if mid_answer {
        // The next finished poll comes from this test. An automatic empty
        // poll would consume its in-flight identity before the second chunk.
        app.providers_mut().use_manual_output_polls_for_tests();
    }
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "g18-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "status\n",
        Vec::new(),
    )
    .unwrap();
    let history_store = app.history_store();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    drop(guard);
    let snapshot = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&snapshot, agent.id())
        .expect("the turn is running");
    if restart {
        runtime
            .owned
            .mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                prompt.id(),
                crate::session::DurablePromptDeliveryPhase::Delivered,
                Some(run.id().to_owned()),
                Some("row2628-delivered".into()),
            )
            .unwrap();
    }
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: prompt.id().into(),
            run: Some(run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();

    runtime
        .owned
        .structured_output_records
        .mark_poll_enqueued(run.id(), Some(prompt.id().to_string()));
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_output_poll_for_test(
            run.id().to_string(),
            Ok(Some(crate::provider::ProviderPromptSignalBatch {
                chunks: if history_full {
                    vec![crate::provider::ProviderPromptChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                        merge_key: Some("assistant-final".to_string()),
                        bytes: b"final output".to_vec(),
                    }]
                } else {
                    Vec::new()
                },
                prompt_completed: !mid_answer,
                explicit_provider_error: failure,
                terminal_failure: failure.then(|| "provider stopped unexpectedly".to_string()),

                ..crate::provider::ProviderPromptSignalBatch::default()
            })),
        );
    if matches!(refusal, Refusal::LatePoll) {
        runtime
            .check_late_poll_for_test(session.id(), agent.id(), run.id(), &prompt)
            .await;
        return;
    }
    let history = &runtime.owned.operational_history_store;
    let db = rusqlite::Connection::open(history.path()).unwrap();
    let copies = || {
        db.query_row(
            "SELECT COUNT(*) FROM history_events WHERE session_id=?1 AND content='final output'",
            [session.id()],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
    };
    if history_full {
        // Force new pages specifically in the transaction containing the answer.
        db.execute_batch(
            "CREATE TABLE answer_padding(payload BLOB);
             CREATE TRIGGER require_answer_space AFTER INSERT ON history_events
             WHEN NEW.content='final output'
             BEGIN INSERT INTO answer_padding VALUES(zeroblob(524288)); END;",
        )
        .unwrap();
        history.limit_next_output_pages_for_test();
    } else {
        std::fs::write(faults.join("writer-fail"), "").unwrap();
    }
    let pumped = runtime
        .pump_owned_structured_provider_output(session.id(), run.id(), Vec::new())
        .await;
    if history_full {
        if mid_answer {
            pumped.unwrap();
            // An outline read can consume the failed job before the next poll.
            assert!(matches!(
                runtime.flush_provider_history(run.id()).await,
                Err(crate::error::DaemonError::StorageFull { .. })
            ));
            history.limit_next_output_pages_for_test();
            let result = runtime
                .pump_owned_structured_provider_output(session.id(), run.id(), Vec::new())
                .await;
            assert!(matches!(
                result,
                Err(crate::error::DaemonError::StorageFull { .. })
            ));
        } else {
            assert!(matches!(
                pumped,
                Err(crate::error::DaemonError::StorageFull { .. })
            ));
        }
        assert!(history.observed_full_for_test(), "expected SQLITE_FULL");
        assert_eq!(copies(), 0);
        let visible = runtime.owned.build_session_snapshot(session.id()).unwrap();
        let activity = runtime.agent_activity_for_session(&visible);
        assert!(matches!(
            activity[agent.id()]
                .liveness
                .waiting_on
                .as_ref()
                .and_then(|wait| wait.resource.as_ref()),
            Some(crate::runtime::process_resources::WaitReason::Disk)
        ));
        if matches!(refusal, Refusal::Fenced) {
            runtime.owned.durable_state_store.fence_writer().unwrap();
            let activity = runtime.agent_activity_for_session(&visible);
            let detail = &activity[agent.id()]
                .liveness
                .waiting_on
                .as_ref()
                .unwrap()
                .detail;
            assert!(detail.contains("restart Chariox"), "{detail}");
            return;
        }
        if matches!(refusal, Refusal::Outline) {
            for _ in 0..2 {
                crate::runtime::history_executor::execute_history_request(
                    history_store.clone(),
                    runtime.owned.operational_history_store.clone(),
                    &runtime,
                    &runtime.owned.config_projection,
                    crate::local::LocalDaemonRequest::GetSessionHistoryOutline(
                        crate::local::GetSessionHistoryOutlineRequest {
                            session_id: session.id().into(),
                            agent_ids: Some(vec![agent.id().into()]),
                            latest_prompt_count: Some(4),
                            cursor: None,
                            after_sequence: None,
                            include_prefetched_content: true,
                        },
                    ),
                )
                .await
                .expect("history remains readable while the writer waits");
                assert_eq!(copies(), 0, "a read must not retry a refused write");
            }
        }
        if restart {
            if stopped {
                let cancelled = runtime
                    .owned
                    .cancel_local_prompt(session.id(), agent.id(), attachment.id())
                    .unwrap()
                    .expect("Stop accepted");
                assert_eq!(
                    cancelled.cancellation.prompt.status(),
                    crate::session::PromptStatus::Cancelling
                );
            }
            if matches!(refusal, Refusal::RestartAfterCommit) {
                runtime.flush_provider_history(run.id()).await.unwrap();
                assert_eq!(copies(), 1);
            }
            // Three completed turns left uncleared by a crash. The fourth
            // slot is the real active answer and must survive the same boot.
            if matches!(refusal, Refusal::Restart) {
                runtime.fill_stale_answer_slots_for_test();
            }
            drop(runtime);
            drop(app);
            let app = Arc::new(Mutex::new(DaemonApp::bootstrap(config).unwrap()));
            let mut restored = owned_runtime_state(&app).await;
            if matches!(refusal, Refusal::Restart) {
                restored.assert_stale_answer_slots_reclaimed_for_test();
            }
            use crate::durable_state::storage_full::{tests as full, DurableWriterCondition};
            if restart_full {
                let store = &mut restored.owned.durable_state_store;
                full::limit_writer_pages(store);
                full::fill(store);
                full::wait_for(store, DurableWriterCondition::StorageFull);
            }
            let targets = restored.durable_restart_recovery_targets();
            assert!(
                targets.contains(&(session.id().into(), agent.id().into(), prompt.id().into())),
                "{targets:?}"
            );
            let queued = Default::default();
            let window = if restart_full {
                std::time::Duration::ZERO
            } else {
                std::time::Duration::from_millis(100)
            };
            let mut recovering = Box::pin(restored.drive_durable_restart_recovery(
                &targets,
                &queued,
                window,
                std::time::Duration::from_millis(10),
            ));
            if restart_full {
                // Expiry must neither interrupt the saved answer nor leave a
                // partly saved turn cancelling while the writer is blocked.
                assert!(
                    tokio::time::timeout(std::time::Duration::from_millis(500), &mut recovering)
                        .await
                        .is_err(),
                    "storage wait expired with the recovery window"
                );
                let snapshot = restored.owned.build_session_snapshot(session.id()).unwrap();
                assert_ne!(
                    snapshot
                        .active_prompt_for_agent(agent.id())
                        .unwrap()
                        .status(),
                    crate::session::PromptStatus::Cancelling
                );
                let store = &restored.owned.durable_state_store;
                full::free(store);
                full::wait_for(store, DurableWriterCondition::Writable);
            }
            let recovery = tokio::time::timeout(std::time::Duration::from_secs(10), recovering)
                .await
                .expect("settlement after space returned");
            assert_eq!(
                recovery.finished_local_prompts_ended,
                usize::from(!stopped && !incomplete),
                "{recovery:?}"
            );
            if stopped {
                assert_eq!(
                    recovery.cancelled_local_prompts_finalized, 1,
                    "{recovery:?}"
                );
                assert_eq!(recovery.unrecoverable_local_prompts_cancelled, 0);
            }
            if incomplete {
                assert_eq!(
                    recovery.unrecoverable_local_prompts_cancelled, 1,
                    "{recovery:?}"
                );
            }
            assert_eq!(
                recovery.accepted_local_redispatched
                    + recovery.uncertain_original_redispatched
                    + recovery.provider_continuations_dispatched
                    + recovery.provider_continuations_in_flight,
                0
            );
            let snapshot = restored.owned.build_session_snapshot(session.id()).unwrap();
            assert!(snapshot.active_prompt_for_agent(agent.id()).is_none());
            assert_eq!(copies(), i64::from(!stopped));
            if failure {
                let activity = restored.agent_activity_for_session(&snapshot);
                let completed = activity[agent.id()].last_completed_turn.as_ref().unwrap();
                assert_eq!(
                    completed.settlement_status,
                    crate::git_observer::CompletedTurnSettlementStatus::Failed
                );
                assert_eq!(
                    completed.provider_termination.as_ref().unwrap().reason,
                    "provider stopped unexpectedly"
                );
            }
            return;
        }
        if mid_answer {
            tokio::time::pause();
            for _ in 0..60 {
                tokio::time::advance(std::time::Duration::from_secs(60)).await;
                history.limit_next_output_pages_for_test();
                let ready =
                    runtime.take_ready_provider_output_run_ids(crate::session::unix_epoch_ms());
                assert!(ready.contains(run.id()));
                // This stub normally uses the PTY pump. Feed its scripted
                // chunks through the same structured entry point as the first.
                let refused = runtime
                    .pump_owned_structured_provider_output(session.id(), run.id(), Vec::new())
                    .await;
                assert!(matches!(
                    refused,
                    Err(crate::error::DaemonError::StorageFull { .. })
                ));
                assert_eq!(copies(), 0);
            }
            tokio::time::advance(std::time::Duration::from_secs(60)).await;
            tokio::time::resume();
            runtime
                .owned
                .structured_output_records
                .mark_poll_enqueued(run.id(), Some(prompt.id().to_owned()));
            runtime
                .owned
                .provider_store
                .write()
                .push_finished_structured_output_poll_for_test(
                    run.id().to_string(),
                    Ok(Some(crate::provider::ProviderPromptSignalBatch {
                        chunks: vec![crate::provider::ProviderPromptChunk {
                            kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                            merge_key: Some("assistant-end".to_string()),
                            bytes: b"second fragment".to_vec(),
                        }],
                        prompt_completed: true,
                        ..crate::provider::ProviderPromptSignalBatch::default()
                    })),
                );
            runtime
                .pump_owned_structured_provider_output(session.id(), run.id(), Vec::new())
                .await
                .unwrap();
        }
    } else {
        tokio::time::sleep(std::time::Duration::from_millis(
            crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 75,
        ))
        .await;
        // Whether the refusal hits the signal itself or its deferred settlement,
        // the completed turn must stay pending.
        let deferred = runtime
            .settle_owned_provider_prompt(session.id(), run.id(), false, false, false)
            .await;
        assert!(
            pumped.is_err() || deferred.is_err(),
            "the refused write is reported"
        );
        std::fs::remove_file(faults.join("writer-fail")).unwrap();
    }
    // No new provider signal arrives: only the kernel's own retry can settle
    // it, through the ready-run pump the runtime loop drives.
    let active = |runtime: &KernelRuntimeState| {
        let snapshot = runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&snapshot, agent.id())
            .is_some()
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(12);
    while active(&runtime) && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        for ready in runtime.take_ready_provider_output_run_ids(crate::session::unix_epoch_ms()) {
            runtime.pump_ready_provider_output_run(&ready).await;
        }
    }
    let task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(session.id()), Some(agent.id()))
        .unwrap()
        .into_iter()
        .find(|t| t.prompt_id == prompt.id())
        .unwrap();
    if history_full {
        runtime.flush_provider_history(run.id()).await.unwrap();
        assert_eq!(
            (
                copies(),
                active(&runtime),
                task.state == ExecutionState::Working
            ),
            (1, false, false),
            "expected one answer, no active prompt and no Working task after space returns"
        );
    }
    if mid_answer {
        let fragments: Vec<String> = db.prepare("SELECT content FROM history_events WHERE session_id=?1 AND content IN ('final output','second fragment') ORDER BY sequence").unwrap()
            .query_map([session.id()],|row| row.get(0)).unwrap().collect::<Result<_,_>>().unwrap();
        assert_eq!(fragments, ["final output", "second fragment"]);
    }
    if failure {
        let state = runtime.owned.session_snapshot(session.id()).unwrap();
        let activity = runtime.agent_activity_for_session(&state);
        let completed = activity[agent.id()].last_completed_turn.as_ref().unwrap();
        assert_eq!(
            completed.settlement_status,
            crate::git_observer::CompletedTurnSettlementStatus::Failed
        );
        let termination = completed.provider_termination.as_ref().unwrap();
        assert_eq!(termination.reason, "provider stopped unexpectedly");
    }
    assert!(
        !active(&runtime),
        "the completed turn settles once the writer recovers"
    );
    assert_ne!(task.state, ExecutionState::Working, "{task:?}");
}

/// Row 1477 Blocker #1 (RC1.1): a mid-turn output batch while an MCP runtime tool call is in
/// flight (`prompt_completed = false`) must NOT flip `ActiveTurnPhase::Settling`.
#[tokio::test]
async fn row1477_mid_turn_in_flight_tool_does_not_flip_turn_into_settling() {
    let worktree = crate::test_support::TestWorktree::new("row1477-mid-turn-tool");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1477-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "check status\n",
        Vec::new(),
    )
    .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let in_flight_tool = runtime.owned.runtime_tool_call_activity.begin(
        [run.id().to_string()],
        runtime.owned.provider_output_deadlines.clone(),
    );

    let summary = runtime
        .settle_owned_provider_prompt(session.id(), run.id(), false, false, false)
        .await
        .expect("mid-turn settlement check should succeed");
    assert!(summary.had_active_prompt);
    let turn = runtime
        .owned
        .active_turns
        .get(run.id())
        .expect("active turn stays tracked");
    assert_ne!(
        turn.phase,
        crate::app::ActiveTurnPhase::Settling,
        "mid-turn output during an in-flight MCP tool call must not flip phase to Settling"
    );
    assert!(!turn.settlement_requested);
    drop(in_flight_tool);
}

/// Row 1477 Blocker #1 (RC1.2 + RC1.3): a turn in `Settling` with zero in-flight tools and an idle
/// provider must resolve within the bounded settling deadline (never stuck for hours), and
/// `mark_prompt_completion_recorded` must latch even if no prior `prompt_activity` entry existed.
#[tokio::test]
async fn row1477_settling_turn_resolves_within_deadline_and_latches_completion() {
    let worktree = crate::test_support::TestWorktree::new("row1477-settling-deadline");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1477-settle-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "finish fast\n",
        Vec::new(),
    )
    .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    // RC1.2: mark_prompt_completion_recorded must latch even with no prior entry.
    runtime.owned.prompt_activity.write().remove(run.id());
    runtime.owned.mark_prompt_completion_recorded(run.id());
    assert!(
        runtime.owned.prompt_completion_recorded(run.id()),
        "completion_recorded must not be silently dropped when prompt_activity had no entry"
    );

    // RC1.3: clear completion_recorded and force Settling with no further provider signals,
    // verifying the bounded settling deadline resolves the turn promptly.
    runtime.owned.prompt_activity.write().remove(run.id());
    runtime
        .owned
        .settling_deadline_ms
        .store(80, std::sync::atomic::Ordering::Relaxed);
    runtime.owned.note_prompt_settlement_requested(run.id());
    assert_eq!(
        runtime.owned.active_turns.get(run.id()).unwrap().phase,
        crate::app::ActiveTurnPhase::Settling
    );

    tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    let _ = runtime
        .settle_owned_provider_prompt(session.id(), run.id(), false, false, false)
        .await
        .expect("settling deadline resolution should succeed");

    let snapshot = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&snapshot, agent.id())
            .is_none(),
        "settling turn must resolve once the bounded settling deadline passes"
    );
}

/// Row 1477 (Mac 18:29Z): steering into a running turn via `steer_active_metaagent_prompt` must
/// record `merge_key: "steering-prompt:<id>"` so outline projection keeps it inline inside the
/// open turn instead of splitting a finished `0s` turn.
#[tokio::test]
async fn row1477_steer_active_metaagent_prompt_stays_inline_in_open_turn() {
    let worktree = crate::test_support::TestWorktree::new("row1477-steer-inline");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row1477-steer-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "Initial running turn\n",
        Vec::new(),
    )
    .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    let steer_prompt = crate::session::PromptQueueItem::new(
        "steer-1477",
        attachment.id(),
        agent.id(),
        "Please include the final table too",
        crate::session::PromptStatus::Queued,
    );
    let dispatches = runtime
        .owned
        .steer_active_metaagent_prompt(session.id(), &steer_prompt)
        .expect("steer_active_metaagent_prompt should succeed")
        .expect("should produce a steering dispatch");
    assert_eq!(dispatches.local.len(), 1);
    assert!(dispatches.local[0].steering);
    // The turn takes it (row 2157): only then does the history show it there.
    runtime
        .owned
        .record_spawned_steer(&dispatches.local[0])
        .unwrap();

    let outline = crate::runtime::history_requests::execute_session_history_outline_request(
        runtime.owned.operational_history_store.clone(),
        crate::local::GetSessionHistoryOutlineRequest {
            session_id: session.id().to_string(),
            agent_ids: Some(vec![agent.id().to_string()]),
            latest_prompt_count: Some(5),
            cursor: None,
            after_sequence: None,
            include_prefetched_content: false,
        },
    )
    .await
    .expect("outline should load");
    let crate::local::LocalDaemonResponse::SessionHistoryOutline { agents, .. } = outline else {
        panic!("expected SessionHistoryOutline");
    };
    assert_eq!(agents.len(), 1);
    assert_eq!(
        agents[0].turns.len(),
        1,
        "steered prompt must stay inside the running open turn and never split into a second 0s completed turn: {:?}",
        agents[0].turns
    );
    assert_eq!(
        agents[0].turns[0].lifecycle,
        crate::local::SessionHistoryOutlineTurnLifecycle::Open
    );
    let entries = &agents[0].turns[0].entries;
    assert!(
        entries.iter().any(|entry| {
            entry.entry.merge_key.as_deref() == Some("steering-prompt:steer-1477")
        }),
        "inline steer entry must carry merge_key steering-prompt:steer-1477: {entries:?}"
    );
}

/// Archiving a Room while a turn is running and then restoring it must leave the
/// interrupted turn closed (`Cancelled` with `completed_at_ms`) and the agent idle, never
/// reopening a ticking "Working" clock alongside the stopped task.
#[tokio::test]
async fn archiving_and_restoring_a_room_mid_turn_ends_the_turn_and_leaves_its_agent_idle() {
    let worktree = crate::test_support::TestWorktree::new("archive-turn-clock");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let owner_user_id = session.owner_user_id().to_string();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "archive-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "Turn running when Room is archived\n",
        Vec::new(),
    )
    .unwrap();
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "Queued behind running turn\n",
        Vec::new(),
    )
    .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    let outline_before = crate::runtime::history_requests::execute_session_history_outline_request(
        runtime.owned.operational_history_store.clone(),
        crate::local::GetSessionHistoryOutlineRequest {
            session_id: session.id().to_string(),
            agent_ids: Some(vec![agent.id().to_string()]),
            latest_prompt_count: Some(5),
            cursor: None,
            after_sequence: None,
            include_prefetched_content: false,
        },
    )
    .await
    .expect("outline before archive should load");
    let crate::local::LocalDaemonResponse::SessionHistoryOutline {
        agents: before_agents,
        ..
    } = outline_before
    else {
        panic!("expected SessionHistoryOutline before archive");
    };
    assert_eq!(before_agents.len(), 1);
    assert_eq!(before_agents[0].turns.len(), 1);
    assert_eq!(
        before_agents[0].turns[0].lifecycle,
        crate::local::SessionHistoryOutlineTurnLifecycle::Open,
        "precondition: turn must be open before archiving the Room"
    );
    assert!(before_agents[0].turns[0].completed_at_ms.is_none());

    runtime
        .end_session(session.id())
        .await
        .expect("end_session should archive the Room mid-turn");
    let stored_end = runtime
        .owned
        .durable_state_store
        .load_events_by_kind("session.ended")
        .unwrap()
        .pop()
        .expect("the Room's end is stored");
    let stored_room: crate::session::RuntimeSession =
        serde_json::from_value(stored_end.payload["session"].clone()).unwrap();
    assert!(
        stored_room
            .agents()
            .iter()
            .all(|agent| agent.state() != crate::agent::AgentState::Working),
        "a restart must not bring the archived Room's agent back as Working"
    );
    let restored = runtime
        .restore_session(session.id(), &owner_user_id)
        .await
        .expect("restore_session should restore the archived Room");

    let outline_after = crate::runtime::history_requests::execute_session_history_outline_request(
        runtime.owned.operational_history_store.clone(),
        crate::local::GetSessionHistoryOutlineRequest {
            session_id: session.id().to_string(),
            agent_ids: Some(vec![agent.id().to_string()]),
            latest_prompt_count: Some(5),
            cursor: None,
            after_sequence: None,
            include_prefetched_content: false,
        },
    )
    .await
    .expect("outline after restore should load");
    let crate::local::LocalDaemonResponse::SessionHistoryOutline {
        agents: after_agents,
        ..
    } = outline_after
    else {
        panic!("expected SessionHistoryOutline after restore");
    };
    assert_eq!(after_agents.len(), 1);
    assert_eq!(after_agents[0].turns.len(), 1);
    assert_eq!(
        after_agents[0].turns[0].lifecycle,
        crate::local::SessionHistoryOutlineTurnLifecycle::Cancelled,
        "archived-then-restored mid-turn Room must close the interrupted turn as Cancelled instead of leaving it Open"
    );
    assert!(
        after_agents[0].turns[0].completed_at_ms.is_some(),
        "closed turn must carry completed_at_ms so the Working clock stops"
    );

    let restored_agent = runtime
        .owned
        .agent_store
        .get_agent(agent.id())
        .expect("restored agent should exist");
    assert_ne!(
        restored_agent.state(),
        crate::agent::AgentState::Working,
        "restored agent must not remain in Working state"
    );
    assert!(
        restored.active_prompt_for_agent(agent.id()).is_none(),
        "restored session must not keep a stale active prompt"
    );
    assert!(
        restored
            .queued_prompts_for_agent(agent.id())
            .is_none_or(|queued| queued.is_empty()),
        "restored session must not keep stale queued prompts"
    );
}

#[tokio::test]
async fn row2719_failed_history_write_ends_turn_with_reason_instead_of_staying_open() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    let worktree = crate::test_support::TestWorktree::new("row2719-history-write-failure");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row2719-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "finish turn\n",
        Vec::new(),
    )
    .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let snapshot = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&snapshot, agent.id())
        .expect("the turn is running");
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: prompt.id().into(),
            run: Some(run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();

    let history_db =
        rusqlite::Connection::open(runtime.owned.operational_history_store.path()).unwrap();
    history_db
        .execute_batch(
            "CREATE TRIGGER reject_final_output BEFORE INSERT ON history_events
             WHEN NEW.content = 'final output'
             BEGIN SELECT RAISE(ABORT, 'simulated history write failure'); END;",
        )
        .unwrap();
    drop(history_db);

    runtime
        .owned
        .structured_output_records
        .mark_poll_enqueued(run.id(), Some(prompt.id().to_string()));
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_output_poll_for_test(
            run.id().to_string(),
            Ok(Some(crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("assistant-final".to_string()),
                    bytes: b"final output".to_vec(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            })),
        );

    runtime
        .pump_owned_structured_provider_output(session.id(), run.id(), Vec::new())
        .await
        .expect("a non-storage-full history write failure must settle the turn instead of bailing");

    let after = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&after, agent.id())
            .is_none(),
        "turn must end instead of staying open when its last words could not be saved to history"
    );
    let tasks = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(session.id()), Some(agent.id()))
        .unwrap();
    let ended = tasks
        .iter()
        .find(|task| task.prompt_id == prompt.id())
        .expect("task should exist");
    assert_eq!(ended.state, ExecutionState::Cancelled, "{ended:?}");
    assert_eq!(
        ended.reason,
        "The turn finished, but some of its messages could not be saved to history."
    );
    assert!(
        !ended.reason.contains("simulated history write failure"),
        "raw database error must stay in logs, not user-facing reason: {}",
        ended.reason
    );
    let settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(session.id(), agent.id(), prompt.id())
        .unwrap()
        .expect("settlement recorded");
    assert_eq!(
        settlement.metadata[crate::history::TURN_OUTCOME_METADATA_KEY]["kind"],
        "other"
    );
    assert_eq!(
        settlement.metadata[crate::history::TURN_OUTCOME_METADATA_KEY]["retryable"],
        false
    );
}

#[tokio::test]
async fn row2719_mid_turn_history_write_failure_keeps_turn_running_and_marks_turn_end() {
    mid_turn_history_write_failure(false).await;
}

#[tokio::test]
async fn row2719_outline_reader_cannot_consume_the_turn_history_failure() {
    mid_turn_history_write_failure(true).await;
}

async fn mid_turn_history_write_failure(read_outline: bool) {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};

    let worktree = crate::test_support::TestWorktree::new("row2719-mid-turn-history-fail");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row2719-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    // The first batch schedules an immediate poll. Only the injected batches
    // may consume this turn's poll identity, never the inert adapter.
    app.providers_mut().use_manual_output_polls_for_tests();
    let run = inert_codex_settlement_run(&mut app, session.id(), agent.id(), "gpt-5.3-codex-spark");
    app.update_provider_run_projection(run.clone());
    // Bind the turn to the inert run without consulting the host's provider catalog.
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "finish turn\n".to_string(),
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("the prompt should start")
    else {
        panic!("the prompt should start immediately");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run.id().to_string()),
        run.provider_session_id().map(str::to_string),
    )
    .expect("the prompt should be delivered to the inert run");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());
    let history_store = app.history_store();
    let app = Arc::new(Mutex::new(app));
    let _pty_cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: run.id().to_string(),
    };
    let runtime = owned_runtime_state(&app).await;
    let snapshot = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    let prompt = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&snapshot, agent.id())
        .expect("the turn is running");
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: prompt.id().into(),
            run: Some(run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();

    let history_db =
        rusqlite::Connection::open(runtime.owned.operational_history_store.path()).unwrap();
    history_db
        .execute_batch(
            "CREATE TRIGGER reject_mid_turn_output BEFORE INSERT ON history_events
             WHEN NEW.content = 'mid-turn message'
             BEGIN SELECT RAISE(ABORT, 'simulated mid-turn timed out error'); END;",
        )
        .unwrap();
    drop(history_db);

    runtime
        .owned
        .structured_output_records
        .mark_poll_enqueued(run.id(), Some(prompt.id().to_string()));
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_output_poll_for_test(
            run.id().to_string(),
            Ok(Some(crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("assistant-mid".to_string()),
                    bytes: b"mid-turn message".to_vec(),
                }],
                completions: if read_outline {
                    Vec::new()
                } else {
                    vec![crate::provider::ProviderAssistantCompletion {
                        message_id: "msg-mid-1".to_string(),
                        completed_at_ms: crate::session::unix_epoch_ms(),
                    }]
                },
                prompt_completed: false,
                ..crate::provider::ProviderPromptSignalBatch::default()
            })),
        );

    runtime
        .pump_owned_structured_provider_output(session.id(), run.id(), Vec::new())
        .await
        .expect("mid-turn history failure must not bail");

    if read_outline {
        let read = crate::runtime::history_executor::execute_history_request(
            history_store,
            runtime.owned.operational_history_store.clone(),
            &runtime,
            &runtime.owned.config_projection,
            crate::local::LocalDaemonRequest::GetSessionHistoryOutline(
                crate::local::GetSessionHistoryOutlineRequest {
                    session_id: session.id().into(),
                    agent_ids: Some(vec![agent.id().into()]),
                    latest_prompt_count: Some(4),
                    cursor: None,
                    after_sequence: None,
                    include_prefetched_content: true,
                },
            ),
        )
        .await;
        assert!(read.is_err(), "the outline must observe the refused chunk");
        runtime
            .flush_provider_history(run.id())
            .await
            .expect("the reader drained the job");
    }

    let during = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&during, agent.id())
            .is_some(),
        "a mid-turn message history failure must keep the running turn alive"
    );

    runtime
        .owned
        .structured_output_records
        .mark_poll_enqueued(run.id(), Some(prompt.id().to_string()));
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_output_poll_for_test(
            run.id().to_string(),
            Ok(Some(crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("assistant-after".to_string()),
                    bytes: b"later output".to_vec(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            })),
        );

    runtime
        .pump_owned_structured_provider_output(session.id(), run.id(), Vec::new())
        .await
        .expect("turn end settles after remembered mid-turn history loss");

    let rows = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(session.id(), Some(agent.id()))
        .unwrap();
    assert!(rows.iter().any(|entry| entry.text == "later output"));
    assert!(!rows.iter().any(|entry| entry.text == "mid-turn message"));

    let after = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&after, agent.id())
        .is_none());
    let tasks = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(session.id()), Some(agent.id()))
        .unwrap();
    let ended = tasks
        .iter()
        .find(|task| task.prompt_id == prompt.id())
        .expect("task should exist");
    assert_eq!(ended.state, ExecutionState::Cancelled, "{ended:?}");
    assert_eq!(
        ended.reason,
        "The turn finished, but some of its messages could not be saved to history."
    );
    let settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(session.id(), agent.id(), prompt.id())
        .unwrap()
        .expect("settlement recorded");
    assert_eq!(
        settlement.metadata[crate::history::TURN_OUTCOME_METADATA_KEY]["kind"],
        "other"
    );
    assert_eq!(
        settlement.metadata[crate::history::TURN_OUTCOME_METADATA_KEY]["retryable"],
        false
    );
}

#[tokio::test]
async fn row2719_non_authoritative_settlement_surfaces_earlier_mid_turn_history_loss() {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    let worktree = crate::test_support::TestWorktree::new("row2719-non-auth-mid-turn-loss");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "row2719-non-auth-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "opencode",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .unwrap();
    app.update_provider_run_projection(run.clone());
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "finish via quiet settlement after mid-turn history loss",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("prompt should start");
    };
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: prompt.id().into(),
            run: Some(run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();

    let history_db =
        rusqlite::Connection::open(runtime.owned.operational_history_store.path()).unwrap();
    history_db
        .execute_batch(
            "CREATE TRIGGER reject_non_auth_mid_turn BEFORE INSERT ON history_events
             WHEN NEW.content = 'non-auth mid-turn output'
             BEGIN SELECT RAISE(ABORT, 'simulated sqlite busy'); END;",
        )
        .unwrap();
    drop(history_db);

    runtime
        .owned
        .structured_output_records
        .mark_poll_enqueued(run.id(), Some(prompt.id().to_string()));
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_output_poll_for_test(
            run.id().to_string(),
            Ok(Some(crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("assistant-non-auth".to_string()),
                    bytes: b"non-auth mid-turn output".to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "msg-non-auth-1".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: false,
                ..crate::provider::ProviderPromptSignalBatch::default()
            })),
        );

    runtime
        .pump_owned_structured_provider_output(session.id(), run.id(), Vec::new())
        .await
        .expect("mid-turn write failure must not bail");
    let during = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(
        runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&during, agent.id())
            .is_some(),
        "mid-turn write failure must keep turn alive before quiet settlement"
    );

    // Provider settles later with `prompt_completed = false` (quiet-period / non-authoritative end).
    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), false, false, true)
        .await
        .expect("non-authoritative settlement must finish with the remembered history loss");

    let after = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&after, agent.id())
        .is_none());
    let ended = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(session.id()), Some(agent.id()))
        .unwrap()
        .into_iter()
        .find(|task| task.prompt_id == prompt.id())
        .expect("task should exist");
    assert_eq!(ended.state, ExecutionState::Cancelled, "{ended:?}");
    assert_eq!(
        ended.reason,
        "The turn finished, but some of its messages could not be saved to history."
    );
    let settlement = runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(session.id(), agent.id(), prompt.id())
        .unwrap()
        .expect("settlement recorded");
    assert_eq!(
        settlement.metadata[crate::history::TURN_OUTCOME_METADATA_KEY]["kind"],
        "other"
    );
    assert_eq!(
        settlement.metadata[crate::history::TURN_OUTCOME_METADATA_KEY]["retryable"],
        false
    );
}
