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
        path = self.path.split("?")[0]
        if path == "/api/info":
            self._send(200, json.dumps({"version": "2.6.7", "pid": 1}))
        elif path == "/api/config":
            self._send(200, json.dumps([{"type": "document", "info": {"model": "opencode/test-model"}}]))
        elif path == "/api/model":
            self._send(200, json.dumps({"data": [{"id": "test-model", "providerID": "opencode", "name": "Test",
                "status": "active", "enabled": True, "variants": []}]}))
        elif path == "/api/model/default":
            self._send(200, json.dumps({"data": {"id": "test-model", "providerID": "opencode"}}))
        elif path == "/api/provider":
            self._send(200, json.dumps({"data": [{"id": "opencode", "name": "OpenCode"}, {"id": "chariox-model-list-end"}]}))
        elif path == "/api/session/active":
            self._send(200, json.dumps({"data": {}}))
        elif path == "/api/agent" or path.endswith("/message"):
            self._send(200, json.dumps({"data": []}))
        elif path == "/api/event":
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
        else:
            self._send(404, json.dumps({"error": self.path}))
    def do_PATCH(self):
        self._drain_body()
        self._send(200, json.dumps({}))
    def do_POST(self):
        self._drain_body()
        if self.path == "/api/session":
            self._send(200, json.dumps({"data": {"id": "ses-unresponsive"}}))
        elif self.path.endswith("/interrupt"):
            with open(abort_file, "w") as handle:
                handle.write("abort-attempted\n")
            self._send(500, json.dumps({"error": "unresponsive abort"}))
        elif self.path.endswith("/prompt"):
            self._send(500, json.dumps({"error": "unresponsive prompt"}))
        elif self.path.endswith(("/agent", "/model")):
            self._send(200, json.dumps({}))
        else:
            self._send(404, json.dumps({"error": self.path}))
    def do_DELETE(self):
        self._send(200, json.dumps({}))
    def do_PUT(self):
        self._drain_body()
        self._send(200, json.dumps({}))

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
        "termination should have attempted OpenCode's stop before failing"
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
        "termination should have attempted OpenCode's stop before failing"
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
        "termination should have attempted OpenCode's stop before failing"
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

#[test]
fn maintenance_does_not_steal_ended_run_after_stop_retiring_begins() {
    let mut app = DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).expect("daemon boots");
    let fixture = spawn_unresponsive_opencode_fixture(&mut app, "opencode-stop-retiring-guard");

    let prompt = crate::session::PromptQueueItem::new(
        "prompt-cancelling-retiring",
        &fixture.attachment_id,
        &fixture.agent_id,
        "active cancelling turn after terminate_owned_processes",
        crate::session::PromptStatus::Queued,
    );
    app.prompt_owner_submit_prepared_prompt(&fixture.session_id, prompt, false)
        .expect("prompt should submit");
    app.prompt_owner_begin_cancelling_active_prompt(&fixture.session_id, &fixture.agent_id)
        .expect("prompt should enter cancelling");
    app.providers_mut()
        .mark_run_ended_provider_only(&fixture.session_id, fixture.run.id())
        .expect("run should mark ended");

    let hold = app
        .pty_mut()
        .hold_retirement_for_test(fixture.run.id())
        .expect("retirement hold should attach");
    // Mirrors `finish_owned_prompt_abort_follow_ups`: sets `retirement_requested` and
    // `stop_retiring` on the already-ended run's PTY while the Cancelling Stop settlement
    // still owns cleanup of its detached tool tree.
    let _ = app.pty_mut().terminate_owned_processes(fixture.run.id());

    let process_key = app
        .pty()
        .process_key(fixture.run.id())
        .expect("PTY process key should remain present while stop settlement owns it");
    assert!(
        app.pty().process_retirement_states().into_iter().any(
            |(key, retirement_requested, stop_retiring)| {
                key == process_key && retirement_requested && stop_retiring
            }
        ),
        "terminate_owned_processes should mark the ended run's PTY as stop_retiring"
    );

    app.finish_pending_provider_retirements();

    let stolen_while_cancelling = hold.was_entered();
    let kept_while_cancelling = app.pty().has_process(fixture.run.id());

    hold.release();
    app.prompt_owner_finalize_active_prompt_cancellation(&fixture.session_id, &fixture.agent_id)
        .expect("cancelling prompt should finalize");

    if kept_while_cancelling {
        crate::test_support::finish_provider_retirements(&mut app);
    }

    let still_in_pty_after_settlement = app.pty().has_process(fixture.run.id());
    let still_alive_after_settlement = crate::test_support::process_alive(fixture.pid);
    if still_in_pty_after_settlement {
        let _ = app.pty_mut().remove_process_retrying(fixture.run.id());
    }

    assert!(
        !stolen_while_cancelling && kept_while_cancelling,
        "maintenance must not steal an already-ended run's PTY after stop_retiring begins while a Cancelling Stop settlement owns it: stolen_while_cancelling={stolen_while_cancelling}, kept_while_cancelling={kept_while_cancelling}"
    );
    assert!(
        !still_in_pty_after_settlement && !still_alive_after_settlement,
        "maintenance must retire the ended run's PTY once the Cancelling prompt settles: still_in_pty={still_in_pty_after_settlement}, still_alive={still_alive_after_settlement}"
    );
    assert!(
        app.provider_process_tracking
            .snapshot()
            .processes
            .is_empty(),
        "process tracking must be cleared once maintenance retires the settled run"
    );
}

#[cfg(unix)]
#[test]
fn shutdown_cleanup_preserves_hot_reload_offered_codex_pty_when_session_cleanup_fails() {
    let mut app = DaemonApp::bootstrap(crate::DaemonConfig::for_tests()).expect("daemon boots");
    let worktree = crate::test_support::TestWorktree::new("hot-reload-offered-pty-err");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(worktree.session_request())
        .expect("session should be created");

    let codex_request =
        LaunchProviderRequest::new(session.id(), "codex", "codex", "default", "gpt-5")
            .with_agent_id(agent.id());
    let mut codex_run = RuntimeProviderRun::new(
        "provider-run-codex-handover-err",
        &codex_request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "codex:app-server".to_string(),
            pty_target: None,
            pty_program: Some("/bin/sh".to_string()),
            pty_args: vec![
                "-c".to_string(),
                "while IFS= read -r _; do :; done".to_string(),
            ],
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: Some(worktree.path().to_path_buf()),
            structured_endpoint: None,
        },
    );
    codex_run.mark_running();
    app.providers_mut().insert_run_for_test(codex_run.clone());
    app.pty_mut()
        .spawn_for_run(&codex_run)
        .expect("managed Codex fixture process should spawn");
    crate::app::ProviderProcessTracker::new(&mut app)
        .register_managed_run(&codex_run)
        .expect("managed Codex fixture process should be tracked");
    let codex_pid = app
        .pty()
        .process_id(codex_run.id())
        .expect("Codex PTY pid should resolve")
        .expect("Codex PTY pid should be present") as i32;
    assert!(
        crate::test_support::process_alive(codex_pid),
        "Codex process {codex_pid} should be alive before hot-reload shutdown"
    );

    let failing_request = LaunchProviderRequest::new(
        session.id(),
        "missing-provider",
        "missing-adapter",
        "default",
        "missing-model",
    );
    let mut failing_run = RuntimeProviderRun::new(
        "provider-run-failing-session-cleanup",
        &failing_request,
        ProviderLaunchResult {
            endpoint_mode: AgentEndpointMode::Managed,
            process_label: "missing:serve".to_string(),
            pty_target: None,
            pty_program: Some("/bin/sh".to_string()),
            pty_args: vec![
                "-c".to_string(),
                "while IFS= read -r _; do :; done".to_string(),
            ],
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: Some(worktree.path().to_path_buf()),
            structured_endpoint: None,
        },
    );
    failing_run.mark_running();
    app.providers_mut().insert_run_for_test(failing_run.clone());
    app.pty_mut()
        .spawn_for_run(&failing_run)
        .expect("failing run fixture process should spawn");
    crate::app::ProviderProcessTracker::new(&mut app)
        .register_managed_run(&failing_run)
        .expect("failing run fixture process should be tracked");
    let failing_pid = app
        .pty()
        .process_id(failing_run.id())
        .expect("failing run PTY pid should resolve")
        .expect("failing run PTY pid should be present") as i32;
    assert!(
        crate::test_support::process_alive(failing_pid),
        "failing run process {failing_pid} should be alive before hot-reload shutdown"
    );

    let _prepared = crate::hot_reload::PreparedForTests::new();
    let shutdown_result = app.shutdown_cleanup();

    let codex_in_pty = app.pty().has_process(codex_run.id());
    let codex_alive = crate::test_support::process_alive(codex_pid);
    let failing_in_pty = app.pty().has_process(failing_run.id());
    let failing_alive = crate::test_support::process_alive(failing_pid);

    if codex_in_pty {
        let _ = app.pty_mut().remove_process_retrying(codex_run.id());
    }
    if failing_in_pty {
        let _ = app.pty_mut().remove_process_retrying(failing_run.id());
    }

    assert!(
        shutdown_result.is_err(),
        "shutdown_cleanup should propagate the session cleanup error"
    );
    assert!(
        codex_in_pty && codex_alive,
        "shutdown_cleanup must preserve an already-offered Codex hot-reload PTY even when session cleanup returns Err: codex_in_pty={codex_in_pty}, codex_alive={codex_alive}"
    );
    assert!(
        !failing_in_pty && !failing_alive,
        "shutdown_cleanup fallback sweep must still reap non-offered provider processes: failing_in_pty={failing_in_pty}, failing_alive={failing_alive}"
    );
}
