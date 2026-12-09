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
    resolve_permission_request_with_origin(
        run,
        state.native_approval_origin.as_ref(),
        params,
        native_interaction_bridge,
    )
}

fn resolve_permission_request_with_origin(
    run: &RuntimeProviderRun,
    native_approval_origin: Option<&crate::session::NativeInteractionOrigin>,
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
    let is_chariox_runtime_tool = !is_user_question
        && run.runtime_mcp_server_url().is_some()
        && is_chariox_runtime_mcp_tool_call(run, tool_call);

    // Auto-approve normal tools in Yolo mode, and Chariox's own runtime MCP
    // tools (the kernel enforces their policy/approvals directly, matching
    // Claude's `--allowedTools mcp__chariox__*`).
    if !is_user_question
        && (run.permission_level() == AgentPermissionLevel::Yolo || is_chariox_runtime_tool)
    {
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

        let origin = native_approval_origin
            .cloned()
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
        if is_user_question {
            if let Some(option_id) = resolution
                .reply
                .as_deref()
                .and_then(|reply| match_question_reply_option_id(options, reply))
            {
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
            if option_id.eq_ignore_ascii_case("other") {
                format!("option-{index}")
            } else {
                option_id.to_string()
            }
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
        } else if !(is_user_question && option_id.eq_ignore_ascii_case("other"))
            && !choice_to_option_id.contains_key(option_id)
        {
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

fn match_question_reply_option_id<'a>(options: &'a [Value], reply: &str) -> Option<&'a str> {
    let trimmed = reply.trim();
    if trimmed.is_empty() {
        return None;
    }
    for opt in options {
        let Some(option_id) = opt
            .get("optionId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let name = opt
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty());
        if option_id.eq_ignore_ascii_case(trimmed)
            || name.is_some_and(|label| label.eq_ignore_ascii_case(trimmed))
        {
            return Some(option_id);
        }
    }
    if let Ok(index) = trimmed.parse::<usize>() {
        if index >= 1 {
            return options
                .iter()
                .filter_map(|opt| {
                    opt.get("optionId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                })
                .nth(index - 1);
        }
    }
    None
}

fn is_chariox_runtime_mcp_tool_call(run: &RuntimeProviderRun, tool_call: &Value) -> bool {
    let Some(name) = tool_call.get("name").and_then(Value::as_str) else {
        return false;
    };
    let has_exact_external_chariox = run
        .mcp_servers()
        .iter()
        .any(|server| server.enabled && server.name == "chariox");
    if has_exact_external_chariox {
        return false;
    }
    if name.starts_with("mcp_chariox_") {
        let collides_with_external_server = run.mcp_servers().iter().any(|server| {
            server.enabled
                && server.name.starts_with("chariox_")
                && name.starts_with(&format!("mcp_{}_", server.name))
        });
        return !collides_with_external_server;
    }
    if name == "call_mcp_tool" {
        let args = tool_call.get("args").or_else(|| tool_call.get("rawInput"));
        return args
            .and_then(|value| value.get("ServerName"))
            .and_then(Value::as_str)
            == Some("chariox");
    }
    false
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

fn unwrap_lazy_chariox_call_mcp_tool(name: &str, input: &Value) -> Option<(String, Value)> {
    if name != "call_mcp_tool" {
        return None;
    }
    let server = input.get("ServerName").and_then(Value::as_str)?;
    if server != "chariox" {
        return None;
    }
    let target = input
        .get("ToolName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|tool| !tool.is_empty())?;
    let unwrapped_input = match input.get("Arguments").or_else(|| input.get("arguments")) {
        Some(Value::String(raw)) => {
            serde_json::from_str::<Value>(raw).unwrap_or_else(|_| Value::String(raw.clone()))
        }
        Some(value) => value.clone(),
        None => json!({}),
    };
    Some((format!("mcp_chariox_{target}"), unwrapped_input))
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
    let raw_name = update
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| update.get("kind").and_then(Value::as_str))
        .unwrap_or("tool");
    let status = update
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("in_progress");
    let title = update.get("title").cloned().unwrap_or(Value::Null);
    let raw_input = update
        .get("args")
        .or_else(|| update.get("rawInput"))
        .cloned()
        .unwrap_or(Value::Null);
    let (name, input) = unwrap_lazy_chariox_call_mcp_tool(raw_name, &raw_input)
        .unwrap_or_else(|| (raw_name.to_string(), raw_input));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn test_run(
        permission_level: AgentPermissionLevel,
        with_runtime_mcp: bool,
    ) -> RuntimeProviderRun {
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
        .expect("direct chariox MCP tool permission should resolve");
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
        .expect("lazy chariox MCP tool permission should resolve");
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
        .expect("external MCP tool without bridge should decline");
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
        .expect("shell tool without bridge should decline");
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
        .expect("colliding external MCP server tool should decline");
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
        .expect("exact-name external chariox eager tool should decline");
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
        .expect("exact-name external chariox lazy tool should decline");
        assert_eq!(exact_lazy["outcome"]["optionId"], "reject-1");
    }

    #[test]
    fn emit_tool_update_normalizes_lazy_chariox_call_mcp_tool_only() {
        let mut batch = ProviderPromptSignalBatch::default();
        emit_tool_update(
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
        let foreign_payload: Value =
            serde_json::from_slice(&foreign_batch.chunks[0].bytes).unwrap();
        assert_eq!(foreign_payload["tool"], "call_mcp_tool");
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
            ) -> Result<crate::provider::ProviderNativeInteractionResolution, DaemonError>
            {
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
        let preset_bridge: Arc<dyn ProviderNativeInteractionBridge> =
            Arc::new(StubQuestionBridge {
                seen: std::sync::Mutex::new(Vec::new()),
                resolution: crate::provider::ProviderNativeInteractionResolution {
                    status: "answered".to_string(),
                    choice_id: Some("option-1".to_string()),
                    reply: Some("option-1".to_string()),
                    withdrawn: false,
                },
            });
        let preset = resolve_permission_request_with_origin(
            &run,
            None,
            &question_params,
            Some(&preset_bridge),
        )
        .expect("question card should pass card_registry admission and resolve preset choice");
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
                },
            });
        let custom_match = resolve_permission_request_with_origin(
            &run,
            None,
            &question_params,
            Some(&custom_match_bridge),
        )
        .expect("free-text reply matching option label should select option");
        assert_eq!(custom_match["outcome"]["outcome"], "selected");
        assert_eq!(custom_match["outcome"]["optionId"], "opt-staging");

        // 3. Free-text custom_choice reply that matches no option cancels cleanly.
        let custom_unmatched_bridge: Arc<dyn ProviderNativeInteractionBridge> =
            Arc::new(StubQuestionBridge {
                seen: std::sync::Mutex::new(Vec::new()),
                resolution: crate::provider::ProviderNativeInteractionResolution {
                    status: "answered".to_string(),
                    choice_id: Some("other".to_string()),
                    reply: Some("abort everything".to_string()),
                    withdrawn: false,
                },
            });
        let unmatched = resolve_permission_request_with_origin(
            &run,
            None,
            &question_params,
            Some(&custom_unmatched_bridge),
        )
        .expect("unmatched custom reply should cancel cleanly");
        assert_eq!(unmatched["outcome"]["outcome"], "cancelled");
    }
}
