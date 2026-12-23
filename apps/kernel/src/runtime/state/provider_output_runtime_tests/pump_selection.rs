use super::*;
#[tokio::test]
async fn a_spawn_failure_keeps_another_agents_running_pointer_without_resuming_it() {
    let worktree = crate::test_support::TestWorktree::new("pump-selection-spawn-failure-pointer");
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, target) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let other = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("other"),
        )
        .expect("other agent should spawn");
    let session_id = session.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let other_run = runtime
        .owned
        .start_provider_launch(
            crate::provider::LaunchProviderRequest::new(
                &session_id,
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(other.id()),
        )
        .expect("other agent launches")
        .run;
    runtime
        .owned
        .provider_store
        .mark_run_running(other_run.id())
        .expect("other run is running");
    let predicted = format!(
        "provider-run-{}",
        runtime
            .owned
            .provider_store
            .list_runs()
            .iter()
            .filter_map(|run| run.id().strip_prefix("provider-run-")?.parse::<u64>().ok())
            .max()
            .unwrap_or(0)
            + 1
    );
    let _spawn_failure = crate::provider::ProviderLifecycleFailureInjection::install(
        &predicted,
        crate::provider::ProviderLifecycleFailureStage::Spawn,
    );
    let error = runtime
        .start_provider_launch_with_grant(
            crate::local::LaunchProviderRunRequest {
                session_id: session_id.clone(),
                agent_id: Some(target.id().to_string()),
                adapter_key: "dev-stub".into(),
                provider: "dev-stub".into(),
                account_profile: "default".into(),
                model: "default".into(),
                variant: None,
                structured_endpoint: None,
                provider_session_id: None,
                native_tui: false,
                native_server_password: None,
                native_checkpoint_binding: None,
            },
            "local".to_string(),
            None,
        )
        .await
        .err()
        .expect("the injected spawn failure must surface");
    assert!(
        matches!(&error, DaemonError::PtySpawn { provider_run_id, .. } if *provider_run_id == predicted),
        "{error:?}"
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(&predicted)
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended
    );
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap()
            .active_provider_run_id(),
        Some(other_run.id()),
        "the other agent's pointer must be restored"
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(other_run.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Running,
        "the other agent's run must not be resumed or stopped"
    );
}

/// Review P1 on #1854: a launch whose handshake failed still holds the Room, and the Room's
/// previous run is another agent's parked process. A third agent's launch takes the Room over
/// before the failed launch's cleanup hands the Room back: the new launch keeps the Room, its
/// process stays alive and its handshake completes, and the parked process stays parked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_launch_that_takes_the_room_during_a_failed_launchs_cleanup_keeps_it() {
    let worktree = crate::test_support::TestWorktree::new("pump-selection-hand-back-takeover");
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, parked_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let failed_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("failed"),
        )
        .expect("failed agent should spawn");
    let newer_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("newer"),
        )
        .expect("newer agent should spawn");
    let session_id = session.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let launch = |agent: &str| {
        crate::provider::LaunchProviderRequest::new(
            &session_id,
            "dev-stub",
            "dev-stub",
            "default",
            "default",
        )
        .with_agent_id(agent)
    };
    let state_of = |run: &str| runtime.owned.provider_store.get_run(run).unwrap().state();
    let active_run = || {
        runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap()
            .active_provider_run_id()
            .map(str::to_owned)
    };
    // The Room's previous run: the first agent's process, parked.
    let parked = runtime
        .owned
        .start_provider_launch(launch(parked_agent.id()))
        .expect("first agent launches")
        .run;
    runtime
        .owned
        .provider_store
        .mark_run_running(parked.id())
        .unwrap();
    runtime
        .owned
        .provider_store
        .park_run_provider_only(&session_id, parked.id())
        .unwrap();
    let failed = runtime
        .owned
        .start_provider_launch(launch(failed_agent.id()))
        .expect("failed agent launches");
    assert_eq!(failed.previous_active_run_id.as_deref(), Some(parked.id()));
    let (mut hand_back_pause, reached) =
        super::super::provider_launch_failure_runtime::pause_hand_back_for_test(
            session_id.clone(),
            failed.run.id().to_owned(),
        );
    let cleanup = {
        let runtime = runtime.clone();
        tokio::spawn(async move {
            runtime
                .fail_provider_launch(
                    &failed,
                    &DaemonError::LocalTransport {
                        operation: "provider launch",
                        message: "handshake failed".into(),
                    },
                )
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), reached)
        .await
        .expect("timed out waiting for cleanup to reach hand-back of the Room")
        .expect("the cleanup reaches its hand-back of the Room");
    // Another agent's launch takes the Room over meanwhile.
    let ProviderLaunchStartOutcome::Started(newer, _) = runtime
        .start_provider_launch_with_grant(
            crate::local::LaunchProviderRunRequest {
                session_id: session_id.clone(),
                agent_id: Some(newer_agent.id().to_string()),
                adapter_key: "dev-stub".into(),
                provider: "dev-stub".into(),
                account_profile: "default".into(),
                model: "default".into(),
                variant: None,
                structured_endpoint: None,
                provider_session_id: None,
                native_tui: false,
                native_server_password: None,
                native_checkpoint_binding: None,
            },
            "local".to_string(),
            None,
        )
        .await
        .expect("the newer agent launches")
    else {
        panic!("the newer agent needs a new process");
    };
    assert_eq!(active_run().as_deref(), Some(newer.run.id()));
    hand_back_pause.release();
    tokio::time::timeout(Duration::from_secs(5), cleanup)
        .await
        .expect("timed out waiting for failed launch cleanup")
        .unwrap();

    assert_eq!(
        state_of(newer.run.id()),
        crate::provider::ProviderRunState::Starting,
        "the failed launch's cleanup leaves the new launch starting"
    );
    assert_eq!(
        active_run().as_deref(),
        Some(newer.run.id()),
        "the new launch keeps the Room"
    );
    assert_eq!(
        state_of(parked.id()),
        crate::provider::ProviderRunState::Parked,
        "the Room is not handed back to the parked process"
    );
    let (run, credentials) = (newer.run.clone(), newer.provider_credential_env.clone());
    let spawn_gate = runtime.owned.provider_store.spawn_gate();
    let binding = tokio::task::spawn_blocking(move || {
        crate::provider::ProviderProcessService::initialize_runtime_binding_with_credentials(
            &run,
            &credentials,
            &spawn_gate,
        )
    })
    .await
    .unwrap()
    .expect("the new launch's handshake answers");
    runtime.finish_provider_launch(&newer, binding).await;
    assert_eq!(
        state_of(newer.run.id()),
        crate::provider::ProviderRunState::Running,
        "the new launch's handshake completes"
    );
}

/// Review P2 on #1854: a launch whose handshake failed still holds the Room, and the Room's
/// previous run is another agent's parked process. That agent is removed after the cleanup checked
/// the parked run and before it hands the Room back: the removal ends the run while the Room still
/// names the failed launch, and the hand-back then leaves the Room with no run, not the ended one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_predecessor_removed_during_a_failed_launchs_cleanup_does_not_get_the_room() {
    let worktree = crate::test_support::TestWorktree::new("pump-selection-hand-back-removed");
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let parked_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("parked"),
        )
        .expect("parked agent should spawn");
    let failed_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("failed"),
        )
        .expect("failed agent should spawn");
    let session_id = session.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let launch = |agent: &str| {
        crate::provider::LaunchProviderRequest::new(
            &session_id,
            "dev-stub",
            "dev-stub",
            "default",
            "default",
        )
        .with_agent_id(agent)
    };
    let active_run = || {
        runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap()
            .active_provider_run_id()
            .map(str::to_owned)
    };
    let parked = runtime
        .owned
        .start_provider_launch(launch(parked_agent.id()))
        .expect("parked agent launches")
        .run;
    runtime
        .owned
        .provider_store
        .mark_run_running(parked.id())
        .unwrap();
    runtime
        .owned
        .provider_store
        .park_run_provider_only(&session_id, parked.id())
        .unwrap();
    let failed = runtime
        .owned
        .start_provider_launch(launch(failed_agent.id()))
        .expect("failed agent launches");
    assert_eq!(failed.previous_active_run_id.as_deref(), Some(parked.id()));
    let (mut hand_back_pause, reached) =
        super::super::provider_launch_failure_runtime::pause_hand_back_for_test(
            session_id.clone(),
            failed.run.id().to_owned(),
        );
    let cleanup = {
        let runtime = runtime.clone();
        tokio::spawn(async move {
            runtime
                .fail_provider_launch(
                    &failed,
                    &DaemonError::LocalTransport {
                        operation: "provider launch",
                        message: "handshake failed".into(),
                    },
                )
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), reached)
        .await
        .expect("timed out waiting for cleanup to reach hand-back of the Room")
        .expect("the cleanup reaches its hand-back of the Room");
    runtime
        .destroy_agent(parked_agent.id(), crate::session::DEFAULT_LOCAL_USER_ID)
        .await
        .expect("the parked agent is removed");
    hand_back_pause.release();
    tokio::time::timeout(Duration::from_secs(5), cleanup)
        .await
        .expect("timed out waiting for failed launch cleanup")
        .unwrap();

    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(parked.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Ended,
        "the removed agent's run ended"
    );
    assert_eq!(
        active_run(),
        None,
        "the Room does not point at the removed agent's ended run"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_leased_run_ended_during_a_failed_launchs_cleanup_cases() {
    // Review P2 on #1854: as above, with a leased agent's projected run as the Room's previous run.
    // The cleanup hands the Room back while the removal has marked the run ended but not yet published
    // it; the removal then publishes the end and lets go of the Room, so no ended run keeps it.
    {
        eprintln!(
        "case: a_leased_predecessor_removed_during_a_failed_launchs_cleanup_does_not_get_the_room"
    );
        a_leased_run_ended_during_a_failed_launchs_cleanup(
            "pump-selection-hand-back-leased",
            |runtime, _, agent| {
                runtime
                    .owned
                    .destroy_agent(agent.id(), crate::session::DEFAULT_LOCAL_USER_ID)
                    .map(drop)
            },
        )
        .await;
        // Review P2 on #1854 (r10): the same with the leased agent moved home. The move's commit ends the
        // projected run while a failed launch's cleanup holds the Room, and that cleanup hands the Room back
        // before the end is published.
    }
    {
        eprintln!("case: a_leased_predecessor_moved_home_during_a_failed_launchs_cleanup_does_not_get_the_room");
        a_leased_run_ended_during_a_failed_launchs_cleanup(
            "pump-selection-hand-back-move-home",
            |runtime, session_id, agent| {
                runtime
                    .owned
                    .retire_agent_move_provider_projection(session_id, agent)
                    .map(drop)
            },
        )
        .await;
    }
}

/// A leased agent's projected run holds the Room; a local launch fails, and its cleanup has
/// checked that run as the Room's previous run when `end` ends it. `end` pauses after marking the
/// run ended, before publishing that end; the cleanup then hands the Room back to the run.
async fn a_leased_run_ended_during_a_failed_launchs_cleanup(
    name: &str,
    end: fn(&KernelRuntimeState, &str, &crate::agent::AgentInstance) -> Result<(), DaemonError>,
) {
    let worktree = crate::test_support::TestWorktree::new(name);
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, leased_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let failed_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("failed"),
        )
        .expect("failed agent should spawn");
    let leased_worker_agent_id = format!("leased-{name}");
    let worker_run_id = format!("worker-run-{name}");
    let leased_run_id =
        crate::provider::projected_leased_provider_run_id(&leased_worker_agent_id, &worker_run_id);
    app.agents
        .bind_remote_execution(
            leased_agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker-kernel-1".to_string(),
                worker_machine_id: "worker-machine-1".to_string(),
                execution_lease_id: format!("lease-{name}"),
                leased_agent_id: leased_worker_agent_id.clone(),
                active_worker_provider_run_id: Some(worker_run_id.clone()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .expect("leased agent should bind");
    let leased_agent = app.agents.get_agent(leased_agent.id()).unwrap();
    let mut worker_run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
        &worker_run_id,
        "worker-session-1".to_string(),
        Some(leased_worker_agent_id),
        "dev-stub".to_string(),
    );
    worker_run.mark_running();
    app.update_provider_run_projection(worker_run.projected_for_home_agent_with_id(
        &leased_run_id,
        session.id(),
        leased_agent.id(),
    ));
    app.sessions
        .set_active_provider_run(session.id(), Some(leased_run_id.clone()))
        .expect("the leased run holds the Room");
    let session_id = session.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let active_run = || {
        runtime
            .owned
            .session_store
            .get_session(&session_id)
            .unwrap()
            .active_provider_run_id()
            .map(str::to_owned)
    };
    let failed = runtime
        .owned
        .start_provider_launch(
            crate::provider::LaunchProviderRequest::new(
                &session_id,
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(failed_agent.id()),
        )
        .expect("failed agent launches");
    assert_eq!(
        failed.previous_active_run_id.as_deref(),
        Some(leased_run_id.as_str())
    );
    let (mut hand_back_pause, reached) =
        super::super::provider_launch_failure_runtime::pause_hand_back_for_test(
            session_id.clone(),
            failed.run.id().to_owned(),
        );
    let cleanup = {
        let runtime = runtime.clone();
        tokio::spawn(async move {
            runtime
                .fail_provider_launch(
                    &failed,
                    &DaemonError::LocalTransport {
                        operation: "provider launch",
                        message: "handshake failed".into(),
                    },
                )
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), reached)
        .await
        .expect("timed out waiting for cleanup to reach hand-back of the Room")
        .expect("the cleanup reaches its hand-back of the Room");
    // The end stops after marking the leased run ended, before publishing it.
    let (mut removal_pause, removal_reached) =
        super::super::provider_focus_owned_state::pause_projected_run_end_for_test(
            leased_run_id.clone(),
        );
    let mut removal = {
        let runtime = runtime.clone();
        let session_id = session_id.clone();
        tokio::task::spawn_blocking(move || end(&runtime, &session_id, &leased_agent))
    };
    tokio::select! {
        reached = tokio::time::timeout(Duration::from_secs(5), removal_reached) => {
            reached
                .expect("timed out waiting for leased run end to reach pause")
                .expect("the end reaches the leased run");
        }
        finished = &mut removal => {
            panic!(
                "the leased run end exited before reaching the pause: {:?}",
                finished.expect("removal task panicked")
            );
        }
    }
    hand_back_pause.release();
    tokio::time::timeout(Duration::from_secs(5), cleanup)
        .await
        .expect("timed out waiting for failed launch cleanup")
        .unwrap();
    assert_eq!(
        active_run().as_deref(),
        Some(leased_run_id.as_str()),
        "the cleanup handed the Room back to the leased run, still published as running"
    );
    removal_pause.release();
    tokio::time::timeout(Duration::from_secs(5), removal)
        .await
        .expect("timed out waiting for leased run end to complete")
        .unwrap()
        .expect("the leased run is ended");

    assert_eq!(
        runtime
            .owned
            .provider_run_projection
            .get(&leased_run_id)
            .map(|run| run.state()),
        Some(crate::provider::ProviderRunState::Ended),
        "the leased run ended"
    );
    assert_eq!(
        active_run(),
        None,
        "the Room does not point at the leased agent's ended run"
    );
}

#[tokio::test]
async fn owned_prompt_mirror_refreshes_projected_external_active_prompt() {
    let worktree = crate::test_support::TestWorktree::new("pump-selection-external-mirror");
    let mut app =
        DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let external_prompt = crate::session::PromptQueueItem::external_observed_running(
        "codex",
        "thread-owned",
        "user-1",
        agent_id.clone(),
        "external owned projection prompt",
    );

    {
        let mut app = app.lock().await;
        app.prompt_owner_sync_external_active_prompt(&session_id, &agent_id, Some(external_prompt))
            .expect("external prompt owner sync should refresh projections");
    }

    let projected = runtime
        .owned
        .session_projection
        .get(&session_id)
        .expect("session projection should refresh");
    assert_eq!(projected.agents().len(), 1);
    let active_prompt = projected
        .active_prompt_for_agent(&agent_id)
        .expect("external active prompt should project");
    assert_eq!(
        active_prompt.prompt_origin(),
        crate::session::PromptOrigin::External
    );
    assert_eq!(active_prompt.prompt(), "external owned projection prompt");
}

#[tokio::test]
async fn provider_output_pump_ignores_projected_remote_active_run() {
    let worktree = crate::test_support::TestWorktree::new("pump-selection-remote-run");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, _) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    app.sessions
        .set_active_provider_run(
            session.id(),
            Some("remote-projected-provider-run-1".to_string()),
        )
        .expect("active provider run should be recorded");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let session_state = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should exist");
    let provider_run_ids = provider_run_ids_for_owned_output_pump(&runtime.owned, &session_state);

    assert!(
        provider_run_ids.is_empty(),
        "projected remote provider runs are drained through remote projection, not local PTY output"
    );
}

#[tokio::test]
async fn mp08_mp10_mp11_focus_home_preserves_worker_owned_run() {
    let worktree = crate::test_support::TestWorktree::new("focus-home-worker-projection");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, home_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let worker_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(crate::agent::CreateAgentRequest::new(
            session.id(),
            "dev-stub",
        ))
        .unwrap();
    let mut worker_run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
        "worker-run-1",
        "worker-session-1".into(),
        Some("leased-agent-1".into()),
        "dev-stub".into(),
    );
    worker_run.mark_running();
    let projected = worker_run.projected_for_home_agent_with_id(
        "leased:leased-agent-1:worker-run-1",
        session.id(),
        worker_agent.id(),
    );
    app.update_provider_run_projection(projected.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(projected.id().into()))
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .sync_active_provider_run_for_agent(session.id(), home_agent.id())
        .expect("home focus must not park a run owned by the worker");
    assert_eq!(
        runtime.owned.provider_run_projection.get(projected.id()),
        Some(projected)
    );
    assert!(runtime.owned.provider_store.list_runs().is_empty());
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(session.id())
            .unwrap()
            .active_provider_run_id(),
        None
    );
}

#[tokio::test]
async fn provider_output_pump_treats_unregistered_starting_pty_as_launch_in_progress() {
    let worktree = crate::test_support::TestWorktree::new("pump-selection-starting-pty");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let started = runtime
        .owned
        .start_provider_launch(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider launch should enter starting state");

    let records = runtime
        .pump_owned_provider_output(session.id(), started.run.id(), Vec::new(), false)
        .await
        .expect("a detached launch may be pumped before its PTY is registered");

    assert!(records.is_empty());
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(started.run.id())
            .expect("starting provider run should remain available")
            .state(),
        crate::provider::ProviderRunState::Starting,
    );
}

#[tokio::test]
async fn idle_focus_sync_preserves_downstream_provider_launch_in_progress() {
    let worktree = crate::test_support::TestWorktree::new("pump-selection-focus-sync");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, focused_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let downstream_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("downstream"),
        )
        .expect("downstream agent should spawn");
    crate::app::KernelSessionService::new(&mut app)
        .focus_agent(session.id(), focused_agent.id())
        .expect("first agent should remain the explicit focus target");
    let focused_run = app
        .providers
        .launch_run_detached(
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
        .providers
        .park_run_provider_only(session.id(), focused_run.id())
        .expect("focused provider should park")
        .into_run();
    app.sessions
        .set_active_provider_run(session.id(), None)
        .expect("parked provider should no longer be active");
    app.update_provider_run_projection(parked_focused_run);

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

    assert!(
        runtime
            .owned
            .should_defer_provider_run_sync_for_focus_change(session.id(), focused_agent.id())
            .expect("focus deferral should resolve"),
        "focus changes must not retire a provider launch in progress",
    );

    runtime
        .owned
        .sync_focused_provider_run_if_idle(session.id())
        .expect("idle focus sync should not disrupt launch handoff");

    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(downstream_run.id())
            .expect("downstream run should remain available")
            .state(),
        crate::provider::ProviderRunState::Starting,
        "stale focus reconciliation must not terminate a downstream launch in progress",
    );
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(session.id())
            .expect("session should remain available")
            .active_provider_run_id(),
        Some(downstream_run.id()),
        "the downstream launch must remain the session's active provider",
    );
}

#[tokio::test]
async fn local_provider_launch_preserves_and_restores_projected_remote_predecessor() {
    let worktree = crate::test_support::TestWorktree::new("pump-selection-remote-predecessor");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, remote_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let local_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                .with_alias("local-popup"),
        )
        .expect("local agent should spawn");
    app.agents
        .bind_remote_execution(
            remote_agent.id(),
            crate::agent::RemoteAgentBinding {
                worker_kernel_id: "worker-kernel-1".to_string(),
                worker_machine_id: "worker-machine-1".to_string(),
                execution_lease_id: "lease-1".to_string(),
                leased_agent_id: "leased-agent-1".to_string(),
                active_worker_provider_run_id: Some("worker-run-1".to_string()),
                relay_url: None,
                relay_token: None,
                relay_peer_protocol_version: Some(
                    crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                ),
                worker_worktree_id: None,
            },
        )
        .expect("remote agent should bind");
    let projected_run_id = "leased:leased-agent-1:worker-run-1";
    let mut projected_run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
        "worker-run-1",
        "worker-session-1".to_string(),
        Some("leased-agent-1".to_string()),
        "dev-stub".to_string(),
    );
    projected_run.mark_running();
    let projected_run = projected_run.projected_for_home_agent_with_id(
        projected_run_id,
        session.id(),
        remote_agent.id(),
    );
    app.update_provider_run_projection(projected_run.clone());
    app.sessions
        .set_active_provider_run(session.id(), Some(projected_run_id.to_string()))
        .expect("projected remote run should be active");

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let started = runtime
        .owned
        .start_provider_launch(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "popup-model",
            )
            .with_agent_id(local_agent.id()),
        )
        .expect("local provider should launch beside a projected remote run");

    assert_eq!(
        started.previous_active_run_id.as_deref(),
        Some(projected_run_id)
    );
    assert_eq!(started.run.agent_instance_id(), Some(local_agent.id()));
    assert_eq!(
        runtime.owned.provider_run_projection.get(projected_run_id),
        Some(projected_run.clone()),
        "launching locally must not mutate the worker-owned projection"
    );

    let failed = runtime
        .owned
        .provider_store
        .terminate_run_provider_only(session.id(), started.run.id())
        .expect("simulated failed launch should terminate");
    runtime
        .owned
        .clear_active_provider_run_session_pointer(session.id(), failed.run().id())
        .expect("failed local launch should clear its pointer");
    let restored = runtime
        .owned
        .resume_provider_run_for_session(session.id(), projected_run_id)
        .expect("rollback should restore the projected remote predecessor");

    assert_eq!(restored, projected_run);
    assert_eq!(
        runtime
            .owned
            .session_store
            .get_session(session.id())
            .expect("session should remain available")
            .active_provider_run_id(),
        Some(projected_run_id)
    );
}

#[tokio::test]
async fn provider_switch_does_not_park_runs_with_active_prompts() {
    let worktree = crate::test_support::TestWorktree::new("pump-selection-provider-switch");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, first_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-1",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let second_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "codex").with_alias("second"),
        )
        .expect("second agent should spawn");
    let idle_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "codex").with_alias("idle"),
        )
        .expect("idle agent should spawn");

    let first_run = app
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
        .expect("first provider should launch");
    app.update_provider_run_projection(first_run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(first_agent.id()),
        "first prompt\n",
        Vec::new(),
    )
    .expect("first prompt should start");

    let second_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(second_agent.id()),
        )
        .expect("second provider should launch");
    app.update_provider_run_projection(second_run.clone());

    assert_eq!(
        app.providers
            .get_run(first_run.id())
            .expect("first run should exist")
            .state(),
        crate::provider::ProviderRunState::Running,
        "launching another provider must not park a run that owns an active prompt",
    );

    // MP-08/MP-10: another agent can repoint the session before this turn binds.
    let first_prompt = app
        .prompt_owner_active_prompt_for_agent(session.id(), first_agent.id())
        .expect("first agent prompt should resolve")
        .expect("first agent should have active work");
    app.mark_active_prompt_delivery(
        session.id(),
        first_agent.id(),
        first_prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Dispatching,
        None,
        None,
    )
    .expect("fixture should model an unbound in-flight turn");
    assert_eq!(
        app.sessions
            .get_session(session.id())
            .unwrap()
            .active_provider_run_id(),
        Some(second_run.id())
    );
    assert!(
        app.provider_run_has_prompt_work(session.id(), &first_run)
            .unwrap(),
        "session focus on another run must not make an unbound agent turn idle"
    );
    let app = Arc::new(Mutex::new(app));
    let state = owned_runtime_state(&app).await;
    assert!(
        state
            .owned
            .provider_run_has_prompt_work(session.id(), &first_run)
            .unwrap(),
        "kernel-owned lifecycle guard must protect the same unbound turn"
    );
    let mut app = app.lock().await;

    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(second_agent.id()),
        "second prompt\n",
        Vec::new(),
    )
    .expect("second prompt should start");
    crate::app::KernelSessionService::new(&mut app)
        .focus_agent(session.id(), idle_agent.id())
        .expect("idle agent focus should succeed");

    assert_eq!(
        app.providers
            .get_run(second_run.id())
            .expect("second run should exist")
            .state(),
        crate::provider::ProviderRunState::Running,
        "focusing an idle agent while multiple prompts are active must not park active work",
    );
    assert_eq!(
        app.sessions
            .get_session(session.id())
            .expect("session should exist")
            .active_provider_run_id(),
        Some(second_run.id()),
        "ambiguous multi-agent prompt work should keep the active provider pointer stable",
    );
}

#[tokio::test]
async fn provider_output_pump_includes_unfocused_active_prompt_runs() {
    let worktree = crate::test_support::TestWorktree::new("pump-selection-unfocused");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, first_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-output-pump",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let second_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "codex").with_alias("second"),
        )
        .expect("second agent should spawn");
    let idle_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "codex").with_alias("idle"),
        )
        .expect("idle agent should spawn");

    let first_run = app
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
        .expect("first provider should launch");
    app.update_provider_run_projection(first_run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(first_agent.id()),
        "first prompt\n",
        Vec::new(),
    )
    .expect("first prompt should start");

    let second_run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(second_agent.id()),
        )
        .expect("second provider should launch");
    app.update_provider_run_projection(second_run.clone());
    app.submit_prompt(
        session.id(),
        attachment.id(),
        Some(second_agent.id()),
        "second prompt\n",
        Vec::new(),
    )
    .expect("second prompt should start");

    let stale_idle_run = app
        .providers
        .start_run_provider_only(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(idle_agent.id()),
        )
        .expect("stale idle provider should start without becoming active")
        .into_run();
    app.update_provider_run_projection(stale_idle_run.clone());

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let session_state = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should exist");
    let provider_run_ids = provider_run_ids_for_owned_output_pump(&runtime.owned, &session_state);

    assert!(
        provider_run_ids.contains(first_run.id()),
        "output pump must keep draining an unfocused agent with active prompt"
    );
    assert!(
        provider_run_ids.contains(second_run.id()),
        "output pump must include the focused active prompt run"
    );
    assert!(
        !provider_run_ids.contains(stale_idle_run.id()),
        "stale Chariox runs without active prompts must not be pumped as background runs"
    );
}

#[tokio::test]
async fn provider_output_pump_includes_runs_with_pending_git_snapshots() {
    let worktree = crate::test_support::TestWorktree::new("pump-selection-git-snapshot");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests())
        .expect("daemon bootstrap should succeed");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");

    let provider_run = app
        .providers
        .start_run_provider_only(
            crate::provider::LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "claude-code",
                "default",
                "sonnet",
            )
            .with_agent_id(agent.id()),
        )
        .expect("provider should start without becoming active")
        .into_run();
    app.update_provider_run_projection(provider_run.clone());

    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    runtime
        .owned
        .git_turn_snapshots
        .insert(crate::git_observer::GitTurnSnapshot {
            session_id: session.id().to_string(),
            agent_id: agent.id().to_string(),
            provider: "dev-stub".to_string(),
            model: "sonnet".to_string(),
            provider_run_id: provider_run.id().to_string(),
            provider_session_id: None,
            prompt_id: "prompt-1".to_string(),
            turn_id: "prompt-1".to_string(),
            source_attachment_id: Some("attachment-1".to_string()),
            prompt_origin: Some(crate::session::PromptOrigin::Chariox),
            external_provider: None,
            external_provider_session_id: None,
            external_provider_turn_id: None,
            started_at_ms: None,
            machine_id: None,
            prompt_summary: "test prompt".to_string(),
            repo_root: "/tmp/repo".to_string(),
            worktree_path: "/tmp/repo".to_string(),
            branch: Some("main".to_string()),
            head_sha: Some("head".to_string()),
            upstream_ref: None,
            ahead_count: None,
            status_fingerprint: String::new(),
            is_dirty: false,
            workspace_live_sync_tracked: true,
            workspace_live_sync_file_snapshots: Default::default(),
        });

    let session_state = runtime
        .owned
        .session_store
        .get_session(session.id())
        .expect("session should exist");
    let provider_run_ids = provider_run_ids_for_owned_output_pump(&runtime.owned, &session_state);

    assert!(
        provider_run_ids.contains(provider_run.id()),
        "output pump must drain runs that still have pending git/WLS snapshots"
    );
}

// MP-08 / MP-10 / MP-11: the removed app reader also owned idle headless mailboxes.
#[tokio::test]
async fn idle_headless_mailbox_remains_selected_by_the_runtime_owner() {
    let worktree = crate::test_support::TestWorktree::new("pump-idle-headless");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "claude",
        "claude-headless",
        "default",
        "haiku",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "idle-headless",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "idle-headless".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: None,
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run.clone());
    app.update_provider_run_projection(run.clone());
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let stored = runtime
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(
        provider_run_ids_for_owned_output_pump(&runtime.owned, &stored).contains(run.id()),
        "idle headless hooks lost their sole mailbox reader"
    );
}

#[tokio::test]
async fn attach_reuses_the_target_agents_identical_starting_run() {
    let worktree = crate::test_support::TestWorktree::new("launch-target-starting");
    let mut app = DaemonApp::bootstrap(crate::config::DaemonConfig::for_tests()).unwrap();
    let (session, target) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .unwrap();
    let other = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            crate::agent::CreateAgentRequest::new(session.id(), "dev-stub").with_alias("other"),
        )
        .unwrap();
    let app = Arc::new(Mutex::new(app));
    let runtime = owned_runtime_state(&app).await;
    let request = |agent: &str| {
        crate::provider::LaunchProviderRequest::new(
            session.id(),
            "dev-stub",
            "dev-stub",
            "default",
            "default",
        )
        .with_agent_id(agent)
    };
    let original = runtime
        .owned
        .start_provider_launch(request(target.id()))
        .unwrap();
    let unrelated = runtime
        .owned
        .start_provider_launch(request(other.id()))
        .unwrap();
    let control_keys = crate::runtime::process_resources::keys_for_session(
        session.id(),
        &runtime.owned.provider_store,
        &runtime.owned.room_terminals,
    );
    assert!(
        control_keys.iter().any(|(_, id)| id == original.run.id()),
        "command control must keep a Starting run before its process domain exists"
    );
    let reused = runtime
        .owned
        .reusable_provider_run_for_launch(&request(target.id()))
        .unwrap()
        .expect("attach must join the target's launch rather than spawn a competitor");
    assert_eq!(reused.id(), original.run.id());
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(original.run.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Starting
    );
    assert_eq!(
        runtime
            .owned
            .provider_store
            .get_run(unrelated.run.id())
            .unwrap()
            .state(),
        crate::provider::ProviderRunState::Starting
    );
    assert_eq!(runtime.owned.provider_store.list_runs().len(), 2);
    let mut different = request(target.id());
    different.model = "another-model".into();
    assert!(runtime
        .owned
        .reusable_provider_run_for_launch(&different)
        .is_err());
    runtime
        .owned
        .provider_store
        .mark_run_running(original.run.id())
        .unwrap();
    assert!(
        runtime
            .owned
            .reusable_provider_run_for_launch(&request(target.id()))
            .unwrap()
            .is_none(),
        "an intentional launch after startup must retain the ordinary replacement path"
    );
}
