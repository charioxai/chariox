// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

#[tokio::test]
async fn get_session_state_reconciles_a_stale_projection_without_app_lock_access() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    // Provider launch requires an existing working directory.
    let worktree = std::env::temp_dir().join(format!(
        "chariox-interaction-reconcile-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&worktree).expect("worktree creates");
    let worktree_path = worktree.display().to_string();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(&worktree_path, &worktree_path))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let provider_run = launch_test_provider(
        &mut app,
        &session_id,
        &agent_id,
        "dev-stub",
        "claude-code",
        "sonnet",
    );

    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    router.active_turns.start(crate::app::ActiveTurnState::new(
        session_id.clone(),
        agent_id.clone(),
        "prompt-1".to_string(),
        provider_run.id().to_string(),
    ));
    let interaction = RuntimeInteraction::new(
        "interaction-1",
        &agent_id,
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Info,
        Some("Approve file changes?".to_string()),
        "Approve file changes?",
        vec![RuntimeInteractionChoice::new(
            "allow_once",
            "Allow once",
            "allow",
            Some(RuntimeInteractionChoiceStyle::Primary),
        )],
        None,
        None,
        None,
    );
    let _resolution = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &session_id,
            interaction,
        )
        .await
        .expect("interaction should register");
    // Row 2993 refuses rolling back newer `active_interactions` on an in-place update; clear the
    // cached projection first so this regression setup still exercises stale-projection healing.
    router.session_projection.remove(&session_id);
    router.session_projection.update(session.clone());
    assert!(
        router
            .session_projection
            .get(&session_id)
            .expect("stale session projection should exist")
            .active_interactions()
            .is_empty(),
        "regression setup must replace the current projection with a stale snapshot",
    );

    let app_guard = app.lock().await;
    let state_request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
        session_id: session_id.clone(),
    });
    let state_command =
        KernelCommand::from_local_request("cmd-state-interaction", None, None, &state_request);
    let state_router = router.clone();
    let state_task =
        tokio::spawn(async move { state_router.dispatch(state_command, state_request).await });

    assert_finishes_without_app_lock(
        &state_task,
        "GetSessionState should reconcile through owned stores without app lock access",
    )
    .await;

    drop(app_guard);
    let state_response = state_task
        .await
        .expect("state task should join")
        .expect("state should resolve");
    match state_response {
        LocalDaemonResponse::SessionState {
            session,
            agent_activity,
            ..
        } => {
            assert_eq!(session.focused_agent_id(), Some(agent_id.as_str()));
            assert_eq!(session.agents().len(), 1);
            assert_eq!(session.active_interactions().len(), 1);
            let activity = agent_activity
                .get(&agent_id)
                .expect("agent activity should include focused agent");
            assert!(
                activity.busy,
                "active turn must keep focused agent working during permission popup"
            );
            assert!(
                activity.active_turn.is_some(),
                "active turn projection must survive interaction projection refresh"
            );
        }
        _ => panic!("unexpected state response"),
    }
    let _ = std::fs::remove_dir_all(worktree);
}

#[tokio::test]
async fn runtime_interaction_registration_and_resolution_wake_terminal_subscribers() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let interaction = RuntimeInteraction::new(
        "interaction-terminal-wake",
        &agent_id,
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Info,
        Some("Approve file changes?".to_string()),
        "Approve file changes?",
        vec![RuntimeInteractionChoice::new(
            "allow_once",
            "Allow once",
            "allow",
            Some(RuntimeInteractionChoiceStyle::Primary),
        )],
        None,
        None,
        None,
    );

    let before_projection_sequence = router.session_projection_change_sequence();
    let before_terminal_session_sequence = router.terminal_session_change_sequence(&session_id);
    let receiver = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &session_id,
            interaction,
        )
        .await
        .expect("interaction should register");

    assert!(
        router.session_projection_change_sequence() > before_projection_sequence,
        "runtime interaction registration should publish a projection change"
    );
    assert!(
        router.terminal_session_change_sequence(&session_id) > before_terminal_session_sequence,
        "runtime interaction registration should wake terminal subscription waiters"
    );

    let before_resolve_terminal_session_sequence =
        router.terminal_session_change_sequence(&session_id);
    router
        .runtime_state
        .resolve_runtime_interaction(&session_id, "interaction-terminal-wake", "allow_once", None)
        .await
        .expect("interaction should resolve");
    assert!(
        router.terminal_session_change_sequence(&session_id)
            > before_resolve_terminal_session_sequence,
        "runtime interaction resolution should wake terminal subscription waiters"
    );
    let resolution = receiver.await.expect("resolution should be delivered");
    assert_eq!(resolution.choice_id.as_deref(), Some("allow_once"));
    assert_eq!(resolution.reply.as_deref(), Some("allow"));
}

#[tokio::test]
async fn runtime_interaction_rejects_agent_outside_session() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (first_session, _first_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace-1", "worktree-1"))
        .expect("first session should be created");
    let (second_session, second_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace-2", "worktree-2"))
        .expect("second session should be created");
    let first_session_id = first_session.id().to_string();
    let second_agent_id = second_agent.id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let interaction = RuntimeInteraction::new(
        "interaction-cross-session",
        &second_agent_id,
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Info,
        Some("Approve file changes?".to_string()),
        "Approve file changes?",
        vec![RuntimeInteractionChoice::new(
            "allow_once",
            "Allow once",
            "allow",
            Some(RuntimeInteractionChoiceStyle::Primary),
        )],
        None,
        None,
        None,
    );

    let error = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &first_session_id,
            interaction,
        )
        .await
        .expect_err("cross-session runtime interactions should be rejected");

    assert!(matches!(
        error,
        DaemonError::AgentNotInSession {
            session_id,
            agent_id,
        } if session_id == first_session_id && agent_id == second_agent_id
    ));
    let first_snapshot = router
        .runtime_state
        .session_snapshot_projection(first_session.id(), 0)
        .expect("first session projection should resolve");
    let second_snapshot = router
        .runtime_state
        .session_snapshot_projection(second_session.id(), 0)
        .expect("second session projection should resolve");
    assert!(first_snapshot.session.active_interactions().is_empty());
    assert!(second_snapshot.session.active_interactions().is_empty());
}

#[tokio::test]
async fn subscription_snapshot_includes_runtime_interaction_projection() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "interaction-subscription",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);

    let initial = router
        .relay_watch_subscription_state(&session_id, &attachment_id, true, None, 0)
        .await;
    let initial_snapshot = match initial {
        crate::runtime_transport::WatchResult::Ok { snapshot, .. } => snapshot
            .as_ref()
            .clone()
            .expect("initial subscription should include a snapshot"),
        crate::runtime_transport::WatchResult::Unavailable(message) => {
            panic!("subscription unavailable: {message}")
        }
    };
    let initial_activity_revision = initial_snapshot.metadata.last_event_id;
    let interaction = RuntimeInteraction::new(
        "interaction-subscription-1",
        &agent_id,
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Info,
        Some("Approve file changes?".to_string()),
        "Approve file changes?",
        vec![RuntimeInteractionChoice::new(
            "allow_once",
            "Allow once",
            "allow",
            Some(RuntimeInteractionChoiceStyle::Primary),
        )],
        None,
        None,
        None,
    );
    let _resolution = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &session_id,
            interaction,
        )
        .await
        .expect("interaction should register");
    // Row 2993 refuses rolling back newer `active_interactions` on an in-place update; clear the
    // cached projection first so this regression setup still exercises stale-projection healing.
    router.session_projection.remove(&session_id);
    router
        .session_projection
        .update(initial_snapshot.session.clone());
    assert!(
        router
            .session_projection
            .get(&session_id)
            .expect("stale session projection should exist")
            .active_interactions()
            .is_empty(),
        "regression setup must replace the current projection with a stale snapshot",
    );

    let update = router
        .relay_watch_subscription_state(
            &session_id,
            &attachment_id,
            true,
            Some(initial_snapshot),
            0,
        )
        .await;
    match update {
        crate::runtime_transport::WatchResult::Ok { snapshot, .. } => {
            let snapshot = snapshot
                .as_ref()
                .as_ref()
                .expect("runtime interaction should change subscription snapshot");
            assert_eq!(
                snapshot.metadata.last_event_id,
                router.session_projection_change_sequence(),
                "subscription snapshots must carry the current monotonic activity revision",
            );
            assert!(
                snapshot.metadata.last_event_id > initial_activity_revision,
                "updated subscription snapshots must advance beyond the previous activity revision",
            );
            assert_eq!(snapshot.session.active_interactions().len(), 1);
            assert_eq!(
                snapshot.session.active_interactions()[0].id(),
                "interaction-subscription-1"
            );
            assert_eq!(
                router
                    .session_projection
                    .get(&session_id)
                    .expect("subscription reconciliation should republish the session")
                    .active_interactions()[0]
                    .id(),
                "interaction-subscription-1",
                "subscription reconciliation must heal a stale shared projection",
            );
        }
        crate::runtime_transport::WatchResult::Unavailable(message) => {
            panic!("subscription unavailable: {message}")
        }
    }
}

fn native_interaction_subscription_app(
    client_id: &str,
) -> (Arc<Mutex<DaemonApp>>, String, String, String) {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            client_id,
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "dev-stub",
        "claude-code",
        "default",
        "sonnet",
    )
    .with_agent_id(agent.id());
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-native-test",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::Managed,
            process_label: "native-interaction-test".into(),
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
    app.providers.write().insert_run_for_test(run);
    (
        Arc::new(Mutex::new(app)),
        session.id().to_string(),
        agent.id().to_string(),
        attachment.id().to_string(),
    )
}

fn native_interaction_subscription_routers(
    client_id: &str,
) -> (
    Box<CommandRouter>,
    Box<CommandRouter>,
    String,
    String,
    String,
) {
    let (app, session_id, agent_id, attachment_id) = native_interaction_subscription_app(client_id);
    (
        Box::new(CommandRouter::with_interactive_capacity(
            Arc::clone(&app),
            1,
        )),
        Box::new(CommandRouter::with_interactive_capacity(app, 1)),
        session_id,
        agent_id,
        attachment_id,
    )
}

#[test]
fn dispatched_native_provider_interaction_updates_subscription_projection() {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_stack_size(8 * 1024 * 1024)
        .enable_all()
        .build()
        .expect("native interaction projection test runtime should build")
        .block_on(async {
            tokio::spawn(run_dispatched_native_provider_interaction_scenario())
                .await
                .expect("native interaction projection test should join");
        });
}

async fn run_dispatched_native_provider_interaction_scenario() {
    let (app, session_id, agent_id, attachment_id) =
        native_interaction_subscription_app("native-interaction-subscription");
    let router = Box::new(CommandRouter::with_interactive_capacity(app, 1));

    let initial = router
        .relay_watch_subscription_state(&session_id, &attachment_id, true, None, 0)
        .await;
    let initial_snapshot = match initial {
        crate::runtime_transport::WatchResult::Ok { snapshot, .. } => snapshot
            .as_ref()
            .clone()
            .expect("initial subscription should include a snapshot"),
        crate::runtime_transport::WatchResult::Unavailable(message) => {
            panic!("subscription unavailable: {message}")
        }
    };

    let request = LocalDaemonRequest::RequestNativeProviderTurnInteraction(
        RequestNativeProviderTurnInteractionRequest::allow_deny(
            &session_id,
            &agent_id,
            "native-interaction-dispatch",
            Some("Approve file changes?".to_string()),
            "Approve file changes?".to_string(),
            Some(30),
            crate::session::NativeInteractionOrigin::ProviderStartup {
                provider_run_id: "provider-run-native-test".into(),
            },
        ),
    );
    let command = KernelCommand::from_local_request(
        "cmd-native-interaction-subscription",
        None,
        None,
        &request,
    );
    let dispatch_router = router.clone();
    let dispatch_task =
        tokio::spawn(async move { Box::pin(dispatch_router.dispatch(command, request)).await });

    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let state = router
                .runtime_state
                .session_snapshot_projection(&session_id, 0)
                .expect("session projection should resolve")
                .session;
            if state
                .active_interactions()
                .iter()
                .any(|interaction| interaction.id() == "native-interaction-dispatch")
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("native interaction should become active");

    let update = router
        .relay_watch_subscription_state(
            &session_id,
            &attachment_id,
            true,
            Some(initial_snapshot),
            0,
        )
        .await;
    match update {
        crate::runtime_transport::WatchResult::Ok { snapshot, .. } => {
            let snapshot = snapshot
                .as_ref()
                .as_ref()
                .expect("runtime interaction should change subscription snapshot");
            assert_eq!(snapshot.session.active_interactions().len(), 1);
            assert_eq!(
                snapshot.session.active_interactions()[0].id(),
                "native-interaction-dispatch"
            );
        }
        crate::runtime_transport::WatchResult::Unavailable(message) => {
            panic!("subscription unavailable: {message}")
        }
    }

    router
        .runtime_state
        .resolve_runtime_interaction(
            &session_id,
            "native-interaction-dispatch",
            "allow_once",
            None,
        )
        .await
        .expect("interaction should resolve");
    dispatch_task
        .await
        .expect("dispatch task should join")
        .expect("request should resolve");
}

#[test]
fn native_provider_interaction_wakes_subscription_projection_across_routers() {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_stack_size(8 * 1024 * 1024)
        .enable_all()
        .build()
        .expect("cross-router native interaction test runtime should build")
        .block_on(async {
            tokio::spawn(
                native_provider_interaction_wakes_subscription_projection_across_routers_impl(),
            )
            .await
            .expect("cross-router native interaction test should join");
        });
}

async fn native_provider_interaction_wakes_subscription_projection_across_routers_impl() {
    let (relay_router, local_router, session_id, agent_id, attachment_id) =
        native_interaction_subscription_routers("cross-router-native-interaction-subscription");

    let initial = relay_router
        .relay_watch_subscription_state(&session_id, &attachment_id, true, None, 0)
        .await;
    let initial_snapshot = match initial {
        crate::runtime_transport::WatchResult::Ok { snapshot, .. } => snapshot
            .as_ref()
            .clone()
            .expect("initial subscription should include a snapshot"),
        crate::runtime_transport::WatchResult::Unavailable(message) => {
            panic!("subscription unavailable: {message}")
        }
    };

    let before_relay_sequence = relay_router.session_projection_change_sequence();
    let request = LocalDaemonRequest::RequestNativeProviderTurnInteraction(
        RequestNativeProviderTurnInteractionRequest::allow_deny(
            &session_id,
            &agent_id,
            "cross-router-native-interaction",
            Some("Approve file changes?".to_string()),
            "Approve file changes?".to_string(),
            Some(30),
            crate::session::NativeInteractionOrigin::ProviderStartup {
                provider_run_id: "provider-run-native-test".into(),
            },
        ),
    );
    let command = KernelCommand::from_local_request(
        "cmd-cross-router-native-interaction",
        None,
        None,
        &request,
    );
    let dispatch_task =
        tokio::spawn(async move { Box::pin(local_router.dispatch(command, request)).await });

    timeout(
        Duration::from_secs(1),
        relay_router.wait_for_session_projection_change_after(before_relay_sequence),
    )
    .await
    .expect("subscription router should wake for cross-router projection changes");
    assert!(
        relay_router.session_projection_change_sequence() > before_relay_sequence,
        "subscription router should observe projection changes published by the request router"
    );

    let update = relay_router
        .relay_watch_subscription_state(
            &session_id,
            &attachment_id,
            true,
            Some(initial_snapshot),
            0,
        )
        .await;
    match update {
        crate::runtime_transport::WatchResult::Ok { snapshot, .. } => {
            let snapshot = snapshot
                .as_ref()
                .as_ref()
                .expect("runtime interaction should change subscription snapshot");
            assert_eq!(snapshot.session.active_interactions().len(), 1);
            assert_eq!(
                snapshot.session.active_interactions()[0].id(),
                "cross-router-native-interaction"
            );
        }
        crate::runtime_transport::WatchResult::Unavailable(message) => {
            panic!("subscription unavailable: {message}")
        }
    }

    relay_router
        .runtime_state
        .resolve_runtime_interaction(
            &session_id,
            "cross-router-native-interaction",
            "allow_once",
            None,
        )
        .await
        .expect("interaction should resolve");
    dispatch_task
        .await
        .expect("dispatch task should join")
        .expect("request should resolve");
}

#[test]
fn respond_to_interaction_completes_promptly_while_session_lane_is_blocked() {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_stack_size(16 * 1024 * 1024)
        .enable_all()
        .build()
        .expect("interaction isolation test runtime should build")
        .block_on(respond_to_interaction_completes_promptly_while_session_lane_is_blocked_impl());
}

async fn respond_to_interaction_completes_promptly_while_session_lane_is_blocked_impl() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let worktree = std::env::temp_dir().join(format!(
        "chariox-interaction-lane-isolation-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&worktree).expect("worktree creates");
    let worktree_path = worktree.display().to_string();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(&worktree_path, &worktree_path))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let provider_run = launch_test_provider(
        &mut app,
        &session_id,
        &agent_id,
        "dev-stub",
        "claude-code",
        "sonnet",
    );

    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    router.active_turns.start(crate::app::ActiveTurnState::new(
        session_id.clone(),
        agent_id.clone(),
        "prompt-blocked-lane".to_string(),
        provider_run.id().to_string(),
    ));
    let interaction = RuntimeInteraction::new(
        "interaction-blocked-lane",
        &agent_id,
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Info,
        Some("Approve while room lane is busy?".to_string()),
        "Approve while room lane is busy?",
        vec![RuntimeInteractionChoice::new(
            "allow_once",
            "Allow once",
            "allow",
            Some(RuntimeInteractionChoiceStyle::Primary),
        )],
        None,
        None,
        None,
    );
    let resolution_rx = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &session_id,
            interaction,
        )
        .await
        .expect("interaction should register");

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    crate::agent::authority_limit::set_hook_before_spawn_commit(&session_id, move || {
        let _ = entered_tx.send(());
        let _ = release_rx.recv();
    });

    let spawn_request = LocalDaemonRequest::SpawnAgent(crate::local::SpawnAgentRequest {
        instructions: None,
        session_id: session_id.clone(),
        alias: Some("busy-lane-agent".to_string()),
        provider: Some("dev-stub".to_string()),
        model: Some("sonnet".to_string()),
        effort: None,
        service_tier: None,
        account_profile: None,
        execution_mode: None,
        permission_level: None,
        worktree_id: None,
        kernel_ref: None,
        slice_ref: None,
        max_context_tokens: None,
        no_subscribe: false,
        initial_task: None,
        notify: None,
        peer_spawn: None,
        worktree_placement: None,
        metaagent: false,
    });
    let spawn_command =
        KernelCommand::from_local_request("cmd-block-session-lane", None, None, &spawn_request);
    let spawn_router = router.clone();
    let spawn_task =
        tokio::spawn(async move { spawn_router.dispatch(spawn_command, spawn_request).await });

    entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("spawn command should occupy the session lane");

    let answer_request =
        LocalDaemonRequest::RespondToInteraction(crate::local::RespondToInteractionRequest {
            session_id: session_id.clone(),
            interaction_id: "interaction-blocked-lane".to_string(),
            choice_id: "allow_once".to_string(),
            custom_reply: None,
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        });
    let answer_command = KernelCommand::from_local_request_with_caller(
        "cmd-answer-under-load",
        crate::runtime::command::KernelCommandSource::LocalIpc,
        crate::runtime::command::KernelCaller {
            connection_class: Some(crate::local::KernelConnectionClass::Terminal),
            ..Default::default()
        },
        None,
        None,
        &answer_request,
    );

    let answer_result = timeout(
        Duration::from_millis(500),
        router.dispatch(answer_command, answer_request),
    )
    .await
    .expect("RespondToInteraction must not queue behind busy work on the session lane")
    .expect("RespondToInteraction should succeed");
    assert!(matches!(
        answer_result,
        LocalDaemonResponse::InteractionResponded {
            interaction_id,
            choice_id,
            ..
        } if interaction_id == "interaction-blocked-lane" && choice_id == "allow_once"
    ));

    let resolution = timeout(Duration::from_millis(500), resolution_rx)
        .await
        .expect("pending interaction receiver should resolve promptly")
        .expect("pending interaction channel should stay open");
    assert_eq!(resolution.status, "answered");
    assert_eq!(resolution.choice_id.as_deref(), Some("allow_once"));

    let _ = release_tx.send(());
    spawn_task
        .await
        .expect("spawn task should join")
        .expect("spawn should complete after release");
    let _ = std::fs::remove_dir_all(worktree);
}

#[tokio::test]
async fn respond_to_interaction_builds_at_most_one_session_snapshot() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let worktree = std::env::temp_dir().join(format!(
        "chariox-interaction-single-snapshot-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&worktree).expect("worktree creates");
    let worktree_path = worktree.display().to_string();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(&worktree_path, &worktree_path))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let provider_run = launch_test_provider(
        &mut app,
        &session_id,
        &agent_id,
        "dev-stub",
        "claude-code",
        "sonnet",
    );

    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    router.active_turns.start(crate::app::ActiveTurnState::new(
        session_id.clone(),
        agent_id.clone(),
        "prompt-single-snapshot".to_string(),
        provider_run.id().to_string(),
    ));
    let interaction = RuntimeInteraction::new(
        "interaction-single-snapshot",
        &agent_id,
        RuntimeInteractionKind::Permission,
        RuntimeInteractionLevel::Info,
        Some("Approve once?".to_string()),
        "Approve once?",
        vec![RuntimeInteractionChoice::new(
            "allow_once",
            "Allow once",
            "allow",
            Some(RuntimeInteractionChoiceStyle::Primary),
        )],
        None,
        None,
        None,
    );
    let _resolution_rx = router
        .runtime_state
        .create_runtime_interaction(
            crate::runtime::state::InteractionSurface::named("provider_native_permission"),
            &session_id,
            interaction,
        )
        .await
        .expect("interaction should register");

    let _ = crate::runtime::state::KernelRuntimeState::take_session_snapshot_builds();
    let answer_request =
        LocalDaemonRequest::RespondToInteraction(crate::local::RespondToInteractionRequest {
            session_id: session_id.clone(),
            interaction_id: "interaction-single-snapshot".to_string(),
            choice_id: "allow_once".to_string(),
            custom_reply: None,
            username: None,
            passkey: None,
            passkey_remember_minutes: None,
            files: None,
        });
    let answer_command = KernelCommand::from_local_request_with_caller(
        "cmd-answer-single-snapshot",
        crate::runtime::command::KernelCommandSource::LocalIpc,
        crate::runtime::command::KernelCaller {
            connection_class: Some(crate::local::KernelConnectionClass::Terminal),
            ..Default::default()
        },
        None,
        None,
        &answer_request,
    );
    router
        .dispatch(answer_command, answer_request)
        .await
        .expect("RespondToInteraction should succeed");

    let builds = crate::runtime::state::KernelRuntimeState::take_session_snapshot_builds();
    assert!(
        builds <= 1,
        "RespondToInteraction must not rebuild a redundant second full session snapshot (built {builds})"
    );
    assert_eq!(
        router
            .session_projection
            .get(&session_id)
            .unwrap()
            .active_interactions()
            .len(),
        0,
        "session projection must clear the answered interaction"
    );
    assert_eq!(
        router
            .session_projection
            .get(&session_id)
            .unwrap()
            .focused_agent_id(),
        Some(agent_id.as_str()),
        "answering an interaction must preserve the focused agent"
    );
    let _ = std::fs::remove_dir_all(worktree);
}
