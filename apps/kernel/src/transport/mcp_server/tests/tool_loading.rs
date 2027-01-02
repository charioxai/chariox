// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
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
    provider_router_in_turn(provider, model, sub_agent, token, None)
}

/// With `prompt`, the agent is in that turn, as whenever it calls a tool: an idle run whose
/// catalog changes is reloaded, which ends its token.
fn provider_router_in_turn(
    provider: &str,
    model: &str,
    sub_agent: bool,
    token: &str,
    prompt: Option<&str>,
) -> TestRouter {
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
    if let Some(prompt) = prompt {
        let attachment = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "tool-loading",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("client should attach");
        app.prompt_owner_submit_prepared_prompt(
            session.id(),
            crate::session::PromptQueueItem::new(
                "tool-loading-prompt",
                attachment.id(),
                agent.id(),
                prompt,
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .expect("prompt should start");
    }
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

/// Rows 883/908: `ui changes` and `ui batch` are room commands found through
/// chariox.commands.docs/search, so no provider's catalog lists them.
#[tokio::test]
async fn row_883_ui_room_commands_add_no_tool_to_any_provider_catalog() {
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
                ["chariox.ui_changes", "chariox.ui_batch"]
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
pub async fn call_text(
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

/// Row 1583: a lean run lists what `chariox.load_kernel_browser` and `chariox.load_kernel_computer`
/// loaded at once, without a second `chariox.tools.find`; before the loader it lists neither.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_lean_run_lists_and_calls_what_the_browser_and_computer_loaders_loaded() {
    for (provider, model) in [("claude", "sonnet"), ("codex", "gpt-5.4")] {
        let token = format!("{provider}-loader-token");
        let router =
            provider_router_in_turn(provider, model, false, &token, Some("use my browser"));
        let mut listed = listed_names(&listing(&router, &token).await.1);
        for (loader, tool) in [
            ("chariox.load_kernel_computer", "chariox.kernel_computer"),
            ("chariox.load_kernel_browser", "chariox.kernel_browser"),
        ] {
            let catalog = listed_names(&full_authoritative_tools(&router, &token).await);
            for names in [&listed, &catalog] {
                assert!(!names.iter().any(|name| name == tool), "{provider}: {tool}");
            }
            let loaded = call_text(&router, &token, loader, serde_json::json!({})).await;
            assert!(
                loaded
                    .find("notifications/tools/list_changed")
                    .expect("the run is told that its list changed")
                    < loaded.find(tool).expect("result"),
                "{provider}: {loaded}"
            );
            // Everything the loader brought into the catalog is listed, and nothing else.
            let mut expected = listed.clone();
            expected.extend(
                listed_names(&full_authoritative_tools(&router, &token).await)
                    .into_iter()
                    .filter(|name| !catalog.contains(name)),
            );
            expected.sort_unstable();
            listed = listed_names(&listing(&router, &token).await.1);
            assert_eq!(listed, expected, "{provider}: after {loader}");
            assert!(listed.iter().any(|name| name == tool), "{provider}: {tool}");
            // The tool itself answers a direct call: it misses its command, the name is known.
            let called = call_text(&router, &token, tool, serde_json::json!({})).await;
            assert!(
                called.contains("command") && !called.contains("unknown runtime tool"),
                "{provider}: {tool} answered {called}"
            );
        }
        let other = format!("{provider}-loader-token-two");
        let second = provider_router(provider, model, false, &other);
        let mut core = super::super::tool_loading::upfront_names(provider, "agent").to_vec();
        core.sort_unstable();
        assert_eq!(
            listed_names(&listing(&second, &other).await.1),
            core,
            "{provider}: an agent that loaded nothing starts with the upfront list only"
        );
    }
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
    let upfront = listed_names(&tools);
    let expected = core_tools("claude", "assistant");
    assert_eq!(upfront, expected);
    for required in [
        "chariox.ui_invoke",
        "chariox.list_extensions",
        "chariox.request_extension",
        "chariox.load_kernel_browser",
        "chariox.permission_prompt",
        "chariox.tools.find",
    ] {
        assert!(
            upfront.iter().any(|name| name == required),
            "Claude Assistant must load `{required}` upfront without a discovery hop; got {upfront:?}"
        );
    }
    let discoverable = discoverable_names(&router, token).await;
    for room_only in [
        "chariox.agents.run",
        "chariox.events.inbox",
        "chariox.events.ack",
    ] {
        assert!(
            !upfront.iter().any(|name| name == room_only),
            "Claude Assistant should defer Room-agent tool `{room_only}`; got {upfront:?}"
        );
        assert!(
            discoverable.contains(room_only),
            "deferred tool `{room_only}` must remain discoverable via chariox.tools.find"
        );
    }

    let instructions = initialize["result"]["instructions"]
        .as_str()
        .expect("Claude Assistant must receive assistant server instructions");
    assert!(instructions.contains("chariox.ui_invoke"), "{instructions}");
    assert!(
        instructions.contains("chariox.tools.find"),
        "{instructions}"
    );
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
    let (_, full) = provider_catalog("dev-stub", "dev-stub", false).await;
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

    // 3. In upfront Room-agent mode (non-lean), spawning a sub-agent in the Room exposes
    //    chariox.agents.hide_sub_agents (deferred).
    set_user_config(&claude_router, "agents.room_agent_tool_loading", "upfront")
        .await
        .expect("setting Claude room_agent_tool_loading=upfront should succeed");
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
    // Unified LeanListing (o#2530/o#2558) defaults Room agents to on_demand; switch to upfront
    // to exercise non-lean dynamic conditional tool exposure and sticky reload arming.
    set_user_config(&codex_router, "agents.room_agent_tool_loading", "upfront")
        .await
        .expect("setting Codex room_agent_tool_loading=upfront should succeed");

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

    let invalid = set_user_config(&router, "agents.assistant_tool_loading", "bogus").await;
    assert!(
        matches!(
            invalid,
            Err(crate::error::DaemonError::InvalidConfig { .. })
        ),
        "invalid assistant_tool_loading value must fail: {invalid:?}"
    );

    let (_, default_tools) = listing(&router, token).await;
    assert!(
        listed_names(&default_tools).contains(&"chariox.ui_invoke".to_owned()),
        "default Assistant mode must load chariox.ui_invoke upfront"
    );

    let run = router
        .runtime_mcp_provider_run(token)
        .expect("assistant run registered");
    let changes = router.runtime_mcp_catalog_changes();
    let _watch = changes.subscribe(run.id()).expect("catalog watch");
    let before_rev = changes.revision(run.id()).expect("initial revision").1;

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
    let on_demand_names = listed_names(&on_demand_tools);
    assert_eq!(
        on_demand_names,
        vec!["chariox.tools.find".to_owned()],
        "on_demand Claude Assistant should expose only tools.find initially"
    );
    let instructions = init_on_demand["result"]["instructions"]
        .as_str()
        .expect("on_demand Claude Assistant must receive instructions");
    assert!(
        instructions.contains("chariox.tools.find"),
        "{instructions}"
    );
    assert!(
        !instructions.contains("already loaded"),
        "on_demand instructions must not claim everyday tools are already loaded: {instructions}"
    );

    unset_user_config(&router, "agents.assistant_tool_loading")
        .await
        .expect("unsetting assistant_tool_loading should succeed");
    let (_, reverted_tools) = listing(&router, token).await;
    assert!(
        listed_names(&reverted_tools).contains(&"chariox.ui_invoke".to_owned()),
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

        set_user_config(&router, "agents.assistant_tool_loading", "upfront")
            .await
            .expect("setting assistant upfront should succeed");
        let (_, restored) = listing(&router, &token).await;
        assert!(listed_names(&restored).contains(&encode("chariox.list_extensions")));
    }
}

#[tokio::test]
async fn room_agent_tool_loading_setting_switches_between_on_demand_and_upfront() {
    for (provider, model, wire_underscores) in [
        ("claude", "sonnet", false),
        ("opencode", OPENCODE, false),
        ("antigravity", ANTIGRAVITY, true),
    ] {
        let token = format!("{provider}-room-setting-token");
        let router = provider_router(provider, model, false, &token);
        if provider == "claude" {
            let invalid = set_user_config(&router, "agents.room_agent_tool_loading", "bogus").await;
            assert!(
                matches!(
                    invalid,
                    Err(crate::error::DaemonError::InvalidConfig { .. })
                ),
                "invalid room_agent_tool_loading value must fail: {invalid:?}"
            );
        }
        let find_name = if wire_underscores {
            "chariox_tools_find"
        } else {
            "chariox.tools.find"
        };
        let (_, default_tools) = listing(&router, &token).await;
        let default_names = listed_names(&default_tools);
        assert!(default_names.iter().any(|name| name == find_name));

        let run = router
            .runtime_mcp_provider_run(&token)
            .expect("room agent run registered");
        let changes = router.runtime_mcp_catalog_changes();
        let _watch = changes.subscribe(run.id()).expect("catalog watch");
        let before_rev = changes.revision(run.id()).expect("initial revision").1;

        set_user_config(&router, "agents.room_agent_tool_loading", "upfront")
            .await
            .expect("setting room_agent_tool_loading=upfront should succeed");
        assert!(
            changes.revision(run.id()).expect("updated revision").1 > before_rev,
            "toggling agents.room_agent_tool_loading must invalidate active Room agent MCP catalog"
        );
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

        unset_user_config(&router, "agents.room_agent_tool_loading")
            .await
            .expect("unsetting room_agent_tool_loading should succeed");
        let (_, back_to_lean) = listing(&router, &token).await;
        assert!(listed_names(&back_to_lean)
            .iter()
            .any(|name| name == find_name));
    }
}

#[tokio::test]
async fn row_1584_granted_extension_tools_appear_in_lean_listing_without_growing_upfront_list() {
    use crate::extension::{
        ExtensionAuthority, ExtensionDefinitionOrigin, ExtensionExecutionLocation, ExtensionGrant,
        ExtensionKind, RemoteExtensionManifest, RemoteExtensionTool,
    };

    let token = "row-1584-granted-extensions-token";
    let test_router = provider_router("claude", "sonnet", false, token);
    let router = &test_router.router;

    // 1. With no grants, the initial upfront tool list must stay unchanged (no growth).
    let (_, initial_tools) = listing(router, token).await;
    let initial_names = listed_names(&initial_tools);
    assert_eq!(
        initial_names,
        core_tools("claude", "agent"),
        "initial upfront tool list must not grow when nothing is granted"
    );

    // 2. Grant a real script in the session workspace and an App + connector in the run's
    // remote extension manifest (same granted-extension catalog path), then call tools/list
    // WITHOUT calling chariox.tools.find.
    let (agent_id, run_id, workspace_root) = router
        .runtime_state()
        .with_app_side_effect(|app| {
            let run = app
                .providers()
                .get_runs_by_runtime_mcp_auth_token(token)
                .into_iter()
                .next()
                .expect("run registered");
            let agent_id = run.agent_instance_id().expect("agent id").to_string();
            let session = app.sessions().get_session(run.session_id()).unwrap();
            (
                agent_id,
                run.id().to_string(),
                std::path::PathBuf::from(session.workspace_id()),
            )
        })
        .await;

    let environment = crate::script::CharioxEnvironmentConfig {
        name: "row1584_python".into(),
        runtime: crate::script::CharioxEnvironmentRuntime::Python {
            python: "/usr/bin/python3".into(),
        },
    };
    let registry = crate::script::CharioxScriptRegistry::new(vec![
        crate::script::CharioxScriptRegistry::project_root(&workspace_root),
    ]);
    let source = workspace_root.join("row1584_fixture.py");
    std::fs::write(
        &source,
        "def run() -> dict:\n    \"\"\"Row 1584 script fixture.\"\"\"\n    return {'ok': True}\n\ndef test_run():\n    assert run()['ok'] is True\n",
    )
    .unwrap();
    registry
        .install(&source, Some("row1584_script_tool"), &environment)
        .unwrap();

    router
        .runtime_state()
        .with_app_side_effect(move |app| {
            app.agents()
                .grant_extension(
                    &agent_id,
                    ExtensionGrant::script("row1584_script_tool", "row1584_python"),
                )
                .unwrap();
            let manifest = RemoteExtensionManifest {
                tools: vec![
                    RemoteExtensionTool {
                        kind: ExtensionKind::App,
                        name: "row1584_app".into(),
                        tool_name: "row1584_app_echo".into(),
                        description: "Row 1584 granted App tool".into(),
                        input_schema: serde_json::json!({"type": "object"}),
                        authority: ExtensionAuthority::Home,
                        definition_origin: ExtensionDefinitionOrigin::Home,
                        execution_location: ExtensionExecutionLocation::Home,
                        safety: None,
                        timeout_sec: Some(30),
                        version_hash: Some("v1".into()),
                    },
                    RemoteExtensionTool {
                        kind: ExtensionKind::Connector,
                        name: "row1584_conn".into(),
                        tool_name: "connector_row1584_conn_read".into(),
                        description: "Row 1584 granted Connector tool".into(),
                        input_schema: serde_json::json!({"type": "object"}),
                        authority: ExtensionAuthority::Home,
                        definition_origin: ExtensionDefinitionOrigin::Home,
                        execution_location: ExtensionExecutionLocation::Home,
                        safety: Some("read".into()),
                        timeout_sec: Some(30),
                        version_hash: Some("v1".into()),
                    },
                ],
                room_browser_available: false,
            };
            app.providers()
                .update_run_remote_extension_manifest(&run_id, manifest)
                .unwrap();
        })
        .await;

    let (_, after_grant) = listing(router, token).await;
    let after_names = listed_names(&after_grant);
    for expected in [
        "row1584_script_tool",
        "row1584_app_echo",
        "connector_row1584_conn_read",
    ] {
        assert!(
            after_names.iter().any(|name| name == expected),
            "granted extension tool `{expected}` must appear in lean tools/list without tools.find; got {after_names:?}"
        );
    }
    assert!(
        !after_names.iter().any(|name| name == "chariox.ui_invoke"),
        "unrelated built-in on-demand tools must remain hidden: {after_names:?}"
    );
}

#[cfg(any(target_os = "macos", all(target_os = "linux", target_env = "gnu")))]
mod row2468_immediate_app_tools {
    use super::*;

    fn parse_tool_result(raw: &str) -> Value {
        let json_line = raw
            .lines()
            .filter_map(|line| line.strip_prefix("data: "))
            .next_back()
            .unwrap_or(raw);
        serde_json::from_str(json_line)
            .unwrap_or_else(|err| panic!("invalid MCP response ({err}): {raw}"))
    }

    fn app_router_in_turn(
        provider: &str,
        model: &str,
        token: &str,
        assistant: bool,
        permission: crate::provider::AgentPermissionLevel,
    ) -> (
        crate::test_support::TestTempDir,
        Arc<CommandRouter>,
        String,
        String,
    ) {
        let dir = crate::test_support::TestTempDir::new("row2468-app-tools");
        let mut config = DaemonConfig::for_tests();
        config.user_config_path = dir.path().join("config.toml");
        config.room_agent_tools = true;
        config.signed_out_owner_user_id = Some("alice".to_owned());
        let mut app = DaemonApp::bootstrap(config).expect("daemon should boot");
        let store = app.durable_state_store();
        crate::durable_state::app_state::fixture_tool_catalog(&store);
        crate::durable_state::app_state::fixture_stage_tool_release(&store);
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(
                CreateSessionRequest::new(
                    dir.path().to_string_lossy(),
                    dir.path().to_string_lossy(),
                )
                .with_owner_user_id("alice")
                .with_agent_defaults(crate::session::SessionAgentDefaults {
                    provider: provider.to_owned(),
                    execution_mode: Some(crate::provider::AgentExecutionMode::Build),
                    permission_level: Some(permission),
                    ..Default::default()
                }),
            )
            .expect("session should be created");
        let mut request = crate::provider::LaunchProviderRequest::new(
            session.id(),
            provider,
            provider,
            "default",
            model,
        )
        .with_agent_id(agent.id())
        .with_owner_user_id("alice")
        .with_client_interface(crate::provider::ProviderClientInterface::Chariox)
        .with_execution_mode(crate::provider::AgentExecutionMode::Build)
        .with_permission_level(permission)
        .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
            "http://127.0.0.1:1/mcp",
            token,
        ));
        if assistant {
            request = request.with_assistant();
        }
        insert_run_for_request(&mut app, &format!("run-{token}"), &request);
        let source = crate::app::KernelSessionService::new(&mut app)
            .attach(crate::attachment::AttachRequest::new(
                session.id(),
                "row2468-owner",
                crate::attachment::ClientCapabilityLevel::FullTerminal,
            ))
            .expect("attach should succeed");
        app.prompt_owner_submit_prepared_prompt(
            session.id(),
            crate::session::PromptQueueItem::new(
                format!("prompt-{token}"),
                source.id(),
                agent.id(),
                "use the installed app",
                crate::session::PromptStatus::Queued,
            ),
            false,
        )
        .expect("prompt should queue");
        let session_id = session.id().to_owned();
        let agent_id = agent.id().to_owned();
        let router = Arc::new(CommandRouter::with_interactive_capacity(
            Arc::new(Mutex::new(app)),
            8,
        ));
        (dir, router, session_id, agent_id)
    }

    #[tokio::test]
    async fn row2468_assistant_first_app_bind_is_immediate_without_reload_in_upfront_and_on_demand()
    {
        for (provider, model, wire_underscores) in [
            ("claude", "sonnet", false),
            ("codex", "gpt-5.4", false),
            ("opencode", OPENCODE, false),
            ("antigravity", ANTIGRAVITY, true),
        ] {
            for mode in ["upfront", "on_demand"] {
                let token = format!("row2468-{provider}-{mode}");
                let (_dir, router, _session_id, agent_id) = app_router_in_turn(
                    provider,
                    model,
                    &token,
                    true,
                    crate::provider::AgentPermissionLevel::Required,
                );
                set_user_config(&router, "agents.assistant_tool_loading", mode)
                    .await
                    .expect("assistant_tool_loading should update");

                let encode = |name: &str| {
                    if wire_underscores {
                        name.replace('.', "_")
                    } else {
                        name.to_owned()
                    }
                };
                let find_name = encode("chariox.tools.find");
                let monitor = super::super::super::catalog::CatalogMonitor::new();
                assert_eq!(monitor.refresh(&router), 0, "baseline refresh");

                // 1. list_extensions reports effective_when_requested = "now".
                let list_raw = if mode == "on_demand" {
                    call_text(
                        &router,
                        &token,
                        &find_name,
                        serde_json::json!({
                            "call": {
                                "name": encode("chariox.list_extensions"),
                                "arguments": {"kind": "app"}
                            }
                        }),
                    )
                    .await
                } else {
                    call_text(
                        &router,
                        &token,
                        &encode("chariox.list_extensions"),
                        serde_json::json!({"kind": "app"}),
                    )
                    .await
                };
                let list_payload =
                    parse_tool_result(&list_raw)["result"]["structuredContent"].clone();
                let app_entry = list_payload["extensions"]["apps"]
                    .as_array()
                    .unwrap_or_else(|| panic!("{provider}/{mode} missing apps array in {list_raw}"))
                    .iter()
                    .find(|item| item["name"] == "installed")
                    .expect("installed app should be listed");
                assert_eq!(
                    app_entry["effective_when_requested"], "now",
                    "{provider}/{mode} list_extensions must advertise immediate App availability: {app_entry}"
                );

                // 2. First-time request_extension(kind: "app") binds with NO reload/restart.
                let req_raw = if mode == "on_demand" {
                    call_text(
                        &router,
                        &token,
                        &find_name,
                        serde_json::json!({
                            "call": {
                                "name": encode("chariox.request_extension"),
                                "arguments": {"kind": "app", "name": "installed"}
                            }
                        }),
                    )
                    .await
                } else {
                    call_text(
                        &router,
                        &token,
                        &encode("chariox.request_extension"),
                        serde_json::json!({"kind": "app", "name": "installed"}),
                    )
                    .await
                };
                let req_payload =
                    parse_tool_result(&req_raw)["result"]["structuredContent"].clone();
                assert_eq!(
                    req_payload["granted"], true,
                    "{provider}/{mode}: {req_payload}"
                );
                assert_eq!(
                    req_payload["effective"], "now",
                    "{provider}/{mode} must take effect immediately without reload: {req_payload}"
                );
                assert_eq!(
                    req_payload["requires_provider_restart"], false,
                    "{provider}/{mode} must not request a provider restart: {req_payload}"
                );
                assert_eq!(
                    req_payload["tools_available"], true,
                    "{provider}/{mode} must report tools_available=true: {req_payload}"
                );
                let tool_names: Vec<&str> = req_payload["tools"]
                    .as_array()
                    .expect("newly granted App tools must be returned")
                    .iter()
                    .filter_map(|tool| tool["name"].as_str())
                    .collect();
                let echo_tool = tool_names
                    .iter()
                    .copied()
                    .find(|name| name.starts_with("app_echo_"))
                    .unwrap_or_else(|| {
                        panic!(
                            "{provider}/{mode} must surface the App's own tool immediately: {tool_names:?}"
                        )
                    })
                    .to_owned();
                assert!(
                    tool_names.contains(&"chariox.app_view_catalog"),
                    "{provider}/{mode} must surface app_view tools immediately: {tool_names:?}"
                );
                let call_hint = req_payload["call_in_this_turn"]
                    .as_str()
                    .expect("call_in_this_turn guidance");
                assert!(
                    call_hint.contains(&find_name),
                    "{provider}/{mode} call_in_this_turn must name {find_name}: {call_hint}"
                );
                assert!(
                    !router
                        .runtime_state()
                        .owned
                        .pending_mcp_continuations
                        .write()
                        .contains_key(&agent_id),
                    "{provider}/{mode} must NOT arm a second-turn reload continuation"
                );

                // 3. Same-turn execution of newly unlocked view tool via chariox.tools.find(call).
                let view_raw = call_text(
                    &router,
                    &token,
                    &find_name,
                    serde_json::json!({
                        "call": {
                            "name": encode("chariox.app_view_catalog"),
                            "arguments": {}
                        }
                    }),
                )
                .await;
                let view_msg = parse_tool_result(&view_raw);
                assert_ne!(
                    view_msg["result"]["isError"], true,
                    "{provider}/{mode} same-turn app_view_catalog via tools.find must succeed: {view_msg}"
                );
                assert!(
                    view_msg["result"]["structuredContent"]["views"].is_array(),
                    "{provider}/{mode} app_view_catalog must return views array: {view_msg}"
                );

                // 4. Same-turn discovery of the App's own tool and direct listing in tools/list.
                let encoded_echo = encode(&echo_tool);
                let found_raw = call_text(
                    &router,
                    &token,
                    &find_name,
                    serde_json::json!({"names": [&encoded_echo]}),
                )
                .await;
                let found_payload =
                    parse_tool_result(&found_raw)["result"]["structuredContent"].clone();
                let loaded_names: Vec<&str> = found_payload["loaded"]
                    .as_array()
                    .expect("loaded array")
                    .iter()
                    .filter_map(|item| item["name"].as_str())
                    .collect();
                assert!(
                    loaded_names.contains(&encoded_echo.as_str()),
                    "{provider}/{mode} tools.find must discover newly granted App tool: {loaded_names:?}"
                );
                let (_, listed_after) = listing(&router, &token).await;
                assert!(
                    listed_names(&listed_after).contains(&encoded_echo),
                    "{provider}/{mode} tools/list must include newly granted App tool"
                );

                // 5. Runs with chariox.tools.find must not arm an unnecessary idle reload for App tools.
                let armed = monitor.refresh(&router);
                assert_eq!(
                    armed, 0,
                    "{provider}/{mode} must not arm an idle reload for newly bound App tools"
                );
                assert!(
                    !router
                        .runtime_state()
                        .owned
                        .pending_provider_reloads
                        .write()
                        .contains_key(&agent_id),
                    "{provider}/{mode} pending_provider_reloads must stay empty"
                );
            }
        }
    }

    #[tokio::test]
    async fn row2468_upfront_room_agent_without_tools_find_keeps_app_reload_fallback() {
        let token = "row2468-upfront-room-agent";
        let (_dir, router, _session_id, agent_id) = app_router_in_turn(
            "claude",
            "sonnet",
            token,
            false,
            crate::provider::AgentPermissionLevel::Yolo,
        );
        set_user_config(&router, "agents.room_agent_tool_loading", "upfront")
            .await
            .expect("room_agent_tool_loading=upfront should succeed");

        let list_raw = call_text(
            &router,
            token,
            "chariox.list_extensions",
            serde_json::json!({"kind": "app"}),
        )
        .await;
        let list_payload = parse_tool_result(&list_raw)["result"]["structuredContent"].clone();
        let app_entry = list_payload["extensions"]["apps"]
            .as_array()
            .unwrap_or_else(|| panic!("upfront room agent missing apps array in {list_raw}"))
            .iter()
            .find(|item| item["name"] == "installed")
            .expect("installed app");
        assert_eq!(
            app_entry["effective_when_requested"],
            "after_provider_reload"
        );

        let req_raw = call_text(
            &router,
            token,
            "chariox.request_extension",
            serde_json::json!({"kind": "app", "name": "installed"}),
        )
        .await;
        let req_payload = parse_tool_result(&req_raw)["result"]["structuredContent"].clone();
        assert_eq!(req_payload["granted"], true);
        assert_eq!(req_payload["effective"], "after_provider_reload");
        assert_eq!(req_payload["requires_provider_restart"], true);
        assert_eq!(req_payload["tools_available"], false);
        assert!(
            router
                .runtime_state()
                .owned
                .pending_mcp_continuations
                .write()
                .contains_key(&agent_id),
            "upfront Room agent without chariox.tools.find must keep the reload fallback"
        );
    }

    #[tokio::test]
    async fn row2468_app_rights_unchanged_revoke_immediately_blocks_same_turn_tools() {
        let token = "row2468-rights-check";
        let (_dir, router, _session_id, agent_id) = app_router_in_turn(
            "claude",
            "sonnet",
            token,
            true,
            crate::provider::AgentPermissionLevel::Required,
        );
        let req_raw = call_text(
            &router,
            token,
            "chariox.request_extension",
            serde_json::json!({"kind": "app", "name": "installed"}),
        )
        .await;
        let req_payload = parse_tool_result(&req_raw)["result"]["structuredContent"].clone();
        assert_eq!(req_payload["effective"], "now");
        let tool_names: Vec<&str> = req_payload["tools"]
            .as_array()
            .expect("newly granted App tools must be returned")
            .iter()
            .filter_map(|tool| tool["name"].as_str())
            .collect();
        let echo_tool = tool_names
            .iter()
            .copied()
            .find(|name| name.starts_with("app_echo_"))
            .unwrap_or_else(|| panic!("must surface app_echo tool before revoke: {tool_names:?}"))
            .to_owned();
        assert!(
            tool_names.contains(&"chariox.app_view_catalog"),
            "must surface app_view_catalog before revoke: {tool_names:?}"
        );

        // Before revoke, both the App's own tool and app_view_catalog are reachable via tools.find.
        let found_before = call_text(
            &router,
            token,
            "chariox.tools.find",
            serde_json::json!({"names": [&echo_tool]}),
        )
        .await;
        let found_before_msg = parse_tool_result(&found_before);
        let loaded_before: Vec<&str> = found_before_msg["result"]["structuredContent"]["loaded"]
            .as_array()
            .expect("loaded before revoke")
            .iter()
            .filter_map(|item| item["name"].as_str())
            .collect();
        assert!(
            loaded_before.contains(&echo_tool.as_str()),
            "echo tool must be discoverable before revoke: {loaded_before:?}"
        );
        let view_before = call_text(
            &router,
            token,
            "chariox.tools.find",
            serde_json::json!({"call": {"name": "chariox.app_view_catalog", "arguments": {}}}),
        )
        .await;
        let view_before_msg = parse_tool_result(&view_before);
        assert!(
            view_before_msg["result"]["structuredContent"]["views"].is_array(),
            "app_view_catalog must succeed before revoke: {view_before_msg}"
        );

        // Revoking the App must immediately remove both its own tool and app_view access.
        router
            .runtime_state()
            .revoke_agent_extension(
                &agent_id,
                crate::extension::ExtensionKind::App,
                "installed",
                "alice",
            )
            .await
            .expect("revoke should succeed");

        let call_after_revoke = call_text(
            &router,
            token,
            "chariox.tools.find",
            serde_json::json!({
                "call": {
                    "name": echo_tool,
                    "arguments": {"text": "blocked"}
                }
            }),
        )
        .await;
        let msg = parse_tool_result(&call_after_revoke);
        assert!(
            msg.get("error").is_some(),
            "revoked App tool must be rejected by tools.find immediately: {msg}"
        );

        let view_after_revoke = call_text(
            &router,
            token,
            "chariox.tools.find",
            serde_json::json!({
                "call": {
                    "name": "chariox.app_view_catalog",
                    "arguments": {}
                }
            }),
        )
        .await;
        let view_msg = parse_tool_result(&view_after_revoke);
        assert!(
            view_msg.get("error").is_some(),
            "revoked app_view_catalog must be rejected by tools.find immediately: {view_msg}"
        );
    }

    #[tokio::test]
    async fn row3425_tools_find_discovers_ungranted_installed_app_by_description_and_names_request_extension(
    ) {
        let token = "row3425-ungranted-room-agent";
        // Room agent (assistant = false) has NO access to the installed invented App yet.
        let (_dir, router, _session_id, _agent_id) = app_router_in_turn(
            "claude",
            "sonnet",
            token,
            false,
            crate::provider::AgentPermissionLevel::Required,
        );

        // 1. Search by plain words from the invented App's tool description ("Fixed native tool fixture")
        //    and plural form ("fixtures") — must find the installed App with granted: false and name
        //    chariox.request_extension as the next step the agent can take by itself.
        let mut discovered_tool_name = None;
        for query in ["fixture", "fixtures", "echo"] {
            let raw = call_text(
                &router,
                token,
                "chariox.tools.find",
                serde_json::json!({ "query": query }),
            )
            .await;
            let payload = parse_tool_result(&raw)["result"]["structuredContent"].clone();
            let available = payload["available_apps"]
                .as_array()
                .unwrap_or_else(|| {
                    panic!(
                        "query `{query}` must report installed ungranted App in available_apps: {payload}"
                    )
                });
            let app = available
                .iter()
                .find(|item| item["name"] == "installed")
                .unwrap_or_else(|| panic!("query `{query}` must match installed App: {payload}"));
            assert_eq!(app["granted"], false, "{app}");
            if discovered_tool_name.is_none() {
                discovered_tool_name = app["matching_tools"]
                    .as_array()
                    .and_then(|tools| tools.first())
                    .and_then(|tool| tool["name"].as_str())
                    .map(str::to_owned);
            }
            let next_step = app["next_step"].as_str().unwrap_or_default();
            assert!(
                next_step.contains("chariox.request_extension"),
                "ungranted App hint must name chariox.request_extension: {app}"
            );
        }

        // 2. Rights do NOT change: calling the ungranted App's tool directly still fails,
        //    and the error names chariox.request_extension.
        let tool_name = discovered_tool_name
            .expect("available_apps entry must include the matching canonical tool name");
        let direct = call_text(
            &router,
            token,
            "chariox.tools.find",
            serde_json::json!({
                "call": {
                    "name": tool_name,
                    "arguments": {"text": "blocked"}
                }
            }),
        )
        .await;
        let direct_payload = parse_tool_result(&direct);
        assert!(
            direct_payload.get("error").is_some(),
            "ungranted App tool must still be refused until granted: {direct_payload}"
        );
        let err_msg = direct_payload["error"]["message"]
            .as_str()
            .unwrap_or_default();
        assert!(
            err_msg.contains("chariox.request_extension"),
            "refusal for ungranted App tool must name chariox.request_extension: {direct_payload}"
        );

        // 3. Guest-written turn must NOT discover the owner's installed Apps.
        router.runtime_state().note_someone_writes(
            &_session_id,
            &_agent_id,
            Ok((crate::session::PromptWriter::Guest, None)),
        );
        let guest_raw = call_text(
            &router,
            token,
            "chariox.tools.find",
            serde_json::json!({ "query": "fixture" }),
        )
        .await;
        let guest_payload = parse_tool_result(&guest_raw)["result"]["structuredContent"].clone();
        assert!(
            guest_payload.get("available_apps").is_none(),
            "guest-written turn must not see owner's installed Apps: {guest_payload}"
        );
    }
}
