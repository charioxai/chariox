use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;

use super::*;
use crate::attachment::{AttachRequest, ClientCapabilityLevel};
use crate::provider::{
    AgentEndpointMode, LaunchProviderRequest, ProviderLaunchResult, RuntimeProviderRun,
};
use crate::runtime::router::CommandRouter;
use crate::session::{DurablePromptDeliveryPhase, PromptQueueItem, PromptStatus};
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
    run: RuntimeProviderRun,
    auth_token: String,
    addr: std::net::SocketAddr,
    mcp_task: tokio::task::JoinHandle<()>,
}

impl McpPopupFixture {
    async fn start(label: &str) -> Self {
        Self::start_with_adapter(label, "claude", None).await
    }

    async fn start_with_adapter(
        label: &str,
        adapter_key: &str,
        active_prompt_id: Option<&str>,
    ) -> Self {
        let worktree = TestWorktree::new(label);
        let mut config = DaemonConfig::for_tests();
        config.room_agent_tools = true;
        let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .expect("session should be created");
        let run_id = format!("run-{label}-{}", crate::session::unix_epoch_ms());
        let auth_token = format!("token-{run_id}");
        let request = LaunchProviderRequest::new(
            session.id(),
            adapter_key,
            adapter_key,
            "default",
            "default",
        )
        .with_agent_id(agent.id());
        let mut run = RuntimeProviderRun::new(
            run_id.clone(),
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: format!("{adapter_key}-test"),
                pty_target: None,
                pty_program: None,
                pty_args: vec![],
                pty_env: Default::default(),
                pty_env_remove: vec![],
                working_directory: Some(worktree.path().to_owned()),
                structured_endpoint: None,
            },
        );
        run.mark_running();
        run.set_runtime_mcp_auth_token(Some(auth_token.clone()));
        app.providers_mut().insert_run_for_test(run.clone());

        if let Some(prompt_id) = active_prompt_id {
            let attachment = crate::app::KernelSessionService::new(&mut app)
                .attach(AttachRequest::new(
                    session.id(),
                    format!("att-{label}"),
                    ClientCapabilityLevel::FullTerminal,
                ))
                .expect("attachment should attach");
            let prompt = PromptQueueItem::new(
                prompt_id,
                attachment.id(),
                agent.id(),
                "waiting on popup across hot reload",
                PromptStatus::Queued,
            )
            .with_durable_operation(format!("cmd-{label}"), format!("fp-{label}"));
            let outcome = app
                .prompt_owner_submit_prepared_prompt(session.id(), prompt, false)
                .expect("prompt should submit");
            let prompt = match outcome {
                crate::session::PromptSubmissionOutcome::Started { prompt } => prompt,
                crate::session::PromptSubmissionOutcome::Queued { .. } => {
                    panic!("prompt should start immediately")
                }
            };
            app.mark_active_prompt_delivery(
                session.id(),
                agent.id(),
                prompt.id(),
                DurablePromptDeliveryPhase::Accepted,
                None,
                None,
            )
            .expect("delivery phase should persist");
        }

        let session_id = session.id().to_string();
        let agent_id = agent.id().to_string();
        let app = Arc::new(Mutex::new(app));
        let router = Arc::new(CommandRouter::with_interactive_capacity(app, 8));
        router
            .runtime_state()
            .owned
            .provider_run_projection
            .update(run.clone());
        if let Some(prompt_id) = active_prompt_id {
            router
                .runtime_state()
                .owned
                .durable_state_store
                .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
                    owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
                    room: session_id.clone(),
                    agent: agent_id.clone(),
                    prompt: prompt_id.into(),
                    run: None,
                    now: crate::session::unix_epoch_ms(),
                })
                .expect("durable task should begin");
        }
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
            run,
            auth_token,
            addr,
            mcp_task,
        }
    }

    fn mark_provider_handed_over(&self) {
        crate::hot_reload::hold_unclaimed_run_for_tests(
            crate::hot_reload::run_after_handover_for_tests(&self.run),
        );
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
        crate::hot_reload::forget_unclaimed_run_for_test(self.run.id());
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

    f.mark_provider_handed_over();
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
    f.mark_provider_handed_over();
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
    f.mark_provider_handed_over();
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

    f.mark_provider_handed_over();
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
            credential: Box::new(credential),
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

#[tokio::test]
async fn hot_reload_skips_non_handover_adapter_waiting_popup_and_marks_question_wait_stopped() {
    let _guard = HANDOVER_TEST_LOCK.lock().await;
    clear_received_waiting_calls();

    let prompt_id = "prompt-opencode-non-handover";
    let f = McpPopupFixture::start_with_adapter("r692-opencode-skip", "opencode", Some(prompt_id))
        .await;
    let mut client = f
        .send_mcp_tool_call(
            101,
            "request_popup",
            serde_json::json!({
                "message": "OpenCode waiting popup",
                "choices": [
                    { "id": "yes", "label": "Yes", "reply": "yes" }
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
        .expect("shutdown should withdraw non-handover adapter popup");
    assert_eq!(
        crate::hot_reload::roundtrip_waiting_tool_calls_for_tests(),
        0,
        "opencode waiting popup must NOT be handed over across hot reload"
    );
    drop(_prepared);

    let session = f
        .router
        .runtime_state()
        .owned
        .session_store
        .get_session(&f.session_id)
        .expect("session");
    assert!(
        !session
            .active_interactions()
            .iter()
            .any(|card| card.id() == interaction_id),
        "non-handover adapter popup must be withdrawn on shutdown"
    );
    assert!(
        f.router
            .runtime_state()
            .owned
            .prompt_state_owner
            .active_prompt_for_agent(&session, &f.agent_id)
            .expect("active prompt")
            .question_wait_stopped(),
        "non-handover adapter popup must mark the prompt question_wait_stopped"
    );

    let rpc = read_http_json_response(&mut client).await;
    assert_eq!(rpc["id"], 101);
    assert_eq!(
        rpc["result"]["structuredContent"]["status"],
        RESTART_INTERRUPTED_STATUS
    );

    // Simulate successor restart recovery: prompt must settle as interrupted_by_restart.
    f.router
        .runtime_state()
        .run_durable_restart_recovery_for_test()
        .await;
    let settlement = f
        .router
        .runtime_state()
        .owned
        .operational_history_store
        .load_prompt_settlement_event(&f.session_id, &f.agent_id, prompt_id)
        .expect("history loads")
        .expect("turn has settlement history");
    assert_eq!(
        settlement.metadata["turn_outcome"]["kind"],
        "interrupted_by_restart"
    );
}

#[tokio::test]
async fn startup_skips_waiting_popup_when_provider_run_did_not_hand_over_and_recovery_settles_turn()
{
    let _guard = HANDOVER_TEST_LOCK.lock().await;
    clear_received_waiting_calls();

    let prompt_id = "prompt-claude-failed-handover";
    let f =
        McpPopupFixture::start_with_adapter("r692-unhanded-provider", "claude", Some(prompt_id))
            .await;
    let mut client = f
        .send_mcp_tool_call(
            102,
            "request_popup",
            serde_json::json!({
                "message": "Claude popup whose run fails handover later",
                "choices": [
                    { "id": "yes", "label": "Yes", "reply": "yes" }
                ],
                "timeout_sec": 120
            }),
        )
        .await;
    let interaction_id = f.wait_for_active_interaction_id().await;

    {
        let _prepared = crate::hot_reload::PreparedForTests::new();
        f.router
            .runtime_state()
            .close_provider_decisions_for_shutdown()
            .expect("claude popup is initially handed over before provider shutdown");
        f.mcp_task.abort();
        assert_eq!(
            crate::hot_reload::roundtrip_waiting_tool_calls_for_tests(),
            1
        );
    }

    // Simulate the provider run failing handover in shutdown_cleanup(): it is NOT in
    // hot_reload's received/unclaimed/adopting provider sets on startup.
    f.router.adopt_handed_over_waiting_tool_calls();

    assert!(
        !f.router
            .runtime_state()
            .owned
            .has_adopted_waiting_tool_call(&f.session_id, &interaction_id),
        "waiting card whose provider run did not hand over must NOT be adopted"
    );

    // Inherited socket fd must be closed cleanly (EOF without hanging).
    let mut buf = Vec::new();
    let read_res = tokio::time::timeout(Duration::from_secs(2), client.read_to_end(&mut buf))
        .await
        .expect("inherited socket fd should close immediately when skipped");
    assert!(
        matches!(read_res, Ok(0) | Err(_)),
        "skipped waiting card must close inherited socket without sending a response, got {read_res:?} ({buf:?})"
    );

    // Restart recovery must settle the turn as interrupted_by_restart via unanswerable_local_prompts.
    f.router
        .runtime_state()
        .run_durable_restart_recovery_for_test()
        .await;
    let settlement = f
        .router
        .runtime_state()
        .owned
        .operational_history_store
        .load_prompt_settlement_event(&f.session_id, &f.agent_id, prompt_id)
        .expect("history loads")
        .expect("turn has settlement history");
    assert_eq!(
        settlement.metadata["turn_outcome"]["kind"],
        "interrupted_by_restart"
    );
    assert!(
        settlement.metadata["turn_outcome"]["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("waited for an answer")),
        "expected unanswerable prompt reason, got {:?}",
        settlement.metadata
    );
}

#[tokio::test]
async fn hot_reload_preserves_single_use_vault_unlock_for_blocking_secret_card_and_relocks_after_store(
) {
    let _guard = HANDOVER_TEST_LOCK.lock().await;
    clear_received_waiting_calls();

    struct IsolatedVaultHome {
        _env: crate::env_lock::EnvGuard,
        previous_home: Option<std::ffi::OsString>,
        vault_path: std::path::PathBuf,
        dir: std::path::PathBuf,
    }

    impl Drop for IsolatedVaultHome {
        fn drop(&mut self) {
            let _ = crate::secret::lock_chariox_encrypted_vault(&self.vault_path);
            match self.previous_home.take() {
                Some(value) => std::env::set_var("CHARIOX_HOME", value),
                None => std::env::remove_var("CHARIOX_HOME"),
            }
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    let env = crate::env_lock::lock();
    let dir = std::env::temp_dir().join(format!(
        "chariox-r692-single-use-vault-{}-{}",
        std::process::id(),
        crate::session::unix_epoch_ms()
    ));
    std::fs::create_dir_all(&dir).expect("temp vault dir");
    let previous_home = std::env::var_os("CHARIOX_HOME");
    std::env::set_var("CHARIOX_HOME", dir.join("home"));
    let vault_path = dir.join("vault");
    let passphrase = "synthetic-r692-passphrase";
    crate::secret::create_chariox_encrypted_vault_for_test(&vault_path, passphrase)
        .expect("encrypted test vault creates");
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        passphrase,
        crate::secret::VaultUnlockLease::SingleUse,
    )
    .expect("single-use vault unlocks");
    let _vault_home = IsolatedVaultHome {
        _env: env,
        previous_home,
        vault_path: vault_path.clone(),
        dir,
    };

    let f = McpPopupFixture::start("r692-single-use-secret").await;
    {
        let mut config = f.router.runtime_state().owned.config_projection.snapshot();
        config.user_config.credential_vault.backend =
            crate::config::CredentialVaultBackend::CharioxEncrypted;
        config.user_config.credential_vault.path = vault_path.display().to_string();
        f.router
            .runtime_state()
            .owned
            .config_projection
            .update(config);
    }

    let mut client = f
        .send_mcp_tool_call(
            103,
            crate::transport::runtime_tools::REQUEST_CREDENTIAL_SECRET_TOOL,
            serde_json::json!({
                "credential": {
                    "id": "cred-r692-single-use",
                    "description": "Single-use hot reload test secret",
                    "use_binding": {
                        "target": {
                            "kind": "command_environment",
                            "name": "R692_SECRET",
                            "origin": "https://api.example.test"
                        }
                    },
                    "allowed_uses": ["env"],
                    "injection": { "kind": "env", "name": "R692_SECRET" }
                },
                "prompt": {
                    "title": "API token",
                    "message": "Paste the API token.",
                    "timeout_sec": 120
                },
                "overwrite": true
            }),
        )
        .await;
    let interaction_id = f.wait_for_active_interaction_id().await;

    let vault_body = {
        let _prepared = crate::hot_reload::PreparedForTests::new();
        f.router
            .runtime_state()
            .close_provider_decisions_for_shutdown()
            .expect("hot reload hands over waiting blocking secret card");
        f.mcp_task.abort();
        // Give the spawned MCP connection task a chance to observe shutdown and drop the
        // suspended `dispatch_credential_runtime_tool_call` future (and its `VaultUnlockGuard`).
        tokio::time::sleep(Duration::from_millis(50)).await;

        assert!(
            crate::secret::chariox_encrypted_vault_status(&vault_path)
                .expect("vault status")
                .unlocked,
            "aborting old MCP handler during hot reload handover must NOT lock a single-use Vault"
        );
        let body = crate::secret::hand_over_vault_unlocks().expect("vault unlocks serialize");
        assert!(
            !body.is_empty(),
            "handed-over single-use Vault unlock must be serialized for the successor kernel"
        );
        assert_eq!(
            crate::hot_reload::roundtrip_waiting_tool_calls_for_tests(),
            1
        );
        body
    };

    // Simulate exec: successor process starts with locked Vault memory and adopts handed-over unlocks.
    crate::secret::lock_chariox_encrypted_vault(&vault_path).expect("simulate fresh process");
    assert!(
        !crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault status")
            .unlocked
    );
    crate::secret::adopt_vault_unlocks(&vault_body).expect("successor adopts vault unlocks");
    assert!(
        crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault status")
            .unlocked,
        "adopted single-use Vault must be unlocked in successor kernel"
    );

    f.mark_provider_handed_over();
    f.router.adopt_handed_over_waiting_tool_calls();
    assert!(f
        .router
        .runtime_state()
        .owned
        .has_adopted_waiting_tool_call(&f.session_id, &interaction_id));

    let secret_value = "synthetic-secret-value-r692";
    f.router
        .runtime_state()
        .resolve_runtime_interaction(&f.session_id, &interaction_id, "secret", Some(secret_value))
        .await
        .expect("person submits secret to adopted blocking secret card");

    let rpc = read_http_json_response(&mut client).await;
    assert_eq!(rpc["id"], 103);
    assert_eq!(rpc["result"]["isError"], false, "unexpected RPC: {rpc:?}");
    assert_eq!(rpc["result"]["structuredContent"]["status"], "stored");
    assert_eq!(
        rpc["result"]["structuredContent"]["credential_id"],
        "cred-r692-single-use"
    );

    assert!(
        !crate::secret::chariox_encrypted_vault_status(&vault_path)
            .expect("vault status")
            .unlocked,
        "single-use Vault must lock cleanly after the adopted blocking secret capture finishes"
    );

    // Verify the secret was actually persisted in the encrypted Vault.
    use crate::secret::CredentialVaultStore as _;
    crate::secret::unlock_chariox_encrypted_vault(
        &vault_path,
        passphrase,
        crate::secret::VaultUnlockLease::SingleUse,
    )
    .expect("re-unlock to verify stored secret");
    let service_name = f
        .router
        .runtime_state()
        .owned
        .config_projection
        .snapshot()
        .user_config
        .credential_vault
        .service;
    let store = crate::secret::CharioxEncryptedCredentialVaultStore::new(&vault_path);
    assert_eq!(
        store
            .get_secret(&service_name, "cred-r692-single-use")
            .expect("stored secret readable"),
        secret_value
    );
}
