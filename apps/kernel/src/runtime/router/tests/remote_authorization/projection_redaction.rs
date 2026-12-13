use super::*;

#[tokio::test]
async fn remote_session_projection_redacts_other_users_private_agent_and_workflow_state() {
    let worktree = crate::test_support::TestWorktree::new("redaction");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let session = app
        .sessions_mut()
        .create_session(worktree.session_request())
        .expect("session should be created");
    let session_id = session.id().to_string();
    let (_, invite) = app
        .sessions_mut()
        .create_session_invite(
            &session_id,
            "invite-user-2".to_string(),
            DEFAULT_LOCAL_USER_ID.to_string(),
            None,
            Some(1),
            crate::session::CollaborationLevel::Private,
        )
        .expect("invite should be created");
    app.sessions_mut()
        .join_session_invite(&session_id, invite.invite_id(), "user-2".to_string(), 1)
        .expect("user should join session");
    let local_agent = spawn_test_agent(&mut app, &session_id, "local-owned", "dev-stub");
    let extra_local_agent =
        spawn_test_agent(&mut app, &session_id, "local-owned-extra", "dev-stub");
    let user_two_agent = crate::app::KernelSessionService::new(&mut app)
        .spawn_agent(
            CreateAgentRequest::new(&session_id, "dev-stub")
                .with_alias("user-two-owned")
                .with_owner_user_id("user-2"),
        )
        .expect("user two agent should be created");
    let workflow = app
        .sessions_mut()
        .create_workflow(&session_id, Some("redaction-flow".to_string()))
        .expect("workflow should be created");
    let workflow_id = workflow.id().to_string();
    let local_node = app
        .sessions_mut()
        .add_workflow_node_owned(
            &session_id,
            &workflow_id,
            local_agent.id(),
            DEFAULT_LOCAL_USER_ID.to_string(),
            DEFAULT_LOCAL_USER_ID.to_string(),
            "local public".to_string(),
        )
        .expect("local node should be created");
    app.sessions_mut()
        .update_workflow_node_instructions(
            &session_id,
            &workflow_id,
            local_node.id(),
            Some("local private prompt".to_string()),
        )
        .expect("local node instructions should update");
    let user_two_placed_local_node = app
        .sessions_mut()
        .add_workflow_node_owned(
            &session_id,
            &workflow_id,
            extra_local_agent.id(),
            DEFAULT_LOCAL_USER_ID.to_string(),
            "user-2".to_string(),
            "user two placed local public".to_string(),
        )
        .expect("user two placed local node should be created");
    app.sessions_mut()
        .update_workflow_node_instructions(
            &session_id,
            &workflow_id,
            user_two_placed_local_node.id(),
            Some("user two graph prompt".to_string()),
        )
        .expect("user two placed node instructions should update");
    let user_two_node = app
        .sessions_mut()
        .add_workflow_node_owned(
            &session_id,
            &workflow_id,
            user_two_agent.id(),
            "user-2".to_string(),
            "user-2".to_string(),
            "user two public".to_string(),
        )
        .expect("user two node should be created");
    app.sessions_mut()
        .update_workflow_node_instructions(
            &session_id,
            &workflow_id,
            user_two_node.id(),
            Some("user two private prompt".to_string()),
        )
        .expect("user two node instructions should update");
    let provider_run = launch_test_provider(
        &mut app,
        &session_id,
        local_agent.id(),
        "dev-stub",
        "dev-stub",
        "redaction-model",
    );
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    let state_request = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
        session_id: session_id.clone(),
    });
    let redacted_session = match router
        .dispatch(
            remote_command_for_request(&state_request, Some("user-2")),
            state_request,
        )
        .await
        .expect("member should read redacted session state")
    {
        LocalDaemonResponse::SessionState { session, .. } => session,
        other => panic!("unexpected session response: {other:?}"),
    };
    assert_eq!(redacted_session.agents().len(), 3);
    let redacted_local_agent = redacted_session
        .agents()
        .iter()
        .find(|agent| agent.id() == local_agent.id())
        .expect("other user's agent handle should remain workflow-selectable");
    assert_eq!(redacted_local_agent.provider(), "redacted");
    assert_eq!(redacted_local_agent.model(), None);
    assert!(!redacted_local_agent.visible_in_freeform());
    assert!(redacted_session.agents().iter().any(|agent| {
        agent.id() == extra_local_agent.id()
            && agent.provider() == "redacted"
            && agent.model().is_none()
            && !agent.visible_in_freeform()
    }));
    let visible_user_two_agent = redacted_session
        .agents()
        .iter()
        .find(|agent| agent.id() == user_two_agent.id())
        .expect("own agent should remain visible");
    assert!(visible_user_two_agent.visible_in_freeform());
    assert!(
        redacted_session.workflows().is_empty(),
        "Room state omits workflow graphs"
    );
    let get_workflow = LocalDaemonRequest::ResolveWorkflow(crate::local::ResolveWorkflowRequest {
        session_id: session_id.clone(),
        workflow_ref: workflow_id.clone(),
    });
    let LocalDaemonResponse::WorkflowResolved {
        workflow: redacted_workflow,
    } = router
        .dispatch(
            remote_command_for_request(&get_workflow, Some("user-2")),
            get_workflow,
        )
        .await
        .expect("member should read the redacted workflow graph")
    else {
        panic!("unexpected workflow response");
    };
    assert_eq!(redacted_workflow.id(), workflow_id);
    assert_eq!(redacted_workflow.nodes().len(), 3);
    let redacted_local_node = redacted_workflow
        .node(local_node.id())
        .expect("other user's node should remain visible");
    assert_eq!(redacted_local_node.public_label(), "local public");
    assert_eq!(redacted_local_node.instructions(), None);
    let visible_user_two_placed_local_node = redacted_workflow
        .node(user_two_placed_local_node.id())
        .expect("node inserted by user two should remain visible");
    assert_eq!(
        visible_user_two_placed_local_node.instructions(),
        Some("user two graph prompt")
    );
    let visible_user_two_node = redacted_workflow
        .node(user_two_node.id())
        .expect("own node should remain visible");
    assert_eq!(
        visible_user_two_node.instructions(),
        Some("user two private prompt")
    );

    let list_agents = LocalDaemonRequest::ListAgents(ListAgentsRequest {
        session_id: session_id.clone(),
    });
    match router
        .dispatch(
            remote_command_for_request(&list_agents, Some("user-2")),
            list_agents,
        )
        .await
        .expect("member should list workflow-selectable agent handles")
    {
        LocalDaemonResponse::AgentsListed { agents } => {
            assert_eq!(agents.len(), 3);
            let listed_local_agent = agents
                .iter()
                .find(|agent| agent.id() == local_agent.id())
                .expect("other user's redacted agent handle should be listed");
            assert_eq!(listed_local_agent.provider(), "redacted");
            assert_eq!(listed_local_agent.model(), None);
            assert!(!listed_local_agent.visible_in_freeform());
            assert!(agents.iter().any(|agent| {
                agent.id() == extra_local_agent.id()
                    && agent.provider() == "redacted"
                    && agent.model().is_none()
                    && !agent.visible_in_freeform()
            }));
            assert!(agents
                .iter()
                .any(|agent| { agent.id() == user_two_agent.id() && agent.visible_in_freeform() }));
        }
        other => panic!("unexpected agents response: {other:?}"),
    }

    let provider_request = LocalDaemonRequest::GetProviderRun(GetProviderRunRequest {
        provider_run_id: provider_run.id().to_string(),
    });
    assert_ownership_denied(
        router
            .dispatch(
                remote_command_for_request(&provider_request, Some("user-2")),
                provider_request,
            )
            .await
            .expect_err("other user should not read provider run"),
        "user-2",
        DEFAULT_LOCAL_USER_ID,
    );
}

#[test]
fn collaborator_room_list_responses_hide_owner_directory_but_keep_shared_sessions() {
    run_remote_authorization_large_stack_test(
        "waiting-directory-redaction",
        collaborator_room_list_directory_redaction_inner,
    );
}

async fn collaborator_room_list_directory_redaction_inner() {
    let worktree = crate::test_support::TestWorktree::new("waiting-directory-redaction");
    let mut config = DaemonConfig::for_tests();
    config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
        user_id: DEFAULT_LOCAL_USER_ID.into(),
        realm_id: "realm-1".into(),
        ..Default::default()
    });
    let app = DaemonApp::bootstrap(config).unwrap();
    let session = app
        .sessions_mut()
        .create_session(worktree.session_request())
        .unwrap();
    let session_id = session.id().to_string();
    let (_, invite) = app
        .sessions_mut()
        .create_session_invite(
            &session_id,
            "waiting-invite".into(),
            DEFAULT_LOCAL_USER_ID.into(),
            None,
            Some(1),
            crate::session::CollaborationLevel::Private,
        )
        .unwrap();
    app.sessions_mut()
        .join_session_invite(&session_id, invite.invite_id(), "viewer".into(), 1)
        .unwrap();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    router.remote_relay_inventory_projection.update(
        crate::local::RemoteMachineInventory {
            machines: vec![crate::local::RemoteMachineRecord {
                directory: None,
                machine_id: "private-machine".into(),
                machine_alias: Some("private-host".into()),
                os_machine_name: None,
                machine_name_chosen: false,
                display_name: "private-host".into(),
                trust_status: crate::local::RemoteMachineTrustStatus::Approved,
                presence: crate::local::RemoteMachinePresence::Online,
                pending: false,
                kernel_count: 1,
                available_providers: vec!["codex".into()],
                provider_accounts: vec![],
                kernels: Vec::new(),
            }],
            ..Default::default()
        },
        vec![chariox_relay::protocol::RelayKernelPresence {
            kernel_id: "private-kernel".into(),
            machine_id: "private-machine".into(),
            machine_alias: Some("private-host".into()),
            relay_alias: None,
            kernel_alias: Some("private-alias".into()),
            available_providers: vec!["codex".into()],
            provider_accounts: vec![],
            capabilities: vec![],
            accepting_remote_leases: false,
            leased_agent_count: 0,
            local_session_count: 5,
            public_key: "public-fixture-key".into(),
            local_protocol: None,
            kernel_started_at_ms: None,
        }],
    );
    for request in [LocalDaemonRequest::GetRoomListSnapshot(
        crate::local::GetRoomListSnapshotRequest,
    )] {
        let owner = router
            .dispatch(
                remote_command_for_request(&request, Some(DEFAULT_LOCAL_USER_ID)),
                request.clone(),
            )
            .await
            .unwrap();
        let owner = serde_json::to_value(owner).unwrap();
        assert!(owner.to_string().contains("private-kernel"));
        let viewer = router
            .dispatch(
                remote_command_for_request(&request, Some("viewer")),
                request,
            )
            .await
            .unwrap();
        let viewer = serde_json::to_value(viewer).unwrap();
        assert!(!viewer.to_string().contains("private-kernel"));
        assert!(!viewer.to_string().contains("private-machine"));
        assert!(viewer.to_string().contains(&session_id));
    }
    let request = LocalDaemonRequest::GetRoomListSnapshot(crate::local::GetRoomListSnapshotRequest);
    for (user, owns_directory) in [(DEFAULT_LOCAL_USER_ID, true), ("viewer", false)] {
        let mut caller = remote_command_for_request(&request, Some(user)).caller;
        for wrong_realm in [false, true] {
            if wrong_realm {
                caller.realm_id = Some("other-realm".into());
            }
            let visible = owns_directory && !wrong_realm;
            let snapshot = router
                .room_list_snapshot(user, Some(&caller))
                .await
                .unwrap();
            let body = serde_json::to_string(&snapshot).unwrap();
            assert_eq!(body.contains("private-kernel"), visible);
            assert_eq!(body.contains("private-machine"), visible);
            let mut projection =
                crate::transport::kernel_protocol::RoomListEventProjection::default();
            let events = serde_json::to_string(&projection.project(snapshot)).unwrap();
            assert!(!events.contains("private-kernel"));
            assert!(!events.contains("private-machine"));
            assert!(events.contains(&session_id));
            let machines = router.relay_remote_machines_snapshot(&caller).machines;
            assert_eq!(!machines.is_empty(), visible);
        }
    }
}

// MP-08 / MP-10 / MP-11: exercise the fast reads used by a real terminal attach.
#[test]
fn full_collaborator_fast_session_reads_redact_unreadable_provider_run() {
    run_remote_authorization_large_stack_test("full-attach-run", full_attach_run_visibility);
}

async fn full_attach_run_visibility() {
    let root = crate::test_support::TestWorktree::new("full-attach-run");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let room = app
        .sessions_mut()
        .create_session(root.session_request())
        .unwrap();
    let id = room.id().to_string();
    let agent = spawn_test_agent(&mut app, &id, "owner", "dev-stub");
    let run = launch_test_provider(
        &mut app,
        &id,
        agent.id(),
        "dev-stub",
        "dev-stub",
        "test-model",
    );
    let run_id = run.id().to_string();
    let mut snapshot = app.session_state_store().get_session(&id).unwrap();
    snapshot.add_member(
        "collaborator",
        None,
        crate::session::CollaborationLevel::Full,
    );
    app.session_state_store().write().restore_session(snapshot);
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    for (user, expected) in [
        (DEFAULT_LOCAL_USER_ID, Some(run_id.as_str())),
        ("collaborator", None),
    ] {
        let requests = [
            LocalDaemonRequest::ListSessions(crate::local::ListSessionsRequest),
            LocalDaemonRequest::ResolveSession(crate::local::ResolveSessionRequest {
                session_ref: id.clone(),
                workspace_id: None,
            }),
            LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
                session_id: id.clone(),
            }),
            LocalDaemonRequest::AttachSessionView(crate::local::AttachSessionViewRequest {
                session_id: id.clone(),
                client_id: format!("client-{user}"),
                capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
                preferred_agent_id: None,
                latest_prompt_count: None,
            }),
        ];
        for request in requests {
            let command = super::historical_workflows::terminal_command(&request, Some(user));
            let response = router.dispatch(command, request).await.unwrap();
            let response = match response {
                LocalDaemonResponse::SessionViewAttached { state, .. } => *state,
                response => response,
            };
            let session = match response {
                LocalDaemonResponse::SessionsListed { sessions } => {
                    sessions.into_iter().find(|s| s.id() == id).unwrap()
                }
                LocalDaemonResponse::SessionResolved { session }
                | LocalDaemonResponse::SessionState { session, .. } => session,
                _ => panic!("unexpected session response"),
            };
            assert_eq!(
                session.active_provider_run_id(),
                expected,
                "fast session reads must not direct collaborators to unreadable runs for {user}"
            );
        }
        let request = LocalDaemonRequest::GetProviderRun(crate::local::GetProviderRunRequest {
            provider_run_id: run_id.clone(),
        });
        let command = super::historical_workflows::terminal_command(&request, Some(user));
        let result = router.dispatch(command, request).await;
        if expected.is_some() {
            assert!(
                result.is_ok(),
                "owner retains provider run read authority: {result:?}"
            );
        } else {
            assert_ownership_denied(result.unwrap_err(), user, run.owner_user_id());
        }
    }
}
