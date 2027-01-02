// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

use super::*;

// MP-08 / MP-10 / MP-11: GetSessionState's production pre-lane path shares trace policy.
#[tokio::test]
async fn settled_session_state_hides_foreign_activity_for_private_collaborators() {
    for level in [
        crate::session::CollaborationLevel::Private,
        crate::session::CollaborationLevel::Transparent,
        crate::session::CollaborationLevel::Full,
    ] {
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
        let (session, owner) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .unwrap();
        let foreign = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_owner_user_id("foreign-owner"),
            )
            .unwrap();
        let mut wire =
            serde_json::to_value(app.sessions().get_session(session.id()).unwrap()).unwrap();
        wire["members"][0]["collaboration_level"] = serde_json::to_value(level).unwrap();
        app.sessions_mut()
            .restore_session(serde_json::from_value(wire).unwrap());
        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
        let request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
            session_id: session.id().into(),
        });
        let command =
            KernelCommand::from_local_request("settled-private-state", None, None, &request);
        let LocalDaemonResponse::SessionState {
            session,
            agent_activity,
            ..
        } = router.dispatch(command, request).await.unwrap()
        else {
            panic!("expected session state");
        };
        assert!(
            session
                .agents()
                .iter()
                .any(|agent| agent.id() == foreign.id()),
            "roster still includes foreign agent"
        );
        assert!(agent_activity.contains_key(owner.id()));
        assert_eq!(
            agent_activity.contains_key(foreign.id()),
            level.can_view_agent_trace(),
            "MP-11: pre-lane {level:?} GetSessionState must redact foreign activity"
        );
    }
}

#[tokio::test]
async fn private_collaborator_hides_foreign_live_activity_in_session_state_and_list_agents_and_preserves_counts(
) {
    for level in [
        crate::session::CollaborationLevel::Private,
        crate::session::CollaborationLevel::Transparent,
    ] {
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
        let (session, owner) = crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace", "worktree"))
            .unwrap();
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "private-check-client",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .unwrap();
        let foreign = crate::app::KernelSessionService::new(&mut app)
            .spawn_agent(
                crate::agent::CreateAgentRequest::new(session.id(), "dev-stub")
                    .with_owner_user_id("foreign-owner"),
            )
            .unwrap();
        let prompt = crate::session::PromptQueueItem::new(
            app.sessions_mut().reserve_prompt_id(),
            attachment.id(),
            foreign.id(),
            "foreign running work",
            crate::session::PromptStatus::Queued,
        );
        let crate::session::PromptSubmissionOutcome::Started { .. } = app
            .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
            .unwrap()
        else {
            panic!("foreign prompt should start");
        };
        let mut wire =
            serde_json::to_value(app.sessions().get_session(session.id()).unwrap()).unwrap();
        wire["members"][0]["collaboration_level"] = serde_json::to_value(level).unwrap();
        app.sessions_mut()
            .restore_session(serde_json::from_value(wire).unwrap());
        let session_id = session.id().to_string();
        let foreign_id = foreign.id().to_string();
        let app = Arc::new(Mutex::new(app));
        let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

        // 1. Pre-lane GetSessionState (`projected_session_state_response` + `redact_response_for_user`)
        // preserves collaboration_agent_counts and redacts Private foreign live activity.
        assert!(
            !router
                .provider_launch_pending
                .has_unsettled_launch(
                    &session_id,
                    &router.session_projection,
                    &router.provider_run_projection,
                )
                .await,
            "pre-lane GetSessionState must take the projected path"
        );
        let pre_lane_request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
            session_id: session_id.clone(),
        });
        let pre_lane_command = KernelCommand::from_local_request(
            "pre-lane-state-redaction",
            None,
            None,
            &pre_lane_request,
        );
        let LocalDaemonResponse::SessionState {
            session: direct_session,
            agent_activity: direct_activity,
            ..
        } = router
            .dispatch(pre_lane_command, pre_lane_request)
            .await
            .unwrap()
        else {
            panic!("expected pre-lane SessionState");
        };
        let counts = direct_session
            .collaboration_agent_counts()
            .expect("projected_session_state_response must preserve collaboration_agent_counts");
        assert_eq!(counts.owned_agent_count, 1);
        assert_eq!(counts.other_user_agent_count, 1);
        assert_eq!(counts.total_agent_count, 2);
        let direct_foreign = direct_session
            .agents()
            .iter()
            .find(|agent| agent.id() == foreign_id)
            .expect("foreign agent present in roster");
        assert_eq!(
            direct_foreign.visible_in_freeform(),
            level.can_view_agent_trace()
        );
        assert_eq!(
            direct_activity.contains_key(&foreign_id),
            level.can_view_agent_trace()
        );
        if level == crate::session::CollaborationLevel::Private {
            assert_eq!(direct_foreign.state(), crate::agent::AgentState::Idle);
            assert!(!direct_foreign.is_processing());
        } else {
            assert_eq!(direct_foreign.state(), crate::agent::AgentState::Working);
            assert!(direct_foreign.is_processing());
        }

        // 2. Pre-lane ListAgents must redact Private foreign live activity.
        let list_request = LocalDaemonRequest::ListAgents(ListAgentsRequest {
            session_id: session_id.clone(),
        });
        let list_command =
            KernelCommand::from_local_request("pre-lane-list-redaction", None, None, &list_request);
        let LocalDaemonResponse::AgentsListed { agents } =
            router.dispatch(list_command, list_request).await.unwrap()
        else {
            panic!("expected AgentsListed");
        };
        let listed_foreign = agents
            .iter()
            .find(|agent| agent.id() == foreign_id)
            .expect("foreign handle listed");
        assert_eq!(
            listed_foreign.visible_in_freeform(),
            level.can_view_agent_trace()
        );
        if level == crate::session::CollaborationLevel::Private {
            assert_eq!(listed_foreign.state(), crate::agent::AgentState::Idle);
            assert!(!listed_foreign.is_processing());
        } else {
            assert_eq!(listed_foreign.state(), crate::agent::AgentState::Working);
            assert!(listed_foreign.is_processing());
        }

        // 3. Fallback GetSessionState (unsettled Starting launch) must also redact Private foreign live activity.
        let starting_run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            format!("starting-private-run-{level:?}"),
            session_id.clone(),
            Some(owner.id().to_string()),
            "dev-stub".to_string(),
        );
        {
            let guard = app.lock().await;
            guard
                .sessions_mut()
                .set_active_provider_run(&session_id, Some(starting_run.id().to_string()))
                .unwrap();
        }
        router.provider_run_projection.update(starting_run);
        router
            .runtime_state
            .session_for_state_read(&session_id)
            .unwrap();
        router
            .provider_launch_pending
            .insert_for_tests(session_id.clone())
            .await;
        assert!(
            router
                .provider_launch_pending
                .has_unsettled_launch(
                    &session_id,
                    &router.session_projection,
                    &router.provider_run_projection,
                )
                .await,
            "fallback GetSessionState must take the unsettled launch path"
        );
        let state_request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
            session_id: session_id.clone(),
        });
        let state_command = KernelCommand::from_local_request(
            "fallback-state-redaction",
            None,
            None,
            &state_request,
        );
        let LocalDaemonResponse::SessionState {
            session: fallback_session,
            agent_activity: fallback_activity,
            ..
        } = router.dispatch(state_command, state_request).await.unwrap()
        else {
            panic!("expected fallback SessionState");
        };
        let fallback_foreign = fallback_session
            .agents()
            .iter()
            .find(|agent| agent.id() == foreign_id)
            .expect("foreign handle in fallback SessionState");
        assert_eq!(
            fallback_foreign.visible_in_freeform(),
            level.can_view_agent_trace()
        );
        assert_eq!(
            fallback_activity.contains_key(&foreign_id),
            level.can_view_agent_trace()
        );
        if level == crate::session::CollaborationLevel::Private {
            assert_eq!(fallback_foreign.state(), crate::agent::AgentState::Idle);
            assert!(!fallback_foreign.is_processing());
        } else {
            assert_eq!(fallback_foreign.state(), crate::agent::AgentState::Working);
            assert!(fallback_foreign.is_processing());
        }
    }
}

#[tokio::test]
async fn list_sessions_uses_warmed_projection_without_app_lock() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-list-warm", None, None, &list_request);
    router
        .dispatch(list_command, list_request)
        .await
        .expect("initial list should warm the projection");

    let app_guard = app.lock().await;
    let projected_list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let projected_list_command = KernelCommand::from_local_request(
        "cmd-list-projection",
        None,
        None,
        &projected_list_request,
    );
    let list_router = router.clone();
    let list_task = tokio::spawn(async move {
        list_router
            .dispatch(projected_list_command, projected_list_request)
            .await
    });

    tokio::task::yield_now().await;
    assert!(
        list_task.is_finished(),
        "warmed ListSessions should be served from the session list projection without app lock access"
    );

    drop(app_guard);
    let list_response = list_task
        .await
        .expect("list task should join")
        .expect("list should resolve");
    match list_response {
        LocalDaemonResponse::SessionsListed { sessions } => {
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].id(), session_id);
        }
        _ => panic!("unexpected list response"),
    }
}

#[tokio::test]
async fn get_session_state_uses_list_warmed_projection_without_app_lock() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-list-state-warm", None, None, &list_request);
    router
        .dispatch(list_command, list_request)
        .await
        .expect("initial list should hydrate per-session projection entries");

    let app_guard = app.lock().await;
    let state_request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
        session_id: session_id.clone(),
    });
    let state_command =
        KernelCommand::from_local_request("cmd-list-state-projection", None, None, &state_request);
    let state_router = router.clone();
    let state_task =
        tokio::spawn(async move { state_router.dispatch(state_command, state_request).await });

    assert_finishes_without_app_lock(&state_task, "ListSessions warm-up should hydrate GetSessionState projection entries without app lock access").await;

    drop(app_guard);
    let state_response = state_task
        .await
        .expect("state task should join")
        .expect("state should resolve");
    match state_response {
        LocalDaemonResponse::SessionState { session, .. } => {
            assert_eq!(session.id(), session_id);
        }
        _ => panic!("unexpected state response"),
    }
}

#[tokio::test]
async fn missing_session_state_uses_list_warmed_projection_without_app_lock() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-list-missing-state-warm", None, None, &list_request);
    router
        .dispatch(list_command, list_request)
        .await
        .expect("initial list should warm empty session projection");

    let app_guard = app.lock().await;
    let state_request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
        session_id: "missing-session".to_string(),
    });
    let state_command = KernelCommand::from_local_request(
        "cmd-missing-state-projection",
        None,
        None,
        &state_request,
    );
    let state_router = router.clone();
    let state_task =
        tokio::spawn(async move { state_router.dispatch(state_command, state_request).await });

    let error = timeout(Duration::from_millis(100), state_task)
        .await
        .expect("missing state should not wait for the app lock")
        .expect("state task should join")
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
async fn resolve_session_uses_warmed_projection_without_app_lock() {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let session_prefix = session_id[..8].to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-resolve-warm", None, None, &list_request);
    router
        .dispatch(list_command, list_request)
        .await
        .expect("initial list should warm visible session projection entries");

    let app_guard = app.lock().await;
    let resolve_request = LocalDaemonRequest::ResolveSession(ResolveSessionRequest {
        session_ref: session_prefix,
        workspace_id: Some("workspace".to_string()),
    });
    let resolve_command =
        KernelCommand::from_local_request("cmd-resolve-projection", None, None, &resolve_request);
    let resolve_router = router.clone();
    let resolve_task = tokio::spawn(async move {
        resolve_router
            .dispatch(resolve_command, resolve_request)
            .await
    });

    tokio::task::yield_now().await;
    assert!(
        resolve_task.is_finished(),
        "warmed ResolveSession should return from session projection without app lock access"
    );

    drop(app_guard);
    let resolve_response = resolve_task
        .await
        .expect("resolve task should join")
        .expect("resolve should succeed");
    match resolve_response {
        LocalDaemonResponse::SessionResolved { session } => {
            assert_eq!(session.id(), session_id);
        }
        _ => panic!("unexpected resolve response"),
    }
}

#[tokio::test]
async fn missing_resolve_session_uses_warmed_projection_without_app_lock() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-resolve-missing-warm", None, None, &list_request);
    router
        .dispatch(list_command, list_request)
        .await
        .expect("initial list should warm empty session projection");

    let app_guard = app.lock().await;
    let resolve_request = LocalDaemonRequest::ResolveSession(ResolveSessionRequest {
        session_ref: "missing-session".to_string(),
        workspace_id: None,
    });
    let resolve_command = KernelCommand::from_local_request(
        "cmd-resolve-missing-projection",
        None,
        None,
        &resolve_request,
    );
    let resolve_router = router.clone();
    let resolve_task = tokio::spawn(async move {
        resolve_router
            .dispatch(resolve_command, resolve_request)
            .await
    });

    let error = timeout(Duration::from_millis(100), resolve_task)
        .await
        .expect("missing resolve should not wait for the app lock")
        .expect("resolve task should join")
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
async fn missing_session_inspection_uses_warmed_projection_without_app_lock() {
    let app = Arc::new(Mutex::new(
        DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
    ));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_command =
        KernelCommand::from_local_request("cmd-inspection-missing-warm", None, None, &list_request);
    router
        .dispatch(list_command, list_request)
        .await
        .expect("initial list should warm empty session projection");

    let app_guard = app.lock().await;
    let inspection_request = LocalDaemonRequest::ListAgents(ListAgentsRequest {
        session_id: "missing-session".to_string(),
    });
    let inspection_command = KernelCommand::from_local_request(
        "cmd-inspection-missing-projection",
        None,
        None,
        &inspection_request,
    );
    let inspection_router = router.clone();
    let inspection_task = tokio::spawn(async move {
        inspection_router
            .dispatch(inspection_command, inspection_request)
            .await
    });

    let error = timeout(Duration::from_millis(100), inspection_task)
        .await
        .expect("missing inspection should not wait for the app lock")
        .expect("inspection task should join")
        .expect_err("missing session should fail");
    drop(app_guard);

    match error {
        DaemonError::SessionNotFound { session_id } => {
            assert_eq!(session_id, "missing-session");
        }
        error => panic!("unexpected error: {error}"),
    }
}

fn session_inspection_projection_setup() -> (
    Arc<Mutex<DaemonApp>>,
    Box<CommandRouter>,
    String,
    crate::test_support::TestWorktree,
) {
    let worktree = crate::test_support::TestWorktree::new("session-inspection-projection");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, _default_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let session_id = session.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = Box::new(CommandRouter::with_interactive_capacity(
        Arc::clone(&app),
        1,
    ));
    (app, router, session_id, worktree)
}

fn spawn_session_inspection_request(
    router: &CommandRouter,
    command_id: &'static str,
    request: LocalDaemonRequest,
) -> tokio::task::JoinHandle<Result<LocalDaemonResponse, DaemonError>> {
    let command = KernelCommand::from_local_request(command_id, None, None, &request);
    let router = router.clone();
    tokio::spawn(async move { router.dispatch(command, request).await })
}

#[tokio::test]
async fn session_inspection_reads_use_warmed_projection_without_app_lock() {
    let (app, router, session_id, _worktree) = session_inspection_projection_setup();

    let spawn_request = LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
        instructions: None,
        initial_task: None,
        peer_spawn: None,
        max_context_tokens: None,
        no_subscribe: false,
        account_profile: None,
        session_id: session_id.clone(),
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
    });
    let spawn_command =
        KernelCommand::from_local_request("cmd-inspection-spawn", None, None, &spawn_request);
    router
        .dispatch(spawn_command, spawn_request)
        .await
        .expect("spawn should refresh the session projection");

    let create_workflow_request = LocalDaemonRequest::CreateWorkflow(CreateWorkflowRequest {
        session_id: session_id.clone(),
        alias: Some("inspection".to_string()),
    });
    let create_workflow_command = KernelCommand::from_local_request(
        "cmd-inspection-workflow",
        None,
        None,
        &create_workflow_request,
    );
    let workflow_id = match router
        .dispatch(create_workflow_command, create_workflow_request)
        .await
        .expect("workflow should create")
    {
        LocalDaemonResponse::WorkflowCreated { workflow, .. } => workflow.id().to_string(),
        _ => panic!("unexpected workflow response"),
    };

    let app_guard = app.lock().await;
    let list_agents_task = spawn_session_inspection_request(
        &router,
        "cmd-inspection-agents",
        LocalDaemonRequest::ListAgents(ListAgentsRequest {
            session_id: session_id.clone(),
        }),
    );
    let list_workflows_task = spawn_session_inspection_request(
        &router,
        "cmd-inspection-workflows",
        LocalDaemonRequest::ListWorkflows(ListWorkflowsRequest {
            session_id: session_id.clone(),
            include_archived: false,
        }),
    );
    let resolve_workflow_task = spawn_session_inspection_request(
        &router,
        "cmd-inspection-resolve-workflow",
        LocalDaemonRequest::ResolveWorkflow(ResolveWorkflowRequest {
            session_id: session_id.clone(),
            workflow_ref: "inspection".to_string(),
        }),
    );
    let list_runs_task = spawn_session_inspection_request(
        &router,
        "cmd-inspection-runs",
        LocalDaemonRequest::ListWorkflowRuns(ListWorkflowRunsRequest {
            session_id: session_id.clone(),
            workflow_ref: Some("inspection".to_string()),
            cursor: None,
            limit: None,
        }),
    );
    let list_watchdogs_task = spawn_session_inspection_request(
        &router,
        "cmd-inspection-watchdogs",
        LocalDaemonRequest::ListWorkflowWatchdogs(ListWorkflowWatchdogsRequest {
            session_id: session_id.clone(),
            workflow_ref: Some("inspection".to_string()),
        }),
    );

    tokio::task::yield_now().await;
    assert!(list_agents_task.is_finished());
    assert!(list_workflows_task.is_finished());
    assert!(resolve_workflow_task.is_finished());
    assert!(list_runs_task.is_finished());
    assert!(list_watchdogs_task.is_finished());
    drop(app_guard);

    match list_agents_task
        .await
        .expect("list agents task should join")
        .expect("agents should list")
    {
        LocalDaemonResponse::AgentsListed { agents } => {
            assert_eq!(agents.len(), 2);
        }
        _ => panic!("unexpected agents response"),
    }
    match list_workflows_task
        .await
        .expect("list workflows task should join")
        .expect("workflows should list")
    {
        LocalDaemonResponse::WorkflowsListed { workflows } => {
            assert_eq!(workflows.len(), 1);
            assert_eq!(workflows[0].id(), workflow_id);
        }
        _ => panic!("unexpected workflows response"),
    }
    match resolve_workflow_task
        .await
        .expect("resolve workflow task should join")
        .expect("workflow should resolve")
    {
        LocalDaemonResponse::WorkflowResolved { workflow } => {
            assert_eq!(workflow.id(), workflow_id);
        }
        _ => panic!("unexpected workflow resolve response"),
    }
    match list_runs_task
        .await
        .expect("list runs task should join")
        .expect("workflow runs should list")
    {
        LocalDaemonResponse::WorkflowRunsListed { workflow_runs, .. } => {
            assert!(workflow_runs.is_empty());
        }
        _ => panic!("unexpected workflow runs response"),
    }
    match list_watchdogs_task
        .await
        .expect("list watchdogs task should join")
        .expect("workflow watchdogs should list")
    {
        LocalDaemonResponse::WorkflowWatchdogsListed { watchdogs } => {
            assert!(watchdogs.is_empty());
        }
        _ => panic!("unexpected workflow watchdogs response"),
    }
}

#[test]
fn warmed_session_list_projection_tracks_create_and_delete_responses() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_stack_size(crate::runtime_transport::KERNEL_RUNTIME_THREAD_STACK_SIZE)
        .enable_all()
        .build()
        .expect("projection test runtime should build");
    runtime
        .block_on(runtime.spawn(async {
            let app = Arc::new(Mutex::new(
                DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot"),
            ));
            let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

            let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
            let list_command =
                KernelCommand::from_local_request("cmd-list-empty", None, None, &list_request);
            router
                .dispatch(list_command, list_request)
                .await
                .expect("initial list should warm an empty projection");

            let worktree = crate::test_support::TestWorktree::new("workspace-list-projection");
            let create_request = LocalDaemonRequest::CreateSession(worktree.session_request());
            let create_command = KernelCommand::from_local_request(
                "cmd-create-for-list",
                None,
                None,
                &create_request,
            );
            let created_session_id = match router
                .dispatch(create_command, create_request)
                .await
                .expect("create should succeed")
            {
                LocalDaemonResponse::SessionCreated { session, .. } => session.id().to_string(),
                _ => panic!("unexpected create response"),
            };

            let app_guard = app.lock().await;
            let projected_list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
            let projected_list_command = KernelCommand::from_local_request(
                "cmd-list-after-create",
                None,
                None,
                &projected_list_request,
            );
            let list_router = router.clone();
            let list_task = tokio::spawn(async move {
                list_router
                    .dispatch(projected_list_command, projected_list_request)
                    .await
            });
            let list_response = timeout(Duration::from_secs(1), list_task)
                .await
                .expect("projected list after create should not wait for the app lock")
                .expect("list task should join")
                .expect("list should resolve");
            drop(app_guard);
            match list_response {
                LocalDaemonResponse::SessionsListed { sessions } => {
                    assert_eq!(sessions.len(), 1);
                    assert_eq!(sessions[0].id(), created_session_id);
                }
                _ => panic!("unexpected list response"),
            }

            let delete_request = LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
                session_ref: created_session_id.clone(),
                workspace_id: None,
            });
            let delete_command = KernelCommand::from_local_request(
                "cmd-delete-for-list",
                None,
                None,
                &delete_request,
            );
            router
                .dispatch(delete_command, delete_request)
                .await
                .expect("delete should succeed");

            let app_guard = app.lock().await;
            let projected_list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
            let projected_list_command = KernelCommand::from_local_request(
                "cmd-list-after-delete",
                None,
                None,
                &projected_list_request,
            );
            let list_router = router.clone();
            let list_task = tokio::spawn(async move {
                list_router
                    .dispatch(projected_list_command, projected_list_request)
                    .await
            });
            let list_response = timeout(Duration::from_secs(1), list_task)
                .await
                .expect("projected list after delete should not wait for the app lock")
                .expect("list task should join")
                .expect("list should resolve");
            drop(app_guard);
            match list_response {
                LocalDaemonResponse::SessionsListed { sessions } => {
                    assert!(sessions.is_empty());
                }
                _ => panic!("unexpected list response"),
            }
        }))
        .expect("projection test task should join");
}

#[tokio::test]
async fn delete_kernel_removes_current_kernel_sessions_from_projection() {
    let app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let session = app
        .sessions_mut()
        .create_session(CreateSessionRequest::new(
            "workspace-kernel-delete",
            "worktree-kernel-delete",
        ))
        .expect("session should create");
    let session_id = session.id().to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_response = router
        .dispatch(
            KernelCommand::from_local_request(
                "cmd-list-before-kernel-delete",
                None,
                None,
                &list_request,
            ),
            list_request,
        )
        .await
        .expect("list before kernel delete should resolve");
    match list_response {
        LocalDaemonResponse::SessionsListed { sessions } => {
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].id(), session_id);
        }
        _ => panic!("unexpected list response"),
    }

    let delete_request = LocalDaemonRequest::DeleteKernel(DeleteKernelRequest);
    let delete_response = router
        .dispatch(
            KernelCommand::from_local_request("cmd-delete-kernel", None, None, &delete_request),
            delete_request,
        )
        .await
        .expect("kernel delete should resolve");
    match delete_response {
        LocalDaemonResponse::KernelDeleted {
            deleted_sessions, ..
        } => assert_eq!(deleted_sessions.len(), 1),
        _ => panic!("unexpected kernel delete response"),
    }

    let list_request = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_response = router
        .dispatch(
            KernelCommand::from_local_request(
                "cmd-list-after-kernel-delete",
                None,
                None,
                &list_request,
            ),
            list_request,
        )
        .await
        .expect("list after kernel delete should resolve");
    match list_response {
        LocalDaemonResponse::SessionsListed { sessions } => assert!(sessions.is_empty()),
        _ => panic!("unexpected list response"),
    }
}

#[tokio::test]
async fn row2348_cold_resolve_session_does_not_clobber_focused_state_in_projection() {
    let worktree = crate::test_support::TestWorktree::new("row2348-cold-resolve-focused");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request().with_alias("cold-resolve-room"))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let workspace_id = session.workspace_id().to_string();
    assert_eq!(
        agent.state(),
        crate::agent::AgentState::Focused,
        "default room agent should start Focused"
    );

    let run = app
        .launch_provider(
            crate::provider::LaunchProviderRequest::new(
                &session_id,
                "dev-stub",
                "dev-stub",
                "default",
                "default",
            )
            .with_agent_id(&agent_id),
        )
        .expect("provider run should launch");
    let attachment_id = {
        let mut sessions = app.sessions_mut();
        app.attachments()
            .attach(
                &mut sessions,
                crate::attachment::AttachRequest::new(
                    &session_id,
                    "cli-row2348-cold-resolve",
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ),
            )
            .expect("attachment should attach")
            .id()
            .to_string()
    };
    let prepared = crate::session::PromptQueueItem::new(
        "pending-draft:row2348-cold-resolve",
        &attachment_id,
        &agent_id,
        "run a turn",
        crate::session::PromptStatus::Queued,
    );
    let outcome = app
        .prompt_owner_submit_prepared_prompt(&session_id, prepared, false)
        .expect("prompt should submit");
    let crate::session::PromptSubmissionOutcome::Started { prompt } = outcome else {
        panic!("expected prompt to start immediately");
    };
    app.mark_active_prompt_delivery(
        &session_id,
        &agent_id,
        prompt.id(),
        crate::session::DurablePromptDeliveryPhase::Delivered,
        Some(run.id().to_string()),
        run.provider_session_id().map(str::to_string),
    )
    .expect("prompt delivery should record");
    crate::transport::flow_control::note_prompt_started(&mut app, run.id());

    // Start with a cold CommandRouter whose SessionStateProjectionStore has not seen this Room.
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);

    // 1. Cold ResolveSession while busy must project Working/is_processing=true.
    let resolve_busy_req = LocalDaemonRequest::ResolveSession(ResolveSessionRequest {
        session_ref: "cold-resolve-room".to_string(),
        workspace_id: Some(workspace_id.clone()),
    });
    let resolve_busy = router
        .dispatch(
            KernelCommand::from_local_request(
                "cmd-cold-resolve-busy",
                None,
                None,
                &resolve_busy_req,
            ),
            resolve_busy_req,
        )
        .await
        .expect("cold ResolveSession while busy should succeed");
    let LocalDaemonResponse::SessionResolved { session: busy_room } = resolve_busy else {
        panic!("expected SessionResolved");
    };
    let busy_agent = busy_room
        .agents()
        .iter()
        .find(|item| item.id() == agent_id)
        .expect("agent present in cold ResolveSession");
    assert!(busy_agent.is_processing());
    assert_eq!(busy_agent.state(), crate::agent::AgentState::Working);

    // 2. Complete the turn without triggering an agent_store-backed projection rebuild.
    {
        let mut guard = app.lock().await;
        guard
            .prompt_owner_complete_active_prompt_only(&session_id, &agent_id)
            .expect("active prompt should complete");
        crate::transport::flow_control::clear_prompt_activity(&mut guard, run.id());
    }

    // 3. Subsequent ResolveSession, ListSessions, and ListAgents must preserve Focused (not Idle).
    let resolve_idle_req = LocalDaemonRequest::ResolveSession(ResolveSessionRequest {
        session_ref: "cold-resolve-room".to_string(),
        workspace_id: Some(workspace_id),
    });
    let LocalDaemonResponse::SessionResolved { session: idle_room } = router
        .dispatch(
            KernelCommand::from_local_request(
                "cmd-resolve-after-idle",
                None,
                None,
                &resolve_idle_req,
            ),
            resolve_idle_req,
        )
        .await
        .expect("ResolveSession after settlement should succeed")
    else {
        panic!("expected SessionResolved");
    };
    let idle_resolved_agent = idle_room
        .agents()
        .iter()
        .find(|item| item.id() == agent_id)
        .expect("agent present");
    assert!(!idle_resolved_agent.is_processing());
    assert_eq!(
        idle_resolved_agent.state(),
        crate::agent::AgentState::Focused,
        "cold ResolveSession must not overwrite canonical Focused state in session_projection"
    );

    let list_req = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let LocalDaemonResponse::SessionsListed { sessions } = router
        .dispatch(
            KernelCommand::from_local_request("cmd-list-after-idle", None, None, &list_req),
            list_req,
        )
        .await
        .expect("ListSessions after settlement should succeed")
    else {
        panic!("expected SessionsListed");
    };
    let listed_agent = sessions
        .iter()
        .find(|item| item.id() == session_id)
        .expect("session present")
        .agents()
        .iter()
        .find(|item| item.id() == agent_id)
        .expect("agent present");
    assert!(!listed_agent.is_processing());
    assert_eq!(listed_agent.state(), crate::agent::AgentState::Focused);

    let list_agents_req = LocalDaemonRequest::ListAgents(ListAgentsRequest {
        session_id: session_id.clone(),
    });
    let LocalDaemonResponse::AgentsListed { agents } = router
        .dispatch(
            KernelCommand::from_local_request(
                "cmd-list-agents-after-idle",
                None,
                None,
                &list_agents_req,
            ),
            list_agents_req,
        )
        .await
        .expect("ListAgents after settlement should succeed")
    else {
        panic!("expected AgentsListed");
    };
    let listed_only_agent = agents
        .iter()
        .find(|item| item.id() == agent_id)
        .expect("agent present");
    assert!(!listed_only_agent.is_processing());
    assert_eq!(listed_only_agent.state(), crate::agent::AgentState::Focused);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2841_frozen_sqlite_and_fenced_writer_still_serve_read_only_queries_and_return_write_error(
) {
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should bootstrap");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            "workspace-frozen",
            "worktree-frozen",
        ))
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "client-frozen",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should succeed");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let attachment_id = attachment.id().to_string();

    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 16);

    // Warm projections before freezing the SQLite connection.
    let list_req = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    router
        .dispatch(
            KernelCommand::from_local_request("cmd-warm-list", None, None, &list_req),
            list_req.clone(),
        )
        .await
        .expect("warm ListSessions should succeed");
    let state_req = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
        session_id: session_id.clone(),
    });
    router
        .dispatch(
            KernelCommand::from_local_request("cmd-warm-state", None, None, &state_req),
            state_req.clone(),
        )
        .await
        .expect("warm GetSessionState should succeed");

    // Hold the SQLite read connection on an OS thread to simulate frozen-disk pread64/WAL stalls.
    let store = router.runtime_state().durable_state_store().clone();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _guard = store
            .lock_connection("row2841.test_freeze")
            .expect("lock connection");
        let _ = locked_tx.send(());
        let _ = release_rx.recv();
    });
    locked_rx.recv().expect("sqlite connection locked");

    // While SQLite reads are blocked, read-only ListSessions and GetSessionState must still
    // complete promptly via bounded in-memory fallback without starving the 2 Tokio workers.
    let list_during_freeze = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        router.dispatch(
            KernelCommand::from_local_request("cmd-frozen-list", None, None, &list_req),
            list_req.clone(),
        ),
    )
    .await
    .expect("ListSessions must not hang when SQLite is frozen")
    .expect("ListSessions must succeed during freeze");
    assert!(matches!(
        list_during_freeze,
        LocalDaemonResponse::SessionsListed { ref sessions }
            if sessions.iter().any(|item| item.id() == session_id)
    ));

    let state_during_freeze = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        router.dispatch(
            KernelCommand::from_local_request("cmd-frozen-state", None, None, &state_req),
            state_req.clone(),
        ),
    )
    .await
    .expect("GetSessionState must not hang when SQLite is frozen")
    .expect("GetSessionState must succeed during freeze");
    assert!(matches!(
        state_during_freeze,
        LocalDaemonResponse::SessionState { ref session, .. } if session.id() == session_id
    ));

    let resolve_req = LocalDaemonRequest::ResolveSession(ResolveSessionRequest {
        session_ref: session_id.clone(),
        workspace_id: None,
    });
    let resolve_during_freeze = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        router.dispatch(
            KernelCommand::from_local_request("cmd-frozen-resolve", None, None, &resolve_req),
            resolve_req.clone(),
        ),
    )
    .await
    .expect("ResolveSession must not hang when SQLite is frozen")
    .expect("ResolveSession must succeed during freeze");
    assert!(matches!(
        resolve_during_freeze,
        LocalDaemonResponse::SessionResolved { ref session } if session.id() == session_id
    ));

    // After the durable writer times out and fences, read-only probes must still succeed
    // (never fail with durable_state.fenced) while a write returns an error promptly.
    router
        .runtime_state()
        .durable_state_store()
        .set_writer_fatal_for_test(true);

    let state_after_fence = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        router.dispatch(
            KernelCommand::from_local_request("cmd-fenced-state", None, None, &state_req),
            state_req,
        ),
    )
    .await
    .expect("GetSessionState must not hang after writer fence")
    .expect("GetSessionState must still serve in-memory state after writer fence");
    assert!(matches!(
        state_after_fence,
        LocalDaemonResponse::SessionState { ref session, .. } if session.id() == session_id
    ));

    let resolve_after_fence = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        router.dispatch(
            KernelCommand::from_local_request("cmd-fenced-resolve", None, None, &resolve_req),
            resolve_req,
        ),
    )
    .await
    .expect("ResolveSession must not hang after writer fence")
    .expect("ResolveSession must still serve in-memory state after writer fence");
    assert!(matches!(
        resolve_after_fence,
        LocalDaemonResponse::SessionResolved { ref session } if session.id() == session_id
    ));

    let prompt_req = LocalDaemonRequest::SubmitPrompt(crate::local::SubmitPromptRequest {
        session_id: session_id.clone(),
        attachment_id,
        target_agent_id: Some(agent_id),
        prompt: "hello frozen disk".to_string(),
        attachments: Vec::new(),
    });
    let write_err = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        router.dispatch(
            KernelCommand::from_local_request("cmd-fenced-prompt", None, None, &prompt_req),
            prompt_req,
        ),
    )
    .await
    .expect("SubmitPrompt error must arrive promptly when writer is fenced")
    .expect_err("SubmitPrompt must fail when durable writer is fenced");
    assert!(
        write_err.to_string().contains("durable_state")
            || write_err.to_string().contains("durable writer")
            || write_err.to_string().contains("state writer"),
        "unexpected error: {write_err}"
    );

    let _ = release_tx.send(());
    holder.join().expect("release holder");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn row2841_persist_current_local_agent_profile_does_not_hold_agent_store_lock_or_starve_tokio_worker(
) {
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (_session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let agent_id = agent.id().to_string();
    let provider = agent.provider().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 16);

    // Hold the durable SQLite connection so writer commits stall while enqueues succeed.
    let store = router.runtime_state().durable_state_store().clone();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let holder = std::thread::spawn(move || {
        let _guard = store
            .lock_connection("row2841.profile_freeze")
            .expect("lock connection");
        let _ = locked_tx.send(());
        let _ = release_rx.recv();
    });
    locked_rx.recv().expect("sqlite connection locked");

    let owned = router.runtime_state().owned.clone();
    let persist_agent_id = agent_id.clone();
    let persist_handle = tokio::task::spawn_blocking(move || {
        owned.persist_current_local_agent_profile(&persist_agent_id)
    });

    // Wait briefly so persist_current_local_agent_profile has enqueued under agent_store.read(),
    // dropped the lock, and is waiting on the stalled durable writer. A concurrent native
    // confirmation must acquire agent_store.write() immediately, enqueue after agent.updated,
    // and survive restart without being overwritten by the older agent.updated record.
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let agent_store = router.runtime_state().owned.agent_store.clone();
    let durable_store = router.runtime_state().durable_state_store().clone();
    let concurrent_agent_id = agent_id.clone();
    let concurrent_provider = provider.clone();
    let (native_enqueued_tx, native_enqueued_rx) = std::sync::mpsc::channel();
    let native_handle = tokio::task::spawn_blocking(move || {
        let result = agent_store.set_agent_runtime_profile_durably(
            &durable_store,
            &concurrent_agent_id,
            &concurrent_provider,
            Some("concurrent-confirmed-model".to_string()),
            None,
            None,
            crate::provider::ProviderResumeState::from_codex_thread_id("native-conv-row2841"),
            Some("provider-run-row2841"),
            Some("native confirmation during stalled persist"),
        );
        let _ = native_enqueued_tx.send(());
        result
    });

    // Verify neither persist_current_local_agent_profile nor set_agent_runtime_profile_durably
    // holds agent_store across durable writer waiting.
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let probe_store = router.runtime_state().owned.agent_store.clone();
    let lock_acquired = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        tokio::task::spawn_blocking(move || {
            let guard = probe_store.write();
            drop(guard);
        }),
    )
    .await
    .expect("agent_store write lock must not block while durable profile commits wait on writer");
    lock_acquired.expect("agent_store write lock task should join");

    let _ = release_tx.send(());
    holder.join().expect("release holder");

    let persisted = tokio::time::timeout(std::time::Duration::from_secs(3), persist_handle)
        .await
        .expect("persist task must finish once durable writer unblocks")
        .expect("persist task should join")
        .expect("persist_current_local_agent_profile should succeed");
    assert_eq!(persisted.id(), agent_id);

    let native_updated = tokio::time::timeout(std::time::Duration::from_secs(3), native_handle)
        .await
        .expect("native confirmation must finish once durable writer unblocks")
        .expect("native confirmation task should join")
        .expect("set_agent_runtime_profile_durably should succeed");
    assert_eq!(native_updated.model(), Some("concurrent-confirmed-model"));
    let _ = native_enqueued_rx.recv();

    // Verify that a failed durable profile commit never exposes uncommitted state in agent_store.
    router
        .runtime_state()
        .durable_state_store()
        .set_writer_fatal_for_test(true);
    let failed_update = router
        .runtime_state()
        .owned
        .agent_store
        .set_agent_runtime_profile_durably(
            router.runtime_state().durable_state_store(),
            &agent_id,
            &provider,
            Some("uncommitted-failed-model".to_string()),
            None,
            None,
            crate::provider::ProviderResumeState::from_codex_thread_id("uncommitted-conv"),
            Some("provider-run-failed"),
            Some("failed write must not mutate live agent_store"),
        );
    assert!(
        failed_update.is_err(),
        "fenced writer must reject profile write"
    );
    let live_after_failure = router
        .runtime_state()
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent remains readable");
    assert_eq!(
        live_after_failure.model(),
        Some("concurrent-confirmed-model"),
        "failed durable profile write must leave live agent_store at last committed state"
    );
    assert_eq!(
        live_after_failure.provider_resume_state().codex_thread_id(),
        Some("native-conv-row2841"),
    );

    // Restart from durable SQLite and verify the native confirmation's model and conversation
    // binding are preserved (FIFO order kept agent.updated ahead of agent.runtime_profile_updated).
    drop(router);
    let restarted = DaemonApp::bootstrap(config).expect("daemon should restart from durable state");
    let replayed = restarted
        .agents()
        .get_agent(&agent_id)
        .expect("restarted daemon should replay agent");
    assert_eq!(replayed.model(), Some("concurrent-confirmed-model"));
    assert_eq!(
        replayed.provider_resume_state().codex_thread_id(),
        Some("native-conv-row2841"),
        "native conversation binding must survive restart after concurrent profile persist"
    );
}
