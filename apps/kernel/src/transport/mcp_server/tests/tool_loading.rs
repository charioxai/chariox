use super::permission_prompt::{insert_run_for_request, rpc};
use super::*;

const TOKEN: &str = "claude-print-tool-loading-token";
const BUDGET: &str = include_str!("../../../../agent_context_budget.json");

/// The one list of upfront tools (`agent_upfront_tools.json`): what a provider's agent holds in
/// context before its first call; every other runtime tool is loaded on demand through
/// `chariox.tools.find`.
fn core_tools(provider: &str, role: &str) -> Vec<String> {
    let mut names = super::super::tool_loading::upfront_names(provider, role).to_vec();
    names.sort_unstable();
    names
}

fn always_load(tool: &Value) -> bool {
    tool["_meta"]["anthropic/alwaysLoad"] == true
}

fn model_visible_bytes(tool: &Value) -> usize {
    serde_json::json!({
        "name": tool["name"],
        "description": tool["description"],
        "inputSchema": tool["inputSchema"],
    })
    .to_string()
    .len()
}

async fn claude_catalog(sub_agent: bool) -> (Value, Vec<Value>) {
    provider_catalog("claude", "sonnet", sub_agent).await
}

async fn provider_catalog(provider: &str, model: &str, sub_agent: bool) -> (Value, Vec<Value>) {
    let router = provider_router(provider, model, sub_agent, TOKEN);
    listing(&router, TOKEN).await
}

async fn listing(router: &Arc<CommandRouter>, token: &str) -> (Value, Vec<Value>) {
    let initialize = rpc(
        router,
        token,
        "initialize",
        serde_json::json!({"protocolVersion": "2025-03-26"}),
    )
    .await;
    let tools = rpc(router, token, "tools/list", serde_json::json!({})).await["result"]["tools"]
        .as_array()
        .expect("tools should be an array")
        .clone();
    (initialize, tools)
}

struct TestRouter {
    router: Arc<CommandRouter>,
    _root: crate::test_support::TestTempDir,
}

impl std::ops::Deref for TestRouter {
    type Target = Arc<CommandRouter>;

    fn deref(&self) -> &Self::Target {
        &self.router
    }
}

fn provider_router(provider: &str, model: &str, sub_agent: bool, token: &str) -> TestRouter {
    let root = crate::test_support::TestTempDir::new("tool-loading");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new(root.path().to_string_lossy(), root.path().to_string_lossy())
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    execution_mode: Some(crate::provider::AgentExecutionMode::Build),
                    permission_level: Some(crate::provider::AgentPermissionLevel::Required),
                    ..Default::default()
                }),
        )
        .expect("session should be created");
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
    ))
    .with_sub_agent(sub_agent);
    insert_run_for_request(&mut app, "provider-run-tool-loading", &request);
    TestRouter {
        router: Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            8,
        )),
        _root: root,
    }
}

async fn discoverable_names(
    router: &Arc<CommandRouter>,
    token: &str,
) -> std::collections::BTreeSet<String> {
    let (_, initial) = listing(router, token).await;
    let mut all: std::collections::BTreeSet<String> = initial
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect();
    all.remove("chariox.tools.find");
    let available = rpc(
        router,
        token,
        "tools/call",
        serde_json::json!({"name": "chariox.tools.find", "arguments": {}}),
    )
    .await;
    if let Some(names) = available["result"]["structuredContent"]["available"].as_array() {
        for name in names.iter().filter_map(Value::as_str) {
            all.insert(name.to_owned());
        }
    }
    all
}

async fn full_authoritative_tools(router: &Arc<CommandRouter>, token: &str) -> Vec<Value> {
    let tools = router
        .runtime_tool_specs_for_auth_token_async(token.to_owned())
        .await
        .expect("authoritative catalog should load");
    let mut tools = super::super::tool_loading::without_alias_twins(tools);
    tools.push(super::super::lean_tools::find_spec());
    tools
        .into_iter()
        .map(|tool| {
            serde_json::json!({
                "name": tool.name,
                "description": tool.description,
                "inputSchema": crate::transport::runtime_tools::normalize_provider_tool_input_schema(tool.input_schema),
            })
        })
        .collect()
}

#[tokio::test]
async fn claude_run_loads_its_core_tools_upfront_and_finds_the_rest_on_demand() {
    let token = "claude-lean-agent-token";
    let router = provider_router("claude", "sonnet", false, token);
    let (initialize, tools) = listing(&router, token).await;
    let expected_core = vec![
        "chariox.agents.run".to_owned(),
        "chariox.events.ack".to_owned(),
        "chariox.events.inbox".to_owned(),
        "chariox.permission_prompt".to_owned(),
        "chariox.tools.find".to_owned(),
    ];
    assert_eq!(listed_names(&tools), expected_core);
    assert_eq!(listed_names(&tools), core_tools("claude", "agent"));
    assert!(
        tools.iter().all(|tool| !always_load(tool)),
        "lean Claude runs list only upfront tools without anthropic/alwaysLoad metadata"
    );

    let full = full_authoritative_tools(&router, token).await;
    let bytes = |items: &[Value]| items.iter().map(model_visible_bytes).sum::<usize>();
    assert!(
        bytes(&tools) * 10 < bytes(&full),
        "{} of {}",
        bytes(&tools),
        bytes(&full)
    );

    let instructions = initialize["result"]["instructions"]
        .as_str()
        .expect("the server must explain how to load other tools");
    assert!(
        instructions.contains("chariox.tools.find"),
        "{instructions}"
    );
    assert!(!instructions.contains("ToolSearch"), "{instructions}");
    assert!(instructions.len() <= 368, "{} bytes", instructions.len());

    let found = call_text(
        &router,
        token,
        "chariox.tools.find",
        serde_json::json!({"names": ["chariox.vault.use_env"]}),
    )
    .await;
    assert!(
        found
            .find("notifications/tools/list_changed")
            .expect("list_changed")
            < found.find("loaded").expect("result"),
        "{found}"
    );
    assert!(found.contains("chariox.vault.use_env"), "{found}");
    let (_, after) = listing(&router, token).await;
    let mut expected = expected_core.clone();
    expected.push("chariox.vault.use_env".into());
    expected.sort_unstable();
    assert_eq!(listed_names(&after), expected);

    // Same-turn call on an unloaded tool executes it, loads it, and emits list_changed.
    let called = call_text(
        &router,
        token,
        "chariox.tools.find",
        serde_json::json!({
            "call": {
                "name": "chariox.list_session_agents",
                "arguments": {}
            }
        }),
    )
    .await;
    assert!(
        called.contains("notifications/tools/list_changed")
            && called.contains("\"isError\":false")
            && called.contains("agent-1"),
        "{called}"
    );
    let (_, after_call) = listing(&router, token).await;
    assert!(
        listed_names(&after_call).contains(&"chariox.list_session_agents".to_owned()),
        "tool called via chariox.tools.find(call) must be listed for direct calling next turn"
    );

    let other = "claude-lean-agent-token-two";
    let second = provider_router("claude", "sonnet", false, other);
    let (_, again) = listing(&second, other).await;
    assert_eq!(
        listed_names(&again),
        expected_core,
        "a second Claude session starts lean again"
    );
}

#[tokio::test]
async fn a_sub_agent_loads_only_its_inbox_tools_and_finds_the_rest_on_demand() {
    let token = "claude-lean-worker-token";
    let router = provider_router("claude", "sonnet", true, token);
    let (initialize, tools) = listing(&router, token).await;
    let expected_core = vec![
        "chariox.events.ack".to_owned(),
        "chariox.events.blocked".to_owned(),
        "chariox.events.inbox".to_owned(),
        "chariox.permission_prompt".to_owned(),
        "chariox.tools.find".to_owned(),
    ];
    assert_eq!(listed_names(&tools), expected_core);
    assert_eq!(listed_names(&tools), core_tools("claude", "sub_agent"));
    assert!(tools.iter().all(|tool| !always_load(tool)));

    let instructions = initialize["result"]["instructions"]
        .as_str()
        .expect("a sub-agent is told how to load the other tools");
    assert!(
        instructions.contains("chariox.tools.find"),
        "{instructions}"
    );
    assert!(!instructions.contains("ToolSearch"), "{instructions}");
    assert!(
        instructions.contains("chariox.send_agent_message"),
        "{instructions}"
    );
    assert!(instructions.len() <= 538, "{} bytes", instructions.len());

    let found = call_text(
        &router,
        token,
        "chariox.tools.find",
        serde_json::json!({"names": ["chariox.vault.generate"]}),
    )
    .await;
    assert!(found.contains("chariox.vault.generate"), "{found}");
    let (_, after) = listing(&router, token).await;
    assert!(listed_names(&after).contains(&"chariox.vault.generate".to_owned()));
}

#[tokio::test]
async fn codex_starts_lean_and_a_found_tool_is_listed_in_the_same_session() {
    let token = "codex-lean-agent-token";
    let router = provider_router("codex", "gpt-6.2-sol", false, token);
    let (initialize, start) = listing(&router, token).await;
    let expected_core = vec![
        "chariox.agents.run".to_owned(),
        "chariox.events.ack".to_owned(),
        "chariox.events.inbox".to_owned(),
        "chariox.tools.find".to_owned(),
    ];
    assert_eq!(listed_names(&start), expected_core);
    assert_eq!(listed_names(&start), core_tools("codex", "agent"));
    let full = full_authoritative_tools(&router, token).await;
    let bytes = |items: &[Value]| items.iter().map(model_visible_bytes).sum::<usize>();
    assert!(
        bytes(&start) * 10 < bytes(&full),
        "{} of {}",
        bytes(&start),
        bytes(&full)
    );
    let instructions = initialize["result"]["instructions"]
        .as_str()
        .expect("codex initialize should explain chariox.tools.find");
    assert!(
        instructions.contains("chariox.tools.find") && instructions.contains("call:"),
        "{instructions}"
    );

    let found = call_text(
        &router,
        token,
        "chariox.tools.find",
        serde_json::json!({"names": ["chariox.vault.use_env"]}),
    )
    .await;
    assert!(
        found
            .find("notifications/tools/list_changed")
            .expect("list_changed")
            < found.find("loaded").expect("result"),
        "{found}"
    );
    assert!(found.contains("chariox.vault.use_env"), "{found}");
    assert!(found.contains("call_in_this_turn"), "{found}");
    let (_, after) = listing(&router, token).await;
    let mut expected = expected_core.clone();
    expected.push("chariox.vault.use_env".into());
    expected.sort_unstable();
    assert_eq!(listed_names(&after), expected);

    // Same-turn execution via chariox.tools.find(call: ...) works even without reload.
    let called = call_text(
        &router,
        token,
        "chariox.tools.find",
        serde_json::json!({
            "call": {
                "name": "chariox.list_session_agents",
                "arguments": {}
            }
        }),
    )
    .await;
    assert!(
        called.contains("notifications/tools/list_changed")
            && called.contains("\"isError\":false")
            && called.contains("agent-1"),
        "{called}"
    );
    let (_, after_call) = listing(&router, token).await;
    assert!(
        listed_names(&after_call).contains(&"chariox.list_session_agents".to_owned()),
        "tool called via chariox.tools.find(call) must be listed for direct calling next turn"
    );

    let other = "codex-lean-agent-token-two";
    let second = provider_router("codex", "gpt-6.2-sol", false, other);
    let (_, again) = listing(&second, other).await;
    assert_eq!(
        listed_names(&again),
        expected_core,
        "a second Codex session starts lean again"
    );
}

#[tokio::test]
async fn a_codex_worker_starts_with_its_inbox_tools_and_find() {
    let token = "codex-lean-worker-token";
    let router = provider_router("codex", "gpt-6.2-sol", true, token);
    let (_, start) = listing(&router, token).await;
    let expected_core = vec![
        "chariox.events.ack".to_owned(),
        "chariox.events.blocked".to_owned(),
        "chariox.events.inbox".to_owned(),
        "chariox.tools.find".to_owned(),
    ];
    assert_eq!(listed_names(&start), expected_core);
    assert_eq!(listed_names(&start), core_tools("codex", "sub_agent"));
}

/// Budget for what each provider's agent context pays for the runtime catalog. A
/// change that grows it must raise the committed number with its reason.
#[tokio::test]
async fn claude_runtime_catalog_matches_the_committed_context_budget() {
    let (initialize, tools) = claude_catalog(false).await;
    let (worker_initialize, worker_tools) = claude_catalog(true).await;
    let (_, codex_tools) = provider_catalog("codex", "gpt-6.2-sol", false).await;
    let (_, codex_worker_tools) = provider_catalog("codex", "gpt-6.2-sol", true).await;
    let (_, opencode_tools) = provider_catalog("opencode", OPENCODE, false).await;
    let (_, opencode_worker_tools) = provider_catalog("opencode", OPENCODE, true).await;
    let (_, antigravity_tools) = provider_catalog("antigravity", ANTIGRAVITY, false).await;
    let (_, antigravity_worker_tools) = provider_catalog("antigravity", ANTIGRAVITY, true).await;
    let bytes = |tools: &[Value]| tools.iter().map(model_visible_bytes).sum::<usize>();
    let measured = serde_json::json!({
        "antigravity_tools_listed": antigravity_tools.len(),
        "antigravity_tools_list_json_bytes": bytes(&antigravity_tools),
        "antigravity_worker_tools_listed": antigravity_worker_tools.len(),
        "antigravity_worker_tools_list_json_bytes": bytes(&antigravity_worker_tools),
        "codex_tools_listed": codex_tools.len(),
        "codex_tools_list_json_bytes": bytes(&codex_tools),
        "codex_worker_tools_listed": codex_worker_tools.len(),
        "codex_worker_tools_list_json_bytes": bytes(&codex_worker_tools),
        "opencode_tools_listed": opencode_tools.len(),
        "opencode_tools_list_json_bytes": bytes(&opencode_tools),
        "opencode_worker_tools_listed": opencode_worker_tools.len(),
        "opencode_worker_tools_list_json_bytes": bytes(&opencode_worker_tools),
        "claude_tools_listed": tools.len(),
        "claude_tools_list_json_bytes": bytes(&tools),
        "claude_worker_tools_listed": worker_tools.len(),
        "claude_worker_tools_list_json_bytes": bytes(&worker_tools),
        "claude_worker_server_instructions_bytes": worker_initialize["result"]["instructions"]
            .as_str()
            .map(str::len),
        "claude_worker_runtime_note_bytes": crate::prompt_assembly::bundled_prompt_template(
            "runtime/sub-agent-base",
        )
        .map(str::len),
        "claude_server_instructions_bytes": initialize["result"]["instructions"].as_str().map_or(0, str::len),
    });
    let budget: Value = serde_json::from_str(BUDGET).expect("budget file should be JSON");
    // The hidden runtime note is measured next to the prompt templates.
    let budget: serde_json::Map<String, Value> = budget
        .as_object()
        .expect("budget file should be an object")
        .iter()
        .filter(|(key, _)| {
            ["antigravity_", "claude_", "codex_", "opencode_"]
                .iter()
                .any(|prefix| key.starts_with(prefix))
        })
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let budget = Value::Object(budget);
    assert_eq!(
        measured, budget,
        "set apps/kernel/agent_context_budget.json to the measured values; before cutting text to fit, drill the tools it describes"
    );
}

/// Every provider exposes each runtime tool once, by its canonical name: Codex and OpenCode
/// discover the same catalog as Claude (Claude alone adds its permission prompt), with no bare twin.
#[tokio::test]
async fn every_provider_lists_each_runtime_tool_once_by_its_canonical_name() {
    let claude_router = provider_router("claude", "sonnet", false, TOKEN);
    let mut expected = discoverable_names(&claude_router, TOKEN).await;
    assert!(expected.remove("chariox.permission_prompt"));
    for (provider, model) in [("codex", "gpt-6.2-sol"), ("opencode", OPENCODE)] {
        for sub_agent in [false, true] {
            let router = provider_router(provider, model, sub_agent, TOKEN);
            let (_, initial) = listing(&router, TOKEN).await;
            assert!(
                initial.iter().all(|tool| !always_load(tool)),
                "{provider} should not emit anthropic/alwaysLoad metadata"
            );
            let discovered = discoverable_names(&router, TOKEN).await;
            let twins: Vec<&String> = discovered
                .iter()
                .filter(|name| {
                    !name.starts_with("chariox.") && discovered.contains(&format!("chariox.{name}"))
                })
                .collect();
            assert!(
                twins.is_empty(),
                "{provider} sub_agent={sub_agent}: {twins:?}"
            );
            assert_eq!(discovered, expected, "{provider} sub_agent={sub_agent}");
        }
    }
}

/// The raw reply of a tool call: it is an event stream when the call changed the listing.
pub(super) async fn call_text(
    router: &Arc<CommandRouter>,
    token: &str,
    name: &str,
    arguments: Value,
) -> String {
    let response = handle_json_rpc_value(
        router.clone(),
        token,
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}}),
    )
    .await
    .expect("tool call should answer");
    String::from_utf8(
        response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes()
            .to_vec(),
    )
    .expect("utf8")
}

const OPENCODE: &str = "opencode-go/deepseek-v4.1-flash";
const ANTIGRAVITY: &str = "gemini-4-carbon";

fn listed_names(tools: &[Value]) -> Vec<String> {
    let mut names: Vec<String> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect();
    names.sort_unstable();
    names
}

/// OpenCode cannot defer MCP tools, so it starts with the upfront list and `chariox.tools.find`
/// (`agent_upfront_tools.json`); asking for a tool lists it, with the standard list_changed first.
#[tokio::test]
async fn opencode_starts_lean_and_a_found_tool_is_listed_in_the_same_session() {
    let token = "opencode-lean-token";
    let router = provider_router("opencode", OPENCODE, false, token);
    let (_, start) = listing(&router, token).await;
    let mut core = super::super::tool_loading::upfront_names("opencode", "agent").to_vec();
    core.sort_unstable();
    assert_eq!(listed_names(&start), core);
    let full = full_authoritative_tools(&router, token).await;
    let bytes = |tools: &[Value]| tools.iter().map(model_visible_bytes).sum::<usize>();
    eprintln!(
        "STARTUP opencode lean json_bytes={} (full {})",
        bytes(&start),
        bytes(&full)
    );
    assert!(
        bytes(&start) * 10 < bytes(&full),
        "{} of {}",
        bytes(&start),
        bytes(&full)
    );

    let found = call_text(
        &router,
        token,
        "chariox.tools.find",
        serde_json::json!({"names": ["chariox.vault.use_env"]}),
    )
    .await;
    assert!(
        found
            .find("notifications/tools/list_changed")
            .expect("list_changed")
            < found.find("loaded").expect("result"),
        "{found}"
    );
    assert!(found.contains("chariox.vault.use_env"), "{found}");
    let (_, after) = listing(&router, token).await;
    let mut expected = core.clone();
    expected.push("chariox.vault.use_env".into());
    expected.sort_unstable();
    assert_eq!(listed_names(&after), expected);

    let by_topic = call_text(
        &router,
        token,
        "chariox.tools.find",
        serde_json::json!({"query": "browser"}),
    )
    .await;
    assert!(by_topic.contains("loaded"), "{by_topic}");

    let other = "opencode-lean-token-two";
    let second = provider_router("opencode", OPENCODE, false, other);
    let (_, again) = listing(&second, other).await;
    assert_eq!(
        listed_names(&again),
        core,
        "a second session starts lean again"
    );
}

#[tokio::test]
async fn an_opencode_worker_starts_with_its_inbox_tools_and_find() {
    let token = "opencode-lean-worker-token";
    let router = provider_router("opencode", OPENCODE, true, token);
    let (_, start) = listing(&router, token).await;
    let mut core = super::super::tool_loading::upfront_names("opencode", "sub_agent").to_vec();
    core.sort_unstable();
    assert_eq!(listed_names(&start), core);
}

#[tokio::test]
async fn every_listed_mcp_tool_schema_satisfies_strict_provider_rules() {
    let router = provider_router("claude", "sonnet", false, TOKEN);
    let tools = full_authoritative_tools(&router, TOKEN).await;
    assert!(!tools.is_empty());
    let mut failures = Vec::new();
    for tool in &tools {
        let name = tool["name"].as_str().unwrap_or("<missing-name>");
        if let Err(error) = crate::transport::runtime_tools::validate_provider_tool_input_schema(
            name,
            &tool["inputSchema"],
        ) {
            failures.push(error);
        }
    }
    assert!(
        failures.is_empty(),
        "MCP tools/list emitted schemas rejected by strict providers:\n{}",
        failures.join("\n")
    );
}

#[tokio::test]
async fn antigravity_starts_lean_and_a_found_tool_is_listed_in_the_same_session() {
    let token = "antigravity-lean-token";
    let router = provider_router("antigravity", ANTIGRAVITY, false, token);
    let (_, start) = listing(&router, token).await;
    let mut core: Vec<String> = super::super::tool_loading::upfront_names("antigravity", "agent")
        .iter()
        .map(|name| name.replace('.', "_"))
        .collect();
    core.sort_unstable();
    assert_eq!(listed_names(&start), core);
    let full = full_authoritative_tools(&router, token).await;
    let bytes = |tools: &[Value]| tools.iter().map(model_visible_bytes).sum::<usize>();
    assert!(
        bytes(&start) * 10 < bytes(&full),
        "{} of {}",
        bytes(&start),
        bytes(&full)
    );

    // Calling `chariox_tools_find` by Antigravity wire name works with underscore
    // and `mcp_chariox_`-prefixed names, and newly loaded tools are wire-encoded too.
    let found = call_text(
        &router,
        token,
        "chariox_tools_find",
        serde_json::json!({
            "names": ["chariox_vault_use_env", "mcp_chariox_chariox_request_popup"]
        }),
    )
    .await;
    assert!(
        found
            .find("notifications/tools/list_changed")
            .expect("list_changed")
            < found.find("loaded").expect("result"),
        "{found}"
    );
    assert!(found.contains("chariox.vault.use_env"), "{found}");
    assert!(found.contains("chariox.request_popup"), "{found}");
    let (_, after) = listing(&router, token).await;
    let mut expected = core.clone();
    expected.push("chariox_vault_use_env".into());
    expected.push("chariox_request_popup".into());
    expected.sort_unstable();
    assert_eq!(listed_names(&after), expected);

    let other = "antigravity-lean-token-two";
    let second = provider_router("antigravity", ANTIGRAVITY, false, other);
    let (_, again) = listing(&second, other).await;
    assert_eq!(
        listed_names(&again),
        core,
        "a second Antigravity session starts lean again"
    );
}

#[tokio::test]
async fn an_antigravity_worker_starts_with_its_inbox_tools_and_find() {
    let token = "antigravity-lean-worker-token";
    let router = provider_router("antigravity", ANTIGRAVITY, true, token);
    let (_, start) = listing(&router, token).await;
    let mut core: Vec<String> =
        super::super::tool_loading::upfront_names("antigravity", "sub_agent")
            .iter()
            .map(|name| name.replace('.', "_"))
            .collect();
    core.sort_unstable();
    assert_eq!(listed_names(&start), core);
}

// Row 1050: agy keeps its active-turn toolbox fixed until the next turn even after
// notifications/tools/list_changed + tools/list, so chariox_tools_find returns the
// loaded tool's input_schema and supports same-turn invocation via call:{name,arguments}.
#[tokio::test]
async fn antigravity_tools_find_returns_schema_and_calls_found_tool_in_same_turn() {
    let token = "antigravity-same-turn-call-token";
    let router = provider_router("antigravity", ANTIGRAVITY, false, token);
    let (_, start) = listing(&router, token).await;
    assert!(
        start
            .iter()
            .all(|tool| tool["name"] != "chariox_list_session_agents"),
        "list_session_agents should not be listed upfront"
    );

    // 1. Discover chariox_list_session_agents via chariox_tools_find.
    let found = call_text(
        &router,
        token,
        "chariox_tools_find",
        serde_json::json!({"names": ["chariox_list_session_agents"]}),
    )
    .await;
    assert!(
        found.contains("notifications/tools/list_changed"),
        "discovery must still emit list_changed for the next turn: {found}"
    );
    assert!(
        found.contains("input_schema") && found.contains("call_in_this_turn"),
        "discovery result must include input_schema and same-turn call guidance: {found}"
    );

    // 2. Call the loaded tool immediately in the same turn through chariox_tools_find(call: ...).
    let called = rpc(
        &router,
        token,
        "tools/call",
        serde_json::json!({
            "name": "chariox_tools_find",
            "arguments": {
                "call": {
                    "name": "mcp_chariox_chariox_list_session_agents",
                    "arguments": {}
                }
            }
        }),
    )
    .await;
    assert!(called["error"].is_null(), "{called}");
    assert_eq!(called["result"]["isError"], false, "{called}");
    let agents = called["result"]["structuredContent"]["agents"]
        .as_array()
        .expect("list_session_agents should return agents array");
    assert_eq!(agents.len(), 1, "{called}");
    assert_eq!(
        agents[0]["id"], called["result"]["structuredContent"]["focused_agent_id"],
        "{called}"
    );
    assert_eq!(agents[0]["alias"], "agent-1", "{called}");

    // 3. Direct same-turn call on an unloaded tool executes it AND emits list_changed + loads it.
    let direct_call = call_text(
        &router,
        token,
        "chariox_tools_find",
        serde_json::json!({
            "call": {
                "name": "chariox_whats_new",
                "arguments": {}
            }
        }),
    )
    .await;
    assert!(
        direct_call.contains("notifications/tools/list_changed"),
        "calling an unloaded tool via call must also emit list_changed: {direct_call}"
    );
    let (_, after) = listing(&router, token).await;
    assert!(
        listed_names(&after).contains(&"chariox_whats_new".to_owned()),
        "tool called via chariox_tools_find(call) must be listed for direct calling next turn"
    );

    // 4. Unauthorized / unknown / recursive calls are rejected cleanly without polluting tools/list.
    let recursive = rpc(
        &router,
        token,
        "tools/call",
        serde_json::json!({
            "name": "chariox_tools_find",
            "arguments": {"call": {"name": "chariox_tools_find", "arguments": {}}}
        }),
    )
    .await;
    assert_eq!(recursive["error"]["code"], -32602, "{recursive}");

    let unknown = rpc(
        &router,
        token,
        "tools/call",
        serde_json::json!({
            "name": "chariox_tools_find",
            "arguments": {"call": {"name": "chariox_nonexistent_tool", "arguments": {}}}
        }),
    )
    .await;
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    let (_, after_err) = listing(&router, token).await;
    assert!(
        !listed_names(&after_err).contains(&"chariox_nonexistent_tool".to_owned()),
        "rejected tool must never be added to tools/list"
    );
}
