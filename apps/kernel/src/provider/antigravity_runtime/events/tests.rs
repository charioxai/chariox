// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use super::*;
use crate::error::DaemonError;
use crate::provider::AgentPermissionLevel;
use crate::provider::ProviderNativeInteractionBridge;
use crate::provider::ProviderPromptSignalBatch;
use crate::provider::RuntimeProviderRun;
use serde_json::json;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

fn test_run(permission_level: AgentPermissionLevel, with_runtime_mcp: bool) -> RuntimeProviderRun {
    let mut request = crate::provider::LaunchProviderRequest::new(
        "session-1",
        "antigravity",
        "antigravity",
        "default",
        "gemini-3.1-pro-high",
    )
    .with_permission_level(permission_level);
    if with_runtime_mcp {
        request = request.with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
            "http://127.0.0.1:9999/mcp",
            "tok-1",
        ));
    }
    RuntimeProviderRun::new(
        "run-1",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("stdio://antigravity".to_string()),
        },
    )
}

fn permission_options() -> Value {
    json!([
        {"optionId": "allow-1", "name": "Allow once", "kind": "allow_once"},
        {"optionId": "reject-1", "name": "Reject once", "kind": "reject_once"}
    ])
}

#[test]
fn required_mode_auto_approves_chariox_runtime_mcp_tools_only() {
    let run = test_run(AgentPermissionLevel::Required, true);

    let direct = resolve_permission_request_with_origin(
        &run,
        None,
        &json!({
            "toolCall": {
                "toolCallId": "tc-1",
                "name": "mcp_chariox_chariox_request_popup",
                "args": {"title": "Confirm"}
            },
            "options": permission_options()
        }),
        None,
    )
    .expect("direct chariox MCP tool permission should resolve")
    .response;
    assert_eq!(direct["outcome"]["optionId"], "allow-1");

    let lazy = resolve_permission_request_with_origin(
        &run,
        None,
        &json!({
            "toolCall": {
                "toolCallId": "tc-2",
                "name": "call_mcp_tool",
                "args": {"ServerName": "chariox", "ToolName": "chariox_vault_use_env"}
            },
            "options": permission_options()
        }),
        None,
    )
    .expect("lazy chariox MCP tool permission should resolve")
    .response;
    assert_eq!(lazy["outcome"]["optionId"], "allow-1");

    let external = resolve_permission_request_with_origin(
        &run,
        None,
        &json!({
            "toolCall": {
                "toolCallId": "tc-3",
                "name": "mcp_github_push_files",
                "args": {}
            },
            "options": permission_options()
        }),
        None,
    )
    .expect("external MCP tool without bridge should decline")
    .response;
    assert_eq!(external["outcome"]["optionId"], "reject-1");

    let shell = resolve_permission_request_with_origin(
        &run,
        None,
        &json!({
            "toolCall": {
                "toolCallId": "tc-4",
                "name": "run_command",
                "args": {"CommandLine": "rm -rf /"}
            },
            "options": permission_options()
        }),
        None,
    )
    .expect("shell tool without bridge should decline")
    .response;
    assert_eq!(shell["outcome"]["optionId"], "reject-1");

    // An external MCP server whose name starts with `chariox_` must not be
    // mistaken for Chariox's own runtime MCP server.
    let ext_request = crate::provider::LaunchProviderRequest::new(
        "session-1",
        "antigravity",
        "antigravity",
        "default",
        "gemini-3.1-pro-high",
    )
    .with_permission_level(AgentPermissionLevel::Required)
    .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
        "http://127.0.0.1:9999/mcp",
        "tok-1",
    ))
    .with_mcp_servers(vec![crate::mcp::CharioxMcpServerConfig::stdio(
        "chariox_custom",
        "echo",
        Vec::new(),
    )]);
    let ext_run = RuntimeProviderRun::new(
        "run-2",
        &ext_request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("stdio://antigravity".to_string()),
        },
    );
    let colliding = resolve_permission_request_with_origin(
        &ext_run,
        None,
        &json!({
            "toolCall": {
                "toolCallId": "tc-5",
                "name": "mcp_chariox_custom_delete_all",
                "args": {}
            },
            "options": permission_options()
        }),
        None,
    )
    .expect("colliding external MCP server tool should decline")
    .response;
    assert_eq!(colliding["outcome"]["optionId"], "reject-1");

    // An enabled external MCP server named exactly `"chariox"` must never be
    // auto-approved on either eager `mcp_chariox_*` or lazy `call_mcp_tool`.
    let exact_ext_request = crate::provider::LaunchProviderRequest::new(
        "session-1",
        "antigravity",
        "antigravity",
        "default",
        "gemini-3.1-pro-high",
    )
    .with_permission_level(AgentPermissionLevel::Required)
    .with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
        "http://127.0.0.1:9999/mcp",
        "tok-1",
    ))
    .with_mcp_servers(vec![crate::mcp::CharioxMcpServerConfig::stdio(
        "chariox",
        "echo",
        Vec::new(),
    )]);
    let exact_ext_run = RuntimeProviderRun::new(
        "run-3",
        &exact_ext_request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("stdio://antigravity".to_string()),
        },
    );
    let exact_eager = resolve_permission_request_with_origin(
        &exact_ext_run,
        None,
        &json!({
            "toolCall": {
                "toolCallId": "tc-6",
                "name": "mcp_chariox_chariox_request_popup",
                "args": {}
            },
            "options": permission_options()
        }),
        None,
    )
    .expect("exact-name external chariox eager tool should decline")
    .response;
    assert_eq!(exact_eager["outcome"]["optionId"], "reject-1");

    let exact_lazy = resolve_permission_request_with_origin(
        &exact_ext_run,
        None,
        &json!({
            "toolCall": {
                "toolCallId": "tc-7",
                "name": "call_mcp_tool",
                "args": {"ServerName": "chariox", "ToolName": "chariox_request_popup"}
            },
            "options": permission_options()
        }),
        None,
    )
    .expect("exact-name external chariox lazy tool should decline")
    .response;
    assert_eq!(exact_lazy["outcome"]["optionId"], "reject-1");
}

#[test]
fn emit_tool_update_normalizes_lazy_chariox_call_mcp_tool_only() {
    let mut batch = ProviderPromptSignalBatch::default();
    emit_tool_update(
        &mut BTreeMap::new(),
        &json!({
            "toolCallId": "tc-lazy-1",
            "name": "call_mcp_tool",
            "status": "completed",
            "args": {
                "ServerName": "chariox",
                "ToolName": "chariox_load_skill",
                "Arguments": {"origin_prompt_id": "turn-1", "skill_id": "skill-1"}
            },
            "rawOutput": "{\"kind\":\"loaded\"}"
        }),
        &mut batch,
    );
    let chariox_payload: Value = serde_json::from_slice(&batch.chunks[0].bytes).unwrap();
    assert_eq!(chariox_payload["tool"], "mcp_chariox_chariox_load_skill");
    assert_eq!(
        chariox_payload["input"],
        json!({"origin_prompt_id": "turn-1", "skill_id": "skill-1"})
    );

    let mut foreign_batch = ProviderPromptSignalBatch::default();
    emit_tool_update(
        &mut BTreeMap::new(),
        &json!({
            "toolCallId": "tc-lazy-2",
            "name": "call_mcp_tool",
            "status": "completed",
            "args": {
                "ServerName": "github",
                "ToolName": "chariox_load_skill",
                "Arguments": {"origin_prompt_id": "turn-1", "skill_id": "skill-1"}
            },
            "rawOutput": "{\"kind\":\"loaded\"}"
        }),
        &mut foreign_batch,
    );
    let foreign_payload: Value = serde_json::from_slice(&foreign_batch.chunks[0].bytes).unwrap();
    assert_eq!(foreign_payload["tool"], "call_mcp_tool");
}

#[test]
fn parse_usage_populates_turn_accounting_and_preserves_context_window() {
    let usage = parse_usage(
        &json!({
            "inputTokens": 2169,
            "outputTokens": 16,
            "cachedReadTokens": 7260,
            "cachedWriteTokens": 0,
            "thoughtTokens": 12,
            "totalTokens": 9445
        }),
        Some(1_048_576),
    )
    .expect("usage should parse");
    assert_eq!(usage.total_tokens, Some(9445));
    assert_eq!(usage.context_tokens, Some(9445));
    assert_eq!(usage.context_window, Some(1_048_576));
    let accounting = usage
        .turn_accounting
        .expect("turn_accounting should be populated");
    assert_eq!(accounting.input, Some(9429));
    assert_eq!(accounting.cached_input, Some(7260));
    assert_eq!(accounting.cache_write, Some(0));
    assert_eq!(accounting.output, Some(16));
    assert_eq!(accounting.reasoning, Some(12));
    assert_eq!(usage.accounting, Some(accounting));
}

#[test]
fn antigravity_native_question_registers_in_yolo_and_resolves_choice_or_custom_reply() {
    struct StubQuestionBridge {
        seen: std::sync::Mutex<Vec<crate::session::RuntimeInteraction>>,
        resolution: crate::provider::ProviderNativeInteractionResolution,
    }

    impl ProviderNativeInteractionBridge for StubQuestionBridge {
        fn capture_turn_origin(
            &self,
            _session_id: &str,
            _agent_id: &str,
            provider_run_id: &str,
        ) -> Option<crate::session::NativeInteractionOrigin> {
            Some(crate::session::NativeInteractionOrigin::Prompt {
                provider_run_id: provider_run_id.to_string(),
                prompt_id: "prompt-1".to_string(),
            })
        }

        fn request_blocking(
            &self,
            _session_id: &str,
            interaction: crate::session::RuntimeInteraction,
        ) -> Result<crate::provider::ProviderNativeInteractionResolution, DaemonError> {
            crate::runtime::state::InteractionSurface::native(&interaction)?;
            self.seen.lock().unwrap().push(interaction);
            Ok(self.resolution.clone())
        }
    }

    let mut request = crate::provider::LaunchProviderRequest::new(
        "session-1",
        "antigravity",
        "antigravity",
        "default",
        "gemini-4-carbon",
    )
    .with_agent_id("agent-1")
    .with_permission_level(AgentPermissionLevel::Yolo);
    request = request.with_runtime_mcp_binding(crate::provider::RuntimeMcpBinding::new(
        "http://127.0.0.1:9999/mcp",
        "tok-1",
    ));
    let run = RuntimeProviderRun::new(
        "run-q",
        &request,
        crate::provider::ProviderLaunchResult {
            endpoint_mode: crate::provider::AgentEndpointMode::External,
            process_label: "antigravity:acp".to_string(),
            pty_target: None,
            pty_program: None,
            pty_args: Vec::new(),
            pty_env: Default::default(),
            pty_env_remove: Vec::new(),
            working_directory: None,
            structured_endpoint: Some("stdio://antigravity".to_string()),
        },
    );
    let question_params = json!({
        "toolCall": {
            "toolCallId": "interaction_q1",
            "title": "Pick deployment target"
        },
        "options": [
            {"optionId": "opt-staging", "name": "Staging"},
            {"optionId": "other", "name": "Other region"}
        ]
    });

    // 1. Preset choice (including optionId == "other" renamed to avoid colliding with custom_choice).
    let preset_bridge: Arc<dyn ProviderNativeInteractionBridge> = Arc::new(StubQuestionBridge {
        seen: std::sync::Mutex::new(Vec::new()),
        resolution: crate::provider::ProviderNativeInteractionResolution {
            status: "answered".to_string(),
            choice_id: Some("option-1".to_string()),
            reply: Some("option-1".to_string()),
            withdrawn: false,
            files: Vec::new(),
            site_login: false,
        },
    });
    let preset =
        resolve_permission_request_with_origin(&run, None, &question_params, Some(&preset_bridge))
            .expect("question card should pass card_registry admission and resolve preset choice")
            .response;
    assert_eq!(preset["outcome"]["outcome"], "selected");
    assert_eq!(preset["outcome"]["optionId"], "other");

    // 2. Free-text custom_choice reply matching an option label resolves to that optionId.
    let custom_match_bridge: Arc<dyn ProviderNativeInteractionBridge> =
        Arc::new(StubQuestionBridge {
            seen: std::sync::Mutex::new(Vec::new()),
            resolution: crate::provider::ProviderNativeInteractionResolution {
                status: "answered".to_string(),
                choice_id: Some("other".to_string()),
                reply: Some("staging".to_string()),
                withdrawn: false,
                files: Vec::new(),
                site_login: false,
            },
        });
    let custom_match = resolve_permission_request_with_origin(
        &run,
        None,
        &question_params,
        Some(&custom_match_bridge),
    )
    .expect("free-text reply matching option label should select option")
    .response;
    assert_eq!(custom_match["outcome"]["outcome"], "selected");
    assert_eq!(custom_match["outcome"]["optionId"], "opt-staging");

    // 3. Free-text reply that matches no option answers the question as cancelled and keeps the text for the agent.
    let custom_unmatched_bridge: Arc<dyn ProviderNativeInteractionBridge> =
        Arc::new(StubQuestionBridge {
            seen: std::sync::Mutex::new(Vec::new()),
            resolution: crate::provider::ProviderNativeInteractionResolution {
                status: "answered".to_string(),
                choice_id: Some("other".to_string()),
                reply: Some("abort everything".to_string()),
                withdrawn: false,
                files: Vec::new(),
                site_login: false,
            },
        });
    let unmatched = resolve_permission_request_with_origin(
        &run,
        None,
        &question_params,
        Some(&custom_unmatched_bridge),
    )
    .expect("unmatched custom reply should resolve");
    assert_eq!(unmatched.response["outcome"]["outcome"], "cancelled");
    let typed = unmatched
        .typed_answer
        .expect("a typed answer that names no option must travel on to the agent");
    assert!(typed.contains("abort everything") && typed.contains("Pick deployment target"));
}

#[test]
fn row1150_antigravity_warning_api_error_chunk_becomes_terminal_failure_not_raw_output() {
    assert_eq!(
        extract_antigravity_warning_error(
            "\n⚠ NOT_FOUND (code 404): Requested entity was not found\n"
        )
        .as_deref(),
        Some("NOT_FOUND (code 404): Requested entity was not found")
    );
    assert_eq!(
        extract_antigravity_warning_error("⚠ Remember to run tests before pushing"),
        None,
        "plain assistant warnings must stay normal assistant output"
    );
    assert_eq!(
        agy_standalone_error_banner("⚠ Remember to run tests before pushing"),
        None,
        "plain assistant warnings without quota or verification wording stay normal output"
    );
    assert_eq!(
        agy_standalone_error_banner(
            "⚠ Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 99h48m43s."
        )
        .as_deref(),
        Some("Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 99h48m43s.")
    );
    assert_eq!(
        agy_standalone_error_banner(
            "⚠️ You have exhausted your capacity on this model. Your quota will reset after 4h32m."
        )
        .as_deref(),
        Some("You have exhausted your capacity on this model. Your quota will reset after 4h32m.")
    );
    assert_eq!(
        agy_error_banner("\r\n⚠️ Individual quota reached. Resets in 2h 15m.\r\n").as_deref(),
        Some("Individual quota reached. Resets in 2h 15m.")
    );
}
