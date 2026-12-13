use super::*;

// MP-08/MP-10: a failed structured submit must hand its accepted backlog to
// the runtime dispatcher after retiring the unresponsive provider.
struct RefusedSubmit {
    runtime: KernelRuntimeState,
    session_id: String,
    agent_id: String,
    run_id: String,
    prompt_id: String,
    follow_ups: WorkflowPromptDispatches,
    provider: Option<crate::provider::FakeOpenCodeServer>,
    _worktree: crate::test_support::TestWorktree,
}

/// How the active prompt's structured submit fails.
enum FailedSubmit {
    /// The finished submit job carries this error.
    Injected(crate::error::DaemonError),
    /// A real OpenCode run submits to a provider that answers this way.
    OpenCode(crate::provider::PromptReply),
}

/// The active prompt's structured submit fails as `failure` says.
async fn refused_structured_submit(failure: FailedSubmit, room_agent_tools: bool) -> RefusedSubmit {
    let provider = match &failure {
        FailedSubmit::OpenCode(reply) => {
            Some(crate::provider::FakeOpenCodeServer::start(reply.clone()))
        }
        FailedSubmit::Injected(_) => None,
    };
    let (adapter, model, endpoint) = match &provider {
        Some(provider) => ("opencode", "default", provider.endpoint.clone()),
        None => ("codex", "fixture-model", "test-codex-runtime".to_string()),
    };
    let worktree = crate::test_support::TestWorktree::new("submit-failure-queued-recovery");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "submit-failure-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .unwrap();
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        adapter,
        adapter,
        "default",
        model,
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "failed-structured-submit",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "submit-failure-fixture".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some(endpoint.clone()),
        },
    );
    run.set_resume_state(crate::provider::ProviderResumeState::from_codex_thread_id(
        "fixture-thread",
    ));
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().into()))
        .unwrap();
    app.update_provider_run_projection(run.clone());
    for text in ["active submit", "accepted successor"] {
        let prompt = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            attachment.id(),
            agent.id(),
            text,
            crate::session::PromptStatus::Queued,
        );
        app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .unwrap();
    }
    let prompt_id = app
        .prompt_owner_active_prompt_for_agent_snapshot(session.id(), agent.id())
        .unwrap()
        .unwrap()
        .id()
        .to_owned();
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        &prompt_id,
        crate::session::DurablePromptDeliveryPhase::Dispatching,
        Some(run.id().into()),
        Some("fixture-thread".into()),
    )
    .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    if room_agent_tools {
        let mut config = runtime.owned.config_projection.snapshot();
        config.room_agent_tools = true;
        runtime.owned.config_projection.update(config);
    }
    let follow_ups = match failure {
        FailedSubmit::Injected(error) => {
            runtime
                .owned
                .provider_store
                .push_finished_structured_prompt_submit_for_test(
                    session.id().into(),
                    run.id().into(),
                    agent.id().into(),
                    prompt_id.clone(),
                    Err(error),
                );
            runtime.owned.reap_structured_prompt_jobs()
        }
        FailedSubmit::OpenCode(_) => {
            runtime.owned.provider_store.bind_opencode_runtime_for_test(
                run.id(),
                &endpoint,
                "fixture-session",
            );
            runtime
                .owned
                .provider_store
                .enqueue_structured_prompt_submit(
                    session.id().into(),
                    run.id().into(),
                    agent.id().into(),
                    prompt_id.clone(),
                    &prompt_id,
                    &run,
                    "active submit",
                    "",
                    &[],
                    crate::prompt_assembly::PromptAssemblyMode::NormalProviderTurn,
                    None,
                    false,
                    None,
                )
                .unwrap();
            // The provider actor submits on its own thread; reap until the
            // turn settles.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                let follow_ups = runtime.owned.reap_structured_prompt_jobs();
                if runtime
                    .owned
                    .operational_history_store
                    .load_prompt_settlement_event(session.id(), agent.id(), &prompt_id)
                    .unwrap()
                    .is_some()
                {
                    break follow_ups;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the submitted prompt never settled"
                );
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    };
    RefusedSubmit {
        runtime,
        session_id: session.id().into(),
        agent_id: agent.id().into(),
        run_id: run.id().into(),
        prompt_id,
        follow_ups,
        provider,
        _worktree: worktree,
    }
}

// MP-08/MP-10: a failed structured submit must hand its accepted backlog to
// the runtime dispatcher after retiring the unresponsive provider.
#[tokio::test]
async fn structured_submit_failure_schedules_queued_prompt_recovery_once() {
    let RefusedSubmit {
        runtime,
        session_id,
        agent_id,
        run_id,
        follow_ups,
        ..
    } = refused_structured_submit(
        FailedSubmit::Injected(crate::error::DaemonError::LocalTransport {
            operation: "submit structured provider prompt",
            message: "fixture transport timeout".into(),
        }),
        false,
    )
    .await;
    let settled = runtime.owned.session_snapshot(&session_id).unwrap();
    assert!(settled.active_prompt_for_agent(&agent_id).is_none());
    assert_eq!(
        settled.queued_prompts_for_agent(&agent_id).unwrap().len(),
        1
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(&run_id)
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    assert_eq!(
        follow_ups.project_queue_promotions,
        vec![(session_id.clone(), agent_id.clone())],
        "accepted backlog must receive one queue recovery follow-up"
    );
    assert!(
        runtime.owned.reap_structured_prompt_jobs().is_empty(),
        "a consumed structured failure must not schedule recovery twice"
    );
}

/// What a room agent's owner sees after the submit fails with `error`: the
/// provider-error transcript and the failure recorded on the settlement.
async fn owner_view_of_failed_submit(
    failure: FailedSubmit,
) -> (Vec<String>, Option<serde_json::Value>) {
    let failed = refused_structured_submit(failure, true).await;
    if let Some(provider) = &failed.provider {
        assert!(
            provider
                .requests()
                .iter()
                .any(|line| line.contains("/prompt_async ")),
            "the prompt never reached the provider: {:?}",
            provider.requests()
        );
    }
    let transcript = failed
        .runtime
        .owned
        .terminal_stream
        .output_records()
        .into_iter()
        .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
        .map(|record| String::from_utf8_lossy(&record.bytes).into_owned())
        .collect::<Vec<_>>();
    let settlement = failed
        .runtime
        .owned
        .operational_history_store
        .load_prompt_settlement_event(&failed.session_id, &failed.agent_id, &failed.prompt_id)
        .unwrap()
        .expect("the failed turn settles");
    let failure = settlement
        .metadata
        .get(crate::history::TURN_OUTCOME_METADATA_KEY)
        .cloned();
    (transcript, failure)
}

// An OpenCode error response to the prompt tells a room agent's owner the
// provider's own reason, through the real submit and the reaper.
#[tokio::test]
async fn an_opencode_refusal_shows_a_room_agent_owner_the_providers_reason() {
    const REFUSAL: &str = "Model access is disabled for this workspace.";
    let (transcript, failure) = owner_view_of_failed_submit(FailedSubmit::OpenCode(
        crate::provider::PromptReply::Status {
            code: 400,
            body: r#"{"name":"UnknownError","data":{"message":"Model access is disabled for this workspace."}}"#,
        },
    ))
    .await;
    let expected = crate::provider::TurnOutcome::classify("opencode", REFUSAL);
    assert_eq!(transcript, vec![expected.notice()]);
    assert_eq!(failure, Some(serde_json::to_value(&expected).unwrap()));
}

// A connection that closes, or an error status without text, has no provider reason.
#[tokio::test]
async fn an_opencode_transport_fault_stays_hidden_from_a_room_agent_owner() {
    for reply in [
        crate::provider::PromptReply::Dropped,
        crate::provider::PromptReply::Status {
            code: 500,
            body: "",
        },
    ] {
        let (transcript, failure) =
            owner_view_of_failed_submit(FailedSubmit::OpenCode(reply)).await;
        assert!(transcript.is_empty(), "{transcript:?}");
        assert_eq!(
            failure,
            Some(serde_json::to_value(crate::provider::TurnOutcome::cancelled()).unwrap())
        );
    }
}

// A kernel-side submit error carries no provider reason.
#[tokio::test]
async fn a_kernel_submit_error_stays_hidden_from_a_room_agent_owner() {
    let (transcript, failure) = owner_view_of_failed_submit(FailedSubmit::Injected(
        crate::error::DaemonError::LocalTransport {
            operation: "submit structured provider prompt",
            message: "provider run actor queue rejected command for `run-1`: queue is full".into(),
        },
    ))
    .await;
    assert!(transcript.is_empty(), "{transcript:?}");
    assert_eq!(
        failure,
        Some(serde_json::to_value(crate::provider::TurnOutcome::cancelled()).unwrap())
    );
}

#[tokio::test]
async fn codex_tool_output_text_does_not_classify_as_terminal_failure() {
    let worktree = crate::test_support::TestWorktree::new("diagnostics-codex-tool-output");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-tool-output",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");

    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "codex",
        "codex",
        "default",
        "gpt-5.5",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-codex",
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
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());

    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "read tool output\n",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let records = runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key: Some("tool-call-1".to_string()),
                    bytes: br#"{"tool":"bash","status":"completed","output":"Check if a CLAUDE.md file exists in the project root. If it does not exist, create it. This text mentions model context but is normal tool output."}"#.to_vec(),
                }],
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("structured tool output should be accepted");

    assert_eq!(records.len(), 1);
    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(
        session_state.active_prompt_for_agent(agent.id()).is_some(),
        "normal Codex tool output must not settle the active prompt"
    );
    let agent_activity = runtime
        .agent_activity_for_session(&session_state)
        .get(agent.id())
        .cloned()
        .expect("agent activity should be projected");
    assert!(agent_activity.busy);
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .expect("provider run should exist")
            .terminal_diagnostic(),
        None
    );
}

#[tokio::test]
async fn structured_terminal_failure_settles_and_persists_single_provider_error() {
    let worktree = crate::test_support::TestWorktree::new("diagnostics-terminal-failure");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-provider-error",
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
        "provider-run-codex-error",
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
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());

    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "trigger provider error\n",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());

    let raw_error = r#"{
  "type": "error",
  "error": {
    "type": "invalid_request_error",
    "code": "unsupported_parameter",
    "message": "Unsupported parameter: 'reasoning.summary' is not supported with the 'gpt-5.3-codex-spark' model.",
    "param": "reasoning.summary"
  },
  "status": 400
}"#;
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch {
                notices: vec![raw_error.to_string(), raw_error.to_string()],
                terminal_failure: Some(raw_error.to_string()),
                explicit_provider_error: true,
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("structured terminal failure should be accepted");

    let records = runtime
        .owned
        .terminal_stream
        .drain_output_records(session.id(), attachment.id());
    let provider_errors = records
        .iter()
        .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
        .collect::<Vec<_>>();
    // The provider error once, then the failed turn's "not carried out" entry.
    assert_eq!(provider_errors.len(), 2);
    assert_eq!(
        String::from_utf8_lossy(&provider_errors[0].bytes),
        "Unsupported parameter: 'reasoning.summary' is not supported with the 'gpt-5.3-codex-spark' model. Check the provider account and model settings, then send the request again."
    );
    assert_eq!(
        String::from_utf8_lossy(&provider_errors[1].bytes),
        "Request not carried out: Unsupported parameter: 'reasoning.summary' is not supported with the 'gpt-5.3-codex-spark' model. It was dropped; send it again to retry."
    );
    let durable_errors = runtime
        .owned
        .operational_history_store
        .load_session_events(session.id(), Some(agent.id()))
        .expect("canonical operational history should load")
        .into_iter()
        .filter(|event| {
            event.kind == crate::history::HistoryEventKind::ProviderError
                && event.content.as_deref()
                    == Some(
                        "Unsupported parameter: 'reasoning.summary' is not supported with the 'gpt-5.3-codex-spark' model. Check the provider account and model settings, then send the request again.",
                    )
        })
        .collect::<Vec<_>>();
    assert_eq!(durable_errors.len(), 1);
    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(session_state.active_prompt_for_agent(agent.id()).is_none());
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .expect("provider run should exist")
            .terminal_diagnostic(),
        Some(
            "Provider prompt dispatch failed: Unsupported parameter: 'reasoning.summary' is not supported with the 'gpt-5.3-codex-spark' model."
        )
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .expect("provider run should exist")
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    let activity = runtime.agent_activity_for_session(&session_state);
    let agent_activity = activity
        .get(agent.id())
        .expect("agent activity should be projected");
    assert_eq!(
        agent_activity.status,
        crate::runtime::projection::AgentRuntimeStatus::Error
    );
    assert_eq!(
        agent_activity
            .last_completed_turn
            .as_ref()
            .expect("failed turn should remain visible")
            .settlement_status,
        crate::git_observer::CompletedTurnSettlementStatus::Failed
    );
    let termination = agent_activity
        .last_completed_turn
        .as_ref()
        .and_then(|turn| turn.provider_termination.as_ref())
        .expect("structured provider error should retain termination evidence");
    assert_eq!(
        termination.category,
        crate::provider::ProviderRunTerminationCategory::ExplicitProviderError
    );
    assert!(termination.reason.contains("Unsupported parameter"));
    assert!(termination.timestamp_ms > 0);
}

#[tokio::test]
async fn opencode_network_terminal_failure_retires_the_failed_resume_session() {
    let worktree = crate::test_support::TestWorktree::new("diagnostics-opencode-network");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-opencode-network-error",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let resume_state =
        crate::provider::ProviderResumeState::from_opencode_session_id("failed-opencode-session");
    app.agents
        .set_agent_runtime_profile(
            agent.id(),
            "opencode",
            Some("opencode/x-preview-f-free".to_string()),
            Some("high".to_string()),
            resume_state.clone(),
        )
        .expect("agent should retain the provider session");
    let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
        "provider-run-opencode-network-error",
        session.id().to_string(),
        Some(agent.id().to_string()),
        "opencode".to_string(),
    );
    run.set_resume_state(resume_state);
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "continue on the configured model\n",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch {
                terminal_failure: Some("Provider finish_reason: network_error".to_string()),
                explicit_provider_error: true,
                prompt_completed: true,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("terminal network failure should settle");

    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("agent should exist")
            .provider_resume_state()
            .opencode_session_id(),
        None,
        "the next user prompt must start a fresh OpenCode provider session",
    );
    assert!(runtime
        .owned
        .durable_state_store
        .load_events_by_kind("agent.runtime_profile_updated")
        .expect("durable agent events should load")
        .into_iter()
        .any(|event| event.subject_id.as_deref() == Some(agent.id())));
    assert!(runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist")
        .active_prompt_for_agent(agent.id())
        .is_none());
}

#[tokio::test]
async fn opencode_empty_idle_failure_retires_resume_without_explicit_termination_evidence() {
    let worktree = crate::test_support::TestWorktree::new("diagnostics-opencode-idle");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-opencode-empty-idle-error",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let resume_state = crate::provider::ProviderResumeState::from_opencode_session_id(
        "empty-idle-opencode-session",
    );
    app.agents
        .set_agent_runtime_profile(
            agent.id(),
            "opencode",
            Some("opencode/x-preview-f-free".to_string()),
            Some("high".to_string()),
            resume_state.clone(),
        )
        .expect("agent should retain the provider session");
    let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
        "provider-run-opencode-empty-idle-error",
        session.id().to_string(),
        Some(agent.id().to_string()),
        "opencode".to_string(),
    );
    run.set_resume_state(resume_state);
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "retry after an empty OpenCode assistant turn\n",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());

    let terminal_failure =
        "OpenCode became idle without producing assistant output. Chariox closed this turn so the agent can be retried with a fresh provider session.";
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch {
                terminal_failure: Some(terminal_failure.to_string()),
                prompt_completed: true,
                explicit_provider_error: false,
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("non-explicit empty-idle failure should settle");

    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("agent should exist")
            .provider_resume_state()
            .opencode_session_id(),
        None,
        "an empty idle assistant poisons the resumed OpenCode session",
    );
    let settled_session = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(settled_session
        .active_prompt_for_agent(agent.id())
        .is_none());
    let agent_activities = runtime.agent_activity_for_session(&settled_session);
    let agent_activity = agent_activities
        .get(agent.id())
        .expect("agent activity should be projected");
    let completed_turn = agent_activity
        .last_completed_turn
        .as_ref()
        .expect("failed empty-idle turn should remain visible");
    assert_eq!(
        completed_turn.settlement_status,
        crate::git_observer::CompletedTurnSettlementStatus::Failed,
    );
    assert_eq!(
        completed_turn.provider_termination, None,
        "non-explicit OpenCode failures settle the prompt without durable provider termination evidence",
    );
    let retired_run = runtime
        .owned
        .provider_store
        .get_run(run.id())
        .expect("provider run should remain inspectable");
    assert_eq!(
        retired_run.state(),
        crate::provider::ProviderRunState::Ended
    );
    assert!(retired_run
        .terminal_diagnostic()
        .is_some_and(|diagnostic| diagnostic.contains(terminal_failure)));
}

/// A Codex agent's structured prompt dispatching onto its saved thread `stale-thread`.
struct StaleCodexDispatch {
    runtime: KernelRuntimeState,
    session_id: String,
    agent_id: String,
    run_id: String,
    prompt_id: String,
    _worktree: crate::test_support::TestWorktree,
}

async fn stale_codex_dispatch(label: &str) -> StaleCodexDispatch {
    let worktree = crate::test_support::TestWorktree::new(label);
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-submit-resume-failure",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "codex",
        "codex",
        "default",
        "gpt-5.5",
    )
    .with_agent_id(agent.id());
    app.agents
        .set_agent_runtime_profile(
            agent.id(),
            "codex",
            Some("gpt-5.5".to_string()),
            Some("default".to_string()),
            crate::provider::ProviderResumeState::from_codex_thread_id("stale-thread"),
        )
        .expect("agent should start with the stale provider session");
    assert_eq!(
        app.agents
            .get_agent(agent.id())
            .expect("agent should exist")
            .provider_resume_state()
            .codex_thread_id(),
        Some("stale-thread")
    );
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-codex-submit-resume-failure",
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
    run.set_resume_state(crate::provider::ProviderResumeState::from_codex_thread_id(
        "stale-thread",
    ));
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "submit after stale resume\n",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    let prompt_id = app
        .prompt_owner_active_prompt_for_agent_snapshot(session.id(), agent.id())
        .expect("prompt state should load")
        .expect("prompt should be active")
        .id()
        .to_string();
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        &prompt_id,
        crate::session::DurablePromptDeliveryPhase::Dispatching,
        Some(run.id().to_string()),
        Some("stale-thread".to_string()),
    )
    .expect("structured prompt dispatch should be durable");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    StaleCodexDispatch {
        runtime,
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
        run_id: run.id().to_string(),
        prompt_id,
        _worktree: worktree,
    }
}

/// Live drill on #1849: the thread's rollout goes away while Codex keeps running, so its refusal
/// reaches the kernel through turn-output polling (`thread/turns/list`), not a resume. The turn
/// ends failed with Codex's reason and the thread is retired, so the next prompt starts a new one.
#[tokio::test]
async fn a_thread_whose_rollout_went_away_under_a_running_codex_is_retired_by_output_polling() {
    let StaleCodexDispatch {
        runtime,
        session_id,
        agent_id,
        run_id,
        prompt_id,
        _worktree,
    } = stale_codex_dispatch("diagnostics-poll-missing-rollout").await;
    let refusal = "invalid paginated history lineage for stale-thread: missing source rollout";
    assert!(
        runtime
            .settle_repeated_structured_poll_failure_if_matches(
                &session_id,
                &run_id,
                Some(&prompt_id),
                &crate::error::DaemonError::ProviderProtocol {
                    provider_run_id: run_id.clone(),
                    operation: "thread/turns/list",
                    message: refusal.to_string(),
                },
            )
            .await
            .expect("the polling failure settles"),
        "the polling failure ends the turn"
    );
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .expect("agent should exist")
            .provider_resume_state()
            .codex_thread_id(),
        None,
        "the thread is retired, so the next prompt starts a new one"
    );
    assert!(runtime
        .owned
        .session_snapshot(&session_id)
        .unwrap()
        .active_prompt_for_agent(&agent_id)
        .is_none());
    let settlement = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(event) = runtime
                .owned
                .operational_history_store
                .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
                .unwrap()
            {
                break event;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the turn's settlement is recorded");
    assert_eq!(
        settlement
            .metadata
            .get(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
            .and_then(serde_json::Value::as_str),
        Some(crate::git_observer::CompletedTurnSettlementStatus::Failed.as_str())
    );
    assert!(
        serde_json::to_string(&settlement.metadata)
            .unwrap()
            .contains(refusal),
        "the turn ends with Codex's reason: {settlement:?}"
    );
}

/// Review P1 on #1849 (r10d): the same polling refusal while the write that retires the thread
/// fails. The turn waits, held with its thread, and nothing announces its end; once storage
/// recovers the settlement's retry retires the thread, ends the turn failed once and moves the
/// queue on, so the prompt accepted behind it starts on a new thread.
#[tokio::test]
async fn a_polling_refusal_whose_thread_retirement_fails_is_finished_by_its_retry() {
    let StaleCodexDispatch {
        runtime,
        session_id,
        agent_id,
        run_id,
        prompt_id,
        _worktree,
    } = stale_codex_dispatch("diagnostics-poll-retire-fault").await;
    let owned = runtime.owned.clone();
    let source_attachment_id = owned
        .session_snapshot(&session_id)
        .unwrap()
        .active_prompt_for_agent(&agent_id)
        .expect("the turn is active")
        .source_attachment_id()
        .to_string();
    let next = runtime
        .app
        .lock()
        .await
        .prompt_owner_submit_prepared_prompt(
            &session_id,
            crate::session::PromptQueueItem::new(
                "next-after-gone-thread",
                source_attachment_id,
                &agent_id,
                "the next accepted prompt\n",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .expect("the next prompt is accepted");
    // A queued prompt takes the id the Room gives it.
    let next_id = match next {
        crate::session::PromptSubmissionOutcome::Started { prompt }
        | crate::session::PromptSubmissionOutcome::Queued { prompt } => prompt.id().to_string(),
    };
    let connection = rusqlite::Connection::open(owned.durable_state_store.path())
        .expect("durable database should open for failure injection");
    connection
        .execute_batch(
            "CREATE TRIGGER fail_thread_retirement
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'agent.runtime_profile_updated'
             BEGIN
               SELECT RAISE(FAIL, 'injected thread retirement failure');
             END;",
        )
        .expect("thread retirement failure trigger should install");
    let refusal = "invalid paginated history lineage for stale-thread: missing source rollout";
    let _ = runtime
        .settle_repeated_structured_poll_failure_if_matches(
            &session_id,
            &run_id,
            Some(&prompt_id),
            &crate::error::DaemonError::ProviderProtocol {
                provider_run_id: run_id.clone(),
                operation: "thread/turns/list",
                message: refusal.to_string(),
            },
        )
        .await;
    let thread = || {
        owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .provider_resume_state()
            .codex_thread_id()
            .map(str::to_string)
    };
    assert_eq!(thread(), Some("stale-thread".to_string()));
    assert!(
        owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .unwrap()
            .is_none(),
        "the turn's end waits for its thread's retirement"
    );
    let session = owned.session_store.get_session(&session_id).unwrap();
    assert!(
        session.active_prompt_for_agent(&agent_id).is_none(),
        "the turn's removal is durable"
    );
    assert_eq!(
        owned
            .prompt_state_owner
            .held_ended_turn(&session_id, &agent_id)
            .and_then(|held| held.failed_thread)
            .map(|failed| failed.provider_session_id),
        Some("stale-thread".to_string()),
        "the turn is held with the thread it failed on"
    );

    connection
        .execute_batch("DROP TRIGGER fail_thread_retirement;")
        .expect("thread retirement failure trigger should be removed");
    let mut promotions = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while owned
            .prompt_state_owner
            .held_ended_turn(&session_id, &agent_id)
            .is_some()
        {
            promotions.extend(owned.reap_structured_prompt_jobs().project_queue_promotions);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the settlement's retry ends the turn");
    assert_eq!(thread(), None, "the thread is retired");
    let settlement = owned
        .operational_history_store
        .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
        .unwrap()
        .expect("the turn's end is stored");
    assert_eq!(
        settlement
            .metadata
            .get(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
            .and_then(serde_json::Value::as_str),
        Some(crate::git_observer::CompletedTurnSettlementStatus::Failed.as_str())
    );
    let (events, _) = owned
        .operational_history_store
        .load_newest_agent_events(&session_id, &agent_id, 16 * 1024 * 1024)
        .unwrap();
    assert_eq!(
        events
            .iter()
            .filter(
                |event| event.prompt_id.as_deref() == Some(prompt_id.as_str())
                    && event
                        .metadata
                        .contains_key(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
            )
            .count(),
        1,
        "the turn ends once"
    );
    assert_eq!(
        promotions,
        vec![(session_id.clone(), agent_id.clone())],
        "the queue moves on once"
    );
    let session = owned.session_store.get_session(&session_id).unwrap();
    assert_eq!(
        owned
            .prompt_state_owner
            .activate_next_queued_prompt_for_dispatch(&session, &agent_id, None)
            .unwrap()
            .map(|prompt| prompt.id().to_string()),
        Some(next_id),
        "the accepted prompt starts"
    );
    assert_eq!(thread(), None, "on a new thread");
}

#[tokio::test]
async fn structured_submit_resume_failure_clears_agent_and_session_state() {
    let StaleCodexDispatch {
        runtime,
        session_id,
        agent_id,
        run_id,
        prompt_id,
        _worktree,
    } = stale_codex_dispatch("diagnostics-submit-resume").await;
    runtime
        .owned
        .provider_store
        .push_finished_structured_prompt_submit_for_test(
            session_id.as_str().to_string(),
            run_id.as_str().to_string(),
            agent_id.as_str().to_string(),
            prompt_id,
            Err(crate::error::DaemonError::ProviderProtocol {
                provider_run_id: run_id.as_str().to_string(),
                operation: "thread/resume",
                message: "no rollout found for thread".to_string(),
            }),
        );
    let durable_path = runtime.owned.durable_state_store.path().to_path_buf();
    let connection = rusqlite::Connection::open(&durable_path)
        .expect("durable database should open for failure injection");
    connection
        .execute_batch(
            "CREATE TRIGGER fail_resume_clear_append
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'agent.runtime_profile_updated'
             BEGIN
               SELECT RAISE(FAIL, 'injected provider resume clear persistence failure');
             END;",
        )
        .expect("resume clear failure trigger should install");

    let completion_sequence = runtime
        .owned
        .provider_store
        .run_actor_completion_signal()
        .sequence();
    runtime.owned.reap_structured_prompt_jobs();
    assert_eq!(
        runtime
            .owned
            .provider_store
            .run_actor_completion_signal()
            .sequence(),
        completion_sequence,
        "a failed durable settlement must not immediately wake itself for another attempt",
    );

    let failed_clear_session = runtime
        .owned
        .session_snapshot(session_id.as_str())
        .expect("session snapshot should exist after failed clear");
    assert_eq!(
        failed_clear_session.active_provider_run_id(),
        Some(run_id.as_str()),
        "the failed provider must remain active until resume invalidation is durable",
    );
    let failed_clear_prompt = failed_clear_session
        .active_prompt_for_agent(agent_id.as_str())
        .expect("prompt should remain active until resume invalidation succeeds");
    assert_eq!(
        failed_clear_prompt.status(),
        crate::session::PromptStatus::Running,
        "a retryable durable resume clear keeps the turn running for history recovery instead of cancelling it",
    );
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(agent_id.as_str())
            .expect("agent should exist")
            .provider_resume_state()
            .codex_thread_id(),
        Some("stale-thread"),
        "the failed durable write must restore the stale resume in memory",
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run_id.as_str())
            .expect("provider run should exist")
            .state(),
        crate::provider::ProviderRunState::Running,
    );

    connection
        .execute_batch("DROP TRIGGER fail_resume_clear_append;")
        .expect("resume clear failure trigger should be removed");
    let recovered = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let follow_ups = runtime.owned.reap_structured_prompt_jobs();
            if runtime
                .owned
                .session_snapshot(session_id.as_str())
                .unwrap()
                .active_provider_run_id()
                .is_none()
            {
                break follow_ups;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("resume invalidation retry should become durable");

    let session_state = runtime
        .owned
        .session_snapshot(session_id.as_str())
        .expect("session snapshot should exist");
    assert_eq!(session_state.active_provider_run_id(), None);
    let active_after = session_state
        .active_prompt_for_agent(agent_id.as_str())
        .expect("row 1091: prompt stays active for history recovery on a fresh run");
    assert_eq!(active_after.status(), crate::session::PromptStatus::Running);
    assert_eq!(
        recovered.local.len(),
        1,
        "retried missing-rollout recovery must redispatch the same prompt: {:?}",
        recovered.local
    );
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(agent_id.as_str())
            .expect("agent should exist")
            .provider_resume_state()
            .codex_thread_id(),
        None
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run_id.as_str())
            .expect("provider run should exist")
            .state(),
        crate::provider::ProviderRunState::Ended
    );
}

/// Review P2 on #1849 + Row 1091: Codex refuses the gone thread and the first write that clears it
/// fails. The retry keeps the turn out of owner-cancellation and recovers the same turn from
/// Chariox history on a fresh provider run once the durable clear succeeds.
#[tokio::test]
async fn a_resume_refusal_retried_after_a_failed_clear_still_ends_the_turn_failed() {
    let StaleCodexDispatch {
        runtime,
        session_id,
        agent_id,
        run_id,
        prompt_id,
        _worktree,
    } = stale_codex_dispatch("diagnostics-refusal-retry").await;
    runtime
        .owned
        .provider_store
        .push_finished_structured_prompt_submit_for_test(
            session_id.clone(),
            run_id.clone(),
            agent_id.clone(),
            prompt_id.clone(),
            Err(crate::error::DaemonError::ProviderRefusal {
                message: "no rollout found for thread id stale-thread".to_string(),
            }),
        );
    let connection = rusqlite::Connection::open(runtime.owned.durable_state_store.path())
        .expect("durable database should open for failure injection");
    connection
        .execute_batch(
            "CREATE TRIGGER fail_resume_clear_append
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'agent.runtime_profile_updated'
             BEGIN
               SELECT RAISE(FAIL, 'injected provider resume clear persistence failure');
             END;",
        )
        .expect("resume clear failure trigger should install");
    runtime.owned.reap_structured_prompt_jobs();
    let retained = runtime
        .owned
        .session_snapshot(&session_id)
        .unwrap()
        .active_prompt_for_agent(&agent_id)
        .cloned()
        .expect("the failed clear keeps the turn for a retry");
    assert_eq!(retained.status(), crate::session::PromptStatus::Running);
    assert!(!retained.durable_delivery_failure_pending());

    connection
        .execute_batch("DROP TRIGGER fail_resume_clear_append;")
        .expect("resume clear failure trigger should be removed");
    let recovered = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let follow_ups = runtime.owned.reap_structured_prompt_jobs();
            if runtime
                .owned
                .provider_store
                .get_run(&run_id)
                .unwrap()
                .state()
                == crate::provider::ProviderRunState::Ended
            {
                break follow_ups;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the retried recovery retires the failed run and redispatches");
    assert_eq!(recovered.local.len(), 1);
    assert_eq!(recovered.local[0].prompt_id, prompt_id);
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .provider_resume_state()
            .codex_thread_id(),
        None,
        "stale thread must be cleared before fresh-run redispatch"
    );
    assert!(
        runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .unwrap()
            .is_none(),
        "recovered turn must not record a Failed or Cancelled settlement"
    );
}

/// The owner's cancellation reaches the prompt while its deferred `thread/resume` is in flight, and
/// Codex then refuses the gone thread: the cancellation owns the turn's end, and the thread is retired.
#[tokio::test]
async fn an_owner_cancellation_before_a_resume_refusal_ends_the_turn_cancelled() {
    let StaleCodexDispatch {
        runtime,
        session_id,
        agent_id,
        run_id,
        prompt_id,
        _worktree,
    } = stale_codex_dispatch("diagnostics-cancel-before-resume-refusal").await;
    let session = runtime
        .owned
        .session_store
        .get_session(&session_id)
        .unwrap();
    let cancelling = runtime
        .owned
        .prompt_state_owner
        .begin_cancelling_prompt_if_matches(&session, &agent_id, Some(&prompt_id))
        .expect("the owner's cancellation marks the dispatching prompt");
    assert_eq!(
        cancelling.status(),
        crate::session::PromptStatus::Cancelling
    );
    runtime
        .owned
        .provider_store
        .push_finished_structured_prompt_submit_for_test(
            session_id.clone(),
            run_id.clone(),
            agent_id.clone(),
            prompt_id.clone(),
            Err(crate::error::DaemonError::ProviderRefusal {
                message: "no rollout found for thread id stale-thread".to_string(),
            }),
        );
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            runtime.owned.reap_structured_prompt_jobs();
            if runtime
                .owned
                .session_snapshot(&session_id)
                .unwrap()
                .active_prompt_for_agent(&agent_id)
                .is_none()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the refused dispatch settles the prompt");

    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .provider_resume_state()
            .codex_thread_id(),
        None,
        "the refusal still retires the gone thread"
    );
    // The prompt's settlement as the Room's history records it.
    let settlement = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            if let Some(event) = runtime
                .owned
                .operational_history_store
                .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
                .unwrap()
            {
                break event;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the turn's settlement is recorded");
    assert_eq!(
        settlement
            .metadata
            .get(crate::history::PROMPT_SETTLEMENT_STATUS_METADATA_KEY)
            .and_then(serde_json::Value::as_str),
        Some(crate::git_observer::CompletedTurnSettlementStatus::Cancelled.as_str()),
        "the owner's cancellation owns the turn's end: {settlement:?}"
    );
}

/// Row 1091: a restart continuation whose deferred Codex `thread/resume` fails with
/// `no rollout found for thread id` durably clears the stale thread, retires the failed run,
/// keeps the active prompt and pending wait intact (never failing the turn), and queues a
/// history-rebuilt continuation dispatch that tells the fresh thread not to repeat side effects.
#[tokio::test]
async fn row1091_restart_continuation_missing_rollout_rebuilds_from_history_and_keeps_wait() {
    let StaleCodexDispatch {
        runtime,
        session_id,
        agent_id,
        run_id,
        prompt_id,
        _worktree,
    } = stale_codex_dispatch("row1091-restart-continuation").await;

    let recovery_prompt = runtime
        .owned
        .begin_active_prompt_recovery(&session_id, &agent_id, &prompt_id)
        .expect("begin active prompt recovery");
    let operation_id = recovery_prompt
        .durable_recovery_operation_id()
        .expect("recovery operation id")
        .to_string();
    runtime
        .owned
        .mark_active_prompt_recovery_phase(
            &session_id,
            &agent_id,
            &prompt_id,
            &operation_id,
            crate::session::DurablePromptDeliveryPhase::Dispatching,
        )
        .expect("mark recovery dispatching");
    runtime
        .owned
        .provider_store
        .push_finished_structured_prompt_submit_for_test(
            session_id.clone(),
            run_id.clone(),
            agent_id.clone(),
            prompt_id.clone(),
            Err(crate::error::DaemonError::ProviderRefusal {
                message: "no rollout found for thread id stale-thread".to_string(),
            }),
        );

    let follow_ups = runtime.owned.reap_structured_prompt_jobs();

    // 1. Stale thread durably cleared; old run retired with preserve_unwritten_prompt.
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(&agent_id)
            .unwrap()
            .provider_resume_state()
            .codex_thread_id(),
        None,
        "stale Codex thread must be durably cleared"
    );
    let retired = runtime.owned.provider_store.get_run(&run_id).unwrap();
    assert_eq!(retired.state(), crate::provider::ProviderRunState::Ended);
    assert_eq!(
        retired.unwritten_prompt_to_redispatch(),
        Some(prompt_id.as_str()),
        "retired run must preserve the unwritten prompt during redispatch"
    );

    // 2. The active turn stays alive (not settled Failed, agent not Error).
    let active = runtime
        .owned
        .session_snapshot(&session_id)
        .unwrap()
        .active_prompt_for_agent(&agent_id)
        .cloned()
        .expect("row 1091: turn must remain active instead of failing");
    assert_eq!(active.id(), prompt_id);
    assert_ne!(active.status(), crate::session::PromptStatus::Cancelling);
    assert!(
        runtime
            .owned
            .operational_history_store
            .load_prompt_settlement_event(&session_id, &agent_id, &prompt_id)
            .unwrap()
            .is_none(),
        "no Failed turn settlement may be recorded"
    );

    // 3. A history-rebuilt recovery continuation dispatch is queued for a fresh run.
    let [dispatch] = follow_ups.local.as_slice() else {
        panic!(
            "expected one history-rebuild redispatch, got {:?}",
            follow_ups.local
        );
    };
    assert_eq!(dispatch.prompt_id, prompt_id);
    assert_eq!(
        dispatch.source_attachment_id,
        format!(
            "{}{operation_id}",
            crate::runtime::state::restart_recovery_runtime::KERNEL_RECOVERY_ATTACHMENT_PREFIX
        )
    );
    assert!(
        dispatch
            .prompt
            .contains("Do not repeat completed tool calls or external side effects"),
        "continuation must guard against repeating completed builds/pushes: {}",
        dispatch.prompt
    );
    assert!(
        dispatch.prompt.contains(active.prompt()),
        "history-rebuilt continuation must carry the original request text: {}",
        dispatch.prompt
    );
}

/// Row 1091 security/checkpoint boundary: a run with a `required_native_session` (native
/// checkpoint migration) must NOT silently fall back to history when `thread/resume` fails.
#[tokio::test]
async fn row1091_missing_rollout_with_required_native_session_still_fails_closed() {
    let StaleCodexDispatch {
        runtime,
        session_id,
        agent_id,
        run_id,
        prompt_id,
        _worktree,
    } = stale_codex_dispatch("row1091-required-native-session").await;

    let required_resume =
        crate::provider::ProviderResumeState::from_codex_thread_id("stale-thread")
            .requiring_native_session("codex", "stale-thread", None);
    let mut updated_run = runtime.owned.provider_store.get_run(&run_id).unwrap();
    updated_run.set_resume_state(required_resume.clone());
    runtime
        .owned
        .provider_store
        .write()
        .insert_run_for_test(updated_run);
    runtime
        .owned
        .agent_store
        .set_agent_runtime_profile(
            &agent_id,
            "codex",
            Some("gpt-5.5".to_string()),
            Some("default".to_string()),
            required_resume,
        )
        .unwrap();

    runtime
        .owned
        .provider_store
        .push_finished_structured_prompt_submit_for_test(
            session_id.clone(),
            run_id.clone(),
            agent_id.clone(),
            prompt_id.clone(),
            Err(crate::error::DaemonError::ProviderRefusal {
                message: "no rollout found for thread id stale-thread".to_string(),
            }),
        );

    let follow_ups = runtime.owned.reap_structured_prompt_jobs();
    assert!(
        follow_ups.local.is_empty(),
        "required_native_session run must fail closed, never silently rebuild from history"
    );
    assert!(
        runtime
            .owned
            .session_snapshot(&session_id)
            .unwrap()
            .active_prompt_for_agent(&agent_id)
            .is_none(),
        "required_native_session failure settles the turn"
    );
}

/// A structured Codex prompt whose submit is durably Dispatching on its run.
async fn dispatching_structured_codex_prompt(
    name: &str,
) -> (
    crate::test_support::TestWorktree,
    KernelRuntimeState,
    crate::session::RuntimeSession,
    crate::agent::AgentInstance,
    crate::provider::RuntimeProviderRun,
    String,
) {
    let worktree = crate::test_support::TestWorktree::new(name);
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-ack-retry",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "codex",
        "codex",
        "default",
        "gpt-5.5",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-structured-ack-retry",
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
    // The run was launched from the agent's selection; only its native identity is new.
    app.agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "codex",
            Some("gpt-5.5".to_string()),
            None,
            Some("default".to_string()),
            crate::provider::ProviderResumeState::default(),
        )
        .expect("agent selection should match the run");
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "persist this acknowledgement\n",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    let prompt_id = app
        .prompt_owner_active_prompt_for_agent_snapshot(session.id(), agent.id())
        .expect("prompt state should load")
        .expect("prompt should be active")
        .id()
        .to_string();
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        &prompt_id,
        crate::session::DurablePromptDeliveryPhase::Dispatching,
        Some(run.id().to_string()),
        None,
    )
    .expect("structured prompt dispatch should be durable");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    (worktree, runtime, session, agent, run, prompt_id)
}

#[tokio::test]
async fn structured_prompt_acknowledgement_retries_until_profile_and_delivery_are_durable() {
    let (_worktree, runtime, session, agent, run, prompt_id) =
        dispatching_structured_codex_prompt("diagnostics-ack-retry").await;
    runtime
        .owned
        .provider_store
        .push_finished_structured_prompt_submit_for_test(
            session.id().to_string(),
            run.id().to_string(),
            agent.id().to_string(),
            prompt_id.clone(),
            Ok(crate::provider::ProviderPromptSubmitAcknowledgement {
                resume_state: crate::provider::ProviderResumeState::from_codex_thread_id(
                    "codex-thread-acknowledged",
                ),
            }),
        );
    let durable_path = runtime.owned.durable_state_store.path().to_path_buf();
    let connection = rusqlite::Connection::open(&durable_path)
        .expect("durable database should open for failure injection");
    connection
        .execute_batch(
            "CREATE TRIGGER fail_ack_profile_append
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'agent.runtime_profile_updated'
             BEGIN
               SELECT RAISE(FAIL, 'injected acknowledgement profile persistence failure');
             END;",
        )
        .expect("profile failure trigger should install");

    runtime.owned.reap_structured_prompt_jobs();

    connection
        .execute_batch("DROP TRIGGER fail_ack_profile_append;")
        .expect("profile failure trigger should be removed");
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("agent should exist")
            .provider_resume_state()
            .codex_thread_id(),
        None,
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .expect("provider run should exist")
            .resume_state()
            .codex_thread_id(),
        None,
        "the in-memory run acknowledgement must wait for durable profile persistence",
    );
    assert_eq!(
        runtime
            .owned
            .session_snapshot(session.id())
            .expect("session should remain available")
            .active_prompt_for_agent(agent.id())
            .expect("prompt should remain active")
            .durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
    );

    connection
        .execute_batch(
            "CREATE TRIGGER fail_ack_delivery_append
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'session.prompt_state.updated'
             BEGIN
               SELECT RAISE(FAIL, 'injected acknowledgement delivery persistence failure');
             END;",
        )
        .expect("delivery failure trigger should install");
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            runtime.owned.reap_structured_prompt_jobs();
            if runtime
                .owned
                .agent_store
                .get_agent(agent.id())
                .unwrap()
                .provider_resume_state()
                .codex_thread_id()
                == Some("codex-thread-acknowledged")
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("acknowledgement profile retry should become durable");
    connection
        .execute_batch("DROP TRIGGER fail_ack_delivery_append;")
        .expect("delivery failure trigger should be removed");
    assert_eq!(
        runtime
            .owned
            .session_snapshot(session.id())
            .expect("session should remain available")
            .active_prompt_for_agent(agent.id())
            .expect("prompt should remain active")
            .durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Dispatching),
        "a failed delivery append must roll the in-memory and session mirrors back",
    );
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("agent should exist")
            .provider_resume_state()
            .codex_thread_id(),
        Some("codex-thread-acknowledged"),
    );

    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            runtime.owned.reap_structured_prompt_jobs();
            if runtime
                .owned
                .session_snapshot(session.id())
                .unwrap()
                .active_prompt_for_agent(agent.id())
                .unwrap()
                .durable_delivery_phase()
                == Some(crate::session::DurablePromptDeliveryPhase::Delivered)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("acknowledgement delivery retry should become durable");

    let active_prompt = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session should remain available")
        .active_prompt_for_agent(agent.id())
        .expect("acknowledged prompt should remain active")
        .clone();
    assert_eq!(
        active_prompt.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Delivered),
    );
    assert_eq!(
        active_prompt.status(),
        crate::session::PromptStatus::Running
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .expect("provider run should exist")
            .resume_state()
            .codex_thread_id(),
        Some("codex-thread-acknowledged"),
    );
}

// Row 787: a leased worker reports its skill receipt to the home over the relay.
// A refused or unreachable home must not leave the provider's accepted prompt
// Dispatching, where its output is never read and the turn never ends.
#[tokio::test]
async fn a_skill_receipt_the_home_refuses_still_delivers_the_prompt() {
    struct HomeRefusesReceipt;
    impl crate::provider::skill_delivery::SkillPromptBridge for HomeRefusesReceipt {
        fn acknowledge_prompt(
            &self,
            _: &crate::provider::RuntimeProviderRun,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<(), DaemonError> {
            Err(DaemonError::RelayTransport {
                operation: "read relay peer response",
                code: "transport_error".into(),
                message: "sender prompt or leased worker binding is no longer current".into(),
                retryable: true,
            })
        }
        fn acknowledge_hook_context(
            &self,
            _: &crate::provider::RuntimeProviderRun,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<(), DaemonError> {
            Ok(())
        }
        fn acknowledge_tools(
            &self,
            _: &crate::provider::RuntimeProviderRun,
            _: &crate::provider::ProviderPromptSignalBatch,
        ) -> Result<(), DaemonError> {
            Ok(())
        }
        fn acknowledge_typed_leased(
            &self,
            _: &crate::provider::RuntimeProviderRun,
            _: &crate::transport::relay_peer::RemoteWorkspaceLiveSyncContext,
            _: &str,
            _: &[crate::provider::skill_delivery::TypedSkillLoad],
        ) -> Result<(), DaemonError> {
            Ok(())
        }
        fn prepare(
            &self,
            _: &crate::provider::RuntimeProviderRun,
            _: &str,
            _: &str,
            _: &str,
            _: &str,
            _: &crate::prompt_assembly::PromptEnvelope,
        ) -> Result<Option<crate::provider::skill_delivery::ProviderSkillDelivery>, DaemonError>
        {
            Ok(None)
        }
    }
    let (_worktree, runtime, session, agent, run, prompt_id) =
        dispatching_structured_codex_prompt("diagnostics-ack-home-refuses").await;
    runtime
        .owned
        .provider_store
        .set_skill_prompt_bridge(Arc::new(HomeRefusesReceipt));
    runtime
        .owned
        .provider_store
        .push_finished_structured_prompt_submit_for_test(
            session.id().to_string(),
            run.id().to_string(),
            agent.id().to_string(),
            prompt_id,
            Ok(crate::provider::ProviderPromptSubmitAcknowledgement {
                resume_state: crate::provider::ProviderResumeState::from_codex_thread_id(
                    "codex-thread-acknowledged",
                ),
            }),
        );

    runtime.owned.reap_structured_prompt_jobs();

    assert_eq!(
        runtime
            .owned
            .session_snapshot(session.id())
            .unwrap()
            .active_prompt_for_agent(agent.id())
            .expect("the delivered prompt stays active until its turn ends")
            .durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Delivered),
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .unwrap()
            .resume_state()
            .codex_thread_id(),
        Some("codex-thread-acknowledged"),
    );
}

#[tokio::test]
async fn structured_output_resume_retries_without_losing_the_finished_batch() {
    let worktree = crate::test_support::TestWorktree::new("diagnostics-output-resume");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-output-resume-retry",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let initial_resume =
        crate::provider::ProviderResumeState::from_codex_thread_id("codex-thread-output-s1");
    let updated_agent = app
        .agents_mut()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "codex",
            Some("gpt-5.5".to_string()),
            None,
            Some("default".to_string()),
            initial_resume.clone(),
        )
        .expect("initial agent resume should seed");
    app.durable_state_store()
        .append_event(
            "agent.runtime_profile_updated",
            Some(updated_agent.id().to_string()),
            serde_json::json!({
                "agent": &updated_agent,
                "reason": "test_structured_output_resume_seeded",
            }),
        )
        .expect("initial agent resume should persist");
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "codex",
        "codex",
        "default",
        "gpt-5.5",
    )
    .with_agent_id(agent.id())
    .with_resume_state(initial_resume);
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-output-resume-retry",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "test-codex".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("test-codex-runtime".to_string()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "persist the output resume\n",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    let prompt_id = app
        .prompt_owner_active_prompt_for_agent_snapshot(session.id(), agent.id())
        .expect("prompt state should load")
        .expect("prompt should be active")
        .id()
        .to_string();
    app.mark_active_prompt_delivery(
        session.id(),
        agent.id(),
        &prompt_id,
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run.id().to_string()),
        Some("codex-thread-output-s1".to_string()),
    )
    .expect("prompt delivery should persist");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let current_session = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should remain available");
    runtime
        .owned
        .prompt_state_owner
        .mark_active_prompt_running(&current_session, agent.id())
        .expect("acknowledged prompt should be running");
    runtime
        .owned
        .mirror_prompt_owner_agent_state(session.id(), agent.id())
        .expect("running prompt state should persist");
    runtime
        .owned
        .structured_output_records
        .mark_poll_enqueued(run.id(), Some(prompt_id));
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_output_poll_for_test(
            run.id().to_string(),
            Ok(Some(crate::provider::ProviderPromptSignalBatch {
                resolved_resume_state: Some(
                    crate::provider::ProviderResumeState::from_codex_thread_id(
                        "codex-thread-output-s2",
                    ),
                ),
                ..crate::provider::ProviderPromptSignalBatch::default()
            })),
        );
    let durable_path = runtime.owned.durable_state_store.path().to_path_buf();
    let connection = rusqlite::Connection::open(&durable_path)
        .expect("durable database should open for failure injection");
    connection
        .execute_batch(
            "CREATE TRIGGER fail_output_resume_append
             BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'agent.runtime_profile_updated'
             BEGIN
               SELECT RAISE(FAIL, 'injected structured output resume persistence failure');
             END;",
        )
        .expect("output resume failure trigger should install");

    runtime
        .pump_owned_structured_provider_output(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
        )
        .await
        .expect("retryable durable failure should defer the batch");

    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("agent should remain available")
            .provider_resume_state()
            .codex_thread_id(),
        Some("codex-thread-output-s1"),
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .expect("run should remain available")
            .resume_state()
            .codex_thread_id(),
        Some("codex-thread-output-s1"),
        "the process-local run must not advance beyond the durable agent profile",
    );
    let retry_sequence = runtime
        .owned
        .provider_store
        .run_actor_completion_signal()
        .sequence();

    connection
        .execute_batch("DROP TRIGGER fail_output_resume_append;")
        .expect("output resume failure trigger should be removed");
    tokio::time::sleep(std::time::Duration::from_millis(225)).await;
    assert!(
        runtime
            .owned
            .provider_store
            .run_actor_completion_signal()
            .sequence()
            > retry_sequence,
        "the deferred batch should become ready after its retry delay",
    );
    let current_session = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should remain available");
    let active_prompt = current_session
        .active_prompt_for_agent(agent.id())
        .expect("prompt should remain active");
    assert_eq!(
        active_prompt.status(),
        crate::session::PromptStatus::Running
    );
    assert_eq!(
        active_prompt.durable_delivery_phase(),
        Some(crate::session::DurablePromptDeliveryPhase::Delivered),
    );
    runtime
        .pump_owned_structured_provider_output(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
        )
        .await
        .expect("deferred output batch should settle");

    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("agent should remain available")
            .provider_resume_state()
            .codex_thread_id(),
        Some("codex-thread-output-s2"),
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .expect("run should remain available")
            .resume_state()
            .codex_thread_id(),
        Some("codex-thread-output-s2"),
        "the exact drained batch must be retried after storage recovers",
    );
}

#[tokio::test]
async fn first_output_silence_preserves_prompt_without_provider_error() {
    let worktree = crate::test_support::TestWorktree::new("diagnostics-first-output-silence");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-first-output-timeout",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");

    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "codex",
        "codex",
        "default",
        "gpt-5.5",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-first-output-timeout",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "test-codex-timeout".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("test-codex-timeout-runtime".to_string()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());

    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "start but never answer\n",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());
    let prompt_id = app
        .sessions()
        .get_session(session.id())
        .expect("session should exist")
        .active_prompt_for_agent(agent.id())
        .expect("active prompt should exist")
        .id()
        .to_string();
    let mut timed_out_turn = crate::app::ActiveTurnState::new(
        session.id().to_string(),
        agent.id().to_string(),
        prompt_id,
        run.id().to_string(),
    )
    .with_phase(crate::app::ActiveTurnPhase::AwaitingFirstOutput);
    timed_out_turn.started_at_ms = crate::session::unix_epoch_ms().saturating_sub(11 * 60 * 1000);
    app.active_turn_store().start(timed_out_turn);

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .pump_owned_provider_output(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            true,
        )
        .await
        .expect("provider output pump should observe the quiet turn");

    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(
        session_state.active_prompt_for_agent(agent.id()).is_some(),
        "elapsed silence alone must not close the active prompt"
    );
    let run = runtime
        .owned
        .provider_store
        .get_run(run.id())
        .expect("provider run should still exist");
    assert!(
        run.terminal_diagnostic().is_none(),
        "quiet execution is not a provider failure"
    );
    let provider_errors = runtime
        .owned
        .terminal_stream
        .drain_output_records(session.id(), attachment.id())
        .into_iter()
        .filter(|record| record.kind == crate::terminal::TerminalOutputKind::ProviderError)
        .collect::<Vec<_>>();
    assert_eq!(
        provider_errors.len(),
        0,
        "quiet execution must not emit a fabricated provider error"
    );
    let durable_errors = runtime
        .owned
        .operational_history_store
        .load_session_events(session.id(), Some(agent.id()))
        .expect("canonical operational history should load")
        .into_iter()
        .filter(|event| event.kind == crate::history::HistoryEventKind::ProviderError)
        .collect::<Vec<_>>();
    assert_eq!(
        durable_errors.len(),
        0,
        "quiet execution must not persist a fabricated provider error"
    );
    let notices = runtime
        .owned
        .terminal_stream
        .drain_notice_records(session.id(), attachment.id());
    assert!(
        !notices
            .iter()
            .any(|record| record.message.contains("Chariox closed this turn")),
        "clients must not be told a quiet turn failed"
    );
}

#[tokio::test]
async fn quiet_provider_after_output_preserves_active_prompt() {
    let worktree = crate::test_support::TestWorktree::new("diagnostics-quiet-output");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-inactivity-timeout",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");

    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "opencode",
        "opencode",
        "default",
        "zen",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-inactivity-timeout",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "test-opencode-timeout".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("test-opencode-runtime".to_string()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());

    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "start, emit a tool, then stall\n",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());
    crate::transport::flow_control::note_prompt_response_content(&mut app, run.id());
    app.active_turns.mark_streaming(run.id());
    if let Some(state) = app.prompt_activity.write().get_mut(run.id()) {
        state.last_output_at =
            Some(std::time::Instant::now() - std::time::Duration::from_secs(11 * 60));
        state.saw_response_content = true;
    } else {
        panic!("prompt activity should exist for the active run");
    }

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .pump_owned_provider_output(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            true,
        )
        .await
        .expect("provider output pump should observe the quiet turn");

    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(
        session_state.active_prompt_for_agent(agent.id()).is_some(),
        "silence after output must not close a provider turn"
    );
    let run = runtime
        .owned
        .provider_store
        .get_run(run.id())
        .expect("provider run should still exist");
    assert!(
        run.terminal_diagnostic().is_none(),
        "silence after output is not a provider failure"
    );
    let notices = runtime
        .owned
        .terminal_stream
        .drain_notice_records(session.id(), attachment.id());
    assert!(
        !notices
            .iter()
            .any(|record| record.message.contains("Chariox closed this turn")),
        "a quiet turn must not produce a terminal failure notice"
    );
}

#[tokio::test]
async fn quiet_provider_preserves_running_and_completed_tool_turns() {
    let worktree = crate::test_support::TestWorktree::new("diagnostics-quiet-tool");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-active-tool",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "opencode",
        "opencode",
        "default",
        "zen",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-active-tool",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "test-opencode-active-tool".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("test-opencode-active-tool-runtime".to_string()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "run a long compile\n",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key: Some("compile-1".to_string()),
                    bytes: br#"{"id":"compile-1","tool":"bash","status":"running"}"#.to_vec(),
                }],
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("running tool output should be accepted");
    runtime
        .owned
        .prompt_activity
        .write()
        .get_mut(run.id())
        .expect("prompt activity should exist")
        .last_output_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(11 * 60));

    runtime
        .pump_owned_provider_output(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            true,
        )
        .await
        .expect("running tool should remain active during silence");
    assert!(runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist")
        .active_prompt_for_agent(agent.id())
        .is_some());

    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            crate::provider::ProviderPromptSignalBatch {
                chunks: vec![crate::provider::ProviderPromptChunk {
                    kind: crate::terminal::TerminalOutputKind::ProviderTool,
                    merge_key: Some("compile-1".to_string()),
                    bytes: br#"{"id":"compile-1","tool":"bash","status":"completed"}"#.to_vec(),
                }],
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("completed tool output should be accepted");
    runtime
        .owned
        .prompt_activity
        .write()
        .get_mut(run.id())
        .expect("prompt activity should still exist")
        .last_output_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(11 * 60));

    runtime
        .pump_owned_provider_output(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            true,
        )
        .await
        .expect("completed tool does not complete the provider turn");
    assert!(runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist")
        .active_prompt_for_agent(agent.id())
        .is_some());
}

#[tokio::test]
async fn quiet_provider_keeps_managed_process_alive() {
    let worktree = crate::test_support::TestWorktree::new("diagnostics-quiet-managed");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-managed-timeout",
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
        .expect("managed provider should launch");
    let pid = app
        .pty()
        .process_id(run.id())
        .expect("managed provider process should resolve")
        .expect("managed provider should have a pid");
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "start, emit output, then stall\n",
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
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run.id().to_string()),
        None,
    )
    .expect("prompt should bind to the managed provider");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());
    crate::transport::flow_control::note_prompt_response_content(&mut app, run.id());
    app.active_turns.mark_streaming(run.id());
    app.prompt_activity
        .write()
        .get_mut(run.id())
        .expect("prompt activity should exist")
        .last_output_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(11 * 60));

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .pump_owned_provider_output(
            session.id(),
            run.id(),
            vec![attachment.id().to_string()],
            true,
        )
        .await
        .expect("provider output pump should preserve quiet execution");

    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .expect("provider run should remain addressable")
            .state(),
        crate::provider::ProviderRunState::Running,
    );
    assert!(
        crate::runtime::process_health::process_running(pid),
        "silence must not stop the managed provider child"
    );
    runtime
        .fail_owned_provider_prompt(session.id(), run.id(), "test cleanup", true)
        .await
        .expect("test provider should be cleaned up");
}

#[tokio::test]
async fn meta_mode_activation_registers_pending_provider_reload_when_agent_busy() {
    let worktree = crate::test_support::TestWorktree::new("diagnostics-meta-reload");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-meta-reload",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "model",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider run should launch");
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "busy before meta mode\n",
        Vec::new(),
    )
    .expect("prompt should start");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .activate_meta_mode_for_prompt(session.id(), agent.id(), "delegate the queued task")
        .await
        .expect("meta mode should activate");

    assert!(
        runtime
            .owned
            .pending_provider_reloads
            .write()
            .contains_key(agent.id()),
        "busy meta mode activation must register a pending provider reload"
    );
    let agent = runtime
        .owned
        .agent_store
        .get_agent(agent.id())
        .expect("agent should still exist");
    assert!(agent.is_metaagent());
}

#[tokio::test]
async fn metaagent_receives_required_failed_turn_event_on_provider_failure() {
    let worktree = crate::test_support::TestWorktree::new("diagnostics-meta-failure");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::config::DaemonConfig::for_tests())
            .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let metaagent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "codex").with_alias("meta"),
        )
        .expect("metaagent should spawn");
    let metaagent = app
        .agents_mut()
        .activate_agent_meta_mode(metaagent.id(), None)
        .expect("agent should enter meta mode");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-meta-failure",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");

    let worker_request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "codex",
        "codex",
        "default",
        "gpt-5.5",
    )
    .with_agent_id(agent.id());
    let mut worker_run = crate::provider::RuntimeProviderRun::new(
        "provider-run-meta-failure-worker",
        &worker_request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "test-meta-failure-worker".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("test-meta-failure-worker-runtime".to_string()),
        },
    );
    worker_run.mark_running();
    app.providers_mut().insert_run_for_test(worker_run.clone());
    app.update_provider_run_projection(worker_run.clone());

    let meta_request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "codex",
        "codex",
        "default",
        "gpt-5.5",
    )
    .with_agent_id(metaagent.id());
    let mut meta_run = crate::provider::RuntimeProviderRun::new(
        "provider-run-meta-failure-meta",
        &meta_request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "test-meta-failure-meta".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("test-meta-failure-meta-runtime".to_string()),
        },
    );
    meta_run.mark_running();
    app.providers_mut().insert_run_for_test(meta_run.clone());
    app.update_provider_run_projection(meta_run.clone());

    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "start but never answer\n",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    crate::transport::flow_control::note_prompt_started(&mut app, worker_run.id());
    let prompt_id = app
        .sessions()
        .get_session(session.id())
        .expect("session should exist")
        .active_prompt_for_agent(agent.id())
        .expect("active prompt should exist")
        .id()
        .to_string();
    let mut timed_out_turn = crate::app::ActiveTurnState::new(
        session.id().to_string(),
        agent.id().to_string(),
        prompt_id,
        worker_run.id().to_string(),
    )
    .with_phase(crate::app::ActiveTurnPhase::AwaitingFirstOutput);
    timed_out_turn.started_at_ms = crate::session::unix_epoch_ms().saturating_sub(11 * 60 * 1000);
    app.active_turn_store().start(timed_out_turn);

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .fail_owned_provider_prompt(
            session.id(),
            worker_run.id(),
            "provider reported a terminal failure",
            true,
        )
        .await
        .expect("explicit provider failure should settle the turn");

    let events =
        runtime
            .owned
            .metaagent_events
            .list(metaagent.id(), Some("agent.turn.failed"), None, 10);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].source_agent_id.as_deref(), Some(agent.id()));
    assert!(events[0]
        .summary
        .contains("provider reported a terminal failure"));
    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(
        session_state
            .active_prompt_for_agent(metaagent.id())
            .is_some(),
        "failed-turn event should start an inline metaagent prompt when the metaagent is idle"
    );
}

#[test]
fn ea2_75_opencode_runtime_keeps_native_non_retryability() {
    crate::provider::assert_opencode_native_non_retryability();
}
