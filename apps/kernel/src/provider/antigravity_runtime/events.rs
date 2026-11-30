use std::sync::Arc;

use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::provider::{
    AgentPermissionLevel, ProviderAssistantCompletion, ProviderNativeInteractionBridge,
    ProviderPromptChunk, ProviderPromptSignalBatch, ProviderResumeState, ProviderRunTokenUsage,
    RuntimeProviderRun,
};
use crate::session::{
    unix_epoch_ms, RuntimeInteraction, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle,
    RuntimeInteractionKind, RuntimeInteractionLevel,
};
use crate::terminal::TerminalOutputKind;

use super::protocol::{current_config_value, send_response};
use super::state::AntigravityRuntimeState;

pub(super) fn apply_antigravity_message(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    message: Value,
    native_interaction_bridge: Option<&Arc<dyn ProviderNativeInteractionBridge>>,
    batch: &mut ProviderPromptSignalBatch,
) -> Result<(), DaemonError> {
    // 1. Server-initiated JSON-RPC request (has both `id` and `method`).
    if message.get("id").is_some() && message.get("method").and_then(Value::as_str).is_some() {
        return handle_server_request(run, state, &message, native_interaction_bridge, batch);
    }

    // 2. Response to our active `session/prompt` request.
    if let Some(id) = message.get("id").and_then(Value::as_u64) {
        if state.active_prompt_request_id == Some(id) {
            state.active_prompt_request_id = None;
            apply_prompt_response(state, &message, batch);
        }
        return Ok(());
    }

    // 3. Notification (`session/update`).
    if message.get("method").and_then(Value::as_str) == Some("session/update") {
        if let Some(params) = message.get("params") {
            apply_session_update(run.id(), state, params, batch);
        }
    }

    Ok(())
}

fn apply_session_update(
    provider_run_id: &str,
    state: &mut AntigravityRuntimeState,
    params: &Value,
    batch: &mut ProviderPromptSignalBatch,
) {
    if let Some(session_id) = params
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        if state.session_id.as_deref() != Some(session_id) {
            state.session_id = Some(session_id.to_string());
        }
        batch.resolved_resume_state =
            Some(ProviderResumeState::from_antigravity_session_id(session_id));
    }

    let Some(update) = params.get("update") else {
        return;
    };
    let kind = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or_default();

    let turn_key = state
        .active_prompt_request_id
        .unwrap_or(state.result_number);

    match kind {
        "agent_message_chunk" => {
            if let Some(text) = extract_content_text(update.get("content")) {
                if !text.is_empty() {
                    batch.chunks.push(ProviderPromptChunk {
                        kind: TerminalOutputKind::ProviderOutput,
                        merge_key: Some(format!(
                            "antigravity-output:{provider_run_id}:{turn_key}"
                        )),
                        bytes: text.into_bytes(),
                    });
                }
            }
        }
        "agent_thought_chunk" => {
            if let Some(text) = extract_content_text(update.get("content")) {
                if !text.is_empty() {
                    batch.chunks.push(ProviderPromptChunk {
                        kind: TerminalOutputKind::ProviderReasoning,
                        merge_key: Some(format!(
                            "antigravity-reasoning:{provider_run_id}:{turn_key}"
                        )),
                        bytes: text.into_bytes(),
                    });
                }
            }
        }
        "tool_call" | "tool_call_update" => {
            emit_tool_update(update, batch);
        }
        "config_option_update" => {
            let options = update
                .get("configOptions")
                .and_then(Value::as_array)
                .map(Vec::as_slice);
            if let Some(model) = current_config_value(options, "model") {
                state.active_model = Some(model.clone());
                batch.resolved_model = Some(model);
                batch.resolved_model_source = Some("antigravity.config_option_update");
            }
            if let Some(thought) = current_config_value(options, "thought_level") {
                state.active_variant = Some(thought.clone());
                batch.resolved_variant = Some(thought);
            }
            if let Some(mode) = current_config_value(options, "mode") {
                state.active_mode = Some(mode);
            }
        }
        "usage_update" => {
            let used = update.get("used").and_then(Value::as_u64);
            let size = update.get("size").and_then(Value::as_u64);
            if let Some(total) = used.filter(|value| *value > 0) {
                batch.resolved_usage_tokens_total = Some(total);
                let usage = batch.resolved_usage.get_or_insert_with(Default::default);
                usage.total_tokens = Some(total);
                usage.context_tokens = Some(total);
                if let Some(window) = size.filter(|value| *value > 0) {
                    usage.context_window = Some(window);
                }
            }
        }
        _ => {}
    }
}

fn apply_prompt_response(
    state: &mut AntigravityRuntimeState,
    message: &Value,
    batch: &mut ProviderPromptSignalBatch,
) {
    if let Some(error) = message.get("error") {
        let error_message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Antigravity reported a turn error");
        let detail = error
            .get("data")
            .and_then(|data| data.get("details"))
            .and_then(Value::as_str);
        let formatted = match detail {
            Some(detail) if !detail.trim().is_empty() && !error_message.contains(detail.trim()) => {
                format!("{error_message}: {}", detail.trim())
            }
            _ => error_message.to_string(),
        };
        batch.terminal_failure = Some(formatted);
    } else if let Some(result) = message.get("result") {
        if let Some(usage) = result.get("usage").and_then(parse_usage) {
            batch.resolved_usage_tokens_total = usage.total_tokens;
            batch.resolved_usage = Some(usage);
        }
    }

    if let Some(session_id) = state.session_id.as_ref() {
        batch.resolved_resume_state = Some(ProviderResumeState::from_antigravity_session_id(
            session_id.clone(),
        ));
    }
    let message_id = state
        .session_id
        .as_ref()
        .map(|session_id| format!("antigravity:{session_id}:{}", state.result_number))
        .unwrap_or_else(|| format!("antigravity:result:{}", state.result_number));
    state.result_number += 1;
    batch.completions.push(ProviderAssistantCompletion {
        message_id,
        completed_at_ms: unix_epoch_ms(),
    });
    batch.prompt_completed = true;
}

fn handle_server_request(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    message: &Value,
    native_interaction_bridge: Option<&Arc<dyn ProviderNativeInteractionBridge>>,
    batch: &mut ProviderPromptSignalBatch,
) -> Result<(), DaemonError> {
    let request_id = message.get("id").cloned().unwrap_or(Value::Null);
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let params = message.get("params").cloned().unwrap_or_else(|| json!({}));

    if method == "session/request_permission" {
        let response = resolve_permission_request(run, state, &params, native_interaction_bridge)?;
        send_response(state, &request_id, response)?;
        return Ok(());
    }

    batch.notices.push(format!(
        "Antigravity sent unsupported client request `{method}`"
    ));
    let error_payload = json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "error": {
            "code": -32601,
            "message": format!("unsupported client method `{method}`"),
        }
    });
    super::process::write_json_line(&mut state.stdin, &error_payload)?;
    Ok(())
}

fn resolve_permission_request(
    run: &RuntimeProviderRun,
    state: &AntigravityRuntimeState,
    params: &Value,
    native_interaction_bridge: Option<&Arc<dyn ProviderNativeInteractionBridge>>,
) -> Result<Value, DaemonError> {
    let tool_call = params.get("toolCall").unwrap_or(&Value::Null);
    let tool_call_id = tool_call
        .get("toolCallId")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    let is_user_question = tool_call_id.starts_with("interaction_");

    // In Yolo mode, auto-approve normal tool permission requests.
    if !is_user_question && run.permission_level() == AgentPermissionLevel::Yolo {
        if let Some(option_id) = find_option_id_by_kind(options, "allow_once")
            .or_else(|| find_option_id_by_kind(options, "allow_always"))
            .or_else(|| first_option_id(options))
        {
            return Ok(json!({
                "outcome": {
                    "outcome": "selected",
                    "optionId": option_id,
                }
            }));
        }
    }

    // Route through Chariox's kernel-owned RuntimeInteraction bridge when available.
    if let (Some(bridge), Some(agent_id)) = (native_interaction_bridge, run.agent_instance_id()) {
        let title = tool_call
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
            .or_else(|| {
                Some(if is_user_question {
                    "Antigravity question".to_string()
                } else {
                    "Antigravity permission required".to_string()
                })
            });
        let tool_name = tool_call
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("tool");
        let args_summary = tool_call
            .get("args")
            .or_else(|| tool_call.get("rawInput"))
            .and_then(|value| serde_json::to_string_pretty(value).ok())
            .unwrap_or_default();
        let message = if is_user_question {
            title
                .clone()
                .unwrap_or_else(|| "Choose an option to continue.".to_string())
        } else if args_summary.is_empty() {
            format!("Antigravity wants to run `{tool_name}`.")
        } else {
            let truncated = if args_summary.len() > 600 {
                format!("{}...", &args_summary[..600])
            } else {
                args_summary
            };
            format!("Antigravity wants to run `{tool_name}`:\n{truncated}")
        };

        let choices = options
            .iter()
            .filter_map(|opt| {
                let option_id = opt.get("optionId").and_then(Value::as_str)?.trim();
                if option_id.is_empty() {
                    return None;
                }
                let label = opt
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(option_id);
                let style = match opt.get("kind").and_then(Value::as_str) {
                    Some("allow_once") => Some(RuntimeInteractionChoiceStyle::Primary),
                    Some("allow_always") => Some(RuntimeInteractionChoiceStyle::Secondary),
                    Some("reject_once" | "reject_always") => {
                        Some(RuntimeInteractionChoiceStyle::Danger)
                    }
                    _ => Some(RuntimeInteractionChoiceStyle::Secondary),
                };
                Some(RuntimeInteractionChoice::new(
                    option_id,
                    label,
                    option_id,
                    style,
                ))
            })
            .collect::<Vec<_>>();

        let origin = state.native_approval_origin.clone().or_else(|| {
            bridge.capture_turn_origin(run.session_id(), agent_id, run.id())
        });
        let interaction = RuntimeInteraction::new(
            format!("antigravity-permission-{}", unix_epoch_ms()),
            agent_id,
            RuntimeInteractionKind::Permission,
            if is_user_question {
                RuntimeInteractionLevel::Info
            } else {
                RuntimeInteractionLevel::Warning
            },
            title,
            message,
            choices,
            None,
            None,
            None,
        )
        .with_native_origin(origin);
        let resolution = bridge.request_blocking(run.session_id(), interaction)?;
        if let Some(choice_id) = resolution
            .choice_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
        {
            return Ok(json!({
                "outcome": {
                    "outcome": "selected",
                    "optionId": choice_id,
                }
            }));
        }
        return Ok(json!({ "outcome": { "outcome": "cancelled" } }));
    }

    // No interaction bridge available: decline safely.
    if let Some(reject_id) = find_option_id_by_kind(options, "reject_once") {
        Ok(json!({
            "outcome": {
                "outcome": "selected",
                "optionId": reject_id,
            }
        }))
    } else {
        Ok(json!({ "outcome": { "outcome": "cancelled" } }))
    }
}

fn find_option_id_by_kind<'a>(options: &'a [Value], kind: &str) -> Option<&'a str> {
    options
        .iter()
        .find(|opt| opt.get("kind").and_then(Value::as_str) == Some(kind))
        .and_then(|opt| opt.get("optionId").and_then(Value::as_str))
        .map(str::trim)
        .filter(|id| !id.is_empty())
}

fn first_option_id(options: &[Value]) -> Option<&str> {
    options
        .iter()
        .filter_map(|opt| opt.get("optionId").and_then(Value::as_str))
        .map(str::trim)
        .find(|id| !id.is_empty())
}

fn emit_tool_update(update: &Value, batch: &mut ProviderPromptSignalBatch) {
    let tool_call_id = update
        .get("toolCallId")
        .and_then(Value::as_str)
        .unwrap_or("tool");
    let name = update
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| update.get("kind").and_then(Value::as_str))
        .unwrap_or("tool");
    let status = update
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("in_progress");
    let title = update.get("title").cloned().unwrap_or(Value::Null);
    let input = update
        .get("args")
        .or_else(|| update.get("rawInput"))
        .cloned()
        .unwrap_or(Value::Null);
    let output = update
        .get("rawOutput")
        .or_else(|| update.get("content"))
        .cloned()
        .unwrap_or(Value::Null);

    let payload = json!({
        "id": tool_call_id,
        "tool": name,
        "status": status,
        "title": title,
        "input": input,
        "output": output,
    });
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        batch.chunks.push(ProviderPromptChunk {
            kind: TerminalOutputKind::ProviderTool,
            merge_key: Some(format!("antigravity-tool:{tool_call_id}")),
            bytes,
        });
    }
}

fn extract_content_text(content: Option<&Value>) -> Option<String> {
    let content = content?;
    if let Some(text) = content.get("text").and_then(Value::as_str) {
        return Some(text.to_string());
    }
    if let Some(text) = content.as_str() {
        return Some(text.to_string());
    }
    if let Some(items) = content.as_array() {
        let mut combined = String::new();
        for item in items {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                combined.push_str(text);
            }
        }
        return (!combined.is_empty()).then_some(combined);
    }
    None
}

fn parse_usage(value: &Value) -> Option<ProviderRunTokenUsage> {
    let input = value
        .get("inputTokens")
        .or_else(|| value.get("input_tokens"))
        .and_then(Value::as_u64);
    let output = value
        .get("outputTokens")
        .or_else(|| value.get("output_tokens"))
        .and_then(Value::as_u64);
    let total = value
        .get("totalTokens")
        .or_else(|| value.get("total_tokens"))
        .and_then(Value::as_u64)
        .or_else(|| match (input, output) {
            (Some(i), Some(o)) => Some(i + o),
            _ => None,
        });
    if total.is_none() && input.is_none() && output.is_none() {
        return None;
    }
    Some(ProviderRunTokenUsage {
        total_tokens: total,
        last_tokens: output.or(total),
        context_tokens: total,
        context_window: None,
    })
}
