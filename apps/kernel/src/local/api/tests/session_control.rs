use super::*;

#[test]
fn a_room_can_create_more_than_1024_idle_agents() {
    let worktree = crate::test_support::TestWorktree::new("session-control-large-room");
    let harness = LocalRouterTestHarness::new();
    let LocalDaemonResponse::SessionCreated { session, .. } = harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    else {
        panic!("expected a new Room");
    };
    for range in [0..400, 400..800, 800..1025] {
        let count = range.len();
        let agents = range
            .map(|index| serde_json::json!({"alias": format!("idle-{index}"), "provider": "dev-stub"}))
            .collect::<Vec<_>>();
        let request = serde_json::from_value(serde_json::json!({"SpawnAgents": {
            "session_id": session.id(), "agents": agents, "no_subscribe": true
        }}))
        .unwrap();
        let LocalDaemonResponse::AgentsSpawned { agents, .. } = harness.dispatch(request).unwrap()
        else {
            panic!("expected idle Room agents");
        };
        assert_eq!(agents.len(), count);
    }
    let LocalDaemonResponse::AgentsListed { agents } = harness
        .dispatch(LocalDaemonRequest::ListAgents(ListAgentsRequest {
            session_id: session.id().to_string(),
        }))
        .unwrap()
    else {
        panic!("expected the Room agents");
    };
    assert_eq!(agents.len(), 1026);
}

#[test]
fn project_lifecycle_archives_idle_sessions_and_restore_parks_them() {
    let worktree = crate::test_support::TestWorktree::new("session-control-project-lifecycle");
    let harness = LocalRouterTestHarness::new();
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_project_selection(SessionProjectSelection::New { name: None }),
        ))
        .expect("named project session should be created")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        other => panic!("unexpected local response: {other:?}"),
    };

    let archived = match harness
        .dispatch(LocalDaemonRequest::ArchiveProject(ArchiveProjectRequest {
            project_id: session.project_id().to_string(),
        }))
        .expect("idle project should archive")
    {
        LocalDaemonResponse::ProjectArchived { project, sessions } => (project, sessions),
        other => panic!("unexpected local response: {other:?}"),
    };
    assert_eq!(
        archived.0.status(),
        crate::session::RuntimeProjectStatus::Archived
    );
    assert_eq!(archived.1.len(), 1);
    assert_eq!(archived.1[0].status(), crate::session::SessionStatus::Ended);

    let restored = match harness
        .dispatch(LocalDaemonRequest::RestoreProject(RestoreProjectRequest {
            project_id: session.project_id().to_string(),
        }))
        .expect("archived project should restore")
    {
        LocalDaemonResponse::ProjectRestored { project, sessions } => (project, sessions),
        other => panic!("unexpected local response: {other:?}"),
    };
    assert_eq!(
        restored.0.status(),
        crate::session::RuntimeProjectStatus::Active
    );
    assert_eq!(restored.1.len(), 1);
    assert_eq!(
        restored.1[0].status(),
        crate::session::SessionStatus::Parked
    );
    assert!(restored.1[0].active_provider_run_id().is_none());
}

/// One project with Rooms A, B, C; B has a second agent. A is ended by hand before the archive.
struct ArchivedProjectRooms {
    _workspace: crate::test_support::TestWorktree,
    _worktrees: Vec<crate::test_support::TestWorktree>,
    project_id: String,
    hand_ended: crate::session::RuntimeSession,
    archive_ended: Vec<crate::session::RuntimeSession>,
}

impl ArchivedProjectRooms {
    fn create(harness: &LocalRouterTestHarness, label: &str) -> Self {
        let workspace = crate::test_support::TestWorktree::new(label);
        let worktrees = (0..3)
            .map(|index| crate::test_support::TestWorktree::new(&format!("{label}-{index}")))
            .collect::<Vec<_>>();
        let mut project_id = None::<String>;
        let mut rooms = Vec::new();
        for worktree in &worktrees {
            let selection = match &project_id {
                None => SessionProjectSelection::New { name: None },
                Some(project_id) => SessionProjectSelection::Existing {
                    project_id: project_id.clone(),
                },
            };
            let LocalDaemonResponse::SessionCreated { session, .. } = harness
                .dispatch(LocalDaemonRequest::CreateSession(
                    CreateSessionRequest::new(
                        workspace.path().display().to_string(),
                        worktree.path().display().to_string(),
                    )
                    .with_project_selection(selection),
                ))
                .expect("project Room should be created")
            else {
                panic!("expected a new Room");
            };
            project_id.get_or_insert_with(|| session.project_id().to_string());
            rooms.push(session);
        }
        let request = serde_json::from_value(serde_json::json!({"SpawnAgents": {
            "session_id": rooms[1].id(),
            "agents": [{"alias": "second", "provider": "dev-stub"}],
            "no_subscribe": true
        }}))
        .unwrap();
        harness
            .dispatch(request)
            .expect("Room B gets a second agent");
        let hand_ended = rooms.remove(0);
        harness
            .dispatch(LocalDaemonRequest::EndSession(EndSessionRequest {
                session_id: hand_ended.id().to_string(),
            }))
            .expect("Room A ends by hand before the archive");
        let archive_ended = rooms
            .into_iter()
            .map(|room| session_state(harness, room.id()))
            .collect();
        Self {
            _workspace: workspace,
            _worktrees: worktrees,
            project_id: project_id.expect("the project exists"),
            hand_ended,
            archive_ended,
        }
    }

    fn archive(
        &self,
        harness: &LocalRouterTestHarness,
    ) -> Result<LocalDaemonResponse, DaemonError> {
        harness.dispatch(LocalDaemonRequest::ArchiveProject(ArchiveProjectRequest {
            project_id: self.project_id.clone(),
        }))
    }

    fn restore(&self, harness: &LocalRouterTestHarness) -> Vec<crate::session::RuntimeSession> {
        match harness
            .dispatch(LocalDaemonRequest::RestoreProject(RestoreProjectRequest {
                project_id: self.project_id.clone(),
            }))
            .expect("archived project should restore")
        {
            LocalDaemonResponse::ProjectRestored { sessions, .. } => sessions,
            other => panic!("unexpected local response: {other:?}"),
        }
    }

    /// Only the Rooms the archive ended come back, each with its own agents; A stays ended.
    fn assert_restored_only_archive_ended(
        &self,
        harness: &LocalRouterTestHarness,
        restored: &[crate::session::RuntimeSession],
    ) {
        let ids = |rooms: &[crate::session::RuntimeSession]| {
            rooms
                .iter()
                .map(|room| room.id().to_string())
                .collect::<std::collections::BTreeSet<_>>()
        };
        assert_eq!(ids(restored), ids(&self.archive_ended));
        assert!(restored
            .iter()
            .all(|room| room.status() == crate::session::SessionStatus::Parked));
        for room in &self.archive_ended {
            let LocalDaemonResponse::AgentsListed { agents } = harness
                .dispatch(LocalDaemonRequest::ListAgents(ListAgentsRequest {
                    session_id: room.id().to_string(),
                }))
                .expect("a restored Room lists its agents")
            else {
                panic!("expected the restored Room's agents");
            };
            let agent_ids = |agents: &[crate::agent::AgentInstance]| {
                agents
                    .iter()
                    .map(|agent| agent.id().to_string())
                    .collect::<std::collections::BTreeSet<_>>()
            };
            assert_eq!(agent_ids(&agents), agent_ids(room.agents()));
        }
        assert_eq!(
            session_state(harness, self.hand_ended.id()).status(),
            crate::session::SessionStatus::Ended,
            "a Room ended by hand before the archive stays ended"
        );
        let LocalDaemonResponse::SessionsListed { sessions } = harness
            .dispatch(LocalDaemonRequest::ListSessions(ListSessionsRequest))
            .expect("list should succeed")
        else {
            panic!("expected the Room list");
        };
        let live = sessions
            .iter()
            .filter(|room| {
                room.project_id() == self.project_id
                    && room.status() != crate::session::SessionStatus::Ended
            })
            .cloned()
            .collect::<Vec<_>>();
        assert_eq!(
            ids(&live),
            ids(restored),
            "every client sees the restored set"
        );
    }
}

fn session_state(
    harness: &LocalRouterTestHarness,
    session_id: &str,
) -> crate::session::RuntimeSession {
    match harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session_id.to_string(),
            },
        ))
        .expect("session state should load")
    {
        LocalDaemonResponse::SessionState { session, .. } => session,
        other => panic!("unexpected local response: {other:?}"),
    }
}

#[test]
fn project_restore_reopens_only_the_rooms_its_archive_ended() {
    let harness = LocalRouterTestHarness::new();
    let rooms = ArchivedProjectRooms::create(&harness, "restore-only-archive-ended");
    rooms
        .archive(&harness)
        .expect("idle project should archive");
    let restored = rooms.restore(&harness);
    rooms.assert_restored_only_archive_ended(&harness, &restored);

    // The mark is spent: a restored Room later ended by hand stays ended after the next archive.
    let (later_hand_ended, still_live) = (&rooms.archive_ended[0], &rooms.archive_ended[1]);
    harness
        .dispatch(LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: later_hand_ended.id().to_string(),
        }))
        .expect("a restored Room ends by hand");
    rooms.archive(&harness).expect("the project archives again");
    let restored = rooms.restore(&harness);
    assert_eq!(
        restored.iter().map(|room| room.id()).collect::<Vec<_>>(),
        vec![still_live.id()]
    );
    assert_eq!(
        session_state(&harness, later_hand_ended.id()).status(),
        crate::session::SessionStatus::Ended
    );
}

#[test]
fn project_restore_after_a_kernel_restart_reopens_only_the_rooms_its_archive_ended() {
    let config = DaemonConfig::for_tests();
    let rooms = {
        let harness = LocalRouterTestHarness::with_config(config.clone());
        let rooms = ArchivedProjectRooms::create(&harness, "restore-restart-archive-ended");
        rooms
            .archive(&harness)
            .expect("idle project should archive");
        rooms
    };
    let harness = LocalRouterTestHarness::with_config(config);
    let restored = rooms.restore(&harness);
    rooms.assert_restored_only_archive_ended(&harness, &restored);
}

#[test]
fn project_restore_after_a_partial_archive_reopens_every_room_an_archive_ended() {
    let config = DaemonConfig::for_tests();
    let harness = LocalRouterTestHarness::with_config(config.clone());
    let rooms = ArchivedProjectRooms::create(&harness, "restore-partial-archive");
    // The archive ends Rooms in id order: the later one fails after the earlier one ended.
    let (first, failing) = {
        let mut ended = rooms.archive_ended.iter().collect::<Vec<_>>();
        ended.sort_by_key(|room| room.id().to_string());
        (ended[0].id().to_string(), ended[1].id().to_string())
    };
    let connection = rusqlite::Connection::open(config.durable_state_path()).unwrap();
    connection
        .execute_batch(&format!(
            "CREATE TRIGGER fail_one_archive_end BEFORE INSERT ON durable_state_events
             WHEN NEW.kind = 'session.ended' AND NEW.subject_id = '{failing}'
             BEGIN SELECT RAISE(FAIL, 'injected durable mutation failure'); END;"
        ))
        .unwrap();
    rooms
        .archive(&harness)
        .expect_err("the archive stops at the Room whose end fails");
    assert_eq!(
        session_state(&harness, &first).status(),
        crate::session::SessionStatus::Ended
    );
    connection
        .execute_batch("DROP TRIGGER fail_one_archive_end;")
        .unwrap();
    rooms
        .archive(&harness)
        .expect("the retry archives the project");
    let restored = rooms.restore(&harness);
    rooms.assert_restored_only_archive_ended(&harness, &restored);
}

#[test]
fn archived_room_refuses_a_late_attach_and_keeps_its_agent() {
    let worktree = crate::test_support::TestWorktree::new("session-control-archive-late-attach");
    let harness = LocalRouterTestHarness::new();
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_project_selection(SessionProjectSelection::New { name: None }),
        ))
        .expect("session should be created")
    {
        LocalDaemonResponse::SessionCreated {
            session,
            agent: Some(agent),
            ..
        } => (session, agent),
        other => panic!("unexpected local response: {other:?}"),
    };
    let attach = || {
        harness.dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "background-window".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
    };
    attach().expect("the window attaches while the Room is live");
    harness
        .dispatch(LocalDaemonRequest::ArchiveProject(ArchiveProjectRequest {
            project_id: session.project_id().to_string(),
        }))
        .expect("idle project should archive");

    let error = attach().expect_err("an archived Room refuses a late attach");
    assert!(
        matches!(
            error,
            DaemonError::SessionOperationNotAllowed {
                status: crate::session::SessionStatus::Ended,
                operation: "attach",
                ..
            }
        ),
        "unexpected error: {error:?}"
    );
    let sessions = match harness
        .dispatch(LocalDaemonRequest::ListSessions(ListSessionsRequest))
        .expect("list should succeed")
    {
        LocalDaemonResponse::SessionsListed { sessions } => sessions,
        other => panic!("unexpected local response: {other:?}"),
    };
    assert!(
        sessions
            .iter()
            .all(|listed| listed.status() == crate::session::SessionStatus::Ended),
        "the archived Room must stay Ended: {sessions:?}"
    );
    harness
        .dispatch(LocalDaemonRequest::RestoreProject(RestoreProjectRequest {
            project_id: session.project_id().to_string(),
        }))
        .expect("archived project should restore");
    let agents = match harness
        .dispatch(LocalDaemonRequest::ListAgents(ListAgentsRequest {
            session_id: session.id().to_string(),
        }))
        .expect("the restored Room's agents are listed")
    {
        LocalDaemonResponse::AgentsListed { agents } => agents,
        other => panic!("unexpected local response: {other:?}"),
    };
    assert_eq!(
        agents.iter().map(|a| a.id()).collect::<Vec<_>>(),
        vec![agent.id()],
        "restore must bring back the original agent, not a replacement"
    );
}

#[test]
fn project_delete_cascades_when_last_session_removes_project_record() {
    let workspace = crate::test_support::TestWorktree::new("session-control-project-delete");
    let first_worktree = crate::test_support::TestWorktree::new("session-control-delete-first");
    let second_worktree = crate::test_support::TestWorktree::new("session-control-delete-second");
    let harness = LocalRouterTestHarness::new();
    let first = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            CreateSessionRequest::new(
                workspace.path().display().to_string(),
                first_worktree.path().display().to_string(),
            )
            .with_project_selection(SessionProjectSelection::New { name: None }),
        ))
        .expect("named project session should be created")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        other => panic!("unexpected local response: {other:?}"),
    };
    let second = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            CreateSessionRequest::new(
                workspace.path().display().to_string(),
                second_worktree.path().display().to_string(),
            )
            .with_project_selection(SessionProjectSelection::Existing {
                project_id: first.project_id().to_string(),
            }),
        ))
        .expect("second project session should be created")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        other => panic!("unexpected local response: {other:?}"),
    };

    let (project, sessions) = match harness
        .dispatch(LocalDaemonRequest::DeleteProject(DeleteProjectRequest {
            project_id: first.project_id().to_string(),
        }))
        .expect("project should delete")
    {
        LocalDaemonResponse::ProjectDeleted { project, sessions } => (project, sessions),
        other => panic!("unexpected local response: {other:?}"),
    };
    assert_eq!(project.id(), first.project_id());
    assert_eq!(sessions.len(), 2);
    assert!(sessions.iter().any(|session| session.id() == first.id()));
    assert!(sessions.iter().any(|session| session.id() == second.id()));

    let projects = match harness
        .dispatch(LocalDaemonRequest::ListProjects(ListProjectsRequest {
            include_archived: true,
        }))
        .expect("projects should list")
    {
        LocalDaemonResponse::ProjectsListed { projects } => projects,
        other => panic!("unexpected local response: {other:?}"),
    };
    assert!(projects.is_empty());
}

#[test]
fn project_requests_enforce_owner_and_named_numbering() {
    let worktree = crate::test_support::TestWorktree::new("session-control-project-numbering");
    let harness = LocalRouterTestHarness::new();
    let create = |harness: &LocalRouterTestHarness| match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_project_selection(SessionProjectSelection::New { name: None }),
        ))
        .expect("named project session should be created")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        other => panic!("unexpected local response: {other:?}"),
    };
    let first = create(&harness);
    let second = create(&harness);
    let projects = match harness
        .dispatch(LocalDaemonRequest::ListProjects(ListProjectsRequest {
            include_archived: true,
        }))
        .expect("projects should list")
    {
        LocalDaemonResponse::ProjectsListed { projects } => projects,
        other => panic!("unexpected local response: {other:?}"),
    };
    assert_eq!(
        projects
            .iter()
            .find(|project| project.id() == first.project_id())
            .map(|project| project.name()),
        Some("Project-1")
    );
    assert_eq!(
        projects
            .iter()
            .find(|project| project.id() == second.project_id())
            .map(|project| project.name()),
        Some("Project-2")
    );

    let error = harness
        .dispatch_as_user(
            "another-user",
            LocalDaemonRequest::RenameProject(RenameProjectRequest {
                project_id: first.project_id().to_string(),
                name: "not-owned".to_string(),
            }),
        )
        .expect_err("non-owner project mutation should fail");
    assert!(error.to_string().contains("does not own project"));
}

#[test]
fn project_workspace_membership_updates_through_the_local_api() {
    let primary_worktree =
        crate::test_support::TestWorktree::new("session-control-project-primary");
    let supporting_worktree =
        crate::test_support::TestWorktree::new("session-control-project-supporting");
    let harness = LocalRouterTestHarness::new();
    let first = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            CreateSessionRequest::new(
                primary_worktree.path().display().to_string(),
                primary_worktree.path().display().to_string(),
            )
            .with_project_selection(SessionProjectSelection::New { name: None }),
        ))
        .expect("named project session should be created")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        other => panic!("unexpected local response: {other:?}"),
    };

    let project = match harness
        .dispatch(LocalDaemonRequest::UpdateProjectWorkspaces(
            UpdateProjectWorkspacesRequest {
                project_id: first.project_id().to_string(),
                workspace_ids: vec![
                    primary_worktree.path().display().to_string(),
                    supporting_worktree.path().display().to_string(),
                ],
            },
        ))
        .expect("project Workspaces should update")
    {
        LocalDaemonResponse::ProjectWorkspacesUpdated { project } => project,
        other => panic!("unexpected local response: {other:?}"),
    };
    assert_eq!(
        project.workspace_ids(),
        &[
            primary_worktree.path().display().to_string(),
            supporting_worktree.path().display().to_string()
        ]
    );

    let supporting = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            CreateSessionRequest::new(
                supporting_worktree.path().display().to_string(),
                supporting_worktree.path().display().to_string(),
            )
            .with_project_selection(SessionProjectSelection::Existing {
                project_id: first.project_id().to_string(),
            }),
        ))
        .expect("supporting Workspace should create a session in the Project")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        other => panic!("unexpected local response: {other:?}"),
    };
    assert_eq!(
        supporting.workspace_id(),
        supporting_worktree.path().to_str().unwrap()
    );
    assert_eq!(supporting.project_id(), first.project_id());
}

#[test]
fn archived_default_project_rejects_default_session_creation_until_restored() {
    let first_worktree = crate::test_support::TestWorktree::new("session-control-archive-first");
    let second_worktree = crate::test_support::TestWorktree::new("session-control-archive-second");
    let harness = LocalRouterTestHarness::new();
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            CreateSessionRequest::new(
                first_worktree.path().display().to_string(),
                first_worktree.path().display().to_string(),
            ),
        ))
        .expect("default project session should create")
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        other => panic!("unexpected local response: {other:?}"),
    };
    harness
        .dispatch(LocalDaemonRequest::ArchiveProject(ArchiveProjectRequest {
            project_id: session.project_id().to_string(),
        }))
        .expect("default project should archive while idle");

    let error = harness
        .dispatch(LocalDaemonRequest::CreateSession(
            CreateSessionRequest::new(
                first_worktree.path().display().to_string(),
                second_worktree.path().display().to_string(),
            ),
        ))
        .expect_err("archived default project should reject session creation");
    assert!(error
        .to_string()
        .contains("restore it before creating a session"));
}

#[test]
fn local_request_api_supports_session_attach_and_end() {
    let worktree = crate::test_support::TestWorktree::new("session-control-attach-end");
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

    let detached = match harness
        .dispatch(LocalDaemonRequest::DetachFromSession(
            DetachFromSessionRequest {
                attachment_id: attachment.id().to_string(),
            },
        ))
        .expect("detach should succeed")
    {
        LocalDaemonResponse::SessionDetached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };

    let ended = match harness
        .dispatch(LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: session.id().to_string(),
        }))
        .expect("end session should succeed")
    {
        LocalDaemonResponse::SessionEnded { session } => session,
        _ => panic!("unexpected local response"),
    };

    assert_eq!(detached.id(), attachment.id());
    assert_eq!(ended.id(), session.id());
    harness.with_app(|app| {
        assert!(app.attachments().get_attachment(detached.id()).is_err());
    });
}

#[test]
fn session_attach_clears_a_missing_active_provider_run() {
    let worktree = crate::test_support::TestWorktree::new("session-control-stale-run");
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

    harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-after-worker-settlement".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("initial attachment should succeed");
    harness.with_app(|app| {
        crate::test_support::seed_default_account_models(app, "opencode", &["kimi-k2.6"])
    });
    harness
        .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
            instructions: None,
            initial_task: None,
            notify: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: None,
            session_id: session.id().to_string(),
            alias: Some("remote-worker".to_string()),
            provider: Some("dev-stub".to_string()),
            model: Some("test-model".to_string()),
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
        .expect("second agent should make stale-run recovery exercise the multi-agent path");
    harness.with_app_mut(|app| {
        app.sessions_mut()
            .set_active_provider_run(session.id(), Some("provider-run-missing".to_string()))
            .expect("stale pointer should be installed");
        let stale = app
            .sessions()
            .get_session(session.id())
            .expect("session should remain available");
        assert_eq!(stale.active_provider_run_id(), Some("provider-run-missing"));
    });

    harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-after-worker-settlement".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attach should recover from a stale provider-run pointer");

    let attached = match harness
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
    assert_eq!(attached.active_provider_run_id(), None);
}

#[test]
fn session_attach_clears_a_projected_leased_run_for_an_unfocused_agent() {
    let worktree = crate::test_support::TestWorktree::new("session-control-projected-run");
    let harness = LocalRouterTestHarness::new();
    let (session, focused_agent) = match harness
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
    harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-after-projected-worker-run".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("initial attachment should succeed");
    let remote_agent = match harness
        .dispatch(LocalDaemonRequest::SpawnAgent(SpawnAgentRequest {
            instructions: None,
            initial_task: None,
            notify: None,
            peer_spawn: None,
            max_context_tokens: None,
            no_subscribe: false,
            account_profile: None,
            session_id: session.id().to_string(),
            alias: Some("remote-worker".to_string()),
            provider: Some("codex".to_string()),
            model: Some("gpt-5.6-sol".to_string()),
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
        .expect("second agent should spawn")
    {
        LocalDaemonResponse::AgentSpawned { agent, .. } => agent,
        _ => panic!("unexpected local response"),
    };
    harness.with_app_mut(|app| {
        app.agents()
            .bind_remote_execution(
                remote_agent.id(),
                crate::agent::RemoteAgentBinding {
                    worker_kernel_id: "worker-kernel".to_string(),
                    worker_machine_id: "worker-machine".to_string(),
                    execution_lease_id: "lease-1".to_string(),
                    leased_agent_id: "leased-agent-1".to_string(),
                    active_worker_provider_run_id: Some("provider-run-1".to_string()),
                    relay_url: None,
                    relay_token: None,
                    relay_peer_protocol_version: Some(
                        crate::transport::relay_peer::RELAY_PEER_PROTOCOL_VERSION,
                    ),
                    worker_worktree_id: None,
                },
            )
            .expect("agent should bind to remote execution");
        app.sessions_mut()
            .set_focused_agent(session.id(), Some(focused_agent.id().to_string()))
            .expect("first agent should be focused");
        let request =
            LaunchProviderRequest::new(session.id(), "codex", "codex", "default", "gpt-5.6-sol")
                .with_agent_id(remote_agent.id());
        let mut worker_run = RuntimeProviderRun::new(
            "provider-run-1",
            &request,
            crate::provider::ProviderLaunchResult {
                endpoint_mode: crate::provider::AgentEndpointMode::Managed,
                process_label: "codex".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );
        worker_run.mark_running();
        let (_, projected_run) = worker_run.project_leased_for_home_agent(
            "leased-agent-1",
            session.id(),
            remote_agent.id(),
        );
        let projected_run_id = projected_run.id().to_string();
        app.update_provider_run_projection(projected_run);
        app.sessions_mut()
            .set_active_provider_run(session.id(), Some(projected_run_id))
            .expect("projected run pointer should be installed");
    });

    harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-after-projected-worker-run".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("attach should not try to park a projected worker run locally");

    let attached = match harness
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
    assert_eq!(attached.active_provider_run_id(), None);
}

#[test]
fn local_request_api_resolves_and_deletes_sessions_by_ref() {
    let worktree = crate::test_support::TestWorktree::new("session-control-resolve-delete");
    let harness = LocalRouterTestHarness::new();
    let (session, _agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request().with_alias("main"),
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
    let workspace_id = session.workspace_id().to_string();

    let resolved = match harness
        .dispatch(LocalDaemonRequest::ResolveSession(ResolveSessionRequest {
            session_ref: "mai".to_string(),
            workspace_id: Some(workspace_id.clone()),
        }))
        .expect("resolve should succeed")
    {
        LocalDaemonResponse::SessionResolved { session } => session,
        _ => panic!("unexpected local response"),
    };

    let deleted = match harness
        .dispatch(LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
            session_ref: session.id()[..8].to_string(),
            workspace_id: Some(workspace_id.clone()),
        }))
        .expect("delete should succeed")
    {
        LocalDaemonResponse::SessionDeleted { session } => session,
        _ => panic!("unexpected local response"),
    };

    assert_eq!(resolved.id(), session.id());
    assert_eq!(deleted.id(), session.id());
    assert_eq!(deleted.alias(), Some("main"));
    assert_eq!(deleted.status(), crate::session::SessionStatus::Ended);
    assert!(matches!(
        harness.dispatch(LocalDaemonRequest::ResolveSession(ResolveSessionRequest {
            session_ref: "main".to_string(),
            workspace_id: Some(workspace_id),
        })),
        Err(DaemonError::SessionNotFound { .. })
    ));
    let listed = match harness
        .dispatch(LocalDaemonRequest::ListSessions(ListSessionsRequest))
        .expect("list should succeed")
    {
        LocalDaemonResponse::SessionsListed { sessions } => sessions,
        _ => panic!("unexpected local response"),
    };
    assert!(listed.is_empty());
}

#[test]
fn deleting_session_removes_agents_but_keeps_saved_provider_conversations() {
    for provider in ["codex", "claude", "opencode"] {
        let worktree = crate::test_support::TestWorktree::new("delete-saved-conversation");
        let harness = LocalRouterTestHarness::new();
        let (session, agent) = match harness
            .dispatch(LocalDaemonRequest::CreateSession(
                worktree.session_request(),
            ))
            .unwrap()
        {
            LocalDaemonResponse::SessionCreated {
                session,
                agent: Some(agent),
                ..
            } => (session, agent),
            other => panic!("unexpected response {other:?}"),
        };
        let store = harness.with_app(|app| app.external_provider_session_index_store());
        let provider_session_id = format!("saved-{provider}");
        let external_session_id = format!("{provider}:default:{provider_session_id}");
        store.upsert(
            serde_json::from_value(serde_json::json!({
                "owner_user_id": crate::session::DEFAULT_LOCAL_USER_ID,
                "external_session_id": external_session_id,
                "provider": provider,
                "provider_session_id": provider_session_id,
                "title": "Saved conversation from deleted room",
                "last_modified_at_ms": 1,
                "account_profile": "default",
                "capabilities": {"can_read_history": true}
            }))
            .unwrap(),
        );
        store.mark_attached(&external_session_id, session.id(), agent.id());
        let list = || {
            store.list(&crate::local::ListExternalProviderSessionsRequest {
                provider: Some(provider.to_string()),
                cursor: None,
                limit: None,
            })
        };
        assert!(list().sessions.is_empty());
        harness
            .dispatch(LocalDaemonRequest::DeleteSession(DeleteSessionRequest {
                session_ref: session.id().to_string(),
                workspace_id: None,
            }))
            .unwrap();
        harness.with_app(|app| {
            assert!(
                app.agents().get_agent(agent.id()).is_err(),
                "deleted room must not leave a live agent"
            );
            assert!(app.sessions().get_session(session.id()).is_err());
        });
        let saved = list();
        assert_eq!(saved.sessions.len(), 1);
        assert_eq!(saved.sessions[0].provider_session_id, provider_session_id);
        assert!(saved.sessions[0].attached_session_ids.is_empty());
        assert!(saved.sessions[0].attached_agent_ids.is_empty());
        assert!(!saved.sessions[0].attached_to_chariox);
    }
}

#[test]
fn local_request_api_manages_session_invites_and_members() {
    let worktree = crate::test_support::TestWorktree::new("session-control-invites");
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

    let session_id = session.id().to_string();
    let invite_record = match harness
        .dispatch(LocalDaemonRequest::CreateSessionInvite(
            CreateSessionInviteRequest {
                session_id: session_id.clone(),
                expires_in_ms: None,
                max_uses: Some(1),
                collaboration_level: crate::session::CollaborationLevel::Private,
            },
        ))
        .expect("session invite create should succeed")
    {
        LocalDaemonResponse::SessionInviteCreated { invite, session } => {
            assert_eq!(session.id(), session_id);
            invite
        }
        _ => panic!("unexpected local response"),
    };

    let joined = match harness
        .dispatch(LocalDaemonRequest::JoinSessionInvite(
            JoinSessionInviteRequest {
                invite_token: invite_record.invite_token.clone(),
                user_id: "user-2".to_string(),
            },
        ))
        .expect("session invite join should succeed")
    {
        LocalDaemonResponse::SessionInviteJoined { member, session } => {
            assert!(session.has_member("user-2"));
            member
        }
        _ => panic!("unexpected local response"),
    };
    assert_eq!(joined.user_id(), "user-2");

    let (members, invites) = match harness
        .dispatch(LocalDaemonRequest::ListSessionMembers(
            ListSessionMembersRequest {
                session_id: session_id.clone(),
            },
        ))
        .expect("session members should list")
    {
        LocalDaemonResponse::SessionMembersListed { members, invites } => (members, invites),
        _ => panic!("unexpected local response"),
    };
    assert_eq!(members.len(), 2);
    assert_eq!(invites.len(), 1);
    assert_eq!(invites[0].used_count(), 1);

    let revoked = match harness
        .dispatch(LocalDaemonRequest::RevokeSessionInvite(
            RevokeSessionInviteRequest {
                session_id,
                invite_ref: invite_record.invite.invite_id().to_string(),
            },
        ))
        .expect("session invite revoke should succeed")
    {
        LocalDaemonResponse::SessionInviteRevoked { invite, .. } => invite,
        _ => panic!("unexpected local response"),
    };
    assert!(revoked.is_revoked());
}

#[test]
fn local_request_api_aliases_sessions() {
    let worktree = crate::test_support::TestWorktree::new("session-control-aliases");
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

    let aliased = match harness
        .dispatch(LocalDaemonRequest::AliasSession(AliasSessionRequest {
            session_id: session.id().to_string(),
            alias: "alpha".to_string(),
        }))
        .expect("alias should succeed")
    {
        LocalDaemonResponse::SessionAliased { session } => session,
        _ => panic!("unexpected local response"),
    };
    assert_eq!(aliased.alias(), Some("alpha"));

    let resolved = match harness
        .dispatch(LocalDaemonRequest::ResolveSession(ResolveSessionRequest {
            session_ref: "alpha".to_string(),
            workspace_id: Some(aliased.workspace_id().to_string()),
        }))
        .expect("alias resolve should succeed")
    {
        LocalDaemonResponse::SessionResolved { session } => session,
        _ => panic!("unexpected local response"),
    };

    assert_eq!(resolved.id(), session.id());
}

#[test]
fn local_request_api_spawns_and_focuses_agents() {
    let worktree = crate::test_support::TestWorktree::new("session-control-agent-focus");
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

    harness.with_app(|app| {
        crate::test_support::seed_default_account_models(app, "opencode", &["openai/gpt-5.4"])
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
            alias: Some("  reviewer  ".to_string()),
            provider: Some("opencode".to_string()),
            model: Some("openai/gpt-5.4".to_string()),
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
    assert_eq!(spawned.alias(), Some("reviewer"));

    let (session_state, agent_activity) = match harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().to_string(),
            },
        ))
        .expect("session state should load")
    {
        LocalDaemonResponse::SessionState {
            session,
            agent_activity,
            ..
        } => (session, agent_activity),
        _ => panic!("unexpected local response"),
    };

    assert_eq!(session_state.agents().len(), 2);
    assert_eq!(
        agent_activity
            .get(default_agent.id())
            .expect("default agent activity should be projected")
            .status,
        crate::runtime::projection::AgentRuntimeStatus::Idle
    );
    assert_eq!(
        agent_activity
            .get(spawned.id())
            .expect("spawned agent activity should be projected")
            .status,
        crate::runtime::projection::AgentRuntimeStatus::Idle
    );
    assert_eq!(session_state.focused_agent_id(), Some(spawned.id()));
    assert_eq!(
        session_state
            .agents()
            .iter()
            .map(|agent| agent.id())
            .collect::<Vec<_>>(),
        vec![default_agent.id(), spawned.id()]
    );
    assert_eq!(
        session_state
            .agents()
            .iter()
            .find(|agent| agent.id() == default_agent.id())
            .expect("default agent should still exist")
            .state(),
        crate::agent::AgentState::Idle
    );
    assert_eq!(
        session_state
            .agents()
            .iter()
            .find(|agent| agent.id() == spawned.id())
            .expect("spawned agent should exist")
            .state(),
        crate::agent::AgentState::Focused
    );

    let renamed = match harness
        .dispatch(LocalDaemonRequest::AliasAgent(AliasAgentRequest {
            session_id: session.id().to_string(),
            agent_id: spawned.id().to_string(),
            alias: "web-reviewer".to_string(),
        }))
        .expect("agent alias update should succeed")
    {
        LocalDaemonResponse::AgentAliased { agent, session } => {
            assert_eq!(
                session
                    .agents()
                    .iter()
                    .find(|entry| entry.id() == spawned.id())
                    .and_then(|entry| entry.alias()),
                Some("web-reviewer")
            );
            agent
        }
        _ => panic!("unexpected local response"),
    };

    assert_eq!(renamed.alias(), Some("web-reviewer"));

    let alias_conflict = harness
        .dispatch(LocalDaemonRequest::AliasAgent(AliasAgentRequest {
            session_id: session.id().to_string(),
            agent_id: default_agent.id().to_string(),
            alias: "  WEB-REVIEWER  ".to_string(),
        }))
        .expect_err("agent aliases must remain unique within a session");
    assert!(matches!(
        alias_conflict,
        DaemonError::AgentAliasConflict {
            session_id: ref conflict_session_id,
            alias: ref conflict_alias,
        } if conflict_session_id == session.id() && conflict_alias == "WEB-REVIEWER"
    ));
    let reference_conflict = harness
        .dispatch(LocalDaemonRequest::AliasAgent(AliasAgentRequest {
            session_id: session.id().to_string(),
            agent_id: default_agent.id().to_string(),
            alias: spawned.agent_ref().to_string(),
        }))
        .expect_err("agent aliases must not shadow another agent reference");
    assert!(matches!(
        reference_conflict,
        DaemonError::AgentAliasConflict { .. }
    ));
    harness.with_app(|app| {
        assert_eq!(
            app.agents()
                .get_agent(default_agent.id())
                .expect("default agent should remain available")
                .alias(),
            default_agent.alias(),
        );
    });

    harness.with_app(|app| {
        crate::test_support::seed_default_account_models(app, "codex", &["gpt-5.4"])
    });
    let profiled = match harness
        .dispatch(LocalDaemonRequest::UpdateAgentProfile(
            UpdateAgentProfileRequest {
                session_id: session.id().to_string(),
                agent_id: spawned.id().to_string(),
                provider: Some("codex".to_string()),
                account_profile: None,
                model: Some("gpt-5.4".to_string()),
                effort: Some("low".to_string()),
                clear_effort: false,
                service_tier: None,
                clear_service_tier: false,
                reason: None,
            },
        ))
        .expect("agent profile update should succeed")
    {
        LocalDaemonResponse::AgentProfileUpdated { agent, session, .. } => {
            let entry = session
                .agents()
                .iter()
                .find(|entry| entry.id() == spawned.id())
                .expect("updated agent should remain in session snapshot");
            assert_eq!(entry.provider(), "codex");
            assert_eq!(entry.model(), Some("gpt-5.4"));
            assert_eq!(entry.effort(), Some("low"));
            agent
        }
        _ => panic!("unexpected local response"),
    };

    assert_eq!(profiled.provider(), "codex");
    assert_eq!(profiled.model(), Some("gpt-5.4"));
    assert_eq!(profiled.effort(), Some("low"));

    let cleared = match harness
        .dispatch(LocalDaemonRequest::UpdateAgentProfile(
            UpdateAgentProfileRequest {
                session_id: session.id().to_string(),
                agent_id: spawned.id().to_string(),
                provider: None,
                account_profile: None,
                model: None,
                effort: None,
                clear_effort: true,
                service_tier: None,
                clear_service_tier: false,
                reason: None,
            },
        ))
        .expect("agent profile clear should succeed")
    {
        LocalDaemonResponse::AgentProfileUpdated { agent, session, .. } => {
            let entry = session
                .agents()
                .iter()
                .find(|entry| entry.id() == spawned.id())
                .expect("updated agent should remain in session snapshot");
            assert_eq!(entry.effort(), None);
            agent
        }
        _ => panic!("unexpected local response"),
    };

    assert_eq!(cleared.provider(), "codex");
    assert_eq!(cleared.model(), Some("gpt-5.4"));
    assert_eq!(cleared.effort(), None);

    let relocated = match harness
        .dispatch(LocalDaemonRequest::UpdateAgentConfig(
            UpdateAgentConfigRequest {
                instructions: None,
                max_context_tokens: None,
                clear_max_context_tokens: false,
                session_id: session.id().to_string(),
                agent_id: spawned.id().to_string(),
                execution_mode: None,
                clear_execution_mode: false,
                permission_level: None,
                clear_permission_level: false,
                workspace_id: Some("/repo/feature".to_string()),
                clear_workspace_id: false,
                worktree_id: Some("/repo/feature-wt".to_string()),
                clear_worktree_id: false,
                reason: None,
                usage_limit: None,
            },
        ))
        .expect("agent workspace update should succeed")
    {
        LocalDaemonResponse::AgentConfigUpdated { agent, session, .. } => {
            let entry = session
                .agents()
                .iter()
                .find(|entry| entry.id() == spawned.id())
                .expect("updated agent should remain in session snapshot");
            assert_eq!(entry.workspace_id(), Some("/repo/feature"));
            assert_eq!(entry.worktree_id(), Some("/repo/feature-wt"));
            agent
        }
        _ => panic!("unexpected local response"),
    };

    assert_eq!(relocated.workspace_id(), Some("/repo/feature"));
    assert_eq!(relocated.worktree_id(), Some("/repo/feature-wt"));

    let focused_default = match harness
        .dispatch(LocalDaemonRequest::FocusAgent(FocusAgentRequest {
            session_id: session.id().to_string(),
            agent_id: default_agent.id().to_string(),
        }))
        .expect("focus should succeed")
    {
        LocalDaemonResponse::AgentFocused { agent } => agent,
        _ => panic!("unexpected local response"),
    };

    assert_eq!(focused_default.id(), default_agent.id());

    let cycled = match harness
        .dispatch(LocalDaemonRequest::CycleAgentFocus(
            CycleAgentFocusRequest {
                session_id: session.id().to_string(),
            },
        ))
        .expect("cycle should succeed")
    {
        LocalDaemonResponse::AgentFocusCycled { agent } => {
            agent.expect("cycle should return a focused agent")
        }
        _ => panic!("unexpected local response"),
    };

    assert_eq!(cycled.id(), spawned.id());

    let listed = match harness
        .dispatch(LocalDaemonRequest::ListAgents(ListAgentsRequest {
            session_id: session.id().to_string(),
        }))
        .expect("list should succeed")
    {
        LocalDaemonResponse::AgentsListed { agents } => agents,
        _ => panic!("unexpected local response"),
    };

    assert_eq!(listed.len(), 2);
    assert_eq!(
        listed.iter().map(|agent| agent.id()).collect::<Vec<_>>(),
        vec![default_agent.id(), spawned.id()]
    );
    assert_eq!(
        listed
            .iter()
            .find(|agent| agent.id() == spawned.id())
            .expect("spawned agent should be listed")
            .state(),
        crate::agent::AgentState::Focused
    );
}

#[test]
fn same_agent_profile_update_keeps_active_provider_run() {
    let worktree = crate::test_support::TestWorktree::new("session-control-active-provider");
    let harness = LocalRouterTestHarness::new();
    seed_codex_catalog(&harness);
    let (session, agent) = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request().with_agent_defaults(
                crate::session::SessionAgentDefaults::new("codex").with_model("gpt-6.1-sol"),
            ),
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
    assert_eq!(agent.provider(), "codex");
    let model = agent.model().expect("created agent model").to_string();
    assert_eq!(agent.effort(), Some("high"));
    let active_run_id = harness.with_app_mut(|app| {
        let profile = crate::test_support::authenticate_provider_account(
            &app.provider_account_profile_registry(),
            crate::session::DEFAULT_LOCAL_USER_ID,
            "codex",
            "default",
        )
        .expect("synthetic provider account should be authenticated");
        app.launch_provider(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "codex",
                &profile.profile_id,
                &model,
            )
            .with_agent_id(agent.id())
            .with_variant(Some("high".into())),
        )
        .expect("provider launch should succeed")
        .id()
        .to_string()
    });

    let updated_session = match harness
        .dispatch(LocalDaemonRequest::UpdateAgentProfile(
            UpdateAgentProfileRequest {
                session_id: session.id().to_string(),
                agent_id: agent.id().to_string(),
                provider: Some("codex".to_string()),
                account_profile: None,
                model: Some(model),
                effort: None,
                clear_effort: false,
                service_tier: None,
                clear_service_tier: false,
                reason: None,
            },
        ))
        .expect("same profile update should succeed")
    {
        LocalDaemonResponse::AgentProfileUpdated { session, .. } => session,
        _ => panic!("unexpected local response"),
    };

    assert_eq!(
        updated_session.active_provider_run_id(),
        Some(active_run_id.as_str())
    );
    let run = harness.with_app(|app| {
        app.providers()
            .get_run(&active_run_id)
            .expect("active provider run should remain")
    });
    assert_eq!(run.state(), crate::provider::ProviderRunState::Running);
}

#[test]
fn detaching_one_attachment_keeps_the_session_open_for_others() {
    let worktree = crate::test_support::TestWorktree::new("session-control-detach");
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

    let first = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-1".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("first attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };

    let second = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-2".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("second attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };

    let detached = match harness
        .dispatch(LocalDaemonRequest::DetachFromSession(
            DetachFromSessionRequest {
                attachment_id: first.id().to_string(),
            },
        ))
        .expect("detach should succeed")
    {
        LocalDaemonResponse::SessionDetached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };

    let state = match harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().to_string(),
            },
        ))
        .expect("state request should succeed")
    {
        LocalDaemonResponse::SessionState { session, .. } => session,
        _ => panic!("unexpected local response"),
    };

    assert_eq!(detached.id(), first.id());
    assert_eq!(state.status().to_string(), "created");
    assert_eq!(state.attachment_ids().len(), 1);
    assert!(state.has_attachment(second.id()));
    assert!(harness.with_app(|app| app.attachments().get_attachment(second.id()).is_ok()));
}

#[test]
fn attaching_the_same_client_replaces_its_stale_attachment() {
    let worktree = crate::test_support::TestWorktree::new("session-control-reattach");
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

    let first = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-1".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("first attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };

    let second = match harness
        .dispatch(LocalDaemonRequest::AttachToSession(
            AttachToSessionRequest {
                session_id: session.id().to_string(),
                client_id: "client-1".to_string(),
                capability_level: ClientCapabilityLevel::FullTerminal,
            },
        ))
        .expect("second attach should succeed")
    {
        LocalDaemonResponse::SessionAttached { attachment } => attachment,
        _ => panic!("unexpected local response"),
    };

    let state = match harness
        .dispatch(LocalDaemonRequest::GetSessionState(
            GetSessionStateRequest {
                session_id: session.id().to_string(),
            },
        ))
        .expect("state request should succeed")
    {
        LocalDaemonResponse::SessionState { session, .. } => session,
        _ => panic!("unexpected local response"),
    };

    assert_ne!(first.id(), second.id());
    assert_eq!(state.attachment_ids().len(), 1);
    assert!(state.has_attachment(second.id()));
    assert!(harness.with_app(|app| app.attachments().get_attachment(first.id()).is_err()));
}

// Project authorization without a session, agent or provider run.
#[test]
fn envp01_project_environment_follows_the_project_owner_and_is_removed_with_the_project() {
    let harness = LocalRouterTestHarness::new();
    let project = crate::session::RuntimeProject::new(
        "envp01-no-agent",
        "local",
        "/plain/folder",
        "Plain",
        crate::session::RuntimeProjectKind::Named,
    );
    harness.with_app_mut(|app| app.sessions_mut().restore_projects(vec![project]));
    let snapshot = |owner: &str| match harness
        .dispatch_as_user(
            owner,
            LocalDaemonRequest::GetRoomListSnapshot(GetRoomListSnapshotRequest),
        )
        .unwrap()
    {
        LocalDaemonResponse::RoomListSnapshot { snapshot } => snapshot,
        other => panic!("unexpected response: {other:?}"),
    };
    assert!(snapshot("local")
        .projects
        .iter()
        .any(|project| project.id == "envp01-no-agent"));
    assert!(snapshot("foreign")
        .projects
        .iter()
        .all(|project| project.id != "envp01-no-agent"));
    let read =
        LocalDaemonRequest::GetProjectEnvironment(crate::local::GetProjectEnvironmentRequest {
            project_id: "envp01-no-agent".into(),
            checkout_path: None,
        });
    match harness.dispatch_as_user("local", read.clone()).unwrap() {
        LocalDaemonResponse::ProjectEnvironment { environment } => {
            assert!(!environment.exists);
            assert_eq!(environment.revision, 0);
            assert_eq!(environment.checkout_path, "/plain/folder");
        }
        other => panic!("unexpected response: {other:?}"),
    }
    assert!(harness
        .dispatch_as_user("foreign", read)
        .unwrap_err()
        .to_string()
        .contains("does not own"));
    let save = |expected_revision: u64, script: &str| {
        LocalDaemonRequest::SaveProjectEnvironment(crate::local::SaveProjectEnvironmentRequest {
            project_id: "envp01-no-agent".into(),
            expected_revision,
            setup: crate::local::ProjectEnvironmentSetupField {
                script: script.into(),
            },
            variables: "LOG_LEVEL=debug".into(),
            secrets: vec![],
            files: vec![],
            mcps: vec![],
            skills: vec![],
        })
    };
    match harness.dispatch_as_user("local", save(0, "make")).unwrap() {
        LocalDaemonResponse::ProjectEnvironmentSaved { environment } => {
            assert_eq!(environment.revision, 1);
            assert_eq!(environment.setup.script, "make");
        }
        other => panic!("unexpected response: {other:?}"),
    }
    match harness.dispatch_as_user("local", save(0, "stale")).unwrap() {
        LocalDaemonResponse::ProjectEnvironmentConflict { environment } => {
            assert_eq!(environment.revision, 1);
            assert_eq!(environment.setup.script, "make");
        }
        other => panic!("unexpected response: {other:?}"),
    }
    harness.with_app(|app| assert!(app.sessions().list_sessions().is_empty()));
    let root = harness.with_app(|app| app.config().private_runtime_state_root());
    harness
        .dispatch_as_user(
            "local",
            LocalDaemonRequest::DeleteProject(DeleteProjectRequest {
                project_id: "envp01-no-agent".into(),
            }),
        )
        .unwrap();
    assert!(!root
        .join("project-environment")
        .read_dir()
        .unwrap()
        .any(|entry| entry
            .unwrap()
            .path()
            .extension()
            .is_some_and(|extension| extension == "json")));
}

#[test]
fn envp01_removed_environment_requests_are_unknown_variants() {
    for name in [
        "DetectProjectEnvironment",
        "PreviewEnvironmentDiff",
        "SaveProjectEnvironmentRevision",
        "PlanProjectEnvironment",
        "ApplyProjectEnvironment",
        "CheckProjectEnvironment",
        "RetryEnvironmentOperation",
        "ExportProjectEnvironment",
        "PreviewEnvironmentImport",
        "CommitEnvironmentImport",
        "GetProjectEnvironmentManifest",
        "AdjustProjectEnvironment",
        "StartProjectEnvironmentSetup",
        "GetProjectEnvironmentSetupStatus",
        "CancelProjectEnvironmentSetup",
        "RetryProjectEnvironmentSetup",
    ] {
        let request = serde_json::json!({ name: {} });
        assert!(
            serde_json::from_value::<LocalDaemonRequest>(request).is_err(),
            "{name} must no longer exist"
        );
    }
}

// MP-08 / MP-10 / MP-11: the real spawn admission seam returns a typed action.
#[test]
fn absent_spawn_profile_is_actionable_through_the_public_dispatcher() {
    let worktree = crate::test_support::TestWorktree::new("absent-spawn-profile");
    let harness = LocalRouterTestHarness::new();
    let session = match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree.session_request(),
        ))
        .unwrap()
    {
        LocalDaemonResponse::SessionCreated { session, .. } => session,
        other => panic!("unexpected response: {other:?}"),
    };
    let request = serde_json::from_value(serde_json::json!({"SpawnAgent":{
        "session_id": session.id(), "provider":"codex", "account_profile":"absent-profile-canary"
    }}))
    .unwrap();
    let error = harness.dispatch(request).unwrap_err();
    let mapped = crate::transport::kernel_protocol::map_kernel_error(&error);
    assert_eq!(mapped.code, "provider_profile_unavailable");
    assert!(!mapped.retryable);
    assert!(mapped.message.contains("Provider Accounts"));
    assert!(mapped.message.contains("absent-profile-canary"));
}

#[test]
fn retirement_keeps_default_project_after_last_room_ends_and_kernel_restarts() {
    let config = DaemonConfig::for_tests();
    let worktree = crate::test_support::TestWorktree::new("retirement-default-project");
    let session = {
        let harness = LocalRouterTestHarness::with_config(config.clone());
        let session = match harness
            .dispatch(LocalDaemonRequest::CreateSession(
                worktree.session_request(),
            ))
            .unwrap()
        {
            LocalDaemonResponse::SessionCreated { session, .. } => session,
            other => panic!("unexpected create: {other:?}"),
        };
        harness
            .dispatch(LocalDaemonRequest::EndSession(EndSessionRequest {
                session_id: session.id().to_string(),
            }))
            .unwrap();
        session
    };
    let harness = LocalRouterTestHarness::with_config(config);
    match harness
        .dispatch(LocalDaemonRequest::RestoreProject(RestoreProjectRequest {
            project_id: session.project_id().to_string(),
        }))
        .expect("a Default project with retired Rooms must survive restart")
    {
        LocalDaemonResponse::ProjectRestored { project, sessions } => {
            assert_eq!(
                project.status(),
                crate::session::RuntimeProjectStatus::Active
            );
            assert!(
                sessions.is_empty(),
                "a Room ended by hand is not reopened by a project restore"
            );
        }
        other => panic!("unexpected restore: {other:?}"),
    }
    assert_eq!(
        session_state(&harness, session.id()).status(),
        crate::session::SessionStatus::Ended
    );
}

fn seed_codex_catalog(harness: &LocalRouterTestHarness) {
    let owner = crate::session::DEFAULT_LOCAL_USER_ID;
    harness.with_app_mut(|app| {
        let profile = app
            .provider_account_profile_registry()
            .get(owner, "codex", "default")
            .unwrap()
            .profile_id;
        let request = crate::local::GetProviderCatalogRequest {
            provider: Some("codex".to_string()),
            account_profiles: std::collections::BTreeMap::from([("codex".to_string(), profile)]),
            ..Default::default()
        };
        let key = crate::boundary_helpers::provider_catalog_cache_key(owner, &request);
        let model = crate::provider::OpenCodeProviderModel {
            id: "gpt-6.1-sol".to_string(),
            name: "GPT-6.1 Sol".to_string(),
            status: "active".to_string(),
            aliases: Vec::new(),
            limit: None,
            variants: ["low", "high"]
                .iter()
                .map(|variant| (variant.to_string(), serde_json::json!({})))
                .collect(),
            service_tiers: Vec::new(),
            default_service_tier: None,
        };
        app.provider_catalog_projection_store().update_scoped(
            &key,
            crate::provider::OpenCodeProviderCatalog {
                all: vec![crate::provider::OpenCodeProviderInfo {
                    id: "codex".to_string(),
                    name: "codex".to_string(),
                    remote_machine_aliases: Vec::new(),
                    models: std::collections::BTreeMap::from([(model.id.clone(), model)]),
                }],
                default: std::collections::BTreeMap::from([(
                    "codex".to_string(),
                    "gpt-6.1-sol".to_string(),
                )]),
                connected: vec!["codex".to_string()],
            },
        );
    });
}

// MP-08 / MP-10: a spawned agent and a new Room's first agent store a concrete model and variant.
#[test]
fn spawn_and_create_session_store_the_account_default_model_and_variant() {
    let worktree = crate::test_support::TestWorktree::new("spawn-concrete-model");
    let harness = LocalRouterTestHarness::new();
    seed_codex_catalog(&harness);
    let created = harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    provider: "codex".to_string(),
                    ..Default::default()
                }),
        ))
        .unwrap();
    let LocalDaemonResponse::SessionCreated {
        session,
        agent: Some(agent),
        ..
    } = created
    else {
        panic!("unexpected response: {created:?}");
    };
    assert_eq!(agent.model(), Some("gpt-6.1-sol"));
    assert_eq!(agent.effort(), Some("high"));

    let request = serde_json::from_value(serde_json::json!({"SpawnAgent":{
        "session_id": session.id(), "provider": "codex"
    }}))
    .unwrap();
    let LocalDaemonResponse::AgentSpawned { agent, .. } = harness.dispatch(request).unwrap() else {
        panic!("unexpected response");
    };
    assert_eq!(agent.model(), Some("gpt-6.1-sol"));
    assert_eq!(agent.effort(), Some("high"));
}
