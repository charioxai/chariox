// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

fn submit_delivered_prompt_fixture(
    app: &mut DaemonApp,
    session_id: &str,
    agent_id: &str,
    provider_run: &crate::provider::RuntimeProviderRun,
    prompt: crate::session::PromptQueueItem,
) -> crate::session::PromptQueueItem {
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session_id, prompt, false)
        .expect("prompt fixture should start")
    else {
        panic!("prompt fixture should start immediately");
    };
    app.mark_active_prompt_delivery(
        session_id,
        agent_id,
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(provider_run.id().to_string()),
        provider_run.provider_session_id().map(str::to_string),
    )
    .expect("prompt fixture should be delivered");
    crate::transport::flow_control::note_prompt_started(app, provider_run.id());
    prompt
}

#[tokio::test]
async fn provider_message_completion_without_prompt_completed_settles_after_quiet_drain() {
    let worktree = crate::test_support::TestWorktree::new("quiet-drain-provider-message");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-completion-quiet-drain",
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
                prompt_completed: false,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("completion batch with output should be accepted");
    assert_eq!(records.len(), 1);
    assert!(
        runtime
            .owned
            .session_snapshot(session.id())
            .expect("session snapshot should exist")
            .active_prompt_for_agent(agent.id())
            .is_some(),
        "completion with fresh output should wait for a quiet drain"
    );

    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch::default(),
        )
        .await
        .expect("quiet drain should settle prompt");

    let settled_session = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(
        settled_session
            .active_prompt_for_agent(agent.id())
            .is_none(),
        "assistant completion without prompt_completed should settle after quiet drain"
    );
}

#[tokio::test]
async fn codex_completion_output_does_not_settle_before_authoritative_turn_completion() {
    let worktree = crate::test_support::TestWorktree::new("quiet-drain-codex-completion");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("codex")),
        )
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-codex-terminal-gate",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "codex",
        "codex",
        "default",
        "gpt-5.6",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-codex-terminal-gate",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "test-codex-terminal-gate".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("ws://test-codex-runtime".to_string()),
        },
    );
    run.mark_running();
    spawn_inert_pty_for_run(&mut app, run.id());
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        "prompt-codex-terminal-gate",
        attachment.id(),
        agent.id(),
        "complete only after turn/completed",
        crate::session::PromptStatus::Queued,
    );
    let prompt = submit_delivered_prompt_fixture(&mut app, session.id(), agent.id(), &run, prompt);
    let active_prompt_id = prompt.id().to_string();
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run.id().to_string()),
        run.provider_session_id().map(str::to_string),
    )
    .expect("active prompt should be delivered before provider completion");
    let queued_prompt = crate::session::PromptQueueItem::new(
        "prompt-codex-terminal-gate-next",
        attachment.id(),
        agent.id(),
        "run only after turn/completed",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Queued { .. } = app
        .prompt_owner_submit_prepared_prompt(session.id(), queued_prompt, false)
        .expect("second prompt should queue")
    else {
        panic!("second prompt should remain queued");
    };

    let app = Arc::new(Mutex::new(app));
    let _pty_cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: run.id().to_string(),
    };
    let runtime = owned_runtime_state(&app).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("codex-assistant-output".to_string()),
                    bytes: b"assistant message completed".to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "codex-assistant-message".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                ..Default::default()
            },
        )
        .await
        .expect("assistant message completion should be accepted");
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch::default(),
        )
        .await
        .expect("quiet assistant output should remain non-authoritative");
    assert_eq!(
        runtime
            .owned
            .session_snapshot(session.id())
            .expect("session snapshot should exist")
            .active_prompt_for_agent(agent.id())
            .map(|prompt| prompt.id().to_string()),
        Some(active_prompt_id.clone()),
        "Codex assistant output must keep the current prompt active before turn/completed"
    );

    let in_flight_tool = runtime.owned.runtime_tool_call_activity.begin(
        [run.id().to_string()],
        runtime.owned.provider_output_deadlines.clone(),
    );
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch {
                prompt_completed: true,
                ..Default::default()
            },
        )
        .await
        .expect("authoritative turn completion should defer behind the in-flight tool");
    assert_eq!(
        runtime
            .owned
            .session_snapshot(session.id())
            .expect("deferred session snapshot should exist")
            .active_prompt_for_agent(agent.id())
            .map(|prompt| prompt.id().to_string()),
        Some(active_prompt_id.clone()),
        "authoritative completion must retain the active prompt while its tool is running"
    );
    drop(in_flight_tool);
    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), false, false, false)
        .await
        .expect("deferred authoritative turn completion should settle after the tool returns");
    let settled_session = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert_eq!(
        settled_session
            .active_prompt_for_agent(agent.id())
            .map(|prompt| prompt.prompt().to_string()),
        Some("run only after turn/completed".to_string()),
        "turn/completed should release the current prompt and advance exactly one queued prompt"
    );
}

#[tokio::test]
async fn codex_turn_completion_survives_dispatching_delivery_retry() {
    let worktree = crate::test_support::TestWorktree::new("codex-dispatching-completion");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-codex-dispatching-completion",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "codex",
        "codex",
        "default",
        "gpt-5.6",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-codex-dispatching-completion",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "test-codex-dispatching-completion".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("ws://test-codex-dispatching-completion".to_string()),
        },
    );
    run.mark_running();
    spawn_inert_pty_for_run(&mut app, run.id());
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        "prompt-codex-dispatching-completion",
        attachment.id(),
        agent.id(),
        "finish after delivery acknowledgement",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start")
    else {
        panic!("prompt should start immediately");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Dispatching,
        Some(run.id().to_string()),
        run.provider_session_id().map(str::to_string),
    )
    .expect("prompt should enter durable dispatch");

    let app = Arc::new(Mutex::new(app));
    let _pty_cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: run.id().to_string(),
    };
    let runtime = owned_runtime_state(&app).await;
    runtime.owned.note_prompt_started(run.id());
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch {
                prompt_completed: true,
                ..Default::default()
            },
        )
        .await
        .expect("authoritative completion should be retained during dispatch");
    let dispatching_session = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should remain available during dispatch");
    assert!(runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&dispatching_session, agent.id())
        .expect("dispatching prompt should remain active")
        .delivery_pending());

    runtime
        .owned
        .mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Delivered,
            Some(run.id().to_string()),
            run.provider_session_id().map(str::to_string),
        )
        .expect("provider acknowledgement should complete prompt delivery");
    runtime
        .settle_owned_provider_prompt(session.id(), run.id(), false, false, false)
        .await
        .expect("retained turn completion should settle after delivery acknowledgement");
    let settled_session = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist after settlement");
    assert!(
        settled_session
            .active_prompt_for_agent(agent.id())
            .is_none(),
        "authoritative completion received during Dispatching must survive delivery retry"
    );
}

#[tokio::test]
async fn metaagent_quiet_drain_settlement_recovers_orphaned_task() {
    let worktree = crate::test_support::TestWorktree::new("quiet-drain-metaagent");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent = app
        .agents_mut()
        .activate_agent_meta_mode(agent.id(), None)
        .expect("agent should enter meta mode");
    app.sessions_mut()
        .start_or_update_metaagent_task(
            session.id(),
            agent.id(),
            "Verify quiet-drain settlement does not orphan an active Meta task.",
        )
        .expect("metaagent task should start");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-meta-completion-quiet-drain",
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
        "continue the active task\n",
        Vec::new(),
    )
    .expect("prompt should start");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("assistant-final".to_string()),
                    bytes: b"meta turn output".to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "assistant-final".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: false,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("completion batch with output should be accepted");
    assert!(
        runtime
            .owned
            .metaagent_events
            .list(agent.id(), Some("metaagent.task.orphaned"), None, 10)
            .is_empty(),
        "fresh assistant output should not inject orphan recovery before provider completion"
    );

    tokio::time::sleep(std::time::Duration::from_millis(75)).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch::default(),
        )
        .await
        .expect("quiet drain should settle prompt");

    assert_eq!(
        runtime
            .owned
            .metaagent_events
            .list(agent.id(), Some("metaagent.task.orphaned"), None, 10)
            .len(),
        1,
        "a settled Meta turn with an active task must request a final task decision"
    );
}

#[tokio::test]
async fn provider_quiet_gap_does_not_settle_without_completion_signal() {
    let worktree = crate::test_support::TestWorktree::new("quiet-drain-provider-gap");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-quiet-gap",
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
        "long quiet turn\n",
        Vec::new(),
    )
    .expect("prompt should start");

    if let Some(state) = app.prompt_activity.write().get_mut(run.id()) {
        state.saw_response_content = true;
        state.last_output_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(5));
    } else {
        panic!("prompt activity should exist for the active run");
    }

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let settlement = runtime
        .settle_owned_provider_prompt(session.id(), run.id(), false, false, false)
        .await
        .expect("quiet provider poll should be accepted");
    assert!(settlement.had_active_prompt);
    assert!(!settlement.started_next_prompt);

    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(session_state.active_prompt_for_agent(agent.id()).is_some());
    let activity = runtime.agent_activity_for_session(&session_state);
    let agent_activity = activity
        .get(agent.id())
        .expect("agent activity should be projected");
    assert_eq!(
        agent_activity.status,
        crate::runtime::projection::AgentRuntimeStatus::Working
    );
    assert_eq!(
        agent_activity.prompt_status,
        crate::runtime::projection::AgentPromptRuntimeStatus::Running
    );
    assert!(agent_activity.busy);
    assert!(agent_activity.active_turn.is_some());
}

#[tokio::test]
async fn workflow_prompt_with_completed_tool_advances_when_output_pump_consumed_completion_signal()
{
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
    let worktree = crate::test_support::TestWorktree::new("quiet-drain-workflow-tool");
    let (session, first_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let second_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "codex").with_alias("second"),
        )
        .expect("second agent should spawn");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(first_agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(run.clone());

    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("completion-gate".to_string()))
        .expect("workflow should be created");
    let first_node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), first_agent.id())
        .expect("first node should be added");
    let second_node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), second_agent.id())
        .expect("second node should be added");
    app.sessions_mut()
        .add_workflow_edge(
            session.id(),
            workflow.id(),
            first_node.id(),
            second_node.id(),
            None,
            None,
        )
        .expect("edge should be added");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            first_node.id(),
            Some("entry".to_string()),
        )
        .expect("endpoint should be created");
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("run the workflow".to_string()),
        )
        .expect("workflow run should be created");
    let node_run_id = workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            workflow_run.id(),
            &node_run_id,
            format!("workflow-ack:{node_run_id}"),
            "workflow node prompt".to_string(),
            None,
            None,
        )
        .expect("workflow turn should be prepared");
    app.sessions_mut()
        .start_workflow_node_run(session.id(), workflow_run.id(), &node_run_id)
        .expect("workflow node run should start");
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
        first_agent.id(),
        "workflow node prompt".to_string(),
        crate::session::PromptStatus::Queued,
    )
    .with_workflow_context(workflow_run.id(), &node_run_id);
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("workflow prompt should start")
    else {
        panic!("workflow prompt should start immediately");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        first_agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run.id().to_string()),
        run.provider_session_id().map(str::to_string),
    )
    .expect("workflow prompt should be delivered before provider completion");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![
                    crate::provider::ProviderPromptChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderTool,
                        merge_key: Some("workflow-ack-call".to_string()),
                        bytes: br#"{"id":"workflow-ack-call","tool":"ack_workflow_turn","status":"running"}"#
                            .to_vec(),
                    },
                    crate::provider::ProviderPromptChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderTool,
                        merge_key: Some("workflow-ack-call".to_string()),
                        bytes: br#"{"id":"workflow-ack-call","tool":"ack_workflow_turn","status":"completed"}"#
                            .to_vec(),
                    },
                    crate::provider::ProviderPromptChunk {
                        kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                        merge_key: Some("assistant-final".to_string()),
                        bytes: b"```".to_vec(),
                    },
                ],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "assistant-final".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("partial structured output should be accepted");

    tokio::time::sleep(std::time::Duration::from_millis(60)).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch::default(),
        )
        .await
        .expect("quiet poll should keep waiting for late structured output");

    let partial_session = runtime
        .owned
        .session_snapshot(session.id())
        .expect("partial session snapshot should exist");
    assert!(
        partial_session
            .active_prompt_for_agent(first_agent.id())
            .is_some(),
        "a partial structured block must not fail or settle the workflow prompt"
    );

    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("assistant-final".to_string()),
                    bytes: br#"json
{"summary":"sent","output":{"message":"{\"value\":1842}"}}
```"#
                        .to_vec(),
                }],
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("late structured output should be accepted");
    let provider_output = runtime
        .owned
        .operational_history_store
        .load_session_history_entries(session.id(), Some(first_agent.id()))
        .expect("workflow output history should load")
        .into_iter()
        .filter(|entry| {
            entry.provider_run_id.as_deref() == Some(run.id())
                && entry.kind == crate::history::SessionHistoryEntryKind::ProviderOutput
        })
        .map(|entry| entry.text)
        .collect::<String>();
    assert_eq!(
        provider_output,
        "```json\n{\"summary\":\"sent\",\"output\":{\"message\":\"{\\\"value\\\":1842}\"}}\n```"
    );
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    runtime
        .owned
        .structured_output_records
        .mark_poll_enqueued(run.id(), Some("prompt-1".to_string()));
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_output_poll_for_test(run.id().to_string(), Ok(None));
    runtime
        .pump_owned_structured_provider_output(session.id(), run.id(), Vec::new())
        .await
        .expect("output pump should settle after consuming the completion signal");

    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(
        session_state
            .active_prompt_for_agent(first_agent.id())
            .is_none(),
        "workflow prompt must settle after assistant completion drains"
    );
    let resolved_run = session_state
        .workflow_run(workflow_run.id())
        .expect("workflow run should exist");
    assert_eq!(
        resolved_run.node_runs()[0].status(),
        crate::session::WorkflowNodeRunStatus::Completed
    );
    assert_eq!(
        resolved_run.status(),
        crate::session::WorkflowRunStatus::Waiting
    );
    assert_eq!(resolved_run.node_runs().len(), 2);
    assert_eq!(
        resolved_run.node_runs()[1].status(),
        crate::session::WorkflowNodeRunStatus::Ready
    );
    // Released means retiring: kernel maintenance finishes a retirement one attempt left pending.
    crate::test_support::finish_provider_retirements_shared(&app).await;
    assert!(
        !app.lock().await.pty().has_process(run.id()),
        "a completed workflow provider run must release its managed PTY before a later run can launch with fresh runtime credentials"
    );

    runtime
        .owned
        .durable_state_store
        .load_events_by_kind("workflow.runtime.updated")
        .expect("durable workflow events should load")
        .into_iter()
        .rev()
        .find(|event| {
            event.subject_id.as_deref() == Some(session.id())
                && event
                    .payload
                    .get("reason")
                    .and_then(serde_json::Value::as_str)
                    == Some("workflow_prompt_completed")
        })
        .expect("workflow completion should persist a bounded transition");
    let durable_run = runtime
        .owned
        .durable_state_store
        .resolve_workflow_run(session.host_daemon_id(), session.id(), workflow_run.id())
        .expect("durable workflow run should load")
        .expect("durable workflow run should exist");
    assert_eq!(
        durable_run.node_runs()[0].status(),
        crate::session::WorkflowNodeRunStatus::Completed,
        "a kernel restart must not restore the completed node as running"
    );
    assert_eq!(
        durable_run.status(),
        crate::session::WorkflowRunStatus::Waiting
    );
    assert_eq!(durable_run.node_runs().len(), 2);
    assert_eq!(
        durable_run.node_runs()[1].status(),
        crate::session::WorkflowNodeRunStatus::Ready,
        "a kernel restart must preserve the advanced downstream node"
    );
}

#[tokio::test]
async fn workflow_output_follow_up_cases() {
    {
        eprintln!("case: workflow_missing_output_gets_one_follow_up_before_failure");
        assert_workflow_output_follow_up(false, false, false, HelperWait::None, false).await;
    }
    {
        eprintln!("case: workflow_missing_output_follow_up_can_complete_run");
        assert_workflow_output_follow_up(false, true, false, HelperWait::None, false).await;
    }
    {
        eprintln!("case: workflow_valid_first_output_sends_no_follow_up");
        assert_workflow_output_follow_up(true, false, false, HelperWait::None, false).await;
    }
    {
        eprintln!("case: workflow_missing_output_with_helpers_still_fails_after_one_follow_up");
        assert_workflow_output_follow_up(false, false, true, HelperWait::None, false).await;
    }
    {
        eprintln!("case: workflow_yield_wait_preserves_supervision_until_helper_completes");
        assert_workflow_output_follow_up(false, true, true, HelperWait::FirstTurn, false).await;
    }
    {
        eprintln!("case: workflow_retried_exhausted_reminder_completion_still_fails_node");
        assert_workflow_output_follow_up(false, false, true, HelperWait::None, true).await;
    }
    {
        eprintln!("case: workflow_yield_during_reminder_keeps_supervision_until_helper_completes");
        assert_workflow_output_follow_up(false, true, true, HelperWait::Reminder, false).await;
    }
}

/// Which turn of the node Yields on the live helper.
#[derive(Clone, Copy, PartialEq)]
enum HelperWait {
    None,
    FirstTurn,
    Reminder,
}

async fn assert_workflow_output_follow_up(
    valid_first: bool,
    valid_follow_up: bool,
    helpers: bool,
    wait: HelperWait,
    fail_reminder_completion_once: bool,
) {
    let wait_for_helper = wait == HelperWait::FirstTurn;
    let yield_in_reminder = wait == HelperWait::Reminder;
    let worktree = crate::test_support::TestWorktree::new("quiet-drain-workflow-no-output");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = helpers;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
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

    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("missing-output-failure".to_string()))
        .expect("workflow should be created");
    let node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent.id())
        .expect("node should be added");
    app.sessions_mut()
        .set_workflow_node_can_complete_run(session.id(), workflow.id(), node.id(), true)
        .expect("node should be allowed to complete the run");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node.id(),
            Some("entry".to_string()),
        )
        .expect("endpoint should be created");
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("return challenge RUNTIME-FAILURE".to_string()),
        )
        .expect("workflow run should be created");
    let first_node_run_id = workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            workflow_run.id(),
            &first_node_run_id,
            format!("workflow-ack:{first_node_run_id}"),
            "workflow node prompt".to_string(),
            None,
            None,
        )
        .expect("workflow turn should be prepared");
    app.sessions_mut()
        .start_workflow_node_run(session.id(), workflow_run.id(), &first_node_run_id)
        .expect("workflow node run should start");
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
        agent.id(),
        "workflow node prompt".to_string(),
        crate::session::PromptStatus::Queued,
    )
    .with_workflow_context(workflow_run.id(), &first_node_run_id);
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("workflow prompt should start")
    else {
        panic!("workflow prompt should start immediately");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run.id().to_string()),
        run.provider_session_id().map(str::to_string),
    )
    .expect("workflow prompt should be delivered before provider completion");
    app.operational_history_store()
        .append_transcript(
            &crate::history::SessionHistoryEntry::user_prompt(
                session.id(),
                prompt.source_attachment_id(),
                agent.id(),
                prompt.prompt(),
            ),
            crate::history::HistoryEventTurnContext {
                session_id: Some(session.id().to_string()),
                agent_id: Some(agent.id().to_string()),
                turn_id: Some(prompt.id().to_string()),
                prompt_id: Some(prompt.id().to_string()),
                provider_run_id: Some(run.id().to_string()),
                ..crate::history::HistoryEventTurnContext::default()
            },
        )
        .expect("workflow prompt history entry should record");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    // Queue promotion hands the started node its worktree claim.
    let claim_id = runtime.owned.workflow_dispatch_claim_id(
        session.id(),
        workflow_run.id(),
        &first_node_run_id,
    );
    runtime
        .owned
        .acquire_workflow_node_workspace_claim(
            session.id(),
            &claim_id,
            agent.id(),
            workflow_run.id(),
            &first_node_run_id,
        )
        .expect("the started node should own its worktree claim");
    if helpers {
        runtime
            .owned
            .ensure_agent_task(session.id(), agent.id(), &prompt, Some(run.id()))
            .unwrap();
        runtime
            .owned
            .durable_state_store
            .agent_lifecycle(
                crate::durable_state::agent_lifecycle::Operation::RegisterObligation {
                    owner: session.owner_user_id().into(),
                    room: session.id().into(),
                    agent: agent.id().into(),
                    prompt: prompt.id().into(),
                    run: Some(run.id().into()),
                    id: "helper".into(),
                    kind: "delegate".into(),
                    resource: Some("helper-agent".into()),
                    now: crate::session::unix_epoch_ms(),
                },
            )
            .unwrap();
    }

    if wait_for_helper {
        yield_on_helper(&runtime, session.id(), agent.id(), prompt.id(), prompt.id());
    }

    if valid_first {
        runtime
            .owned
            .session_store
            .write()
            .submit_workflow_run_final_output(
                session.id(),
                workflow_run.id(),
                &first_node_run_id,
                crate::session::WorkflowOutputPayload::new("{}", Vec::new()),
                true,
                None,
            )
            .unwrap();
    }
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("assistant-without-structured-output".to_string()),
                    bytes: b"I finished the workflow.".to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "assistant-without-structured-output".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: false,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("plain completion should be accepted while output drains");
    tokio::time::sleep(std::time::Duration::from_millis(
        crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 75,
    ))
    .await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch::default(),
        )
        .await
        .expect("quiet drain should settle into a visible failure");

    if wait_for_helper {
        assert_yield_waits_then_helper_completes(
            &runtime,
            session.id(),
            agent.id(),
            workflow_run.id(),
            0,
        )
        .await;
    }

    if !valid_first {
        let waiting = runtime.owned.session_snapshot(session.id()).unwrap();
        let follow_up = waiting
            .active_prompt_for_agent(agent.id())
            .expect("first missing output must receive a follow-up");
        assert_ne!(follow_up.id(), prompt.id());
        assert_eq!(
            follow_up.workflow_node_run_id(),
            Some(first_node_run_id.as_str())
        );
        assert_eq!(
            follow_up
                .hidden_system_context()
                .contains("Your turn ended without"),
            !wait_for_helper
        );
        assert!(
            !follow_up.prompt().trim().is_empty()
                && crate::session::is_internal_prompt_echo_id(follow_up.id()),
            "the provider cue must be nonempty and its echo internal"
        );
        assert_eq!(
            waiting.workflow_run(workflow_run.id()).unwrap().status(),
            crate::session::WorkflowRunStatus::Running
        );
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(run.id())
                .unwrap()
                .state(),
            crate::provider::ProviderRunState::Running
        );
        wait_for_delivered_prompt(&runtime, session.id(), agent.id()).await;
        if yield_in_reminder {
            yield_on_helper(
                &runtime,
                session.id(),
                agent.id(),
                prompt.id(),
                follow_up.id(),
            );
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
                .unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(
                crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 75,
            ))
            .await;
            runtime
                .apply_owned_structured_output_batch(
                    session.id(),
                    run.id(),
                    Vec::new(),
                    Default::default(),
                )
                .await
                .unwrap();
            assert_yield_waits_then_helper_completes(
                &runtime,
                session.id(),
                agent.id(),
                workflow_run.id(),
                1,
            )
            .await;
            wait_for_delivered_prompt(&runtime, session.id(), agent.id()).await;
        }
        if valid_follow_up {
            runtime
                .owned
                .session_store
                .write()
                .submit_workflow_run_final_output(
                    session.id(),
                    workflow_run.id(),
                    &first_node_run_id,
                    crate::session::WorkflowOutputPayload::new("{}", Vec::new()),
                    true,
                    None,
                )
                .unwrap();
        }
        if fail_reminder_completion_once {
            fail_exhausted_reminder_completion_once(
                &runtime,
                session.id(),
                agent.id(),
                run.id(),
                workflow_run.id(),
                follow_up.id(),
            )
            .await;
        }
        runtime
            .apply_owned_structured_output_batch(
                session.id(),
                run.id(),
                Vec::new(),
                crate::provider::ProviderPromptSignalBatch {
                    chunks: if wait != HelperWait::None {
                        vec![crate::provider::ProviderPromptChunk {
                            kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                            merge_key: Some("helper-result".into()),
                            bytes: b"Helper finished; final workflow output submitted.".to_vec(),
                        }]
                    } else {
                        Vec::new()
                    },
                    prompt_completed: true,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(
            crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 75,
        ))
        .await;
        runtime
            .apply_owned_structured_output_batch(
                session.id(),
                run.id(),
                Vec::new(),
                Default::default(),
            )
            .await
            .unwrap();
    }
    let follow_ups = runtime
        .owned
        .durable_state_store
        .load_events_by_kind("workflow.runtime.updated")
        .unwrap()
        .iter()
        .filter(|event| event.payload["reason"] == "workflow_output_follow_up")
        .count();
    assert_eq!(follow_ups, usize::from(!valid_first && !wait_for_helper));
    if wait != HelperWait::None {
        let task = runtime
            .owned
            .durable_state_store
            .agent_tasks(Some(session.id()), Some(agent.id()))
            .unwrap()
            .remove(0);
        assert_eq!(
            task.state,
            crate::durable_state::agent_lifecycle::ExecutionState::Done,
            "helper completion must settle the task: {}",
            task.reason
        );
    }
    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("failed workflow session should resolve");
    // A run that failed stays in the snapshot until the person opens it: it needs them.
    assert!(session_state
        .workflow_run(workflow_run.id())
        .is_none_or(|run| run.attention()));
    assert!(session_state.active_prompt_for_agent(agent.id()).is_none());
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .expect("provider run should exist")
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    let durable_run = runtime
        .owned
        .durable_state_store
        .resolve_workflow_run(session.host_daemon_id(), session.id(), workflow_run.id())
        .expect("durable workflow run should load")
        .expect("workflow settlement should persist the run");
    assert_eq!(
        durable_run.status(),
        if valid_first || valid_follow_up {
            crate::session::WorkflowRunStatus::Completed
        } else {
            crate::session::WorkflowRunStatus::Failed
        }
    );
    assert_eq!(durable_run.node_runs().len(), 1);
    assert_eq!(
        durable_run.node_runs()[0].status(),
        if valid_first || valid_follow_up {
            crate::session::WorkflowNodeRunStatus::Completed
        } else {
            crate::session::WorkflowNodeRunStatus::Failed
        }
    );
    assert_eq!(
        durable_run.final_output().is_some(),
        valid_first || valid_follow_up
    );
    assert_eq!(
        durable_run.failure_events().iter().any(|event| {
            event.kind() == crate::session::WorkflowFailureKind::MissingStructuredOutput
                && event.source_node_run_id() == first_node_run_id
                && event.message()
                    == "provider completed workflow turn without a validated workflow output"
        }),
        !valid_first && !valid_follow_up
    );
    assert!(
        runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(session.id(), agent.id(), prompt.id())
            .expect("original workflow prompt settlement should query")
            .is_some(),
        "original workflow prompt {} must be settled when the workflow turn ends",
        prompt.id()
    );
    let crate::local::LocalDaemonResponse::SessionHistoryOutline { agents, .. } =
        crate::runtime::history_requests::execute_session_history_outline_request(
            runtime.owned.operational_history_store.clone(),
            crate::local::GetSessionHistoryOutlineRequest {
                session_id: session.id().to_string(),
                agent_ids: Some(vec![agent.id().to_string()]),
                latest_prompt_count: Some(4),
                after_sequence: None,
                include_prefetched_content: false,
                cursor: None,
            },
        )
        .await
        .expect("workflow session outline should load")
    else {
        panic!("expected session history outline");
    };
    let turn = agents[0]
        .turns
        .iter()
        .find(|turn| turn.turn_id == prompt.id())
        .expect("original workflow prompt must appear in the outline");
    assert_eq!(
        turn.lifecycle,
        crate::local::SessionHistoryOutlineTurnLifecycle::Completed,
        "ended workflow turn {} must not remain open (Writing) in the outline",
        prompt.id()
    );
}

/// The reminder turn ends without output or a wait while its helper
/// obligation is live, and the first durable completion write fails. The retry
/// must still end the node, although the first attempt already moved the task
/// ledger to Blocked.
async fn fail_exhausted_reminder_completion_once(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    run_id: &str,
    workflow_run_id: &str,
    reminder_id: &str,
) {
    let connection = rusqlite::Connection::open(runtime.owned.durable_state_store.path())
        .expect("durable database should open for failure injection");
    connection
        .execute_batch(
            "CREATE TRIGGER fail_exhausted_reminder_completion
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'workflow.runtime.updated'
             BEGIN
               SELECT RAISE(FAIL, 'injected reminder completion failure');
             END;",
        )
        .expect("completion failure trigger should install");
    let error = runtime
        .settle_owned_provider_prompt(session_id, run_id, true, false, true)
        .await
        .expect_err("the failed durable write must reject the reminder settlement");
    assert!(
        error
            .to_string()
            .contains("injected reminder completion failure"),
        "{error}"
    );
    let task = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(session_id), Some(agent_id))
        .unwrap()
        .into_iter()
        .find(|task| task.prompt_id == reminder_id)
        .expect("the reminder turn keeps its task");
    assert_eq!(
        task.state,
        crate::durable_state::agent_lifecycle::ExecutionState::Blocked,
        "the first attempt must leave the exhausted task blocked: {}",
        task.reason
    );
    assert!(
        runtime
            .owned
            .session_snapshot(session_id)
            .unwrap()
            .workflow_run(workflow_run_id)
            .is_some(),
        "the failed write must leave the run for the retry"
    );
    connection
        .execute_batch("DROP TRIGGER fail_exhausted_reminder_completion;")
        .expect("completion failure trigger should clear");
}

/// A turn that Yielded on a live helper settles to Waiting; the helper's
/// completion wakes the task through its inbox.
async fn assert_yield_waits_then_helper_completes(
    runtime: &KernelRuntimeState,
    session: &str,
    agent: &str,
    workflow_run: &str,
    follow_ups: usize,
) {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    let store = &runtime.owned.durable_state_store;
    let waiting = runtime.owned.session_snapshot(session).unwrap();
    assert!(
        waiting.active_prompt_for_agent(agent).is_none(),
        "a yielded workflow turn must settle without admitting another reminder"
    );
    let task = store
        .agent_tasks(Some(session), Some(agent))
        .unwrap()
        .remove(0);
    assert_eq!(task.state, ExecutionState::Waiting);
    assert!(task.wait.is_some());
    assert!(
        !runtime
            .owned
            .prompt_workspace_claims
            .any_matching(|claim| claim.operation == "workflow_node_dispatch"),
        "WFCLAIM-02: the ended turn releases the node's worktree claim while its task waits"
    );
    assert!(waiting
        .workflow_run(workflow_run)
        .unwrap()
        .failure_events()
        .is_empty());
    assert!(store
        .load_events_by_kind("workflow.runtime.updated")
        .unwrap()
        .iter()
        .any(|event| event.payload["reason"] == "workflow_task_waiting"));
    assert_eq!(
        store
            .load_events_by_kind("workflow.runtime.updated")
            .unwrap()
            .iter()
            .filter(|event| event.payload["reason"] == "workflow_output_follow_up")
            .count(),
        follow_ups
    );
    store
        .agent_lifecycle(Operation::SourceOutcome {
            room: session.into(),
            source: "helper-agent".into(),
            occurrence: "completed".into(),
            success: true,
            public_answer: Some(serde_json::json!({"excerpt":"helper finished"})),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    Box::pin(runtime.deliver_agent_inbox(session, agent))
        .await
        .unwrap();
    let event = store.agent_inbox(session, agent, 0).unwrap().remove(0);
    assert_eq!(event.state, "handled");
    store
        .agent_lifecycle(Operation::Ack {
            room: session.into(),
            agent: agent.into(),
            sequence: event.sequence,
            handled: true,
            now: crate::session::unix_epoch_ms(),
            reader: None,
        })
        .unwrap();
}

/// Subscribe and Yield on the live helper from the turn of `prompt_id`, which
/// belongs to the task `task_id` (they differ in a reminder turn).
fn yield_on_helper(
    runtime: &KernelRuntimeState,
    session: &str,
    agent: &str,
    task_id: &str,
    prompt_id: &str,
) {
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation, Registration};
    let store = &runtime.owned.durable_state_store;
    store
        .agent_lifecycle(Operation::Subscribe {
            task: task_id.into(),
            prompt: prompt_id.into(),
            registration: Registration {
                id: "helper-wait".into(),
                task_id: task_id.into(),
                source_id: "helper-agent".into(),
                obligation_id: Some("helper".into()),
                source_cursor: 0,
                live: true,
                peer: false,
            },
        })
        .unwrap();
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(Operation::Yield {
            task: task_id.into(),
            prompt: prompt_id.into(),
            registrations: vec!["helper-wait".into()],
            cursor: 0,
            deadline: Some(now + 60_000),
            reason: "Wait for helper result".into(),
            now,
        })
        .unwrap();
    let task = store
        .agent_tasks(Some(session), Some(agent))
        .unwrap()
        .remove(0);
    assert_eq!(task.state, ExecutionState::Working);
    assert!(
        task.wait.is_some(),
        "Yield is recorded before native settlement"
    );
}

async fn wait_for_delivered_prompt(runtime: &KernelRuntimeState, session: &str, agent: &str) {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let state = runtime.owned.session_snapshot(session).unwrap();
            if state.active_prompt_for_agent(agent).is_some_and(|p| {
                p.durable_delivery_phase()
                    == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
            }) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("normal prompt path must deliver the prompt");
}

#[tokio::test]
async fn runtime_owned_invalid_handoff_fails_without_automatic_retry() {
    let worktree = crate::test_support::TestWorktree::new("quiet-drain-invalid-handoff");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, classifier_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let specialist_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "codex").with_alias("specialist"),
        )
        .expect("specialist should spawn");
    let provider_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(classifier_agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(provider_run.clone());

    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("runtime-handoff-failure".to_string()))
        .expect("workflow should be created");
    let classifier = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), classifier_agent.id())
        .expect("classifier node should be added");
    let specialist = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), specialist_agent.id())
        .expect("specialist node should be added");
    let schema = std::env::temp_dir().join(format!(
        "chariox-runtime-owned-handoff-{}-{}.json",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    std::fs::write(
        &schema,
        r#"{"type":"object","required":["task"],"properties":{"task":{"type":"string"}},"additionalProperties":false}"#,
    )
    .expect("schema should write");
    let edge = app
        .sessions_mut()
        .add_workflow_edge(
            session.id(),
            workflow.id(),
            classifier.id(),
            specialist.id(),
            Some(schema.to_string_lossy().to_string()),
            Some(crate::session::WorkflowHandoffValidationPolicy::Halt),
        )
        .expect("classifier should connect to specialist");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            classifier.id(),
            Some("entry".to_string()),
        )
        .expect("endpoint should be created");
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("classify runtime task".to_string()),
        )
        .expect("workflow run should be created");
    let first_node_run_id = workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            workflow_run.id(),
            &first_node_run_id,
            format!("workflow-ack:{first_node_run_id}"),
            "workflow classifier prompt".to_string(),
            None,
            None,
        )
        .expect("classifier turn should be prepared");
    app.sessions_mut()
        .start_workflow_node_run(session.id(), workflow_run.id(), &first_node_run_id)
        .expect("classifier should start");
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
        classifier_agent.id(),
        "workflow classifier prompt".to_string(),
        crate::session::PromptStatus::Queued,
    )
    .with_workflow_context(workflow_run.id(), &first_node_run_id);
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("classifier prompt should start")
    else {
        panic!("classifier prompt should start immediately");
    };
    app.mark_active_prompt_delivery(
        session.id(),
        classifier_agent.id(),
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(provider_run.id().to_string()),
        provider_run.provider_session_id().map(str::to_string),
    )
    .expect("classifier prompt should be delivered before provider completion");
    crate::transport::flow_control::note_prompt_started(&mut app, provider_run.id());

    let output = format!(
        "```json\n{{\"summary\":\"classified\",\"workflow_handoffs\":[{{\"edge_id\":\"{}\",\"output\":{{\"message\":{{\"wrong\":true}}}}}}],\"output\":{{\"message\":\"plain classifier note\"}}}}\n```",
        edge.id()
    );
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            provider_run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("invalid-handoff-output".to_string()),
                    bytes: output.into_bytes(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "invalid-handoff-output".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("invalid handoff output should begin settling");
    runtime
        .settle_owned_provider_prompt(session.id(), provider_run.id(), true, false, false)
        .await
        .expect("invalid handoff completion should request settlement");
    tokio::time::sleep(std::time::Duration::from_millis(
        crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 75,
    ))
    .await;
    runtime
        .settle_owned_provider_prompt(session.id(), provider_run.id(), false, false, true)
        .await
        .expect("invalid handoff should settle into a visible failure");

    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("failed workflow session should resolve");
    // A run that failed stays in the snapshot until the person opens it: it needs them.
    assert!(session_state
        .workflow_run(workflow_run.id())
        .is_none_or(|run| run.attention()));
    let resolved_run = runtime
        .owned
        .durable_state_store
        .resolve_workflow_run(session.host_daemon_id(), session.id(), workflow_run.id())
        .expect("durable workflow run should load")
        .expect("failed workflow run should be saved");
    assert_eq!(
        resolved_run.status(),
        crate::session::WorkflowRunStatus::Failed
    );
    assert_eq!(resolved_run.node_runs().len(), 1);
    assert_eq!(
        resolved_run.node_runs()[0].status(),
        crate::session::WorkflowNodeRunStatus::Failed
    );
    assert!(resolved_run
        .node_runs()
        .iter()
        .all(|node_run| node_run.node_id() != specialist.id()));
    assert!(resolved_run
        .messages()
        .iter()
        .all(|message| message.message_type() != "handoff"));
    assert!(resolved_run.failure_events().iter().any(|event| {
        event.kind() == crate::session::WorkflowFailureKind::OutputValidationFailed
            && event.source_node_run_id() == first_node_run_id
    }));
    assert!(session_state
        .active_prompt_for_agent(classifier_agent.id())
        .is_none());
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(provider_run.id())
            .expect("provider run should exist")
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    std::fs::remove_file(schema).ok();
}

#[tokio::test]
async fn workflow_reasoning_records_thinking_from_prompt_owner_context() {
    let worktree = crate::test_support::TestWorktree::new("quiet-drain-workflow-reasoning");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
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

    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("thinking-trace".to_string()))
        .expect("workflow should be created");
    let node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent.id())
        .expect("node should be added");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node.id(),
            Some("entry".to_string()),
        )
        .expect("endpoint should be created");
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("run the workflow".to_string()),
        )
        .expect("workflow run should be created");
    let node_run_id = workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            workflow_run.id(),
            &node_run_id,
            format!("workflow-ack:{node_run_id}"),
            "workflow node prompt".to_string(),
            None,
            None,
        )
        .expect("workflow turn should be prepared");
    app.sessions_mut()
        .start_workflow_node_run(session.id(), workflow_run.id(), &node_run_id)
        .expect("workflow node run should start");
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
        agent.id(),
        "workflow node prompt".to_string(),
        crate::session::PromptStatus::Queued,
    )
    .with_workflow_context(workflow_run.id(), &node_run_id);
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("workflow prompt should start");
    app.sessions
        .mirror_agent_prompt_state(session.id(), agent.id(), None, VecDeque::new())
        .expect("session mirror should be cleared for regression coverage");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderReasoning,
                    merge_key: Some("thinking-1".to_string()),
                    bytes: b"real provider reasoning".to_vec(),
                }],
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("structured reasoning should be accepted");

    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    let node_run = session_state
        .workflow_run(workflow_run.id())
        .and_then(|run| {
            run.node_runs()
                .iter()
                .find(|node_run| node_run.id() == node_run_id)
        })
        .expect("workflow node run should exist");
    assert_eq!(node_run.thinking_traces().len(), 1);
    assert_eq!(
        node_run.thinking_traces()[0].message(),
        "real provider reasoning"
    );
}

#[tokio::test]
async fn pty_quiet_settlement_reschedules_short_deadline_when_checked_early() {
    let worktree = crate::test_support::TestWorktree::new("pty-quiet-early-recheck");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-pty-early-recheck",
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
                "native-tui-idle",
            )
            .with_agent_id(agent.id()),
        )
        .expect("dev-stub PTY run should launch");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        "prompt-pty-early-recheck",
        attachment.id(),
        agent.id(),
        "hello",
        crate::session::PromptStatus::Running,
    );
    submit_delivered_prompt_fixture(&mut app, session.id(), agent.id(), &run, prompt);

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    // Simulate a response chunk having just arrived (< 50ms ago) and its quiet
    // deadline being popped slightly early (e.g. due to wall-clock ms truncation
    // or an unrelated wake).
    runtime.owned.note_prompt_response_content(run.id());
    runtime.owned.provider_output_deadlines.clear(run.id());

    let before_ms = crate::session::unix_epoch_ms();
    runtime
        .pump_owned_provider_output(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            false,
        )
        .await
        .expect("early empty PTY poll should succeed");

    let next_due = runtime
        .owned
        .provider_output_deadlines
        .next_due_at_ms()
        .expect("early quiet check must keep a follow-up deadline scheduled");
    assert!(
        next_due <= before_ms.saturating_add(500),
        "early quiet check must reschedule within the short quiet window, not the 10-minute idle recheck (delta={}ms)",
        next_due.saturating_sub(before_ms),
    );
}

#[tokio::test]
async fn workflow_proof_check_holds_next_step_until_repaired_in_round_2() {
    let worktree = crate::test_support::TestWorktree::new("quiet-drain-workflow-proof-gate");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent_a = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("worker"),
        )
        .expect("first agent should spawn");
    let agent_b = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("reviewer"),
        )
        .expect("second agent should spawn");
    let provider_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent_a.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(provider_run.clone());

    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("proof-gate-e2e".to_string()))
        .expect("workflow should be created");
    let node_a = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent_a.id())
        .expect("node A should be added");
    let node_b = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent_b.id())
        .expect("node B should be added");
    app.sessions_mut()
        .apply_workflow_design_op(
            session.id(),
            crate::local::WorkflowDesignOp::NodeUpdate {
                workflow_id: workflow.id().to_string(),
                node_id: node_a.id().to_string(),
                patch: crate::local::WorkflowDesignNodePatch {
                    label: None,
                    instructions: None,
                    can_complete_workflow_run: None,
                    can_emit_intermediate_run_output: None,
                    wait_for_all_inputs: None,
                    intermediate_output_schema_ref: None,
                    max_turns: None,
                    proof_checks: Some(vec![crate::session::WorkflowProofCheck {
                        label: Some("Proof artifact".to_string()),
                        check: crate::session::WorkflowProofCheckKind::FileContains {
                            path: "proof.txt".to_string(),
                            contains: vec!["VERIFIED".to_string()],
                            require_fresh: false,
                        },
                    }]),
                },
            },
            crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
        )
        .expect("proof check should be saved on node A");
    app.sessions_mut()
        .add_workflow_edge(
            session.id(),
            workflow.id(),
            node_a.id(),
            node_b.id(),
            None,
            None,
        )
        .expect("edge A -> B should be added");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node_a.id(),
            Some("entry".to_string()),
        )
        .expect("endpoint should be created");
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("verify proof".to_string()),
        )
        .expect("workflow run should start");
    let node_run_a = workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            workflow_run.id(),
            &node_run_a,
            format!("workflow-ack:{node_run_a}"),
            "run proof step".to_string(),
            None,
            None,
        )
        .expect("turn should prepare");
    app.sessions_mut()
        .start_workflow_node_run(session.id(), workflow_run.id(), &node_run_a)
        .expect("node run A should start");

    let prompt1 = crate::session::PromptQueueItem::new(
        "proof-e2e-p1",
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
        agent_a.id(),
        "run proof step",
        crate::session::PromptStatus::Running,
    )
    .with_workflow_context(workflow_run.id(), &node_run_a);
    submit_delivered_prompt_fixture(&mut app, session.id(), agent_a.id(), &provider_run, prompt1);

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    // Round 1: agent replies valid workflow JSON `{"pass": true}` WITHOUT creating `proof.txt`.
    let valid_workflow_output =
        "```json\n{\"summary\":\"done\",\"output\":{\"message\":\"{\\\"pass\\\":true}\"}}\n```";
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            provider_run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("proof-r1".to_string()),
                    bytes: valid_workflow_output.as_bytes().to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "proof-r1".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("round 1 output should apply");
    runtime
        .settle_owned_provider_prompt(session.id(), provider_run.id(), true, false, false)
        .await
        .expect("round 1 should request settlement");
    tokio::time::sleep(std::time::Duration::from_millis(
        crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 75,
    ))
    .await;
    runtime
        .settle_owned_provider_prompt(session.id(), provider_run.id(), false, false, true)
        .await
        .expect("round 1 settlement should hold on missing proof");

    let snap1 = runtime
        .owned
        .session_snapshot(session.id())
        .expect("snapshot 1 should exist");
    let run1 = snap1
        .workflow_run(workflow_run.id())
        .expect("run 1 should exist");
    assert!(
        matches!(
            run1.status(),
            crate::session::WorkflowRunStatus::Running | crate::session::WorkflowRunStatus::Waiting
        ),
        "run must stay active while proof is missing, got {:?}",
        run1.status()
    );
    assert_eq!(
        run1.node_runs().len(),
        1,
        "downstream node B must not start while proof is missing"
    );
    let reminder_prompt = runtime
        .owned
        .prompt_state_owner
        .state_parts(&snap1, agent_a.id())
        .0
        .expect("reminder prompt should be active on node A");
    assert!(reminder_prompt
        .id()
        .starts_with(crate::session::WORKFLOW_PROOF_FOLLOW_UP_PREFIX));
    assert!(reminder_prompt
        .hidden_system_context()
        .contains("proof.txt"));

    // Round 2: agent creates `proof.txt` and finishes the reminder turn.
    std::fs::write(worktree.path().join("proof.txt"), "VERIFIED\n").unwrap();
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            provider_run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("proof-r2".to_string()),
                    bytes: valid_workflow_output.as_bytes().to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "proof-r2".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("round 2 output should apply");
    runtime
        .settle_owned_provider_prompt(session.id(), provider_run.id(), true, false, false)
        .await
        .expect("round 2 should request settlement");
    tokio::time::sleep(std::time::Duration::from_millis(
        crate::app::provider_output::STRUCTURED_OUTPUT_EMPTY_POLL_BACKOFF_MS + 75,
    ))
    .await;
    runtime
        .settle_owned_provider_prompt(session.id(), provider_run.id(), false, false, true)
        .await
        .expect("round 2 settlement should pass proof check and unlock node B");

    let snap2 = runtime
        .owned
        .session_snapshot(session.id())
        .expect("snapshot 2 should exist");
    let run2 = snap2
        .workflow_run(workflow_run.id())
        .expect("run 2 should exist");
    assert_eq!(
        run2.node_runs()[0].status(),
        crate::session::WorkflowNodeRunStatus::Completed
    );
    assert!(run2.node_runs()[0]
        .proof_check_state()
        .is_some_and(|state| state.passed));
    assert_eq!(
        run2.node_runs().len(),
        2,
        "downstream node B must unlock once proof passes"
    );
}

#[tokio::test]
async fn workflow_proof_check_fails_when_provider_exited_with_missing_proof() {
    let worktree = crate::test_support::TestWorktree::new("quiet-drain-workflow-proof-exited");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent_a = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("worker"),
        )
        .expect("first agent should spawn");
    let agent_b = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("reviewer"),
        )
        .expect("second agent should spawn");
    let provider_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent_a.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(provider_run.clone());

    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("proof-exited-e2e".to_string()))
        .expect("workflow should be created");
    let node_a = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent_a.id())
        .expect("node A should be added");
    let node_b = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent_b.id())
        .expect("node B should be added");
    app.sessions_mut()
        .apply_workflow_design_op(
            session.id(),
            crate::local::WorkflowDesignOp::NodeUpdate {
                workflow_id: workflow.id().to_string(),
                node_id: node_a.id().to_string(),
                patch: crate::local::WorkflowDesignNodePatch {
                    label: None,
                    instructions: None,
                    can_complete_workflow_run: None,
                    can_emit_intermediate_run_output: None,
                    wait_for_all_inputs: None,
                    intermediate_output_schema_ref: None,
                    max_turns: None,
                    proof_checks: Some(vec![crate::session::WorkflowProofCheck {
                        label: Some("Proof artifact".to_string()),
                        check: crate::session::WorkflowProofCheckKind::FileExists {
                            path: "proof.txt".to_string(),
                            require_fresh: false,
                            referenced_extensions: Vec::new(),
                        },
                    }]),
                },
            },
            crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
        )
        .expect("proof check should be saved on node A");
    app.sessions_mut()
        .add_workflow_edge(
            session.id(),
            workflow.id(),
            node_a.id(),
            node_b.id(),
            None,
            None,
        )
        .expect("edge A -> B should be added");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node_a.id(),
            Some("entry".to_string()),
        )
        .expect("endpoint should be created");
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("verify exited provider proof".to_string()),
        )
        .expect("workflow run should start");
    let node_run_a = workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            workflow_run.id(),
            &node_run_a,
            format!("workflow-ack:{node_run_a}"),
            "run proof step".to_string(),
            None,
            None,
        )
        .expect("turn should prepare");
    app.sessions_mut()
        .start_workflow_node_run(session.id(), workflow_run.id(), &node_run_a)
        .expect("node run A should start");

    let prompt1 = crate::session::PromptQueueItem::new(
        "proof-exited-p1",
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
        agent_a.id(),
        "run proof step",
        crate::session::PromptStatus::Running,
    )
    .with_workflow_context(workflow_run.id(), &node_run_a);
    submit_delivered_prompt_fixture(&mut app, session.id(), agent_a.id(), &provider_run, prompt1);

    // Provider emits valid workflow output WITHOUT creating `proof.txt`, then exits before settlement.
    let valid_workflow_output =
        "```json\n{\"summary\":\"done\",\"output\":{\"message\":\"{\\\"pass\\\":true}\"}}\n```";
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            provider_run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("proof-exited-r1".to_string()),
                    bytes: valid_workflow_output.as_bytes().to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "proof-exited-r1".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("output should apply");
    let mut ended = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(session.id(), provider_run.id())
        .expect("provider run should terminate")
        .into_run();
    runtime
        .owned
        .provider_store
        .record_terminal_diagnostic(
            provider_run.id(),
            "provider process crashed with exit status 1",
        )
        .expect("terminal diagnostic should record");
    ended.set_terminal_diagnostic("provider process crashed with exit status 1");
    app.lock().await.update_provider_run_projection(ended);

    runtime
        .settle_owned_provider_prompt(session.id(), provider_run.id(), false, false, true)
        .await
        .expect("crashed provider settlement should fail missing proof cleanly");

    let resolved_run = runtime
        .owned
        .durable_state_store
        .resolve_workflow_run(session.host_daemon_id(), session.id(), workflow_run.id())
        .expect("durable workflow run should load")
        .expect("failed workflow run should exist");
    assert_eq!(
        resolved_run.status(),
        crate::session::WorkflowRunStatus::Failed
    );
    assert_eq!(
        resolved_run.node_runs().len(),
        1,
        "downstream node B must not start when a crashed provider has missing proof"
    );
    assert_eq!(
        resolved_run.node_runs()[0].status(),
        crate::session::WorkflowNodeRunStatus::Failed
    );
    assert!(
        resolved_run.failure_events().iter().any(|event| {
            event.kind() == crate::session::WorkflowFailureKind::ProofCheckFailed
                && event.message().contains("proof.txt")
        }),
        "expected ProofCheckFailed naming proof.txt, got {:?}",
        resolved_run.failure_events()
    );
}

#[tokio::test]
async fn workflow_proof_check_holds_and_restarts_after_ordinary_clean_provider_exit() {
    let worktree = crate::test_support::TestWorktree::new("quiet-drain-workflow-proof-clean-exit");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent_a = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("worker"),
        )
        .expect("first agent should spawn");
    let agent_b = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("reviewer"),
        )
        .expect("second agent should spawn");
    let provider_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(agent_a.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(provider_run.clone());

    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("proof-clean-exit-e2e".to_string()))
        .expect("workflow should be created");
    let node_a = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent_a.id())
        .expect("node A should be added");
    let node_b = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent_b.id())
        .expect("node B should be added");
    app.sessions_mut()
        .apply_workflow_design_op(
            session.id(),
            crate::local::WorkflowDesignOp::NodeUpdate {
                workflow_id: workflow.id().to_string(),
                node_id: node_a.id().to_string(),
                patch: crate::local::WorkflowDesignNodePatch {
                    label: None,
                    instructions: None,
                    can_complete_workflow_run: None,
                    can_emit_intermediate_run_output: None,
                    wait_for_all_inputs: None,
                    intermediate_output_schema_ref: None,
                    max_turns: None,
                    proof_checks: Some(vec![crate::session::WorkflowProofCheck {
                        label: Some("Proof artifact".to_string()),
                        check: crate::session::WorkflowProofCheckKind::FileExists {
                            path: "proof.txt".to_string(),
                            require_fresh: false,
                            referenced_extensions: Vec::new(),
                        },
                    }]),
                },
            },
            crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
        )
        .expect("proof check should be saved on node A");
    app.sessions_mut()
        .add_workflow_edge(
            session.id(),
            workflow.id(),
            node_a.id(),
            node_b.id(),
            None,
            None,
        )
        .expect("edge A -> B should be added");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node_a.id(),
            Some("entry".to_string()),
        )
        .expect("endpoint should be created");
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("verify ordinary end restarts and reminds".to_string()),
        )
        .expect("workflow run should start");
    let node_run_a = workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            workflow_run.id(),
            &node_run_a,
            format!("workflow-ack:{node_run_a}"),
            "run proof step".to_string(),
            None,
            None,
        )
        .expect("turn should prepare");
    app.sessions_mut()
        .start_workflow_node_run(session.id(), workflow_run.id(), &node_run_a)
        .expect("node run A should start");

    let prompt1 = crate::session::PromptQueueItem::new(
        "proof-clean-exit-p1",
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
        agent_a.id(),
        "run proof step",
        crate::session::PromptStatus::Running,
    )
    .with_workflow_context(workflow_run.id(), &node_run_a);
    submit_delivered_prompt_fixture(&mut app, session.id(), agent_a.id(), &provider_run, prompt1);

    let valid_workflow_output =
        "```json\n{\"summary\":\"done\",\"output\":{\"message\":\"{\\\"pass\\\":true}\"}}\n```";
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            provider_run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("proof-clean-exit-r1".to_string()),
                    bytes: valid_workflow_output.as_bytes().to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "proof-clean-exit-r1".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("round 1 output should apply");

    // Ordinary clean exit after the turn: ProviderRunState::Ended with NO terminal_diagnostic.
    let ended = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(session.id(), provider_run.id())
        .expect("provider run should end cleanly")
        .into_run();
    assert!(ended.terminal_diagnostic().is_none());
    app.lock().await.update_provider_run_projection(ended);

    runtime
        .settle_owned_provider_prompt(session.id(), provider_run.id(), false, false, true)
        .await
        .expect("ordinary clean exit must hold and start a replacement run for reminder");

    let snap1 = runtime
        .owned
        .session_snapshot(session.id())
        .expect("snapshot 1 should exist");
    let run1 = snap1
        .workflow_run(workflow_run.id())
        .expect("workflow run 1 should exist");
    assert_eq!(
        run1.status(),
        crate::session::WorkflowRunStatus::Running,
        "ordinary clean exit must hold instead of failing in round 1"
    );
    assert_eq!(
        run1.node_runs().len(),
        1,
        "downstream node B must not unlock while holding"
    );
    assert_eq!(
        run1.node_runs()[0].status(),
        crate::session::WorkflowNodeRunStatus::Running
    );
    let active_after_r1 = runtime
        .owned
        .prompt_state_owner
        .active_prompt_for_agent(&snap1, agent_a.id())
        .expect("reminder prompt must stay active after clean exit");
    assert!(
        active_after_r1
            .id()
            .starts_with(crate::session::WORKFLOW_PROOF_FOLLOW_UP_PREFIX),
        "expected proof follow-up reminder prompt, got {}",
        active_after_r1.id()
    );
    let new_run = runtime
        .owned
        .provider_store
        .get_run_for_agent(session.id(), agent_a.id())
        .expect("replacement provider run must be launched for reminder");
    assert_ne!(
        new_run.id(),
        provider_run.id(),
        "reminder after ordinary exit must start a new provider run"
    );
    assert_eq!(new_run.state(), crate::provider::ProviderRunState::Running);
    assert!(new_run.workflow_tools_enabled());

    // Round 2 on the replacement run writes proof.txt -> step completes and unlocks node B.
    std::fs::write(
        worktree.path().join("proof.txt"),
        "verified after restart\n",
    )
    .expect("proof.txt should write");
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            new_run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderOutput,
                    merge_key: Some("proof-clean-exit-r2".to_string()),
                    bytes: valid_workflow_output.as_bytes().to_vec(),
                }],
                completions: vec![crate::provider::ProviderAssistantCompletion {
                    message_id: "proof-clean-exit-r2".to_string(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                }],
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("round 2 output should apply");
    runtime
        .settle_owned_provider_prompt(session.id(), new_run.id(), false, false, true)
        .await
        .expect("round 2 settlement should pass proof check and unlock node B");

    let snap2 = runtime
        .owned
        .session_snapshot(session.id())
        .expect("snapshot 2 should exist");
    let run2 = snap2
        .workflow_run(workflow_run.id())
        .expect("run 2 should exist");
    assert_eq!(
        run2.node_runs()[0].status(),
        crate::session::WorkflowNodeRunStatus::Completed
    );
    assert!(run2.node_runs()[0]
        .proof_check_state()
        .is_some_and(|state| state.passed));
    assert_eq!(
        run2.node_runs().len(),
        2,
        "downstream node B must unlock once proof passes on replacement run"
    );
}

#[tokio::test]
async fn workflow_proof_check_rejects_remote_agent_on_design_op_and_launch() {
    let worktree = crate::test_support::TestWorktree::new("quiet-drain-workflow-proof-remote");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("proof-remote-reject".to_string()))
        .expect("workflow should be created");
    let node_a = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent_a.id())
        .expect("node A should be added");

    let remote_binding = crate::agent::RemoteAgentBinding {
        worker_kernel_id: "worker-2".into(),
        worker_machine_id: "machine-2".into(),
        execution_lease_id: "lease-2".into(),
        leased_agent_id: "leased-2".into(),
        active_worker_provider_run_id: Some("run-2".into()),
        relay_url: None,
        relay_token: None,
        relay_peer_protocol_version: Some(
            crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
        ),
        worker_worktree_id: None,
    };
    app.agents()
        .bind_remote_execution(agent_a.id(), remote_binding.clone())
        .expect("remote binding should attach");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;

    let sample_checks = vec![crate::session::WorkflowProofCheck {
        label: Some("Remote report".to_string()),
        check: crate::session::WorkflowProofCheckKind::FileExists {
            path: "report.md".to_string(),
            require_fresh: false,
            referenced_extensions: Vec::new(),
        },
    }];

    // 1. Setting proof checks on a remote step agent must be rejected immediately in plain words.
    let set_err = runtime
        .owned
        .workflow_apply_design_op(
            crate::local::ApplyWorkflowDesignOpRequest {
                session_id: session.id().to_string(),
                origin_client_id: "test-client".to_string(),
                op_id: "op-remote-proof".to_string(),
                op: crate::local::WorkflowDesignOp::NodeUpdate {
                    workflow_id: workflow.id().to_string(),
                    node_id: node_a.id().to_string(),
                    patch: crate::local::WorkflowDesignNodePatch {
                        label: Some("Remote Verifier".to_string()),
                        instructions: None,
                        can_complete_workflow_run: None,
                        can_emit_intermediate_run_output: None,
                        wait_for_all_inputs: None,
                        intermediate_output_schema_ref: None,
                        max_turns: None,
                        proof_checks: Some(sample_checks.clone()),
                    },
                },
            },
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
        )
        .expect_err("setting proof checks on a remote agent must be rejected");
    assert!(
        set_err.to_string().contains("another machine"),
        "expected plain remote-machine error on NodeUpdate, got {set_err}"
    );

    // 2. If proof checks were added while local and the agent later became remote, launch validation rejects it immediately.
    runtime
        .owned
        .agent_store
        .clear_remote_execution(agent_a.id())
        .expect("remote binding should clear");
    runtime
        .owned
        .workflow_apply_design_op(
            crate::local::ApplyWorkflowDesignOpRequest {
                session_id: session.id().to_string(),
                origin_client_id: "test-client".to_string(),
                op_id: "op-local-proof".to_string(),
                op: crate::local::WorkflowDesignOp::NodeUpdate {
                    workflow_id: workflow.id().to_string(),
                    node_id: node_a.id().to_string(),
                    patch: crate::local::WorkflowDesignNodePatch {
                        label: Some("Remote Verifier".to_string()),
                        instructions: None,
                        can_complete_workflow_run: None,
                        can_emit_intermediate_run_output: None,
                        wait_for_all_inputs: None,
                        intermediate_output_schema_ref: None,
                        max_turns: None,
                        proof_checks: Some(sample_checks),
                    },
                },
            },
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
        )
        .expect("setting proof checks while local should succeed");
    runtime
        .owned
        .agent_store
        .bind_remote_execution(agent_a.id(), remote_binding)
        .expect("agent moved to remote machine");
    let updated_workflow = runtime
        .owned
        .session_store
        .read()
        .resolve_workflow_ref(session.id(), workflow.id())
        .expect("workflow should resolve");
    let start_err = runtime
        .owned
        .workflow_validate_agents(session.id(), &updated_workflow)
        .expect_err("starting workflow with proof checks on remote agent must fail immediately");
    assert!(
        start_err.to_string().contains("another machine"),
        "expected plain remote-machine error on workflow start, got {start_err}"
    );
}

#[tokio::test]
async fn workflow_stopped_run_settles_prompt_and_accepts_next_message_with_and_without_proof_checks(
) {
    for (has_proof_check, provider_fault) in
        [(false, false), (false, true), (true, false), (true, true)]
    {
        let label = format!("checks={has_proof_check},fault={provider_fault}");
        let worktree = crate::test_support::TestWorktree::new(&format!(
            "workflow-stopped-settle-{has_proof_check}-{provider_fault}"
        ));
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent_a) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-stopped-settle",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let provider_run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent_a.id()),
            )
            .expect("provider run should launch");
        app.update_provider_run_projection(provider_run.clone());

        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some("stopped-settle".to_string()))
            .expect("workflow should be created");
        let node_a = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent_a.id())
            .expect("node A should be added");
        if has_proof_check {
            app.sessions_mut()
                .apply_workflow_design_op(
                    session.id(),
                    crate::local::WorkflowDesignOp::NodeUpdate {
                        workflow_id: workflow.id().to_string(),
                        node_id: node_a.id().to_string(),
                        patch: crate::local::WorkflowDesignNodePatch {
                            label: Some("Checked step".to_string()),
                            instructions: None,
                            can_complete_workflow_run: None,
                            can_emit_intermediate_run_output: None,
                            wait_for_all_inputs: None,
                            intermediate_output_schema_ref: None,
                            max_turns: None,
                            proof_checks: Some(vec![crate::session::WorkflowProofCheck {
                                label: Some("Missing artifact".to_string()),
                                check: crate::session::WorkflowProofCheckKind::FileExists {
                                    path: "never-created.txt".to_string(),
                                    require_fresh: false,
                                    referenced_extensions: Vec::new(),
                                },
                            }]),
                        },
                    },
                    crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
                )
                .expect("proof check should be saved");
        }
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node_a.id(),
                Some("entry".to_string()),
            )
            .expect("endpoint should be created");
        let workflow_run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("run before stop".to_string()),
            )
            .expect("workflow run should start");
        let node_run_a = workflow_run.node_runs()[0].id().to_string();
        app.sessions_mut()
            .prepare_workflow_turn(
                session.id(),
                workflow_run.id(),
                &node_run_a,
                format!("workflow-ack:{node_run_a}"),
                "do work".to_string(),
                None,
                None,
            )
            .expect("turn should prepare");
        app.sessions_mut()
            .start_workflow_node_run(session.id(), workflow_run.id(), &node_run_a)
            .expect("node run A should start");

        let prompt1 = crate::session::PromptQueueItem::new(
            format!("stopped-p1-{has_proof_check}-{provider_fault}"),
            crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
            agent_a.id(),
            "do work",
            crate::session::PromptStatus::Running,
        )
        .with_workflow_context(workflow_run.id(), &node_run_a);
        submit_delivered_prompt_fixture(
            &mut app,
            session.id(),
            agent_a.id(),
            &provider_run,
            prompt1,
        );

        // Stop the workflow run before the agent's provider program finishes.
        app.sessions_mut()
            .stop_workflow_run_with_final_output(
                session.id(),
                workflow_run.id(),
                None,
                None,
                None,
                None,
            )
            .expect("workflow run should stop");

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;

        let mut ended = runtime
            .owned
            .provider_store
            .terminate_run_provider_only(session.id(), provider_run.id())
            .expect("provider run should end")
            .into_run();
        if provider_fault {
            runtime
                .owned
                .provider_store
                .record_terminal_diagnostic(
                    provider_run.id(),
                    "provider process crashed with exit status 1",
                )
                .expect("terminal diagnostic should record");
            ended.set_terminal_diagnostic("provider process crashed with exit status 1");
        }
        app.lock().await.update_provider_run_projection(ended);

        runtime
            .settle_owned_provider_prompt(session.id(), provider_run.id(), false, false, true)
            .await
            .unwrap_or_else(|err| panic!("[{label}] settlement should succeed: {err}"));

        let snap = runtime
            .owned
            .session_snapshot(session.id())
            .expect("snapshot should exist");
        let active_after = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&snap, agent_a.id());
        assert!(
            active_after.is_none(),
            "[{label}] active prompt must settle so agent returns to Idle, still had: {active_after:?}"
        );
        let settled_run = snap
            .workflow_run(workflow_run.id())
            .cloned()
            .or_else(|| {
                runtime
                    .owned
                    .durable_state_store
                    .resolve_workflow_run(snap.host_daemon_id(), session.id(), workflow_run.id())
                    .ok()
                    .flatten()
            })
            .expect("stopped workflow run should still be present live or archived");
        assert_eq!(
            settled_run.status(),
            crate::session::WorkflowRunStatus::Stopped,
            "[{label}] stopped workflow run must stay Stopped, never overwritten to Completed or Failed"
        );
        let settled_node = settled_run
            .node_runs()
            .iter()
            .find(|node| node.id() == node_run_a)
            .expect("node run A should still be present");
        assert_eq!(
            settled_node.status(),
            crate::session::WorkflowNodeRunStatus::Stopped,
            "[{label}] stopped node run must stay Stopped, never overwritten to Completed or Failed"
        );

        // Agent must immediately accept its next message (Started, not stuck behind a zombie prompt).
        let next_prompt = crate::session::PromptQueueItem::new(
            format!("next-msg-{has_proof_check}-{provider_fault}"),
            attachment.id(),
            agent_a.id(),
            "next message after stopped workflow",
            crate::session::PromptStatus::Running,
        );
        let outcome = app
            .lock()
            .await
            .prompt_owner_submit_prepared_prompt(session.id(), next_prompt, false)
            .expect("next prompt submission should succeed");
        assert!(
            matches!(outcome, crate::session::PromptSubmissionOutcome::Started { .. }),
            "[{label}] agent should immediately accept next message after stopped run settles, got {outcome:?}"
        );
    }
}

#[tokio::test]
async fn row_3019_paused_stopped_or_unproved_step_never_completes_without_proof() {
    for paused in [true, false] {
        let label = if paused { "paused" } else { "stopped" };
        let worktree =
            crate::test_support::TestWorktree::new(&format!("workflow-no-proof-bypass-{label}"));
        let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
        let (session, agent_a) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                format!("cli-bypass-{label}"),
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attachment should attach");
        let provider_run = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(agent_a.id()),
            )
            .expect("provider run should launch");
        app.update_provider_run_projection(provider_run.clone());

        let workflow = app
            .sessions_mut()
            .create_workflow(session.id(), Some(format!("bypass-{label}")))
            .expect("workflow should be created");
        let node_a = app
            .sessions_mut()
            .add_workflow_node(session.id(), workflow.id(), agent_a.id())
            .expect("node A should be added");
        app.sessions_mut()
            .apply_workflow_design_op(
                session.id(),
                crate::local::WorkflowDesignOp::NodeUpdate {
                    workflow_id: workflow.id().to_string(),
                    node_id: node_a.id().to_string(),
                    patch: crate::local::WorkflowDesignNodePatch {
                        label: Some("Checked step".to_string()),
                        instructions: None,
                        can_complete_workflow_run: None,
                        can_emit_intermediate_run_output: None,
                        wait_for_all_inputs: None,
                        intermediate_output_schema_ref: None,
                        max_turns: None,
                        proof_checks: Some(vec![crate::session::WorkflowProofCheck {
                            label: Some("Missing artifact".to_string()),
                            check: crate::session::WorkflowProofCheckKind::FileExists {
                                path: "never-created.txt".to_string(),
                                require_fresh: false,
                                referenced_extensions: Vec::new(),
                            },
                        }]),
                    },
                },
                crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
            )
            .expect("proof check should be saved");
        let endpoint = app
            .sessions_mut()
            .create_workflow_endpoint(
                session.id(),
                workflow.id(),
                node_a.id(),
                Some("entry".to_string()),
            )
            .expect("endpoint should be created");
        let workflow_run = app
            .sessions_mut()
            .invoke_workflow_endpoint(
                session.id(),
                workflow.id(),
                endpoint.id(),
                Some("run with output".to_string()),
            )
            .expect("workflow run should start");
        let node_run_a = workflow_run.node_runs()[0].id().to_string();
        app.sessions_mut()
            .prepare_workflow_turn(
                session.id(),
                workflow_run.id(),
                &node_run_a,
                format!("workflow-ack:{node_run_a}"),
                "do work".to_string(),
                None,
                None,
            )
            .expect("turn should prepare");
        app.sessions_mut()
            .start_workflow_node_run(session.id(), workflow_run.id(), &node_run_a)
            .expect("node run A should start");

        // Record a pending final output so normal completion would mark the step Completed.
        app.sessions_mut()
            .submit_workflow_run_final_output(
                session.id(),
                workflow_run.id(),
                &node_run_a,
                crate::session::WorkflowOutputPayload::new("{\"message\":\"ok\"}", Vec::new()),
                true,
                None,
            )
            .expect("pending final output should record");

        let prompt1 = crate::session::PromptQueueItem::new(
            format!("bypass-p1-{label}"),
            crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
            agent_a.id(),
            "do work",
            crate::session::PromptStatus::Running,
        )
        .with_workflow_context(workflow_run.id(), &node_run_a);
        submit_delivered_prompt_fixture(
            &mut app,
            session.id(),
            agent_a.id(),
            &provider_run,
            prompt1,
        );

        if paused {
            app.sessions_mut()
                .pause_workflow_run(session.id(), workflow_run.id())
                .expect("workflow run should pause");
        } else {
            app.sessions_mut()
                .stop_workflow_run_with_final_output(
                    session.id(),
                    workflow_run.id(),
                    None,
                    None,
                    None,
                    None,
                )
                .expect("workflow run should stop");
        }

        let app = Arc::new(Mutex::new(app));
        let runtime = owned_runtime_state(&app).await;
        let ended = runtime
            .owned
            .provider_store
            .terminate_run_provider_only(session.id(), provider_run.id())
            .expect("provider run should end")
            .into_run();
        app.lock().await.update_provider_run_projection(ended);

        runtime
            .settle_owned_provider_prompt(session.id(), provider_run.id(), false, false, true)
            .await
            .unwrap_or_else(|err| panic!("[{label}] settlement should succeed: {err}"));

        let snap = runtime
            .owned
            .session_snapshot(session.id())
            .expect("snapshot should exist");
        assert!(
            runtime
                .owned
                .prompt_state_owner
                .active_prompt_for_agent(&snap, agent_a.id())
                .is_none(),
            "[{label}] active prompt must settle"
        );
        let expected_run = if paused {
            crate::session::WorkflowRunStatus::Paused
        } else {
            crate::session::WorkflowRunStatus::Stopped
        };
        let expected_node = crate::session::WorkflowNodeRunStatus::Stopped;
        let settled_run = if paused {
            snap.workflow_run(workflow_run.id())
                .cloned()
                .expect("paused workflow run should still be live")
        } else {
            snap.workflow_run(workflow_run.id())
                .cloned()
                .or_else(|| {
                    runtime
                        .owned
                        .durable_state_store
                        .resolve_workflow_run(
                            snap.host_daemon_id(),
                            session.id(),
                            workflow_run.id(),
                        )
                        .ok()
                        .flatten()
                })
                .expect("stopped workflow run should still exist live or archived")
        };
        assert_eq!(
            settled_run.status(),
            expected_run,
            "[{label}] run with output must not complete without proof"
        );
        let settled_node = settled_run
            .node_runs()
            .iter()
            .find(|node| node.id() == node_run_a)
            .expect("node run A should exist");
        assert_eq!(
            settled_node.status(),
            expected_node,
            "[{label}] node with output must not complete without proof"
        );

        // Even if the run is resumed and restarted, direct completion without passing proof_check_state must be refused.
        if paused {
            app.lock()
                .await
                .sessions_mut()
                .resume_workflow_run(session.id(), workflow_run.id())
                .expect("paused workflow run should resume");
            app.lock()
                .await
                .sessions_mut()
                .start_workflow_node_run(session.id(), workflow_run.id(), &node_run_a)
                .expect("resumed node run should start");
            let snapshot = crate::session::WorkflowCompletionSnapshot::new(
                "finished",
                Some(crate::session::WorkflowOutputPayload::new(
                    "{\"message\":\"ok\"}",
                    Vec::new(),
                )),
            );
            let direct = app
                .lock()
                .await
                .sessions_mut()
                .complete_workflow_node_run_after_provider_turn(
                    session.id(),
                    workflow_run.id(),
                    &node_run_a,
                    Some(snapshot),
                    None,
                    None,
                );
            assert!(
                direct.is_err(),
                "completing a step with unpassed proof checks must be rejected"
            );
            let after_refusal = app
                .lock()
                .await
                .sessions()
                .get_session(session.id())
                .expect("session should exist");
            let node_after = after_refusal
                .workflow_run(workflow_run.id())
                .unwrap()
                .node_runs()
                .iter()
                .find(|node| node.id() == node_run_a)
                .unwrap();
            assert_ne!(
                node_after.status(),
                crate::session::WorkflowNodeRunStatus::Completed,
                "unproved node must never transition to Completed"
            );
        }

        // Agent still accepts its next prompt cleanly.
        let next_prompt = crate::session::PromptQueueItem::new(
            format!("bypass-next-{label}"),
            attachment.id(),
            agent_a.id(),
            "next message",
            crate::session::PromptStatus::Running,
        );
        let outcome = app
            .lock()
            .await
            .prompt_owner_submit_prepared_prompt(session.id(), next_prompt, false)
            .expect("next prompt submission should succeed");
        assert!(
            matches!(
                outcome,
                crate::session::PromptSubmissionOutcome::Started { .. }
            ),
            "[{label}] agent should accept next prompt"
        );
    }
}

#[tokio::test]
async fn row_3019_settlement_retry_with_done_task_still_completes_checked_step() {
    let worktree = crate::test_support::TestWorktree::new("workflow-retry-done-task");
    std::fs::write(worktree.path().join("proof.txt"), "ok").expect("proof file should write");
    let mut config = crate::config::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon bootstrap should succeed");
    let (session, agent_a) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let provider_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent_a.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(provider_run.clone());

    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), Some("retry-done-task".to_string()))
        .expect("workflow should be created");
    let node_a = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent_a.id())
        .expect("node A should be added");
    app.sessions_mut()
        .apply_workflow_design_op(
            session.id(),
            crate::local::WorkflowDesignOp::NodeUpdate {
                workflow_id: workflow.id().to_string(),
                node_id: node_a.id().to_string(),
                patch: crate::local::WorkflowDesignNodePatch {
                    label: Some("Checked step".to_string()),
                    instructions: None,
                    can_complete_workflow_run: None,
                    can_emit_intermediate_run_output: None,
                    wait_for_all_inputs: None,
                    intermediate_output_schema_ref: None,
                    max_turns: None,
                    proof_checks: Some(vec![crate::session::WorkflowProofCheck {
                        label: Some("Proof exists".to_string()),
                        check: crate::session::WorkflowProofCheckKind::FileExists {
                            path: "proof.txt".to_string(),
                            require_fresh: false,
                            referenced_extensions: Vec::new(),
                        },
                    }]),
                },
            },
            crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
        )
        .expect("proof check should be saved");
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(
            session.id(),
            workflow.id(),
            node_a.id(),
            Some("entry".to_string()),
        )
        .expect("endpoint should be created");
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(session.id(), workflow.id(), endpoint.id(), None)
        .expect("workflow run should start");
    let node_run_a = workflow_run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            workflow_run.id(),
            &node_run_a,
            format!("workflow-ack:{node_run_a}"),
            "do work".to_string(),
            None,
            None,
        )
        .expect("turn should prepare");
    app.sessions_mut()
        .start_workflow_node_run(session.id(), workflow_run.id(), &node_run_a)
        .expect("node run A should start");
    app.sessions_mut()
        .submit_workflow_run_final_output(
            session.id(),
            workflow_run.id(),
            &node_run_a,
            crate::session::WorkflowOutputPayload::new("{\"ok\":true}", Vec::new()),
            true,
            None,
        )
        .expect("pending final output should record");

    let prompt1 = crate::session::PromptQueueItem::new(
        "retry-done-p1",
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(workflow_run.id()),
        agent_a.id(),
        "do work",
        crate::session::PromptStatus::Running,
    )
    .with_workflow_context(workflow_run.id(), &node_run_a);
    submit_delivered_prompt_fixture(&mut app, session.id(), agent_a.id(), &provider_run, prompt1);
    let active_prompt = app
        .sessions()
        .get_session(session.id())
        .expect("session")
        .active_prompt_for_agent(agent_a.id())
        .expect("active prompt")
        .clone();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .ensure_agent_task(
            session.id(),
            agent_a.id(),
            &active_prompt,
            Some(provider_run.id()),
        )
        .expect("agent task should exist");
    let settled_task = runtime
        .owned
        .settle_agent_task(
            session.id(),
            agent_a.id(),
            &active_prompt,
            provider_run.id(),
            false,
        )
        .expect("agent task should settle to Done");
    assert_eq!(
        settled_task.map(|(t, _)| t.state),
        Some(crate::durable_state::agent_lifecycle::ExecutionState::Done),
        "precondition: agent task must already be Done before retry settlement"
    );

    runtime
        .settle_owned_provider_prompt(session.id(), provider_run.id(), false, false, true)
        .await
        .expect("retry settlement should succeed");

    let snap = runtime
        .owned
        .session_snapshot(session.id())
        .expect("snapshot should exist");
    let settled_run = snap
        .workflow_run(workflow_run.id())
        .cloned()
        .or_else(|| {
            runtime
                .owned
                .durable_state_store
                .resolve_workflow_run(snap.host_daemon_id(), session.id(), workflow_run.id())
                .ok()
                .flatten()
        })
        .expect("workflow run should exist live or archived");
    assert_eq!(
        settled_run.status(),
        crate::session::WorkflowRunStatus::Completed,
        "retry settlement after task Done must complete the checked step, not strand it in Running"
    );
    let settled_node = settled_run
        .node_runs()
        .iter()
        .find(|node| node.id() == node_run_a)
        .expect("node run A should exist");
    assert_eq!(
        settled_node.status(),
        crate::session::WorkflowNodeRunStatus::Completed
    );
    assert!(settled_node.proof_check_state().is_some_and(|s| s.passed));
}
