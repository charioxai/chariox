//! MP-08 / MP-09 / MP-10 / MP-11: Antigravity (`agy acp`) validates every MCP
//! tool name as `mcp_<server>_<tool>` against `^[a-zA-Z0-9_-]{1,64}$`.
//! With server name `chariox`, `mcp_chariox_` takes 12 chars, so every listed
//! tool name must match `^[a-zA-Z0-9_-]{1,52}$` and `tools/call` must dispatch
//! those wire names back to the canonical Chariox runtime tools.

use std::collections::BTreeSet;

use super::permission_prompt::rpc;
use super::*;

const AGY_TOKEN: &str = "antigravity-mcp-tools-token";
const CODEX_TOKEN: &str = "codex-mcp-tools-token";
const AGY_SERVER_PREFIX: &str = "mcp_chariox_";
const AGY_MAX_FULL_NAME_LEN: usize = 64;

fn is_valid_agy_mcp_tool_name(wire_name: &str) -> bool {
    if wire_name.is_empty() {
        return false;
    }
    let full = format!("{AGY_SERVER_PREFIX}{wire_name}");
    full.len() <= AGY_MAX_FULL_NAME_LEN
        && full
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn router_for_provider(
    provider: &str,
    model: &str,
    token: &str,
    working_dir: &std::path::Path,
) -> (Arc<CommandRouter>, String, String) {
    router_for_provider_with_config(
        DaemonConfig::for_tests(),
        provider,
        model,
        token,
        working_dir,
    )
}

fn router_for_provider_with_config(
    mut config: DaemonConfig,
    provider: &str,
    model: &str,
    token: &str,
    working_dir: &std::path::Path,
) -> (Arc<CommandRouter>, String, String) {
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new(working_dir.to_string_lossy(), working_dir.to_string_lossy())
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    execution_mode: Some(crate::provider::AgentExecutionMode::Build),
                    permission_level: Some(crate::provider::AgentPermissionLevel::Required),
                    ..Default::default()
                }),
        )
        .expect("session should be created");
    let attachment = crate::app::KernelSessionService::new(&mut app)
        .attach(AttachRequest::new(
            session.id(),
            "agy-mcp-test-client",
            ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should succeed");
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        provider,
        provider,
        "default",
        model,
    )
    .with_agent_id(agent.id())
    .with_client_interface(crate::provider::ProviderClientInterface::Chariox)
    .with_execution_mode(crate::provider::AgentExecutionMode::Build)
    .with_permission_level(crate::provider::AgentPermissionLevel::Required)
    .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
        "http://127.0.0.1:1/mcp",
        token,
    ));
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-agy-mcp-tools",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: format!("{provider}:acp"),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: Some(working_dir.to_path_buf()),
            structured_endpoint: Some(format!("stdio://{provider}")),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run);
    let outcome = app
        .prompt_owner_submit_prepared_prompt(
            session.id(),
            crate::session::PromptQueueItem::new(
                "agy-mcp-test-prompt",
                attachment.id(),
                agent.id(),
                "Verify Antigravity runtime MCP tools",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .expect("prompt should submit");
    let crate::session::PromptSubmissionOutcome::Started { prompt } = outcome else {
        panic!("prompt should start running");
    };
    let prompt_id = prompt.id().to_string();
    let session_id = session.id().to_string();
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        8,
    ));
    (router, session_id, prompt_id)
}

#[tokio::test]
async fn antigravity_tools_list_emits_only_agy_valid_names_and_covers_full_runtime_catalog() {
    let dir = crate::test_support::TestTempDir::new("agy-mcp-list");
    let (agy_router, _, _) =
        router_for_provider("antigravity", "gemini-3.1-pro-high", AGY_TOKEN, dir.path());
    let (codex_router, _, _) = router_for_provider("codex", "gpt-6.2-sol", CODEX_TOKEN, dir.path());

    let agy_init = rpc(
        &agy_router,
        AGY_TOKEN,
        "initialize",
        serde_json::json!({"protocolVersion": "2025-03-26"}),
    )
    .await;
    let instructions = agy_init["result"]["instructions"]
        .as_str()
        .expect("antigravity initialize should explain underscore wire names");
    assert!(
        instructions.contains("chariox_request_popup")
            && instructions.contains("chariox_vault_use_env"),
        "instructions should point Antigravity at underscore wire names: {instructions}"
    );

    let agy_tools =
        rpc(&agy_router, AGY_TOKEN, "tools/list", serde_json::json!({})).await["result"]["tools"]
            .as_array()
            .expect("antigravity tools should be an array")
            .clone();
    let codex_tools = rpc(
        &codex_router,
        CODEX_TOKEN,
        "tools/list",
        serde_json::json!({}),
    )
    .await["result"]["tools"]
        .as_array()
        .expect("codex tools should be an array")
        .clone();

    assert_eq!(
        agy_tools.len(),
        4,
        "antigravity should start with its 4 lean upfront tools"
    );

    let mut seen = BTreeSet::new();
    for tool in &agy_tools {
        let name = tool["name"].as_str().expect("tool name should be a string");
        assert!(
            is_valid_agy_mcp_tool_name(name),
            "wire name `{name}` (`{AGY_SERVER_PREFIX}{name}`) would be rejected by agy"
        );
        assert!(
            seen.insert(name.to_string()),
            "duplicate wire name `{name}`"
        );
    }

    for required in [
        "chariox_agents_run",
        "chariox_events_ack",
        "chariox_events_inbox",
        "chariox_tools_find",
    ] {
        assert!(
            seen.contains(required),
            "antigravity upfront listing missing `{required}`"
        );
    }

    // Calling `chariox_tools_find` with empty args reports every remaining tool in the catalog.
    let available_reply = rpc(
        &agy_router,
        AGY_TOKEN,
        "tools/call",
        serde_json::json!({
            "name": "chariox_tools_find",
            "arguments": {}
        }),
    )
    .await;
    let available: BTreeSet<String> = available_reply["result"]["structuredContent"]["available"]
        .as_array()
        .expect("available array")
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    // Antigravity can always find the Room-state tools; Codex lists them only once its Room has a wait or sub-agent.
    let room_state_tools =
        crate::transport::runtime_tools::on_demand_agent_event_tool_specs().len();
    assert_eq!(
        (agy_tools.len() - 1) + available.len(),
        codex_tools.len() + room_state_tools,
        "antigravity upfront + discoverable tools should cover the full Chariox runtime catalog"
    );

    // Loading additional tools on demand exposes their agy-valid wire names in `tools/list`.
    for batch in [
        vec![
            "chariox_request_popup",
            "chariox_vault_use_env",
            "chariox_vault_capture_command",
            "chariox_events_yield",
            "chariox_jobs_run",
            "chariox_list_skills",
            "chariox_load_skill",
            "chariox_send_agent_message",
        ],
        vec![
            "chariox_list_session_agents",
            "chariox_kernel_request",
            "patch_artifact",
        ],
    ] {
        let reply = super::tool_loading::call_text(
            &agy_router,
            AGY_TOKEN,
            "chariox_tools_find",
            serde_json::json!({"names": batch}),
        )
        .await;
        assert!(
            reply.contains("notifications/tools/list_changed"),
            "loading tools on demand should emit notifications/tools/list_changed, got: {reply}"
        );
    }

    let expanded = rpc(&agy_router, AGY_TOKEN, "tools/list", serde_json::json!({})).await["result"]
        ["tools"]
        .as_array()
        .expect("expanded antigravity tools should be an array")
        .clone();
    let mut expanded_seen = BTreeSet::new();
    for tool in &expanded {
        let name = tool["name"].as_str().expect("tool name should be a string");
        assert!(
            is_valid_agy_mcp_tool_name(name),
            "loaded wire name `{name}` would be rejected by agy"
        );
        assert!(
            expanded_seen.insert(name.to_string()),
            "duplicate loaded wire name `{name}`"
        );
    }
    for required in [
        "chariox_request_popup",
        "chariox_vault_use_env",
        "chariox_vault_capture_command",
        "chariox_agents_run",
        "chariox_events_yield",
        "chariox_events_inbox",
        "chariox_jobs_run",
        "chariox_list_skills",
        "chariox_load_skill",
        "chariox_send_agent_message",
        "chariox_list_session_agents",
        "chariox_kernel_request",
        "patch_artifact",
    ] {
        assert!(
            expanded_seen.contains(required),
            "antigravity expanded listing missing `{required}`"
        );
    }

    // Codex keeps canonical dotted names unchanged.
    let codex_names: BTreeSet<&str> = codex_tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert!(codex_names.contains("chariox.request_popup"));
    assert!(codex_names.contains("chariox.vault.use_env"));
}

#[tokio::test]
async fn antigravity_tools_call_dispatches_popup_vault_env_and_room_tools_by_wire_name() {
    let dir = crate::test_support::TestTempDir::new("agy-mcp-call");
    let (router, session_id, prompt_id) =
        router_for_provider("antigravity", "gemini-3.1-pro-high", AGY_TOKEN, dir.path());

    // 1. Raise a Question card via `chariox_request_popup` and resolve it as the owner.
    let call_router = router.clone();
    let popup_call = tokio::spawn(async move {
        rpc(
            &call_router,
            AGY_TOKEN,
            "tools/call",
            serde_json::json!({
                "name": "chariox_request_popup",
                "arguments": {
                    "title": "Confirm push branch",
                    "message": "Should I push the verified branch?",
                    "timeout_sec": 60,
                    "choices": [
                        {"id": "yes", "label": "Yes", "reply": "yes"},
                        {"id": "no", "label": "No", "reply": "no"}
                    ]
                }
            }),
        )
        .await
    });
    let popup_id = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let projection = router
                .runtime_state()
                .session_snapshot_projection(&session_id, 0)
                .expect("session projection");
            if let Some(interaction) = projection.session.active_interactions().iter().next() {
                break interaction.id().to_string();
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("chariox_request_popup should open a Question card");
    router
        .runtime_state()
        .resolve_runtime_interaction(&session_id, &popup_id, "yes", None)
        .await
        .expect("owner resolution should succeed");
    let popup_reply = popup_call.await.expect("popup call should join");
    assert_eq!(
        popup_reply["result"]["isError"], false,
        "chariox_request_popup should succeed: {popup_reply:#}"
    );
    assert_eq!(
        popup_reply["result"]["structuredContent"]["choice_id"],
        "yes"
    );

    // 2. Dispatch `chariox_vault_use_env` by wire name: verify it reaches
    // `vault_use_env` (validation error from vault_use_env, NOT unknown tool).
    let vault_reply = rpc(
        &router,
        AGY_TOKEN,
        "tools/call",
        serde_json::json!({
            "name": "chariox_vault_use_env",
            "arguments": {
                "origin": "https://github.com",
                "argv": ["git", "push", "--dry-run"]
            }
        }),
    )
    .await;
    let vault_error = vault_reply["error"]["message"].as_str().unwrap_or_default();
    assert!(
        vault_error.contains("name at least one credential in env or stdin"),
        "chariox_vault_use_env must dispatch to vault_use_env, got: {vault_reply:#}"
    );

    // 3. Dispatch `chariox_list_skills` and confirm it reaches the skill
    // dispatcher (turn-authority error, NOT unknown tool).
    let skills_reply = rpc(
        &router,
        AGY_TOKEN,
        "tools/call",
        serde_json::json!({
            "name": "chariox_list_skills",
            "arguments": {"origin_prompt_id": prompt_id}
        }),
    )
    .await;
    let skills_error = skills_reply["error"]["message"]
        .as_str()
        .unwrap_or_default();
    assert!(
        skills_error.contains("this turn has no admitted skill catalog"),
        "chariox_list_skills must dispatch to skill runtime, got: {skills_reply:#}"
    );

    // 4. Dispatch `chariox_events_inbox` by wire name and confirm it reaches
    // the events runtime (turn work_id validation, NOT unknown tool).
    let inbox_reply = rpc(
        &router,
        AGY_TOKEN,
        "tools/call",
        serde_json::json!({
            "name": "chariox_events_inbox",
            "arguments": {"work_id": prompt_id, "origin_prompt_id": prompt_id}
        }),
    )
    .await;
    let inbox_error = inbox_reply["error"]["message"].as_str().unwrap_or_default();
    assert!(
        inbox_error.contains("work_id unknown in this room and turn"),
        "chariox_events_inbox must dispatch to events runtime, got: {inbox_reply:#}"
    );

    // 5. Dispatch `chariox_list_session_agents` and confirm ordered keys.
    let agents_reply = rpc(
        &router,
        AGY_TOKEN,
        "tools/call",
        serde_json::json!({
            "name": "chariox_list_session_agents",
            "arguments": {}
        }),
    )
    .await;
    assert_eq!(
        agents_reply["result"]["isError"], false,
        "chariox_list_session_agents should succeed: {agents_reply:#}"
    );
    let agents_text = agents_reply["result"]["content"][0]["text"]
        .as_str()
        .expect("agents text");
    assert!(
        agents_text.starts_with("{\"agents\":"),
        "ordered keys should apply after wire-name decoding: {agents_text}"
    );
}

#[tokio::test]
async fn antigravity_http_mcp_popup_and_vault_use_env_push_dry_run() {
    crate::test_support::isolated_env_test!();
    let dir = crate::test_support::TestTempDir::new("agy-mcp-http-live");
    let workspace = dir.path().join("workspace");
    let remote = dir.path().join("remote.git");
    std::fs::create_dir_all(&workspace).expect("workspace dir");
    std::fs::create_dir_all(&remote).expect("remote dir");

    // Set up a disposable local bare remote and workspace repo with one commit.
    let run_git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .args(args)
            .status()
            .expect("git should execute");
        assert!(status.success(), "git {args:?} failed with {status}");
    };
    run_git(&["init", "--bare", remote.to_str().unwrap()]);
    run_git(&["init", "-b", "row911-test", workspace.to_str().unwrap()]);
    run_git(&[
        "-C",
        workspace.to_str().unwrap(),
        "config",
        "user.email",
        "row911@example.test",
    ]);
    run_git(&[
        "-C",
        workspace.to_str().unwrap(),
        "config",
        "user.name",
        "Row911",
    ]);
    std::fs::write(workspace.join("README.md"), "row 911 dry run\n").expect("write README");
    run_git(&["-C", workspace.to_str().unwrap(), "add", "README.md"]);
    run_git(&[
        "-C",
        workspace.to_str().unwrap(),
        "commit",
        "-m",
        "init row911",
    ]);
    run_git(&[
        "-C",
        workspace.to_str().unwrap(),
        "remote",
        "add",
        "origin",
        remote.to_str().unwrap(),
    ]);

    // Initialize and unlock a disposable encrypted Vault inside the test dir.
    let vault_path = dir.path().join("vault").join("test-vault.json");
    let passkey = "row911-disposable-passkey";
    crate::secret::create_chariox_encrypted_vault_for_test(&vault_path, passkey)
        .expect("disposable vault should be created");
    crate::secret::unlock_chariox_encrypted_vault(
        vault_path.display().to_string(),
        passkey,
        crate::secret::VaultUnlockLease::KernelShutdown,
    )
    .expect("disposable vault should unlock");

    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    config.user_config.credential_vault.backend =
        crate::config::CredentialVaultBackend::CharioxEncrypted;
    config.user_config.credential_vault.path = vault_path.display().to_string();
    let mut app = crate::test_support::bootstrap_authenticated_app(config).expect("daemon boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new(workspace.to_string_lossy(), workspace.to_string_lossy())
                .with_owner_user_id("local")
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    execution_mode: Some(crate::provider::AgentExecutionMode::Build),
                    permission_level: Some(crate::provider::AgentPermissionLevel::Required),
                    ..Default::default()
                }),
        )
        .expect("session created");
    let token = "antigravity-http-live-token";
    let request = crate::provider::LaunchProviderRequest::new(
        session.id(),
        "antigravity",
        "antigravity",
        "default",
        "gemini-3.1-pro-high",
    )
    .with_agent_id(agent.id())
    .with_client_interface(crate::provider::ProviderClientInterface::Chariox)
    .with_execution_mode(crate::provider::AgentExecutionMode::Build)
    .with_permission_level(crate::provider::AgentPermissionLevel::Required)
    .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
        "http://127.0.0.1:0/mcp",
        token,
    ));
    let mut run = crate::provider::RuntimeProviderRun::new(
        "provider-run-agy-http-live",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: Some(workspace.clone()),
            structured_endpoint: Some("stdio://antigravity".to_string()),
        },
    );
    run.mark_running();
    app.providers_mut().insert_run_for_test(run);

    let session_id = session.id().to_string();
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        8,
    ));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback MCP listener");
    let address = listener.local_addr().expect("listener addr");
    let server_task = tokio::spawn(
        crate::transport::mcp_server::run_mcp_http_server_on_listener(
            Arc::clone(&router),
            listener,
        ),
    );

    let post_mcp = |method: &'static str, params: Value| async move {
        let io = hyper_util::rt::TokioIo::new(
            tokio::net::TcpStream::connect(address)
                .await
                .expect("connect to MCP listener"),
        );
        let (mut sender, connection) = hyper::client::conn::http1::handshake(io)
            .await
            .expect("HTTP/1 handshake");
        let conn_task = tokio::spawn(async move {
            let _ = connection.await;
        });
        let payload = serde_json::to_vec(&serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": method,
            "params": params,
        }))
        .expect("serialize MCP request");
        let response = sender
            .send_request(
                hyper::Request::builder()
                    .method(hyper::Method::POST)
                    .uri("/mcp")
                    .header("Host", "127.0.0.1")
                    .header(hyper::header::AUTHORIZATION, format!("Bearer {token}"))
                    .header("Accept", "application/json, text/event-stream")
                    .header(hyper::header::CONTENT_TYPE, "application/json")
                    .body(http_body_util::Full::new(bytes::Bytes::from(payload)))
                    .expect("build MCP request"),
            )
            .await
            .expect("HTTP MCP request should succeed");
        assert_eq!(response.status(), StatusCode::OK);
        let content_type = response
            .headers()
            .get(hyper::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("collect MCP response")
            .to_bytes();
        conn_task.abort();
        let text = String::from_utf8(bytes.to_vec()).expect("UTF-8 MCP response");
        if content_type.contains("text/event-stream") {
            let data = text
                .lines()
                .filter_map(|line| line.strip_prefix("data: "))
                .next_back()
                .expect("SSE message");
            serde_json::from_str::<Value>(data).expect("SSE JSON")
        } else {
            serde_json::from_str::<Value>(&text).expect("MCP JSON")
        }
    };

    // 1. Over real HTTP /mcp: verify tools/list starts lean with 4 agy-valid names
    // and loads popup + vault tools on demand via `chariox_tools_find`.
    let listed = post_mcp("tools/list", serde_json::json!({})).await;
    let tools = listed["result"]["tools"].as_array().expect("tools array");
    assert_eq!(
        tools.len(),
        4,
        "expected 4 lean upfront tools, got {}",
        tools.len()
    );
    for tool in tools {
        let name = tool["name"].as_str().expect("tool name");
        assert!(
            is_valid_agy_mcp_tool_name(name),
            "HTTP /mcp returned invalid agy wire name `{name}`"
        );
    }
    let found = post_mcp(
        "tools/call",
        serde_json::json!({
            "name": "chariox_tools_find",
            "arguments": {
                "names": [
                    "chariox_request_popup",
                    "chariox_vault_capture_command",
                    "chariox_vault_use_env"
                ]
            }
        }),
    )
    .await;
    assert_eq!(found["result"]["isError"], false, "{found:#}");
    let listed_after = post_mcp("tools/list", serde_json::json!({})).await;
    let tools_after = listed_after["result"]["tools"]
        .as_array()
        .expect("tools array after find");
    assert_eq!(tools_after.len(), 7, "expected 4 upfront + 3 loaded tools");
    for tool in tools_after {
        let name = tool["name"].as_str().expect("tool name");
        assert!(
            is_valid_agy_mcp_tool_name(name),
            "HTTP /mcp returned invalid loaded agy wire name `{name}`"
        );
    }

    // 2. Over real HTTP /mcp: raise Question card via chariox_request_popup and resolve it.
    let popup_fut = post_mcp(
        "tools/call",
        serde_json::json!({
            "name": "chariox_request_popup",
            "arguments": {
                "title": "Row 911 Push Dry Run",
                "message": "Approve running git push --dry-run with Vault env?",
                "timeout_sec": 60,
                "choices": [
                    {"id": "approve_push", "label": "Approve", "reply": "approve_push"},
                    {"id": "cancel", "label": "Cancel", "reply": "cancel"}
                ]
            }
        }),
    );
    let resolve_router = Arc::clone(&router);
    let resolve_session = session_id.clone();
    let resolver = tokio::spawn(async move {
        let popup_id = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let projection = resolve_router
                    .runtime_state()
                    .session_snapshot_projection(&resolve_session, 0)
                    .expect("session projection");
                if let Some(card) = projection
                    .session
                    .active_interactions()
                    .iter()
                    .find(|card| card.title() == Some("Row 911 Push Dry Run"))
                {
                    break card.id().to_string();
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Question card should appear in active_interactions");
        resolve_router
            .runtime_state()
            .resolve_runtime_interaction(&resolve_session, &popup_id, "approve_push", None)
            .await
            .expect("owner resolution");
    });
    let popup_reply = popup_fut.await;
    resolver.await.expect("resolver joined");
    assert_eq!(popup_reply["result"]["isError"], false, "{popup_reply:#}");
    assert_eq!(
        popup_reply["result"]["structuredContent"]["choice_id"],
        "approve_push"
    );

    // 3. Over real HTTP /mcp: capture synthetic disposable push token into Vault
    // and run `git push --dry-run` via `chariox_vault_use_env` with output masking.
    let synthetic_secret = "ghp_synthetic_row911_test_998877";
    let captured = post_mcp(
        "tools/call",
        serde_json::json!({
            "name": "chariox_vault_capture_command",
            "arguments": {
                "request_id": "row911-http-live-push-token",
                "argv": ["/bin/sh", "-c", format!("printf '%s' '{synthetic_secret}'")],
                "host": "github.com",
                "label": "Row 911 synthetic dry-run push token",
                "use_binding": {
                    "target": {
                        "kind": "command_environment",
                        "name": "GIT_PUSH_TOKEN",
                        "origin": "https://github.com"
                    }
                }
            }
        }),
    )
    .await;
    assert_eq!(captured["result"]["isError"], false, "{captured:#}");
    assert!(!captured.to_string().contains(synthetic_secret));
    let credential_id = captured["result"]["structuredContent"]["credential_id"]
        .as_str()
        .expect("credential_id")
        .to_string();

    let pushed = post_mcp(
        "tools/call",
        serde_json::json!({
            "name": "chariox_vault_use_env",
            "arguments": {
                "origin": "https://github.com",
                "env": { "GIT_PUSH_TOKEN": credential_id },
                "argv": [
                    "/bin/sh",
                    "-c",
                    "test -n \"$GIT_PUSH_TOKEN\" && printf 'token=%s\\n' \"$GIT_PUSH_TOKEN\" && git push --dry-run origin row911-test 2>&1"
                ]
            }
        }),
    )
    .await;
    assert_eq!(pushed["result"]["isError"], false, "{pushed:#}");
    assert!(!pushed.to_string().contains(synthetic_secret));
    let sc = &pushed["result"]["structuredContent"];
    assert_eq!(sc["exit_code"], 0, "git push --dry-run failed: {pushed:#}");
    let stdout = sc["stdout"].as_str().expect("stdout");
    assert!(
        stdout.contains(&format!("[vault:{credential_id}]")) || stdout.contains("[redacted:"),
        "injected Vault env should be masked: {stdout}"
    );
    assert!(
        stdout.contains("row911-test -> row911-test"),
        "git push --dry-run output missing ref update: {stdout}"
    );

    server_task.abort();
}

fn find_unsupported_agy_schema_keyword(value: &Value) -> Option<String> {
    const FORBIDDEN: &[&str] = &[
        "additionalProperties",
        "minimum",
        "maximum",
        "exclusiveMinimum",
        "exclusiveMaximum",
        "multipleOf",
        "minItems",
        "maxItems",
        "uniqueItems",
        "minLength",
        "maxLength",
        "pattern",
        "format",
        "minProperties",
        "maxProperties",
        "default",
        "examples",
        "title",
        "not",
        "oneOf",
        "anyOf",
        "allOf",
        "const",
    ];
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if FORBIDDEN.contains(&key.as_str()) {
                    return Some(key.clone());
                }
                if key == "type" && child.is_array() {
                    return Some("type:array".to_owned());
                }
                if key == "properties" {
                    if let Value::Object(props) = child {
                        for prop_schema in props.values() {
                            if let Some(found) = find_unsupported_agy_schema_keyword(prop_schema) {
                                return Some(found);
                            }
                        }
                    }
                    continue;
                }
                if let Some(found) = find_unsupported_agy_schema_keyword(child) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(items) => items.iter().find_map(find_unsupported_agy_schema_keyword),
        _ => None,
    }
}

/// Finds what Gemini function declarations reject or misread: an array without
/// `items`, `null` inside an `enum`, and `required` names with no declared
/// property.
fn find_agy_schema_defect(value: &Value, path: &str) -> Option<String> {
    let Value::Object(map) = value else {
        return None;
    };
    if map.get("type").and_then(Value::as_str) == Some("array") && !map.contains_key("items") {
        return Some(format!("{path}: array without items"));
    }
    if map
        .get("enum")
        .and_then(Value::as_array)
        .is_some_and(|values| values.iter().any(Value::is_null))
    {
        return Some(format!("{path}: null inside enum"));
    }
    if let Some(required) = map.get("required").and_then(Value::as_array) {
        let props = map.get("properties").and_then(Value::as_object);
        for name in required.iter().filter_map(Value::as_str) {
            if !props.is_some_and(|props| props.contains_key(name)) {
                return Some(format!(
                    "{path}: required `{name}` is not a declared property"
                ));
            }
        }
    }
    if let Some(props) = map.get("properties").and_then(Value::as_object) {
        for (name, schema) in props {
            if let Some(found) = find_agy_schema_defect(schema, &format!("{path}.{name}")) {
                return Some(found);
            }
        }
    }
    map.get("items")
        .and_then(|items| find_agy_schema_defect(items, &format!("{path}[]")))
}

// Antigravity starts lean (o#2067): load every remaining tool on demand so a check sees the whole
// catalog Antigravity can reach, as an agent that loads them would.
async fn full_agy_catalog(router: &Arc<CommandRouter>) -> Vec<Value> {
    let available: Vec<Value> = rpc(
        router,
        AGY_TOKEN,
        "tools/call",
        serde_json::json!({"name": "chariox_tools_find", "arguments": {}}),
    )
    .await["result"]["structuredContent"]["available"]
        .as_array()
        .expect("chariox_tools_find should list the tools Antigravity can still load")
        .clone();
    assert!(!available.is_empty());
    // chariox_tools_find loads at most 8 tools per call.
    for batch in available.chunks(8) {
        let loaded = super::tool_loading::call_text(
            router,
            AGY_TOKEN,
            "chariox_tools_find",
            serde_json::json!({"names": batch}),
        )
        .await;
        assert!(
            loaded.contains("notifications/tools/list_changed"),
            "loading tools should change the listing, got: {loaded}"
        );
    }
    rpc(router, AGY_TOKEN, "tools/list", serde_json::json!({})).await["result"]["tools"]
        .as_array()
        .expect("antigravity tools should be an array")
        .clone()
}

#[tokio::test]
async fn antigravity_slice_kernel_catalog_keeps_upload_parameters_within_agy_budget() {
    let dir = crate::test_support::TestTempDir::new("agy-mcp-slice-schemas");
    let mut config = DaemonConfig::for_tests();
    config.host_machine_id = "slice:agy-schema-slice".into();
    let (agy_router, _, _) = router_for_provider_with_config(
        config,
        "antigravity",
        "gemini-4-neon",
        AGY_TOKEN,
        dir.path(),
    );
    let agy_tools = full_agy_catalog(&agy_router).await;
    let names: BTreeSet<&str> = agy_tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for spec in crate::transport::runtime_tools::slice_runtime_tool_specs() {
        let wire = spec.name.replace('.', "_");
        if !spec.name.starts_with("chariox.") || wire.len() > 52 {
            continue;
        }
        assert!(
            names.contains(wire.as_str()),
            "slice kernel catalog lacks `{wire}`"
        );
    }

    let mut total_agy_wire_bytes = 0usize;
    for tool in &agy_tools {
        let name = tool["name"].as_str().expect("tool name");
        assert_eq!(
            find_unsupported_agy_schema_keyword(&tool["inputSchema"]),
            None
        );
        assert_eq!(
            find_agy_schema_defect(&tool["inputSchema"], "$"),
            None,
            "tool `{name}` has an invalid Antigravity schema"
        );
        total_agy_wire_bytes += serde_json::to_vec(&serde_json::json!({
            "name": tool["name"],
            "description": tool["description"],
            "parameters": tool["inputSchema"],
        }))
        .expect("serialize agy tool")
        .len();
    }
    assert!(
        total_agy_wire_bytes <= super::super::antigravity_schemas::ANTIGRAVITY_WIRE_BUDGET_BYTES,
        "Antigravity slice kernel catalog ({total_agy_wire_bytes} B) exceeded budget"
    );

    let upload = agy_tools
        .iter()
        .find(|tool| tool["name"] == "chariox_slice_browser_upload")
        .expect("slice kernel should list chariox_slice_browser_upload");
    let schema = &upload["inputSchema"];
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["required"], serde_json::json!(["field_id"]));
    assert_eq!(schema["properties"]["field_id"]["type"], "string");
    for list in ["artifact_ids", "files"] {
        assert_eq!(schema["properties"][list]["type"], "array", "{schema}");
        assert_eq!(
            schema["properties"][list]["items"]["type"], "string",
            "{schema}"
        );
    }
}

#[tokio::test]
async fn antigravity_tools_list_normalizes_schemas_and_fits_agy_wire_budget() {
    let dir = crate::test_support::TestTempDir::new("agy-mcp-schemas");
    let (agy_router, _, _) =
        router_for_provider("antigravity", "gemini-4-neon", AGY_TOKEN, dir.path());
    let (codex_router, _, _) = router_for_provider("codex", "gpt-6.2-sol", CODEX_TOKEN, dir.path());

    let agy_tools = full_agy_catalog(&agy_router).await;
    let codex_tools = rpc(
        &codex_router,
        CODEX_TOKEN,
        "tools/list",
        serde_json::json!({}),
    )
    .await["result"]["tools"]
        .as_array()
        .expect("codex tools should be an array")
        .clone();

    // Antigravity's loaded catalog adds its `chariox_tools_find` and the Room-state tools Codex lists only once its
    // Room has a wait or sub-agent.
    let room_state_tools =
        crate::transport::runtime_tools::on_demand_agent_event_tool_specs().len();
    assert_eq!(agy_tools.len(), codex_tools.len() + 1 + room_state_tools);

    let mut total_agy_wire_bytes = 0usize;
    for tool in &agy_tools {
        let name = tool["name"].as_str().expect("tool name");
        let schema = &tool["inputSchema"];
        assert_eq!(
            schema["type"], "object",
            "tool `{name}` must expose an object root inputSchema"
        );
        assert_eq!(
            find_unsupported_agy_schema_keyword(schema),
            None,
            "tool `{name}` still contained an unsupported Antigravity JSON Schema keyword: {schema}"
        );
        total_agy_wire_bytes += serde_json::to_vec(&serde_json::json!({
            "name": tool["name"],
            "description": tool["description"],
            "parameters": tool["inputSchema"],
        }))
        .expect("serialize agy tool")
        .len();
    }
    assert!(
        total_agy_wire_bytes <= super::super::antigravity_schemas::ANTIGRAVITY_WIRE_BUDGET_BYTES,
        "Antigravity full catalog wire size ({total_agy_wire_bytes} B) exceeded budget ({} B)",
        super::super::antigravity_schemas::ANTIGRAVITY_WIRE_BUDGET_BYTES
    );

    // Every previously dropped high-value tool retains its callable parameters.
    let find_agy = |name: &str| {
        agy_tools
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("missing Antigravity tool `{name}`"))
    };
    let capture_cmd = find_agy("chariox_vault_capture_command");
    let target = &capture_cmd["inputSchema"]["properties"]["use_binding"]["properties"]["target"];
    assert_eq!(target["type"], "object");
    assert!(target["properties"]["kind"]["enum"].is_array());
    assert!(target["properties"]["name"].is_object());
    assert!(target["properties"]["path"].is_object());

    let use_env = find_agy("chariox_vault_use_env");
    assert!(use_env["inputSchema"]["properties"]["argv"].is_object());
    assert!(use_env["inputSchema"]["properties"]["env"].is_object());
    assert!(use_env["inputSchema"]["properties"]["origin"].is_object());

    let jobs_run = find_agy("chariox_jobs_run");
    assert!(jobs_run["inputSchema"]["properties"]["command"].is_object());
    assert!(jobs_run["inputSchema"]["properties"]["work_id"].is_object());
    assert!(jobs_run["inputSchema"]["properties"]["origin_prompt_id"].is_object());

    let agents_run = find_agy("chariox_agents_run");
    assert!(
        agents_run["inputSchema"]["properties"]["workers"]["items"]["properties"]["brief"]
            .is_object()
    );

    let popup = find_agy("chariox_request_popup");
    assert!(
        popup["inputSchema"]["properties"]["choices"]["items"]["properties"]["label"].is_object()
    );

    // Description compaction comes before structural pruning, so nested
    // parameter objects stay declared.
    let verification = &popup["inputSchema"]["properties"]["view"]["properties"]["browser_region"]
        ["properties"]["verification"];
    for field in ["challenge_id", "url", "accepted_json_pointer"] {
        assert!(
            verification["properties"][field].is_object(),
            "request_popup lost view.browser_region.verification.{field}: {verification}"
        );
    }
    let manage_skills = find_agy("chariox_manage_skills");
    let mutation = &manage_skills["inputSchema"]["properties"]["request"]["properties"]["mutation"];
    assert!(
        mutation["properties"]["scope"]["properties"]["kind"]["enum"].is_array(),
        "manage_skills lost request.mutation.scope: {mutation}"
    );
    let skill_action = &mutation["properties"]["actions"]["items"];
    assert!(
        skill_action["properties"]["action"]["enum"].is_array()
            && skill_action["properties"]["state"]["enum"].is_array(),
        "manage_skills lost request.mutation.actions[]: {skill_action}"
    );
    for tool in &agy_tools {
        let name = tool["name"].as_str().expect("tool name");
        assert_eq!(
            find_agy_schema_defect(&tool["inputSchema"], "$"),
            None,
            "tool `{name}` has an invalid Antigravity schema"
        );
    }

    // Codex keeps its raw JSON Schema keywords untouched.
    let codex_use_env = codex_tools
        .iter()
        .find(|tool| tool["name"] == "chariox.vault.use_env")
        .expect("codex should list chariox.vault.use_env");
    assert!(
        find_unsupported_agy_schema_keyword(&codex_use_env["inputSchema"]).is_some(),
        "Codex schema should remain raw and unnormalized"
    );
}
