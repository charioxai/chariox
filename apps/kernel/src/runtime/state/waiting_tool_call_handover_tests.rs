use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

use super::*;
use crate::provider::LaunchProviderRequest;
use crate::runtime::router::CommandRouter;
use crate::test_support::TestWorktree;
use crate::transport::mcp_server::run_mcp_http_server_on_listener;
use crate::{DaemonApp, DaemonConfig};

/// Serializes tests that touch `hot_reload`'s process-global handover slots.
static HANDOVER_TEST_LOCK: Mutex<()> = Mutex::const_new(());

struct McpPopupFixture {
    _worktree: TestWorktree,
    router: Arc<CommandRouter>,
    session_id: String,
    agent_id: String,
    auth_token: String,
    addr: std::net::SocketAddr,
    mcp_task: tokio::task::JoinHandle<()>,
}

impl McpPopupFixture {
    async fn start(label: &str) -> Self {
        let worktree = TestWorktree::new(label);
        let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let run = app
            .launch_provider(
                LaunchProviderRequest::new(
                    session.id(),
                    "dev-stub",
                    "dev-stub",
                    "default",
                    "default",
                )
                .with_agent_id(agent.id()),
            )
            .expect("provider should launch");
        let auth_token = run
            .runtime_mcp_auth_token()
            .expect("provider should expose runtime MCP auth")
            .to_string();
        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let app = Arc::new(Mutex::new(app));
        let router = Arc::new(CommandRouter::with_interactive_capacity(app, 8));
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("ephemeral MCP listener should bind");
        let addr = listener.local_addr().expect("listener local addr");
        let server_router = Arc::clone(&router);
        let mcp_task = tokio::spawn(async move {
            let _ = run_mcp_http_server_on_listener(server_router, listener).await;
        });
        Self {
            _worktree: worktree,
            router,
            session_id,
            agent_id,
            auth_token,
            addr,
            mcp_task,
        }
    }

    async fn send_mcp_tool_call(&self, id: u64, tool_name: &str, arguments: Value) -> TcpStream {
        let body = serde_json::to_vec(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {
                "name": tool_name,
                "arguments": arguments,
            }
        }))
        .expect("JSON-RPC payload should serialize");
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            self.auth_token,
            body.len()
        );
        let mut stream = TcpStream::connect(self.addr)
            .await
            .expect("client should connect to MCP listener");
        stream
            .write_all(request.as_bytes())
            .await
            .expect("HTTP request headers should write");
        stream
            .write_all(&body)
            .await
            .expect("HTTP request body should write");
        stream.flush().await.expect("HTTP request should flush");
        stream
    }

    async fn wait_for_active_interaction_id(&self) -> String {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(session) = self
                .router
                .runtime_state()
                .owned
                .session_store
                .get_session(&self.session_id)
            {
                if let Some(card) = session.active_interactions().first() {
                    return card.id().to_owned();
                }
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for active interaction in session {}",
                self.session_id
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

impl Drop for McpPopupFixture {
    fn drop(&mut self) {
        self.mcp_task.abort();
    }
}

async fn read_http_json_response(stream: &mut TcpStream) -> Value {
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut raw))
        .await
        .expect("MCP HTTP response should arrive before timeout")
        .expect("MCP HTTP response should read");
    let response = String::from_utf8(raw).expect("HTTP response should be UTF-8");
    let (head, body) = response
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("expected HTTP/1.1 response framing, got: {response:?}"));
    assert!(
        head.starts_with("HTTP/1.1 200 OK"),
        "expected HTTP 200 OK, got head: {head:?}"
    );
    serde_json::from_str(body).unwrap_or_else(|error| {
        panic!("expected JSON-RPC response body, got error {error}: {body:?}")
    })
}

fn clear_received_waiting_calls() {
    for call in crate::hot_reload::take_waiting_tool_calls() {
        // SAFETY: test cleanup closes any leaked inherited fd.
        unsafe {
            libc::close(call.socket_fd());
        }
    }
}

#[tokio::test]
async fn hot_reload_keeps_waiting_popup_card_and_delivers_answer_over_inherited_mcp_socket() {
    let _guard = HANDOVER_TEST_LOCK.lock().await;
    clear_received_waiting_calls();

    let f = McpPopupFixture::start("r692-hot-reload-popup").await;
    let mut client = f
        .send_mcp_tool_call(
            42,
            "request_popup",
            serde_json::json!({
                "message": "Continue deployment?",
                "choices": [
                    { "id": "yes", "label": "Yes", "reply": "yes" },
                    { "id": "no", "label": "No", "reply": "no" }
                ],
                "timeout_sec": 120
            }),
        )
        .await;
    let interaction_id = f.wait_for_active_interaction_id().await;

    let _prepared = crate::hot_reload::PreparedForTests::new();
    f.router
        .runtime_state()
        .close_provider_decisions_for_shutdown()
        .expect("hot reload shutdown hands over waiting popup");
    f.mcp_task.abort();

    let session = f
        .router
        .runtime_state()
        .owned
        .session_store
        .get_session(&f.session_id)
        .expect("session");
    assert!(
        session
            .active_interactions()
            .iter()
            .any(|card| card.id() == interaction_id),
        "handed-over popup card must remain active across hot reload"
    );
    assert!(
        f.router
            .runtime_state()
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &f.agent_id)
            .is_none_or(|prompt| !prompt.question_wait_stopped()),
        "handed-over popup must not mark the turn question_wait_stopped"
    );

    assert_eq!(
        crate::hot_reload::roundtrip_waiting_tool_calls_for_tests(),
        1,
        "waiting popup call should serialize and deserialize cleanly in hot reload handover"
    );
    drop(_prepared);

    f.router.adopt_handed_over_waiting_tool_calls();
    assert!(
        f.router
            .runtime_state()
            .owned
            .has_adopted_waiting_tool_call(&f.session_id, &interaction_id),
        "adopted popup must have a live responder before restart recovery"
    );

    f.router
        .runtime_state()
        .resolve_runtime_interaction(&f.session_id, &interaction_id, "yes", None)
        .await
        .expect("person should be able to answer adopted popup card");

    let rpc = read_http_json_response(&mut client).await;
    assert_eq!(rpc["jsonrpc"], "2.0");
    assert_eq!(rpc["id"], 42);
    assert_eq!(rpc["result"]["isError"], false);
    assert_eq!(rpc["result"]["structuredContent"]["status"], "answered");
    assert_eq!(rpc["result"]["structuredContent"]["choice_id"], "yes");
    assert_eq!(
        rpc["result"]["structuredContent"]["interaction_id"],
        interaction_id
    );
}

#[tokio::test]
async fn hot_reload_keeps_waiting_popup_across_two_consecutive_reloads() {
    let _guard = HANDOVER_TEST_LOCK.lock().await;
    clear_received_waiting_calls();

    let f = McpPopupFixture::start("r692-double-hot-reload").await;
    let mut client = f
        .send_mcp_tool_call(
            77,
            "request_popup",
            serde_json::json!({
                "message": "Approve second reload?",
                "choices": [
                    { "id": "yes", "label": "Yes", "reply": "yes" },
                    { "id": "no", "label": "No", "reply": "no" }
                ],
                "timeout_sec": 120
            }),
        )
        .await;
    let interaction_id = f.wait_for_active_interaction_id().await;

    // First hot reload.
    {
        let _prepared = crate::hot_reload::PreparedForTests::new();
        f.router
            .runtime_state()
            .close_provider_decisions_for_shutdown()
            .expect("first hot reload hands over waiting popup");
        f.mcp_task.abort();
        assert_eq!(
            crate::hot_reload::roundtrip_waiting_tool_calls_for_tests(),
            1
        );
    }
    f.router.adopt_handed_over_waiting_tool_calls();
    assert!(f
        .router
        .runtime_state()
        .owned
        .has_adopted_waiting_tool_call(&f.session_id, &interaction_id));

    // Simulate successor process resetting its shutdown latch before a second hot reload.
    f.router
        .runtime_state()
        .owned
        .provider_decisions_closed
        .send_replace(false);

    // Second hot reload on the already-adopted socket.
    {
        let _prepared = crate::hot_reload::PreparedForTests::new();
        f.router
            .runtime_state()
            .close_provider_decisions_for_shutdown()
            .expect("second hot reload hands over adopted waiting popup");
        assert_eq!(
            crate::hot_reload::roundtrip_waiting_tool_calls_for_tests(),
            1
        );
    }
    f.router.adopt_handed_over_waiting_tool_calls();
    assert!(f
        .router
        .runtime_state()
        .owned
        .has_adopted_waiting_tool_call(&f.session_id, &interaction_id));

    f.router
        .runtime_state()
        .resolve_runtime_interaction(&f.session_id, &interaction_id, "no", None)
        .await
        .expect("person answers after two consecutive reloads");

    let rpc = read_http_json_response(&mut client).await;
    assert_eq!(rpc["id"], 77);
    assert_eq!(rpc["result"]["structuredContent"]["status"], "answered");
    assert_eq!(rpc["result"]["structuredContent"]["choice_id"], "no");
}

#[tokio::test]
async fn hot_reload_keeps_waiting_action_card_and_runs_approved_action() {
    let _guard = HANDOVER_TEST_LOCK.lock().await;
    clear_received_waiting_calls();

    let f = McpPopupFixture::start("r692-hot-reload-action-card").await;
    let mut client = f
        .send_mcp_tool_call(
            99,
            "request_popup",
            serde_json::json!({
                "message": "List sessions",
                "choices": [],
                "action": {
                    "request": { "ListSessions": null }
                },
                "timeout_sec": 120
            }),
        )
        .await;
    let interaction_id = f.wait_for_active_interaction_id().await;
    assert!(
        interaction_id.starts_with("card-action-"),
        "expected action card id, got {interaction_id}"
    );

    {
        let _prepared = crate::hot_reload::PreparedForTests::new();
        f.router
            .runtime_state()
            .close_provider_decisions_for_shutdown()
            .expect("hot reload hands over waiting action card");
        // Kernel shutdown sweep must not drop a handed-over action card as an orphan.
        f.router
            .runtime_state()
            .owned
            .sweep_kernel_operation_interactions(true);
        f.mcp_task.abort();
        assert!(
            f.router
                .runtime_state()
                .owned
                .session_store
                .get_session(&f.session_id)
                .expect("session")
                .active_interactions()
                .iter()
                .any(|card| card.id() == interaction_id),
            "handed-over action card must remain active after shutdown sweep"
        );
        assert_eq!(
            crate::hot_reload::roundtrip_waiting_tool_calls_for_tests(),
            1
        );
    }

    f.router.adopt_handed_over_waiting_tool_calls();
    assert!(f
        .router
        .runtime_state()
        .owned
        .has_adopted_waiting_tool_call(&f.session_id, &interaction_id));

    f.router
        .runtime_state()
        .owned
        .resolve_runtime_interaction(
            &f.session_id,
            &interaction_id,
            super::APPROVE_CHOICE_ID,
            None,
            Some(crate::session::DEFAULT_LOCAL_USER_ID),
            true,
        )
        .expect("owner approves adopted action card with passkey");

    let rpc = read_http_json_response(&mut client).await;
    assert_eq!(rpc["id"], 99);
    assert_eq!(rpc["result"]["isError"], false);
    assert_eq!(rpc["result"]["structuredContent"]["status"], "answered");
    assert_eq!(
        rpc["result"]["structuredContent"]["choice_id"],
        super::APPROVE_CHOICE_ID
    );
    assert_eq!(rpc["result"]["structuredContent"]["ran"], true);
    assert!(
        rpc["result"]["structuredContent"]["response"]["SessionsListed"].is_object(),
        "expected ListSessions response payload, got: {}",
        rpc["result"]["structuredContent"]
    );
}

#[tokio::test]
async fn cold_restart_reports_interrupted_by_restart_never_timed_out() {
    let _guard = HANDOVER_TEST_LOCK.lock().await;
    clear_received_waiting_calls();

    let f = McpPopupFixture::start("r692-cold-restart-popup").await;
    let mut client = f
        .send_mcp_tool_call(
            55,
            "request_popup",
            serde_json::json!({
                "message": "Waiting when kernel stops cold",
                "choices": [
                    { "id": "yes", "label": "Yes", "reply": "yes" }
                ],
                "timeout_sec": 120
            }),
        )
        .await;
    let interaction_id = f.wait_for_active_interaction_id().await;

    // Cold shutdown (no PreparedForTests -> handing_over() is false).
    f.router
        .runtime_state()
        .close_provider_decisions_for_shutdown()
        .expect("cold shutdown withdraws waiting popup");

    let rpc = read_http_json_response(&mut client).await;
    assert_eq!(rpc["id"], 55);
    assert_eq!(rpc["result"]["isError"], false);
    assert_eq!(
        rpc["result"]["structuredContent"]["interaction_id"],
        interaction_id
    );
    assert_eq!(
        rpc["result"]["structuredContent"]["status"], RESTART_INTERRUPTED_STATUS,
        "cold restart must never report timed_out"
    );
    assert_eq!(
        rpc["result"]["structuredContent"]["reply"],
        RESTART_INTERRUPTED_MESSAGE
    );
}

#[tokio::test]
async fn cold_restart_blocking_secret_card_reports_interrupted_by_restart_never_timed_out() {
    let _guard = HANDOVER_TEST_LOCK.lock().await;
    clear_received_waiting_calls();

    let f = McpPopupFixture::start("r692-cold-restart-secret").await;
    let state = f.router.runtime_state();
    let interaction_id = "credential-secret-r692-test";
    let interaction = crate::session::RuntimeInteraction::new(
        interaction_id,
        &f.agent_id,
        crate::session::RuntimeInteractionKind::Choice,
        crate::session::RuntimeInteractionLevel::Critical,
        Some("API token".into()),
        "Enter the API token",
        vec![crate::session::RuntimeInteractionChoice::new(
            "cancel",
            "Cancel",
            "cancel",
            Some(crate::session::RuntimeInteractionChoiceStyle::Danger),
        )],
        Some(crate::session::RuntimeInteractionCustomChoice::secret(
            "secret", "Secret", None, None, None,
        )),
        Some(120),
        Some("cancel".into()),
    )
    .with_card_type("credential_secret_capture");
    let credential = crate::config::UserCredentialConfig {
        id: "cred-r692".into(),
        description: None,
        source: crate::config::UserCredentialSourceConfig::Vault {
            key: "cred-r692".into(),
        },
        allowed_hosts: Vec::new(),
        allowed_uses: Vec::new(),
        injection: crate::config::UserCredentialInjectionConfig::Env,
        metadata: None,
    };
    let (waiting_reg, _handed_over) = WaitingToolCallRegistration::capture(
        WaitingToolCallKind::BlockingSecret {
            credential,
            overwrite: true,
        },
        "credential_secret_capture",
        Some(120),
    );
    let rx = state
        .create_runtime_interaction_with_handover(
            InteractionSurface::named("credential_secret_capture"),
            &f.session_id,
            interaction,
            waiting_reg,
        )
        .await
        .expect("secret card should register");

    state
        .close_provider_decisions_for_shutdown()
        .expect("cold shutdown should settle secret card");

    let resolution = rx.await.expect("secret card should receive resolution");
    assert_eq!(resolution.status, RESTART_INTERRUPTED_STATUS);
    assert_eq!(
        resolution.reply.as_deref(),
        Some(RESTART_INTERRUPTED_MESSAGE)
    );
}
