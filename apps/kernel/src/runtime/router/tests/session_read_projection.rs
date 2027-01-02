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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2841_durable_resume_save_preserves_concurrent_runtime_fields_and_two_refused_saves_keep_disk_state(
) {
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let agent_id = agent.id().to_string();
    let provider = agent.provider().to_string();
    let account_profile = agent.provider_account_profile().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 16);

    // Mark agent Working + processing before starting the durable resume save.
    router
        .runtime_state()
        .owned
        .agent_store
        .set_agent_state(&agent_id, crate::agent::AgentState::Working)
        .expect("set working");
    router
        .runtime_state()
        .owned
        .agent_store
        .set_agent_processing(&agent_id, true)
        .expect("set processing");

    // Hold SQLite's write lock via a separate connection (`BEGIN IMMEDIATE`) so `chariox-durable`
    // blocks inside commit while `set_agent_provider_resume_state_durably` is in flight.
    let db_path = router
        .runtime_state()
        .durable_state_store()
        .path()
        .to_path_buf();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let writer_blocker = std::thread::spawn(move || {
        let conn = rusqlite::Connection::open(&db_path).expect("open sqlite for writer lock");
        conn.execute_batch("BEGIN IMMEDIATE;")
            .expect("acquire sqlite write lock");
        let _ = locked_tx.send(());
        let _ = release_rx.recv();
        let _ = conn.execute_batch("ROLLBACK;");
    });
    locked_rx.recv().expect("sqlite write lock acquired");

    let agent_store = router.runtime_state().owned.agent_store.clone();
    let durable_store = router.runtime_state().durable_state_store().clone();
    let save_agent_id = agent_id.clone();
    let save_provider = provider.clone();
    let save_account = account_profile.clone();
    let save_handle = tokio::task::spawn_blocking(move || {
        agent_store.set_agent_provider_resume_state_durably(
            &durable_store,
            &save_agent_id,
            crate::provider::ProviderResumeState::from_codex_thread_id("native-thread-preserved"),
            "provider-run-preserve",
            (&save_provider, &save_account),
        )
    });

    // Give `set_agent_provider_resume_state_durably` time to enter `append_event` and block on
    // SQLite's write lock, then mutate non-profile runtime fields concurrently.
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let live_store = router.runtime_state().owned.agent_store.clone();
    let live_agent_id = agent_id.clone();
    let mutate_ok = tokio::time::timeout(
        std::time::Duration::from_millis(500),
        tokio::task::spawn_blocking(move || {
            live_store
                .set_agent_state(&live_agent_id, crate::agent::AgentState::Idle)
                .expect("concurrent set_agent_state");
            live_store
                .set_agent_processing(&live_agent_id, false)
                .expect("concurrent set_agent_processing");
            live_store
                .set_parent_agent(
                    &live_agent_id,
                    Some(crate::agent::AgentRef::local("parent-row2841")),
                )
                .expect("concurrent set_parent_agent");
            live_store
                .alias_agent(&live_agent_id, Some("renamed-row2841".to_string()))
                .expect("concurrent alias_agent");
        }),
    )
    .await
    .expect("non-profile runtime updates must not block while durable profile save waits on disk");
    mutate_ok.expect("runtime mutation task should join");

    let _ = release_tx.send(());
    writer_blocker.join().expect("release sqlite writer lock");

    let saved = tokio::time::timeout(std::time::Duration::from_secs(5), save_handle)
        .await
        .expect("durable resume save must finish after writer unblocks")
        .expect("save task should join")
        .expect("set_agent_provider_resume_state_durably should succeed");
    assert_eq!(
        saved.provider_resume_state().codex_thread_id(),
        Some("native-thread-preserved")
    );
    let live = router
        .runtime_state()
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent exists");
    assert_eq!(
        live.state(),
        crate::agent::AgentState::Idle,
        "concurrent set_agent_state(Idle) must not be clobbered by durable resume save"
    );
    assert!(
        !live.is_processing(),
        "concurrent set_agent_processing(false) must not be clobbered by durable resume save"
    );
    assert_eq!(
        live.parent_agent_id(),
        Some("parent-row2841"),
        "concurrent set_parent_agent must not be clobbered by durable resume save"
    );
    assert_eq!(
        live.alias(),
        Some("renamed-row2841"),
        "concurrent alias_agent rename must not be clobbered by durable resume save"
    );
    assert_eq!(
        live.provider_resume_state().codex_thread_id(),
        Some("native-thread-preserved")
    );

    // Verify deferred turn-end profile persistence does NOT hold prompt_state_owner across disk
    // I/O (another agent's prompt state can still be read while apply_agent_profile_after_turn
    // waits on SQLite), and two refused saves across agent_profile_turn_end + service_store keep
    // live agent_store equal to the last committed state on disk.
    {
        let agent_store = router.runtime_state().owned.agent_store.clone();
        let mut guard = agent_store.write();
        let mut staged = guard.get_agent(&agent_id).expect("agent exists");
        staged.set_pending_profile(Some(crate::agent::PendingAgentProfile {
            provider: provider.clone(),
            account_profile: account_profile.clone(),
            model: Some("deferred-model-row2841".to_string()),
            effort: None,
            service_tier: None,
        }));
        guard.restore_agent(staged);
    }
    let db_path2 = router
        .runtime_state()
        .durable_state_store()
        .path()
        .to_path_buf();
    let (locked2_tx, locked2_rx) = std::sync::mpsc::channel();
    let (release2_tx, release2_rx) = std::sync::mpsc::channel();
    let writer_blocker2 = std::thread::spawn(move || {
        let conn = rusqlite::Connection::open(&db_path2).expect("open sqlite for writer lock 2");
        conn.execute_batch("BEGIN IMMEDIATE;")
            .expect("acquire sqlite write lock 2");
        let _ = locked2_tx.send(());
        let _ = release2_rx.recv();
        let _ = conn.execute_batch("ROLLBACK;");
    });
    locked2_rx.recv().expect("sqlite write lock 2 acquired");

    let owned_turn_end = router.runtime_state().owned.clone();
    let session_for_turn_end = session.clone();
    let turn_end_agent_id = agent_id.clone();
    let turn_end_handle = tokio::task::spawn_blocking(move || {
        owned_turn_end.apply_agent_profile_after_turn(&session_for_turn_end, &turn_end_agent_id)
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    let prompt_owner = router.runtime_state().owned.prompt_state_owner.clone();
    let session_probe = session.clone();
    let other_prompt_read = tokio::time::timeout(
        std::time::Duration::from_millis(300),
        tokio::task::spawn_blocking(move || {
            prompt_owner.active_prompt_for_agent(&session_probe, "other-agent-probe")
        }),
    )
    .await
    .expect(
        "prompt_state_owner must not be held while apply_agent_profile_after_turn waits on disk",
    );
    assert!(other_prompt_read
        .expect("prompt probe task should join")
        .is_none());

    let _ = release2_tx.send(());
    writer_blocker2
        .join()
        .expect("release sqlite writer lock 2");
    let applied = tokio::time::timeout(std::time::Duration::from_secs(5), turn_end_handle)
        .await
        .expect("apply_agent_profile_after_turn must finish after writer unblocks")
        .expect("turn_end task should join")
        .expect("apply_agent_profile_after_turn should succeed");
    assert!(applied);

    // Now test two consecutive refused saves across agent_profile_turn_end AND service_store.
    let committed_before_refusals = router
        .runtime_state()
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent exists before refusals");
    {
        let agent_store = router.runtime_state().owned.agent_store.clone();
        let mut guard = agent_store.write();
        let mut staged = guard.get_agent(&agent_id).expect("agent exists");
        staged.set_pending_profile(Some(crate::agent::PendingAgentProfile {
            provider: provider.clone(),
            account_profile: account_profile.clone(),
            model: Some("refused-turn-end-model".to_string()),
            effort: None,
            service_tier: None,
        }));
        guard.restore_agent(staged);
    }
    router
        .runtime_state()
        .durable_state_store()
        .set_writer_fatal_for_test(true);
    let refused_turn_end = router
        .runtime_state()
        .owned
        .apply_agent_profile_after_turn(&session, &agent_id);
    assert!(refused_turn_end.is_err());
    let refused_service_store = router
        .runtime_state()
        .owned
        .agent_store
        .set_agent_provider_resume_state_durably(
            router.runtime_state().durable_state_store(),
            &agent_id,
            crate::provider::ProviderResumeState::from_codex_thread_id("refused-conv-b"),
            "provider-run-refused-2",
            (&provider, &account_profile),
        );
    assert!(refused_service_store.is_err());

    let after_refusals = router
        .runtime_state()
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent readable after refusals");
    assert_eq!(after_refusals.model(), committed_before_refusals.model());
    assert_eq!(
        after_refusals.provider_resume_state().codex_thread_id(),
        Some("native-thread-preserved"),
        "two refused saves across turn_end and service_store must keep committed state"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn row2841_concurrent_rename_and_turn_end_during_disk_wait_stay_consistent_across_restart() {
    let config = DaemonConfig::for_tests();
    let mut app = DaemonApp::bootstrap(config.clone()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .expect("session should be created");
    let agent_id = agent.id().to_string();
    let owner_user_id = agent.owner_user_id().to_string();
    let provider = agent.provider().to_string();
    let account_profile = agent.provider_account_profile().to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 16);

    // 1. Concurrent `alias_agent` rename during a stalled durable resume save:
    //    both the rename AND the native session must survive a real restart from SQLite.
    let db_path = router
        .runtime_state()
        .durable_state_store()
        .path()
        .to_path_buf();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let writer_blocker = std::thread::spawn(move || {
        let conn = rusqlite::Connection::open(&db_path).expect("open sqlite for writer lock");
        conn.execute_batch("BEGIN IMMEDIATE;")
            .expect("acquire sqlite write lock");
        let _ = locked_tx.send(());
        let _ = release_rx.recv();
        let _ = conn.execute_batch("ROLLBACK;");
    });
    locked_rx.recv().expect("sqlite write lock acquired");

    let agent_store = router.runtime_state().owned.agent_store.clone();
    let durable_store = router.runtime_state().durable_state_store().clone();
    let save_agent_id = agent_id.clone();
    let save_provider = provider.clone();
    let save_account = account_profile.clone();
    let save_handle = tokio::task::spawn_blocking(move || {
        agent_store.set_agent_provider_resume_state_durably(
            &durable_store,
            &save_agent_id,
            crate::provider::ProviderResumeState::from_codex_thread_id("sess-with-rename"),
            "provider-run-rename",
            (&save_provider, &save_account),
        )
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;

    let rename_state = router.runtime_state().clone();
    let rename_session_id = session.id().to_string();
    let rename_agent_id = agent_id.clone();
    let rename_owner = owner_user_id.clone();
    let rename_handle = tokio::spawn(async move {
        rename_state
            .alias_agent(
                &rename_session_id,
                &rename_agent_id,
                &rename_owner,
                Some("renamed-during-wait".to_string()),
            )
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;

    let _ = release_tx.send(());
    writer_blocker.join().expect("release sqlite writer lock");

    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), save_handle)
        .await
        .expect("resume save finishes")
        .expect("resume save joins")
        .expect("resume save succeeds");
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), rename_handle)
        .await
        .expect("rename finishes")
        .expect("rename joins")
        .expect("rename succeeds");

    let live_after_rename = router
        .runtime_state()
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent exists");
    assert_eq!(live_after_rename.alias(), Some("renamed-during-wait"));
    assert_eq!(
        live_after_rename.provider_resume_state().codex_thread_id(),
        Some("sess-with-rename")
    );

    // 2. Turn ends during disk wait in `defer_active_agent_profile_update` (postponed):
    //    mirror the active prompt into `session_store` and pass that stale `get_session()`
    //    snapshot (matching production `update_agent_profile_with_selections`) so settling
    //    must consult `prompt_state_owner` rather than the stale `RuntimeSession` snapshot.
    let postpone_prompt = crate::session::PromptQueueItem::new(
        "prompt-row2841-postpone",
        "att-1",
        &agent_id,
        "work",
        crate::session::PromptStatus::Running,
    );
    let _ = router
        .runtime_state()
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(&session, postpone_prompt.clone(), false)
        .expect("submit active prompt");
    router
        .runtime_state()
        .owned
        .session_store
        .mirror_agent_prompt_state(
            session.id(),
            &agent_id,
            Some(postpone_prompt),
            std::collections::VecDeque::new(),
        )
        .expect("mirror active prompt into session_store");
    let defer_session = router
        .runtime_state()
        .owned
        .session_store
        .get_session(session.id())
        .expect("fetch session with mirrored active prompt");
    assert!(
        defer_session.active_prompt_for_agent(&agent_id).is_some(),
        "production defer_active_agent_profile_update receives a RuntimeSession snapshot with active_prompt_for_agent = Some"
    );

    let db_path2 = router
        .runtime_state()
        .durable_state_store()
        .path()
        .to_path_buf();
    let (locked2_tx, locked2_rx) = std::sync::mpsc::channel();
    let (release2_tx, release2_rx) = std::sync::mpsc::channel();
    let writer_blocker2 = std::thread::spawn(move || {
        let conn = rusqlite::Connection::open(&db_path2).expect("open sqlite for writer lock 2");
        conn.execute_batch("BEGIN IMMEDIATE;")
            .expect("acquire sqlite write lock 2");
        let _ = locked2_tx.send(());
        let _ = release2_rx.recv();
        let _ = conn.execute_batch("ROLLBACK;");
    });
    locked2_rx.recv().expect("sqlite write lock 2 acquired");

    let defer_state = router.runtime_state().clone();
    let defer_original = live_after_rename.clone();
    let defer_owner = owner_user_id.clone();
    let defer_provider = provider.clone();
    let defer_account = account_profile.clone();
    let defer_handle = tokio::spawn(async move {
        let mut context = crate::runtime::state::SettingsContext::person();
        context.at_turn_end = true;
        defer_state
            .defer_active_agent_profile_update(
                &defer_session,
                &defer_original,
                &defer_owner,
                crate::runtime::state::agent_profile_owned_state::AgentProfileSelections {
                    provider: Some(defer_provider),
                    account_profile: Some(defer_account),
                    model: Some("postponed-model-row2841".to_string()),
                    effort: None,
                    service_tier: None,
                    continue_limit: None,
                },
                &context,
            )
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert!(router
        .runtime_state()
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &agent_id)
        .is_some());

    let _ = release2_tx.send(());
    writer_blocker2
        .join()
        .expect("release sqlite writer lock 2");
    let defer_res = tokio::time::timeout(std::time::Duration::from_secs(5), defer_handle)
        .await
        .expect("defer finishes")
        .expect("defer joins")
        .expect("defer succeeds")
        .expect("defer must settle newly committed pending_profile directly when turn ends during disk wait");
    assert_eq!(
        defer_res.model(),
        Some("postponed-model-row2841"),
        "settled profile must apply postponed model immediately when turn ends during disk wait"
    );
    assert!(
        defer_res.pending_profile().is_none(),
        "pending_profile must not be left stranded on an idle agent after turn ends during disk wait"
    );
    let live_after_postpone = router
        .runtime_state()
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent exists");
    assert_eq!(live_after_postpone.model(), Some("postponed-model-row2841"));
    assert!(live_after_postpone.pending_profile().is_none());

    // 3. Turn ends during disk wait in `defer_active_agent_profile_update` (cancelled):
    //    because Part 2 settled `pending_profile` directly, prompt admission is already open
    //    without any manual `apply_agent_profile_after_turn` call. Start a new active turn,
    //    stage another pending profile, then cancel it while the turn ends during the disk wait;
    //    memory must follow the committed disk write (`pending_profile = None`).
    let _ = router
        .runtime_state()
        .owned
        .prompt_state_owner
        .submit_prepared_prompt(
            &session,
            crate::session::PromptQueueItem::new(
                "prompt-row2841-cancel",
                "att-1",
                &agent_id,
                "work",
                crate::session::PromptStatus::Running,
            ),
            false,
        )
        .expect("submit second active prompt");
    let before_stage_cancel = router
        .runtime_state()
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent exists");
    {
        let mut context = crate::runtime::state::SettingsContext::person();
        context.at_turn_end = true;
        let staged = router
            .runtime_state()
            .defer_active_agent_profile_update(
                &session,
                &before_stage_cancel,
                &owner_user_id,
                crate::runtime::state::agent_profile_owned_state::AgentProfileSelections {
                    provider: Some(provider.clone()),
                    account_profile: Some(account_profile.clone()),
                    model: Some("to-be-cancelled-model-row2841".to_string()),
                    effort: None,
                    service_tier: None,
                    continue_limit: None,
                },
                &context,
            )
            .await
            .expect("stage pending profile before cancel")
            .expect("turn is active");
        assert_eq!(
            staged
                .pending_profile()
                .and_then(|pending| pending.model.as_deref()),
            Some("to-be-cancelled-model-row2841")
        );
    }

    let db_path3 = router
        .runtime_state()
        .durable_state_store()
        .path()
        .to_path_buf();
    let (locked3_tx, locked3_rx) = std::sync::mpsc::channel();
    let (release3_tx, release3_rx) = std::sync::mpsc::channel();
    let writer_blocker3 = std::thread::spawn(move || {
        let conn = rusqlite::Connection::open(&db_path3).expect("open sqlite for writer lock 3");
        conn.execute_batch("BEGIN IMMEDIATE;")
            .expect("acquire sqlite write lock 3");
        let _ = locked3_tx.send(());
        let _ = release3_rx.recv();
        let _ = conn.execute_batch("ROLLBACK;");
    });
    locked3_rx.recv().expect("sqlite write lock 3 acquired");

    let cancel_state = router.runtime_state().clone();
    let cancel_session = session.clone();
    let cancel_original = router
        .runtime_state()
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent exists");
    let cancel_owner = owner_user_id.clone();
    let cancel_provider = provider.clone();
    let cancel_account = account_profile.clone();
    let cancel_model = Some("postponed-model-row2841".to_string());
    let cancel_handle = tokio::spawn(async move {
        let mut context = crate::runtime::state::SettingsContext::person();
        context.at_turn_end = true;
        cancel_state
            .defer_active_agent_profile_update(
                &cancel_session,
                &cancel_original,
                &cancel_owner,
                crate::runtime::state::agent_profile_owned_state::AgentProfileSelections {
                    provider: Some(cancel_provider),
                    account_profile: Some(cancel_account),
                    model: cancel_model,
                    effort: None,
                    service_tier: None,
                    continue_limit: None,
                },
                &context,
            )
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert!(router
        .runtime_state()
        .owned
        .prompt_state_owner
        .complete_active_prompt_only(&session, &agent_id)
        .is_some());

    let _ = release3_tx.send(());
    writer_blocker3
        .join()
        .expect("release sqlite writer lock 3");
    let cancel_res = tokio::time::timeout(std::time::Duration::from_secs(5), cancel_handle)
        .await
        .expect("cancel defer finishes")
        .expect("cancel defer joins")
        .expect("cancel defer succeeds")
        .expect("cancel defer returns committed agent with pending_profile cleared");
    assert!(cancel_res.pending_profile().is_none());
    let live_after_cancel = router
        .runtime_state()
        .owned
        .agent_store
        .get_agent(&agent_id)
        .expect("agent exists");
    assert!(
        live_after_cancel.pending_profile().is_none(),
        "cancelled pending_profile must clear in memory even when turn ended during disk wait"
    );

    // 4. Real restart from SQLite: rename, native session, and cleared pending_profile all survive.
    drop(router);
    let restarted = DaemonApp::bootstrap(config).expect("daemon should restart from durable state");
    let replayed = restarted
        .agents()
        .get_agent(&agent_id)
        .expect("restarted daemon should replay agent");
    assert_eq!(
        replayed.alias(),
        Some("renamed-during-wait"),
        "rename completed during stalled durable resume save must survive restart"
    );
    assert_eq!(
        replayed.provider_resume_state().codex_thread_id(),
        Some("sess-with-rename"),
        "native session saved concurrently with rename must survive restart"
    );
    assert!(
        replayed.pending_profile().is_none(),
        "cancelled pending_profile must remain cleared after restart"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn row2841_pinned_durable_connection_does_not_starve_tokio_workers_during_maintenance_and_reads(
) {
    let worktree = crate::test_support::TestWorktree::new("row2841-pinned-conn-2worker");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request().with_alias("pinned-conn-room"))
        .expect("session should be created");
    let session_id = session.id().to_string();
    let agent_id = agent.id().to_string();
    let workspace_id = session.workspace_id().to_string();
    let attachment_id = {
        let mut sessions = app.sessions_mut();
        app.attachments()
            .attach(
                &mut sessions,
                crate::attachment::AttachRequest::new(
                    &session_id,
                    "cli-row2841-pinned-conn",
                    crate::attachment::ClientCapabilityLevel::FullTerminal,
                ),
            )
            .expect("attachment should attach")
            .id()
            .to_string()
    };

    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let store = router.runtime_state().durable_state_store().clone();

    // Hold durable_state_store.connection on a background thread to simulate a pure SQLite
    // pread64 stuck in Dsl (e.g. ext4 relatime touch_atime on a frozen volume).
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let store_for_pin = store.clone();
    let pin_thread = std::thread::spawn(move || {
        let _guard = store_for_pin
            .lock_connection("test.pinned_reader")
            .expect("lock durable connection");
        let _ = locked_tx.send(());
        let _ = release_rx.recv();
    });
    locked_rx.recv().expect("durable connection pinned");

    // Start background maintenance, lifecycle sweep, wake tick, and finished-task publisher
    // concurrently on a 2-worker Tokio runtime. None of these may pin a Tokio core worker.
    let wake_state = router.runtime_state().clone();
    let wake_task = tokio::spawn(async move {
        let _ = wake_state
            .tick_agent_wakes(crate::session::unix_epoch_ms(), true)
            .await;
    });
    let pub_state = router.runtime_state().clone();
    let pub_task = tokio::spawn(async move {
        pub_state.run_finished_task_publisher().await;
    });
    router.runtime_state().schedule_agent_lifecycle_sweep();

    let maint_router = router.clone();
    let maint_task = tokio::spawn(async move {
        maint_router.pump_transport_runtime().await;
    });

    // Give all four background tasks (transport_maintenance, lifecycle sweep, wake tick,
    // finished-task publisher) a moment to hit their blocking durable_state_store calls.
    // On a 2-worker Tokio runtime, if any two of them blocked a core worker synchronously,
    // every command below would starve and time out.
    tokio::time::sleep(std::time::Duration::from_millis(120)).await;

    // All three read-only queries must still complete promptly on the 2-worker runtime.
    let list_req = LocalDaemonRequest::ListSessions(ListSessionsRequest);
    let list_res = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        router.dispatch(
            KernelCommand::from_local_request("cmd-row2841-pin-list", None, None, &list_req),
            list_req,
        ),
    )
    .await
    .expect("ListSessions must not starve while durable connection is pinned")
    .expect("ListSessions succeeds");
    assert!(matches!(
        list_res,
        LocalDaemonResponse::SessionsListed { .. }
    ));

    let state_req = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
        session_id: session_id.clone(),
    });
    let state_res = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        router.dispatch(
            KernelCommand::from_local_request("cmd-row2841-pin-state", None, None, &state_req),
            state_req,
        ),
    )
    .await
    .expect("GetSessionState must not starve while durable connection is pinned")
    .expect("GetSessionState succeeds");
    assert!(matches!(
        state_res,
        LocalDaemonResponse::SessionState { .. }
    ));

    let resolve_req = LocalDaemonRequest::ResolveSession(ResolveSessionRequest {
        session_ref: "pinned-conn-room".to_string(),
        workspace_id: Some(workspace_id),
    });
    let resolve_res = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        router.dispatch(
            KernelCommand::from_local_request("cmd-row2841-pin-resolve", None, None, &resolve_req),
            resolve_req,
        ),
    )
    .await
    .expect("ResolveSession must not starve while durable connection is pinned")
    .expect("ResolveSession succeeds");
    assert!(matches!(
        resolve_res,
        LocalDaemonResponse::SessionResolved { .. }
    ));

    // A fenced prompt.submit must also be polled and rejected promptly (not wedged behind
    // starved core workers).
    store.set_writer_fatal_for_test(true);
    let submit_req = LocalDaemonRequest::SubmitPrompt(SubmitPromptRequest {
        session_id: session_id.clone(),
        attachment_id,
        target_agent_id: Some(agent_id),
        prompt: "ping while connection pinned".to_string(),
        attachments: Vec::new(),
    });
    let submit_err = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        router.dispatch(
            KernelCommand::from_local_request("cmd-row2841-pin-submit", None, None, &submit_req),
            submit_req,
        ),
    )
    .await
    .expect("fenced SubmitPrompt must complete promptly while durable connection is pinned")
    .expect_err("fenced SubmitPrompt must fail");
    assert!(
        submit_err.to_string().contains("durable_state.fenced"),
        "expected durable_state.fenced, got: {submit_err}"
    );

    pub_task.abort();
    maint_task.abort();
    let _ = release_tx.send(());
    pin_thread.join().expect("release pinned connection");
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), wake_task).await;
}
