// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

fn bind_projection_test_worker(app: &DaemonApp, agent_id: &str, run: &str) {
    app.agents()
        .bind_remote_execution(
            agent_id,
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker-kernel".into(),
                worker_machine_id: "worker-machine".into(),
                execution_lease_id: "projection-test-lease".into(),
                leased_agent_id: agent_id.into(),
                active_worker_provider_run_id: Some(run.into()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .unwrap();
}

#[test]
fn stale_worker_snapshot_cannot_restore_profile_before_or_after_substitution() {
    {
        // Stale worker snapshot cannot restore profile after remote substitution.
        assert_stale_worker_snapshot_preserves_selected_profile(Some("current-worker-run"));
    }
    {
        // Stale worker snapshot cannot restore profile before successor dispatch.
        assert_stale_worker_snapshot_preserves_selected_profile(None);
    }
}

fn assert_stale_worker_snapshot_preserves_selected_profile(active_worker_run: Option<&str>) {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "home-client",
            ClientCapabilityLevel::InteractiveStructured,
        ))
        .unwrap();
    app.agents()
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker-kernel".into(),
                worker_machine_id: "worker-machine".into(),
                execution_lease_id: "lease-1".into(),
                leased_agent_id: "leased-agent-1".into(),
                active_worker_provider_run_id: active_worker_run.map(str::to_string),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .unwrap();
    let expected = app
        .agents()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "codex",
            Some("gpt-5.6-sol".into()),
            Some("high".into()),
            Some("selected-codex-account".into()),
            ProviderResumeState::from_codex_thread_id("current-codex-thread"),
        )
        .unwrap();
    let next_prompt = crate::session::PromptQueueItem::new(
        "next-home-prompt",
        attachment.id(),
        agent.id(),
        "next review",
        PromptStatus::Queued,
    );
    let PromptSubmissionOutcome::Started {
        prompt: next_prompt,
    } = app
        .prompt_owner_submit_prepared_prompt(session.id(), next_prompt, false)
        .unwrap()
    else {
        panic!("successor prompt should be active");
    };
    let request = LaunchProviderRequest::new(
        "worker-session",
        "claude-headless",
        "claude-headless",
        "old-claude-account",
        "claude-opus-4-8",
    )
    .with_variant(Some("medium".into()));
    let stale_run = RuntimeProviderRun::new(
        "old-worker-run",
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "old-worker-claude".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    let outcome = RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: session.id().to_string(),
                home_agent_id: agent.id().to_string(),
                provider_run_id: stale_run.id().to_string(),
                provider_run: Some(stale_run.clone()),
                prompts: Vec::new(),
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: vec![RelayProjectedCompletion {
                    model_usage: Vec::new(),
                    background_notifications: Vec::new(),
                    failure: None,
                    message_id: "old-completion".into(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                    home_prompt_id: Some("previous-home-prompt".into()),
                    provider_termination: None,
                }],
                claimed_steer_prompt_ids: Vec::new(),
            },
        )
        .unwrap();
    assert!(!outcome.accepted);
    let current = app.agents().get_agent(agent.id()).unwrap();
    assert_eq!(current.provider(), expected.provider());
    assert_eq!(current.account_profile(), expected.account_profile());
    assert_eq!(current.model(), expected.model());
    assert_eq!(current.effort(), expected.effort());
    assert_eq!(
        current.provider_resume_state(),
        expected.provider_resume_state()
    );
    assert_eq!(
        current
            .remote_execution()
            .unwrap()
            .active_worker_provider_run_id,
        active_worker_run.map(str::to_string)
    );
    assert_eq!(
        app.prompt_owner_active_prompt_for_agent(session.id(), agent.id())
            .unwrap()
            .unwrap()
            .id(),
        next_prompt.id()
    );
}

#[test]
fn native_worker_snapshot_can_establish_run_binding_without_home_dispatch() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .unwrap();
    // `chariox codex` on the worker belongs to a home Codex agent.
    app.agents()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            "codex",
            None,
            None,
            Some("default".into()),
            Default::default(),
        )
        .unwrap();
    app.agents()
        .bind_remote_execution(
            agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker-kernel".into(),
                worker_machine_id: "worker-machine".into(),
                execution_lease_id: "lease-native".into(),
                leased_agent_id: "leased-native".into(),
                active_worker_provider_run_id: None,
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .unwrap();
    let request =
        LaunchProviderRequest::new("worker-room", "codex", "codex", "default", "gpt-5.6-sol")
            .with_client_interface(crate::provider::ProviderClientInterface::NativeTui);
    let run = RuntimeProviderRun::new(
        "native-worker-run",
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "native-worker".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    let outcome = RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: session.id().to_string(),
                home_agent_id: agent.id().to_string(),
                provider_run_id: run.id().to_string(),
                provider_run: Some(run.clone()),
                prompts: Vec::new(),
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: Vec::new(),
                claimed_steer_prompt_ids: Vec::new(),
            },
        )
        .unwrap();
    assert!(outcome.accepted);
    let updated = app.agents().get_agent(agent.id()).unwrap();
    assert_eq!(
        updated
            .remote_execution()
            .unwrap()
            .active_worker_provider_run_id
            .as_deref(),
        Some("native-worker-run")
    );
    assert_eq!(updated.model(), Some("gpt-5.6-sol"));
}

#[test]
fn remote_workflow_completion_preserves_worker_provider_failure_diagnostic() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .unwrap();
    let workflow = app
        .sessions_mut()
        .create_workflow(session.id(), None)
        .unwrap();
    let node = app
        .sessions_mut()
        .add_workflow_node(session.id(), workflow.id(), agent.id())
        .unwrap();
    let endpoint = app
        .sessions_mut()
        .create_workflow_endpoint(session.id(), workflow.id(), node.id(), None)
        .unwrap();
    let run = app
        .sessions_mut()
        .invoke_workflow_endpoint(
            session.id(),
            workflow.id(),
            endpoint.id(),
            Some("review".into()),
        )
        .unwrap();
    let node_run_id = run.node_runs()[0].id().to_string();
    app.sessions_mut()
        .prepare_workflow_turn(
            session.id(),
            run.id(),
            &node_run_id,
            "turn-token".into(),
            "review".into(),
            None,
            None,
        )
        .unwrap();
    app.sessions_mut()
        .start_workflow_node_run(session.id(), run.id(), &node_run_id)
        .unwrap();
    let prompt = crate::session::PromptQueueItem::new(
        "home-prompt",
        crate::scheduler::runtime::workflow_prompt_source_attachment_id(run.id()),
        agent.id(),
        "review",
        PromptStatus::Queued,
    )
    .with_workflow_context(run.id(), &node_run_id);
    let PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .unwrap()
    else {
        panic!("workflow turn should start");
    };
    let request =
        LaunchProviderRequest::new("worker-session", "codex", "codex", "default", "gpt-5.6-sol");
    let mut worker_run = RuntimeProviderRun::new(
        "worker-run-1",
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "worker-codex".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    let diagnostic = "You've hit your session limit";
    worker_run.set_terminal_diagnostic(diagnostic);
    bind_projection_test_worker(&app, agent.id(), "worker-run-1");
    let outcome = RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: session.id().to_string(),
                home_agent_id: agent.id().to_string(),
                provider_run_id: "worker-run-1".to_string(),
                provider_run: Some(worker_run),
                prompts: Vec::new(),
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: vec![RelayProjectedCompletion {
                    model_usage: Vec::new(),
                    background_notifications: Vec::new(),
                    failure: None,
                    message_id: "failed-turn-1".into(),
                    completed_at_ms: crate::session::unix_epoch_ms(),
                    home_prompt_id: Some(prompt.id().into()),
                    provider_termination: None,
                }],
                claimed_steer_prompt_ids: Vec::new(),
            },
        )
        .unwrap();
    let current = app.sessions().get_session(session.id()).unwrap();
    let failed = current.workflow_run(run.id()).unwrap();
    assert_eq!(failed.failure_events().len(), 1);
    assert_eq!(
        failed.failure_events()[0].kind(),
        crate::session::WorkflowFailureKind::ProviderFailure
    );
    assert_eq!(failed.failure_events()[0].message(), diagnostic);
    assert!(app
        .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
        .unwrap()
        .is_none());
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "concurrent-client",
            ClientCapabilityLevel::InteractiveStructured,
        ))
        .unwrap();
    let followup = crate::session::PromptQueueItem::new(
        "concurrent-followup",
        attachment.id(),
        agent.id(),
        "next review",
        PromptStatus::Queued,
    );
    assert!(outcome.failure.is_some());
    assert!(
        matches!(
            app.prompt_owner_submit_prepared_prompt(session.id(), followup, false)
                .unwrap(),
            PromptSubmissionOutcome::Started { .. }
        ),
        "a leased turn is not rerun on a substitute, so settlement holds no admission"
    );
}

#[test]
fn remote_runtime_projection_records_output_and_completion_on_home_session() {
    let worktree = crate::test_support::TestWorktree::new(
        "remote_runtime_projection_records_output_and_completion_on_home_session",
    );
    // The history store outlives the app below, so the config keeps its state directory.
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-a",
            ClientCapabilityLevel::InteractiveStructured,
        ))
        .expect("attachment should attach");
    let metaagent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(CreateAgentRequest::new(session.id(), "dev-stub").with_alias("meta"))
        .expect("metaagent should spawn");
    let metaagent = app
        .agents_mut()
        .activate_agent_meta_mode(metaagent.id(), None)
        .expect("agent should enter meta mode");
    let trace_subscription = app.metaagent_trace_subscription_store().subscribe(
        session.id(),
        metaagent.id(),
        agent.id(),
        crate::runtime::metaagent_trace::MetaagentTraceMode::Compact,
    );
    let clock = crate::session::test_clock::pin(1_700_000_000_000);
    let prompt = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "remote prompt",
            Vec::new(),
        )
        .expect("prompt should start");
    let PromptSubmissionOutcome::Started { prompt } = prompt else {
        panic!("prompt should be active");
    };
    let started_at_ms = app
        .operational_history_store()
        .load_session_events(session.id(), Some(agent.id()))
        .expect("prompt history should load")
        .into_iter()
        .find(|event| event.prompt_id.as_deref() == Some(prompt.id()))
        .expect("prompt history event should exist")
        .timestamp_ms;
    assert_eq!(started_at_ms, 1_700_000_000_000);
    // Pin the history clock so projected output is strictly earlier than completion
    // regardless of host load.
    let output_at_ms = started_at_ms + 4_000;
    let completed_at_ms = started_at_ms + 9_000;
    clock.set(output_at_ms);
    let projected_completion = RelayProjectedCompletion {
        model_usage: Vec::new(),
        background_notifications: Vec::new(),
        failure: None,
        message_id: "assistant-msg-1".to_string(),
        completed_at_ms,
        home_prompt_id: Some(prompt.id().to_string()),
        provider_termination: None,
    };

    bind_projection_test_worker(&app, agent.id(), "remote:worker:provider-run-1");
    RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: session.id().to_string(),
                home_agent_id: agent.id().to_string(),
                provider_run_id: "remote:worker:provider-run-1".to_string(),
                provider_run: None,
                prompts: Vec::new(),
                output_chunks: vec![RelayProjectedOutputChunk {
                    kind: TerminalOutputKind::ProviderOutput,
                    merge_key: Some("assistant-1".to_string()),
                    bytes: b"remote output".to_vec(),
                }],
                notices: vec![crate::transport::relay_peer::RelayProjectedNotice::status(
                    "remote notice",
                )],
                completions: vec![projected_completion.clone(), projected_completion],
                claimed_steer_prompt_ids: Vec::new(),
            },
        )
        .expect("projection should succeed");

    let outputs = app
        .terminal_mut()
        .drain_output_records(session.id(), attachment.id());
    assert_eq!(outputs.len(), 1);
    assert_eq!(outputs[0].agent_id.as_deref(), Some(agent.id()));
    assert_eq!(outputs[0].prompt_id.as_deref(), Some(prompt.id()));
    assert_eq!(outputs[0].bytes, b"remote output".to_vec());

    let notices = app
        .terminal_mut()
        .drain_notice_records(session.id(), attachment.id());
    assert_eq!(notices.len(), 1);
    assert_eq!(notices[0].agent_id.as_deref(), Some(agent.id()));
    assert_eq!(notices[0].message, "remote notice");

    let completions = app
        .terminal_mut()
        .drain_completion_records(session.id(), attachment.id());
    assert_eq!(completions.len(), 1);
    assert_eq!(completions[0].agent_id.as_deref(), Some(agent.id()));
    assert_eq!(completions[0].message_id, "assistant-msg-1");

    let trace_outputs = app
        .terminal_mut()
        .drain_output_records(session.id(), &trace_subscription.recipient_attachment_id);
    assert_eq!(trace_outputs.len(), 1);
    assert_eq!(trace_outputs[0].agent_id.as_deref(), Some(agent.id()));
    assert_eq!(trace_outputs[0].prompt_id.as_deref(), Some(prompt.id()));
    assert_eq!(trace_outputs[0].bytes, b"remote output".to_vec());

    let trace_notices = app
        .terminal_mut()
        .drain_notice_records(session.id(), &trace_subscription.recipient_attachment_id);
    assert_eq!(trace_notices.len(), 1);
    assert_eq!(trace_notices[0].agent_id.as_deref(), Some(agent.id()));
    assert_eq!(trace_notices[0].message, "remote notice");

    let trace_completions = app
        .terminal_mut()
        .drain_completion_records(session.id(), &trace_subscription.recipient_attachment_id);
    assert_eq!(trace_completions.len(), 1);
    assert_eq!(trace_completions[0].agent_id.as_deref(), Some(agent.id()));
    assert_eq!(trace_completions[0].message_id, "assistant-msg-1");

    let projected = app
        .session_state_projection_store()
        .get(session.id())
        .expect("projection should refresh");
    assert!(projected
        .prompt_states()
        .get(agent.id())
        .and_then(|state| state.active_prompt())
        .is_none());

    let operational_history = app.operational_history_store();
    let recorded_output = operational_history
        .load_session_events(session.id(), Some(agent.id()))
        .expect("output history should load")
        .into_iter()
        .find(|event| event.kind == crate::history::HistoryEventKind::ProviderOutput)
        .expect("projected provider output should be recorded");
    assert_eq!(recorded_output.timestamp_ms, output_at_ms);
    drop(clock);
    drop(app);
    let response = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("history runtime should build")
        .block_on(
            crate::runtime::history_requests::execute_session_history_outline_request(
                operational_history,
                crate::local::GetSessionHistoryOutlineRequest {
                    session_id: session.id().to_string(),
                    after_sequence: None,
                    include_prefetched_content: false,
                    agent_ids: Some(vec![agent.id().to_string()]),
                    latest_prompt_count: Some(4),
                    cursor: None,
                },
            ),
        )
        .expect("history outline should reload");
    let crate::local::LocalDaemonResponse::SessionHistoryOutline { agents, .. } = response else {
        panic!("history outline response should load");
    };
    let turn = agents
        .first()
        .and_then(|agent| agent.turns.first())
        .expect("remote turn should reload");
    assert_eq!(turn.prompt_id.as_deref(), Some(prompt.id()));
    assert_eq!(
        turn.lifecycle,
        crate::local::SessionHistoryOutlineTurnLifecycle::Completed
    );
    assert_eq!(turn.started_at_ms, started_at_ms);
    assert_eq!(turn.completed_at_ms, Some(completed_at_ms));
    assert!(completed_at_ms > turn.started_at_ms);
}

#[test]
fn remote_runtime_projection_preserves_authoritative_provider_termination() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    // The provider launch now preflights the worktree as a real working
    // directory. Use an arbitrary real path to preserve arbitrary-cwd parity
    // instead of a synthetic string that never existed on disk.
    let _tmp = crate::test_support::TestTempDir::new("remote-termination-worktree");
    let worktree = _tmp.join(format!(
        "chariox-remote-termination-worktree-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    std::fs::create_dir_all(&worktree).expect("termination worktree should exist");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new(
                worktree.display().to_string(),
                worktree.display().to_string(),
            )
            .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-termination",
            ClientCapabilityLevel::InteractiveStructured,
        ))
        .expect("attachment should attach");
    let PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "remote prompt that exits",
            Vec::new(),
        )
        .expect("prompt should start")
    else {
        panic!("prompt should be active");
    };
    let termination = crate::provider::ProviderRunTermination::process_exit(137, 9_999);

    bind_projection_test_worker(&app, agent.id(), "remote:worker:provider-run-exited");
    RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: session.id().to_string(),
                home_agent_id: agent.id().to_string(),
                provider_run_id: "remote:worker:provider-run-exited".to_string(),
                provider_run: None,
                prompts: Vec::new(),
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: vec![RelayProjectedCompletion {
                    model_usage: Vec::new(),
                    background_notifications: Vec::new(),
                    failure: None,
                    message_id: "provider-exit-1".to_string(),
                    completed_at_ms: 9_999,
                    home_prompt_id: Some(prompt.id().to_string()),
                    provider_termination: Some(termination.clone()),
                }],
                claimed_steer_prompt_ids: Vec::new(),
            },
        )
        .expect("termination projection should settle");

    assert_eq!(
        app.agents()
            .get_agent(agent.id())
            .expect("agent should remain projected")
            .state(),
        crate::agent::AgentState::Error,
    );
    let completed = app
        .completed_git_turn_snapshot_store()
        .latest_projection_for_agent(session.id(), agent.id())
        .expect("failed remote turn should remain projected");
    assert_eq!(
        completed.settlement_status,
        crate::git_observer::CompletedTurnSettlementStatus::Failed,
    );
    assert_eq!(completed.provider_termination, Some(termination));
}

#[test]
fn stale_remote_completion_replay_does_not_complete_the_next_prompt() {
    let worktree = crate::test_support::TestWorktree::new(
        "stale_remote_completion_replay_does_not_complete_the_next_prompt",
    );
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-a",
            ClientCapabilityLevel::InteractiveStructured,
        ))
        .expect("attachment should attach");
    let first = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "first remote prompt",
            Vec::new(),
        )
        .expect("first prompt should start");
    let PromptSubmissionOutcome::Started { prompt: first } = first else {
        panic!("first prompt should be active");
    };
    let stale_completion = RelayProjectedCompletion {
        model_usage: Vec::new(),
        background_notifications: Vec::new(),
        failure: None,
        message_id: "assistant-msg-1".to_string(),
        completed_at_ms: 1234,
        home_prompt_id: Some(first.id().to_string()),
        provider_termination: None,
    };
    bind_projection_test_worker(&app, agent.id(), "remote:worker:provider-run-1");
    RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: session.id().to_string(),
                home_agent_id: agent.id().to_string(),
                provider_run_id: "remote:worker:provider-run-1".to_string(),
                provider_run: None,
                prompts: Vec::new(),
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: vec![stale_completion.clone()],
                claimed_steer_prompt_ids: Vec::new(),
            },
        )
        .expect("first completion should project");
    let _ = app
        .terminal_mut()
        .drain_completion_records(session.id(), attachment.id());

    app.agents().clear_remote_execution(agent.id()).unwrap();
    let second = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "second remote prompt",
            Vec::new(),
        )
        .expect("second prompt should start");
    let PromptSubmissionOutcome::Started { prompt: second } = second else {
        panic!("second prompt should be active");
    };

    bind_projection_test_worker(&app, agent.id(), "remote:worker:provider-run-1");
    RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: session.id().to_string(),
                home_agent_id: agent.id().to_string(),
                provider_run_id: "remote:worker:provider-run-1".to_string(),
                provider_run: None,
                prompts: Vec::new(),
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: vec![stale_completion],
                claimed_steer_prompt_ids: Vec::new(),
            },
        )
        .expect("stale replay should be ignored");

    let active = app
        .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
        .expect("active prompt should load")
        .expect("second prompt must remain active");
    assert_eq!(active.id(), second.id());
    assert!(app
        .terminal_mut()
        .drain_completion_records(session.id(), attachment.id())
        .is_empty());
}

#[test]
fn native_completion_correlation_distinguishes_durable_and_native_prompts() {
    let mut app =
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client-a",
            ClientCapabilityLevel::InteractiveStructured,
        ))
        .expect("attachment should attach");
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "durable remote prompt",
        crate::session::PromptStatus::Queued,
    )
    .with_durable_operation("operation-1", "fingerprint-1");
    let outcome = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    let PromptSubmissionOutcome::Started { prompt } = outcome else {
        panic!("prompt should be active");
    };
    assert_eq!(prompt.durable_operation_id(), Some("operation-1"));

    bind_projection_test_worker(&app, agent.id(), "remote:worker:provider-run-1");
    RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: session.id().to_string(),
                home_agent_id: agent.id().to_string(),
                provider_run_id: "remote:worker:provider-run-1".to_string(),
                provider_run: None,
                prompts: Vec::new(),
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: vec![RelayProjectedCompletion {
                    model_usage: Vec::new(),
                    background_notifications: Vec::new(),
                    failure: None,
                    message_id: "prior-native-completion".to_string(),
                    completed_at_ms: 1234,
                    home_prompt_id: None,
                    provider_termination: None,
                }],
                claimed_steer_prompt_ids: Vec::new(),
            },
        )
        .expect("unscoped native completion should be ignored");

    let active = app
        .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
        .expect("active prompt should load")
        .expect("durable prompt must remain active");
    assert_eq!(active.id(), prompt.id());
    assert!(app
        .terminal_mut()
        .drain_completion_records(session.id(), attachment.id())
        .is_empty());

    bind_projection_test_worker(&app, agent.id(), "remote:worker:provider-run-1");
    RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: session.id().to_string(),
                home_agent_id: agent.id().to_string(),
                provider_run_id: "remote:worker:provider-run-1".to_string(),
                provider_run: None,
                prompts: Vec::new(),
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: vec![RelayProjectedCompletion {
                    model_usage: Vec::new(),
                    background_notifications: Vec::new(),
                    failure: None,
                    message_id: "current-home-completion".to_string(),
                    completed_at_ms: 5678,
                    home_prompt_id: Some(prompt.id().to_string()),
                    provider_termination: None,
                }],
                claimed_steer_prompt_ids: Vec::new(),
            },
        )
        .expect("scoped home completion should settle the prompt");

    assert!(app
        .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
        .expect("prompt state should load")
        .is_none());
    let completions = app
        .terminal_mut()
        .drain_completion_records(session.id(), attachment.id());
    assert_eq!(completions.len(), 1);
    assert_eq!(completions[0].message_id, "current-home-completion");

    bind_projection_test_worker(&app, agent.id(), "remote:worker:provider-run-1");
    RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
                home_session_id: session.id().to_string(),
                home_agent_id: agent.id().to_string(),
                provider_run_id: "remote:worker:provider-run-1".to_string(),
                provider_run: None,
                prompts: vec![crate::transport::relay_peer::RelayProjectedPrompt {
                    prompt_id: "native-prompt".to_string(),
                    text: "native-origin prompt".to_string(),
                }],
                output_chunks: Vec::new(),
                notices: Vec::new(),
                completions: vec![RelayProjectedCompletion {
                    model_usage: Vec::new(),
                    background_notifications: Vec::new(),
                    failure: None,
                    message_id: "native-completion".to_string(),
                    completed_at_ms: 6789,
                    home_prompt_id: None,
                    provider_termination: None,
                }],
                claimed_steer_prompt_ids: Vec::new(),
            },
        )
        .expect("unscoped completion should settle a native-origin prompt");

    assert!(app
        .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
        .expect("native prompt state should load")
        .is_none());
    let completions = app
        .terminal_mut()
        .drain_completion_records(session.id(), attachment.id());
    assert_eq!(completions.len(), 1);
    assert_eq!(completions[0].message_id, "native-completion");
}

#[test]
fn mp08_mp10_mp11_leased_completion_persists_home_bound_usage_per_provider() {
    {
        // MP-08 MP-10 MP-11 leased completion persists home bound usage.
        assert_leased_usage_model("managed-dev-stub", "default", "provider-resolved-model");
    }
    {
        // Leased claude accounting model does not change second turn profile.
        assert_leased_usage_model("claude", "claude-sonnet-4-6", "claude/claude-sonnet-4-6");
    }
}

fn assert_leased_usage_model(provider: &str, selected_model: &str, accounted_model: &str) {
    assert_leased_usage_model_with_runs(provider, selected_model, accounted_model, None);
}

#[test]
fn leased_codex_accounting_metadata_preserves_second_task_admission() {
    let runs = crate::provider::codex_accounting_runs_for_test();
    assert_leased_usage_model_with_runs("codex", "codex/gpt-6.1-sol", "gpt-6.1-sol", Some(runs));
}

fn assert_leased_usage_model_with_runs(
    provider: &str,
    selected_model: &str,
    accounted_model: &str,
    mut measured_runs: Option<Vec<RuntimeProviderRun>>,
) {
    let worktree = crate::test_support::TestWorktree::new("mp08-leased-usage");
    let mut config =
        DaemonConfig::for_tests().with_session_history_root(worktree.path().join("history"));
    config.user_config_path = worktree.path().join("config.toml");
    config.user_config.history.operational.path =
        Some(worktree.path().join("history.db").display().to_string());
    config.user_config.artifacts.operational.root =
        Some(worktree.path().join("artifacts").display().to_string());
    config.user_config.artifacts.operational.index_path =
        Some(worktree.path().join("artifacts.db").display().to_string());
    config.user_config.state.path = Some(worktree.path().join("state.db").display().to_string());
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "client",
            ClientCapabilityLevel::InteractiveStructured,
        ))
        .unwrap();
    let PromptSubmissionOutcome::Started { prompt } = app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "usage task",
            Vec::new(),
        )
        .unwrap()
    else {
        panic!("prompt starts")
    };
    // Home selects the profile before admitting worker projections; a worker
    // cannot switch the home agent from the stub used to start this fixture.
    app.agents()
        .set_agent_runtime_profile_with_account_profile(
            agent.id(),
            provider,
            Some(selected_model.into()),
            None,
            Some("default".into()),
            Default::default(),
        )
        .unwrap();
    assert_eq!(
        app.agents().get_agent(agent.id()).unwrap().provider(),
        provider
    );
    assert_eq!(
        app.agents().get_agent(agent.id()).unwrap().model(),
        Some(selected_model)
    );
    bind_projection_test_worker(&app, agent.id(), "worker-run");
    let request = LaunchProviderRequest::new(
        "worker-session",
        provider,
        provider,
        "default",
        selected_model,
    )
    .with_agent_id("worker-agent");
    let mut run = RuntimeProviderRun::new(
        "worker-run",
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "usage-fixture".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    let usage = crate::usage_accounting::codex_usage(&serde_json::json!({"inputTokens":30,"cachedInputTokens":10,"outputTokens":7,"reasoningOutputTokens":2})).unwrap();
    run.set_turn_accounting_model(Some(accounted_model.into()));
    run.set_usage(crate::provider::ProviderRunTokenUsage {
        accounting: Some(usage),
        turn_accounting: Some(usage),
        ..Default::default()
    });
    if let Some(runs) = &mut measured_runs {
        run = runs.remove(0).projected_for_home_agent_with_id(
            "worker-run",
            "worker-session",
            "worker-agent",
        );
    }
    let event = crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
        home_session_id: session.id().into(),
        home_agent_id: agent.id().into(),
        provider_run_id: "worker-run".into(),
        provider_run: Some(run),
        prompts: Vec::new(),
        output_chunks: Vec::new(),
        notices: Vec::new(),
        completions: vec![RelayProjectedCompletion {
            model_usage: Vec::new(),
            background_notifications: Vec::new(),
            failure: None,
            message_id: "usage-completion".into(),
            completed_at_ms: 1234,
            home_prompt_id: Some(prompt.id().into()),
            provider_termination: None,
        }],
        claimed_steer_prompt_ids: Vec::new(),
    };
    RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("foreign-worker"),
            event.clone(),
        )
        .unwrap();
    assert!(
        crate::usage_accounting::report::load(&app.operational_history_store(), session.id())
            .unwrap()
            .turns
            .iter()
            .all(|t| t.provider_run_id
                != crate::provider::projected_leased_provider_run_id(agent.id(), "worker-run"))
    );
    RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            event.clone(),
        )
        .unwrap();
    let report =
        crate::usage_accounting::report::load(&app.operational_history_store(), session.id())
            .unwrap();
    let turn = report
        .turns
        .iter()
        .find(|t| {
            t.prompt_id == prompt.id()
                && t.provider_run_id
                    == crate::provider::projected_leased_provider_run_id(agent.id(), "worker-run")
        })
        .expect("home usage must be measured");
    assert_eq!(turn.session_id, session.id());
    assert_eq!(turn.agent_id, agent.id());
    assert!(turn.completed);
    assert_eq!(turn.usage, Some(usage));
    assert_eq!(turn.provider, provider);
    assert_eq!(turn.model, accounted_model);
    assert_eq!(
        app.agents().get_agent(agent.id()).unwrap().model(),
        Some(selected_model)
    );
    if measured_runs.is_some() {
        // Use the benchmark's actual next-task admission check over Home's
        // post-completion profile and retained worker binding.
        let current = app.agents().get_agent(agent.id()).unwrap();
        let payload = serde_json::json!({
            "snapshot": {"session": {"id": session.id(), "agents": [{
                "id": current.id(), "provider": current.provider(), "model": current.model(),
                "remoteExecution": {"workerKernelId": current.remote_execution().unwrap().worker_kernel_id}
            }]}},
            "request": {"home_session_ref": session.id(), "home_agent_id": agent.id(),
                "worker_kernel_id": "worker-kernel", "provider": provider, "model": selected_model}
        });
        let mut gate = std::process::Command::new("python3")
            .arg("-c")
            .arg("import json,sys; from contract import leased_target; x=json.load(sys.stdin); leased_target(x['snapshot'],x['request'])")
            .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../cli/scripts/benchmarks/evals-phase1"))
            .env("PYTHONDONTWRITEBYTECODE", "1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn().unwrap();
        {
            let mut input = gate.stdin.take().unwrap();
            std::io::Write::write_all(&mut input, payload.to_string().as_bytes()).unwrap();
        }
        let result = gate.wait_with_output().unwrap();
        assert!(
            result.status.success(),
            "second leased task admission: {}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    let before = report.clone();
    RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            event.clone(),
        )
        .unwrap();
    assert_eq!(
        crate::usage_accounting::report::load(&app.operational_history_store(), session.id())
            .unwrap(),
        before
    );
    let second = crate::session::PromptQueueItem::new(
        "second-home-prompt",
        attachment.id(),
        agent.id(),
        "next task",
        crate::session::PromptStatus::Queued,
    );
    let PromptSubmissionOutcome::Started { prompt: second } = app
        .prompt_owner_submit_prepared_prompt(session.id(), second, false)
        .unwrap()
    else {
        panic!("second leased prompt starts")
    };
    let mut second_event = event;
    let crate::transport::relay_peer::RelayPeerEvent::LeasedRuntimeProjection {
        completions,
        provider_run,
        ..
    } = &mut second_event;
    {
        completions[0].home_prompt_id = Some(second.id().into());
        completions[0].message_id = "second-usage-completion".into();
        if let Some(runs) = &mut measured_runs {
            *provider_run = Some(runs.remove(0).projected_for_home_agent_with_id(
                "worker-run",
                "worker-session",
                "worker-agent",
            ));
            assert!(runs.is_empty());
        }
    }
    let before_second_projection =
        crate::usage_accounting::report::load(&app.operational_history_store(), session.id())
            .unwrap();
    assert_eq!(
        app.agents()
            .get_agent(agent.id())
            .unwrap()
            .remote_execution()
            .unwrap()
            .active_worker_provider_run_id,
        None
    );
    let refused = RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            second_event.clone(),
        )
        .unwrap();
    assert!(
        !refused.accepted,
        "a completed run must be admitted for the next prompt"
    );
    assert_eq!(
        crate::usage_accounting::report::load(&app.operational_history_store(), session.id())
            .unwrap(),
        before_second_projection
    );
    assert_eq!(
        app.prompt_owner_active_prompt_for_agent(session.id(), agent.id())
            .unwrap()
            .unwrap()
            .id(),
        second.id()
    );
    // This projection fixture models the dispatch acknowledgement separately:
    // completion retired the previous admission, even when the worker reuses its run.
    app.agents()
        .set_remote_execution_active_worker_provider_run_id(agent.id(), Some("worker-run".into()))
        .expect("second dispatch acknowledgement binds its worker run");
    let accepted = RemoteLeaseRuntime::new(&mut app)
        .project_remote_runtime_projection(
            crate::runtime::relay_peer_authority::test_projection_authority("worker-kernel"),
            second_event,
        )
        .unwrap();
    assert!(accepted.accepted);
    let second_report =
        crate::usage_accounting::report::load(&app.operational_history_store(), session.id())
            .unwrap();
    let second_usage = second_report
        .turns
        .iter()
        .find(|turn| turn.prompt_id == second.id())
        .expect("second bound accounting turn");
    assert_eq!(second_usage.model, accounted_model);
    assert_eq!(second_usage.usage, Some(usage));
    assert_eq!(
        app.agents().get_agent(agent.id()).unwrap().model(),
        Some(selected_model)
    );
}

#[test]
fn mp08_context_only_update_preserves_only_its_own_measured_prompt() {
    let scratch = crate::test_support::TestTempDir::new("accounting-context-receipt");
    let store =
        crate::history::OperationalHistoryStore::open(scratch.join("history.sqlite")).unwrap();
    let mut agent = crate::agent::AgentInstance::new(
        "agent",
        "agent-ref",
        "room",
        None,
        "claude",
        None,
        None,
        None,
        crate::agent::GridPosition::new(0, 0, 1, 1),
    );
    agent.set_parent_agent(Some(crate::agent::AgentRef::local("parent")));
    let request =
        LaunchProviderRequest::new("room", "claude", "claude", "default", "claude-sonnet-4-6")
            .with_agent_id(agent.id());
    let run = RuntimeProviderRun::new(
        "run",
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "context-receipt-fixture".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    let first = crate::session::PromptQueueItem::new(
        "first",
        "attachment",
        agent.id(),
        "first",
        crate::session::PromptStatus::Running,
    );
    let second = crate::session::PromptQueueItem::new(
        "second",
        "attachment",
        agent.id(),
        "second",
        crate::session::PromptStatus::Running,
    );
    let usage = crate::usage_accounting::claude_usage(&serde_json::json!({
        "input_tokens": 20, "output_tokens": 5, "cache_read_input_tokens": 6,
        "cache_creation_input_tokens": 4,
        "cache_creation": {"ephemeral_5m_input_tokens": 4, "ephemeral_1h_input_tokens": 0},
    }))
    .unwrap();
    store
        .save_model_usage(
            "room",
            agent.id(),
            first.id(),
            run.id(),
            "claude",
            &[crate::provider::ModelTurnUsage {
                model: "claude-sonnet-4-6".into(),
                tokens: crate::provider::ModelTokenCounts {
                    input_tokens: 30,
                    output_tokens: 5,
                    cached_input_tokens: 6,
                    cache_write_input_tokens: 4,
                },
            }],
        )
        .unwrap();
    let measured = crate::provider::ProviderPromptSignalBatch {
        resolved_model: Some("claude-sonnet-4-6".into()),
        resolved_usage: Some(crate::provider::ProviderRunTokenUsage {
            accounting: Some(usage),
            turn_accounting: Some(usage),
            ..Default::default()
        }),
        prompt_completed: true,
        ..Default::default()
    };
    crate::usage_accounting::record::provider_batch(&store, &run, &agent, &first, &measured)
        .unwrap();
    let before = crate::usage_accounting::report::latest(&store, "room", first.id(), run.id())
        .unwrap()
        .unwrap();
    assert_eq!(before.usage, Some(usage));
    assert_eq!(before.parent_agent_id.as_deref(), Some("parent"));
    let context = crate::provider::ProviderPromptSignalBatch {
        resolved_usage: Some(crate::provider::ProviderRunTokenUsage {
            accounting: Some(usage),
            turn_accounting: None,
            context_tokens: Some(12),
            context_window: Some(1_000_000),
            ..Default::default()
        }),
        ..Default::default()
    };
    crate::usage_accounting::record::provider_batch(&store, &run, &agent, &first, &context)
        .unwrap();
    assert_eq!(
        crate::usage_accounting::report::latest(&store, "room", first.id(), run.id())
            .unwrap()
            .unwrap(),
        before,
        "context without new turn authority preserves the exact measured prompt receipt"
    );
    crate::usage_accounting::record::provider_batch(&store, &run, &agent, &second, &context)
        .unwrap();
    let successor = crate::usage_accounting::report::latest(&store, "room", second.id(), run.id())
        .unwrap()
        .unwrap();
    assert_eq!(successor.usage, None);
    assert!(serde_json::to_value(&successor)
        .unwrap()
        .get("api_equivalent_nanodollars")
        .is_none());
    assert_eq!(successor.parent_agent_id.as_deref(), Some("parent"));
}
