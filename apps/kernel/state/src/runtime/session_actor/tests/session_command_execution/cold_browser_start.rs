// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

/// A slice restart's first reconcile can meet a browser that is still
/// settling. A transient controller failure is retried within the start; any
/// other failure still fails the Room at once.
async fn start_with_reconcile_failures(
    code: &str,
    failures: usize,
) -> (
    Result<LocalDaemonResponse, DaemonError>,
    TestBrowserControllerTool,
    KernelRuntimeState,
    String,
) {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let (session_id, terminal_stream) = {
        let mut app = app.lock().await;
        let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("cold-workspace", "cold-worktree"))
            .expect("session should be created");
        (session.id().to_string(), app.terminal_stream_store())
    };
    let tool = TestBrowserControllerTool::with_reconcile_failures(code, failures);
    let mut state = owned_runtime_state(&app).await;
    state.set_browser_controller_process_store_for_test(
        crate::runtime::browser_controller_process::BrowserControllerProcessStore::new(
            &tool.path,
            Vec::new(),
            Duration::from_secs(5),
        ),
    );
    let observer = state.clone();
    let runtime = SessionRuntime::with_queue_limit_and_focus_projection(
        state,
        1,
        FocusedAgentProjection::default(),
        SessionStateProjectionStore::default(),
        AgentRuntimeProjectionStore::default(),
        terminal_stream,
    );
    let request =
        LocalDaemonRequest::StartRoomEnvironment(crate::local::StartRoomEnvironmentRequest {
            session_id: session_id.clone(),
            viewport: crate::local::RoomEnvironmentViewportRequest {
                css_width: 1280,
                css_height: 800,
                device_scale_factor: 1,
                desktop_pixel_width: 1280,
                desktop_pixel_height: 800,
            },
        });
    let response = runtime
        .dispatch_session_command(
            KernelCommand::from_local_request("cold-browser-start", None, None, &request),
            request,
        )
        .await;
    (response, tool, observer, session_id)
}

fn reconcile_count(tool: &TestBrowserControllerTool) -> usize {
    std::fs::read_to_string(&tool.log)
        .expect("read controller commands")
        .lines()
        .filter(|line| *line == "reconcile")
        .count()
}

#[tokio::test]
async fn a_start_outlasts_a_browser_that_times_out_while_it_settles() {
    let (response, tool, _state, _session) =
        start_with_reconcile_failures("browser_cdp_timeout", 2).await;
    let LocalDaemonResponse::RoomEnvironmentUpdated { environment } =
        response.expect("the Room starts once the browser answers")
    else {
        panic!("expected an Environment projection");
    };
    assert_eq!(reconcile_count(&tool), 3);
    assert!(environment.health.iter().any(|health| {
        health.component == crate::session::EnvironmentComponent::Browser
            && health.state == crate::session::EnvironmentComponentHealthState::Ready
    }));
    assert_eq!(environment.tabs[0].url, "https://a.test");
}

#[tokio::test]
async fn a_start_fails_at_once_on_a_browser_error_that_waiting_cannot_fix() {
    let (response, tool, state, session_id) =
        start_with_reconcile_failures("browser_viewport_invalid", 1).await;
    let error = response.expect_err("the Room start fails");
    assert!(
        error.to_string().contains("browser_viewport_invalid"),
        "{error}"
    );
    assert_eq!(reconcile_count(&tool), 1);
    let environment = state
        .room_environment_snapshot(&session_id)
        .expect("Environment");
    assert_eq!(
        environment.lifecycle,
        crate::session::EnvironmentLifecycle::Failed
    );
}

#[tokio::test]
async fn refused_physical_viewport_does_not_publish_a_new_canonical_revision() {
    let (started, tool, state, session_id) = start_with_reconcile_failures("", 0).await;
    let LocalDaemonResponse::RoomEnvironmentUpdated { environment } =
        started.expect("initial viewport should start")
    else {
        panic!("expected Environment projection");
    };
    assert_eq!(
        environment.lifecycle,
        crate::session::EnvironmentLifecycle::Ready
    );
    state
        .reconcile_room_environment_actors(&session_id, Some(crate::session::DEFAULT_LOCAL_USER_ID))
        .expect("local actor participates");
    state
        .request_room_environment_takeover_as_actor(
            &session_id,
            crate::session::EnvironmentActor::new(
                crate::session::human_environment_actor_id(crate::session::DEFAULT_LOCAL_USER_ID),
                crate::session::EnvironmentActorKind::Human,
                "local",
            ),
            crate::session::InputTarget::Desktop,
        )
        .expect("local user owns Desktop input");
    assert!(state.browser_controller_enabled_for_room(&session_id));
    let before = state.room_environment_snapshot(&session_id).unwrap();
    assert_eq!(
        before.lifecycle,
        crate::session::EnvironmentLifecycle::Ready
    );
    assert!(before
        .input_ownership
        .iter()
        .any(
            |ownership| ownership.target == crate::session::InputTarget::Desktop
                && ownership.actor_id
                    == crate::session::human_environment_actor_id(
                        crate::session::DEFAULT_LOCAL_USER_ID
                    )
        ));
    // The controller fixture keeps reporting 1280x800. A supported 1920x1080 request
    // therefore fails the real reconciliation dimension check.
    let store = crate::runtime::session_actor::store::SessionRuntimeStore::new(state.clone());
    let (result, _) = store
        .update_room_environment_viewport(
            crate::local::UpdateRoomEnvironmentViewportRequest {
                session_id: session_id.clone(),
                expected_revision: before.viewport.revision,
                viewport: crate::local::RoomEnvironmentViewportRequest {
                    css_width: 1920,
                    css_height: 1080,
                    device_scale_factor: 1,
                    desktop_pixel_width: 1920,
                    desktop_pixel_height: 1080,
                },
            },
            crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
        )
        .await;
    assert!(matches!(
        before.lifecycle,
        crate::session::EnvironmentLifecycle::Ready
            | crate::session::EnvironmentLifecycle::Degraded
    ));
    assert!(
        reconcile_count(&tool) > 1,
        "must reach physical reconcile, got {result:?}; owners {:?}",
        before.input_ownership
    );
    assert!(
        result.is_err(),
        "a refused display must not be an accepted resize: {result:?}"
    );
    let after = state.room_environment_snapshot(&session_id).unwrap();
    assert_eq!(after.viewport, before.viewport);
    assert_eq!(after.actors, before.actors);
    // Positive unsupported sizes normalize; malformed geometry still refuses.
    let (invalid, _) = store
        .update_room_environment_viewport(
            crate::local::UpdateRoomEnvironmentViewportRequest {
                session_id: session_id.clone(),
                expected_revision: before.viewport.revision,
                viewport: crate::local::RoomEnvironmentViewportRequest {
                    css_width: 0,
                    css_height: 844,
                    device_scale_factor: 1,
                    desktop_pixel_width: 391,
                    desktop_pixel_height: 844,
                },
            },
            crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
        )
        .await;
    assert!(
        invalid.is_err(),
        "malformed viewport geometry must be refused"
    );
    assert_eq!(
        state
            .room_environment_snapshot(&session_id)
            .unwrap()
            .viewport,
        before.viewport
    );
    state
        .update_room_environment_component_health(
            &session_id,
            crate::session::EnvironmentComponent::Browser,
            crate::session::EnvironmentComponentHealthState::Degraded,
            Some("fixture_previous_failure"),
        )
        .unwrap();
    let (accepted, _) = store
        .update_room_environment_viewport(
            crate::local::UpdateRoomEnvironmentViewportRequest {
                session_id: session_id.clone(),
                expected_revision: before.viewport.revision,
                viewport: crate::local::RoomEnvironmentViewportRequest {
                    css_width: 1280,
                    css_height: 800,
                    device_scale_factor: 1,
                    desktop_pixel_width: 1280,
                    desktop_pixel_height: 800,
                },
            },
            crate::session::DEFAULT_LOCAL_USER_ID.to_string(),
        )
        .await;
    accepted.expect("a verified resize should commit");
    let committed = state.room_environment_snapshot(&session_id).unwrap();
    assert_eq!(committed.viewport.revision, before.viewport.revision + 1);
    assert!(committed.health.iter().any(|health| health.component
        == crate::session::EnvironmentComponent::Browser
        && health.state == crate::session::EnvironmentComponentHealthState::Ready));
}

#[tokio::test]
async fn row_2413_start_without_controller_fails_immediately_instead_of_hanging_in_starting() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let (session_id, terminal_stream) = {
        let mut app = app.lock().await;
        let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("no-ctrl-ws", "no-ctrl-wt"))
            .expect("session should be created");
        (session.id().to_string(), app.terminal_stream_store())
    };
    let state = owned_runtime_state(&app).await;
    let observer = state.clone();
    let runtime = SessionRuntime::with_queue_limit_and_focus_projection(
        state,
        1,
        FocusedAgentProjection::default(),
        SessionStateProjectionStore::default(),
        AgentRuntimeProjectionStore::default(),
        terminal_stream,
    );
    let request =
        LocalDaemonRequest::StartRoomEnvironment(crate::local::StartRoomEnvironmentRequest {
            session_id: session_id.clone(),
            viewport: crate::local::RoomEnvironmentViewportRequest {
                css_width: 1280,
                css_height: 800,
                device_scale_factor: 1,
                desktop_pixel_width: 1280,
                desktop_pixel_height: 800,
            },
        });
    let error = runtime
        .dispatch_session_command(
            KernelCommand::from_local_request("row2413-no-controller", None, None, &request),
            request,
        )
        .await
        .expect_err("start without controller or slice must fail with a clear reason");
    assert!(
        error
            .to_string()
            .contains("environment_controller_not_configured"),
        "expected clear unconfigured controller error, got: {error}"
    );
    let snapshot = observer
        .room_environment_snapshot(&session_id)
        .expect("Room Environment snapshot");
    assert_eq!(
        snapshot.lifecycle,
        crate::session::EnvironmentLifecycle::Failed
    );
    for component in [
        crate::session::EnvironmentComponent::BrowserController,
        crate::session::EnvironmentComponent::Browser,
    ] {
        let health = snapshot
            .health
            .iter()
            .find(|h| h.component == component)
            .expect("component health");
        assert_eq!(
            health.state,
            crate::session::EnvironmentComponentHealthState::Unavailable
        );
        assert_eq!(
            health.diagnostic_code.as_deref(),
            Some("controller_not_configured")
        );
    }
}

#[tokio::test]
async fn row_2413_local_controller_start_reaches_ready_and_grants_desktop_and_tab_takeover() {
    let (response, _tool, state, session_id) = start_with_reconcile_failures("", 0).await;
    let LocalDaemonResponse::RoomEnvironmentUpdated { environment } =
        response.expect("local controller start must succeed")
    else {
        panic!("expected Environment projection");
    };
    assert_eq!(
        environment.lifecycle,
        crate::session::EnvironmentLifecycle::Ready
    );
    for component in [
        crate::session::EnvironmentComponent::BrowserController,
        crate::session::EnvironmentComponent::Browser,
    ] {
        let health = environment
            .health
            .iter()
            .find(|h| h.component == component)
            .expect("browser component health");
        assert_eq!(
            health.state,
            crate::session::EnvironmentComponentHealthState::Ready
        );
    }
    for component in [
        crate::session::EnvironmentComponent::Desktop,
        crate::session::EnvironmentComponent::Streamer,
    ] {
        let health = environment
            .health
            .iter()
            .find(|h| h.component == component)
            .expect("desktop component health");
        assert_ne!(
            health.state,
            crate::session::EnvironmentComponentHealthState::Ready,
            "local browser-only start must not advertise headed Desktop/Streamer Ready"
        );
    }
    let tab_id = environment
        .focused_tab_id
        .clone()
        .expect("focused tab from Chromium reconcile");
    let actor = crate::session::EnvironmentActor::new(
        crate::session::human_environment_actor_id(crate::session::DEFAULT_LOCAL_USER_ID),
        crate::session::EnvironmentActorKind::Human,
        "Local user",
    );
    let (desktop_outcome, _) = state
        .request_room_environment_takeover_as_actor(
            &session_id,
            actor.clone(),
            crate::session::InputTarget::Desktop,
        )
        .expect("Desktop takeover must succeed once StartRoomEnvironment settles to Ready");
    assert_eq!(desktop_outcome, crate::session::TakeoverOutcome::Granted);
    let (tab_outcome, _) = state
        .request_room_environment_takeover_as_actor(
            &session_id,
            actor,
            crate::session::InputTarget::BrowserTab(tab_id),
        )
        .expect("BrowserTab takeover must succeed once StartRoomEnvironment settles to Ready");
    assert_eq!(tab_outcome, crate::session::TakeoverOutcome::Granted);
}

#[tokio::test]
async fn row_2413_missing_or_timed_out_display_program_fails_immediately_with_clear_diagnostic() {
    for code in ["display_program_missing", "display_program_timeout"] {
        let (response, tool, state, session_id) = start_with_reconcile_failures(code, 5).await;
        let error = response.expect_err("missing/timed-out display program must fail start");
        assert!(error.to_string().contains(code), "{error}");
        assert_eq!(
            reconcile_count(&tool),
            1,
            "{code} must fail at once without burning the retry budget"
        );
        let environment = state.room_environment_snapshot(&session_id).unwrap();
        assert_eq!(
            environment.lifecycle,
            crate::session::EnvironmentLifecycle::Failed
        );
        for component in [
            crate::session::EnvironmentComponent::Browser,
            crate::session::EnvironmentComponent::Desktop,
        ] {
            let health = environment
                .health
                .iter()
                .find(|h| h.component == component)
                .expect("component health");
            assert_eq!(
                health.state,
                crate::session::EnvironmentComponentHealthState::Unavailable
            );
            assert_eq!(health.diagnostic_code.as_deref(), Some(code));
        }
    }
}

#[tokio::test]
async fn row_2413_hung_controller_timeout_kills_wedged_child_so_next_start_reaches_ready() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let (session_id, terminal_stream) = {
        let mut app = app.lock().await;
        let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("hung-ctrl-ws", "hung-ctrl-wt"))
            .expect("session should be created");
        (session.id().to_string(), app.terminal_stream_store())
    };
    let tool = TestBrowserControllerTool::new();
    let hang_flag = tool.root.join("hang-health");
    std::fs::write(&hang_flag, "1").unwrap();
    let script = std::fs::read_to_string(&tool.path).unwrap().replace(
        "    *'\"method\":\"health\"'*)",
        &format!(
            "    *'\"method\":\"health\"'*)\n      if [ -f '{}' ]; then sleep 10; fi",
            hang_flag.display()
        ),
    );
    std::fs::write(&tool.path, script).unwrap();
    let mut state = owned_runtime_state(&app).await;
    state.set_browser_controller_process_store_for_test(
        crate::runtime::browser_controller_process::BrowserControllerProcessStore::new(
            &tool.path,
            Vec::new(),
            Duration::from_millis(600),
        ),
    );
    let observer = state.clone();
    let runtime = SessionRuntime::with_queue_limit_and_focus_projection(
        state,
        1,
        FocusedAgentProjection::default(),
        SessionStateProjectionStore::default(),
        AgentRuntimeProjectionStore::default(),
        terminal_stream,
    );
    let req = || {
        LocalDaemonRequest::StartRoomEnvironment(crate::local::StartRoomEnvironmentRequest {
            session_id: session_id.clone(),
            viewport: crate::local::RoomEnvironmentViewportRequest {
                css_width: 1280,
                css_height: 800,
                device_scale_factor: 1,
                desktop_pixel_width: 1280,
                desktop_pixel_height: 800,
            },
        })
    };
    let first_err = runtime
        .dispatch_session_command(
            KernelCommand::from_local_request("hung-start-1", None, None, &req()),
            req(),
        )
        .await
        .expect_err("hung controller must time out in bounded time");
    assert!(
        first_err.to_string().contains("timed out"),
        "expected timeout reason, got: {first_err}"
    );
    assert_eq!(
        observer
            .room_environment_snapshot(&session_id)
            .unwrap()
            .lifecycle,
        crate::session::EnvironmentLifecycle::Failed
    );
    // Clear the hang flag: the wedged child was killed, so a fresh StartRoomEnvironment
    // from Failed must succeed and reach Ready without needing manual Stop/Retry.
    std::fs::remove_file(&hang_flag).unwrap();
    let second = runtime
        .dispatch_session_command(
            KernelCommand::from_local_request("hung-start-2", None, None, &req()),
            req(),
        )
        .await
        .expect("fresh start after timeout must recover to Ready");
    let LocalDaemonResponse::RoomEnvironmentUpdated { environment } = second else {
        panic!("expected Environment projection");
    };
    assert_eq!(
        environment.lifecycle,
        crate::session::EnvironmentLifecycle::Ready
    );
}

#[tokio::test]
async fn row_2413_kernel_restart_mid_start_settles_to_failed_and_restarts_cleanly_to_ready() {
    let config = DaemonConfig::for_tests();
    let session_id = {
        let app = Arc::new(Mutex::new(
            DaemonApp::bootstrap(config.clone()).expect("daemon should boot"),
        ));
        let session_id = {
            let mut app = app.lock().await;
            let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
                .create_session(CreateSessionRequest::new(
                    "restart-mid-ws",
                    "restart-mid-wt",
                ))
                .expect("session");
            session.id().to_string()
        };
        let state = owned_runtime_state(&app).await;
        let viewport = crate::session::CanonicalViewport::new(1280, 800, 1, 1280, 800).unwrap();
        // Simulate a kernel crash while lifecycle == Starting was persisted in SQLite.
        let started = state
            .start_room_environment(&session_id, viewport)
            .expect("starting environment persisted");
        assert_eq!(
            started.lifecycle,
            crate::session::EnvironmentLifecycle::Starting
        );
        session_id
    };
    // Reboot on the same durable state DB.
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(config).expect("daemon should reboot"),
    ));
    let terminal_stream = app.lock().await.terminal_stream_store();
    let tool = TestBrowserControllerTool::new();
    let mut state = owned_runtime_state(&app).await;
    state.set_browser_controller_process_store_for_test(
        crate::runtime::browser_controller_process::BrowserControllerProcessStore::new(
            &tool.path,
            Vec::new(),
            Duration::from_secs(5),
        ),
    );
    let after_restart = state
        .room_environment_snapshot(&session_id)
        .expect("restored Environment");
    assert_eq!(
        after_restart.lifecycle,
        crate::session::EnvironmentLifecycle::Failed,
        "interrupted Starting must settle to Failed on restart, not stay Starting or Degraded"
    );
    for component in [
        crate::session::EnvironmentComponent::BrowserController,
        crate::session::EnvironmentComponent::Browser,
    ] {
        let health = after_restart
            .health
            .iter()
            .find(|h| h.component == component)
            .unwrap();
        assert_eq!(
            health.state,
            crate::session::EnvironmentComponentHealthState::Unavailable
        );
        assert_eq!(health.diagnostic_code.as_deref(), Some("kernel_restarted"));
    }
    let runtime = SessionRuntime::with_queue_limit_and_focus_projection(
        state.clone(),
        1,
        FocusedAgentProjection::default(),
        SessionStateProjectionStore::default(),
        AgentRuntimeProjectionStore::default(),
        terminal_stream,
    );
    let request =
        LocalDaemonRequest::StartRoomEnvironment(crate::local::StartRoomEnvironmentRequest {
            session_id: session_id.clone(),
            viewport: crate::local::RoomEnvironmentViewportRequest {
                css_width: 1280,
                css_height: 800,
                device_scale_factor: 1,
                desktop_pixel_width: 1280,
                desktop_pixel_height: 800,
            },
        });
    let restarted = runtime
        .dispatch_session_command(
            KernelCommand::from_local_request("after-restart-start", None, None, &request),
            request,
        )
        .await
        .expect("fresh StartRoomEnvironment after mid-start restart must reach Ready");
    let LocalDaemonResponse::RoomEnvironmentUpdated { environment } = restarted else {
        panic!("expected Environment projection");
    };
    assert_eq!(
        environment.lifecycle,
        crate::session::EnvironmentLifecycle::Ready
    );
    let (outcome, _) = state
        .request_room_environment_takeover_as_actor(
            &session_id,
            crate::session::EnvironmentActor::new(
                crate::session::human_environment_actor_id(crate::session::DEFAULT_LOCAL_USER_ID),
                crate::session::EnvironmentActorKind::Human,
                "Local user",
            ),
            crate::session::InputTarget::Desktop,
        )
        .expect("human takeover must succeed after restart recovery");
    assert_eq!(outcome, crate::session::TakeoverOutcome::Granted);
}
