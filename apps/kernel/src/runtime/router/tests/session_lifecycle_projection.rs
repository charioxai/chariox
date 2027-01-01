use super::*;

#[tokio::test]
async fn session_runtime_publishes_attach_and_focus_projection_without_router_snapshot() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, first_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let second_agent = spawn_test_agent(&mut app, &session_id, "reviewer", "claude-code");
    assert_ne!(first_agent.id(), second_agent.id());

    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let attach_request = attach_request(&session_id, "cli-session-projection");
    let attach_command = KernelCommand::from_local_request(
        "cmd-session-projection-attach",
        None,
        None,
        &attach_request,
    );
    let attachment_id = match router
        .dispatch(attach_command, attach_request)
        .await
        .expect("attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment.id().to_string(),
        _ => panic!("unexpected attach response"),
    };

    let focus_request = focus_request(&session_id, second_agent.id());
    let focus_command = KernelCommand::from_local_request(
        "cmd-session-projection-focus",
        None,
        None,
        &focus_request,
    );
    router
        .dispatch(focus_command, focus_request)
        .await
        .expect("focus should succeed");

    let app_guard = app.lock().await;
    let state_request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
        session_id: session_id.clone(),
    });
    let state_command = KernelCommand::from_local_request(
        "cmd-session-projection-state",
        None,
        None,
        &state_request,
    );
    let state_router = router.clone();
    let state_task =
        tokio::spawn(async move { state_router.dispatch(state_command, state_request).await });

    assert_finishes_without_app_lock(&state_task, "session state should come from the SessionRuntime-published projection without taking the app lock").await;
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
            assert!(session.has_attachment(&attachment_id));
            assert_eq!(session.focused_agent_id(), Some(second_agent.id()));
            assert!(agent_activity.contains_key(second_agent.id()));
        }
        _ => panic!("unexpected session state response"),
    }
}

#[tokio::test]
async fn agent_lifecycle_refresh_uses_published_projection_without_app_lock() {
    let worktree = crate::test_support::TestWorktree::new(
        "agent_lifecycle_refresh_uses_published_projection_without_app_lock",
    );
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let session_id = session.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let spawn_request = LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
        instructions: None,
        initial_task: None,
        notify: None,
        peer_spawn: None,
        max_context_tokens: None,
        no_subscribe: false,
        account_profile: None,
        session_id: session_id.clone(),
        alias: Some("projected-agent".to_string()),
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
    });
    let spawn_command =
        KernelCommand::from_local_request("cmd-agent-lifecycle-spawn", None, None, &spawn_request);
    let spawned_agent_id = match router
        .dispatch(spawn_command, spawn_request)
        .await
        .expect("spawn should succeed")
    {
        LocalDaemonResponse::AgentSpawned { agent, .. } => agent.id().to_string(),
        _ => panic!("unexpected spawn response"),
    };
    assert!(
        router.session_runtime.has_lane(&session_id).await,
        "agent lifecycle should run through the session runtime lane"
    );

    let app_guard = app.lock().await;
    let state_request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
        session_id: session_id.clone(),
    });
    let state_command = KernelCommand::from_local_request(
        "cmd-agent-lifecycle-spawn-state",
        None,
        None,
        &state_request,
    );
    let state_router = router.clone();
    let state_task =
        tokio::spawn(async move { state_router.dispatch(state_command, state_request).await });
    let state_response = timeout(Duration::from_millis(100), state_task)
        .await
        .expect("spawn-projected state should not wait for the app lock")
        .expect("state task should join")
        .expect("state should resolve");
    drop(app_guard);
    match state_response {
        LocalDaemonResponse::SessionState { session, .. } => {
            assert!(session
                .agents()
                .iter()
                .any(|agent| agent.id() == spawned_agent_id));
        }
        _ => panic!("unexpected state response"),
    }

    let destroy_request = LocalDaemonRequest::DestroyAgent(DestroyAgentRequest {
        session_id: session_id.clone(),
        agent_id: spawned_agent_id.clone(),
    });
    let destroy_command = KernelCommand::from_local_request(
        "cmd-agent-lifecycle-destroy",
        None,
        None,
        &destroy_request,
    );
    router
        .dispatch(destroy_command, destroy_request)
        .await
        .expect("destroy should succeed");
    assert!(
        router.session_runtime.has_lane(&session_id).await,
        "destroying an agent should not bypass the session runtime lane"
    );

    let app_guard = app.lock().await;
    let state_request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
        session_id: session_id.clone(),
    });
    let state_command = KernelCommand::from_local_request(
        "cmd-agent-lifecycle-destroy-state",
        None,
        None,
        &state_request,
    );
    let state_router = router.clone();
    let state_task =
        tokio::spawn(async move { state_router.dispatch(state_command, state_request).await });
    let state_response = timeout(Duration::from_millis(100), state_task)
        .await
        .expect("destroy-projected state should not wait for the app lock")
        .expect("state task should join")
        .expect("state should resolve");
    drop(app_guard);
    match state_response {
        LocalDaemonResponse::SessionState { session, .. } => {
            assert!(!session
                .agents()
                .iter()
                .any(|agent| agent.id() == spawned_agent_id));
        }
        _ => panic!("unexpected state response"),
    }
}

#[tokio::test]
async fn end_session_uses_session_lane_and_removes_lane_registration() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let attach_request = attach_request(&session_id, "cli-1");
    let attach_command =
        KernelCommand::from_local_request("cmd-attach", None, None, &attach_request);
    router
        .dispatch(attach_command, attach_request)
        .await
        .expect("attach should create a session lane");
    assert!(router.session_runtime.has_lane(&session_id).await);

    let end_request = LocalDaemonRequest::EndSession(EndSessionRequest {
        session_id: session_id.clone(),
    });
    let end_command = KernelCommand::from_local_request("cmd-end", None, None, &end_request);
    let response = router
        .dispatch(end_command, end_request)
        .await
        .expect("end session should run through the session lane");

    assert!(matches!(
        response,
        crate::local::LocalDaemonResponse::SessionEnded { .. }
    ));
    assert!(
        !router.session_runtime.has_lane(&session_id).await,
        "ending a session should remove its mailbox registration"
    );
}

#[tokio::test]
async fn end_session_detaches_reusable_slice_agents() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, first_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new("workspace", "worktree")
                .with_agent_defaults(crate::session::SessionAgentDefaults::new("dev-stub")),
        )
        .expect("session should be created");
    let session_id = session.id().to_string();
    let second_agent = spawn_test_agent(&mut app, &session_id, "second", "dev-stub");
    let slice = app
        .slices()
        .create(
            app.config().daemon_id.as_str(),
            app.config().host_machine_id.as_str(),
            crate::slice::CreateSliceInput {
                source_slice_ref: None,
                name: "test-slice".to_string(),
                backend: crate::slice::SliceBackendKind::LocalDocker,
                os: "linux".to_string(),
                display_mode: crate::slice::SliceDisplayMode::Headless,
                display_backend: Default::default(),
                workspace_id: Some("workspace".to_string()),
                worktree_id: Some("worktree".to_string()),
                workspace_mount: Some("worktree".to_string()),
                development: None,
                worker_kernel_ref: Some("slice:test-slice".to_string()),
                display_url: None,
                provider_auth: Vec::new(),
                from_saved_state: None,
                now_ms: crate::session::unix_epoch_ms(),
            },
        )
        .expect("slice should be created");
    app.slices()
        .attach_agent(
            &slice.id,
            &session_id,
            first_agent.id(),
            crate::session::unix_epoch_ms(),
        )
        .expect("first agent should attach");
    app.slices()
        .attach_agent(
            &slice.id,
            &session_id,
            second_agent.id(),
            crate::session::unix_epoch_ms(),
        )
        .expect("second agent should attach");

    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let end_request = LocalDaemonRequest::EndSession(EndSessionRequest {
        session_id: session_id.clone(),
    });
    let end_command = KernelCommand::from_local_request("cmd-end-slice", None, None, &end_request);

    router
        .dispatch(end_command, end_request)
        .await
        .expect("end session should detach slice agents");

    let app_guard = app.lock().await;
    let detached = app_guard
        .slices()
        .resolve(&slice.id)
        .expect("slice should remain reusable");
    assert!(detached.agent_ids.is_empty());
    assert!(detached.session_ids.is_empty());
}

#[tokio::test]
async fn create_slice_ignores_client_supplied_provider_auth() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let request = LocalDaemonRequest::CreateSlice(crate::local::CreateSliceRequest {
        source_slice_ref: None,
        name: "forged-auth".to_string(),
        backend: crate::slice::SliceBackendKind::LocalDocker,
        os: "linux".to_string(),
        display_mode: crate::slice::SliceDisplayMode::Headless,
        display_backend: Default::default(),
        workspace_id: Some("workspace".to_string()),
        worktree_id: Some("worktree".to_string()),
        workspace_mount: Some("worktree".to_string()),
        development: None,
        worker_kernel_ref: None,
        display_url: None,
        provider_auth: vec![crate::slice_provider_auth::SliceProviderAuthSummary {
            provider: "codex".to_string(),
            account_profile: "default".to_string(),
            state: crate::slice_provider_auth::SliceProviderAuthState::Authenticated,
            auth_type: Some("forged".to_string()),
            account_id: Some("forged-account".to_string()),
            email: Some("forged@example.com".to_string()),
            organization_id: None,
            organization_name: None,
            subscription_type: None,
            source: "client".to_string(),
        }],
        from_saved_state: None,
        base: None,
    });
    let command =
        KernelCommand::from_local_request("cmd-create-slice-forged-auth", None, None, &request);

    let response = router
        .dispatch(command, request)
        .await
        .expect("slice create should succeed");

    let created_slice = match response {
        LocalDaemonResponse::SliceCreated { slice } => {
            assert!(
                slice.provider_auth.is_empty(),
                "provider auth summaries are kernel-owned and must not be accepted from clients"
            );
            slice
        }
        _ => panic!("unexpected create slice response"),
    };

    let app_guard = app.lock().await;
    let events = app_guard
        .durable_state_store()
        .load_events_after(0)
        .expect("durable events should load");
    let audit = events
        .iter()
        .find(|event| {
            event.kind == "slice.audit"
                && event.subject_id.as_deref() == Some(created_slice.id.as_str())
                && event.payload["action"] == "create"
        })
        .expect("slice create should write an audit event");
    assert_eq!(audit.payload["result"], "completed");
    assert_eq!(audit.payload["actor"], "kernel");
    assert_eq!(audit.payload["client_type"], "local_daemon");
    assert_eq!(audit.payload["workspace_id"], "workspace");
    assert_eq!(audit.payload["worktree_id"], "worktree");
    assert_eq!(audit.payload["workspace_mount"], "worktree");
    assert_eq!(audit.payload["provider"], serde_json::Value::Null);
    assert_eq!(audit.payload["redacted_error"], serde_json::Value::Null);
}

#[tokio::test]
async fn create_slice_preserves_selkies_selection_and_read_only_capabilities() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let request: LocalDaemonRequest = serde_json::from_value(serde_json::json!({
        "CreateSlice": {
            "name": "selkies-desktop", "display_mode": "headed", "display_backend": "selkies",
            "base": "clean"
        }
    }))
    .expect("slice request should decode");
    let command = KernelCommand::from_local_request("create-selkies-slice", None, None, &request);
    let LocalDaemonResponse::SliceCreated { slice } = router
        .dispatch(command, request)
        .await
        .expect("slice should create")
    else {
        panic!("expected created slice");
    };
    let endpoint = slice
        .display_endpoint
        .as_ref()
        .expect("headed slice has an endpoint");
    assert_eq!(
        endpoint.kind,
        crate::slice::SliceDisplayEndpointKind::Selkies
    );
    assert_eq!(
        endpoint.capabilities,
        vec!["view", "websocket", "h264", "software_encoding"]
    );
    assert_eq!(slice.display_backend().as_env_value(), "selkies");
    assert!(!endpoint.url.contains("vnc.html"));
    assert_eq!(
        url::Url::parse(&endpoint.url).unwrap().port(),
        Some(slice.local_docker_ports.unwrap().novnc)
    );
    let request = LocalDaemonRequest::GetSlice(crate::local::SliceRefRequest {
        slice_ref: slice.id.clone(),
        interactive: false,
    });
    let command = KernelCommand::from_local_request("get-selkies-slice", None, None, &request);
    let LocalDaemonResponse::Slice { slice: persisted } = router
        .dispatch(command, request)
        .await
        .expect("slice should remain retrievable")
    else {
        panic!("expected stored slice");
    };
    assert_eq!(
        persisted.display_backend(),
        crate::slice::SliceDisplayBackend::Selkies
    );
}

#[tokio::test]
async fn unsupported_slice_auth_mutations_fail_loudly_and_audit() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let create_request = LocalDaemonRequest::CreateSlice(crate::local::CreateSliceRequest {
        source_slice_ref: None,
        name: "ssh-slice".to_string(),
        backend: crate::slice::SliceBackendKind::SshDocker,
        os: "linux".to_string(),
        display_mode: crate::slice::SliceDisplayMode::Headless,
        display_backend: Default::default(),
        workspace_id: Some("workspace".to_string()),
        worktree_id: Some("worktree".to_string()),
        workspace_mount: Some("worktree".to_string()),
        development: None,
        worker_kernel_ref: None,
        display_url: None,
        provider_auth: Vec::new(),
        from_saved_state: None,
        base: None,
    });
    let create_command =
        KernelCommand::from_local_request("cmd-create-ssh-slice", None, None, &create_request);
    let slice = match router
        .dispatch(create_command, create_request)
        .await
        .expect("slice create should succeed")
    {
        LocalDaemonResponse::SliceCreated { slice } => slice,
        _ => panic!("unexpected create slice response"),
    };

    let import_request =
        LocalDaemonRequest::ImportSliceProviderAuth(crate::local::ImportSliceProviderAuthRequest {
            slice_ref: slice.id.clone(),
            provider: "codex".to_string(),
            account_profile: "default".to_string(),
        });
    let import_command =
        KernelCommand::from_local_request("cmd-import-ssh-slice-auth", None, None, &import_request);
    let error = router
        .dispatch(import_command, import_request)
        .await
        .expect_err("unsupported slice auth import should fail");

    assert!(
        error
            .to_string()
            .contains("only implemented for local Docker slices"),
        "unexpected error: {error}"
    );
    let app_guard = app.lock().await;
    let events = app_guard
        .durable_state_store()
        .load_events_after(0)
        .expect("durable events should load");
    let audit = events
        .iter()
        .find(|event| {
            event.kind == "slice.audit"
                && event.subject_id.as_deref() == Some(slice.id.as_str())
                && event.payload["action"] == "auth.import"
                && event.payload["result"] == "failed"
        })
        .expect("failed auth import should write an audit event");
    assert_eq!(audit.payload["provider"], "codex");
    assert!(audit.payload["redacted_error"]
        .as_str()
        .unwrap_or_default()
        .contains("only implemented for local Docker slices"));
    drop(app_guard);

    let remove_request =
        LocalDaemonRequest::RemoveSliceProviderAuth(crate::local::RemoveSliceProviderAuthRequest {
            slice_ref: slice.id.clone(),
            provider: "codex".to_string(),
            account_profile: "default".to_string(),
        });
    let remove_command =
        KernelCommand::from_local_request("cmd-remove-ssh-slice-auth", None, None, &remove_request);
    let error = router
        .dispatch(remove_command, remove_request)
        .await
        .expect_err("unsupported slice auth removal should fail");
    assert!(
        error
            .to_string()
            .contains("only implemented for local Docker slices"),
        "unexpected error: {error}"
    );
    let app_guard = app.lock().await;
    let events = app_guard
        .durable_state_store()
        .load_events_after(0)
        .expect("durable events should load");
    assert!(events.iter().any(|event| {
        event.kind == "slice.audit"
            && event.subject_id.as_deref() == Some(slice.id.as_str())
            && event.payload["action"] == "auth.remove"
            && event.payload["result"] == "failed"
    }));
}

#[tokio::test]
async fn create_session_rejects_slice_from_another_worktree() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    create_router_test_slice(&mut app, "dev", "workspace", "other-worktree");
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let request = LocalDaemonRequest::CreateSession(
        CreateSessionRequest::new("workspace", "worktree").with_slice_ref("dev"),
    );
    let command =
        KernelCommand::from_local_request("cmd-create-session-wrong-slice", None, None, &request);

    let error = router
        .dispatch(command, request)
        .await
        .expect_err("wrong-worktree slice should be rejected by the kernel");

    assert!(
        error
            .to_string()
            .contains("slice `dev` belongs to worktree `other-worktree`, not `worktree`"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn spawn_agent_rejects_slice_from_another_worktree() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    create_router_test_slice(&mut app, "dev", "workspace", "other-worktree");
    let session_id = session.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let request = LocalDaemonRequest::SpawnAgent(crate::local::SpawnAgentRequest {
        instructions: None,
        initial_task: None,
        notify: None,
        peer_spawn: None,
        max_context_tokens: None,
        no_subscribe: false,
        account_profile: None,
        session_id,
        alias: Some("slice-agent".to_string()),
        provider: Some("dev-stub".to_string()),
        model: Some("default".to_string()),
        effort: None,
        service_tier: None,
        execution_mode: None,
        permission_level: None,
        worktree_id: Some("worktree".to_string()),
        kernel_ref: None,
        slice_ref: Some("dev".to_string()),
        worktree_placement: None,
        metaagent: false,
    });
    let command =
        KernelCommand::from_local_request("cmd-spawn-agent-wrong-slice", None, None, &request);

    let error = router
        .dispatch(command, request)
        .await
        .expect_err("wrong-worktree slice should be rejected by the kernel");

    assert!(
        error
            .to_string()
            .contains("slice `dev` belongs to worktree `other-worktree`, not `worktree`"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn delete_session_uses_owned_runtime_state_without_app_lock() {
    let worktree = crate::test_support::TestWorktree::new(
        "delete_session_uses_owned_runtime_state_without_app_lock",
    );
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let create_request =
        LocalDaemonRequest::CreateSession(worktree.session_request().with_alias("doomed"));
    let create_command = KernelCommand::from_local_request(
        "cmd-delete-projection-create",
        None,
        None,
        &create_request,
    );
    let session_id = match router
        .dispatch(create_command, create_request)
        .await
        .expect("create should warm session projection")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session.id().to_string(),
        _ => panic!("unexpected create response"),
    };

    let app_guard = app.lock().await;
    let delete_request = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
        session_ref: "doomed".to_string(),
        workspace_id: Some(worktree.path().display().to_string()),
    });
    let delete_command =
        KernelCommand::from_local_request("cmd-delete-projection", None, None, &delete_request);
    let delete_router = router.clone();
    let delete_task =
        tokio::spawn(async move { delete_router.dispatch(delete_command, delete_request).await });

    let delete_response = timeout(Duration::from_millis(100), delete_task)
        .await
        .expect("owned delete should not wait for the app lock")
        .expect("delete task should join")
        .expect("delete should succeed");
    drop(app_guard);
    assert!(matches!(
        delete_response,
        LocalDaemonResponse::SessionDeleted { .. }
    ));
    assert!(
        !router.session_runtime.has_lane(&session_id).await,
        "deleting a session should remove its mailbox registration"
    );
}

#[tokio::test]
async fn ended_session_can_be_deleted_by_exact_id_without_becoming_resolvable() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    // Session paths must be real absolute directories (Apps Phase 1 validation).
    let worktree = crate::test_support::TestWorktree::new("ended-delete");
    let create_request =
        LocalDaemonRequest::CreateSession(worktree.session_request().with_alias("ended-delete"));
    let create_command =
        KernelCommand::from_local_request("cmd-ended-delete-create", None, None, &create_request);
    let session_id = match router
        .dispatch(create_command, create_request)
        .await
        .expect("create")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session.id().to_string(),
        _ => panic!("unexpected create response"),
    };

    let end_request = LocalDaemonRequest::EndSession(EndSessionRequest {
        session_id: session_id.clone(),
    });
    let end_command =
        KernelCommand::from_local_request("cmd-ended-delete-end", None, None, &end_request);
    router
        .dispatch(end_command, end_request)
        .await
        .expect("end");

    let resolve_request = LocalDaemonRequest::ResolveSession(ResolveSessionRequest {
        session_ref: session_id.clone(),
        workspace_id: None,
    });
    let resolve_command =
        KernelCommand::from_local_request("cmd-ended-delete-resolve", None, None, &resolve_request);
    assert!(matches!(
        router.dispatch(resolve_command, resolve_request).await,
        Err(DaemonError::SessionNotFound { .. })
    ));

    let alias_delete_request = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
        session_ref: "ended-delete".to_string(),
        workspace_id: Some("workspace-ended-delete".to_string()),
    });
    let alias_delete_command = KernelCommand::from_local_request(
        "cmd-ended-delete-alias",
        None,
        None,
        &alias_delete_request,
    );
    assert!(matches!(
        router
            .dispatch(alias_delete_command, alias_delete_request)
            .await,
        Err(DaemonError::SessionNotFound { .. })
    ));

    let delete_request = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
        session_ref: session_id.clone(),
        workspace_id: None,
    });
    let delete_command =
        KernelCommand::from_local_request("cmd-ended-delete-delete", None, None, &delete_request);
    assert!(matches!(
        router.dispatch(delete_command, delete_request).await,
        Ok(LocalDaemonResponse::SessionDeleted { .. })
    ));
}

#[tokio::test]
async fn live_hidden_session_can_be_deleted_by_exact_id_and_cleans_up_runtime_state() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let worktree = crate::test_support::TestWorktree::new("hidden-live-delete");
    let create_request = LocalDaemonRequest::CreateSession(
        worktree
            .session_request()
            .with_hidden(true)
            .with_alias("hidden-live"),
    );
    let create_command =
        KernelCommand::from_local_request("cmd-hidden-delete-create", None, None, &create_request);
    let (session_id, agent_id) = match router
        .dispatch(create_command, create_request)
        .await
        .expect("hidden session create should succeed")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => {
            assert!(session.is_hidden());
            assert_ne!(session.status(), crate::session::SessionStatus::Ended);
            (session.id().to_string(), agent.id().to_string())
        }
        other => panic!("unexpected create response: {other:?}"),
    };

    let attach_req = attach_request(&session_id, "cli-hidden-delete");
    let attach_command =
        KernelCommand::from_local_request("cmd-hidden-delete-attach", None, None, &attach_req);
    let attachment_id = match router
        .dispatch(attach_command, attach_req)
        .await
        .expect("attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment.id().to_string(),
        other => panic!("unexpected attach response: {other:?}"),
    };

    let provider_run_id = {
        let mut locked = app.lock().await;
        let run = locked
            .launch_provider(
                LaunchProviderRequest::new(
                    &session_id,
                    "dev-stub",
                    "claude-code",
                    "default",
                    "sonnet",
                )
                .with_agent_id(&agent_id),
            )
            .expect("provider launch should succeed");
        locked.update_provider_run_projection(run.clone());
        run.id().to_string()
    };

    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-hidden-delete-list", None, None, &list_request);
    match router
        .dispatch(list_command, list_request)
        .await
        .expect("list should succeed")
    {
        LocalDaemonResponse::SessionsListed { sessions } => {
            assert!(
                sessions.iter().all(|session| session.id() != session_id),
                "hidden session must stay out of ListSessions"
            );
        }
        other => panic!("unexpected list response: {other:?}"),
    }

    let resolve_request = LocalDaemonRequest::ResolveSession(ResolveSessionRequest {
        session_ref: session_id.clone(),
        workspace_id: None,
    });
    let resolve_command = KernelCommand::from_local_request(
        "cmd-hidden-delete-resolve",
        None,
        None,
        &resolve_request,
    );
    assert!(matches!(
        router.dispatch(resolve_command, resolve_request).await,
        Err(DaemonError::SessionNotFound { .. })
    ));

    let delete_request = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
        session_ref: session_id.clone(),
        workspace_id: None,
    });
    let delete_command =
        KernelCommand::from_local_request("cmd-hidden-delete-delete", None, None, &delete_request);
    let deleted = match router
        .dispatch(delete_command, delete_request)
        .await
        .expect("deleting a live hidden session by exact id should end and delete it")
    {
        LocalDaemonResponse::SessionDeleted { session } => session,
        other => panic!("unexpected delete response: {other:?}"),
    };
    assert_eq!(deleted.id(), session_id);
    assert_eq!(deleted.status(), crate::session::SessionStatus::Ended);
    assert!(
        !router.session_runtime.has_lane(&session_id).await,
        "deleting a live hidden session should remove its lane"
    );

    {
        let locked = app.lock().await;
        assert!(matches!(
            locked.sessions().get_session(&session_id),
            Err(DaemonError::SessionNotFound { .. })
        ));
        assert!(locked.agents().get_agent(&agent_id).is_err());
        assert!(locked.attachments().get_attachment(&attachment_id).is_err());
        assert_eq!(
            locked
                .providers()
                .get_run(&provider_run_id)
                .expect("terminated provider run record should exist")
                .state(),
            crate::provider::ProviderRunState::Ended
        );
        let deleted_events = locked
            .durable_state_store()
            .load_events_by_kind("session.deleted")
            .expect("durable delete events should read");
        assert!(
            deleted_events
                .iter()
                .any(|event| event.subject_id.as_deref() == Some(session_id.as_str())),
            "deleting a live hidden session should persist session.deleted"
        );
    }

    let missing_delete = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
        session_ref: "nonexistent-room-id".to_string(),
        workspace_id: None,
    });
    let missing_command =
        KernelCommand::from_local_request("cmd-hidden-delete-missing", None, None, &missing_delete);
    assert!(matches!(
        router.dispatch(missing_command, missing_delete).await,
        Err(DaemonError::SessionNotFound { session_id }) if session_id == "nonexistent-room-id"
    ));
}

#[tokio::test]
async fn live_hidden_session_in_removed_project_can_still_be_deleted() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let worktree = crate::test_support::TestWorktree::new("hidden-removed-project");
    let visible_create = LocalDaemonRequest::CreateSession(worktree.session_request());
    let visible_cmd =
        KernelCommand::from_local_request("cmd-hidden-proj-visible", None, None, &visible_create);
    let (visible_id, project_id) = match router
        .dispatch(visible_cmd, visible_create)
        .await
        .expect("visible session create should succeed")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => {
            (session.id().to_string(), session.project_id().to_string())
        }
        other => panic!("unexpected response: {other:?}"),
    };

    let hidden_create = LocalDaemonRequest::CreateSession(
        worktree
            .session_request()
            .with_hidden(true)
            .with_project_selection(crate::session::SessionProjectSelection::Existing {
                project_id: project_id.clone(),
            }),
    );
    let hidden_cmd =
        KernelCommand::from_local_request("cmd-hidden-proj-hidden", None, None, &hidden_create);
    let hidden_id = match router
        .dispatch(hidden_cmd, hidden_create)
        .await
        .expect("hidden session in existing project should succeed")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session.id().to_string(),
        other => panic!("unexpected response: {other:?}"),
    };

    let delete_visible = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
        session_ref: visible_id,
        workspace_id: None,
    });
    let delete_visible_cmd = KernelCommand::from_local_request(
        "cmd-hidden-proj-delete-visible",
        None,
        None,
        &delete_visible,
    );
    router
        .dispatch(delete_visible_cmd, delete_visible)
        .await
        .expect("deleting visible session should remove project");

    let delete_hidden = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
        session_ref: hidden_id.clone(),
        workspace_id: None,
    });
    let delete_hidden_cmd = KernelCommand::from_local_request(
        "cmd-hidden-proj-delete-hidden",
        None,
        None,
        &delete_hidden,
    );
    let deleted = match router
        .dispatch(delete_hidden_cmd, delete_hidden)
        .await
        .expect("deleting live hidden session whose project was already removed should succeed")
    {
        LocalDaemonResponse::SessionDeleted { session } => session,
        other => panic!("unexpected response: {other:?}"),
    };
    assert_eq!(deleted.id(), hidden_id);
    assert_eq!(deleted.status(), crate::session::SessionStatus::Ended);
}

#[tokio::test]
async fn missing_delete_session_uses_warmed_projection_without_app_lock() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-list-warm", None, None, &list_request);
    router
        .dispatch(list_command, list_request)
        .await
        .expect("list should warm the session projection");

    let app_guard = app.lock().await;
    let delete_request = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
        session_ref: "missing-session".to_string(),
        workspace_id: None,
    });
    let delete_command =
        KernelCommand::from_local_request("cmd-delete-missing", None, None, &delete_request);
    let delete_router = router.clone();
    let delete_task =
        tokio::spawn(async move { delete_router.dispatch(delete_command, delete_request).await });

    let error = timeout(Duration::from_millis(100), delete_task)
        .await
        .expect("missing delete should not wait for the app lock")
        .expect("delete task should join")
        .expect_err("missing session should fail");
    drop(app_guard);

    match error {
        DaemonError::SessionNotFound { session_id } => {
            assert_eq!(session_id, "missing-session");
        }
        error => panic!("unexpected error: {error}"),
    }
}

#[tokio::test]
async fn missing_detach_uses_warmed_projection_without_app_lock() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-list-warm-detach", None, None, &list_request);
    router
        .dispatch(list_command, list_request)
        .await
        .expect("list should warm the session projection");

    let app_guard = app.lock().await;
    let detach_request = LocalDaemonRequest::DetachFromSession(DetachFromSessionRequest {
        attachment_id: "missing-attachment".to_string(),
    });
    let detach_command =
        KernelCommand::from_local_request("cmd-detach-missing", None, None, &detach_request);
    let detach_router = router.clone();
    let detach_task =
        tokio::spawn(async move { detach_router.dispatch(detach_command, detach_request).await });

    let error = timeout(Duration::from_millis(100), detach_task)
        .await
        .expect("missing detach should not wait for the app lock")
        .expect("detach task should join")
        .expect_err("missing attachment should fail");
    drop(app_guard);

    match error {
        DaemonError::AttachmentNotFound { attachment_id } => {
            assert_eq!(attachment_id, "missing-attachment");
        }
        error => panic!("unexpected error: {error}"),
    }
}

#[tokio::test]
async fn missing_attach_uses_warmed_projection_without_app_lock() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-attach-missing-warm", None, None, &list_request);
    router
        .dispatch(list_command, list_request)
        .await
        .expect("list should warm the session projection");

    let app_guard = app.lock().await;
    let attach_request = attach_request("missing-session", "cli-missing-session");
    let attach_command =
        KernelCommand::from_local_request("cmd-attach-missing", None, None, &attach_request);
    let attach_router = router.clone();
    let attach_task =
        tokio::spawn(async move { attach_router.dispatch(attach_command, attach_request).await });

    let error = timeout(Duration::from_millis(100), attach_task)
        .await
        .expect("missing attach should not wait for the app lock")
        .expect("attach task should join")
        .expect_err("missing session should fail");
    drop(app_guard);

    match error {
        DaemonError::SessionNotFound { session_id } => {
            assert_eq!(session_id, "missing-session");
        }
        error => panic!("unexpected error: {error}"),
    }
}

#[tokio::test]
async fn missing_alias_uses_warmed_projection_without_app_lock() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-alias-missing-warm", None, None, &list_request);
    router
        .dispatch(list_command, list_request)
        .await
        .expect("list should warm the session projection");

    let app_guard = app.lock().await;
    let alias_request = LocalDaemonRequest::AliasSession(AliasSessionRequest {
        session_id: "missing-session".to_string(),
        alias: "review".to_string(),
    });
    let alias_command =
        KernelCommand::from_local_request("cmd-alias-missing", None, None, &alias_request);
    let alias_router = router.clone();
    let alias_task =
        tokio::spawn(async move { alias_router.dispatch(alias_command, alias_request).await });

    let error = timeout(Duration::from_millis(100), alias_task)
        .await
        .expect("missing alias should not wait for the app lock")
        .expect("alias task should join")
        .expect_err("missing session should fail");
    drop(app_guard);

    match error {
        DaemonError::SessionNotFound { session_id } => {
            assert_eq!(session_id, "missing-session");
        }
        error => panic!("unexpected error: {error}"),
    }
}

#[tokio::test]
async fn missing_end_session_uses_warmed_projection_without_app_lock() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-end-missing-warm", None, None, &list_request);
    router
        .dispatch(list_command, list_request)
        .await
        .expect("list should warm the session projection");

    let app_guard = app.lock().await;
    let end_request = LocalDaemonRequest::EndSession(EndSessionRequest {
        session_id: "missing-session".to_string(),
    });
    let end_command =
        KernelCommand::from_local_request("cmd-end-missing", None, None, &end_request);
    let end_router = router.clone();
    let end_task = tokio::spawn(async move { end_router.dispatch(end_command, end_request).await });

    let error = timeout(Duration::from_millis(100), end_task)
        .await
        .expect("missing end should not wait for the app lock")
        .expect("end task should join")
        .expect_err("missing session should fail");
    drop(app_guard);

    match error {
        DaemonError::SessionNotFound { session_id } => {
            assert_eq!(session_id, "missing-session");
        }
        error => panic!("unexpected error: {error}"),
    }
}

#[tokio::test]
async fn invalid_focus_uses_warmed_projection_without_app_lock() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-focus-invalid-warm", None, None, &list_request);
    router
        .dispatch(list_command, list_request)
        .await
        .expect("list should warm the session projection");

    let app_guard = app.lock().await;
    let focus_request = focus_request(&session_id, "missing-agent");
    let focus_command =
        KernelCommand::from_local_request("cmd-focus-invalid", None, None, &focus_request);
    let focus_router = router.clone();
    let focus_task =
        tokio::spawn(async move { focus_router.dispatch(focus_command, focus_request).await });

    let error = timeout(Duration::from_millis(100), focus_task)
        .await
        .expect("invalid focus should not wait for the app lock")
        .expect("focus task should join")
        .expect_err("missing agent should fail");
    drop(app_guard);

    match error {
        DaemonError::AgentNotInSession {
            session_id: error_session_id,
            agent_id,
        } => {
            assert_eq!(error_session_id, session_id);
            assert_eq!(agent_id, "missing-agent");
        }
        error => panic!("unexpected error: {error}"),
    }
}

#[tokio::test]
async fn missing_cycle_focus_uses_warmed_projection_without_app_lock() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-cycle-missing-warm", None, None, &list_request);
    router
        .dispatch(list_command, list_request)
        .await
        .expect("list should warm the session projection");

    let app_guard = app.lock().await;
    let cycle_request = LocalDaemonRequest::CycleAgentFocus(CycleAgentFocusRequest {
        session_id: "missing-session".to_string(),
    });
    let cycle_command =
        KernelCommand::from_local_request("cmd-cycle-missing", None, None, &cycle_request);
    let cycle_router = router.clone();
    let cycle_task =
        tokio::spawn(async move { cycle_router.dispatch(cycle_command, cycle_request).await });

    let error = timeout(Duration::from_millis(100), cycle_task)
        .await
        .expect("missing cycle focus should not wait for the app lock")
        .expect("cycle task should join")
        .expect_err("missing session should fail");
    drop(app_guard);

    match error {
        DaemonError::SessionNotFound { session_id } => {
            assert_eq!(session_id, "missing-session");
        }
        error => panic!("unexpected error: {error}"),
    }
}

fn create_router_test_slice(
    app: &mut DaemonApp,
    name: &str,
    workspace_id: &str,
    worktree_id: &str,
) -> crate::slice::SliceRecord {
    app.slices()
        .create(
            app.config().daemon_id.as_str(),
            app.config().host_machine_id.as_str(),
            crate::slice::CreateSliceInput {
                source_slice_ref: None,
                name: name.to_string(),
                backend: crate::slice::SliceBackendKind::LocalDocker,
                os: "linux".to_string(),
                display_mode: crate::slice::SliceDisplayMode::Headless,
                display_backend: Default::default(),
                workspace_id: Some(workspace_id.to_string()),
                worktree_id: Some(worktree_id.to_string()),
                workspace_mount: Some(worktree_id.to_string()),
                development: None,
                worker_kernel_ref: Some(format!("slice:{name}")),
                display_url: None,
                provider_auth: Vec::new(),
                from_saved_state: None,
                now_ms: crate::session::unix_epoch_ms(),
            },
        )
        .expect("slice should be created")
}

#[tokio::test]
async fn a_page_load_never_brings_back_an_agent_a_person_deleted() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, only_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let session_id = session.id().to_string();
    // No provider has run yet: the session is still `Created`.
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let attach = |client_id: &str| {
        let request = attach_request(&session_id, client_id);
        let command = KernelCommand::from_local_request(client_id, None, None, &request);
        (command, request)
    };

    let (command, request) = attach("cli-zero-focus-tui");
    router
        .dispatch(command, request)
        .await
        .expect("the TUI should attach");
    router
        .runtime_state
        .destroy_agent(only_agent.id(), DEFAULT_LOCAL_USER_ID)
        .await
        .expect("the person deletes the session's only agent");

    // A web page loads the session: it attaches as a new client.
    let (command, request) = attach("web-zero-focus-load");
    router
        .dispatch(command, request)
        .await
        .expect("the web client should attach");

    let state_request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
        session_id: session_id.clone(),
    });
    let state_command =
        KernelCommand::from_local_request("zero-focus-state", None, None, &state_request);
    match router
        .dispatch(state_command, state_request)
        .await
        .expect("state should resolve")
    {
        LocalDaemonResponse::SessionState { session, .. } => {
            assert_eq!(session.status(), crate::session::SessionStatus::Created);
            assert!(
                session.agents().is_empty(),
                "attaching must not spawn an agent"
            );
            assert_eq!(session.focused_agent_id(), None);
        }
        _ => panic!("unexpected session state response"),
    }
}

#[tokio::test]
async fn a03_agent_and_room_teardown_retire_wakes_despite_unowned_tasks() {
    use crate::durable_state::agent_lifecycle::{AgentWake, ExecutionState, Operation};
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let room = session.id().to_string();
    let other = spawn_test_agent(&mut app, &room, "reviewer", "claude-code");
    let store = app.durable_state_store();
    let now = crate::session::unix_epoch_ms();
    for id in [agent.id(), other.id()] {
        // A Sweep- or Settle-admitted task carries no owner.
        store
            .agent_lifecycle(Operation::Begin {
                owner: String::new(),
                room: room.clone(),
                agent: id.into(),
                prompt: format!("unowned-{id}"),
                run: None,
                now,
            })
            .unwrap();
        let task = format!("owned-{id}");
        store
            .agent_lifecycle(Operation::Begin {
                owner: DEFAULT_LOCAL_USER_ID.into(),
                room: room.clone(),
                agent: id.into(),
                prompt: task.clone(),
                run: None,
                now,
            })
            .unwrap();
        let wake: AgentWake = serde_json::from_value(serde_json::json!({
            "id":format!("wake-{id}"), "task_id":task, "room_id":room, "agent_id":id,
            "registration_id":format!("completion-wake-{id}"), "kind":"timer",
            "label":"check-in", "state":"", "created_at_ms":now, "verified_at_ms":null,
            "next_due_ms":now + 3_600_000, "interval_ms":60_000, "command":[],
            "match_text":null, "matched_at_ms":null, "pid":null, "exit_code":null,
            "fire_count":0, "missed_fires":0, "last_fired_at_ms":null, "last_sequence":null,
            "last_delivery":null, "last_delivered_at_ms":null,
            "last_acknowledged_at_ms":null, "alerted_sequence":null
        }))
        .unwrap();
        store
            .agent_lifecycle(Operation::CreateWake {
                task: task.clone(),
                prompt: task,
                wake,
            })
            .unwrap();
    }
    let wake_state = |id: &str| {
        store
            .agent_wakes(Some(&room), None)
            .unwrap()
            .into_iter()
            .find(|w| w.id == format!("wake-{id}"))
            .map(|w| w.state)
    };
    // A removed recipient keeps no running task or pending event for the
    // delivery sweep to retry.
    let settled = |id: &str| {
        let finished = store
            .agent_tasks(Some(&room), Some(id))
            .unwrap()
            .iter()
            .all(|t| matches!(t.state, ExecutionState::Done | ExecutionState::Cancelled));
        let pending = store.agent_pending_inbox_recipients().unwrap();
        finished && !pending.contains(&(room.clone(), id.to_string()))
    };
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    router
        .runtime_state
        .destroy_agent(other.id(), DEFAULT_LOCAL_USER_ID)
        .await
        .expect("deleting an agent is not blocked by its task ledger");
    assert_eq!(wake_state(other.id()).as_deref(), Some("cancelled"));
    assert_eq!(wake_state(agent.id()).as_deref(), Some("scheduled"));
    assert!(settled(other.id()));
    assert!(!settled(agent.id()), "the remaining agent keeps its task");

    let end_request = LocalDaemonRequest::EndSession(EndSessionRequest {
        session_id: room.clone(),
    });
    let end_command = KernelCommand::from_local_request("cmd-end", None, None, &end_request);
    let response = router
        .dispatch(end_command, end_request)
        .await
        .expect("ending a Room is not blocked by its task ledger");
    assert!(matches!(
        response,
        crate::local::LocalDaemonResponse::SessionEnded { .. }
    ));
    assert_eq!(wake_state(agent.id()).as_deref(), Some("cancelled"));
    assert!(settled(agent.id()));
}

/// What one Room's command lane may hold while it waits for its next command.
const IDLE_LANE_BYTES: isize = 48 * 1024;

#[tokio::test]
async fn an_idle_session_lane_holds_little() {
    use crate::test_support::allocation::measured;

    const ROOMS: usize = 24;
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let mut sessions = crate::app::KernelSessionService::new(&mut app);
    let rooms: Vec<String> = (0..ROOMS)
        .map(|_| {
            sessions
                .create_session(CreateSessionRequest::new("workspace", "worktree"))
                .expect("session should be created")
                .0
                .id()
                .to_string()
        })
        .collect();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    // The first command of a Room creates its lane; warm the shared paths with one.
    let pin = |session_id: &str| {
        let request = LocalDaemonRequest::SetRoomPinned(crate::local::SetRoomPinnedRequest {
            session_id: session_id.to_string(),
            pinned: true,
        });
        let command = KernelCommand::from_local_request("cmd-pin", None, None, &request);
        router.dispatch(command, request)
    };
    pin(&rooms[0])
        .await
        .expect("the first command should succeed");
    let (_, lanes) = measured(async {
        for room in &rooms[1..] {
            pin(room).await.expect("the command should succeed");
        }
    })
    .await;
    for room in &rooms {
        assert!(
            router.session_runtime.has_lane(room).await,
            "the command should have created the lane of {room}"
        );
    }
    let per_room = lanes.retained / (ROOMS as isize - 1);
    assert!(
        per_room <= IDLE_LANE_BYTES,
        "a Room kept {per_room} bytes after its first command"
    );
}

mod wake_history;
