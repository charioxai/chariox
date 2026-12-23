// Row 1508: the kernel, not a client comparing ids, says whether a viewer owns the Room it reads,
// and refuses the views that belong to the owner to a guest who joined the same Room.
use super::historical_workflows::terminal_command;
use super::*;
use crate::local::{
    AttachSessionViewRequest, KernelBrowserCommand, KernelBrowserRequest, ListConnectorsRequest,
    ListKernelDirectoryRequest, ListScriptsRequest, RoomTerminalOperation, RoomTerminalRequest,
};

const ENROLLED_OWNER: &str = "kernel-owner";
const GUEST: &str = "user-2";

fn room_with_a_guest(
    label: &str,
    enrolled: bool,
) -> (CommandRouter, String, crate::test_support::TestWorktree) {
    let worktree = crate::test_support::TestWorktree::new(label);
    let mut config = DaemonConfig::for_tests();
    if enrolled {
        config.cloud_relay = Some(crate::config::PersistedCloudRelayProfile {
            user_id: ENROLLED_OWNER.into(),
            realm_id: "test-realm".into(),
            ..Default::default()
        });
    }
    let app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let session = app
        .sessions_mut()
        .create_session(worktree.session_request())
        .expect("session should be created");
    let session_id = session.id().to_string();
    let (_, invite) = app
        .sessions_mut()
        .create_session_invite(
            &session_id,
            "invite-guest".to_string(),
            DEFAULT_LOCAL_USER_ID.to_string(),
            None,
            Some(1),
            crate::session::CollaborationLevel::Full,
        )
        .expect("invite should be created");
    app.sessions_mut()
        .join_session_invite(&session_id, invite.invite_id(), GUEST.to_string(), 1)
        .expect("guest should join the Room");
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    (router, session_id, worktree)
}

async fn viewer_owns_room(router: &CommandRouter, session_id: &str, user: &str) -> [bool; 2] {
    let read = LocalDaemonRequest::GetSessionState(GetSessionStateRequest {
        session_id: session_id.into(),
    });
    let LocalDaemonResponse::SessionState {
        viewer_owns_room: read,
        ..
    } = router
        .dispatch(terminal_command(&read, Some(user)), read)
        .await
        .expect("a member reads the Room")
    else {
        panic!("expected the Room's state")
    };
    let attach = LocalDaemonRequest::AttachSessionView(AttachSessionViewRequest {
        session_id: session_id.into(),
        client_id: format!("client-{user}"),
        capability_level: crate::attachment::ClientCapabilityLevel::FullTerminal,
        preferred_agent_id: None,
        latest_prompt_count: None,
    });
    let LocalDaemonResponse::SessionViewAttached { state, .. } = router
        .dispatch(terminal_command(&attach, Some(user)), attach)
        .await
        .expect("a member opens the Room")
    else {
        panic!("expected the Room's first view")
    };
    let LocalDaemonResponse::SessionState {
        viewer_owns_room: attached,
        ..
    } = *state
    else {
        panic!("expected the Room's state")
    };
    [read, attached]
}

#[test]
fn the_kernel_tells_the_owner_and_the_guest_apart() {
    run_remote_authorization_large_stack_test("room-viewer-ownership", || async {
        let (router, session_id, _worktree) = room_with_a_guest("viewer-local", false);
        assert_eq!(
            viewer_owns_room(&router, &session_id, DEFAULT_LOCAL_USER_ID).await,
            [true, true],
            "the owner of a machine that is not signed in to Cloud"
        );
        assert_eq!(
            viewer_owns_room(&router, &session_id, GUEST).await,
            [false, false]
        );

        let (router, session_id, _worktree) = room_with_a_guest("viewer-enrolled", true);
        assert_eq!(
            viewer_owns_room(&router, &session_id, ENROLLED_OWNER).await,
            [true, true],
            "the signed-in owner of a Room made before the machine was enrolled"
        );
        assert_eq!(
            viewer_owns_room(&router, &session_id, GUEST).await,
            [false, false]
        );
    });
}

#[test]
fn a_guest_is_refused_the_views_that_belong_to_the_owner() {
    run_remote_authorization_large_stack_test("room-guest-owner-views", || async {
        let (router, session_id, worktree) = room_with_a_guest("guest-owner-views", true);
        let requests = [
            LocalDaemonRequest::KernelBrowser(KernelBrowserRequest {
                command: KernelBrowserCommand::State,
            }),
            LocalDaemonRequest::RoomTerminal(RoomTerminalRequest {
                session_id,
                acting_agent: None,
                host_agent: None,
                operation: RoomTerminalOperation::List,
            }),
            LocalDaemonRequest::ListKernelDirectory(ListKernelDirectoryRequest {
                path: worktree.path().display().to_string(),
                offset: 0,
            }),
            LocalDaemonRequest::ListScripts(ListScriptsRequest { workspace_id: None }),
            LocalDaemonRequest::ListConnectors(ListConnectorsRequest),
        ];
        for request in requests {
            // The relay checks who is asking before it hands a request to the router.
            let command = terminal_command(&request, Some(GUEST));
            let refused = match router.authorize_relay_collaborator_request(&command, &request) {
                Ok(()) => router.dispatch(command, request.clone()).await,
                Err(error) => Err(error),
            };
            assert!(
                refused.is_err(),
                "{request:?} answered a guest: {refused:?}"
            );
        }
    });
}
