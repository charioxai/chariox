use super::*;

fn run_status_projection_large_stack_test<Fut>(name: &str, test: fn() -> Fut)
where
    Fut: std::future::Future<Output = ()> + 'static,
{
    std::thread::Builder::new()
        .name(name.to_string())
        .stack_size(64 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(64 * 1024 * 1024)
                .enable_all()
                .build()
                .expect("status projection test runtime should build")
                .block_on(test());
        })
        .expect("status projection test thread should spawn")
        .join()
        .expect("status projection test thread should not panic");
}

#[test]
fn daemon_health_projection_reports_session_and_agent_mailboxes() {
    run_status_projection_large_stack_test(
        "daemon-health-projection-reports-session-and-agent-mailboxes",
        daemon_health_projection_reports_session_and_agent_mailboxes_inner,
    );
}

async fn daemon_health_projection_reports_session_and_agent_mailboxes_inner() {
    let worktree = crate::test_support::TestWorktree::new("daemon-health-projection-reports");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            &session_id,
            "cli-1",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    launch_test_provider(
        &mut app,
        &session_id,
        &agent_id,
        "dev-stub",
        "claude-code",
        "sonnet",
    );

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let focus_request = focus_request(&session_id, &agent_id);
    let focus_command = KernelCommand::from_local_request("cmd-focus", None, None, &focus_request);
    router
        .dispatch(focus_command, focus_request)
        .await
        .expect("focus should create a session lane");

    let prompt_request = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
        notify: None,
        session_id: session_id.clone(),
        attachment_id: attachment.id().to_string(),
        target_agent_id: Some(agent_id.clone()),
        prompt: "hello from health projection test".to_string(),
        attachments: Vec::new(),
    });
    let prompt_command =
        KernelCommand::from_local_request("cmd-prompt", None, None, &prompt_request);
    router
        .dispatch(prompt_command, prompt_request)
        .await
        .expect("prompt should create an agent lane");

    let workflow_request = LocalDaemonRequest::CreateWorkflow(CreateWorkflowRequest {
        session_id: session_id.clone(),
        alias: Some("health-workflow".to_string()),
    });
    let workflow_command =
        KernelCommand::from_local_request("cmd-workflow", None, None, &workflow_request);
    router
        .dispatch(workflow_command, workflow_request)
        .await
        .expect("workflow command should create a workflow lane");

    let shell_request =
        LocalDaemonRequest::ReadDirectoryTree(crate::local::ReadDirectoryTreeCapabilityRequest {
            session_id: session_id.clone(),
            attachment_id: attachment.id().to_string(),
            path: None,
            max_depth: 1,
        });
    let shell_command =
        KernelCommand::from_local_request("cmd-capability", None, None, &shell_request);
    router
        .dispatch(shell_command, shell_request)
        .await
        .expect("capability command should run in the test worktree");

    let removed_directory = worktree.path().join("removed-capability-directory");
    std::fs::create_dir(&removed_directory).expect("failure fixture directory should exist");
    std::fs::remove_dir(&removed_directory).expect("failure fixture directory should be removed");
    let failing_request =
        LocalDaemonRequest::ReadDirectoryTree(crate::local::ReadDirectoryTreeCapabilityRequest {
            session_id: session_id.clone(),
            attachment_id: attachment.id().to_string(),
            path: Some(removed_directory),
            max_depth: 1,
        });
    let failing_command =
        KernelCommand::from_local_request("cmd-capability-failure", None, None, &failing_request);
    router
        .dispatch(failing_command, failing_request)
        .await
        .expect_err("capability command should fail in a removed working directory");

    let projection = router.daemon_health_projection(0).await;
    assert!(projection
        .session_command_lanes
        .iter()
        .any(|lane| lane.lane_id == session_id && lane.queue_limit == 128));
    assert!(projection
        .agent_command_lanes
        .iter()
        .any(|lane| lane.lane_id == agent_id && lane.queue_limit == 128));
    assert!(projection
        .workflow_command_lanes
        .iter()
        .any(|lane| lane.lane_id == session_id && lane.queue_limit == 128));
    assert_eq!(projection.session_projection.projected_sessions, 1);
    assert_eq!(projection.session_projection.active_prompts, 1);
    assert_eq!(projection.session_projection.queued_prompts, 0);
    assert_eq!(projection.agent_runtime_projection.projected_agents, 1);
    assert_eq!(projection.agent_runtime_projection.active_prompts, 1);
    assert_eq!(projection.agent_runtime_projection.queued_prompts, 0);
    assert_eq!(projection.provider_runs.projected_runs, 1);
    assert_eq!(projection.provider_runs.active_runs, 1);
    assert_eq!(projection.provider_runs.chariox_active_runs, 1);
    assert!(projection
        .provider_runs
        .duplicate_chariox_agent_bindings
        .is_empty());
    assert!(projection.provider_runs.orphaned_active_runs.is_empty());
    assert!(projection
        .provider_runs
        .session_active_run_mismatches
        .is_empty());
    assert_eq!(projection.capability_executor.max_concurrent_jobs, 64);
    assert_eq!(projection.capability_executor.available_permits, 64);
    assert_eq!(projection.capability_executor.submitted_jobs, 2);
    assert_eq!(projection.capability_executor.completed_jobs, 1);
    assert_eq!(projection.capability_executor.failed_jobs, 1);
    assert_eq!(projection.capability_executor.rejected_jobs, 0);
    assert!(!projection.provider_catalog.cached);
}

// A prompt that waited in the queue starts on a run whose last output is older
// than the silence limit: the turn is quiet only since it started.
#[tokio::test]
async fn daemon_health_measures_silence_from_the_turn_start_not_the_queue_time() {
    use crate::test_support::working_agent_ages::{age_working_agent, WorkingAgentAges, MINUTE_MS};
    let worktree = crate::test_support::TestWorktree::new("daemon-health-silence-turn-start");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let run = launch_test_provider(
        &mut app,
        session.id(),
        agent.id(),
        "dev-stub",
        "claude-code",
        "sonnet",
    );
    age_working_agent(
        &mut app,
        run,
        WorkingAgentAges {
            prompt_queued_ms_ago: 20 * MINUTE_MS,
            turn_started_ms_ago: MINUTE_MS,
            last_output_ms_ago: 15 * MINUTE_MS,
        },
    );

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let projection = router.daemon_health_projection(0).await;

    assert!(
        projection.agent_runtime_projection.silent_agents.is_empty(),
        "an old queued prompt that just started was listed as silent at dispatch"
    );
}

#[tokio::test]
async fn daemon_health_reports_duplicate_active_chariox_provider_runs_per_agent() {
    let worktree = crate::test_support::TestWorktree::new("daemon-health-reports-duplicate");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let first_run = launch_test_provider(
        &mut app,
        &session_id,
        &agent_id,
        "dev-stub",
        "claude-code",
        "sonnet",
    );
    let duplicate_run = app
        .providers()
        .start_run_provider_only(
            LaunchProviderRequest::new(&session_id, "dev-stub", "claude-code", "default", "sonnet")
                .with_agent_id(&agent_id),
        )
        .expect("duplicate provider run should start")
        .into_run();
    app.update_provider_run_projection(duplicate_run.clone());

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let health_request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    let health_command = KernelCommand::from_local_request(
        "cmd-health-duplicate-provider",
        None,
        None,
        &health_request,
    );
    let health_response = router
        .dispatch(health_command, health_request)
        .await
        .expect("health projection should be returned");
    let projection = match health_response {
        LocalDaemonResponse::DaemonHealth { projection } => projection,
        _ => panic!("unexpected health response"),
    };

    assert_eq!(projection.provider_runs.projected_runs, 2);
    assert_eq!(projection.provider_runs.active_runs, 2);
    assert_eq!(projection.provider_runs.chariox_active_runs, 2);
    assert_eq!(
        projection.provider_runs.duplicate_chariox_agent_bindings,
        vec![
            crate::runtime::projection::ProviderRunAgentBindingConflict {
                session_id,
                agent_id,
                provider_run_ids: {
                    let mut ids = vec![first_run.id().to_string(), duplicate_run.id().to_string()];
                    ids.sort();
                    ids
                },
            }
        ]
    );
    assert!(projection
        .provider_runs
        .duplicate_native_tui_agent_bindings
        .is_empty());
}

#[tokio::test]
async fn provider_run_projection_lookup_prefers_deterministic_latest_highest_state_run() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let first_run = app
        .providers()
        .start_run_provider_only(
            LaunchProviderRequest::new(&session_id, "dev-stub", "claude-code", "default", "sonnet")
                .with_agent_id(&agent_id),
        )
        .expect("first provider run should start")
        .into_run();
    app.update_provider_run_projection(first_run.clone());
    let second_run = app
        .providers()
        .start_run_provider_only(
            LaunchProviderRequest::new(&session_id, "dev-stub", "claude-code", "default", "opus")
                .with_agent_id(&agent_id),
        )
        .expect("second provider run should start")
        .into_run();
    app.update_provider_run_projection(second_run.clone());

    assert_eq!(
        app.provider_run_projection_store()
            .get_for_agent(&session_id, &agent_id)
            .map(|run| run.id().to_string()),
        Some(second_run.id().to_string())
    );
    assert!(second_run.active_selection_cmp(&first_run).is_gt());
}

#[tokio::test]
async fn daemon_health_reports_multi_interface_provider_runs_per_agent() {
    let worktree = crate::test_support::TestWorktree::new("daemon-health-reports-multi");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let chariox_run = launch_test_provider(
        &mut app,
        &session_id,
        &agent_id,
        "dev-stub",
        "claude-code",
        "sonnet",
    );
    let native_run = app
        .providers()
        .start_run_provider_only(
            LaunchProviderRequest::new(&session_id, "dev-stub", "claude-code", "default", "sonnet")
                .with_agent_id(&agent_id)
                .with_client_interface(ProviderClientInterface::NativeTui),
        )
        .expect("native provider run should start")
        .into_run();
    app.update_provider_run_projection(native_run.clone());

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let health_request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    let health_command = KernelCommand::from_local_request(
        "cmd-health-multi-interface-provider",
        None,
        None,
        &health_request,
    );
    let health_response = router
        .dispatch(health_command, health_request)
        .await
        .expect("health projection should be returned");
    let projection = match health_response {
        LocalDaemonResponse::DaemonHealth { projection } => projection,
        _ => panic!("unexpected health response"),
    };

    assert_eq!(projection.provider_runs.projected_runs, 2);
    assert_eq!(projection.provider_runs.active_runs, 2);
    assert_eq!(projection.provider_runs.chariox_active_runs, 1);
    assert_eq!(projection.provider_runs.native_tui_active_runs, 1);
    assert!(projection
        .provider_runs
        .duplicate_chariox_agent_bindings
        .is_empty());
    assert!(projection
        .provider_runs
        .duplicate_native_tui_agent_bindings
        .is_empty());
    assert_eq!(
        projection.provider_runs.multi_interface_agent_bindings,
        vec![
            crate::runtime::projection::ProviderRunAgentBindingConflict {
                session_id,
                agent_id,
                provider_run_ids: {
                    let mut ids = vec![
                        format!("{}:chariox", chariox_run.id()),
                        format!("{}:native_tui", native_run.id()),
                    ];
                    ids.sort();
                    ids
                },
            }
        ]
    );
}

#[tokio::test]
async fn daemon_health_reports_duplicate_active_native_tui_provider_runs_per_agent() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let first_run = app
        .providers()
        .start_run_provider_only(
            LaunchProviderRequest::new(&session_id, "dev-stub", "claude-code", "default", "sonnet")
                .with_agent_id(&agent_id)
                .with_client_interface(ProviderClientInterface::NativeTui),
        )
        .expect("first native provider run should start")
        .into_run();
    app.update_provider_run_projection(first_run.clone());
    let duplicate_run = app
        .providers()
        .start_run_provider_only(
            LaunchProviderRequest::new(&session_id, "dev-stub", "claude-code", "default", "opus")
                .with_agent_id(&agent_id)
                .with_client_interface(ProviderClientInterface::NativeTui),
        )
        .expect("duplicate native provider run should start")
        .into_run();
    app.update_provider_run_projection(duplicate_run.clone());

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let health_request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    let health_command = KernelCommand::from_local_request(
        "cmd-health-duplicate-native-provider",
        None,
        None,
        &health_request,
    );
    let health_response = router
        .dispatch(health_command, health_request)
        .await
        .expect("health projection should be returned");
    let projection = match health_response {
        LocalDaemonResponse::DaemonHealth { projection } => projection,
        _ => panic!("unexpected health response"),
    };

    assert_eq!(projection.provider_runs.projected_runs, 2);
    assert_eq!(projection.provider_runs.active_runs, 2);
    assert_eq!(projection.provider_runs.chariox_active_runs, 0);
    assert_eq!(projection.provider_runs.native_tui_active_runs, 2);
    assert!(projection
        .provider_runs
        .duplicate_chariox_agent_bindings
        .is_empty());
    assert_eq!(
        projection.provider_runs.duplicate_native_tui_agent_bindings,
        vec![
            crate::runtime::projection::ProviderRunAgentBindingConflict {
                session_id,
                agent_id,
                provider_run_ids: {
                    let mut ids = vec![first_run.id().to_string(), duplicate_run.id().to_string()];
                    ids.sort();
                    ids
                },
            }
        ]
    );
    assert!(projection
        .provider_runs
        .multi_interface_agent_bindings
        .is_empty());
}

#[tokio::test]
async fn daemon_health_reports_active_provider_run_for_nonfocused_agent() {
    let worktree = crate::test_support::TestWorktree::new("daemon-health-reports-active");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, focused_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let session_id = session.id().to_string();
    let focused_agent_id = focused_agent.id().to_string();
    let background_agent = spawn_test_agent(&mut app, &session_id, "background", "dev-stub");
    let background_agent_id = background_agent.id().to_string();
    let background_run = launch_test_provider(
        &mut app,
        &session_id,
        &background_agent_id,
        "dev-stub",
        "claude-code",
        "sonnet",
    );
    let projected_session = {
        let session_store = app.session_state_store();
        let mut sessions = session_store.write();
        sessions
            .set_focused_agent(&session_id, Some(focused_agent_id.clone()))
            .expect("focus should be forced for drift test");
        sessions
            .set_active_provider_run(&session_id, Some(background_run.id().to_string()))
            .expect("active run should be forced for drift test")
    };
    app.update_session_projection(projected_session);

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let health_request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    let health_command = KernelCommand::from_local_request(
        "cmd-health-active-run-agent-drift",
        None,
        None,
        &health_request,
    );
    let health_response = router
        .dispatch(health_command, health_request)
        .await
        .expect("health projection should be returned");
    let projection = match health_response {
        LocalDaemonResponse::DaemonHealth { projection } => projection,
        _ => panic!("unexpected health response"),
    };

    assert_eq!(
        projection.provider_runs.session_active_run_mismatches,
        vec![crate::runtime::projection::ProviderRunSessionPointerIssue {
            session_id,
            active_provider_run_id: Some(background_run.id().to_string()),
            details: format!(
                "active provider run points at agent {background_agent_id}, focused agent is {focused_agent_id}"
            ),
        }]
    );
}

#[tokio::test]
async fn daemon_health_accepts_parallel_provider_runs_for_focused_and_background_agents() {
    let worktree = crate::test_support::TestWorktree::new("daemon-health-accepts-parallel");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, focused_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let session_id = session.id().to_string();
    let focused_agent_id = focused_agent.id().to_string();
    let background_agent = spawn_test_agent(&mut app, &session_id, "background", "dev-stub");
    let background_agent_id = background_agent.id().to_string();
    let _focused_run = launch_test_provider(
        &mut app,
        &session_id,
        &focused_agent_id,
        "dev-stub",
        "claude-code",
        "sonnet",
    );
    let background_run = launch_test_provider(
        &mut app,
        &session_id,
        &background_agent_id,
        "dev-stub",
        "claude-code",
        "sonnet",
    );
    let projected_session = {
        let session_store = app.session_state_store();
        let mut sessions = session_store.write();
        sessions
            .set_focused_agent(&session_id, Some(focused_agent_id))
            .expect("focus should be forced for parallel run test");
        sessions
            .set_active_provider_run(&session_id, Some(background_run.id().to_string()))
            .expect("background run should remain the session pointer")
    };
    app.update_session_projection(projected_session);

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let health_request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    let health_command = KernelCommand::from_local_request(
        "cmd-health-parallel-provider-runs",
        None,
        None,
        &health_request,
    );
    let health_response = router
        .dispatch(health_command, health_request)
        .await
        .expect("health projection should be returned");
    let projection = match health_response {
        LocalDaemonResponse::DaemonHealth { projection } => projection,
        _ => panic!("unexpected health response"),
    };

    assert!(projection
        .provider_runs
        .session_active_run_mismatches
        .is_empty());
}

#[tokio::test]
async fn daemon_health_reads_terminal_projection_without_app_lock() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let app_guard = app.lock().await;
    let health_request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    let health_command =
        KernelCommand::from_local_request("cmd-health-no-lock", None, None, &health_request);
    let health_router = router.clone();
    let health_task =
        tokio::spawn(async move { health_router.dispatch(health_command, health_request).await });

    let response = timeout(Duration::from_millis(100), health_task)
        .await
        .expect("daemon health should not wait for the app lock")
        .expect("health task should join")
        .expect("health should resolve");
    drop(app_guard);

    match response {
        LocalDaemonResponse::DaemonHealth { projection } => {
            assert_eq!(projection.terminal_stream.pending_output_records, 0);
        }
        _ => panic!("unexpected health response"),
    }
}

#[tokio::test]
async fn relay_status_uses_config_projection_without_app_lock() {
    let mut config = DaemonConfig::for_tests();
    // The isolated runner has no HOME; keep vault configuration in this test's
    // unique scratch namespace instead of resolving the operator's profile.
    config.user_config.credential_vault.path = config
        .durable_state_path()
        .parent()
        .expect("test durable state path has parent dir")
        .join("vault")
        .join("vault.json")
        .display()
        .to_string();
    config.relay_url = Some("ws://127.0.0.1:9".to_string());
    config.relay_token = Some("secret".to_string());
    config.host_machine_id = "machine-projected".to_string();
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let app_guard = app.lock().await;
    let relay_request = LocalDaemonRequest::RelayStatus(RelayStatusRequest);
    let relay_command = KernelCommand::from_local_request(
        "cmd-relay-status-projection",
        None,
        None,
        &relay_request,
    );
    let relay_router = router.clone();
    let relay_task =
        tokio::spawn(async move { relay_router.dispatch(relay_command, relay_request).await });

    let response = timeout(Duration::from_millis(100), relay_task)
        .await
        .expect("relay status should not wait for the app lock")
        .expect("relay task should join")
        .expect("relay status should resolve");
    drop(app_guard);

    match response {
        LocalDaemonResponse::RelayStatus { status } => {
            assert_eq!(
                serde_json::to_value(&status).unwrap()["local_daemon_protocol_version"],
                serde_json::json!(crate::local::LOCAL_DAEMON_PROTOCOL_VERSION),
                "MP-08/MP-10/MP-11 self-hosted clients must learn the actual kernel protocol"
            );
            assert!(status.configured);
            assert_eq!(status.relay_url.as_deref(), Some("ws://127.0.0.1:9"));
            assert!(status.relay_token_configured);
            assert_eq!(status.machine_id, "machine-projected");
            #[cfg(target_os = "linux")]
            {
                let encoded = serde_json::to_value(&status).unwrap();
                let identity = &encoded["runtime_process_identity"];
                assert_eq!(
                    identity["pid"],
                    serde_json::json!(std::process::id()),
                    "MP-10 must bind the authenticated product route to this Linux kernel process"
                );
                assert_eq!(
                    identity["linux_boot_id"],
                    serde_json::json!(std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
                        .unwrap()
                        .trim())
                );
                assert!(identity["start_time_ticks"]
                    .as_str()
                    .unwrap()
                    .chars()
                    .all(|c| c.is_ascii_digit()));
            }

            // The test kernel owns the home catalog, so it also advertises Skills v2.
            let mut expected = crate::local::RUNTIME_CONTROL_CAPABILITIES
                .iter()
                .map(|capability| capability.to_string())
                .collect::<Vec<_>>();
            expected.push(crate::local::SKILLS_V2_RUNTIME_CAPABILITY.to_string());
            expected.push(crate::local::SKILLS_REPOSITORY_UPDATE_CAPABILITY.to_string());
            assert_eq!(status.capabilities, expected);
            let registration = app.lock().await.relay_registration_source().registration();
            for capability in &status.capabilities {
                assert!(registration.capabilities.contains(capability));
            }
        }
        _ => panic!("unexpected relay response"),
    }
}

// Row 963: the relay connector builds its registration when it connects and at every refresh.
// Built under the app lock, it held that lock for as long as a store it reads was busy.
#[tokio::test]
async fn row963_relay_registration_does_not_wait_for_a_stalled_app_lock() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let expected = app.lock().await.relay_registration_source().registration();

    let app_guard = app.lock().await;
    let registration = router.relay_registration();
    drop(app_guard);

    assert_eq!(registration, expected);
}

#[tokio::test]
async fn provider_command_catalogs_do_not_wait_for_app_lock() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let app_guard = app.lock().await;
    let catalog_request =
        LocalDaemonRequest::GetProviderCommandCatalogs(GetProviderCommandCatalogsRequest);
    let catalog_command = KernelCommand::from_local_request(
        "cmd-provider-command-catalog-projection",
        None,
        None,
        &catalog_request,
    );
    let catalog_router = router.clone();
    let catalog_task = tokio::spawn(async move {
        catalog_router
            .dispatch(catalog_command, catalog_request)
            .await
    });

    let response = timeout(Duration::from_millis(100), catalog_task)
        .await
        .expect("provider command catalogs should not wait for the app lock")
        .expect("catalog task should join")
        .expect("provider command catalogs should resolve");
    drop(app_guard);

    match response {
        LocalDaemonResponse::ProviderCommandCatalogs { catalogs } => {
            assert!(!catalogs.is_empty());
        }
        _ => panic!("unexpected provider command catalog response"),
    }
}

#[test]
fn provider_auth_status_does_not_use_generic_app_fallback() {
    run_status_projection_large_stack_test(
        "provider-auth-status-does-not-use-generic-app-fallback",
        provider_auth_status_does_not_use_generic_app_fallback_inner,
    );
}

async fn provider_auth_status_does_not_use_generic_app_fallback_inner() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let app_guard = app.lock().await;
    let auth_request = LocalDaemonRequest::GetProviderAuthStatus(GetProviderAuthStatusRequest {
        provider: "unsupported-provider".to_string(),
        account_profile: "default".to_string(),
    });
    let auth_command = KernelCommand::from_local_request(
        "cmd-provider-auth-no-fallback",
        None,
        None,
        &auth_request,
    );
    let auth_router = router.clone();
    let auth_task =
        tokio::spawn(async move { auth_router.dispatch(auth_command, auth_request).await });

    let error = timeout(Duration::from_millis(100), auth_task)
        .await
        .expect("provider auth status should not wait for the app lock")
        .expect("auth task should join")
        .expect_err("unsupported provider should be rejected");
    drop(app_guard);

    match error {
        DaemonError::LocalTransport { operation, message } => {
            assert_eq!(operation, "validate account profile");
            assert!(message.contains("unsupported-provider"));
        }
        error => panic!("unexpected error: {error}"),
    }
}

#[tokio::test]
async fn ended_session_retires_runtime_projections_and_remains_readable() {
    let worktree = crate::test_support::TestWorktree::new("ended-session-projections");
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap(),
    ));
    let router = CommandRouter::with_interactive_capacity(app, 1);
    let request = LocalDaemonRequest::CreateSession(worktree.session_request());
    let response = router
        .dispatch(
            KernelCommand::from_local_request("create-retired", None, None, &request),
            request,
        )
        .await
        .unwrap();
    let LocalDaemonResponse::SessionCreated { session, .. } = response else {
        panic!("session response");
    };
    let session_id = session.id().to_string();
    let request = LocalDaemonRequest::EndSession(EndSessionRequest {
        session_id: session_id.clone(),
    });
    router
        .dispatch(
            KernelCommand::from_local_request("end-retired", None, None, &request),
            request,
        )
        .await
        .unwrap();
    let request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    let response = router
        .dispatch(
            KernelCommand::from_local_request("health-retired", None, None, &request),
            request,
        )
        .await
        .unwrap();
    let LocalDaemonResponse::DaemonHealth { projection } = response else {
        panic!("health response");
    };
    assert!(
        projection.projection_invariants.mismatches.is_empty(),
        "normal end created invariant drift"
    );
    assert_eq!(projection.agent_runtime_projection.projected_agents, 0);
    assert_eq!(projection.session_projection.projected_sessions, 0);
    assert!(!router.session_runtime.has_lane(&session_id).await);
    let request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest { session_id });
    let response = router
        .dispatch(
            KernelCommand::from_local_request("read-retired", None, None, &request),
            request,
        )
        .await
        .unwrap();
    let LocalDaemonResponse::SessionState { session, .. } = response else {
        panic!("historical session response");
    };
    assert_eq!(session.status(), crate::session::SessionStatus::Ended);
}

#[tokio::test]
async fn daemon_health_bounds_corruption_and_reuses_a_published_snapshot() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap(),
    ));
    let router = CommandRouter::with_interactive_capacity(app, 1);
    for index in 0..5_000 {
        let id = format!("damaged-session-{index}");
        let mut session = crate::session::RuntimeSession::new(
            &id,
            crate::session::ProjectId::test(),
            None,
            "workspace",
            "worktree",
            "machine",
            "kernel",
        );
        session.set_agents(
            (0..2)
                .map(|agent| {
                    crate::agent::AgentInstance::new(
                        format!("missing-{index}-{agent}"),
                        format!("agent-{agent}"),
                        &id,
                        None,
                        "codex",
                        None,
                        None,
                        None,
                        crate::agent::GridPosition::new(0, 0, 1, 1),
                    )
                })
                .collect(),
        );
        router.session_projection.update(session);
    }
    let request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    let response = router
        .dispatch(
            KernelCommand::from_local_request("health-corruption", None, None, &request),
            request,
        )
        .await
        .unwrap();
    assert!(serde_json::to_vec(&response).unwrap().len() < 64 * 1024);
    let LocalDaemonResponse::DaemonHealth { projection } = response else {
        panic!("health response");
    };
    assert_eq!(projection.projection_invariants.checked_sessions, 5_000);
    assert_eq!(projection.projection_invariants.mismatch_count, 10_000);
    assert_eq!(projection.projection_invariants.mismatches.len(), 16);
    // Repeated reads use the already-published diagnostic sample.
    let request = LocalDaemonRequest::GetDaemonHealth(GetDaemonHealthRequest);
    let second = router
        .dispatch(
            KernelCommand::from_local_request("health-cached", None, None, &request),
            request,
        )
        .await
        .unwrap();
    let LocalDaemonResponse::DaemonHealth { projection: second } = second else {
        panic!("health response");
    };
    assert_eq!(
        second.metadata.generated_at_ms,
        projection.metadata.generated_at_ms
    );
}

#[tokio::test]
async fn ended_session_archive_supports_reattach_project_restore_and_delete() {
    let worktree = crate::test_support::TestWorktree::new("ended-session-archive");
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap(),
    ));
    let router = CommandRouter::with_interactive_capacity(app.clone(), 1);
    let request = LocalDaemonRequest::CreateSession(worktree.session_request());
    let response = router
        .dispatch(
            KernelCommand::from_local_request("archive-create", None, None, &request),
            request,
        )
        .await
        .unwrap();
    let LocalDaemonResponse::SessionCreated { session, .. } = response else {
        panic!("session response");
    };
    let session_id = session.id().to_owned();
    let project_id = session.project_id().to_owned();
    for index in 0..2 {
        let request = LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: session_id.clone(),
        });
        router
            .dispatch(
                KernelCommand::from_local_request(
                    format!("archive-end-{index}"),
                    None,
                    None,
                    &request,
                ),
                request,
            )
            .await
            .unwrap();
        assert!(
            app.lock().await.sessions().list_all_sessions().is_empty(),
            "ended sessions must leave the runtime store"
        );
        let request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
            session_id: session_id.clone(),
        });
        let response = router
            .dispatch(
                KernelCommand::from_local_request(
                    format!("archive-read-{index}"),
                    None,
                    None,
                    &request,
                ),
                request,
            )
            .await
            .unwrap();
        let LocalDaemonResponse::SessionState { session, .. } = response else {
            panic!("historical response");
        };
        assert_eq!(session.status(), crate::session::SessionStatus::Ended);
        if index == 0 {
            let request = LocalDaemonRequest::RestoreProject(crate::local::RestoreProjectRequest {
                project_id: project_id.clone(),
            });
            router
                .dispatch(
                    KernelCommand::from_local_request("archive-restore", None, None, &request),
                    request,
                )
                .await
                .unwrap();
            let request = LocalDaemonRequest::AttachToSession(AttachToSessionRequest {
                session_id: session_id.clone(),
                client_id: "archive-client".into(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            });
            router
                .dispatch(
                    KernelCommand::from_local_request("archive-attach", None, None, &request),
                    request,
                )
                .await
                .unwrap();
            assert_eq!(app.lock().await.sessions().list_sessions().len(), 1);
        }
    }
    let request = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
        session_ref: session_id.clone(),
        workspace_id: None,
    });
    router
        .dispatch(
            KernelCommand::from_local_request("archive-delete", None, None, &request),
            request,
        )
        .await
        .unwrap();
    let request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest { session_id });
    assert!(router
        .dispatch(
            KernelCommand::from_local_request("archive-deleted-read", None, None, &request),
            request
        )
        .await
        .is_err());
}
