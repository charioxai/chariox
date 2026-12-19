use super::permission_prompt::{insert_run_for_request, rpc};
use super::*;

const TOKEN: &str = "claude-print-tool-loading-token";
const BUDGET: &str = include_str!("../../../../agent_context_budget.json");

/// The one list of upfront tools (`agent_upfront_tools.json`): what a Claude agent must have in
/// context before its first call, and what an agent another agent started has; every other
/// runtime tool is found through Claude Code's tool search.
fn core_tools(role: &str) -> Vec<String> {
    super::super::tool_loading::upfront_names("claude", role).to_vec()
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

fn provider_router(
    provider: &str,
    model: &str,
    sub_agent: bool,
    token: &str,
) -> Arc<CommandRouter> {
    let root = std::env::temp_dir().join(format!(
        "chariox-tool-loading-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&root).expect("test root should be created");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new(root.to_string_lossy(), root.to_string_lossy())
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
    Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        8,
    ))
}

#[tokio::test]
async fn claude_run_loads_its_core_tools_upfront_and_finds_the_rest_on_demand() {
    let (initialize, tools) = claude_catalog(false).await;
    let mut upfront: Vec<&str> = tools
        .iter()
        .filter(|tool| always_load(tool))
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    upfront.sort_unstable();
    assert_eq!(upfront, core_tools("agent"));

    let names: Vec<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for name in &names {
        assert!(
            name.starts_with("chariox.") || !names.contains(&format!("chariox.{name}").as_str()),
            "{name} is listed next to its canonical twin"
        );
    }

    let instructions = initialize["result"]["instructions"]
        .as_str()
        .expect("the server must say that more tools exist and how to load them");
    assert!(instructions.contains("ToolSearch"), "{instructions}");
    assert!(instructions.len() <= 1_000, "{} bytes", instructions.len());
}

#[tokio::test]
async fn a_sub_agent_loads_only_its_inbox_tools_and_finds_the_rest_on_demand() {
    let (initialize, tools) = claude_catalog(true).await;
    let mut upfront: Vec<&str> = tools
        .iter()
        .filter(|tool| always_load(tool))
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    upfront.sort_unstable();
    assert_eq!(upfront, core_tools("sub_agent"));

    let (_, agent_tools) = claude_catalog(false).await;
    assert_eq!(
        tools.len(),
        agent_tools.len(),
        "a sub-agent keeps every tool; they load when it asks"
    );
    let instructions = initialize["result"]["instructions"]
        .as_str()
        .expect("a sub-agent is told how to load the other tools");
    assert!(instructions.contains("ToolSearch"), "{instructions}");
    assert!(
        instructions.contains("chariox.send_agent_message"),
        "{instructions}"
    );
    assert!(instructions.len() <= 1_000, "{} bytes", instructions.len());
    assert!(
        !instructions.contains("grouped by purpose"),
        "a worker is told about its own tools, not the whole catalog: {instructions}"
    );
    let vault_generate = tools
        .iter()
        .find(|tool| tool["name"] == "chariox.vault.generate")
        .expect("a tool the worker note does not name is still listed for ToolSearch");
    assert!(!always_load(vault_generate));
}

/// Row 1248: a voice conversation adds nothing to an agent's catalog. Ending one comes with the
/// talk card (waiting for its decision) as one on-demand tool, inside the committed budget.
#[tokio::test]
async fn voice_conversations_add_no_tool_to_the_agent_catalog() {
    for (provider, model) in [("claude", "sonnet"), ("codex", "gpt-6.2-sol")] {
        let (_, tools) = provider_catalog(provider, model, false).await;
        let voice: Vec<String> = listed_names(&tools)
            .into_iter()
            .filter(|name| name.starts_with("chariox.voice"))
            .collect();
        assert!(voice.is_empty(), "{provider}: {voice:?}");
    }
}

/// Rows 1139–1141: the Files, Notifications and Machines buttons are room commands found through
/// chariox.commands.docs, so no provider's catalog lists them.
#[tokio::test]
async fn service_commands_add_no_tool_to_any_provider_catalog() {
    for (provider, model) in [
        ("claude", "sonnet"),
        ("codex", "gpt-6.2-sol"),
        ("opencode", OPENCODE),
        ("antigravity", ANTIGRAVITY),
    ] {
        let (_, tools) = provider_catalog(provider, model, false).await;
        let listed: Vec<String> = listed_names(&tools)
            .into_iter()
            .filter(|name| {
                [
                    "chariox.files.manage",
                    "chariox.notifications",
                    "chariox.machines.manage",
                ]
                .iter()
                .any(|tool| name == tool || *name == tool.replace('.', "_"))
            })
            .collect();
        assert!(listed.is_empty(), "{provider}: {listed:?}");
    }
}

/// Row 1157: Camera is an on-demand room command found through `chariox.commands.docs`,
/// so no provider's MCP catalog lists a `chariox.device.camera` tool.
#[tokio::test]
async fn camera_room_command_adds_no_tool_to_any_provider_catalog() {
    for (provider, model) in [
        ("claude", "sonnet"),
        ("codex", "gpt-6.2-sol"),
        ("opencode", OPENCODE),
        ("antigravity", ANTIGRAVITY),
    ] {
        let (_, tools) = provider_catalog(provider, model, false).await;
        let listed: Vec<String> = listed_names(&tools)
            .into_iter()
            .filter(|name| name == "chariox.device.camera" || name == "chariox_device_camera")
            .collect();
        assert!(listed.is_empty(), "{provider}: {listed:?}");
    }
    let docs = crate::runtime::metaagent_command_registry::list_commands(
        crate::transport::runtime_tools::MetaCommandListArgs {
            tag: Some("camera".into()),
            ..Default::default()
        },
    );
    assert!(
        docs.iter().any(|doc| doc["name"] == "camera"),
        "camera must be discoverable via chariox.commands.docs"
    );
    let tokens: Vec<String> = ["camera", "status"].into_iter().map(Into::into).collect();
    assert!(
        crate::runtime::room_tool_admission::command(&tokens).is_ok(),
        "camera room command must be admitted on the regular room surface"
    );
}

/// Row 1064: `vault uses` is an on-demand room command found through `chariox.commands.docs`,
/// so no provider catalog lists `chariox.vault.uses` and Claude/Codex counts and JSON bytes stay
/// within the committed context budget.
#[tokio::test]
async fn vault_uses_room_command_adds_no_tool_to_any_provider_catalog() {
    for (provider, model) in [
        ("claude", "sonnet"),
        ("codex", "gpt-6.2-sol"),
        ("opencode", OPENCODE),
        ("antigravity", ANTIGRAVITY),
    ] {
        let (_, tools) = provider_catalog(provider, model, false).await;
        let listed: Vec<String> = listed_names(&tools)
            .into_iter()
            .filter(|name| name == "chariox.vault.uses" || name == "chariox_vault_uses")
            .collect();
        assert!(listed.is_empty(), "{provider}: {listed:?}");
    }
    let budget: Value = serde_json::from_str(BUDGET).expect("valid agent_context_budget.json");
    let (_, claude_tools) = claude_catalog(false).await;
    let (_, codex_tools) = provider_catalog("codex", "gpt-6.2-sol", false).await;
    let bytes = |tools: &[Value]| tools.iter().map(model_visible_bytes).sum::<usize>();
    assert!(
        claude_tools.len() <= budget["claude_tools_listed"].as_u64().unwrap() as usize,
        "claude_tools_listed {} exceeds budget",
        claude_tools.len()
    );
    assert!(
        bytes(&claude_tools) <= budget["claude_tools_list_json_bytes"].as_u64().unwrap() as usize,
        "claude_tools_list_json_bytes {} exceeds budget",
        bytes(&claude_tools)
    );
    assert!(
        codex_tools.len() <= budget["codex_tools_listed"].as_u64().unwrap() as usize,
        "codex_tools_listed {} exceeds budget",
        codex_tools.len()
    );
    assert!(
        bytes(&codex_tools) <= budget["codex_tools_list_json_bytes"].as_u64().unwrap() as usize,
        "codex_tools_list_json_bytes {} exceeds budget",
        bytes(&codex_tools)
    );
}

/// Budget for what a Claude agent's context pays for the runtime catalog. A
/// change that grows it must raise the committed number with its reason.
#[tokio::test]
async fn claude_runtime_catalog_matches_the_committed_context_budget() {
    let (initialize, tools) = claude_catalog(false).await;
    let (worker_initialize, worker_tools) = claude_catalog(true).await;
    let core: Vec<&Value> = tools.iter().filter(|tool| always_load(tool)).collect();
    let worker_core: Vec<&Value> = worker_tools
        .iter()
        .filter(|tool| always_load(tool))
        .collect();
    let (_, codex_tools) = provider_catalog("codex", "gpt-6.2-sol", false).await;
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
        "opencode_tools_listed": opencode_tools.len(),
        "opencode_tools_list_json_bytes": bytes(&opencode_tools),
        "opencode_worker_tools_listed": opencode_worker_tools.len(),
        "opencode_worker_tools_list_json_bytes": bytes(&opencode_worker_tools),
        "claude_tools_listed": tools.len(),
        "claude_tools_list_json_bytes": tools.iter().map(model_visible_bytes).sum::<usize>(),
        "claude_core_tools": core.len(),
        "claude_core_json_bytes": core.iter().map(|tool| model_visible_bytes(tool)).sum::<usize>(),
        "claude_worker_core_tools": worker_core.len(),
        "claude_worker_core_json_bytes": worker_core
            .iter()
            .map(|tool| model_visible_bytes(tool))
            .sum::<usize>(),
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

/// Every provider is told each tool once, by its canonical name: a Codex or OpenCode run lists
/// the tools a Claude run does (Claude alone adds its permission prompt), with no bare twin.
/// The startup size per provider is printed for the record.
#[tokio::test]
async fn every_provider_lists_each_runtime_tool_once_by_its_canonical_name() {
    let names = |tools: &[Value]| -> std::collections::BTreeSet<String> {
        tools
            .iter()
            .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
            .collect()
    };
    let (_, claude) = provider_catalog("claude", "sonnet", false).await;
    let mut expected = names(&claude);
    expected.remove("chariox.permission_prompt");
    for (provider, model) in [("codex", "gpt-6.2-sol")] {
        for sub_agent in [false, true] {
            let (initialize, tools) = provider_catalog(provider, model, sub_agent).await;
            eprintln!(
                "STARTUP {provider} sub_agent={sub_agent} tools={} json_bytes={} instructions_bytes={}",
                tools.len(),
                tools.iter().map(model_visible_bytes).sum::<usize>(),
                initialize["result"]["instructions"].as_str().map_or(0, str::len),
            );
            if !sub_agent {
                let mut sizes: Vec<(usize, &str)> = tools
                    .iter()
                    .map(|tool| {
                        (
                            model_visible_bytes(tool),
                            tool["name"].as_str().unwrap_or(""),
                        )
                    })
                    .collect();
                sizes.sort_unstable_by(|a, b| b.cmp(a));
                for (bytes, name) in sizes {
                    eprintln!("TOOLBYTES {bytes} {name}");
                }
            }
            let listed = names(&tools);
            assert_eq!(
                listed.len(),
                tools.len(),
                "{provider}: a tool is listed twice"
            );
            let twins: Vec<&String> = listed
                .iter()
                .filter(|name| {
                    !name.starts_with("chariox.") && listed.contains(&format!("chariox.{name}"))
                })
                .collect();
            assert!(
                twins.is_empty(),
                "{provider} sub_agent={sub_agent}: {twins:?}"
            );
            assert_eq!(listed, expected, "{provider} sub_agent={sub_agent}");
            assert!(
                tools.iter().all(|tool| !always_load(tool)),
                "{provider} has no deferred loading, so it marks nothing"
            );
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
    let (_, full) = provider_catalog("codex", "gpt-6.2-sol", false).await;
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
    let (_, tools) = claude_catalog(false).await;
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
    let (_, full) = provider_catalog("codex", "gpt-6.2-sol", false).await;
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

/// Row 1144: Archived Rooms is the `archived-rooms` room command, so no provider's catalog lists a
/// tool for it.
#[tokio::test]
async fn archived_rooms_command_adds_no_tool_to_any_provider_catalog() {
    for (provider, model) in [
        ("claude", "sonnet"),
        ("codex", "gpt-6.2-sol"),
        ("opencode", OPENCODE),
        ("antigravity", ANTIGRAVITY),
    ] {
        let (_, tools) = provider_catalog(provider, model, false).await;
        let listed: Vec<String> = listed_names(&tools)
            .into_iter()
            .filter(|name| name == "chariox.rooms.archived" || name == "chariox_rooms_archived")
            .collect();
        assert!(listed.is_empty(), "{provider}: {listed:?}");
    }
}

fn assistant_router(
    provider: &str,
    model: &str,
    token: &str,
) -> (crate::test_support::TestTempDir, Arc<CommandRouter>) {
    let dir = crate::test_support::TestTempDir::new("assistant-tool-loading");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let (session, agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(
            CreateSessionRequest::new(dir.path().to_string_lossy(), dir.path().to_string_lossy())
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
    .with_assistant();
    insert_run_for_request(&mut app, "provider-run-assistant-tool-loading", &request);
    (
        dir,
        Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            8,
        )),
    )
}

/// An Assistant gets its everyday consumer tools (`chariox.ui_invoke`, `chariox.list_extensions`,
/// `chariox.request_extension`, `chariox.load_kernel_browser`) loaded upfront on Claude so "Open
/// Messages" runs without a ToolSearch hop, while Room-agent orchestration and hardware-gated SMS
/// tools stay deferred.
#[tokio::test]
async fn claude_assistant_loads_ui_invoke_and_app_tools_upfront_without_tool_search() {
    let token = "claude-assistant-upfront-token";
    let (_dir, router) = assistant_router("claude", "sonnet", token);
    let (initialize, tools) = listing(&router, token).await;
    let mut upfront: Vec<&str> = tools
        .iter()
        .filter(|tool| always_load(tool))
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    upfront.sort_unstable();

    let listed: std::collections::HashSet<&str> = tools
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    let mut expected: Vec<String> = core_tools("assistant")
        .into_iter()
        .filter(|name| listed.contains(name.as_str()))
        .collect();
    expected.sort_unstable();
    assert_eq!(upfront, expected);
    for required in [
        "chariox.ui_invoke",
        "chariox.list_extensions",
        "chariox.request_extension",
        "chariox.load_kernel_browser",
        "chariox.permission_prompt",
    ] {
        assert!(
            upfront.contains(&required),
            "Claude Assistant must load `{required}` upfront without ToolSearch; got {upfront:?}"
        );
    }
    for room_only in [
        "chariox.agents.run",
        "chariox.events.inbox",
        "chariox.events.ack",
    ] {
        assert!(
            !upfront.contains(&room_only),
            "Claude Assistant should defer Room-agent tool `{room_only}`; got {upfront:?}"
        );
        assert!(
            listed.contains(room_only),
            "deferred tool `{room_only}` must remain discoverable via ToolSearch"
        );
    }

    let instructions = initialize["result"]["instructions"]
        .as_str()
        .expect("Claude Assistant must receive assistant server instructions");
    assert!(instructions.contains("chariox.ui_invoke"), "{instructions}");
    assert!(instructions.contains("ToolSearch"), "{instructions}");
    assert!(
        !instructions.contains("chariox.agents.run"),
        "Assistant server instructions must not advertise Room-agent delegation upfront: {instructions}"
    );
    assert!(instructions.len() <= 1_000, "{} bytes", instructions.len());

    // Invoking `chariox.ui_invoke` directly for "Open Messages" passes MCP dispatch, action lookup
    // (`app.open`), and input schema validation (`{"app": "messages"}`) without any prior
    // ToolSearch round-trip (reaching the `no_active_turn` guard on this promptless fixture).
    let open_messages = call_text(
        &router,
        token,
        "chariox.ui_invoke",
        serde_json::json!({"action": "app.open", "input": {"app": "messages"}}),
    )
    .await;
    assert!(
        open_messages.contains("no_active_turn")
            && !open_messages.contains("invalid_input")
            && !open_messages.contains("unknown_action"),
        "direct chariox.ui_invoke(app.open, messages) should dispatch and validate without ToolSearch: {open_messages}"
    );
}

/// Lean providers (Antigravity and OpenCode) expose the Assistant upfront profile directly in
/// `tools/list` so "Open Messages" runs without a `chariox.tools.find` hop, while staying lean.
#[tokio::test]
async fn antigravity_and_opencode_assistants_start_with_ui_invoke_without_tools_find() {
    let (_, full) = provider_catalog("codex", "gpt-6.2-sol", false).await;
    let bytes = |tools: &[Value]| tools.iter().map(model_visible_bytes).sum::<usize>();

    for (provider, model, wire_underscores) in [
        ("opencode", OPENCODE, false),
        ("antigravity", ANTIGRAVITY, true),
    ] {
        let token = format!("{provider}-assistant-upfront-token");
        let (_dir, router) = assistant_router(provider, model, &token);
        let (_, start) = listing(&router, &token).await;
        let names = listed_names(&start);
        let encode = |name: &str| {
            if wire_underscores {
                name.replace('.', "_")
            } else {
                name.to_owned()
            }
        };
        for required in [
            "chariox.ui_invoke",
            "chariox.list_extensions",
            "chariox.request_extension",
            "chariox.load_kernel_browser",
            "chariox.tools.find",
        ] {
            let expected_name = encode(required);
            assert!(
                names.contains(&expected_name),
                "{provider} Assistant must list `{expected_name}` upfront; got {names:?}"
            );
        }
        for room_only in [
            "chariox.agents.run",
            "chariox.events.inbox",
            "chariox.events.ack",
        ] {
            let excluded_name = encode(room_only);
            assert!(
                !names.contains(&excluded_name),
                "{provider} Assistant must defer Room-agent tool `{excluded_name}`; got {names:?}"
            );
        }
        assert!(
            bytes(&start) * 10 < bytes(&full),
            "{provider} Assistant upfront listing must stay lean: {} of {}",
            bytes(&start),
            bytes(&full)
        );
    }
}

async fn set_user_config(
    router: &CommandRouter,
    path: &str,
    value: &str,
) -> Result<crate::local::LocalDaemonResponse, crate::error::DaemonError> {
    let request = crate::local::LocalDaemonRequest::SetUserConfigValue(
        crate::local::SetUserConfigValueRequest {
            path: path.to_owned(),
            value: value.to_owned(),
        },
    );
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "test-set-user-config",
        None,
        None,
        &request,
    );
    router.dispatch(command, request).await
}

async fn unset_user_config(
    router: &CommandRouter,
    path: &str,
) -> Result<crate::local::LocalDaemonResponse, crate::error::DaemonError> {
    let request = crate::local::LocalDaemonRequest::UnsetUserConfigValue(
        crate::local::UnsetUserConfigValueRequest {
            path: path.to_owned(),
        },
    );
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "test-unset-user-config",
        None,
        None,
        &request,
    );
    router.dispatch(command, request).await
}

#[tokio::test]
async fn user_config_schema_exposes_tool_loading_settings() {
    let (_dir, router) = assistant_router("claude", "sonnet", "schema-tool-loading-token");
    let request = crate::local::LocalDaemonRequest::GetUserConfigSchema(
        crate::local::GetUserConfigSchemaRequest,
    );
    let command = crate::runtime::command::KernelCommand::from_local_request(
        "test-get-user-config-schema",
        None,
        None,
        &request,
    );
    let response = router
        .dispatch(command, request)
        .await
        .expect("schema request should succeed");
    let crate::local::LocalDaemonResponse::UserConfigSchema { entries } = response else {
        panic!("expected UserConfigSchema, got {response:?}");
    };
    let assistant = entries
        .iter()
        .find(|entry| entry.path == "agents.assistant_tool_loading")
        .expect("schema must include agents.assistant_tool_loading");
    assert_eq!(assistant.value_type, "enum");
    assert_eq!(assistant.allowed_values, vec!["upfront", "on_demand"]);
    assert_eq!(assistant.effect, "runtime_config");
    assert_eq!(assistant.status, "live");

    let room = entries
        .iter()
        .find(|entry| entry.path == "agents.room_agent_tool_loading")
        .expect("schema must include agents.room_agent_tool_loading");
    assert_eq!(room.value_type, "enum");
    assert_eq!(room.allowed_values, vec!["on_demand", "upfront"]);
    assert_eq!(room.effect, "runtime_config");
    assert_eq!(room.status, "live");
}

#[tokio::test]
async fn claude_assistant_tool_loading_setting_switches_between_upfront_and_on_demand() {
    let token = "claude-assistant-setting-token";
    let (_dir, router) = assistant_router("claude", "sonnet", token);

    // Invalid value is rejected cleanly.
    let invalid = set_user_config(&router, "agents.assistant_tool_loading", "bogus").await;
    assert!(
        matches!(
            invalid,
            Err(crate::error::DaemonError::InvalidConfig { .. })
        ),
        "invalid assistant_tool_loading value must fail: {invalid:?}"
    );

    // Default is upfront.
    let (_, default_tools) = listing(&router, token).await;
    assert!(
        default_tools
            .iter()
            .any(|tool| tool["name"] == "chariox.ui_invoke" && always_load(tool)),
        "default Assistant mode must load chariox.ui_invoke upfront"
    );

    // Subscribe to catalog invalidation so we verify live notifications/tools/list_changed.
    let run = router
        .runtime_mcp_provider_run(token)
        .expect("assistant run registered");
    let changes = router.runtime_mcp_catalog_changes();
    let _watch = changes.subscribe(run.id()).expect("catalog watch");
    let before_rev = changes.revision(run.id()).expect("initial revision").1;

    // Switch live to on_demand.
    let updated = set_user_config(&router, "agents.assistant_tool_loading", "on_demand")
        .await
        .expect("setting on_demand should succeed");
    let crate::local::LocalDaemonResponse::UserConfigUpdated { effects, .. } = updated else {
        panic!("expected UserConfigUpdated, got {updated:?}");
    };
    assert!(
        effects.iter().any(|effect| effect.kind == "runtime_config"),
        "expected live runtime_config effect, got {effects:?}"
    );
    let after_rev = changes.revision(run.id()).expect("updated revision").1;
    assert!(
        after_rev > before_rev,
        "toggling agents.assistant_tool_loading must invalidate active assistant MCP catalog"
    );

    let (init_on_demand, on_demand_tools) = listing(&router, token).await;
    let upfront_on_demand: Vec<&str> = on_demand_tools
        .iter()
        .filter(|tool| always_load(tool))
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    for deferred in [
        "chariox.ui_invoke",
        "chariox.list_extensions",
        "chariox.request_extension",
        "chariox.load_kernel_browser",
    ] {
        assert!(
            !upfront_on_demand.contains(&deferred),
            "on_demand Claude Assistant must defer `{deferred}`; got upfront {upfront_on_demand:?}"
        );
        assert!(
            on_demand_tools.iter().any(|tool| tool["name"] == deferred),
            "deferred tool `{deferred}` must still remain discoverable via ToolSearch"
        );
    }
    assert!(
        upfront_on_demand.contains(&"chariox.permission_prompt"),
        "permission_prompt must stay upfront even in on_demand mode: {upfront_on_demand:?}"
    );
    let instructions = init_on_demand["result"]["instructions"]
        .as_str()
        .expect("on_demand Claude Assistant must receive instructions");
    assert!(instructions.contains("ToolSearch"), "{instructions}");
    assert!(
        !instructions.contains("already loaded"),
        "on_demand instructions must not claim everyday tools are already loaded: {instructions}"
    );

    // Unsetting reverts live back to upfront.
    unset_user_config(&router, "agents.assistant_tool_loading")
        .await
        .expect("unsetting assistant_tool_loading should succeed");
    let (_, reverted_tools) = listing(&router, token).await;
    assert!(
        reverted_tools
            .iter()
            .any(|tool| tool["name"] == "chariox.ui_invoke" && always_load(tool)),
        "unsetting agents.assistant_tool_loading must revert to upfront"
    );
}

#[tokio::test]
async fn lean_assistant_on_demand_starts_with_only_tools_find_and_loads_ui_invoke_on_demand() {
    let bytes = |tools: &[Value]| tools.iter().map(model_visible_bytes).sum::<usize>();

    for (provider, model, wire_underscores) in [
        ("opencode", OPENCODE, false),
        ("antigravity", ANTIGRAVITY, true),
    ] {
        let token = format!("{provider}-assistant-setting-token");
        let (_dir, router) = assistant_router(provider, model, &token);
        let encode = |name: &str| {
            if wire_underscores {
                name.replace('.', "_")
            } else {
                name.to_owned()
            }
        };

        let (_, upfront_tools) = listing(&router, &token).await;
        let upfront_bytes = bytes(&upfront_tools);
        assert!(listed_names(&upfront_tools).contains(&encode("chariox.ui_invoke")));

        // Switch live to on_demand: initial listing shrinks to ONLY chariox.tools.find.
        set_user_config(&router, "agents.assistant_tool_loading", "on_demand")
            .await
            .expect("setting assistant on_demand should succeed");
        let (_, on_demand_tools) = listing(&router, &token).await;
        let on_demand_names = listed_names(&on_demand_tools);
        assert_eq!(
            on_demand_names,
            vec![encode("chariox.tools.find")],
            "{provider} on_demand Assistant should expose only tools.find initially"
        );
        assert!(
            bytes(&on_demand_tools) < upfront_bytes,
            "{provider} on_demand bytes ({}) must be smaller than upfront bytes ({})",
            bytes(&on_demand_tools),
            upfront_bytes
        );

        // Same-turn discovery + call via chariox.tools.find works cleanly for ui_invoke.
        let find_name = encode("chariox.tools.find");
        let open_messages = call_text(
            &router,
            &token,
            &find_name,
            serde_json::json!({
                "call": {
                    "name": encode("chariox.ui_invoke"),
                    "arguments": {"action": "app.open", "input": {"app": "messages"}}
                }
            }),
        )
        .await;
        assert!(
            open_messages.contains("no_active_turn")
                && !open_messages.contains("invalid_input")
                && !open_messages.contains("unknown_action"),
            "{provider} on_demand chariox.tools.find call to ui_invoke should dispatch cleanly: {open_messages}"
        );

        let (_, after_find) = listing(&router, &token).await;
        assert!(
            listed_names(&after_find).contains(&encode("chariox.ui_invoke")),
            "{provider} ui_invoke should now be loaded in tools/list after tools.find"
        );

        // Switch back to upfront: restores everyday Assistant tools immediately.
        set_user_config(&router, "agents.assistant_tool_loading", "upfront")
            .await
            .expect("setting assistant upfront should succeed");
        let (_, restored) = listing(&router, &token).await;
        assert!(listed_names(&restored).contains(&encode("chariox.list_extensions")));
    }
}

#[tokio::test]
async fn room_agent_tool_loading_setting_switches_between_on_demand_and_upfront() {
    // 1. Claude Room agent: default on_demand -> upfront marks every tool alwaysLoad.
    let claude_token = "claude-room-setting-token";
    let claude_router = provider_router("claude", "sonnet", false, claude_token);
    let invalid = set_user_config(&claude_router, "agents.room_agent_tool_loading", "bogus").await;
    assert!(
        matches!(
            invalid,
            Err(crate::error::DaemonError::InvalidConfig { .. })
        ),
        "invalid room_agent_tool_loading value must fail: {invalid:?}"
    );
    let (_, claude_default) = listing(&claude_router, claude_token).await;
    assert!(
        claude_default.iter().any(|tool| !always_load(tool)),
        "default Claude Room agent must defer non-core tools"
    );

    let run = claude_router
        .runtime_mcp_provider_run(claude_token)
        .expect("room agent run registered");
    let changes = claude_router.runtime_mcp_catalog_changes();
    let _watch = changes.subscribe(run.id()).expect("catalog watch");
    let before_rev = changes.revision(run.id()).expect("initial revision").1;

    set_user_config(&claude_router, "agents.room_agent_tool_loading", "upfront")
        .await
        .expect("setting room_agent_tool_loading=upfront should succeed");
    assert!(
        changes.revision(run.id()).expect("updated revision").1 > before_rev,
        "toggling agents.room_agent_tool_loading must invalidate active Room agent MCP catalog"
    );
    let (claude_upfront_init, claude_upfront) = listing(&claude_router, claude_token).await;
    assert!(
        !claude_upfront.is_empty() && claude_upfront.iter().all(always_load),
        "upfront Claude Room agent must mark every authorized tool alwaysLoad"
    );
    let upfront_instructions = claude_upfront_init["result"]["instructions"]
        .as_str()
        .expect("Claude Room agent upfront instructions should be present");
    assert!(
        upfront_instructions.contains("loaded upfront"),
        "{upfront_instructions}"
    );

    unset_user_config(&claude_router, "agents.room_agent_tool_loading")
        .await
        .expect("unsetting room_agent_tool_loading should succeed");
    let (_, claude_reverted) = listing(&claude_router, claude_token).await;
    assert!(
        claude_reverted.iter().any(|tool| !always_load(tool)),
        "unsetting room_agent_tool_loading must restore on_demand"
    );

    // 2. Lean providers (OpenCode / Antigravity) Room agent: default on_demand -> upfront exposes full catalog without tools.find.
    for (provider, model, wire_underscores) in [
        ("opencode", OPENCODE, false),
        ("antigravity", ANTIGRAVITY, true),
    ] {
        let token = format!("{provider}-room-setting-token");
        let router = provider_router(provider, model, false, &token);
        let find_name = if wire_underscores {
            "chariox_tools_find"
        } else {
            "chariox.tools.find"
        };
        let (_, default_tools) = listing(&router, &token).await;
        let default_names = listed_names(&default_tools);
        assert!(default_names.iter().any(|name| name == find_name));

        set_user_config(&router, "agents.room_agent_tool_loading", "upfront")
            .await
            .expect("setting room_agent_tool_loading=upfront should succeed");
        let (_, upfront_tools) = listing(&router, &token).await;
        let upfront_names = listed_names(&upfront_tools);
        assert!(
            !upfront_names.iter().any(|name| name == find_name),
            "{provider} upfront Room agent should not add tools.find; got {upfront_names:?}"
        );
        assert!(
            upfront_names.len() > default_names.len(),
            "{provider} upfront Room agent catalog ({}) must be larger than on_demand ({})",
            upfront_names.len(),
            default_names.len()
        );

        set_user_config(&router, "agents.room_agent_tool_loading", "on_demand")
            .await
            .expect("setting room_agent_tool_loading=on_demand should succeed");
        let (_, back_to_lean) = listing(&router, &token).await;
        assert!(listed_names(&back_to_lean)
            .iter()
            .any(|name| name == find_name));
    }
}
