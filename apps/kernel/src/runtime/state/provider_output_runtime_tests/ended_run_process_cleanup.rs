use std::net::TcpListener;
use std::time::{Duration, Instant};

use super::*;
use crate::provider::{
    AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, ProviderRunState,
    RuntimeProviderRun,
};

struct UnresponsiveOpenCodeFixture {
    _worktree: crate::test_support::TestWorktree,
    session_id: String,
    agent_id: String,
    attachment_id: String,
    run: RuntimeProviderRun,
    pid: i32,
    abort_marker: std::path::PathBuf,
}

fn free_loopback_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("loopback port should bind");
    listener.local_addr().expect("local addr").port()
}

fn unresponsive_opencode_server_script() -> &'static str {
    r#"import http.server, json, socketserver, sys, threading

port = int(sys.argv[1])
ready_file = sys.argv[2]
abort_file = sys.argv[3]

class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, format, *args):
        pass
    def _send(self, status, body, content_type="application/json"):
        data = body.encode("utf-8") if isinstance(body, str) else body
        self.send_response(status)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(data)
    def _drain_body(self):
        length = int(self.headers.get("Content-Length", "0"))
        if length > 0:
            self.rfile.read(length)
    def do_GET(self):
        if self.path == "/global/health":
            self._send(200, json.dumps({"healthy": True}))
        elif self.path == "/config":
            self._send(200, json.dumps({"model": "opencode/test-model"}))
        elif self.path == "/agent":
            self._send(200, json.dumps([]))
        elif self.path in ("/provider", "/config/providers"):
            self._send(200, json.dumps({
                "all": [{"id": "opencode", "name": "OpenCode", "models": {"test-model": {"id": "test-model", "name": "Test"}}}],
                "connected": ["opencode"],
                "default": {"opencode": "test-model"},
            }))
        elif self.path == "/event":
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(b": connected\n\n")
            self.wfile.flush()
            try:
                while True:
                    threading.Event().wait(1.0)
            except Exception:
                pass
        elif self.path.endswith("/message?limit=100"):
            self._send(200, json.dumps([]))
        elif self.path == "/session/status":
            self._send(200, json.dumps({}))
        else:
            self._send(404, json.dumps({"error": self.path}))
    def do_PATCH(self):
        self._drain_body()
        self._send(200, json.dumps({}))
    def do_POST(self):
        self._drain_body()
        if self.path == "/session":
            self._send(200, json.dumps({"id": "ses-unresponsive"}))
        elif self.path.endswith("/abort"):
            with open(abort_file, "w") as handle:
                handle.write("abort-attempted\n")
            self._send(500, json.dumps({"error": "unresponsive abort"}))
        elif self.path.endswith("/prompt_async"):
            self._send(500, json.dumps({"error": "unresponsive prompt"}))
        else:
            self._send(404, json.dumps({"error": self.path}))

class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True

server = Server(("127.0.0.1", port), Handler)
with open(ready_file, "w") as handle:
    handle.write("ready\n")
server.serve_forever()
"#
}

fn spawn_unresponsive_opencode_fixture(
    app: &mut DaemonApp,
    name: &str,
) -> UnresponsiveOpenCodeFixture {
    let worktree = crate::test_support::TestWorktree::new(name);
    let (session, agent) = crate::app::KernelSessionService::new(app)
        .create_session(worktree.session_request())
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(app)
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            format!("client-{name}"),
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should attach");

    let port = free_loopback_port();
    let ready_file = worktree.path().join("server.ready");
    let abort_marker = worktree.path().join("abort.called");
    let script_path = worktree.path().join("fake_opencode_server.py");
    std::fs::write(&script_path, unresponsive_opencode_server_script())
        .expect("fixture server script should write");

    let request = LaunchProviderRequest::new(
        session.id(),
        "opencode",
        "opencode",
        "default",
        "opencode/test-model",
    )
    .with_agent_id(agent.id());
    let mut run = RuntimeProviderRun::new(
        format!("provider-run-{name}"),
        &request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "opencode:serve".to_string(),
            pty_target: None,
            pty_program: Some("python3".to_string()),
            pty_args: vec![
                script_path.display().to_string(),
                port.to_string(),
                ready_file.display().to_string(),
                abort_marker.display().to_string(),
            ],
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: Some(worktree.path().to_path_buf()),
            structured_endpoint: Some(format!("http://127.0.0.1:{port}")),
        },
    );
    run.mark_running();

    app.providers_mut().insert_run_for_test(run.clone());
    app.providers_mut()
        .wait_for_terminate_like_production_in_tests();
    app.sessions
        .set_active_provider_run(session.id(), Some(run.id().to_string()))
        .expect("active provider run should be set");
    app.pty_mut()
        .spawn_for_run(&run)
        .expect("managed OpenCode fixture process should spawn");
    crate::app::ProviderProcessTracker::new(app)
        .register_managed_run(&run)
        .expect("managed OpenCode fixture process should be tracked");

    let deadline = Instant::now() + Duration::from_secs(5);
    while !ready_file.exists() {
        assert!(
            Instant::now() < deadline,
            "fixture OpenCode HTTP server did not become ready"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    app.providers()
        .initialize_runtime(&run)
        .expect("OpenCode runtime should bind to fixture HTTP server");
    let pid = app
        .pty()
        .process_id(run.id())
        .expect("PTY process id should resolve")
        .expect("PTY process id should be present") as i32;
    assert!(
        crate::test_support::process_alive(pid),
        "fixture OpenCode process {pid} should be alive before ending the run"
    );

    UnresponsiveOpenCodeFixture {
        _worktree: worktree,
        session_id: session.id().to_string(),
        agent_id: agent.id().to_string(),
        attachment_id: attachment.id().to_string(),
        run,
        pid,
        abort_marker,
    }
}

#[tokio::test]
async fn failed_opencode_submit_and_abort_retires_unresponsive_server_process() {
    let mut app = DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).expect("daemon boots");
    let fixture = spawn_unresponsive_opencode_fixture(&mut app, "opencode-submit-abort-fail");
    let prompt = crate::session::PromptQueueItem::new(
        "prompt-submit-fail",
        &fixture.attachment_id,
        &fixture.agent_id,
        "trigger unresponsive opencode failure",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(&fixture.session_id, prompt, false)
        .expect("prompt should submit");
    let active_prompt = app
        .prompt_owner_active_prompt_for_agent(&fixture.session_id, &fixture.agent_id)
        .expect("active prompt lookup should succeed")
        .expect("prompt should be active");
    let dispatch = crate::app::KernelPromptDispatch {
        session_id: fixture.session_id.clone(),
        provider_run_id: fixture.run.id().to_string(),
        agent_id: fixture.agent_id.clone(),
        prompt_id: active_prompt.id().to_string(),
        target_active_prompt_id: None,
        source_attachment_id: fixture.attachment_id.clone(),
        prompt: "trigger unresponsive opencode failure".to_string(),
        hidden_system_context: String::new(),
        attachments: Vec::new(),
        prompt_origin: crate::session::PromptOrigin::Chariox,
        external_provider: None,
        external_provider_session_id: None,
        external_provider_turn_id: None,
        steering: false,
    };

    let app = Arc::new(Mutex::new(app));
    let _cleanup = InertPtyCleanup {
        app: Arc::clone(&app),
        provider_run_id: fixture.run.id().to_string(),
    };
    let runtime = owned_runtime_state(&app).await;

    runtime
        .enqueue_prompt_dispatch(&dispatch)
        .await
        .expect("structured prompt submit should enqueue");

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        runtime.pump_transport_runtime().await;
        let run_ended = runtime
            .owned
            .provider_store
            .get_run(fixture.run.id())
            .is_ok_and(|run| run.state() == ProviderRunState::Ended);
        let pty_gone = !app.lock().await.pty().has_process(fixture.run.id());
        if run_ended && pty_gone && !crate::test_support::process_alive(fixture.pid) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "unresponsive OpenCode server stayed alive with no owner after submit+abort failure: \
             run_ended={run_ended}, pty_gone={pty_gone}, alive={}, abort_called={}",
            crate::test_support::process_alive(fixture.pid),
            fixture.abort_marker.exists(),
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    assert!(
        fixture.abort_marker.exists(),
        "termination should have attempted OpenCode /abort before failing"
    );
    assert!(
        app.lock()
            .await
            .provider_process_tracking
            .snapshot()
            .processes
            .is_empty(),
        "process tracking should be cleared once the ended OpenCode process is reaped"
    );
}

#[test]
fn ending_opencode_run_with_failed_abort_is_reaped_by_maintenance_even_if_caller_missed_pty_removal(
) {
    let mut app = DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).expect("daemon boots");
    let fixture = spawn_unresponsive_opencode_fixture(&mut app, "opencode-maint-reap");

    let outcome = app
        .providers()
        .terminate_run_provider_only(&fixture.session_id, fixture.run.id())
        .expect("run should end even when OpenCode abort fails");
    assert_eq!(outcome.run().state(), ProviderRunState::Ended);
    assert!(
        fixture.abort_marker.exists(),
        "termination should have attempted OpenCode /abort before failing"
    );

    crate::test_support::finish_provider_retirements(&mut app);

    let still_alive = crate::test_support::process_alive(fixture.pid);
    let still_in_pty = app.pty().has_process(fixture.run.id());
    if still_in_pty {
        let _ = app.pty_mut().remove_process_retrying(fixture.run.id());
    }
    assert!(
        !still_in_pty && !still_alive,
        "maintenance must reap an ended OpenCode run's ownerless process: still_in_pty={still_in_pty}, still_alive={still_alive}"
    );
    assert!(
        app.provider_process_tracking
            .snapshot()
            .processes
            .is_empty(),
        "process tracking must be cleared after maintenance reaps the ended process"
    );
}

#[test]
fn shutdown_cleanup_reaps_already_ended_unresponsive_opencode_process() {
    let mut app = DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).expect("daemon boots");
    let fixture = spawn_unresponsive_opencode_fixture(&mut app, "opencode-shutdown-reap");

    let outcome = app
        .providers()
        .terminate_run_provider_only(&fixture.session_id, fixture.run.id())
        .expect("run should end even when OpenCode abort fails");
    assert_eq!(outcome.run().state(), ProviderRunState::Ended);
    assert!(
        fixture.abort_marker.exists(),
        "termination should have attempted OpenCode /abort before failing"
    );

    app.shutdown_cleanup()
        .expect("shutdown cleanup should reap already-ended provider processes");

    let still_alive = crate::test_support::process_alive(fixture.pid);
    let still_in_pty = app.pty().has_process(fixture.run.id());
    if still_in_pty {
        let _ = app.pty_mut().remove_process_retrying(fixture.run.id());
    }
    assert!(
        !still_in_pty && !still_alive,
        "shutdown cleanup must reap an already-ended OpenCode process: still_in_pty={still_in_pty}, still_alive={still_alive}"
    );
    assert!(
        app.provider_process_tracking
            .snapshot()
            .processes
            .is_empty(),
        "process tracking must be cleared after shutdown cleanup reaps the ended process"
    );
}

#[test]
fn maintenance_does_not_steal_cancelling_stop_or_login_terminal() {
    let mut app = DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).expect("daemon boots");
    let fixture = spawn_unresponsive_opencode_fixture(&mut app, "opencode-stop-guard");

    let login_id = "provider-login-guard";
    spawn_inert_pty_for_run(&mut app, login_id);

    let prompt = crate::session::PromptQueueItem::new(
        "prompt-cancelling",
        &fixture.attachment_id,
        &fixture.agent_id,
        "active cancelling turn",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(&fixture.session_id, prompt, false)
        .expect("prompt should submit");
    app.prompt_owner_begin_cancelling_active_prompt(&fixture.session_id, &fixture.agent_id)
        .expect("prompt should enter cancelling");
    app.providers_mut()
        .mark_run_ended_provider_only(&fixture.session_id, fixture.run.id())
        .expect("run should mark ended");

    app.finish_pending_provider_retirements();

    let login_alive = app.pty().has_process(login_id);
    let cancelling_alive = app.pty().has_process(fixture.run.id());
    let _ = app.pty_mut().remove_process_retrying(login_id);
    let _ = app.pty_mut().remove_process_retrying(fixture.run.id());
    assert!(
        login_alive,
        "maintenance must never retire a non-provider login terminal PTY"
    );
    assert!(
        cancelling_alive,
        "maintenance must not steal an ended run's PTY while a Cancelling Stop settlement owns it"
    );
}
