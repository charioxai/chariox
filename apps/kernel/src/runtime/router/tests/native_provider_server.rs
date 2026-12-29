// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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

#[tokio::test]
async fn row_2409_opencode_window_form_reply_forwards_body_unchanged_and_withdraws_card() {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let reply_status = Arc::new(AtomicU16::new(204));
    let recorded: Arc<std::sync::Mutex<Vec<(String, String)>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let server_handle = std::thread::spawn({
        let stop = Arc::clone(&stop);
        let reply_status = Arc::clone(&reply_status);
        let recorded = Arc::clone(&recorded);
        move || {
            while !stop.load(Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let mut raw = Vec::new();
                let mut buf = [0_u8; 4096];
                let mut header_end = None;
                let mut content_len = 0_usize;
                loop {
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            let end = pos + 4;
                            header_end = Some(end);
                            let head = String::from_utf8_lossy(&raw[..end]);
                            for line in head.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if raw.len() >= end + content_len {
                            break;
                        }
                    }
                }
                let end = header_end.unwrap_or(raw.len());
                let first_line = String::from_utf8_lossy(&raw[..end])
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .to_string();
                let body = String::from_utf8_lossy(&raw[end..raw.len().min(end + content_len)])
                    .into_owned();
                recorded.lock().unwrap().push((first_line, body));
                let status = reply_status.load(Ordering::Relaxed);
                let resp_body = if status == 204 {
                    ""
                } else {
                    r#"{"message":"already settled"}"#
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} Reply\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp_body}",
                    resp_body.len()
                );
            }
        }
    });

    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).unwrap();
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new("workspace", "worktree"))
        .unwrap();
    let mut started = run("run-form", session.id(), agent.id(), &endpoint);
    started.set_provider_session_id(Some("ses_1".into()));
    started.mark_running();
    app.providers_mut().insert_run_for_test(started);
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 1);
    let bridge = router
        ._native_interaction_bridge
        .clone()
        .expect("router installs native interaction bridge");
    let dispatch_reply = |path: &str, body: serde_json::Value| {
        let request = LocalDaemonRequest::NativeProviderServer(NativeProviderServerRequest {
            session_id: session.id().to_string(),
            agent_id: agent.id().to_string(),
            operation: NativeServerOperation::Request {
                method: "POST".into(),
                path: path.into(),
                body: Some(body),
            },
        });
        let mut command = KernelCommand::from_local_request("window", None, None, &request);
        command.caller.user_id = Some(agent.owner_user_id().into());
        router.dispatch(command, request)
    };

    let open_form_card = |form_id: &str| {
        let interaction = crate::session::RuntimeInteraction::new(
            format!("opencode-question-{form_id}-0-0"),
            agent.id().to_string(),
            crate::session::RuntimeInteractionKind::Choice,
            crate::session::RuntimeInteractionLevel::Info,
            Some("Color (1/2)".into()),
            "Pick a color?",
            vec![
                crate::session::RuntimeInteractionChoice::new(
                    "option-0", "Crimson", "Crimson", None,
                ),
                crate::session::RuntimeInteractionChoice::new("cancel", "Cancel", "cancel", None),
            ],
            Some(crate::session::RuntimeInteractionCustomChoice::new(
                "other",
                "Other",
                Some("Type your answer".to_string()),
                Some(1),
                Some(4000),
            )),
            None,
            None,
        )
        .with_card_type("Question")
        .with_native_origin(Some(
            crate::session::NativeInteractionOrigin::ProviderStartup {
                provider_run_id: "run-form".into(),
            },
        ));
        let bridge = Arc::clone(&bridge);
        let sid = session.id().to_string();
        std::thread::spawn(move || bridge.request_blocking(&sid, interaction))
    };

    // Wait helper until the card appears on the session.
    let wait_card_visible = |card_id: &str| {
        let runtime_state = router.runtime_state.clone();
        let sid = session.id().to_string();
        let card_id = card_id.to_string();
        async move {
            for _ in 0..100 {
                if let Ok(s) = runtime_state.owned.session_store.get_session(&sid) {
                    if s.active_interactions().iter().any(|i| i.id() == card_id) {
                        return;
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            panic!("card {card_id} never appeared");
        }
    };

    // 1. Skipped first question, empty skipped-all form, and custom text before listed option
    //    all forward unchanged and immediately withdraw the open card.
    for (form_id, payload) in [
        (
            "frm_skip",
            serde_json::json!({ "answer": { "q1": ["Mango"] } }),
        ),
        ("frm_empty", serde_json::json!({ "answer": {} })),
        (
            "frm_custom",
            serde_json::json!({ "answer": { "q0": ["my text", "Mango"] } }),
        ),
    ] {
        let waiter = open_form_card(form_id);
        let card_id = format!("opencode-question-{form_id}-0-0");
        wait_card_visible(&card_id).await;

        let path = format!("/api/session/ses_1/form/{form_id}/reply");
        let response = dispatch_reply(&path, payload.clone()).await.unwrap();
        assert!(
            matches!(
                response,
                LocalDaemonResponse::NativeProviderServer {
                    result: NativeServerResult::Response { status: 204, .. }
                }
            ),
            "{response:?}"
        );
        let resolution = tokio::task::spawn_blocking(move || waiter.join().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert!(
            resolution.withdrawn,
            "2xx window form reply must withdraw open card {card_id}"
        );
        let current = router
            .runtime_state
            .owned
            .session_store
            .get_session(session.id())
            .unwrap();
        assert!(
            !current
                .active_interactions()
                .iter()
                .any(|i| i.id() == card_id),
            "card {card_id} must be removed from active interactions"
        );
        let last = recorded.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last.0, format!("POST {path} HTTP/1.1"));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&last.1).unwrap(),
            payload
        );
    }

    // 2. Upstream non-2xx (409) and wrong-conversation refusal leave the open card untouched.
    let waiter = open_form_card("frm_keep");
    wait_card_visible("opencode-question-frm_keep-0-0").await;

    let wrong_session = dispatch_reply(
        "/api/session/ses_other/form/frm_keep/reply",
        serde_json::json!({ "answer": { "q0": "Crimson" } }),
    )
    .await;
    assert!(wrong_session.is_err(), "wrong session must be refused");

    reply_status.store(409, Ordering::Relaxed);
    let settled_resp = dispatch_reply(
        "/api/session/ses_1/form/frm_keep/reply",
        serde_json::json!({ "answer": { "q0": "Crimson" } }),
    )
    .await
    .unwrap();
    assert!(
        matches!(
            settled_resp,
            LocalDaemonResponse::NativeProviderServer {
                result: NativeServerResult::Response { status: 409, .. }
            }
        ),
        "{settled_resp:?}"
    );
    let still_open = router
        .runtime_state
        .owned
        .session_store
        .get_session(session.id())
        .unwrap();
    assert!(
        still_open
            .active_interactions()
            .iter()
            .any(|i| i.id() == "opencode-question-frm_keep-0-0"),
        "409 or wrong-session refusal must leave the open card intact"
    );

    // Cleanly withdraw the final test card so the waiter thread exits.
    router
        .runtime_state
        .owned
        .withdraw_agent_interactions_with_prefix(
            session.id(),
            agent.id(),
            "opencode-question-frm_keep-",
        )
        .unwrap();
    let _ = tokio::task::spawn_blocking(move || waiter.join().unwrap()).await;

    stop.store(true, Ordering::Relaxed);
    let _ = server_handle.join();
}
