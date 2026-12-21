// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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

/// Rows 1142–1143: Voice/Dictation settings and Slices are the `voice` and `slices` room commands,
/// so no provider's catalog lists a tool for them.
#[tokio::test]
async fn voice_and_slices_commands_add_no_tool_to_any_provider_catalog() {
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
                ["chariox.voice.settings", "chariox.slices"]
                    .iter()
                    .any(|tool| name == tool || *name == tool.replace('.', "_"))
            })
            .collect();
        assert!(listed.is_empty(), "{provider}: {listed:?}");
    }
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
                initialize["result"]["instructions"]
                    .as_str()
                    .map_or(0, str::len),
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

#[tokio::test]
async fn row1256_wait_and_sub_agent_tools_stay_out_of_initial_catalog_and_load_on_demand() {
    // 1. Fresh Claude and Codex rooms omit both row-1256 tools from the initial catalog.
    let claude_token = "row1256-claude-token";
    let claude_router = provider_router("claude", "sonnet", false, claude_token);
    let (_, claude_initial) = listing(&claude_router, claude_token).await;
    let claude_names = listed_names(&claude_initial);
    assert!(
        !claude_names.contains(&"chariox.events.cancel_wait".to_owned()),
        "fresh Claude room must not pay initial catalog budget for chariox.events.cancel_wait"
    );
    assert!(
        !claude_names.contains(&"chariox.agents.hide_sub_agents".to_owned()),
        "fresh Claude room must not pay initial catalog budget for chariox.agents.hide_sub_agents"
    );

    let (_, codex_initial) = provider_catalog("codex", "gpt-6.2-sol", false).await;
    let codex_names = listed_names(&codex_initial);
    assert!(
        !codex_names.contains(&"chariox.events.cancel_wait".to_owned()),
        "fresh Codex room must not pay initial catalog budget for chariox.events.cancel_wait"
    );
    assert!(
        !codex_names.contains(&"chariox.agents.hide_sub_agents".to_owned()),
        "fresh Codex room must not pay initial catalog budget for chariox.agents.hide_sub_agents"
    );

    // 2. Lean providers can still discover and load both tools on demand via chariox.tools.find.
    let opencode_token = "row1256-opencode-token";
    let opencode_router = provider_router("opencode", OPENCODE, false, opencode_token);
    let (_, opencode_initial) = listing(&opencode_router, opencode_token).await;
    let opencode_initial_names = listed_names(&opencode_initial);
    assert!(
        !opencode_initial_names.contains(&"chariox.events.cancel_wait".to_owned())
            && !opencode_initial_names.contains(&"chariox.agents.hide_sub_agents".to_owned()),
        "lean provider initial listing must not include row-1256 on-demand tools: {opencode_initial_names:?}"
    );
    let found = call_text(
        &opencode_router,
        opencode_token,
        "chariox.tools.find",
        serde_json::json!({
            "names": ["chariox.events.cancel_wait", "chariox.agents.hide_sub_agents"]
        }),
    )
    .await;
    assert!(
        found.contains("notifications/tools/list_changed"),
        "loading on-demand row-1256 tools via find must notify list_changed: {found}"
    );
    let (_, opencode_after) = listing(&opencode_router, opencode_token).await;
    let opencode_names = listed_names(&opencode_after);
    assert!(
        opencode_names.contains(&"chariox.events.cancel_wait".to_owned()),
        "chariox.events.cancel_wait should be listed after chariox.tools.find: {opencode_names:?}"
    );
    assert!(
        opencode_names.contains(&"chariox.agents.hide_sub_agents".to_owned()),
        "chariox.agents.hide_sub_agents should be listed after chariox.tools.find: {opencode_names:?}"
    );

    // 3. Spawning a sub-agent in the Room exposes chariox.agents.hide_sub_agents (deferred).
    let run = claude_router
        .runtime_mcp_provider_run(claude_token)
        .expect("claude run should exist");
    let room_id = run.session_id().to_owned();
    let root_agent_id = run.agent_instance_id().expect("root agent id").to_owned();
    let child = claude_router
        .runtime_state()
        .spawn_agent_for_test(crate::agent::CreateAgentRequest::new(&room_id, "claude"))
        .expect("sub-agent should spawn");
    claude_router
        .runtime_state()
        .set_agent_parent(
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            crate::local::SetAgentParentRequest {
                session_id: room_id.clone(),
                agent_id: child.id().to_owned(),
                parent_agent_id: Some(root_agent_id.clone()),
            },
        )
        .await
        .expect("sub-agent parent should be set");
    let (_, after_sub_agent) = listing(&claude_router, claude_token).await;
    let hide_spec = after_sub_agent
        .iter()
        .find(|tool| tool["name"] == "chariox.agents.hide_sub_agents")
        .expect("chariox.agents.hide_sub_agents should appear once a sub-agent exists");
    assert!(
        !always_load(hide_spec),
        "chariox.agents.hide_sub_agents must remain deferred"
    );

    // 4. Arming a live wait/wake in the Room exposes chariox.events.cancel_wait (deferred).
    let runtime = claude_router.runtime_state();
    let store = runtime.durable_state_store();
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: "local".into(),
            room: room_id.clone(),
            agent: root_agent_id.clone(),
            prompt: "row1256-wait-work".into(),
            run: Some(run.id().into()),
            now,
        })
        .expect("task should begin");
    let wake: crate::durable_state::agent_lifecycle::AgentWake =
        serde_json::from_value(serde_json::json!({
            "id": "row1256-timer-1",
            "task_id": "row1256-wait-work",
            "room_id": room_id,
            "agent_id": root_agent_id,
            "registration_id": "completion-row1256-timer-1",
            "kind": "timer",
            "label": "row1256 wait check",
            "detail": { "declared": true },
            "state": "scheduled",
            "created_at_ms": now,
            "verified_at_ms": null,
            "next_due_ms": now + 60_000,
            "interval_ms": null,
            "command": [],
            "match_text": null,
            "matched_at_ms": null,
            "pid": null,
            "exit_code": null,
            "fire_count": 0,
            "missed_fires": 0,
            "last_fired_at_ms": null,
            "last_sequence": null,
            "last_delivery": null,
            "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null,
            "alerted_sequence": null
        }))
        .expect("wake json should parse");
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::CreateWake {
                task: "row1256-wait-work".into(),
                prompt: "row1256-wait-work".into(),
                wake,
            },
        )
        .expect("wake should be created");
    let (_, after_wait) = listing(&claude_router, claude_token).await;
    let cancel_spec = after_wait
        .iter()
        .find(|tool| tool["name"] == "chariox.events.cancel_wait")
        .expect("chariox.events.cancel_wait should appear once a live wait/wake exists");
    assert!(
        !always_load(cancel_spec),
        "chariox.events.cancel_wait must remain deferred"
    );
}

#[tokio::test]
async fn row1256_codex_mid_session_sub_agent_and_wait_arm_one_sticky_catalog_reload() {
    let codex_token = "row1256-codex-mid-session";
    let codex_router = provider_router("codex", "gpt-5.4", false, codex_token);

    let (_, initial) = listing(&codex_router, codex_token).await;
    let initial_names = listed_names(&initial);
    assert!(
        !initial_names.contains(&"chariox.tools.find".to_owned()),
        "Codex does not use lean tools.find"
    );
    assert!(
        !initial_names.contains(&"chariox.agents.hide_sub_agents".to_owned()),
        "Codex initial catalog must omit chariox.agents.hide_sub_agents"
    );
    assert!(
        !initial_names.contains(&"chariox.events.cancel_wait".to_owned()),
        "Codex initial catalog must omit chariox.events.cancel_wait"
    );

    let monitor = super::super::catalog::CatalogMonitor::new();
    assert_eq!(
        monitor.refresh(&codex_router),
        0,
        "initial seed records baseline without arming a reload"
    );

    let run = codex_router
        .runtime_mcp_provider_run(codex_token)
        .expect("codex run should exist");
    let room_id = run.session_id().to_owned();
    let root_agent_id = run.agent_instance_id().expect("root agent id").to_owned();

    // 1. Mid-session sub-agent spawn arms ONE catalog reload for Codex and sticks.
    let child = codex_router
        .runtime_state()
        .spawn_agent_for_test(crate::agent::CreateAgentRequest::new(&room_id, "codex"))
        .expect("sub-agent should spawn");
    codex_router
        .runtime_state()
        .set_agent_parent(
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            crate::local::SetAgentParentRequest {
                session_id: room_id.clone(),
                agent_id: child.id().to_owned(),
                parent_agent_id: Some(root_agent_id.clone()),
            },
        )
        .await
        .expect("sub-agent parent should be set");
    assert_eq!(
        monitor.refresh(&codex_router),
        1,
        "first mid-session sub-agent must arm a Codex catalog reload"
    );
    let (_, after_sub_agent) = listing(&codex_router, codex_token).await;
    assert!(
        listed_names(&after_sub_agent).contains(&"chariox.agents.hide_sub_agents".to_owned()),
        "Codex catalog must list chariox.agents.hide_sub_agents after sub-agent spawn"
    );
    assert_eq!(
        monitor.refresh(&codex_router),
        0,
        "sticky hide_sub_agents must not re-arm reloads"
    );

    // 2. Mid-session live wait/wake arms ONE catalog reload for Codex and stays sticky after wait ends.
    let runtime = codex_router.runtime_state();
    let store = runtime.durable_state_store();
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: room_id.clone(),
            agent: root_agent_id.clone(),
            prompt: "row1256-codex-wait-work".into(),
            run: Some(run.id().into()),
            now,
        })
        .expect("task should begin");
    let wake: crate::durable_state::agent_lifecycle::AgentWake =
        serde_json::from_value(serde_json::json!({
            "id": "row1256-codex-timer-1",
            "task_id": "row1256-codex-wait-work",
            "room_id": room_id,
            "agent_id": root_agent_id,
            "registration_id": "completion-row1256-codex-timer-1",
            "kind": "timer",
            "label": "row1256 codex wait",
            "detail": { "declared": true },
            "state": "scheduled",
            "created_at_ms": now,
            "verified_at_ms": null,
            "next_due_ms": now + 60_000,
            "interval_ms": null,
            "command": [],
            "match_text": null,
            "matched_at_ms": null,
            "pid": null,
            "exit_code": null,
            "fire_count": 0,
            "missed_fires": 0,
            "last_fired_at_ms": null,
            "last_sequence": null,
            "last_delivery": null,
            "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null,
            "alerted_sequence": null
        }))
        .expect("wake json should parse");
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::CreateWake {
                task: "row1256-codex-wait-work".into(),
                prompt: "row1256-codex-wait-work".into(),
                wake,
            },
        )
        .expect("wake should be created");
    assert_eq!(
        monitor.refresh(&codex_router),
        1,
        "first mid-session wait must arm a Codex catalog reload"
    );
    let (_, after_wait) = listing(&codex_router, codex_token).await;
    assert!(
        listed_names(&after_wait).contains(&"chariox.events.cancel_wait".to_owned()),
        "Codex catalog must list chariox.events.cancel_wait after wait is armed"
    );

    // 3. Ending the wait keeps cancel_wait sticky for this run with zero reload churn.
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::CancelOwnerWake {
                id: "row1256-codex-timer-1".into(),
                room: room_id.clone(),
                owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            },
        )
        .expect("wake should cancel");
    assert!(
        store
            .agent_live_wakes(&room_id)
            .expect("live wakes read")
            .is_empty(),
        "live wakes should be empty after cancellation"
    );
    assert_eq!(
        monitor.refresh(&codex_router),
        0,
        "ending a wait must not flap the catalog or re-arm reloads"
    );
    let (_, after_cancel) = listing(&codex_router, codex_token).await;
    assert!(
        listed_names(&after_cancel).contains(&"chariox.events.cancel_wait".to_owned()),
        "chariox.events.cancel_wait stays sticky until the run ends"
    );
}

/// One Room with one running agent per `(adapter, provider, model)` launch, as real
/// launches name them; returns the router and each run's runtime MCP token.
fn mixed_provider_room_router(
    launches: &[(&str, &str, &str)],
) -> (Arc<CommandRouter>, Vec<String>) {
    let root = std::env::temp_dir().join(format!(
        "chariox-tool-loading-room-{}-{}",
        std::process::id(),
        rand::random::<u64>()
    ));
    std::fs::create_dir_all(&root).expect("test root should be created");
    let mut config = DaemonConfig::for_tests();
    config.room_agent_tools = true;
    let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
    let (session, first_agent) = crate::app::KernelSessionService::new(&mut app)
        .create_session(CreateSessionRequest::new(
            root.to_string_lossy(),
            root.to_string_lossy(),
        ))
        .expect("session should be created");
    let mut tokens = Vec::new();
    for (index, &(adapter, provider, model)) in launches.iter().enumerate() {
        let agent_id = if index == 0 {
            first_agent.id().to_owned()
        } else {
            app.spawn_agent(crate::agent::CreateAgentRequest::new(session.id(), adapter))
                .expect("agent should spawn")
                .id()
                .to_owned()
        };
        let token = format!("row1256-room-{provider}");
        let request = crate::provider::LaunchProviderRequest::new(
            session.id(),
            adapter,
            provider,
            "default",
            model,
        )
        .with_agent_id(&agent_id)
        .with_client_interface(crate::provider::ProviderClientInterface::Chariox)
        .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
            "http://127.0.0.1:1/mcp",
            &token,
        ));
        insert_run_for_request(&mut app, &format!("provider-run-room-{provider}"), &request);
        tokens.push(token);
    }
    let router = Arc::new(CommandRouter::with_interactive_capacity(
        Arc::new(Mutex::new(app)),
        8,
    ));
    (router, tokens)
}

#[tokio::test]
async fn row1256_room_wait_and_sub_agent_arm_a_reload_only_for_the_codex_run() {
    let (router, tokens) = mixed_provider_room_router(&[
        ("codex", "codex", "gpt-5.4"),
        ("claude", "claude-headless", "claude-sonnet-5-5"),
        ("claude", "claude-p", "claude-sonnet-5-5"),
        ("opencode", "opencode", "opencode/glm-5.3-flash"),
        ("antigravity", "antigravity", "gemini-3-pro"),
    ]);
    let monitor = super::super::catalog::CatalogMonitor::new();
    assert_eq!(
        monitor.refresh(&router),
        0,
        "the first refresh records the baseline"
    );

    let codex = router
        .runtime_mcp_provider_run(&tokens[0])
        .expect("codex run should exist");
    let room_id = codex.session_id().to_owned();
    let root_agent_id = codex.agent_instance_id().expect("root agent id").to_owned();

    // A sub-agent appears in the Room.
    let child = router
        .runtime_state()
        .spawn_agent_for_test(crate::agent::CreateAgentRequest::new(&room_id, "codex"))
        .expect("sub-agent should spawn");
    router
        .runtime_state()
        .set_agent_parent(
            crate::session::DEFAULT_LOCAL_USER_ID,
            None,
            crate::local::SetAgentParentRequest {
                session_id: room_id.clone(),
                agent_id: child.id().to_owned(),
                parent_agent_id: Some(root_agent_id.clone()),
            },
        )
        .await
        .expect("sub-agent parent should be set");
    assert_eq!(
        monitor.refresh(&router),
        1,
        "a sub-agent arms a reload only for the Codex run"
    );

    // A wait starts in the Room.
    let runtime = router.runtime_state();
    let store = runtime.durable_state_store();
    let now = crate::session::unix_epoch_ms();
    store
        .agent_lifecycle(crate::durable_state::agent_lifecycle::Operation::Begin {
            owner: crate::session::DEFAULT_LOCAL_USER_ID.into(),
            room: room_id.clone(),
            agent: root_agent_id.clone(),
            prompt: "row1256-room-wait-work".into(),
            run: Some(codex.id().into()),
            now,
        })
        .expect("task should begin");
    let wake: crate::durable_state::agent_lifecycle::AgentWake =
        serde_json::from_value(serde_json::json!({
            "id": "row1256-room-timer",
            "task_id": "row1256-room-wait-work",
            "room_id": room_id,
            "agent_id": root_agent_id,
            "registration_id": "completion-row1256-room-timer",
            "kind": "timer",
            "label": "row1256 room wait",
            "detail": { "declared": true },
            "state": "scheduled",
            "created_at_ms": now,
            "verified_at_ms": null,
            "next_due_ms": now + 60_000,
            "interval_ms": null,
            "command": [],
            "match_text": null,
            "matched_at_ms": null,
            "pid": null,
            "exit_code": null,
            "fire_count": 0,
            "missed_fires": 0,
            "last_fired_at_ms": null,
            "last_sequence": null,
            "last_delivery": null,
            "last_delivered_at_ms": null,
            "last_acknowledged_at_ms": null,
            "alerted_sequence": null
        }))
        .expect("wake json should parse");
    store
        .agent_lifecycle(
            crate::durable_state::agent_lifecycle::Operation::CreateWake {
                task: "row1256-room-wait-work".into(),
                prompt: "row1256-room-wait-work".into(),
                wake,
            },
        )
        .expect("wake should be created");
    assert_eq!(
        monitor.refresh(&router),
        1,
        "a wait arms a reload only for the Codex run"
    );
}
