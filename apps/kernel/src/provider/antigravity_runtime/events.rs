use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::provider::{
    AgentPermissionLevel, ProviderAssistantCompletion, ProviderNativeInteractionBridge,
    ProviderPromptChunk, ProviderPromptSignalBatch, ProviderResumeState, ProviderRunTokenUsage,
    RuntimeProviderRun,
};
use crate::session::{unix_epoch_ms, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};
use crate::terminal::TerminalOutputKind;

use super::protocol::{current_config_value, send_request, send_response};
use super::state::{ActiveAntigravityPromptRetry, AntigravityRuntimeState};
use super::steer_hooks::{AntigravitySteerChannel, UnclaimedAntigravitySteer};

pub(super) fn apply_antigravity_message(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    message: Value,
    native_interaction_bridge: Option<&Arc<dyn ProviderNativeInteractionBridge>>,
    batch: &mut ProviderPromptSignalBatch,
) -> Result<(), DaemonError> {
    // 1. Server-initiated JSON-RPC request (has both `id` and `method`).
    if message.get("id").is_some() && message.get("method").and_then(Value::as_str).is_some() {
        if state.active_prompt_request_id.is_some() {
            if let Some(channel) = state.steer_channel.as_ref() {
                channel.clear_stop_allowed();
            }
            state.turn_watchdog.record_runtime_message(Instant::now());
        }
        let result = handle_server_request(run, state, &message, native_interaction_bridge, batch);
        if state.active_prompt_request_id.is_some() {
            state.turn_watchdog.record_runtime_message(Instant::now());
        }
        return result;
    }

    // 2. Response to our active `session/prompt` request.
    if let Some(id) = message.get("id").and_then(Value::as_u64) {
        if state.active_prompt_request_id == Some(id) {
            let was_cancelling = state.cancel_requested_at.take().is_some();
            state.active_prompt_request_id = None;
            state.active_prompt_retry = None;
            state.active_tool_ids.clear();
            state.turn_watchdog.settle();
            apply_prompt_response(state, &message, was_cancelling, batch);
        }
        return Ok(());
    }

    // 3. Notification (`session/update`).
    if message.get("method").and_then(Value::as_str) == Some("session/update") {
        if state.active_prompt_request_id.is_some() {
            state.turn_watchdog.record_runtime_message(Instant::now());
        }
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

    // Further active turn progress after a mid-turn Stop proves the turn did not end.
    if state.active_prompt_request_id.is_some()
        && matches!(
            kind,
            "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update"
        )
    {
        if let Some(channel) = state.steer_channel.as_ref() {
            channel.clear_stop_allowed();
        }
    }

    match kind {
        "agent_message_chunk" => {
            if let Some(text) = extract_content_text(update.get("content")) {
                if !text.is_empty() {
                    batch.chunks.push(ProviderPromptChunk {
                        kind: TerminalOutputKind::ProviderOutput,
                        merge_key: Some(format!("antigravity-output:{provider_run_id}:{turn_key}")),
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
            track_active_tool(state, update);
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
    was_cancelling: bool,
    batch: &mut ProviderPromptSignalBatch,
) {
    let has_error = message.get("error").is_some();
    let stop_reason = message
        .get("result")
        .and_then(|result| result.get("stopReason"))
        .and_then(Value::as_str);
    let provider_cancelled = stop_reason == Some("cancelled");

    if was_cancelling {
        if let Some(channel) = state.steer_channel.as_ref() {
            channel.clear_pending();
        }
    } else {
        let unclaimed = state
            .steer_channel
            .as_ref()
            .map(AntigravitySteerChannel::take_unclaimed_steers)
            .unwrap_or_default();
        if !unclaimed.is_empty() {
            if !has_error && !provider_cancelled {
                if let Some(usage) = message
                    .get("result")
                    .and_then(|result| result.get("usage"))
                    .and_then(parse_usage)
                {
                    batch.resolved_usage_tokens_total = usage.total_tokens;
                    batch.resolved_usage = Some(usage);
                }
                let prompt_blocks = build_unclaimed_steer_prompt_blocks(&unclaimed);
                if !prompt_blocks.is_empty() {
                    if let Some(session_id) = state.session_id.clone() {
                        if let Some(channel) = state.steer_channel.as_ref() {
                            channel.clear_stop_allowed();
                        }
                        match send_request(
                            state,
                            "session/prompt",
                            json!({
                                "sessionId": session_id,
                                "prompt": prompt_blocks.clone(),
                            }),
                        ) {
                            Ok(next_request_id) => {
                                state.active_prompt_request_id = Some(next_request_id);
                                state.active_prompt_retry = Some(ActiveAntigravityPromptRetry {
                                    prompt_blocks,
                                    hidden_system_context: String::new(),
                                    hidden_system_context_hash: None,
                                });
                                state.active_tool_ids.clear();
                                state.turn_watchdog.begin(Instant::now());
                                return;
                            }
                            Err(error) => {
                                report_undelivered_steers(
                                    batch,
                                    unclaimed.len(),
                                    Some(&error.to_string()),
                                );
                            }
                        }
                    } else {
                        report_undelivered_steers(
                            batch,
                            unclaimed.len(),
                            Some("Antigravity ACP session id was unavailable for continuation"),
                        );
                    }
                }
            } else {
                // Handled below alongside the turn error / cancellation notice.
                report_undelivered_steers(batch, unclaimed.len(), None);
            }
        }
    }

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
        if let Some(existing) = batch.terminal_failure.take() {
            batch.terminal_failure = Some(format!("{formatted}; {existing}"));
        } else {
            batch.terminal_failure = Some(formatted);
        }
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

pub(super) fn report_undelivered_steers(
    batch: &mut ProviderPromptSignalBatch,
    count: usize,
    detail: Option<&str>,
) {
    let noun = if count == 1 {
        "1 accepted steering message was"
    } else {
        "accepted steering messages were"
    };
    let summary = if count == 1 {
        format!("{noun} not delivered before the Antigravity turn ended")
    } else {
        format!("{count} {noun} not delivered before the Antigravity turn ended")
    };
    let full = match detail.map(str::trim).filter(|value| !value.is_empty()) {
        Some(reason) => format!("{summary} ({reason})"),
        None => summary,
    };
    batch.notices.push(full.clone());
    match batch.terminal_failure.take() {
        Some(existing) if !existing.trim().is_empty() => {
            batch.terminal_failure = Some(format!("{existing}; {full}"));
        }
        _ => {
            batch.terminal_failure = Some(full);
        }
    }
}

fn build_unclaimed_steer_prompt_blocks(steers: &[UnclaimedAntigravitySteer]) -> Vec<Value> {
    let mut parts = Vec::new();
    for steer in steers {
        let mut segment = String::new();
        if let Some(system) = steer
            .system_message
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            segment.push_str("<system_context>\n");
            segment.push_str(system);
            segment.push_str("\n</system_context>");
        }
        if !steer.user_message.is_empty() {
            if !segment.is_empty() {
                segment.push_str("\n\n");
            }
            segment.push_str(&steer.user_message);
        }
        if !segment.trim().is_empty() {
            parts.push(segment);
        }
    }
    if parts.is_empty() {
        Vec::new()
    } else {
        vec![json!({ "type": "text", "text": parts.join("\n\n") })]
    }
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
        let provider_title = tool_call.get("title").and_then(Value::as_str);
        let tool_name = tool_call
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("tool");
        let args_summary = tool_call
            .get("args")
            .or_else(|| tool_call.get("rawInput"))
            .and_then(|value| serde_json::to_string_pretty(value).ok())
            .unwrap_or_default();

        let (choices, choice_to_option_id) =
            build_antigravity_interaction_choices(options, is_user_question);

        let origin = state
            .native_approval_origin
            .clone()
            .or_else(|| bridge.capture_turn_origin(run.session_id(), agent_id, run.id()));
        let interaction = if is_user_question {
            crate::runtime::state::antigravity_native_question_card(
                agent_id,
                provider_title,
                choices,
                origin,
            )
        } else {
            crate::runtime::state::antigravity_native_permission_card(
                agent_id,
                provider_title,
                tool_name,
                &args_summary,
                choices,
                origin,
            )
        };
        let resolution = bridge.request_blocking(run.session_id(), interaction)?;
        if let Some(choice_id) = resolution
            .choice_id
            .as_deref()
            .filter(|id| !id.trim().is_empty())
        {
            if let Some(option_id) = choice_to_option_id.get(choice_id) {
                return Ok(json!({
                    "outcome": {
                        "outcome": "selected",
                        "optionId": option_id,
                    }
                }));
            }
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

fn build_antigravity_interaction_choices(
    options: &[Value],
    is_user_question: bool,
) -> (Vec<RuntimeInteractionChoice>, BTreeMap<String, String>) {
    let mut choices = Vec::new();
    let mut choice_to_option_id = BTreeMap::new();
    for (index, opt) in options.iter().enumerate() {
        let Some(option_id) = opt
            .get("optionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let label = opt
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(option_id);
        let kind = opt.get("kind").and_then(Value::as_str);
        let style = match kind {
            Some("allow_once") => Some(RuntimeInteractionChoiceStyle::Primary),
            Some("allow_always") => Some(RuntimeInteractionChoiceStyle::Secondary),
            Some("reject_once" | "reject_always") => Some(RuntimeInteractionChoiceStyle::Danger),
            _ => Some(RuntimeInteractionChoiceStyle::Secondary),
        };
        let preferred_id = if is_user_question {
            option_id.to_string()
        } else {
            match kind {
                Some("allow_once") => "allow_once".to_string(),
                Some("allow_always") => "allow_session".to_string(),
                Some("reject_once") => "deny".to_string(),
                Some("reject_always") => "deny_always".to_string(),
                _ => option_id.to_string(),
            }
        };
        let choice_id = if !choice_to_option_id.contains_key(&preferred_id) {
            preferred_id
        } else if !choice_to_option_id.contains_key(option_id) {
            option_id.to_string()
        } else {
            format!("{preferred_id}-{index}")
        };
        choice_to_option_id.insert(choice_id.clone(), option_id.to_string());
        choices.push(RuntimeInteractionChoice::new(
            choice_id.clone(),
            label,
            choice_id,
            style,
        ));
    }
    (choices, choice_to_option_id)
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

fn is_terminal_tool_status(status: &str) -> bool {
    matches!(
        status.to_ascii_lowercase().as_str(),
        "completed" | "failed" | "cancelled" | "canceled" | "error" | "denied" | "rejected"
    )
}

fn track_active_tool(state: &mut AntigravityRuntimeState, update: &Value) {
    let Some(tool_call_id) = update
        .get("toolCallId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return;
    };
    let status = update
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("in_progress");
    if is_terminal_tool_status(status) {
        state.active_tool_ids.remove(tool_call_id);
    } else {
        state.active_tool_ids.insert(tool_call_id.to_string());
    }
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
        accounting: None,
        turn_accounting: None,
        total_tokens: total,
        last_tokens: output.or(total),
        context_tokens: total,
        context_window: None,
    })
}
