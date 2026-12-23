use super::*;
use crate::local::{NativeProviderServerRequest, NativeServerOperation, NativeServerResult};
use crate::provider::{
    AgentEndpointMode, FakeOpenCodeServer, LaunchProviderRequest, PromptReply,
    ProviderLaunchResult, RuntimeProviderRun,
};

fn run(run_id: &str, session_id: &str, agent_id: &str, address: &str) -> RuntimeProviderRun {
    let launch = LaunchProviderRequest::new(session_id, "opencode", "opencode", "default", "a/b")
        .with_agent_id(agent_id);
    let mut run = RuntimeProviderRun::new(
        run_id,
        &launch,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "opencode:serve".into(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some(address.into()),
        },
    );
    run.mark_running();
    run
}

// MP-08 / MP-11: the server shows and changes everything of the agent's conversation, so only who
// acts for the agent's owner reaches it, and only through a run of that agent.
#[tokio::test]
async fn opencodes_window_reaches_the_server_of_the_owners_own_agent_only() {
    let server = FakeOpenCodeServer::start(PromptReply::Dropped);
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let mut create = |worktree: &str| {
        crate::app::KernelSessionService::new(&mut app)
            .create_session(CreateSessionRequest::new("workspace", worktree))
            .unwrap()
    };
    let (session, agent) = create("worktree");
    let (other_session, other_agent) = create("worktree-2");
    let mut room = app.session_state_store().get_session(session.id()).unwrap();
    room.add_member(
        "private-member",
        None,
        crate::session::CollaborationLevel::Private,
    );
    app.sessions_mut().restore_session(room);
    for run in [
        run("run-own", session.id(), agent.id(), &server.endpoint),
        run(
            "run-other",
            other_session.id(),
            other_agent.id(),
            &server.endpoint,
        ),
    ] {
        app.providers_mut().insert_run_for_test(run);
    }
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 1);
    let ask = |user: &str, run_id: &str| {
        let request = LocalDaemonRequest::NativeProviderServer(NativeProviderServerRequest {
            session_id: session.id().to_string(),
            agent_id: agent.id().to_string(),
            provider_run_id: run_id.to_string(),
            operation: NativeServerOperation::Request {
                method: "GET".into(),
                path: "/api/experimental/anything".into(),
                body: None,
            },
        });
        let mut command = KernelCommand::from_local_request("window", None, None, &request);
        command.caller.user_id = Some(user.into());
        router.dispatch(command, request)
    };

    let refused = ask("private-member", "run-own").await;
    assert!(
        matches!(refused, Err(DaemonError::OwnershipAccessDenied { .. })),
        "{refused:?}"
    );
    let foreign = ask(agent.owner_user_id(), "run-other").await;
    assert!(
        matches!(foreign, Err(DaemonError::ProviderRunNotInSession { .. })),
        "{foreign:?}"
    );
    assert!(server.requests().is_empty());

    let answered = ask(agent.owner_user_id(), "run-own").await.unwrap();
    assert!(
        matches!(
            &answered,
            LocalDaemonResponse::NativeProviderServer {
                result: NativeServerResult::Response { status: 200, .. }
            }
        ),
        "{answered:?}"
    );
    assert_eq!(
        server.requests(),
        ["GET /api/experimental/anything HTTP/1.1"]
    );
}
