use super::*;
use crate::local::{NativeProviderServerRequest, NativeServerOperation, NativeServerResult};
use crate::provider::{
    AgentEndpointMode, FakeOpenCodeServer, LaunchProviderRequest, PromptReply,
    ProviderLaunchResult, RuntimeProviderRun,
};

fn run(run_id: &str, session_id: &str, agent_id: &str, address: &str) -> RuntimeProviderRun {
    let launch = LaunchProviderRequest::new(session_id, "opencode", "opencode", "default", "a/b")
        .with_agent_id(agent_id);
    RuntimeProviderRun::new(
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
    )
}

// MP-08 / MP-11: the server shows and changes everything of the agent's conversation, so only who
// acts for the agent's owner reaches it, and only the server of that agent. A restart ends the run
// of an idle agent and the next message starts another one, so the window names no run.
#[tokio::test]
async fn opencodes_window_reaches_the_server_of_the_owners_own_agent_only() {
    let server = FakeOpenCodeServer::start(PromptReply::Dropped);
    let other_server = FakeOpenCodeServer::start(PromptReply::Dropped);
    let next_server = FakeOpenCodeServer::start(PromptReply::Dropped);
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
    let mut other = run(
        "run-other",
        other_session.id(),
        other_agent.id(),
        &other_server.endpoint,
    );
    other.mark_running();
    app.providers_mut().insert_run_for_test(other);
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let ask = |user: &str| {
        let request = LocalDaemonRequest::NativeProviderServer(NativeProviderServerRequest {
            session_id: session.id().to_string(),
            agent_id: agent.id().to_string(),
            operation: NativeServerOperation::Request {
                method: "GET".into(),
                path: "/api/reference".into(),
                body: None,
            },
        });
        let mut command = KernelCommand::from_local_request("window", None, None, &request);
        command.caller.user_id = Some(user.into());
        router.dispatch(command, request)
    };

    let no_run = ask(agent.owner_user_id()).await.unwrap_err().to_string();
    assert!(no_run.contains("starts with the next message"), "{no_run}");

    for (run_id, server) in [("run-1", &server), ("run-2", &next_server)] {
        let mut started = run(run_id, session.id(), agent.id(), &server.endpoint);
        app.lock()
            .await
            .providers_mut()
            .insert_run_for_test(started.clone());
        let starting = ask(agent.owner_user_id()).await.unwrap_err().to_string();
        assert!(starting.contains("is starting"), "{starting}");
        started.mark_running();
        app.lock()
            .await
            .providers_mut()
            .insert_run_for_test(started.clone());
        let refused = ask("private-member").await;
        assert!(
            matches!(refused, Err(DaemonError::OwnershipAccessDenied { .. })),
            "{refused:?}"
        );
        assert!(server.requests().is_empty());
        let answered = ask(agent.owner_user_id()).await.unwrap();
        assert!(
            matches!(
                &answered,
                LocalDaemonResponse::NativeProviderServer {
                    result: NativeServerResult::Response { status: 200, .. }
                }
            ),
            "{answered:?}"
        );
        assert_eq!(server.requests(), ["GET /api/reference HTTP/1.1"]);
        started.mark_ended();
        app.lock()
            .await
            .providers_mut()
            .insert_run_for_test(started);
    }
    assert!(other_server.requests().is_empty());
}
