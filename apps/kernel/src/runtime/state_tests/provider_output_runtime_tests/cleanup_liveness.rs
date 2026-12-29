// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[tokio::test]
async fn stopped_workflow_cancellation_acknowledgement_cases() {
    {
        eprintln!("case: cancellation_acknowledgement_does_not_fail_an_already_stopped_workflow");
        assert_stopped_workflow_cancellation_acknowledgement(false).await;
    }
    {
        eprintln!("case: cancellation_acknowledgement_preserves_existing_workflow_failures");
        assert_stopped_workflow_cancellation_acknowledgement(true).await;
    }
}

async fn assert_stopped_workflow_cancellation_acknowledgement(existing_failure: bool) {
    let worktree = crate::test_support::TestWorktree::new("cleanup-cancel-ack");
    let mut app = DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "cancel-ack-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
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
        .invoke_workflow_endpoint(session.id(), workflow.id(), endpoint.id(), None)
        .unwrap();
    let prompt = crate::session::PromptQueueItem::new(
        "cancel-ack-prompt",
        attachment.id(),
        agent.id(),
        "cancel",
        crate::session::PromptStatus::Queued,
    )
    .with_workflow_context(run.id(), run.node_runs()[0].id());
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt.clone(), false)
        .unwrap();
    app.sessions_mut()
        .cancel_workflow_run(session.id(), run.id())
        .unwrap();
    if existing_failure {
        app.sessions_mut()
            .record_workflow_failure_event(
                session.id(),
                run.id(),
                crate::session::WorkflowFailureEvent::new(
                    crate::session::WorkflowFailureKind::ProviderFailure,
                    run.node_runs()[0].id(),
                    Vec::new(),
                    "provider failed before stop",
                ),
            )
            .unwrap();
    }
    let expected_failures = app
        .sessions()
        .resolve_workflow_run_ref(session.id(), run.id())
        .unwrap()
        .failure_events()
        .to_vec();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    for _ in 0..2 {
        runtime
            .owned
            .workflow_cancel_prompt(session.id(), &prompt)
            .unwrap();
        let mut app = app.lock().await;
        crate::app::workflow_runtime::cancel_workflow_prompt_from_runtime(
            &mut app,
            session.id(),
            &prompt,
        )
        .unwrap();
        let stopped = app
            .sessions()
            .resolve_workflow_run_ref(session.id(), run.id())
            .unwrap();
        assert_eq!(stopped.status(), crate::session::WorkflowRunStatus::Stopped);
        assert_eq!(
            stopped.failure_events(),
            expected_failures,
            "acknowledging an intentional stop must preserve failure events unchanged"
        );
    }
}

#[tokio::test]
async fn owned_provider_exit_state_cases() {
    {
        eprintln!("case: unexpected_owned_provider_exit_marks_active_agent_error");
        assert_owned_provider_exit_state(false).await;
    }
    {
        eprintln!("case: cancelled_owned_provider_exit_does_not_mark_agent_error");
        assert_owned_provider_exit_state(true).await;
    }
}

#[tokio::test]
async fn completed_claude_transcript_exit_settles_prompt_without_agent_error() {
    let worktree = crate::test_support::TestWorktree::new("cleanup-completed-claude");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-completed-claude-exit",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "claude",
        "claude-headless",
        "default",
        "claude-opus-4-8",
    )
    .with_agent_id(agent.id())
    .with_client_interface(crate::provider::ProviderClientInterface::NativeTui);
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-completed-claude-exit",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "completed-claude-exit".to_string(),
            pty_target: Some("provider-run-completed-claude-exit".to_string()),
            pty_program: Some("/bin/sh".to_string()),
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        "prompt-completed-claude-exit",
        attachment.id(),
        agent.id(),
        "finish normally\n",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt.clone(), false)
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
    .expect("prompt should be delivered");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());
    crate::transport::flow_control::note_prompt_response_content(&mut app, run.id());
    crate::transport::flow_control::mark_prompt_completion_recorded(&mut app, run.id());
    let ended = app
        .providers_mut()
        .mark_run_ended_provider_only(session.id(), run.id())
        .expect("provider run should end")
        .into_run();
    app.update_provider_run_projection(ended);

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    assert!(runtime
        .reconcile_provider_run_exit(session.id(), run.id())
        .await
        .expect("completed Claude exit should reconcile"));

    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(session_state.active_prompt_for_agent(agent.id()).is_none());
    assert_ne!(
        runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("agent should remain available")
            .state(),
        crate::agent::AgentState::Error,
    );
    let completed = runtime
        .owned
        .completed_git_turn_snapshots
        .latest_projection_for_agent(session.id(), agent.id())
        .expect("completed turn should remain projected");
    assert_eq!(
        completed.settlement_status,
        crate::git_observer::CompletedTurnSettlementStatus::Completed,
    );
    assert_eq!(completed.provider_termination, None);
}

#[tokio::test]
async fn claude_transcript_limit_diagnostic_survives_provider_exit_settlement() {
    assert_stored_exit(
        "Provider reported a substitutable resource limit: You've hit your session limit",
        &[],
    )
    .await;
}

#[tokio::test]
async fn row2950_stored_sign_in_exit_without_recovery_keeps_its_advice() {
    assert_stored_exit(
        "Not signed in",
        &["Not signed in. Sign in again in Provider Accounts, then send the request again."],
    )
    .await;
}

async fn assert_stored_exit(diagnostic: &str, expected: &[&str]) {
    let worktree = crate::test_support::TestWorktree::new("cleanup-claude-limit");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-claude-limit-exit",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "claude",
        "claude-headless",
        "default",
        "claude-opus-4-8",
    )
    .with_agent_id(agent.id())
    .with_client_interface(crate::provider::ProviderClientInterface::NativeTui);
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-claude-limit-exit",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "claude-limit-exit".to_string(),
            pty_target: Some("provider-run-claude-limit-exit".to_string()),
            pty_program: Some("/bin/sh".to_string()),
            pty_args: Vec::new(),
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    let prompt = crate::session::PromptQueueItem::new(
        "prompt-claude-limit-exit",
        attachment.id(),
        agent.id(),
        "continue work\n",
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
    .expect("prompt should be delivered");
    let run = app
        .providers_mut()
        .record_terminal_diagnostic(run.id(), diagnostic.to_string())
        .expect("diagnostic should be recorded");
    app.update_provider_run_projection(run);
    let ended = app
        .providers_mut()
        .mark_run_ended_provider_only(session.id(), "provider-run-claude-limit-exit")
        .expect("provider run should end")
        .into_run();
    app.update_provider_run_projection(ended);

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    assert!(runtime
        .reconcile_provider_run_exit(session.id(), "provider-run-claude-limit-exit")
        .await
        .expect("Claude exit should reconcile"));

    crate::runtime::state::assert_exit_lines(
        &runtime,
        session.id(),
        agent.id(),
        "provider-run-claude-limit-exit",
        expected,
    );
    let completed = runtime
        .owned
        .completed_git_turn_snapshots
        .latest_projection_for_agent(session.id(), agent.id())
        .expect("failed turn should remain projected");
    assert_eq!(
        completed.settlement_status,
        crate::git_observer::CompletedTurnSettlementStatus::Failed
    );
    assert!(runtime
        .owned
        .provider_store
        .get_run("provider-run-claude-limit-exit")
        .expect("run should remain available")
        .terminal_diagnostic()
        .is_some_and(|value| value == diagnostic));
}

async fn assert_owned_provider_exit_state(cancelling: bool) {
    let worktree = crate::test_support::TestWorktree::new("cleanup-owned-exit");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-unexpected-exit",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "codex",
                "default",
                "gpt-5",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider should launch");
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "do work\n",
        Vec::new(),
    )
    .expect("prompt should start");
    if cancelling {
        app.prompt_owner_begin_cancelling_active_prompt(session.id(), agent.id())
            .expect("cancellation should be recorded before provider exit");
    }
    let ended = app
        .providers_mut()
        .mark_run_ended_provider_only(session.id(), run.id())
        .expect("provider run should end")
        .into_run();
    app.update_provider_run_projection(ended);

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let outcome = runtime
        .settle_unexpected_provider_run_exit(
            session.id(),
            run.id(),
            agent.id(),
            crate::provider::ProviderRunTermination::process_exit(17, 42),
        )
        .await
        .expect("unexpected provider exit should settle");

    assert!(outcome.had_active_prompt);
    assert_eq!(outcome.cancelled_prompt, cancelling);
    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(session_state.active_prompt_for_agent(agent.id()).is_none());
    let agent_state = runtime
        .owned
        .agent_store
        .get_agent(agent.id())
        .expect("agent should remain available")
        .state();
    let completed = runtime
        .owned
        .completed_git_turn_snapshots
        .latest_projection_for_agent(session.id(), agent.id())
        .expect("settled turn should remain projected");
    if cancelling {
        assert_ne!(
            agent_state,
            crate::agent::AgentState::Error,
            "a deliberate cancellation must not become an unexpected provider failure"
        );
        assert_eq!(
            completed.provider_termination, None,
            "a deliberate cancellation must not record a provider failure termination"
        );
    } else {
        assert_eq!(agent_state, crate::agent::AgentState::Error);
        assert_eq!(
            completed.settlement_status,
            crate::git_observer::CompletedTurnSettlementStatus::Failed,
        );
        assert_eq!(
            completed.provider_termination,
            Some(crate::provider::ProviderRunTermination::process_exit(
                17, 42
            )),
        );
    }
}

#[tokio::test]
async fn unexpected_owned_provider_exit_promotes_queued_prompt_once_on_replacement_run() {
    assert_exit_with_successor(None, false).await;
}

#[tokio::test]
async fn row2950_ended_run_diagnostic_names_the_lost_message_once_before_its_successor() {
    assert_exit_with_successor(Some("fixture diagnostic"), false).await;
}

#[tokio::test]
async fn row2950_lost_message_names_sign_in_and_the_successor() {
    assert_exit_with_successor(Some("Not signed in"), false).await;
}

#[tokio::test]
async fn row2950_refused_successor_keeps_the_undelivered_message_notice_once() {
    assert_exit_with_successor(Some("Not signed in"), true).await;
}

async fn assert_exit_with_successor(diagnostic: Option<&str>, refuse_successor: bool) {
    let worktree = crate::test_support::TestWorktree::new("cleanup-exit-queue");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_model("default"),
        )
        .expect("test agent should spawn");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-unexpected-exit-queue",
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
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider should launch");
    if diagnostic.is_some() {
        let prompt = crate::session::PromptQueueItem::new(
            "first-undelivered",
            attachment.id(),
            agent.id(),
            "first prompt\n",
            crate::session::PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { prompt } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .unwrap()
        else {
            panic!("first prompt should start")
        };
        app.mark_active_prompt_delivery(
            session.id(),
            agent.id(),
            prompt.id(),
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            Some(run.id().to_string()),
            None,
        )
        .unwrap();
    } else {
        app.submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "first prompt\n",
            Vec::new(),
        )
        .expect("first prompt should start");
    }
    match app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "queued prompt\n",
            Vec::new(),
        )
        .expect("second prompt should queue")
    {
        crate::session::PromptSubmissionOutcome::Queued { .. } => {}
        other => panic!("second prompt should queue, got {other:?}"),
    };
    if let Some(diagnostic) = diagnostic {
        let diagnosed = app
            .providers_mut()
            .record_terminal_diagnostic(run.id(), diagnostic.to_string())
            .unwrap();
        app.update_provider_run_projection(diagnosed);
    }
    let ended = app
        .providers_mut()
        .mark_run_ended_provider_only(session.id(), run.id())
        .expect("provider run should end")
        .into_run();
    app.update_provider_run_projection(ended);

    if refuse_successor {
        app.agents()
            .set_agent_runtime_profile_with_account_profile(
                agent.id(),
                "missing-successor-adapter",
                Some("default".into()),
                None,
                None,
                agent.provider_resume_state().clone(),
            )
            .unwrap();
    }
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    if refuse_successor {
        let error = runtime
            .reconcile_provider_run_exit(session.id(), run.id())
            .await
            .expect_err("the successor cannot start on an unregistered adapter");
        assert!(
            matches!(&error, crate::error::DaemonError::ProviderAdapterNotFound { adapter_key }
            if adapter_key == "missing-successor-adapter"),
            "{error:?}"
        );
        let check = || {
            crate::runtime::state::assert_exit_lines(
            &runtime, session.id(), agent.id(), run.id(),
            &["Your message did not reach the agent. Not signed in. Sign in again in Provider Accounts, then send the request again."],
        )
        };
        check();
        runtime
            .reconcile_provider_run_exit(session.id(), run.id())
            .await
            .unwrap();
        check();
        return;
    }
    if let Some(diagnostic) = diagnostic {
        assert!(runtime
            .reconcile_provider_run_exit(session.id(), run.id())
            .await
            .unwrap());
        let expected = if diagnostic == "Not signed in" {
            "Your earlier message did not reach the agent. The next message is running. Not signed in. Sign in again in Provider Accounts, then send the request again."
        } else {
            "Your earlier message did not reach the agent: the provider process was no longer running and its exit was not observed. The next message is running. Send the earlier one again if you still need it."
        };
        crate::runtime::state::assert_exit_lines(
            &runtime,
            session.id(),
            agent.id(),
            run.id(),
            &[expected],
        );
    } else {
        let outcome = runtime
            .settle_unexpected_provider_run_exit(
                session.id(),
                run.id(),
                agent.id(),
                crate::provider::ProviderRunTermination::process_exit(1, 43),
            )
            .await
            .expect("unexpected provider exit should settle and replace");

        assert!(outcome.had_active_prompt);
        assert!(outcome.started_next_prompt);
        crate::runtime::state::assert_exit_lines(
            &runtime,
            session.id(),
            agent.id(),
            run.id(),
            &["The provider stopped unexpectedly: provider process exited with status 1."],
        );
    }
    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    let active_prompt = session_state
        .active_prompt_for_agent(agent.id())
        .expect("queued prompt should be active on the replacement run");
    assert_eq!(active_prompt.prompt(), "queued prompt\n");
    assert_ne!(
        runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("replacement agent should remain available")
            .state(),
        crate::agent::AgentState::Error,
    );
    assert_ne!(
        runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("replacement agent should remain available")
            .state(),
        crate::agent::AgentState::Working,
        "promoted turn must not persist stored Working in agent_store",
    );
    let projected_list = crate::runtime::session_read_control::execute_list_sessions_request(
        &runtime,
        crate::local::ListSessionsRequest,
    )
    .await
    .expect("ListSessions should succeed");
    let crate::local::LocalDaemonResponse::SessionsListed { sessions } = projected_list else {
        panic!("expected SessionsListed");
    };
    assert_eq!(
        sessions
            .iter()
            .find(|item| item.id() == session.id())
            .expect("session should be listed")
            .agents()
            .iter()
            .find(|item| item.id() == agent.id())
            .expect("agent should be listed")
            .state(),
        crate::agent::AgentState::Working,
        "ListSessions must project Working while the promoted turn runs",
    );
    let active_prompt_id = active_prompt.id().to_string();
    assert!(session_state
        .queued_prompts_for_agent(agent.id())
        .is_none_or(std::collections::VecDeque::is_empty));

    // MP-08/MP-10: an asynchronous dispatch can report the old process's
    // failure after liveness has already promoted the queued turn.
    runtime
        .fail_owned_provider_prompt(session.id(), run.id(), "old connection closed", true)
        .await
        .expect("late old-run failure should be ignored");
    let after_late_failure = runtime.owned.session_snapshot(session.id()).unwrap();
    assert_eq!(
        after_late_failure
            .active_prompt_for_agent(agent.id())
            .map(crate::session::PromptQueueItem::id),
        Some(active_prompt_id.as_str()),
        "MP-08/MP-10 stale provider failure must preserve the promoted turn",
    );
    assert_ne!(
        runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .unwrap()
            .state(),
        crate::agent::AgentState::Error
    );
    let after_late_list = crate::runtime::session_read_control::execute_list_sessions_request(
        &runtime,
        crate::local::ListSessionsRequest,
    )
    .await
    .expect("ListSessions should succeed after late old-run failure");
    let crate::local::LocalDaemonResponse::SessionsListed { sessions } = after_late_list else {
        panic!("expected SessionsListed");
    };
    assert_eq!(
        sessions
            .iter()
            .find(|item| item.id() == session.id())
            .expect("session should be listed")
            .agents()
            .iter()
            .find(|item| item.id() == agent.id())
            .expect("agent should be listed")
            .state(),
        crate::agent::AgentState::Working,
        "promoted turn remains Working in ListSessions after ignored late old-run failure",
    );

    let repeated = runtime
        .settle_unexpected_provider_run_exit(
            session.id(),
            run.id(),
            agent.id(),
            crate::provider::ProviderRunTermination::process_exit(1, 43),
        )
        .await
        .expect("repeated exit reconciliation should be idempotent");
    assert!(!repeated.had_active_prompt);
    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should still exist");
    assert_eq!(
        session_state
            .active_prompt_for_agent(agent.id())
            .map(crate::session::PromptQueueItem::id),
        Some(active_prompt_id.as_str()),
        "the queued prompt must be promoted exactly once",
    );
}

#[tokio::test]
async fn unexpected_owned_provider_exit_without_active_prompt_preserves_agent_state() {
    let worktree = crate::test_support::TestWorktree::new("cleanup-idle-exit");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "codex",
                "default",
                "gpt-5",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider should launch");
    let state_before = agent.state();
    app.pty_mut()
        .remove_process_retrying(run.id())
        .expect("idle provider process should stop");
    crate::app::ProviderLaunchProcessRuntime::new(&mut app)
        .remove_run(run.id())
        .expect("idle provider process should stop");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let ended = runtime
        .reconcile_provider_run_exit(session.id(), run.id())
        .await
        .expect("idle provider exit should reconcile");

    assert!(ended);
    assert_eq!(
        runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .expect("agent should remain available")
            .state(),
        state_before,
    );
    let history = runtime
        .owned
        .operational_history_store
        .load_session_events(session.id(), Some(agent.id()))
        .expect("idle agent history should load");
    assert!(!history.iter().any(|event| {
        event.kind == crate::history::HistoryEventKind::Notice
            && event
                .content
                .as_deref()
                .is_some_and(|content| content.contains("ended unexpectedly"))
    }));
}

#[tokio::test]
async fn owned_end_session_clears_stale_prompt_runtime_state_for_already_ended_session() {
    let worktree = crate::test_support::TestWorktree::new("cleanup-end-session");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let run = app
        .launch_provider(crate::provider::LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "codex",
            "default",
            "gpt-5",
        ))
        .expect("provider should launch");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .end_session(session.id())
        .await
        .expect("session should end once");
    {
        let app = app.lock().await;
        app.prompt_activity_store().write().insert(
            run.id().to_string(),
            crate::app::ActivePromptState {
                prompt_id: None,
                last_output_at: Some(Instant::now()),
                saw_response_content: true,
                completion_recorded: true,
                settlement_requested: true,
                active_tools: Default::default(),
                active_tool_started_at_ms: Default::default(),
                active_tool_output: Default::default(),
                active_background_tools: Default::default(),
            },
        );
        app.active_turn_store().start(
            crate::app::ActiveTurnState::new(
                session.id().to_string(),
                agent.id().to_string(),
                "prompt-stale".to_string(),
                run.id().to_string(),
            )
            .with_phase(crate::app::ActiveTurnPhase::Settling),
        );
    }

    runtime
        .end_session(session.id())
        .await
        .expect("already ended session should clean stale runtime state");

    let app = app.lock().await;
    assert!(
        !app.prompt_activity_store().read().contains_key(run.id()),
        "prompt activity should not survive already-ended session cleanup"
    );
    assert!(
        !app.active_turn_store().snapshot().contains_key(run.id()),
        "active turn should not survive already-ended session cleanup"
    );
}

#[tokio::test]
async fn owned_liveness_reconciliation_settles_already_ended_active_prompt() {
    let worktree = crate::test_support::TestWorktree::new("cleanup-liveness-ended");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_model("default"),
        )
        .expect("test agent should spawn");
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
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider should launch");
    app.update_provider_run_projection(run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "do work\n",
        Vec::new(),
    )
    .expect("prompt should start");
    match app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "queued work\n",
            Vec::new(),
        )
        .expect("queued prompt should submit")
    {
        crate::session::PromptSubmissionOutcome::Queued { .. } => {}
        other => panic!("second prompt should queue, got {other:?}"),
    }
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());
    let ended = app
        .providers_mut()
        .mark_run_ended_provider_only(session.id(), run.id())
        .expect("provider run should be marked ended")
        .into_run();
    app.update_provider_run_projection(ended);

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let already_ended = runtime
        .reconcile_provider_run_exit(session.id(), run.id())
        .await
        .expect("already-ended liveness reconciliation should succeed");

    assert!(already_ended);
    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    let active_prompt = session_state
        .active_prompt_for_agent(agent.id())
        .expect("already-ended reconciliation should advance one queued prompt");
    assert_eq!(active_prompt.prompt(), "queued work\n");
    assert!(session_state
        .queued_prompts_for_agent(agent.id())
        .is_none_or(std::collections::VecDeque::is_empty));
    let completed = runtime
        .owned
        .completed_git_turn_snapshots
        .latest_projection_for_agent(session.id(), agent.id())
        .expect("dead-run settlement should remain projected");
    let outcome = serde_json::to_value(&completed).expect("turn serializes")["outcome"].clone();
    let termination = completed
        .provider_termination
        .expect("dead-run settlement should expose provider termination");
    assert!(termination.reason.contains("exit was not observed"));
    assert_eq!(outcome["kind"], "provider_crashed", "{outcome}");
    assert_eq!(outcome["retryable"], true, "{outcome}");
    assert!(
        !runtime.owned.provider_output_deadlines.contains(run.id()),
        "the prior provider output timer must be cleared"
    );
    let app = app.lock().await;
    assert!(
        !app.prompt_activity_store().read().contains_key(run.id()),
        "already-ended provider reconciliation should clear prompt activity"
    );
    assert!(
        !app.active_turn_store().snapshot().contains_key(run.id()),
        "already-ended provider reconciliation should clear active turn state"
    );
}

#[tokio::test]
async fn ended_run_reconciliation_fails_an_accepted_prompt_instead_of_completing_it() {
    // m3h: a Room's first prompt was accepted (not yet bound to its run) when
    // that run ended; reconciliation closed the turn as completed with no
    // output, so the person's prompt was lost as if it had succeeded.
    let worktree = crate::test_support::TestWorktree::new("cleanup-accepted-prompt");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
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
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider should launch");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        "first-prompt",
        attachment.id(),
        agent.id(),
        "first prompt\n",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("first prompt should be admitted")
    else {
        panic!("first prompt should start");
    };
    assert!(prompt.durable_delivery_provider_run_id().is_none());
    // A failed launch ends the run and clears the selection before delivery.
    let ended = app
        .providers_mut()
        .mark_run_ended_provider_only(session.id(), run.id())
        .expect("provider run should be marked ended")
        .into_run();
    app.update_provider_run_projection(ended);
    app.sessions
        .set_active_provider_run(session.id(), None)
        .expect("selection should clear");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .reconcile_provider_run_exit(session.id(), run.id())
        .await
        .expect("already-ended liveness reconciliation should succeed");

    let completed = runtime
        .owned
        .completed_git_turn_snapshots
        .latest_projection_for_agent(session.id(), agent.id())
        .expect("the ended run's prompt should be settled");
    let outcome = serde_json::to_value(&completed).expect("turn serializes")["outcome"].clone();
    assert_ne!(outcome["kind"], "completed", "{outcome}");
    assert_eq!(outcome["retryable"], true, "{outcome}");
    assert!(
        !outcome["reason"].as_str().unwrap_or_default().is_empty(),
        "{outcome}"
    );
}

#[tokio::test]
async fn runs_started_in_one_millisecond_leave_their_accepted_prompt_to_the_later_one() {
    // Two runs of the agent started in the same millisecond must not each count
    // as the later one: the unbound prompt would then belong to neither and stay
    // active after both ended.
    let worktree = crate::test_support::TestWorktree::new("cleanup-same-ms-runs");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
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
    let first = app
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
        .expect("provider should launch");
    let mut second = serde_json::to_value(&first).expect("run serializes");
    let second_id = format!(
        "provider-run-{}",
        first
            .id()
            .strip_prefix("provider-run-")
            .and_then(|number| number.parse::<u64>().ok())
            .expect("run ids are numbered")
            + 1
    );
    second["id"] = second_id.clone().into();
    let second = serde_json::from_value::<crate::provider::RuntimeProviderRun>(second)
        .expect("run deserializes")
        .with_started_at_ms_for_test(first.started_at_ms());
    app.providers_mut().insert_run_for_test(second);
    let prompt = crate::session::PromptQueueItem::new(
        "first-prompt",
        attachment.id(),
        agent.id(),
        "first prompt\n",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("first prompt should be admitted")
    else {
        panic!("first prompt should start");
    };
    assert!(prompt.durable_delivery_provider_run_id().is_none());
    for run_id in [first.id(), second_id.as_str()] {
        let ended = app
            .providers_mut()
            .mark_run_ended_provider_only(session.id(), run_id)
            .expect("provider run should be marked ended")
            .into_run();
        app.update_provider_run_projection(ended);
    }
    app.sessions
        .set_active_provider_run(session.id(), None)
        .expect("selection should clear");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    for run_id in [first.id(), second_id.as_str()] {
        runtime
            .reconcile_provider_run_exit(session.id(), run_id)
            .await
            .expect("already-ended liveness reconciliation should succeed");
    }

    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(
        session_state.active_prompt_for_agent(agent.id()).is_none(),
        "the later run's end must settle the accepted prompt"
    );
    let completed = runtime
        .owned
        .completed_git_turn_snapshots
        .latest_projection_for_agent(session.id(), agent.id())
        .expect("the later run's prompt should be settled");
    let outcome = serde_json::to_value(&completed).expect("turn serializes")["outcome"].clone();
    assert_ne!(outcome["kind"], "completed", "{outcome}");
    assert_eq!(outcome["retryable"], true, "{outcome}");
}

async fn agent_with_accepted_prompt_on_live_run(
    label: &str,
) -> (
    crate::test_support::TestWorktree,
    DaemonApp,
    crate::session::RuntimeSession,
    String,
    crate::provider::RuntimeProviderRun,
    String,
    String,
) {
    let worktree = crate::test_support::TestWorktree::new(label);
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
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
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider should launch");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        "second-prompt",
        attachment.id(),
        agent.id(),
        "second prompt\n",
        crate::session::PromptStatus::Queued,
    );
    let crate::session::PromptSubmissionOutcome::Started { prompt } = app
        .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should be admitted")
    else {
        panic!("prompt should start");
    };
    assert!(prompt.durable_delivery_provider_run_id().is_none());
    let attachment_id = attachment.id().to_string();
    let prompt_id = prompt.id().to_string();
    (
        worktree,
        app,
        session,
        agent.id().to_string(),
        run,
        attachment_id,
        prompt_id,
    )
}

#[tokio::test]
async fn provider_exit_between_turns_retires_its_run_and_keeps_the_next_prompt() {
    // V2 on the L12 union: the idle provider was killed, its exit was seen with
    // no turn running, and the prompt sent right after failed with it.
    let (_worktree, app, session, agent_id, run, _, prompt_id) =
        agent_with_accepted_prompt_on_live_run("cleanup-idle-exit").await;
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .apply_owned_structured_output_batch(
            session.id(),
            run.id(),
            Vec::new(),
            crate::provider::ProviderPromptSignalBatch {
                terminal_failure: Some(
                    "Claude Code exited before completing the active turn: signal: 9 (SIGKILL)"
                        .to_string(),
                ),
                ..crate::provider::ProviderPromptSignalBatch::default()
            },
        )
        .await
        .expect("the idle exit should be accepted");

    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(run.id())
            .expect("run should remain stored")
            .state(),
        crate::provider::ProviderRunState::Ended,
        "a provider that exited between turns retires its run"
    );
    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert_eq!(
        session_state
            .active_prompt_for_agent(&agent_id)
            .map(|prompt| prompt.id().to_string())
            .as_deref(),
        Some(prompt_id.as_str()),
        "the prompt that never reached the exited provider stays to run on a fresh one"
    );
}

#[tokio::test]
async fn dispatch_moves_to_a_live_run_after_a_stale_idle_poll_reports_exit() {
    let (_worktree, app, session, agent_id, exited, attachment_id, prompt_id) =
        agent_with_accepted_prompt_on_live_run("cleanup-idle-exit-dispatch").await;
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    // The poll started while the provider was idle. Its result reaches the
    // output pump after the next prompt has been admitted.
    runtime
        .owned
        .structured_output_records
        .mark_poll_enqueued(exited.id(), None);
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_output_poll_for_test(
            exited.id().to_string(),
            Ok(Some(crate::provider::ProviderPromptSignalBatch {
                terminal_failure: Some(
                    "Claude Code exited before completing the active turn: signal: 9 (SIGKILL)"
                        .to_string(),
                ),
                ..Default::default()
            })),
        );
    runtime
        .pump_owned_structured_provider_output(session.id(), exited.id(), Vec::new())
        .await
        .expect("the idle exit should be drained");
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(exited.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended,
        "the stale poll still reports that the idle provider exited"
    );
    let live = {
        let mut app = app.lock().await;
        let live = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "default",
                )
                .with_agent_id(&agent_id),
            )
            .expect("a fresh provider should launch");
        app.update_provider_run_projection(live.clone());
        live
    };
    let dispatch = crate::app::KernelPromptDispatch {
        session_id: session.id().to_string(),
        provider_run_id: exited.id().to_string(),
        agent_id: agent_id.clone(),
        prompt_id,
        target_active_prompt_id: None,
        source_attachment_id: attachment_id,
        prompt: "second prompt\n".to_string(),
        hidden_system_context: String::new(),
        attachments: Vec::new(),
        prompt_origin: crate::session::PromptOrigin::Chariox,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        steering: false,
    };
    runtime
        .enqueue_prompt_dispatch(&dispatch)
        .await
        .expect("a dispatch to an ended run should move to a live run");

    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    let prompt = session_state
        .active_prompt_for_agent(&agent_id)
        .expect("the prompt should stay active");
    assert_eq!(prompt.durable_delivery_provider_run_id(), Some(live.id()));
}

/// Row 361: a turn was delivered before a cold restart; the run recovery started for its
/// continuation could not open the old session and exited at once. The continuation never
/// reached that run, so it goes to a live one instead of failing the recovery pass.
#[tokio::test]
async fn a_restart_continuation_moves_off_a_run_that_ended_before_it() {
    let (_worktree, mut app, session, agent_id, exited, _, prompt_id) =
        agent_with_accepted_prompt_on_live_run("cleanup-restart-continuation").await;
    app.mark_active_prompt_delivery(
        session.id(),
        &agent_id,
        &prompt_id,
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some("provider-run-before-restart".to_string()),
        Some("provider-session-before-restart".to_string()),
    )
    .expect("the turn was delivered before the restart");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let operation_id = runtime
        .owned
        .begin_active_prompt_recovery(session.id(), &agent_id, &prompt_id)
        .expect("recovery should begin")
        .durable_recovery_operation_id()
        .expect("recovery should have an operation")
        .to_string();
    runtime
        .owned
        .mark_active_prompt_recovery_phase(
            session.id(),
            &agent_id,
            &prompt_id,
            &operation_id,
            crate::session::DurablePromptDeliveryPhase::Dispatching,
        )
        .expect("the continuation is being sent");
    // Its process exited while idle, as when it could not open the old session.
    runtime
        .owned
        .provider_store
        .terminate_run_provider_only(session.id(), exited.id())
        .expect("the run should end");
    runtime
        .owned
        .session_store
        .set_active_provider_run(session.id(), None)
        .expect("the session pointer should clear");
    let live = {
        let mut app = app.lock().await;
        let live = app
            .launch_provider(
                crate::provider::LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "default",
                )
                .with_agent_id(&agent_id),
            )
            .expect("a fresh provider should launch");
        app.update_provider_run_projection(live.clone());
        live
    };
    let dispatch = crate::app::KernelPromptDispatch {
        session_id: session.id().to_string(),
        provider_run_id: exited.id().to_string(),
        agent_id: agent_id.clone(),
        prompt_id,
        target_active_prompt_id: None,
        source_attachment_id: format!(
            "{}{operation_id}",
            crate::runtime::state::restart_recovery_runtime::KERNEL_RECOVERY_ATTACHMENT_PREFIX
        ),
        prompt: "continue the interrupted turn\n".to_string(),
        hidden_system_context: String::new(),
        attachments: Vec::new(),
        prompt_origin: crate::session::PromptOrigin::Chariox,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        steering: false,
    };
    runtime
        .enqueue_prompt_dispatch(&dispatch)
        .await
        .expect("a continuation for an ended run should move to a live run");

    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    let prompt = session_state
        .active_prompt_for_agent(&agent_id)
        .expect("the turn should stay active");
    assert_eq!(prompt.durable_delivery_provider_run_id(), Some(live.id()));
}

#[tokio::test]
async fn idle_process_submit_rejection_retires_the_run_and_redispatches_the_prompt() {
    let (_worktree, app, session, agent_id, old, _, prompt_id) =
        agent_with_accepted_prompt_on_live_run("cleanup-idle-submit-exit").await;
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .mark_active_prompt_delivery(
            session.id(),
            &agent_id,
            &prompt_id,
            crate::session::DurablePromptDeliveryPhase::Dispatching,
            Some(old.id().to_string()),
            None,
        )
        .unwrap();
    runtime
        .owned
        .provider_store
        .write()
        .push_finished_structured_prompt_submit_for_test(
            session.id().to_string(),
            old.id().to_string(),
            agent_id.clone(),
            prompt_id.clone(),
            Err(DaemonError::IdleProviderProcessExited {
                provider_run_id: old.id().to_string(),
            }),
        );
    let follow_ups = runtime.owned.reap_structured_prompt_jobs();
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(old.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    let [dispatch] = follow_ups.local.as_slice() else {
        panic!("expected one redispatch");
    };
    assert_eq!(dispatch.prompt_id, prompt_id);
    // A completion-driven output pump can reconcile the ended run before
    // the replacement dispatch acquires its lane.
    assert!(runtime
        .reconcile_provider_run_exit(session.id(), old.id())
        .await
        .unwrap());
    assert_eq!(
        runtime
            .owned
            .session_snapshot(session.id())
            .unwrap()
            .active_prompt_for_agent(&agent_id)
            .unwrap()
            .id(),
        prompt_id
    );
    let fresh = app
        .lock()
        .await
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(&agent_id),
        )
        .unwrap();
    app.lock()
        .await
        .update_provider_run_projection(fresh.clone());
    runtime.enqueue_prompt_dispatch(dispatch).await.unwrap();
    assert_eq!(
        runtime
            .owned
            .session_snapshot(session.id())
            .unwrap()
            .active_prompt_for_agent(&agent_id)
            .unwrap()
            .durable_delivery_provider_run_id(),
        Some(fresh.id())
    );
}

#[tokio::test]
async fn stale_provider_exit_does_not_settle_prompt_on_replacement_run() {
    let worktree = crate::test_support::TestWorktree::new("cleanup-stale-exit");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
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
    let stale_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "codex",
                "default",
                "gpt-5",
            )
            .with_agent_id(agent.id()),
        )
        .expect("initial provider should launch");
    let ended = app
        .providers_mut()
        .mark_run_ended_provider_only(session.id(), stale_run.id())
        .expect("initial provider should end")
        .into_run();
    app.update_provider_run_projection(ended);
    let replacement_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "codex",
                "default",
                "gpt-5",
            )
            .with_agent_id(agent.id()),
        )
        .expect("replacement provider should launch");
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(agent.id()),
        "continue on the replacement\n",
        Vec::new(),
    )
    .expect("replacement prompt should start");
    let prompt_id = app
        .sessions()
        .get_session(session.id())
        .expect("session should exist")
        .active_prompt_for_agent(agent.id())
        .expect("replacement prompt should remain active")
        .id()
        .to_string();
    app.active_turn_store()
        .start(crate::app::ActiveTurnState::new(
            session.id().to_string(),
            agent.id().to_string(),
            prompt_id,
            replacement_run.id().to_string(),
        ));

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let already_ended = runtime
        .reconcile_provider_run_exit(session.id(), stale_run.id())
        .await
        .expect("stale provider reconciliation should succeed");

    assert!(already_ended);
    let session_state = runtime
        .owned
        .session_snapshot(session.id())
        .expect("session snapshot should exist");
    assert!(
        session_state.active_prompt_for_agent(agent.id()).is_some(),
        "stale provider reconciliation must not settle the replacement prompt"
    );
    assert!(
        runtime
            .owned
            .active_turns
            .snapshot()
            .contains_key(replacement_run.id()),
        "replacement active turn must remain tracked"
    );
}

#[tokio::test]
async fn stale_provider_exit_preserves_starting_cross_agent_workflow_handoff() {
    let worktree = crate::test_support::TestWorktree::new("cleanup-cross-agent");
    let mut app =
        DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, focused_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let stale_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("stale"),
        )
        .expect("stale agent should spawn");
    let downstream_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("downstream"),
        )
        .expect("downstream agent should spawn");
    crate::app::KernelSessionService::new(&mut app)
        .focus_agent(session.id(), focused_agent.id())
        .expect("first agent should remain focused");

    let focused_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(focused_agent.id()),
        )
        .expect("focused provider should launch");
    let parked_focused_run = app
        .providers_mut()
        .park_run_provider_only(session.id(), focused_run.id())
        .expect("focused provider should park")
        .into_run();
    app.update_provider_run_projection(parked_focused_run);

    let stale_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(stale_agent.id()),
        )
        .expect("stale provider should launch");
    let ended_stale_run = app
        .providers_mut()
        .mark_run_ended_provider_only(session.id(), stale_run.id())
        .expect("stale provider should end")
        .into_run();
    app.update_provider_run_projection(ended_stale_run);
    app.sessions_mut()
        .set_active_provider_run(session.id(), None)
        .expect("ended stale provider should no longer be active");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let downstream_run = runtime
        .owned
        .start_provider_launch(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(downstream_agent.id()),
        )
        .expect("downstream provider launch should start")
        .run;
    runtime
        .owned
        .provider_run_projection
        .update(downstream_run.clone());

    let already_ended = runtime
        .reconcile_provider_run_exit(session.id(), stale_run.id())
        .await
        .expect("stale provider reconciliation should succeed");

    assert!(already_ended);
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(downstream_run.id())
            .expect("downstream run should remain available")
            .state(),
        crate::provider::ProviderRunState::Starting,
        "stale settlement must not terminate a downstream provider launch",
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(focused_run.id())
            .expect("focused run should remain available")
            .state(),
        crate::provider::ProviderRunState::Parked,
        "stale settlement must not resume the focused idle provider",
    );
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(session.id())
            .expect("session should remain available")
            .active_provider_run_id(),
        Some(downstream_run.id()),
        "the downstream provider launch must remain active",
    );
}

#[tokio::test]
async fn owned_destroy_agent_clears_stale_prompt_runtime_state_for_ended_provider_runs() {
    let worktree = crate::test_support::TestWorktree::new("cleanup-destroy-agent");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "codex",
                "default",
                "gpt-5",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider should launch");
    let ended = app
        .providers_mut()
        .terminate_run_provider_only(session.id(), run.id())
        .expect("provider run should end")
        .into_run();
    app.update_provider_run_projection(ended);
    app.prompt_activity_store().write().insert(
        run.id().to_string(),
        crate::app::ActivePromptState {
            prompt_id: None,
            last_output_at: Some(Instant::now()),
            saw_response_content: true,
            completion_recorded: true,
            settlement_requested: true,
            active_tools: Default::default(),
            active_tool_started_at_ms: Default::default(),
            active_tool_output: Default::default(),
            active_background_tools: Default::default(),
        },
    );
    app.active_turn_store().start(
        crate::app::ActiveTurnState::new(
            session.id().to_string(),
            agent.id().to_string(),
            "prompt-stale".to_string(),
            run.id().to_string(),
        )
        .with_phase(crate::app::ActiveTurnPhase::Settling),
    );

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .destroy_agent(agent.id(), crate::session::DEFAULT_LOCAL_USER_ID)
        .await
        .expect("agent should be destroyed");

    let app = app.lock().await;
    assert!(
        !app.prompt_activity_store().read().contains_key(run.id()),
        "destroying an agent should clear prompt activity for ended provider runs"
    );
    assert!(
        !app.active_turn_store().snapshot().contains_key(run.id()),
        "destroying an agent should clear active turns for ended provider runs"
    );
}

#[tokio::test]
async fn structured_abort_receipt_ownership_cases() {
    // MP-08/MP-10/MP-11: an old abort receipt must not stop a resumed invocation.
    {
        eprintln!("case: stale_structured_abort_ack_preserves_running_workflow_prompt");
        assert_structured_abort_receipt_ownership(false, true, false).await;
    }
    {
        eprintln!("case: stale_structured_abort_ack_preserves_new_cancelling_prompt");
        assert_structured_abort_receipt_ownership(true, true, false).await;
    }
    {
        eprintln!("case: current_structured_abort_ack_settles_its_cancelling_prompt");
        assert_structured_abort_receipt_ownership(true, false, false).await;
    }
    {
        eprintln!("case: stale_structured_abort_ack_error_preserves_new_cancelling_prompt");
        assert_structured_abort_receipt_ownership(true, true, true).await;
    }
}

async fn assert_structured_abort_receipt_ownership(cancelling: bool, stale: bool, failed: bool) {
    let worktree = crate::test_support::TestWorktree::new("abort-receipt-generation");
    let mut config = crate::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "abort-receipt-client",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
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
    let workflow_run = app
        .sessions_mut()
        .invoke_workflow_endpoint(session.id(), workflow.id(), endpoint.id(), None)
        .unwrap();
    let node_run_id = workflow_run.node_runs()[0].id();
    app.sessions_mut()
        .start_workflow_node_run(session.id(), workflow_run.id(), node_run_id)
        .unwrap();
    let provider_run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
        "abort-receipt-provider",
        session.id().to_string(),
        Some(agent.id().to_string()),
        "codex".to_string(),
    );
    app.providers_mut()
        .insert_run_for_test(provider_run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        "resumed-current-prompt",
        attachment.id(),
        agent.id(),
        "research the public MDN documentation",
        crate::session::PromptStatus::Queued,
    )
    .with_workflow_context(workflow_run.id(), node_run_id);
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .unwrap();
    let prompt = app
        .prompt_owner_active_prompt_for_agent(session.id(), agent.id())
        .unwrap()
        .expect("submission should assign the canonical active prompt ID");
    if cancelling {
        app.prompt_owner_begin_cancelling_active_prompt(session.id(), agent.id())
            .unwrap();
    }
    app.providers_mut().inject_finished_abort_for_test(
        crate::provider::FinishedProviderPromptAbortJob {
            session_id: session.id().to_string(),
            provider_run_id: provider_run.id().to_string(),
            prompt_id: if stale {
                "older-interrupted-prompt".to_string()
            } else {
                prompt.id().to_string()
            },
            result: if failed {
                Err(crate::error::DaemonError::LocalTransport {
                    operation: "abort receipt regression",
                    message: "older abort failed".to_string(),
                })
            } else {
                Ok(())
            },
        },
    );
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    use crate::durable_state::agent_lifecycle::{ExecutionState, Operation};
    runtime
        .owned
        .durable_state_store
        .agent_lifecycle(Operation::Begin {
            owner: session.owner_user_id().into(),
            room: session.id().into(),
            agent: agent.id().into(),
            prompt: prompt.id().into(),
            run: Some(provider_run.id().into()),
            now: crate::session::unix_epoch_ms(),
        })
        .unwrap();
    runtime.reap_structured_prompt_jobs_and_dispatch();
    if !stale {
        tokio::time::timeout(std::time::Duration::from_secs(1), async {
            loop {
                if runtime
                    .owned
                    .durable_state_store
                    .agent_tasks(Some(session.id()), Some(agent.id()))
                    .unwrap()[0]
                    .state
                    == ExecutionState::Cancelled
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the abort ACK must settle its task without the liveness fallback");
    }
    let tasks = runtime
        .owned
        .durable_state_store
        .agent_tasks(Some(session.id()), Some(agent.id()))
        .unwrap();
    assert_eq!(
        tasks[0].state,
        if stale {
            ExecutionState::Working
        } else {
            ExecutionState::Cancelled
        },
        "MP-08/MP-10/MP-11: the current abort ACK must settle its durable task immediately"
    );
    let snapshot = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    // A stopped run with no turn left moves to the stored archive.
    let current_run = snapshot
        .workflow_run(workflow_run.id())
        .cloned()
        .unwrap_or_else(|| {
            runtime
                .owned
                .durable_state_store
                .resolve_workflow_run(session.host_daemon_id(), session.id(), workflow_run.id())
                .unwrap()
                .expect("the stopped run is archived")
        });
    if stale {
        assert_eq!(
            current_run.status(),
            crate::session::WorkflowRunStatus::Running,
            "an older abort acknowledgement stopped the new workflow invocation"
        );
        assert!(current_run.failure_events().is_empty());
        let active = runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&snapshot, agent.id())
            .unwrap();
        assert_eq!(active.id(), prompt.id());
        assert_eq!(
            active.status(),
            if cancelling {
                crate::session::PromptStatus::Cancelling
            } else {
                crate::session::PromptStatus::Running
            }
        );
    } else {
        assert_eq!(
            current_run.status(),
            crate::session::WorkflowRunStatus::Stopped
        );
        assert!(runtime
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&snapshot, agent.id())
            .is_none());
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MixedPromptActivityFingerprint {
    last_output_at: Option<Instant>,
    saw_response_content: bool,
    completion_recorded: bool,
    settlement_requested: bool,
    active_tool_ids: std::collections::BTreeSet<String>,
}

fn mixed_prompt_activity_fingerprint(
    runtime: &KernelRuntimeState,
    provider_run_id: &str,
) -> Option<MixedPromptActivityFingerprint> {
    runtime
        .owned
        .prompt_activity
        .read()
        .get(provider_run_id)
        .map(|state| MixedPromptActivityFingerprint {
            last_output_at: state.last_output_at,
            saw_response_content: state.saw_response_content,
            completion_recorded: state.completion_recorded,
            settlement_requested: state.settlement_requested,
            active_tool_ids: state.active_tools.keys().cloned().collect(),
        })
}

fn mixed_history(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
) -> Vec<crate::history::SessionHistoryEntry> {
    runtime
        .owned
        .operational_history_store
        .load_session_history_entries(session_id, Some(agent_id))
        .expect("agent history should load")
}

async fn mixed_client_state(
    router: &crate::runtime::router::CommandRouter,
    session_id: &str,
    command_id: &str,
) -> crate::local::LocalDaemonResponse {
    let request =
        crate::local::LocalDaemonRequest::GetSessionState(crate::local::GetSessionStateRequest {
            session_id: session_id.to_string(),
        });
    let command = crate::runtime::command::KernelCommand::from_local_request(
        command_id, None, None, &request,
    );
    let response = router
        .dispatch(command, request)
        .await
        .expect("client session read should succeed");
    assert!(matches!(
        response,
        crate::local::LocalDaemonResponse::SessionState { .. }
    ));
    response
}

/// The authoritative part of a `SessionState` read. Live process samples are
/// telemetry that depends on how many sampler ticks have run, so they are not
/// part of what a reload has to preserve.
#[derive(Clone, Debug, PartialEq)]
struct MixedAuthoritativeState {
    room_workflows: crate::runtime::projection::RoomWorkflowInventory,
    session: crate::session::RuntimeSession,
    agent_activity:
        std::collections::BTreeMap<String, crate::runtime::projection::AgentRuntimeActivity>,
    agent_activity_revision: u64,
}

fn mixed_authoritative_state(
    response: crate::local::LocalDaemonResponse,
) -> MixedAuthoritativeState {
    match response {
        crate::local::LocalDaemonResponse::SessionState {
            room_workflows,
            session,
            agent_activity,
            agent_activity_revision,
            viewer_owns_room: _,
            processes: _,
            jobs: _,
        } => MixedAuthoritativeState {
            room_workflows,
            session,
            agent_activity,
            agent_activity_revision,
        },
        other => panic!("expected a session state response, got {other:?}"),
    }
}

fn mixed_queue_prompt_ids(session: &crate::session::RuntimeSession, agent_id: &str) -> Vec<String> {
    session
        .queued_prompts_for_agent(agent_id)
        .map(|prompts| {
            prompts
                .iter()
                .map(|prompt| prompt.id().to_string())
                .collect()
        })
        .unwrap_or_default()
}

fn mixed_submit_active_and_queued_prompts(
    app: &mut DaemonApp,
    session_id: &str,
    attachment_id: &str,
    agent_id: &str,
    active_text: &str,
    queued_text: &str,
) -> (String, String) {
    app.submit_prompt(
        session_id,
        attachment_id,
        Some(agent_id),
        active_text,
        Vec::new(),
    )
    .expect("active prompt should submit");
    let active_prompt_id = app
        .sessions()
        .get_session(session_id)
        .expect("session should exist")
        .active_prompt_for_agent(agent_id)
        .expect("active prompt should be present")
        .id()
        .to_string();

    match app
        .submit_prompt(
            session_id,
            attachment_id,
            Some(agent_id),
            queued_text,
            Vec::new(),
        )
        .expect("queued prompt should submit")
    {
        crate::session::PromptSubmissionOutcome::Queued { .. } => {}
        other => panic!("second prompt should queue, got {other:?}"),
    }
    let queued_prompt_id = app
        .sessions()
        .get_session(session_id)
        .expect("session should exist")
        .queued_prompts_for_agent(agent_id)
        .and_then(|prompts| prompts.front())
        .expect("queued prompt should be present")
        .id()
        .to_string();
    (active_prompt_id, queued_prompt_id)
}

fn mixed_launch_provider(
    app: &mut DaemonApp,
    session_id: &str,
    agent_id: &str,
    model: &str,
) -> crate::provider::RuntimeProviderRun {
    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session_id, "dev-stub", "dev-stub", "default", model,
            )
            .with_agent_id(agent_id),
        )
        .expect("dev-stub provider should launch");
    app.update_provider_run_projection(run.clone());
    run
}

fn assert_mixed_old_provider_runtime_cleared(runtime: &KernelRuntimeState, provider_run_id: &str) {
    assert!(
        !runtime
            .owned
            .prompt_activity
            .read()
            .contains_key(provider_run_id),
        "stale provider prompt activity should be cleared"
    );
    assert!(
        !runtime.active_turn_snapshot().contains_key(provider_run_id),
        "stale provider active turn should be cleared"
    );
    assert!(
        !runtime
            .owned
            .provider_output_deadlines
            .contains(provider_run_id),
        "stale provider output timer should be stopped"
    );
}

/// The message was stored when the send returned; its delivery runs on its own.
async fn wait_for_message_state(
    runtime: &KernelRuntimeState,
    session_id: &str,
    agent_id: &str,
    sequence: u64,
    state: &str,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let current = runtime
            .owned
            .durable_state_store
            .agent_inbox(session_id, agent_id, 0)
            .unwrap()
            .into_iter()
            .find(|event| event.sequence == sequence)
            .map(|event| event.state);
        if current.as_deref() == Some(state) {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "message {sequence} stayed {current:?}, wanted {state}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[test]
/// An urgent send to an agent whose provider lane is held (a turn deep in a long tool call) hands
/// back its message id at once and delivers when the lane frees; the sender never waits for the
/// receiver's provider.
fn urgent_send_to_a_busy_receiver_returns_at_once_and_delivers_when_it_frees() {
    urgent_send_to_a_busy_receiver("urgent-send-busy-receiver", |_, _| {});
}

#[test]
/// The stored message outlives its sender's turn: the sender's provider run ends after the send
/// returned and before the receiver's provider admits the message, and the healthy receiver
/// still takes it. The receiver is neither reported as failed to start nor sent a second copy.
fn a_deferred_urgent_delivery_survives_the_sender_epoch_changing() {
    urgent_send_to_a_busy_receiver("urgent-send-sender-epoch", |app, sender_run| {
        let ended = app
            .providers_mut()
            .terminate_run_provider_only(sender_run.session_id(), sender_run.id())
            .expect("sender run should end")
            .into_run();
        app.update_provider_run_projection(ended);
    });
}

fn urgent_send_to_a_busy_receiver(
    name: &'static str,
    change_sender: impl FnOnce(&mut DaemonApp, &crate::provider::RuntimeProviderRun) + Send + 'static,
) {
    run_kernel_mixed_01_with_large_stack(name, move || async move {
        let worktree = crate::test_support::TestWorktree::new(name);
        let mut config = crate::DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app =
            crate::test_support::bootstrap_authenticated_app(config).expect("daemon should boot");
        let (session, sender) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let session_id = session.id().to_string();
        let receiver = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_alias("receiver"),
            )
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "client-urgent-send",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let sender_run = mixed_launch_provider(&mut app, &session_id, sender.id(), "sender");
        let receiver_run = mixed_launch_provider(&mut app, &session_id, receiver.id(), "receiver");
        let (sender_prompt, _) = mixed_submit_active_and_queued_prompts(
            &mut app,
            &session_id,
            attachment.id(),
            sender.id(),
            "sender turn\n",
            "sender queued\n",
        );
        mixed_submit_active_and_queued_prompts(
            &mut app,
            &session_id,
            attachment.id(),
            receiver.id(),
            "receiver turn\n",
            "receiver queued\n",
        );
        spawn_inert_pty_for_run(&mut app, receiver_run.id());
        let app = Arc::new(Mutex::new(app));
        let _pty_cleanup = InertPtyCleanup {
            app: Arc::clone(&app),
            provider_run_id: receiver_run.id().to_string(),
        };
        let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
            Arc::clone(&app),
            4,
        );
        let runtime = router.runtime_state();
        let token = sender_run.runtime_mcp_auth_token().unwrap().to_string();
        // The receiver's turn holds its lane for as long as its tool call runs.
        let lane = runtime
            .provider_runtime_lanes
            .acquire(receiver_run.id())
            .await;

        let started = std::time::Instant::now();
        let sent = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            runtime.dispatch_authenticated_runtime_tool_call(
                &token,
                crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
                serde_json::json!({
                    "agent": "@receiver",
                    "message": "stop and report",
                    "origin_prompt_id": sender_prompt,
                    "urgent": true,
                }),
            ),
        )
        .await
        .expect("the send must return within a second while the receiver's lane is held")
        .unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
        assert!(sent.ok, "{:?}", sent.payload);
        assert_eq!(sent.payload["status"], "queued");
        let sequence = sent.payload["sequence"].as_u64().unwrap();
        assert_eq!(sent.payload["message_id"], sequence.to_string());
        let held = runtime
            .owned
            .durable_state_store
            .agent_inbox(&session_id, receiver.id(), 0)
            .unwrap()[0]
            .state
            .clone();
        assert!(
            held != "accepted" && held != "acknowledged",
            "the receiver's provider has not taken it while its lane is held: {held}"
        );

        change_sender(&mut *app.lock().await, &sender_run);
        drop(lane);
        // A message its wake delivered is settled with the delivery.
        wait_for_message_state(
            &runtime,
            &session_id,
            receiver.id(),
            sequence,
            "acknowledged",
        )
        .await;
        assert_eq!(
            runtime
                .owned
                .durable_state_store
                .agent_inbox(&session_id, receiver.id(), 0)
                .unwrap()
                .len(),
            1,
            "one copy of the message, however the sender changed"
        );
    });
}

#[test]
/// Exercises kernel-owned stale provider termination/reconciliation for two sibling agents while
/// a healthy sibling keeps durable progress. Staleness is simulated by ending provider records
/// and replaying kernel reconciliation callbacks; this does not model a wall-clock liveness
/// crossing or dispatch inbound transport events through a client consumer.
fn kernel_mixed_01_reconciles_two_stale_providers_without_touching_healthy_agent() {
    run_kernel_mixed_01_with_large_stack(
        "kernel-mixed-01",
        kernel_mixed_01_reconciles_two_stale_providers_without_touching_healthy_agent_inner,
    );
}

fn run_kernel_mixed_01_with_large_stack<F, Fut>(name: &'static str, test: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
                .enable_all()
                .build()
                .expect("mixed liveness test runtime should build")
                .block_on(test());
        })
        .expect("mixed liveness test thread should spawn")
        .join()
        .unwrap_or_else(|error| std::panic::resume_unwind(error));
}

async fn kernel_mixed_01_reconciles_two_stale_providers_without_touching_healthy_agent_inner() {
    let worktree = crate::test_support::TestWorktree::new("kernel-mixed-01");
    let mut config = crate::DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app =
        crate::test_support::bootstrap_authenticated_app(config).expect("daemon should boot");
    let (session, healthy_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let session_id = session.id().to_string();
    let healthy_agent_id = healthy_agent.id().to_string();
    let stale_b = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("stale-b"),
        )
        .expect("stale B agent should spawn");
    let stale_b_id = stale_b.id().to_string();
    let stale_c = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("stale-c"),
        )
        .expect("stale C agent should spawn");
    let stale_c_id = stale_c.id().to_string();
    // Row 1272 notifies the sender of a failed agent-message turn, so keep the unrelated healthy
    // sibling separate from the agent that sends stale B's message.
    let messenger = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("messenger"),
        )
        .expect("messenger agent should spawn");
    let messenger_id = messenger.id().to_string();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-kernel-mixed-01",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let attachment_id = attachment.id().to_string();

    let healthy_run = mixed_launch_provider(&mut app, &session_id, &healthy_agent_id, "healthy");
    let stale_b_run = mixed_launch_provider(&mut app, &session_id, &stale_b_id, "stale-b");
    let stale_c_run = mixed_launch_provider(&mut app, &session_id, &stale_c_id, "stale-c");
    let messenger_run = mixed_launch_provider(&mut app, &session_id, &messenger_id, "messenger");
    let (healthy_active_prompt_id, healthy_queued_prompt_id) =
        mixed_submit_active_and_queued_prompts(
            &mut app,
            &session_id,
            &attachment_id,
            &healthy_agent_id,
            "healthy active prompt\n",
            "healthy queued prompt\n",
        );
    let (stale_c_active_prompt_id, stale_c_queued_prompt_id) =
        mixed_submit_active_and_queued_prompts(
            &mut app,
            &session_id,
            &attachment_id,
            &stale_c_id,
            "stale C active prompt\n",
            "stale C queued prompt\n",
        );
    app.submit_prompt(
        &session_id,
        &attachment_id,
        Some(&messenger_id),
        "messenger active prompt\n",
        Vec::new(),
    )
    .expect("messenger active prompt should submit");
    let messenger_active_prompt_id = app
        .sessions()
        .get_session(&session_id)
        .expect("session should exist")
        .active_prompt_for_agent(&messenger_id)
        .expect("messenger active prompt should be present")
        .id()
        .to_string();

    spawn_inert_pty_for_run(&mut app, stale_b_run.id());
    let app = Arc::new(Mutex::new(app));
    let _pty_cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: stale_b_run.id().to_string(),
    };
    let router = crate::runtime::router::CommandRouter::with_interactive_capacity_from_app(
        Arc::clone(&app),
        4,
    );
    let messenger_token = messenger_run
        .runtime_mcp_auth_token()
        .expect("messenger run should expose runtime MCP auth")
        .to_string();
    let message_arguments = serde_json::json!({
        "agent": "@stale-b",
        "message": "kernel mixed liveness message",
        "idempotency_key": "kernel-mixed-01-message",
        "origin_prompt_id": messenger_active_prompt_id,
        "urgent": true,
    });
    let first_message = router
        .runtime_state()
        .dispatch_authenticated_runtime_tool_call(
            &messenger_token,
            crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
            message_arguments.clone(),
        )
        .await
        .expect("agent message should dispatch through the kernel");
    assert!(first_message.ok, "{:?}", first_message.payload);
    assert!(matches!(
        first_message.payload["status"].as_str(),
        Some("steered" | "queued" | "started")
    ));
    let message_sequence = first_message.payload["sequence"]
        .as_u64()
        .expect("message should return a durable inbox sequence");
    let runtime = router.runtime_state();
    // A message its wake delivered is settled with the delivery.
    wait_for_message_state(
        &runtime,
        &session_id,
        &stale_b_id,
        message_sequence,
        "acknowledged",
    )
    .await;
    let b_inbox_after_first = runtime
        .owned
        .durable_state_store
        .agent_inbox(&session_id, &stale_b_id, 0)
        .expect("message inbox should load");
    assert_eq!(b_inbox_after_first.len(), 1);
    let message = &b_inbox_after_first[0];
    assert_eq!(message.sequence, message_sequence);
    assert_eq!(message.source_id, messenger_id);
    assert_eq!(message.kind, "message");
    assert_eq!(message.state, "acknowledged");
    let message_prompt_id = message
        .prompt_id
        .clone()
        .expect("delivered message should identify its prompt");
    let b_prompts_after_first: Vec<_> = mixed_history(&runtime, &session_id, &stale_b_id)
        .into_iter()
        .filter(|entry| entry.kind == crate::history::SessionHistoryEntryKind::UserPrompt)
        .collect();
    assert_eq!(b_prompts_after_first.len(), 1);
    let retried_message = router
        .runtime_state()
        .dispatch_authenticated_runtime_tool_call(
            &messenger_token,
            crate::transport::runtime_tools::SEND_AGENT_MESSAGE_TOOL,
            message_arguments,
        )
        .await
        .expect("duplicate agent message should dispatch through the kernel");
    assert!(retried_message.ok, "{:?}", retried_message.payload);
    // If the initial send returned `queued` before async delivery settled, the post-delivery
    // idempotent replay reflects the settled `started`/`steered` prompt for the same sequence.
    assert_eq!(
        retried_message.payload["sequence"],
        first_message.payload["sequence"]
    );
    assert_eq!(
        retried_message.payload["message_id"],
        first_message.payload["message_id"]
    );
    assert_eq!(
        retried_message.payload["urgent"],
        first_message.payload["urgent"]
    );
    assert_eq!(
        retried_message.payload["reply_requested"],
        first_message.payload["reply_requested"]
    );
    assert_eq!(
        retried_message.payload["prompt_id"].as_str(),
        Some(message_prompt_id.as_str())
    );
    assert!(
        matches!(
            retried_message.payload["status"].as_str(),
            Some("steered" | "started")
        ),
        "{:?}",
        retried_message.payload
    );
    assert_eq!(
        runtime
            .owned
            .durable_state_store
            .agent_inbox(&session_id, &stale_b_id, 0)
            .expect("retried message inbox should load"),
        b_inbox_after_first,
        "the idempotency retry must not append or redeliver a durable message"
    );
    // Each receipt may add a notice; the delivered prompt must occur only once.
    assert_eq!(
        mixed_history(&runtime, &session_id, &stale_b_id)
            .into_iter()
            .filter(|entry| entry.kind == crate::history::SessionHistoryEntryKind::UserPrompt)
            .collect::<Vec<_>>(),
        b_prompts_after_first,
        "the idempotency retry must not append another durable prompt"
    );

    let stale_b_active_prompt_id = runtime
        .owned
        .session_snapshot(&session_id)
        .expect("session snapshot should exist")
        .active_prompt_for_agent(&stale_b_id)
        .expect("agent message should be active for stale B")
        .id()
        .to_string();
    assert_eq!(stale_b_active_prompt_id, message_prompt_id);
    {
        let mut app = app.lock().await;
        match app
            .submit_prompt(
                &session_id,
                &attachment_id,
                Some(&stale_b_id),
                "stale B queued prompt\n",
                Vec::new(),
            )
            .expect("stale B queued prompt should submit")
        {
            crate::session::PromptSubmissionOutcome::Queued { .. } => {}
            other => panic!("stale B prompt should queue, got {other:?}"),
        }
    }
    let stale_b_queued_prompt_id = runtime
        .owned
        .session_snapshot(&session_id)
        .expect("session snapshot should exist")
        .queued_prompts_for_agent(&stale_b_id)
        .and_then(|prompts| prompts.front())
        .expect("stale B should have a queued prompt")
        .id()
        .to_string();

    runtime.owned.note_prompt_started(healthy_run.id());
    runtime.owned.note_prompt_started(stale_b_run.id());
    runtime.owned.note_prompt_started(stale_c_run.id());
    runtime.owned.note_prompt_response_content(healthy_run.id());
    let healthy_progress = runtime.owned.fan_out_terminal_output(
        &session_id,
        healthy_run.id(),
        crate::terminal::TerminalOutputKind::ProviderOutput,
        Some("healthy-progress".to_string()),
        vec![attachment_id.clone()],
        b"healthy progress without final completion",
    );
    assert_eq!(
        healthy_progress.bytes,
        b"healthy progress without final completion"
    );

    let baseline_revision = runtime.session_projection_session_change_sequence(&session_id);
    let baseline_projection = runtime
        .session_snapshot_projection(&session_id, baseline_revision)
        .expect("baseline projection should load");
    let baseline_healthy_activity = baseline_projection
        .agent_activity
        .get(&healthy_agent_id)
        .cloned()
        .expect("healthy agent activity should project");
    let baseline_healthy_turn = runtime
        .active_turn_snapshot()
        .get(healthy_run.id())
        .cloned()
        .expect("healthy active turn should remain tracked");
    let baseline_healthy_activity_state =
        mixed_prompt_activity_fingerprint(&runtime, healthy_run.id())
            .expect("healthy prompt activity should remain tracked");
    let baseline_healthy_history = mixed_history(&runtime, &session_id, &healthy_agent_id);
    assert!(
        baseline_healthy_history.iter().any(|entry| entry
            .text
            .contains("healthy progress without final completion")),
        "progress without final completion must be durable"
    );
    assert!(baseline_healthy_activity.active_turn.is_some());
    assert_eq!(
        baseline_healthy_activity
            .active_turn
            .as_ref()
            .map(|turn| turn.prompt_id.as_str()),
        Some(healthy_active_prompt_id.as_str())
    );
    assert_eq!(
        mixed_queue_prompt_ids(&baseline_projection.session, &healthy_agent_id),
        vec![healthy_queued_prompt_id.clone()]
    );
    assert!(
        baseline_healthy_activity.last_completed_turn.is_none(),
        "healthy progress must not be mistaken for final completion"
    );
    let baseline_healthy_run = runtime
        .owned
        .provider_store
        .get_run(healthy_run.id())
        .expect("healthy provider run should remain available");
    let baseline_healthy_run_state = baseline_healthy_run.state();
    let baseline_healthy_last_activity = baseline_healthy_run.last_activity_at_ms();
    let baseline_healthy_timer = runtime
        .owned
        .provider_output_deadlines
        .contains(healthy_run.id());
    assert!(baseline_healthy_timer);

    let baseline_stale_b_history = mixed_history(&runtime, &session_id, &stale_b_id);
    let baseline_stale_c_history = mixed_history(&runtime, &session_id, &stale_c_id);
    assert!(
        !baseline_stale_b_history.is_empty(),
        "stale B history must be durable"
    );
    assert!(
        !baseline_stale_c_history.is_empty(),
        "stale C history must be durable"
    );
    assert_eq!(
        mixed_queue_prompt_ids(&baseline_projection.session, &stale_b_id),
        vec![stale_b_queued_prompt_id.clone()]
    );
    assert_eq!(
        mixed_queue_prompt_ids(&baseline_projection.session, &stale_c_id),
        vec![stale_c_queued_prompt_id.clone()]
    );

    {
        let app = app.lock().await;
        let stale_b_ended = app
            .providers_mut()
            .mark_run_ended_provider_only(&session_id, stale_b_run.id())
            .expect("stale B provider record should end")
            .into_run();
        app.update_provider_run_projection(stale_b_ended);
        let stale_c_ended = app
            .providers_mut()
            .mark_run_ended_provider_only(&session_id, stale_c_run.id())
            .expect("stale C provider record should end")
            .into_run();
        app.update_provider_run_projection(stale_c_ended);
    }

    let stale_b_reconciled = runtime
        .reconcile_provider_run_exit(&session_id, stale_b_run.id())
        .await
        .expect("stale B liveness should reconcile");
    let stale_c_reconciled = runtime
        .reconcile_provider_run_exit(&session_id, stale_c_run.id())
        .await
        .expect("stale C liveness should reconcile");
    assert!(stale_b_reconciled);
    assert!(stale_c_reconciled);

    let first_reconciled_revision = runtime.session_projection_session_change_sequence(&session_id);
    assert!(first_reconciled_revision > baseline_revision);
    let first_reconciled_projection = runtime
        .session_snapshot_projection(&session_id, first_reconciled_revision)
        .expect("reconciled projection should load");
    assert_eq!(
        first_reconciled_projection
            .agent_activity
            .get(&healthy_agent_id),
        Some(&baseline_healthy_activity),
        "B/C cleanup must not change A status, progress, timer, turn, or queue"
    );
    assert_eq!(
        runtime.active_turn_snapshot().get(healthy_run.id()),
        Some(&baseline_healthy_turn)
    );
    assert_eq!(
        mixed_prompt_activity_fingerprint(&runtime, healthy_run.id()),
        Some(baseline_healthy_activity_state)
    );
    assert_eq!(
        mixed_history(&runtime, &session_id, &healthy_agent_id),
        baseline_healthy_history
    );
    let healthy_after_reconcile = runtime
        .owned
        .provider_store
        .get_run(healthy_run.id())
        .expect("healthy provider run should remain available after cleanup");
    assert_eq!(healthy_after_reconcile.id(), healthy_run.id());
    assert_eq!(healthy_after_reconcile.state(), baseline_healthy_run_state);
    assert_eq!(
        healthy_after_reconcile.last_activity_at_ms(),
        baseline_healthy_last_activity
    );
    assert_eq!(
        runtime
            .owned
            .provider_output_deadlines
            .contains(healthy_run.id()),
        baseline_healthy_timer
    );
    assert_eq!(
        mixed_queue_prompt_ids(&first_reconciled_projection.session, &healthy_agent_id),
        vec![healthy_queued_prompt_id.clone()]
    );
    assert_eq!(
        first_reconciled_projection
            .agent_activity
            .get(&healthy_agent_id)
            .and_then(|activity| activity.active_turn.as_ref())
            .map(|turn| turn.prompt_id.as_str()),
        Some(healthy_active_prompt_id.as_str())
    );

    for (agent_id, old_run_id, old_active_prompt_id, queued_prompt_id) in [
        (
            stale_b_id.as_str(),
            stale_b_run.id(),
            stale_b_active_prompt_id.as_str(),
            stale_b_queued_prompt_id.as_str(),
        ),
        (
            stale_c_id.as_str(),
            stale_c_run.id(),
            stale_c_active_prompt_id.as_str(),
            stale_c_queued_prompt_id.as_str(),
        ),
    ] {
        let session_after = runtime
            .owned
            .session_snapshot(&session_id)
            .expect("session snapshot should exist after stale reconciliation");
        assert_eq!(
            session_after
                .active_prompt_for_agent(agent_id)
                .map(crate::session::PromptQueueItem::id),
            Some(queued_prompt_id),
            "one queued prompt must be promoted for each stale provider"
        );
        assert!(session_after
            .queued_prompts_for_agent(agent_id)
            .is_none_or(std::collections::VecDeque::is_empty));
        let completed = runtime
            .owned
            .completed_git_turn_snapshots
            .latest_projection_for_agent(&session_id, agent_id)
            .expect("one stale turn termination should be projected");
        assert_eq!(completed.prompt_id, old_active_prompt_id);
        assert_eq!(completed.provider_run_id, old_run_id);
        assert_eq!(
            completed.settlement_status,
            crate::git_observer::CompletedTurnSettlementStatus::Failed
        );
        assert!(
            completed
                .provider_termination
                .as_ref()
                .is_some_and(|termination| termination.reason.contains("exit was not observed")),
            "provider termination must be recorded exactly once for the stale run"
        );
        assert_mixed_old_provider_runtime_cleared(&runtime, old_run_id);
        assert_eq!(
            runtime
                .owned
                .provider_store
                .get_run(old_run_id)
                .expect("stale run should remain durable")
                .state(),
            crate::provider::ProviderRunState::Ended
        );
    }

    let first_stale_b_history = mixed_history(&runtime, &session_id, &stale_b_id);
    let first_stale_c_history = mixed_history(&runtime, &session_id, &stale_c_id);
    let first_stale_b_completion = runtime
        .owned
        .completed_git_turn_snapshots
        .latest_projection_for_agent(&session_id, &stale_b_id)
        .expect("stale B completion should remain projected");
    let first_stale_c_completion = runtime
        .owned
        .completed_git_turn_snapshots
        .latest_projection_for_agent(&session_id, &stale_c_id)
        .expect("stale C completion should remain projected");

    // Client reads publish the composed session view. Warm that publication before
    // taking the revision baseline for duplicate callbacks.
    mixed_client_state(&router, &session_id, "mixed-publish").await;
    let first_client_state = mixed_authoritative_state(
        mixed_client_state(&router, &session_id, "mixed-before-stale").await,
    );
    let first_reconciled_revision = runtime.session_projection_session_change_sequence(&session_id);

    // The pre-reconciliation revision is stale relative to the authoritative projection.
    // Replaying provider termination/reconciliation paths must not create a new revision or
    // alter any projection state.
    let stale_revision = baseline_revision;
    assert!(stale_revision < first_reconciled_revision);

    let repeated_b = runtime
        .reconcile_provider_run_exit(&session_id, stale_b_run.id())
        .await
        .expect("repeated stale B exit should be ignored");
    let repeated_c = runtime
        .reconcile_provider_run_exit(&session_id, stale_c_run.id())
        .await
        .expect("repeated stale C exit should be ignored");
    assert!(repeated_b);
    assert!(repeated_c);
    let stale_b_settlement = runtime
        .settle_unexpected_provider_run_exit(
            &session_id,
            stale_b_run.id(),
            &stale_b_id,
            crate::provider::ProviderRunTermination::runtime_failure(
                "stale completion after reconciliation",
                0,
            ),
        )
        .await
        .expect("stale B settlement should be ignored");
    let stale_c_settlement = runtime
        .settle_unexpected_provider_run_exit(
            &session_id,
            stale_c_run.id(),
            &stale_c_id,
            crate::provider::ProviderRunTermination::runtime_failure(
                "stale completion after reconciliation",
                0,
            ),
        )
        .await
        .expect("stale C settlement should be ignored");
    assert!(!stale_b_settlement.had_active_prompt);
    assert!(!stale_c_settlement.had_active_prompt);

    let after_stale_revision = runtime.session_projection_session_change_sequence(&session_id);
    assert_eq!(
        after_stale_revision, first_reconciled_revision,
        "repeated stale exits and settlements must not change the published revision"
    );
    let after_stale_projection = runtime
        .session_snapshot_projection(&session_id, after_stale_revision)
        .expect("projection should remain authoritative after stale events");
    assert_eq!(
        after_stale_projection.session,
        first_reconciled_projection.session
    );
    assert_eq!(
        after_stale_projection.provider_run,
        first_reconciled_projection.provider_run
    );
    assert_eq!(
        after_stale_projection.agent_activity,
        first_reconciled_projection.agent_activity
    );
    assert_eq!(
        mixed_history(&runtime, &session_id, &stale_b_id),
        first_stale_b_history
    );
    assert_eq!(
        mixed_history(&runtime, &session_id, &stale_c_id),
        first_stale_c_history
    );
    assert_eq!(
        runtime
            .owned
            .completed_git_turn_snapshots
            .latest_projection_for_agent(&session_id, &stale_b_id),
        Some(first_stale_b_completion)
    );
    assert_eq!(
        runtime
            .owned
            .completed_git_turn_snapshots
            .latest_projection_for_agent(&session_id, &stale_c_id),
        Some(first_stale_c_completion)
    );

    // A client reload reconnects to the same authoritative kernel; it does not
    // construct another scheduler with empty in-memory output deadlines.
    let reloaded = router.clone().runtime_state();
    assert_eq!(
        mixed_authoritative_state(
            mixed_client_state(&router.clone(), &session_id, "mixed-reconnect").await
        ),
        first_client_state,
        "client reload must preserve the authoritative session, activity, and revision"
    );
    let mut drifted_revision = first_client_state.clone();
    drifted_revision.agent_activity_revision += 1;
    assert_ne!(
        drifted_revision, first_client_state,
        "the comparison must notice a changed activity revision"
    );
    let mut drifted_activity = first_client_state.clone();
    assert!(
        drifted_activity
            .agent_activity
            .remove(&healthy_agent_id)
            .is_some(),
        "the healthy agent must be part of the authoritative activity"
    );
    assert_ne!(
        drifted_activity, first_client_state,
        "the comparison must notice a changed agent activity"
    );
    let reloaded_revision = reloaded.session_projection_session_change_sequence(&session_id);
    assert_eq!(reloaded_revision, first_reconciled_revision);
    let reloaded_projection = reloaded
        .session_snapshot_projection(&session_id, reloaded_revision)
        .expect("reloaded projection should load");
    assert_eq!(
        reloaded_projection.session,
        first_reconciled_projection.session
    );
    assert_eq!(
        reloaded_projection.provider_run,
        first_reconciled_projection.provider_run
    );
    for agent_id in [&healthy_agent_id, &stale_b_id, &stale_c_id] {
        assert_eq!(
            reloaded_projection.agent_activity.get(agent_id),
            first_reconciled_projection.agent_activity.get(agent_id),
            "reconnect/reload must preserve status, turn timer, queue, and completion state"
        );
        assert_eq!(
            mixed_history(&reloaded, &session_id, agent_id),
            mixed_history(&runtime, &session_id, agent_id),
            "reconnect/reload must preserve durable turn history"
        );
    }
    assert_eq!(
        reloaded.active_turn_snapshot(),
        runtime.active_turn_snapshot(),
        "reconnect/reload must preserve active-turn parity"
    );
    for provider_run_id in [healthy_run.id(), stale_b_run.id(), stale_c_run.id()] {
        assert_eq!(
            mixed_prompt_activity_fingerprint(&reloaded, provider_run_id),
            mixed_prompt_activity_fingerprint(&runtime, provider_run_id),
            "reconnect/reload must preserve prompt activity parity"
        );
        assert_eq!(
            reloaded
                .owned
                .provider_output_deadlines
                .contains(provider_run_id),
            runtime
                .owned
                .provider_output_deadlines
                .contains(provider_run_id),
            "reconnect/reload must preserve timer parity"
        );
    }
}

/// Row 816: a provider killed from outside, as a person stops a stuck one, ends its turn within
/// seconds through the running output pump, and the kernel reaps it: no zombie is left and the
/// agent is no longer working.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_killed_provider_ends_its_turn_and_is_reaped() {
    let worktree = crate::test_support::TestWorktree::new("killed-provider");
    let mut app =
        crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
            .expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-killed-provider",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "dev-stub",
        "dev-stub",
        "default",
        "default",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-killed",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "test-killed-provider".to_string(),
            pty_target: Some("test-killed-provider".to_string()),
            pty_program: Some("/bin/sh".to_string()),
            pty_args: vec!["-c".to_string(), "exec sleep 600".to_string()],
            pty_env: std::collections::BTreeMap::new(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    app.pty_mut()
        .spawn_for_run(&run)
        .expect("test provider PTY should start");
    app.providers_mut().insert_run_for_test(run.clone());
    crate::app::ProviderProcessTracker::new(&mut app)
        .register_managed_run(&run)
        .expect("the provider registers its managed process");
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.update_provider_run_projection(run.clone());
    let prompt = crate::session::PromptQueueItem::new(
        app.sessions_mut().reserve_prompt_id(),
        attachment.id(),
        agent.id(),
        "work until stopped",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
        .expect("prompt should start");
    let pid = app
        .pty()
        .process_id(run.id())
        .unwrap()
        .expect("the provider process runs");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let pump_runtime = runtime.clone();
    let pump = tokio::spawn(async move { pump_runtime.run_provider_output_pump().await });
    // SAFETY: an exact pid this test started; no process group is signalled.
    assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while runtime
            .owned
            .session_snapshot(session.id())
            .unwrap()
            .active_prompt_for_agent(agent.id())
            .is_some()
        {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await;
    pump.abort();
    let _ = pump.await;
    assert!(
        ended.is_ok(),
        "a killed provider must end its turn within seconds"
    );
    let zombie = std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .is_some_and(|stat| {
            stat.split_once(") ")
                .is_some_and(|(_, rest)| rest.starts_with('Z'))
        });
    assert!(!zombie, "the kernel must reap the killed provider");
    assert_ne!(
        runtime
            .owned
            .agent_store
            .get_agent(agent.id())
            .unwrap()
            .state(),
        crate::agent::AgentState::Working,
        "the agent of a killed provider is no longer working"
    );
}

#[tokio::test]
async fn row_2195_promoted_turn_completion_and_restart_clear_working_state() {
    let worktree = crate::test_support::TestWorktree::new("row2195-restart-clear-working");
    let config = crate::DaemonConfig::for_tests();
    let mut app = crate::test_support::bootstrap_authenticated_app(config.clone())
        .expect("daemon should boot");
    let (session, focused_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let unfocused_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("unfocused-worker"),
        )
        .expect("second agent should spawn");
    app.focus_agent(session.id(), focused_agent.id())
        .expect("first agent should regain focus");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-row2195",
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
                "default",
            )
            .with_agent_id(focused_agent.id()),
        )
        .expect("provider should launch");
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(focused_agent.id()),
        "first prompt\n",
        Vec::new(),
    )
    .expect("first prompt should start");
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(focused_agent.id()),
        "second prompt\n",
        Vec::new(),
    )
    .expect("second prompt should queue");
    let ended = app
        .providers_mut()
        .mark_run_ended_provider_only(session.id(), run.id())
        .expect("provider run should end")
        .into_run();
    app.update_provider_run_projection(ended);

    let session_id = session.id().to_string();
    let focused_id = focused_agent.id().to_string();
    let unfocused_id = unfocused_agent.id().to_string();

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let outcome = runtime
        .settle_unexpected_provider_run_exit(
            &session_id,
            run.id(),
            &focused_id,
            crate::provider::ProviderRunTermination::process_exit(1, 43),
        )
        .await
        .expect("unexpected exit should promote queued prompt");
    assert!(outcome.started_next_prompt);

    // Finish the promoted turn through real prompt completion and confirm neither
    // agent_store nor ListSessions stays Working.
    let replacement_run_id = runtime
        .owned
        .provider_store
        .get_run_for_agent(&session_id, &focused_id)
        .expect("replacement provider run should exist")
        .id()
        .to_string();
    runtime
        .owned
        .complete_local_prompt_without_advance_if_matches(
            &session_id,
            &focused_id,
            Some(&replacement_run_id),
            None,
        )
        .expect("promoted prompt should complete")
        .expect("promoted prompt completion should settle");
    assert_ne!(
        runtime
            .owned
            .agent_store
            .get_agent(&focused_id)
            .unwrap()
            .state(),
        crate::agent::AgentState::Working,
        "completed promoted turn must not leave Working in agent_store"
    );
    let crate::local::LocalDaemonResponse::SessionsListed { sessions } =
        crate::runtime::session_read_control::execute_list_sessions_request(
            &runtime,
            crate::local::ListSessionsRequest,
        )
        .await
        .expect("ListSessions should succeed")
    else {
        panic!("expected SessionsListed");
    };
    let listed_focused = sessions
        .iter()
        .find(|item| item.id() == session_id)
        .unwrap()
        .agents()
        .iter()
        .find(|item| item.id() == focused_id)
        .unwrap();
    assert_ne!(
        listed_focused.state(),
        crate::agent::AgentState::Working,
        "ListSessions must not show Working after the promoted turn ends"
    );
    assert!(!listed_focused.is_processing());

    // Simulate legacy durable state on disk where both agents were persisted as Working.
    for id in [&focused_id, &unfocused_id] {
        runtime
            .owned
            .agent_store
            .set_agent_state(id, crate::agent::AgentState::Working)
            .expect("legacy Working should set");
        runtime
            .owned
            .agent_store
            .set_agent_processing(id, true)
            .expect("legacy processing should set");
    }
    app.lock()
        .await
        .save_durable_state_snapshot()
        .expect("snapshot with legacy Working should persist");
    drop(runtime);
    drop(app);

    // Restart from the persisted durable state and verify Working/processing are cleared.
    let restarted =
        crate::DaemonApp::bootstrap(config).expect("daemon should restart cleanly from snapshot");
    let restored_focused = restarted
        .agents()
        .get_agent(&focused_id)
        .expect("focused agent should restore");
    let restored_unfocused = restarted
        .agents()
        .get_agent(&unfocused_id)
        .expect("unfocused agent should restore");
    assert_eq!(
        restored_focused.state(),
        crate::agent::AgentState::Focused,
        "restart must restore focused agent to Focused, not stale Working"
    );
    assert!(!restored_focused.is_processing());
    assert_eq!(
        restored_unfocused.state(),
        crate::agent::AgentState::Idle,
        "restart must restore unfocused agent to Idle, not stale Working"
    );
    assert!(!restored_unfocused.is_processing());

    let restarted = Arc::new(Mutex::new(restarted));
    let restarted_runtime = owned_runtime_state(&restarted).await;
    let crate::local::LocalDaemonResponse::SessionsListed { sessions } =
        crate::runtime::session_read_control::projected_list_sessions_response(
            &restarted_runtime,
            &restarted_runtime.owned.session_projection,
            crate::session::DEFAULT_LOCAL_USER_ID,
        )
        .await
        .expect("ListSessions after restart should succeed")
    else {
        panic!("expected SessionsListed");
    };
    let room = sessions
        .iter()
        .find(|item| item.id() == session_id)
        .expect("room should be listed after restart");
    assert_eq!(
        room.agents()
            .iter()
            .find(|item| item.id() == focused_id)
            .unwrap()
            .state(),
        crate::agent::AgentState::Focused
    );
    assert_eq!(
        room.agents()
            .iter()
            .find(|item| item.id() == unfocused_id)
            .unwrap()
            .state(),
        crate::agent::AgentState::Idle
    );
}
