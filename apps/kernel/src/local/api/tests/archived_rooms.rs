use super::*;
use crate::local::RestoreSessionRequest;

fn create_room(
    harness: &LocalRouterTestHarness,
    worktree: &crate::test_support::TestWorktree,
    alias: &str,
) -> (crate::session::RuntimeSession, String) {
    match harness
        .dispatch(LocalDaemonRequest::CreateSession(
            worktree
                .session_request()
                .with_alias(alias)
                .with_project_selection(SessionProjectSelection::New { name: None }),
        ))
        .expect("the Room is created")
    {
        LocalDaemonResponse::SessionCreated { session, agent, .. } => {
            (session, agent.id().to_string())
        }
        other => panic!("unexpected create: {other:?}"),
    }
}

fn end_room(harness: &LocalRouterTestHarness, session_id: &str) {
    harness
        .dispatch(LocalDaemonRequest::EndSession(EndSessionRequest {
            session_id: session_id.to_string(),
        }))
        .expect("the Room is archived");
}

/// What the `archived_rooms` kernel resource shows the owner.
fn archived_rooms(harness: &LocalRouterTestHarness) -> Vec<crate::local::ArchivedSessionSummary> {
    harness
        .runtime_state()
        .list_archived_sessions(crate::session::DEFAULT_LOCAL_USER_ID)
        .expect("archived Rooms are listed")
}

fn restore_room(
    harness: &LocalRouterTestHarness,
    session_id: &str,
) -> Result<LocalDaemonResponse, DaemonError> {
    harness.dispatch(LocalDaemonRequest::RestoreSession(RestoreSessionRequest {
        session_id: session_id.to_string(),
    }))
}

#[test]
fn archived_room_is_listed_after_restart_and_restore_session_brings_it_back_with_its_agent() {
    let config = DaemonConfig::for_tests();
    let first = crate::test_support::TestWorktree::new("archived-rooms-first");
    let second = crate::test_support::TestWorktree::new("archived-rooms-second");
    let (older, older_agent, newer) = {
        let harness = LocalRouterTestHarness::with_config(config.clone());
        let (older, older_agent) = create_room(&harness, &first, "older-notes");
        let (newer, _) = create_room(&harness, &second, "newer-notes");
        end_room(&harness, older.id());
        thread::sleep(Duration::from_millis(5));
        end_room(&harness, newer.id());
        (older, older_agent, newer)
    };
    // A restarted kernel holds no ended Room in memory; the list reads them from durable state.
    let harness = LocalRouterTestHarness::with_config(config);
    let listed = archived_rooms(&harness);
    assert_eq!(
        listed
            .iter()
            .map(|room| room.id.as_str())
            .collect::<Vec<_>>(),
        vec![newer.id(), older.id()],
        "newest archive first: {listed:?}"
    );
    let summary = &listed[1];
    assert!(older.alias().is_some());
    assert_eq!(summary.alias.as_deref(), older.alias());
    assert_eq!(summary.project_id, older.project_id());
    assert!(summary.archived_at_ms.is_some());

    let restored = match restore_room(&harness, older.id()).expect("an archived Room restores") {
        LocalDaemonResponse::SessionRestored { session } => session,
        other => panic!("unexpected restore: {other:?}"),
    };
    assert_eq!(restored.id(), older.id());
    assert_eq!(restored.status(), crate::session::SessionStatus::Parked);
    let agents = match harness
        .dispatch(LocalDaemonRequest::ListAgents(ListAgentsRequest {
            session_id: older.id().to_string(),
        }))
        .expect("the restored Room's agents are listed")
    {
        LocalDaemonResponse::AgentsListed { agents } => agents,
        other => panic!("unexpected agents: {other:?}"),
    };
    assert_eq!(
        agents.iter().map(|agent| agent.id()).collect::<Vec<_>>(),
        vec![older_agent.as_str()],
        "restore brings back the Room's own agent"
    );
    let sessions = match harness
        .dispatch(LocalDaemonRequest::ListSessions(ListSessionsRequest))
        .expect("Rooms are listed")
    {
        LocalDaemonResponse::SessionsListed { sessions } => sessions,
        other => panic!("unexpected list: {other:?}"),
    };
    assert!(sessions.iter().any(|session| session.id() == older.id()));
    assert_eq!(
        archived_rooms(&harness)
            .iter()
            .map(|room| room.id.as_str())
            .collect::<Vec<_>>(),
        vec![newer.id()]
    );
}

#[test]
fn restore_session_refuses_a_room_that_is_not_archived() {
    let worktree = crate::test_support::TestWorktree::new("archived-rooms-active");
    let harness = LocalRouterTestHarness::new();
    let (session, _) = create_room(&harness, &worktree, "live-notes");
    assert!(archived_rooms(&harness).is_empty());
    let error = restore_room(&harness, session.id()).expect_err("a live Room is not restored");
    assert!(
        matches!(
            error,
            DaemonError::SessionOperationNotAllowed {
                operation: "session.restore",
                ..
            }
        ),
        "unexpected error: {error:?}"
    );
}

#[test]
fn rooms_of_an_archived_project_are_not_listed_and_restore_session_refuses_them() {
    let worktree = crate::test_support::TestWorktree::new("archived-rooms-project");
    let harness = LocalRouterTestHarness::new();
    let (session, _) = create_room(&harness, &worktree, "project-notes");
    harness
        .dispatch(LocalDaemonRequest::ArchiveProject(ArchiveProjectRequest {
            project_id: session.project_id().to_string(),
        }))
        .expect("the idle Project archives");
    assert!(archived_rooms(&harness).is_empty());
    let error =
        restore_room(&harness, session.id()).expect_err("the Project brings this Room back");
    assert!(
        error.to_string().contains("restore the Project"),
        "unexpected error: {error}"
    );
}
