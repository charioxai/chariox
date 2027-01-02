use super::*;

#[test]
fn local_request_api_rejects_config_updates_for_native_tui_provider_agents() {
    let worktree = crate::test_support::TestWorktree::new("prompt-routing-native-tui");
    let harness = LocalRouterTestHarness::new();
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("unexpected local response"),
    };

    harness.with_app_mut(|app| {
        app.launch_provider(
            LaunchProviderRequest::new(session.id(), "dev-stub", "codex", "default", "gpt-5.4")
                .with_agent_id(agent.id())
                .with_client_interface(ProviderClientInterface::NativeTui),
        )
        .expect("native TUI provider launch should succeed");
    });

    let profile_error = harness
        .dispatch(LocalDaemonRequest::UpdateAgentProfile(
            UpdateAgentProfileRequest {
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
                provider: Some("codex".to_string()),
                account_profile: None,
                model: Some("gpt-5.5".to_string()),
                effort: Some("high".to_string()),
                clear_effort: false,
                service_tier: None,
                clear_service_tier: false,
                reason: None,
            },
        ))
        .expect_err("native TUI provider profile should be read-only from Chariox");
    assert_native_tui_config_error(profile_error, "update agent profile");

    let config_error = harness
        .dispatch(LocalDaemonRequest::UpdateAgentConfig(
            UpdateAgentConfigRequest {
                instructions: None,
                max_context_tokens: None,
                clear_max_context_tokens: false,
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
                execution_mode: Some(AgentExecutionMode::Plan),
                clear_execution_mode: false,
                permission_level: Some(AgentPermissionLevel::Required),
                clear_permission_level: false,
                workspace_id: None,
                clear_workspace_id: false,
                worktree_id: None,
                clear_worktree_id: false,
                reason: None,
                usage_limit: None,
            },
        ))
        .expect_err("native TUI provider config should be read-only from Chariox");
    assert_native_tui_config_error(config_error, "update agent config");
}

#[test]
fn app_submit_prompt_rejects_agent_from_another_session() {
    let first_worktree = crate::test_support::TestWorktree::new("prompt-routing-cross-first");
    let second_worktree = crate::test_support::TestWorktree::new("prompt-routing-cross-second");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (first_session, first_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(first_worktree.session_request())
        .expect("first session should be created");
    let (second_session, _second_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(second_worktree.session_request())
        .expect("second session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            second_session.id(),
            "cross-session-prompt",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");

    let error = app
        .submit_prompt(
            second_session.id(),
            attachment.id(),
            Some(first_agent.id()),
            "must not cross session boundary",
            Vec::new(),
        )
        .expect_err("prompt submission should reject an agent outside the requested session");

    assert!(matches!(
        error,
        DaemonError::AgentNotInSession {
            session_id,
            agent_id,
        } if session_id == second_session.id() && agent_id == first_agent.id()
    ));
    assert!(app
        .providers()
        .get_latest_run_for_agent(first_session.id(), first_agent.id())
        .is_none());
    assert!(app
        .providers()
        .get_latest_run_for_agent(second_session.id(), first_agent.id())
        .is_none());
}

#[test]
fn app_prompt_settlement_rejects_agent_from_another_session() {
    let first_worktree = crate::test_support::TestWorktree::new("prompt-settlement-cross-first");
    let second_worktree = crate::test_support::TestWorktree::new("prompt-settlement-cross-second");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (_first_session, first_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(first_worktree.session_request())
        .expect("first session should be created");
    let (second_session, _second_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(second_worktree.session_request())
        .expect("second session should be created");

    let complete_error = app
        .complete_active_prompt(second_session.id(), first_agent.id(), None)
        .expect_err("prompt completion should reject an agent outside the requested session");
    assert!(matches!(
        complete_error,
        DaemonError::AgentNotInSession {
            session_id,
            agent_id,
        } if session_id == second_session.id() && agent_id == first_agent.id()
    ));

    let cancel_error = crate::app::KernelAgentService::new(&mut app)
        .cancel_active_prompt_internal(second_session.id(), first_agent.id(), None)
        .expect_err("prompt cancellation should reject an agent outside the requested session");
    assert!(matches!(
        cancel_error,
        DaemonError::AgentNotInSession {
            session_id,
            agent_id,
        } if session_id == second_session.id() && agent_id == first_agent.id()
    ));
}

#[test]
fn focusing_another_agent_during_a_prompt_keeps_the_working_run_active() {
    let worktree = crate::test_support::TestWorktree::new("prompt-routing-focus-change");
    let harness = LocalRouterTestHarness::new();
    let (session, default_agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session should be created")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("unexpected local response"),
    };
    let attachment = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-1".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };

    let _default_run = harness.with_app_mut(|app| {
        app.launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(default_agent.id()),
        )
        .expect("default provider launch should succeed")
    });

    // Keep work in flight: the echo PTY otherwise legitimately settles after
    // its short quiet interval while another test occupies the executor.
    let _in_flight_tool = harness.with_app(|app| {
        app.runtime_tool_call_activity
            .hold_for_test(_default_run.id())
    });

    let spawned = match harness
        .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
            instructions: None,
            initial_task: None,
            notify: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: None,
            session_id: session.id().to_string(),
            alias: Some("reviewer".to_string()),
            provider: Some("claude-code".to_string()),
            model: None,
            effort: None,
            service_tier: None,
            execution_mode: None,
            permission_level: None,
            worktree_id: None,
            kernel_ref: None,
            slice_ref: None,
            worktree_placement: None,
            metaagent: false,
        }))
        .expect("spawn should succeed")
    {
        LocalDaemonResponse::AgentSpawned { agent, .. } => agent,
        _ => panic!("unexpected local response"),
    };

    let focused_run = harness.with_app_mut(|app| {
        app.launch_provider(
            LaunchProviderRequest::new(session.id(), "dev-stub", "claude-code", "default", "opus")
                .with_agent_id(spawned.id()),
        )
        .expect("spawned provider launch should succeed")
    });

    let _ = harness
        .dispatch(LocalDaemonRequest::FocusAgent(FocusAgentRequest {
            session_id: session.id().to_string(),
            agent_id: default_agent.id().to_string(),
        }))
        .expect("focusing default agent should succeed");

    let started = harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: None,
            prompt: "keep streaming while focus changes\n".to_string(),
            attachments: Vec::new(),
        }))
        .expect("prompt should start");

    match started {
        LocalDaemonResponse::PromptSubmitted { outcome, .. } => match outcome {
            PromptSubmissionOutcome::Started { prompt } => {
                assert_eq!(prompt.target_agent_id(), default_agent.id());
            }
            _ => panic!("expected prompt to start immediately"),
        },
        _ => panic!("unexpected local response"),
    }

    let _ = harness
        .dispatch(LocalDaemonRequest::FocusAgent(FocusAgentRequest {
            session_id: session.id().to_string(),
            agent_id: spawned.id().to_string(),
        }))
        .expect("focusing spawned agent should succeed");

    let session_state = match harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().to_string(),
            },
        ))
        .expect("session state should load")
    {
        LocalDaemonResponse::SessionState { session, .. } => session,
        _ => panic!("unexpected local response"),
    };

    assert_eq!(session_state.focused_agent_id(), Some(spawned.id()));
    assert_eq!(
        session_state.active_provider_run_id(),
        Some(_default_run.id())
    );

    let deadline = Instant::now() + Duration::from_secs(2);
    let mut saw_output = false;
    while Instant::now() < deadline {
        let records = harness.with_app_mut(|app| {
            crate::app::provider_output::pump_terminal_output_for_attachment(
                app,
                session.id(),
                attachment.id(),
            )
            .expect("terminal output should keep pumping")
        });
        if !records.is_empty() {
            saw_output = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    assert!(
        saw_output,
        "expected background agent output to continue while unfocused"
    );

    harness.with_app_mut(|app| {
        pump_active_prompt_outputs(app);
        // Legacy focus updates can leave this hint on the viewed agent.
        // Published state must resolve the working run from the prompt owner.
        app.sessions_mut()
            .set_active_provider_run(session.id(), Some(focused_run.id().to_string()))
            .expect("the legacy focus hint should be reproducible");
    });
    let session_state = match harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().to_string(),
            },
        ))
        .expect("published session state should load after pumping")
    {
        LocalDaemonResponse::SessionState { session, .. } => session,
        _ => panic!("unexpected local response"),
    };
    assert_eq!(session_state.focused_agent_id(), Some(spawned.id()));
    assert_eq!(
        session_state.active_provider_run_id(),
        Some(_default_run.id())
    );
    assert!(
        session_state
            .active_prompt_for_agent(default_agent.id())
            .is_some(),
        "background prompt should remain owned by the original agent while unfocused"
    );
}

#[test]
fn spawning_agent_during_active_prompt_keeps_snapshot_on_working_run() {
    let worktree = crate::test_support::TestWorktree::new("prompt-routing-spawn-active");
    let harness = LocalRouterTestHarness::new();
    let (session, default_agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session should be created")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("unexpected local response"),
    };
    let attachment = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-1".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attachment should attach")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };
    let default_run = harness.with_app_mut(|app| {
        app.launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(default_agent.id()),
        )
        .expect("provider run should launch")
    });

    harness
        .with_app_mut(|app| {
            app.submit_prompt(
                session.id(),
                attachment.id(),
                Some(default_agent.id()),
                "keep working\n",
                Vec::new(),
            )
        })
        .expect("prompt should start");
    let spawned = match harness
        .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
            instructions: None,
            initial_task: None,
            notify: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: None,
            session_id: session.id().to_string(),
            alias: Some("observer".to_string()),
            provider: Some("claude-code".to_string()),
            model: None,
            effort: None,
            service_tier: None,
            execution_mode: None,
            permission_level: None,
            worktree_id: None,
            kernel_ref: None,
            slice_ref: None,
            worktree_placement: None,
            metaagent: false,
        }))
        .expect("spawn should succeed")
    {
        LocalDaemonResponse::AgentSpawned { agent, .. } => agent,
        _ => panic!("unexpected local response"),
    };

    let session_state = match harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().to_string(),
            },
        ))
        .expect("session state should load")
    {
        LocalDaemonResponse::SessionState { session, .. } => session,
        _ => panic!("unexpected local response"),
    };

    assert_eq!(session_state.focused_agent_id(), Some(spawned.id()));
    assert_eq!(
        session_state.active_provider_run_id(),
        Some(default_run.id()),
        "snapshots must keep the still-running provider visible for recovery and stream routing"
    );
}

#[test]
fn local_request_api_auto_launches_provider_run_for_prompt() {
    let worktree = crate::test_support::TestWorktree::new("prompt-routing-auto-launch");
    let harness = LocalRouterTestHarness::new();
    let (session, _default_agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("unexpected local response"),
    };
    let prompt_agent = harness.spawn_workflow_test_agent(session.id(), "prompt-agent");
    let attachment = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-1".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };

    let response = harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(prompt_agent.id().to_string()),
            prompt: "whoami".to_string(),
            attachments: Vec::new(),
        }))
        .expect("prompt submit should auto-launch a provider run");

    match response {
        LocalDaemonResponse::PromptSubmitted {
            outcome: PromptSubmissionOutcome::Started { prompt },
            session_id,
        } => {
            let session = harness.wait_for_session_where(
                &session_id,
                "started prompt in Room state",
                |session| session.active_prompt_for_agent(prompt_agent.id()).is_some(),
            );
            assert_eq!(prompt.status(), crate::session::PromptStatus::Running);
            assert!(session.active_provider_run_id().is_some());
            assert!(session.active_prompt_for_agent(prompt_agent.id()).is_some());
        }
        other => panic!("unexpected local response: {other:?}"),
    }
}

#[test]
fn local_request_api_rejects_prompt_for_unavailable_provider_account() {
    let worktree = crate::test_support::TestWorktree::new("prompt-routing-unavailable-account");
    let harness = LocalRouterTestHarness::new();
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("unexpected local response"),
    };
    let unavailable_account = harness.with_app(|app| {
        let registry = app.provider_account_profile_registry();
        let profile = registry
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                "Unavailable account",
            )
            .expect("unavailable account profile should register");
        registry
            .update_observation(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::NotConfigured,
                None,
                None,
                None,
                None,
            )
            .expect("known unavailable account should be recorded")
    });
    assert_eq!(
        unavailable_account.auth_state,
        crate::account_profile::ProviderAccountAuthState::NotConfigured
    );

    harness.with_app(|app| {
        crate::test_support::seed_account_models(
            &app.provider_catalog_projection_store(),
            crate::session::DEFAULT_LOCAL_USER_ID,
            "codex",
            &unavailable_account.profile_id,
            &["gpt-5.4"],
        )
    });
    harness
        .dispatch(LocalDaemonRequest::UpdateAgentProfile(
            UpdateAgentProfileRequest {
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
                provider: Some("codex".to_string()),
                account_profile: Some(unavailable_account.profile_id.clone()),
                model: Some("gpt-5.4".to_string()),
                effort: Some("low".to_string()),
                clear_effort: false,
                service_tier: None,
                clear_service_tier: false,
                reason: None,
            },
        ))
        .expect("the unavailable account should remain assignable for reauthentication");
    let attachment = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-1".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };

    let error = harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(agent.id().to_string()),
            prompt: "must not silently fall back".to_string(),
            attachments: Vec::new(),
        }))
        .expect_err("an unavailable bound account must block a new prompt");
    let message = error.to_string();
    assert!(message.contains("Unavailable account"), "{message}");
    assert!(message.contains("codex"), "{message}");
    assert!(message.contains("authenticate"), "{message}");
    assert!(
        !message.contains(&unavailable_account.profile_id),
        "the public error must not expose the stable internal account id: {message}"
    );

    let session_state = harness.with_app(|app| {
        app.sessions()
            .get_session(session.id())
            .expect("session should still exist")
            .clone()
    });
    assert!(session_state.active_prompt_for_agent(agent.id()).is_none());
    assert!(
        harness
            .with_app(|app| app
                .providers()
                .get_latest_run_for_agent(session.id(), agent.id()))
            .is_none(),
        "prompt rejection must happen before provider launch"
    );
}

// MP-08/MP-11: OpenCode usage never gates admission (#1002), so a fresh exhausted
// Codex account (usage and credits) exercises the pre-launch usage rejection.
#[test]
fn local_request_api_rejects_prompt_for_fresh_exhausted_provider_account() {
    let worktree = crate::test_support::TestWorktree::new("prompt-routing-exhausted-account");
    let harness = LocalRouterTestHarness::new();
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("unexpected local response"),
    };
    let exhausted_account = harness.with_app(|app| {
        let profile = app
            .provider_account_profile_registry()
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                "Exhausted Codex account",
            )
            .expect("exhausted account profile should register");
        let now_ms = crate::session::unix_epoch_ms();
        app.provider_account_profile_registry()
            .update_observation(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &profile.profile_id,
                crate::account_profile::ProviderAccountAuthState::Authenticated,
                None,
                None,
                None,
                Some(crate::account_profile::ProviderAccountUsageSnapshot {
                    profile_id: profile.profile_id.clone(),
                    provider: "codex".to_string(),
                    availability:
                        crate::account_profile::ProviderAccountUsageAvailability::Available,
                    meters: vec![crate::account_profile::ProviderAccountUsageMeter {
                        meter_id: "weekly".to_string(),
                        label: "Monthly".to_string(),
                        service_id: None,
                        kind: crate::account_profile::ProviderAccountUsageMeterKind::RollingLimit,
                        scope: crate::account_profile::ProviderAccountUsageMeterScope::Plan,
                        used_percent: Some(100.0),
                        used: None,
                        remaining: None,
                        total: None,
                        unit: None,
                        window_duration_minutes: None,
                        resets_at_ms: Some(now_ms + 60_000),
                        state: crate::account_profile::ProviderAccountUsageMeterState::Exhausted,
                        source: "test".to_string(),
                        observed_at_ms: now_ms,
                    }, crate::account_profile::ProviderAccountUsageMeter {
                        meter_id: "credits".to_string(),
                        label: "Credits".to_string(),
                        service_id: None,
                        kind: crate::account_profile::ProviderAccountUsageMeterKind::CreditBalance,
                        scope: crate::account_profile::ProviderAccountUsageMeterScope::Plan,
                        used_percent: Some(100.0),
                        used: None,
                        remaining: None,
                        total: None,
                        unit: None,
                        window_duration_minutes: None,
                        resets_at_ms: Some(now_ms + 60_000),
                        state: crate::account_profile::ProviderAccountUsageMeterState::Exhausted,
                        source: "test".to_string(),
                        observed_at_ms: now_ms,
                    }],
                    observed_at_ms: Some(now_ms),
                    source: "test".to_string(),
                    management_url: None,
                }),
            )
            .expect("exhausted account observation should persist")
    });

    harness
        .dispatch(LocalDaemonRequest::UpdateAgentProfile(
            UpdateAgentProfileRequest {
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
                provider: Some("codex".to_string()),
                account_profile: Some(exhausted_account.profile_id.clone()),
                model: Some("gpt-6-luna".to_string()),
                effort: Some("low".to_string()),
                clear_effort: false,
                service_tier: None,
                clear_service_tier: false,
                reason: None,
            },
        ))
        .expect("an exhausted account should remain assignable for later refresh");
    let attachment = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-1".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };

    let error = harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(agent.id().to_string()),
            prompt: "must not launch an exhausted provider".to_string(),
            attachments: Vec::new(),
        }))
        .expect_err("a fresh exhausted account must block a new prompt");
    let message = error.to_string();
    assert!(message.contains("Exhausted Codex account"), "{message}");
    assert!(
        message.contains("usage allowance is exhausted"),
        "{message}"
    );
    assert!(
        message.contains("select another account in Provider Accounts"),
        "{message}"
    );
    assert!(
        !message.contains(&exhausted_account.profile_id),
        "the public error must not expose the stable internal account id: {message}"
    );
    assert!(
        harness
            .with_app(|app| app
                .providers()
                .get_latest_run_for_agent(session.id(), agent.id()))
            .is_none(),
        "usage rejection must happen before provider launch"
    );
}

#[test]
fn local_request_api_rejects_new_prompt_when_busy_agent_account_becomes_unavailable() {
    let worktree = crate::test_support::TestWorktree::new("prompt-routing-busy-account");
    let harness = LocalRouterTestHarness::new();
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("unexpected local response"),
    };
    let account = harness.with_app(|app| {
        let registry = app.provider_account_profile_registry();
        let account = registry
            .create_managed(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                "Busy account",
            )
            .expect("account profile should register");
        crate::test_support::authenticate_provider_account(
            &registry,
            crate::session::DEFAULT_LOCAL_USER_ID,
            "codex",
            &account.profile_id,
        )
        .expect("account should become authenticated")
    });
    harness.with_app(|app| {
        crate::test_support::seed_account_models(
            &app.provider_catalog_projection_store(),
            crate::session::DEFAULT_LOCAL_USER_ID,
            "codex",
            &account.profile_id,
            &["gpt-5.4"],
        )
    });
    harness
        .dispatch(LocalDaemonRequest::UpdateAgentProfile(
            UpdateAgentProfileRequest {
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
                provider: Some("codex".to_string()),
                account_profile: Some(account.profile_id.clone()),
                model: Some("gpt-5.4".to_string()),
                effort: Some("low".to_string()),
                clear_effort: false,
                service_tier: None,
                clear_service_tier: false,
                reason: None,
            },
        ))
        .expect("authenticated account should be assigned");
    harness.with_app_mut(|app| {
        app.launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "codex",
                &account.profile_id,
                "gpt-5.4",
            )
            .with_agent_id(agent.id()),
        )
        .expect("deterministic provider fixture should launch")
    });
    let attachment = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-1".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };
    let first_prompt_id = match harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(agent.id().to_string()),
            prompt: "existing work".to_string(),
            attachments: Vec::new(),
        }))
        .expect("authenticated account should accept the first prompt")
    {
        LocalDaemonResponse::PromptSubmitted {
            outcome: PromptSubmissionOutcome::Started { prompt },
            ..
        } => prompt.id().to_string(),
        other => panic!("unexpected local response: {other:?}"),
    };
    let queued_prompt_id = match harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(agent.id().to_string()),
            prompt: "already-queued work".to_string(),
            attachments: Vec::new(),
        }))
        .expect("authenticated account should accept queued work")
    {
        LocalDaemonResponse::PromptSubmitted {
            outcome: PromptSubmissionOutcome::Queued { prompt },
            ..
        } => prompt.id().to_string(),
        other => panic!("unexpected local response: {other:?}"),
    };
    harness.with_app(|app| {
        app.provider_account_profile_registry()
            .update_observation(
                crate::session::DEFAULT_LOCAL_USER_ID,
                "codex",
                &account.profile_id,
                crate::account_profile::ProviderAccountAuthState::Expired,
                None,
                None,
                None,
                None,
            )
            .expect("account should become expired")
    });

    let error = harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(agent.id().to_string()),
            prompt: "new work must be rejected".to_string(),
            attachments: Vec::new(),
        }))
        .expect_err("an expired account must block a new queued prompt");
    let message = error.to_string();
    assert!(message.contains("Busy account"), "{message}");
    assert!(
        message.contains("choose Sign in for this account in Provider Accounts"),
        "{message}"
    );

    let session_state = harness.with_app(|app| {
        app.sessions()
            .get_session(session.id())
            .expect("session should still exist")
            .clone()
    });
    assert_eq!(
        session_state
            .active_prompt_for_agent(agent.id())
            .map(|prompt| prompt.id()),
        Some(first_prompt_id.as_str()),
        "the already-running prompt must remain intact"
    );
    let queued_prompts = session_state
        .queued_prompts_for_agent(agent.id())
        .expect("previously admitted queued work must remain durable");
    assert_eq!(queued_prompts.len(), 1);
    assert_eq!(queued_prompts[0].id(), queued_prompt_id);

    match harness
        .dispatch(LocalDaemonRequest::CompletePrompt(CompletePromptRequest {
            session_id: session.id().to_string(),
        }))
        .expect("the already-running prompt should still complete")
    {
        LocalDaemonResponse::PromptCompleted { completion } => {
            assert_eq!(completion.completed.id(), first_prompt_id);
            assert!(
                completion.started_next.is_none(),
                "queued work must not start with an expired account"
            );
        }
        other => panic!("unexpected local response: {other:?}"),
    }

    let session_state = harness.with_app(|app| {
        app.sessions()
            .get_session(session.id())
            .expect("session should still exist")
            .clone()
    });
    assert!(session_state.active_prompt_for_agent(agent.id()).is_none());
    let queued_prompts = session_state
        .queued_prompts_for_agent(agent.id())
        .expect("deferred queued work must remain durable");
    assert_eq!(queued_prompts.len(), 1);
    assert_eq!(
        queued_prompts[0].id(),
        queued_prompt_id,
        "account failure must neither drop nor duplicate the queued prompt"
    );
}

#[test]
fn direct_prompt_completion_resolves_unfocused_single_active_agent() {
    let worktree = crate::test_support::TestWorktree::new("prompt-routing-direct-complete");
    let harness = LocalRouterTestHarness::new();
    let (session, default_agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("unexpected local response"),
    };
    let prompt_agent = harness.spawn_workflow_test_agent(session.id(), "prompt-agent");
    let attachment = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-1".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };

    match harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(prompt_agent.id().to_string()),
            prompt: "whoami".to_string(),
            attachments: Vec::new(),
        }))
        .expect("prompt submit should start")
    {
        LocalDaemonResponse::PromptSubmitted {
            outcome: PromptSubmissionOutcome::Started { prompt },
            ..
        } => assert_eq!(prompt.target_agent_id(), prompt_agent.id()),
        other => panic!("unexpected local response: {other:?}"),
    }

    let _ = harness
        .dispatch(LocalDaemonRequest::FocusAgent(FocusAgentRequest {
            session_id: session.id().to_string(),
            agent_id: default_agent.id().to_string(),
        }))
        .expect("focus should move to the idle default agent");

    match harness
        .dispatch(LocalDaemonRequest::CompletePrompt(CompletePromptRequest {
            session_id: session.id().to_string(),
        }))
        .expect("completion should resolve the single active agent")
    {
        LocalDaemonResponse::PromptCompleted { completion } => {
            assert_eq!(completion.completed.target_agent_id(), prompt_agent.id());
            assert!(completion.started_next.is_none());
        }
        other => panic!("unexpected local response: {other:?}"),
    }

    let session_state = harness.with_app(|app| {
        app.sessions()
            .get_session(session.id())
            .expect("session should still exist")
            .clone()
    });
    assert_eq!(session_state.focused_agent_id(), Some(default_agent.id()));
    assert!(session_state
        .active_prompt_for_agent(prompt_agent.id())
        .is_none());
}

#[test]
fn direct_prompt_cancel_resolves_unfocused_single_active_agent() {
    let worktree = crate::test_support::TestWorktree::new("prompt-routing-direct-cancel");
    let harness = LocalRouterTestHarness::new();
    let (session, default_agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("unexpected local response"),
    };
    let prompt_agent = harness.spawn_workflow_test_agent(session.id(), "prompt-agent");
    let attachment = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-1".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };

    match harness
        .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
            notify: None,
            session_id: session.id().to_string(),
            attachment_id: attachment.id().to_string(),
            target_agent_id: Some(prompt_agent.id().to_string()),
            prompt: "whoami".to_string(),
            attachments: Vec::new(),
        }))
        .expect("prompt submit should start")
    {
        LocalDaemonResponse::PromptSubmitted {
            outcome: PromptSubmissionOutcome::Started { prompt },
            ..
        } => {
            assert_eq!(prompt.target_agent_id(), prompt_agent.id());
            harness.wait_for_prompt_delivery(session.id(), prompt_agent.id(), prompt.id());
        }
        other => panic!("unexpected local response: {other:?}"),
    }

    let _ = harness
        .dispatch(LocalDaemonRequest::FocusAgent(FocusAgentRequest {
            session_id: session.id().to_string(),
            agent_id: default_agent.id().to_string(),
        }))
        .expect("focus should move to the idle default agent");

    match harness
        .dispatch(LocalDaemonRequest::CancelActivePrompt(
            CancelActivePromptRequest {
                session_id: session.id().to_string(),
                attachment_id: attachment.id().to_string(),
                target_agent_id: None,
                expected_prompt_id: None,
                expected_stop_ends: None,
            },
        ))
        .expect("cancel should resolve the single active agent")
    {
        LocalDaemonResponse::PromptCancelled { cancellation } => {
            assert_eq!(cancellation.prompt.target_agent_id(), prompt_agent.id());
            // The output pump can finish cancellation before a later snapshot.
            // Assert the committed transition returned by this request.
            assert_eq!(
                cancellation.prompt.status(),
                crate::session::PromptStatus::Cancelling
            );
            assert!(cancellation.started_next.is_none());
        }
        other => panic!("unexpected local response: {other:?}"),
    }

    let session_state = harness.with_app(|app| {
        app.sessions()
            .get_session(session.id())
            .expect("session should still exist")
            .clone()
    });
    assert_eq!(session_state.focused_agent_id(), Some(default_agent.id()));
}

#[test]
fn direct_prompt_cancel_uses_explicit_target_agent_when_multiple_agents_are_active() {
    let worktree = crate::test_support::TestWorktree::new("prompt-routing-target-cancel");
    let harness = LocalRouterTestHarness::new();
    let (session, default_agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        _ => panic!("unexpected local response"),
    };
    let prompt_agent = harness.spawn_workflow_test_agent(session.id(), "prompt-agent");
    harness.launch_workflow_test_provider(session.id(), default_agent.id());
    harness.launch_workflow_test_provider(session.id(), prompt_agent.id());
    let attachment = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-1".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };

    for (agent, prompt_text) in [
        (&default_agent, "default running"),
        (&prompt_agent, "prompt-agent running"),
    ] {
        match harness
            .dispatch(LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
                notify: None,
                session_id: session.id().to_string(),
                attachment_id: attachment.id().to_string(),
                target_agent_id: Some(agent.id().to_string()),
                prompt: prompt_text.to_string(),
                attachments: Vec::new(),
            }))
            .expect("prompt submit should start")
        {
            LocalDaemonResponse::PromptSubmitted {
                outcome: PromptSubmissionOutcome::Started { prompt },
                ..
            } => {
                assert_eq!(prompt.target_agent_id(), agent.id());
                // A prompt cancelled before it reaches the provider is settled
                // as Cancelled at once; the interrupt below needs it delivered.
                harness.wait_for_prompt_delivery(session.id(), agent.id(), prompt.id());
            }
            other => panic!("unexpected local response: {other:?}"),
        }
    }

    let _ = harness
        .dispatch(LocalDaemonRequest::FocusAgent(FocusAgentRequest {
            session_id: session.id().to_string(),
            agent_id: default_agent.id().to_string(),
        }))
        .expect("focus should stay on the default agent");

    match harness
        .dispatch(LocalDaemonRequest::CancelActivePrompt(
            CancelActivePromptRequest {
                session_id: session.id().to_string(),
                attachment_id: attachment.id().to_string(),
                target_agent_id: Some(prompt_agent.id().to_string()),
                expected_prompt_id: None,
                expected_stop_ends: None,
            },
        ))
        .expect("cancel should use the explicit target agent")
    {
        LocalDaemonResponse::PromptCancelled { cancellation } => {
            assert_eq!(cancellation.prompt.target_agent_id(), prompt_agent.id());
            assert_eq!(
                cancellation.prompt.status(),
                crate::session::PromptStatus::Cancelling
            );
            assert!(cancellation.started_next.is_none());
        }
        other => panic!("unexpected local response: {other:?}"),
    }

    let session_state = match harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().to_string(),
            },
        ))
        .expect("session state should load after cancellation")
    {
        LocalDaemonResponse::SessionState { session, .. } => session,
        other => panic!("unexpected local response: {other:?}"),
    };
    assert_eq!(
        session_state
            .active_prompt_for_agent(default_agent.id())
            .map(|prompt| prompt.status()),
        Some(crate::session::PromptStatus::Running)
    );
    // A dropped pre-submit dispatch can finish cancellation in the output
    // pump before this snapshot. The request above proves the transition;
    // any still-active target must be cancelling, never running again.
    assert!(session_state
        .active_prompt_for_agent(prompt_agent.id())
        .is_none_or(|prompt| prompt.status() == crate::session::PromptStatus::Cancelling));
    harness.with_app(|app| {
        let agent = app.agents().get_agent(prompt_agent.id()).unwrap();
        assert_ne!(
            agent.state(),
            crate::agent::AgentState::Error,
            "target cancellation failed: {:?}",
            agent.failed_requests()
        );
        assert!(agent.failed_requests().is_empty());
    });
}

#[test]
fn local_request_api_rejects_invalid_provider_adapter() {
    run_with_large_test_stack(
        "invalid-provider-adapter",
        local_request_api_rejects_invalid_provider_adapter_inner,
    );
}

fn local_request_api_rejects_invalid_provider_adapter_inner() {
    let worktree = crate::test_support::TestWorktree::new("prompt-routing-invalid-adapter");
    let harness = LocalRouterTestHarness::new();
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .expect("session create should succeed")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        _ => panic!("unexpected local response"),
    };

    let error = harness
        .dispatch(LocalDaemonRequest::LaunchProviderRun(
            LaunchProviderRunRequest {
                session_id: session.id().to_string(),
                agent_id: None,
                adapter_key: "missing-adapter".to_string(),
                provider: "claude-code".to_string(),
                account_profile: "default".to_string(),
                model: "sonnet".to_string(),
                variant: None,
                structured_endpoint: None,
                provider_session_id: None,
                native_tui: false,
                native_checkpoint_binding: None,
            },
        ))
        .expect_err("unknown adapters should be rejected");

    match error {
        DaemonError::ProviderAdapterNotFound { adapter_key } => {
            assert_eq!(adapter_key, "missing-adapter")
        }
        other => panic!("unexpected error: {other}"),
    }
}
