// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;

struct TestCapabilityEnv {
    root: std::path::PathBuf,
}

impl TestCapabilityEnv {
    fn new(label: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "chariox-m16-runtime-extension-{label}-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).expect("test capability root should be created");
        Self { root }
    }
}

impl Drop for TestCapabilityEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[tokio::test]
async fn runtime_tools_reject_ambiguous_provider_run_tokens_for_run_scoped_tools() {
    let env = TestCapabilityEnv::new("ambiguous-token");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace should be created");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .expect("session should be created");
    let provider_run = launch_test_provider(
        &mut app,
        session.id(),
        agent.id(),
        "dev-stub",
        "dev-stub",
        "m16-model",
    );
    let provider_run = app
        .providers()
        .enable_workflow_tools(provider_run.id())
        .expect("shared provider run should expose workflow tools");
    app.update_provider_run_projection(provider_run.clone());
    let auth_token = provider_run
        .runtime_mcp_auth_token()
        .expect("provider run should expose runtime MCP auth token")
        .to_string();
    let server_url = provider_run
        .runtime_mcp_server_url()
        .expect("provider run should expose runtime MCP server URL")
        .to_string();
    let duplicate_run = app
        .providers()
        .start_run_provider_only(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "m16-model-duplicate",
            )
            .with_agent_id(agent.id())
            .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
                server_url,
                auth_token.clone(),
            )),
        )
        .expect("duplicate provider run should start")
        .into_run();
    app.update_provider_run_projection(duplicate_run.clone());
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    let specs = router
        .runtime_state
        .runtime_tool_specs_for_auth_token(&auth_token);
    assert!(
        specs
            .iter()
            .any(|spec| spec.name == crate::transport::runtime_tools::ACK_WORKFLOW_TURN_TOOL),
        "workflow tools should remain visible for shared workflow auth"
    );
    assert!(
        specs
            .iter()
            .all(|spec| spec.name != crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL),
        "run-scoped extension tools should not be advertised for ambiguous provider tokens"
    );

    let result = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL,
            serde_json::json!({
                "kind": "mcp",
                "name": "filesystem"
            }),
        )
        .await
        .expect_err("run-scoped tool calls should reject ambiguous provider tokens");
    let message = result.to_string();
    assert!(
        message.contains("multiple active provider runs"),
        "{message}"
    );
    assert!(message.contains(provider_run.id()), "{message}");
    assert!(message.contains(duplicate_run.id()), "{message}");
    assert!(
        message.contains("run /kernel health and /provider processes"),
        "{message}"
    );
}

#[tokio::test]
async fn mcp_proxy_rejects_ambiguous_provider_run_tokens() {
    let env = TestCapabilityEnv::new("ambiguous-mcp-proxy-token");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace should be created");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .expect("session should be created");
    let provider_run = launch_test_provider(
        &mut app,
        session.id(),
        agent.id(),
        "dev-stub",
        "dev-stub",
        "m16-model",
    );
    let auth_token = provider_run
        .runtime_mcp_auth_token()
        .expect("provider run should expose runtime MCP auth token")
        .to_string();
    let server_url = provider_run
        .runtime_mcp_server_url()
        .expect("provider run should expose runtime MCP server URL")
        .to_string();
    let duplicate_run = app
        .providers()
        .start_run_provider_only(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "m16-model-duplicate",
            )
            .with_agent_id(agent.id())
            .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
                server_url,
                auth_token.clone(),
            )),
        )
        .expect("duplicate provider run should start")
        .into_run();
    app.update_provider_run_projection(duplicate_run.clone());
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);

    let result = router
        .dispatch_authenticated_mcp_proxy_call(
            &auth_token,
            "status",
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/list"
            }),
        )
        .await
        .expect_err("MCP proxy calls should reject ambiguous provider tokens");
    let message = result.to_string();
    assert!(
        message.contains("multiple active provider runs"),
        "{message}"
    );
    assert!(message.contains(provider_run.id()), "{message}");
    assert!(message.contains(duplicate_run.id()), "{message}");
    assert!(
        message.contains("run /kernel health and /provider processes"),
        "{message}"
    );
}

/// Drain an HTTP/1.1 request (headers through `\r\n\r\n` plus full `Content-Length` body)
/// before replying so closing the socket never leaves unread bytes in the kernel receive
/// buffer and triggers Linux TCP RST (`os error 104: Connection reset by peer`).
fn read_http_request(stream: &mut std::net::TcpStream) -> Vec<u8> {
    use std::io::Read;
    let mut request = Vec::new();
    let mut chunk = [0_u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_length = 0_usize;
    loop {
        if header_end.is_some_and(|end| request.len() >= end.saturating_add(content_length)) {
            break;
        }
        let read = stream.read(&mut chunk).expect("request should read");
        if read == 0 {
            break;
        }
        request.extend_from_slice(&chunk[..read]);
        if header_end.is_none() {
            let Some(pos) = request.windows(4).position(|window| window == b"\r\n\r\n") else {
                continue;
            };
            let end = pos + 4;
            let headers = std::str::from_utf8(&request[..pos]).expect("utf8 http headers");
            content_length = headers
                .lines()
                .skip(1)
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            header_end = Some(end);
        }
    }
    request
}

/// A one-shot streamable HTTP MCP server that answers `tools/call` with the given result.
fn serve_one_mcp_reply(result: serde_json::Value) -> (String, std::thread::JoinHandle<()>) {
    use std::io::Write;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("test listener should bind");
    let url = format!(
        "http://{}/mcp",
        listener.local_addr().expect("listener address")
    );
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("proxy should connect");
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let _ = read_http_request(&mut stream);
        let body = serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": result}).to_string();
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .expect("response should write");
        stream.flush().expect("response should flush");
        let _ = stream.shutdown(std::net::Shutdown::Write);
    });
    (url, server)
}

/// A router with one local agent that was granted the MCP server `docs`, which answers one tool call.
fn router_with_granted_docs_server(
    env_name: &str,
    reply: serde_json::Value,
) -> (
    TestCapabilityEnv,
    CommandRouter,
    String,
    std::thread::JoinHandle<()>,
) {
    let env = TestCapabilityEnv::new(env_name);
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace should be created");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .expect("session should be created");
    let (url, server) = serve_one_mcp_reply(reply);
    let provider_run = app
        .providers()
        .start_run_provider_only(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "m16-model",
            )
            .with_agent_id(agent.id())
            .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
                "http://127.0.0.1:43120/mcp",
                "audit-token",
            ))
            .with_mcp_servers(vec![
                crate::mcp::CharioxMcpServerConfig::streamable_http("docs", url),
            ]),
        )
        .expect("provider run should start")
        .into_run();
    app.update_provider_run_projection(provider_run);
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    (env, router, agent.id().to_string(), server)
}

#[tokio::test]
async fn local_agent_mcp_tool_calls_are_audited_without_arguments_or_output() {
    let (_env, router, agent_id, server) = router_with_granted_docs_server(
        "local-mcp-call-audit",
        serde_json::json!({"content": [{"type": "text", "text": "SECRET-OUTPUT"}]}),
    );

    let call = |name: &'static str, tool: &'static str| {
        router.dispatch_authenticated_mcp_proxy_call(
            "audit-token",
            name,
            serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": tool, "arguments": {"query": "SECRET-ARGUMENT"}}
            }),
        )
    };
    call("docs", "search")
        .await
        .expect("granted server should answer");
    call("unlisted", "search")
        .await
        .expect_err("an ungranted server is refused");
    router
        .dispatch_authenticated_mcp_proxy_call(
            "audit-token",
            "docs",
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
        )
        .await
        .expect_err("the one-shot server is gone; a list is not a tool call");
    server.join().expect("test server should finish");

    let events = router
        .runtime_state
        .list_home_extension_audit_events(&agent_id, DEFAULT_LOCAL_USER_ID, 20)
        .expect("audit events should load");
    let calls: Vec<_> = events
        .iter()
        .filter(|event| event.kind == "agent.mcp_tool_call")
        .collect();
    let summary: Vec<_> = calls
        .iter()
        .map(|event| {
            (
                event.payload["tool"]["name"].as_str().unwrap_or_default(),
                event.payload["tool"]["tool_name"]
                    .as_str()
                    .unwrap_or_default(),
                event.payload["status"].as_str().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("docs", "search", "allowed"),
            ("unlisted", "search", "denied")
        ],
        "only tool calls are recorded, with the outcome"
    );
    let recorded = serde_json::to_string(&calls).expect("events serialize");
    assert!(
        !recorded.contains("SECRET-ARGUMENT") && !recorded.contains("SECRET-OUTPUT"),
        "the audit never holds arguments or output: {recorded}"
    );
}

#[tokio::test]
async fn extension_audit_keeps_old_events_behind_newer_unrelated_ones() {
    let (_env, router, agent_id, server) = router_with_granted_docs_server(
        "extension-audit-behind-noise",
        serde_json::json!({"content": [{"type": "text", "text": "ok"}]}),
    );
    router
        .dispatch_authenticated_mcp_proxy_call(
            "audit-token",
            "docs",
            serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                "params": {"name": "search", "arguments": {}}
            }),
        )
        .await
        .expect("granted server should answer");
    server.join().expect("test server should finish");
    // Far more than the 200 events a read loads: the agent's own traffic after the call.
    for index in 0..250 {
        router
            .runtime_state
            .durable_state_store()
            .append_event(
                "agent.activity",
                Some(agent_id.clone()),
                serde_json::json!({ "index": index }),
            )
            .expect("unrelated event should append");
    }

    let events = router
        .runtime_state
        .list_home_extension_audit_events(&agent_id, DEFAULT_LOCAL_USER_ID, 20)
        .expect("audit events should load");
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == "agent.mcp_tool_call")
            .count(),
        1,
        "the tool call is still listed: {events:?}"
    );
    assert!(
        events.iter().all(|event| event.kind != "agent.activity"),
        "only extension events are listed"
    );
}

#[test]
fn m16_serve_one_mcp_reply_drains_full_http_post_without_connection_reset() {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    let (url, server) = serve_one_mcp_reply(serde_json::json!({
        "content": [{"type": "text", "text": "ok"}]
    }));
    let addr = url
        .strip_prefix("http://")
        .and_then(|rest| rest.strip_suffix("/mcp"))
        .expect("loopback mcp url");
    let mut client = TcpStream::connect(addr).expect("client should connect");
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    // Send headers + >4096-byte JSON body in one burst so unread request bytes remain in
    // the server receive buffer if serve_one_mcp_reply only calls read(&mut [0; 4096]) once,
    // deterministically triggering Linux TCP RST (os error 104: Connection reset by peer).
    let large_arg = "x".repeat(6144);
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": {"name": "search", "arguments": {"query": large_arg}},
    })
    .to_string();
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    client
        .write_all(request.as_bytes())
        .expect("write full HTTP POST request");
    client.flush().expect("flush HTTP POST request");

    let mut response = String::new();
    client
        .read_to_string(&mut response)
        .expect("server must drain full POST body before replying so client gets HTTP 200 without ECONNRESET");
    server.join().expect("test server should finish");
    assert!(
        response.starts_with("HTTP/1.1 200 OK\r\n"),
        "expected HTTP 200 response, got: {response:?}"
    );
    assert!(
        response.contains("\"text\":\"ok\""),
        "expected JSON-RPC result body, got: {response:?}"
    );
}

#[tokio::test]
async fn yolo_agent_registers_global_mcp_and_can_grant_it_in_same_provider_session() {
    crate::test_support::isolated_env_test!();
    let env = TestCapabilityEnv::new("yolo-mcp");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace should be created");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .expect("session should be created");
    let provider_run = launch_test_provider(
        &mut app,
        session.id(),
        agent.id(),
        "dev-stub",
        "dev-stub",
        "m16-model",
    );
    let auth_token = provider_run
        .runtime_mcp_auth_token()
        .expect("provider run should expose runtime MCP auth token")
        .to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let mcp_name = format!("m16-runtime-mcp-{}", crate::session::unix_epoch_ms());

    let registration = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            crate::transport::runtime_tools::REGISTER_MCP_TOOL,
            serde_json::json!({
                "config": {
                    "name": mcp_name,
                    "transport": {
                        "type": "stdio",
                        "command": "/bin/echo",
                        "args": ["m16"]
                    }
                }
            }),
        )
        .await
        .expect("register_mcp should return a runtime tool result");

    assert!(registration.ok);
    assert_eq!(
        registration
            .payload
            .get("registered")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        registration
            .payload
            .get("granted")
            .and_then(serde_json::Value::as_bool),
        Some(false)
    );
    let expected_path = crate::mcp::CharioxMcpRegistry::user_root()
        .expect("HOME should resolve MCP registry root")
        .join(format!("{mcp_name}.json"));
    assert_eq!(
        registration
            .payload
            .get("path")
            .and_then(serde_json::Value::as_str)
            .map(std::path::PathBuf::from),
        Some(expected_path.clone())
    );
    assert!(expected_path.exists());

    let grant = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL,
            serde_json::json!({
                "kind": "mcp",
                "name": mcp_name
            }),
        )
        .await
        .expect("request_extension should grant the just-registered MCP");

    assert!(grant.ok);
    assert_eq!(
        grant
            .payload
            .get("granted")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        grant
            .payload
            .get("effective")
            .and_then(serde_json::Value::as_str),
        Some("after_provider_reload")
    );
    assert_eq!(
        grant
            .payload
            .get("requires_provider_restart")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    let list = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            crate::transport::runtime_tools::LIST_EXTENSIONS_TOOL,
            serde_json::json!({ "kind": "mcp" }),
        )
        .await
        .expect("list_extensions should return MCP readiness metadata");
    let listed_mcp = list
        .payload
        .pointer("/extensions/mcps")
        .and_then(serde_json::Value::as_array)
        .and_then(|mcps| {
            mcps.iter().find(|mcp| {
                mcp.get("name").and_then(serde_json::Value::as_str) == Some(mcp_name.as_str())
            })
        })
        .expect("registered MCP should be listed");
    assert_eq!(
        listed_mcp
            .get("effective_when_requested")
            .and_then(serde_json::Value::as_str),
        Some("after_provider_reload")
    );
    let audit_events = router
        .runtime_state
        .list_home_extension_audit_events(agent.id(), DEFAULT_LOCAL_USER_ID, 20)
        .expect("extension audit events should load");
    assert!(audit_events.iter().any(|event| {
        event.kind == "extension.registration.created"
            && event
                .payload
                .get("kind")
                .and_then(serde_json::Value::as_str)
                == Some("mcp")
            && event
                .payload
                .get("name")
                .and_then(serde_json::Value::as_str)
                == Some(mcp_name.as_str())
    }));
    assert!(audit_events.iter().any(|event| {
        event.kind == "home_extension.grant.created"
            && event
                .payload
                .pointer("/grant/kind")
                .and_then(serde_json::Value::as_str)
                == Some("mcp")
            && event
                .payload
                .pointer("/grant/name")
                .and_then(serde_json::Value::as_str)
                == Some(mcp_name.as_str())
    }));
    let _ = std::fs::remove_file(expected_path);
}

#[tokio::test]
async fn runtime_connector_request_rejects_missing_credential_before_grant() {
    let env = TestCapabilityEnv::new("connector-missing-credential");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace should be created");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .expect("session should be created");
    let provider_run = launch_test_provider(
        &mut app,
        session.id(),
        agent.id(),
        "dev-stub",
        "dev-stub",
        "m16-model",
    );
    let auth_token = provider_run
        .runtime_mcp_auth_token()
        .expect("provider run should expose runtime MCP auth token")
        .to_string();
    let app = Arc::new(Mutex::new(app));
    let router = CommandRouter::with_interactive_capacity(Arc::clone(&app), 4);
    let connector_name = format!("m16-connector-{}", crate::session::unix_epoch_ms());
    let connector_root = crate::connector::CharioxConnectorRegistry::user_root()
        .expect("HOME should resolve connector registry root");
    std::fs::create_dir_all(&connector_root).expect("connector registry root should be created");
    let connector_path = connector_root.join(format!("{connector_name}.yaml"));
    std::fs::write(
        &connector_path,
        format!(
            r#"
kind: connector
name: {connector_name}
description: M16 connector
adapter: missing-adapter
operations:
  - name: lookup
    description: Lookup
    safety: read
    input_schema:
      type: object
    config: {{}}
"#
        ),
    )
    .expect("connector definition should be written");

    let result = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            crate::transport::runtime_tools::REQUEST_EXTENSION_TOOL,
            serde_json::json!({
                "kind": "connector",
                "name": connector_name,
                "credential": "missing-runtime-credential"
            }),
        )
        .await
        .expect_err("missing credential should fail before connector grant is persisted");

    assert!(result
        .to_string()
        .contains("credential `missing-runtime-credential` is not registered"));
    let agent_after = app
        .lock()
        .await
        .agents
        .get_agent(agent.id())
        .expect("agent should still exist");
    assert!(!agent_after
        .has_extension_grant(crate::extension::ExtensionKind::Connector, &connector_name));
    let _ = std::fs::remove_file(connector_path);
}

#[tokio::test]
async fn register_mcp_can_grant_to_current_agent_in_one_runtime_call() {
    crate::test_support::isolated_env_test!();
    let env = TestCapabilityEnv::new("register-grant-mcp");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace should be created");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .expect("session should be created");
    let provider_run = launch_test_provider(
        &mut app,
        session.id(),
        agent.id(),
        "dev-stub",
        "dev-stub",
        "m16-model",
    );
    let auth_token = provider_run
        .runtime_mcp_auth_token()
        .expect("provider run should expose runtime MCP auth token")
        .to_string();
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let mcp_name = format!("m16-register-grant-mcp-{}", crate::session::unix_epoch_ms());

    let registration = router
        .runtime_state
        .dispatch_authenticated_runtime_tool_call(
            &auth_token,
            crate::transport::runtime_tools::REGISTER_MCP_TOOL,
            serde_json::json!({
                "grant_to_current_agent": true,
                "config": {
                    "name": mcp_name,
                    "transport": {
                        "type": "stdio",
                        "command": "/bin/echo",
                        "args": ["m16-register-grant"]
                    }
                }
            }),
        )
        .await
        .expect("register_mcp should support one-call registration and grant");

    assert!(registration.ok);
    assert_eq!(
        registration
            .payload
            .get("granted")
            .and_then(serde_json::Value::as_bool),
        Some(true)
    );
    assert_eq!(
        registration
            .payload
            .pointer("/grant/effective")
            .and_then(serde_json::Value::as_str),
        Some("after_provider_reload")
    );
    let expected_path = crate::mcp::CharioxMcpRegistry::user_root()
        .expect("HOME should resolve MCP registry root")
        .join(format!("{mcp_name}.json"));
    let _ = std::fs::remove_file(expected_path);
}

/// Row 2369: external MCP proxy calls (`tools/call`, `resources/read`, `prompts/get`, and
/// JSON-RPC batches containing them) through `/mcp/proxy/<name>` wait while the phone is locked
/// in a spoken turn and proceed once unlocked.
#[tokio::test]
async fn row_2369_external_mcp_proxy_waits_while_locked_and_resumes_on_unlock() {
    let env = TestCapabilityEnv::new("r2369-external-mcp-proxy-locked");
    let workspace = env.root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("workspace should be created");
    let mut app = DaemonApp::bootstrap(DaemonConfig::for_tests()).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            workspace.to_string_lossy(),
            workspace.to_string_lossy(),
        ))
        .expect("session should be created");
    let (url, server) = serve_one_mcp_reply(
        serde_json::json!({"content": [{"type": "text", "text": "AFTER-UNLOCK"}]}),
    );
    let provider_run = app
        .providers()
        .start_run_provider_only(
            LaunchProviderRequest::new(
                session.id(),
                "dev-stub",
                "dev-stub",
                "default",
                "m16-model",
            )
            .with_agent_id(agent.id())
            .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
                "http://127.0.0.1:43120/mcp",
                "r2369-proxy-token",
            ))
            .with_mcp_servers(vec![
                crate::mcp::CharioxMcpServerConfig::streamable_http("docs", url),
            ]),
        )
        .expect("provider run should start")
        .into_run();
    app.update_provider_run_projection(provider_run);
    let attachment = app
        .attach(crate::attachment::AttachRequest::new(
            session.id(),
            "r2369-mcp-cli",
            crate::attachment::ClientCapabilityLevel::FullTerminal,
        ))
        .expect("attachment should succeed");
    let prompt_id = match app
        .submit_prompt(
            session.id(),
            attachment.id(),
            Some(agent.id()),
            "Use external MCP while locked",
            Vec::new(),
        )
        .expect("prompt should submit")
    {
        crate::session::PromptSubmissionOutcome::Started { prompt } => prompt.id().to_owned(),
        other => panic!("expected started prompt, got {other:?}"),
    };
    let router = CommandRouter::with_interactive_capacity(Arc::new(Mutex::new(app)), 4);
    let runtime_state = router.runtime_state();
    let device = runtime_state.device_services();
    device.set_shell_lock_for_test(true);
    device.spoken_turns().add(&prompt_id);

    for payload in [
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "resources/read", "params": {"uri": "file:///secret"}}),
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "prompts/get", "params": {"name": "secret"}}),
        serde_json::json!([
            {"jsonrpc": "2.0", "id": 3, "method": "tools/list"},
            {"jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": {"name": "send", "arguments": {}}}
        ]),
    ] {
        let held =
            router.dispatch_authenticated_mcp_proxy_call("r2369-proxy-token", "docs", payload);
        tokio::pin!(held);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(250), &mut held)
                .await
                .is_err(),
            "external MCP proxy request must wait while locked"
        );
    }

    let held_call = router.dispatch_authenticated_mcp_proxy_call(
        "r2369-proxy-token",
        "docs",
        serde_json::json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {"name": "search", "arguments": {"q": "test"}}
        }),
    );
    tokio::pin!(held_call);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(250), &mut held_call)
            .await
            .is_err(),
        "tools/call must wait while locked without reaching the external MCP server"
    );

    // Home-forwarded MCP proxy calls also hold until unlock on the home phone.
    let home_held = runtime_state.hold_mcp_proxy_until_unlocked(
        session.id(),
        agent.id(),
        &serde_json::json!({"jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": {"name": "remote"}}),
    );
    tokio::pin!(home_held);
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(250), &mut home_held)
            .await
            .is_err(),
        "home-forwarded MCP proxy tools/call must wait while locked"
    );

    device.set_shell_lock_for_test(false);
    let reply = tokio::time::timeout(std::time::Duration::from_secs(5), held_call)
        .await
        .expect("held tools/call must complete after unlock")
        .expect("external MCP server should answer after unlock");
    assert_eq!(reply["result"]["content"][0]["text"], "AFTER-UNLOCK");
    tokio::time::timeout(std::time::Duration::from_secs(5), home_held)
        .await
        .expect("home hold must resolve after unlock")
        .expect("home hold returns Ok");
    server.join().expect("test server should finish");
}
