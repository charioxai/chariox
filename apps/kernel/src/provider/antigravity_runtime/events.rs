use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::prompt_assembly::PromptEnvelope;
use crate::provider::{
    AgentPermissionLevel, ModelTurnUsage, ProviderAssistantCompletion,
    ProviderNativeInteractionBridge, ProviderPromptChunk, ProviderPromptSignalBatch,
    ProviderResumeState, ProviderRunTokenUsage, RuntimeProviderRun,
};
use crate::session::{unix_epoch_ms, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle};
use crate::terminal::TerminalOutputKind;
use crate::usage_accounting::{antigravity_usage, Usage as AccountingUsage};

use super::protocol::{current_config_value, send_request, send_response};
use super::state::{
    ActiveAntigravityPromptRetry, AntigravityRuntimeState, AntigravityToolCallMeta,
};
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
                channel.clear_continuation_paused();
            }
            state.steer_rejected_while_paused_at = None;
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
            let previous_retry = state.active_prompt_retry.take();
            state.active_prompt_request_id = None;
            state.active_tool_ids.clear();
            state.turn_emitted_assistant_output = false;
            state.turn_segments.reset();
            state.turn_watchdog.settle();
            if let Some(channel) = state.steer_channel.as_ref() {
                channel.clear_continuation_paused();
            }
            state.steer_rejected_while_paused_at = None;
            apply_prompt_response(run, state, &message, was_cancelling, previous_retry, batch);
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

    // Only real turn progress resets the stall watchdog, clears Stop fences, or marks
    // provider_activity. Session metadata notifications (`config_option_update`,
    // `available_commands_update`, `session_info_update`) and trailing non-terminal updates for
    // already-superseded background tools must not mask a silent stall.
    let turn_progress = is_turn_progress_session_update(state, kind, update);
    if turn_progress {
        batch.provider_activity = true;
        if state.active_prompt_request_id.is_some() {
            state.turn_watchdog.record_runtime_message(Instant::now());
        }
    }

    let turn_key = state
        .active_prompt_request_id
        .unwrap_or(state.result_number);

    // Further active turn progress after a mid-turn Stop proves the turn did not end.
    if turn_progress
        && state.active_prompt_request_id.is_some()
        && matches!(
            kind,
            "agent_message_chunk" | "agent_thought_chunk" | "tool_call" | "tool_call_update"
        )
    {
        if let Some(channel) = state.steer_channel.as_ref() {
            channel.clear_stop_allowed();
            channel.clear_continuation_paused();
        }
        state.steer_rejected_while_paused_at = None;
    }

    match kind {
        "agent_message_chunk" => {
            if let Some(text) = extract_content_text(update.get("content")) {
                if !text.is_empty() {
                    reconcile_superseded_active_tools(state, batch);
                    if !state.turn_emitted_assistant_output {
                        if let Some(provider_error) = extract_antigravity_warning_error(&text) {
                            batch.explicit_provider_error = true;
                            if let Some(existing) = batch.terminal_failure.take() {
                                batch.terminal_failure =
                                    Some(format!("{provider_error}; {existing}"));
                            } else {
                                batch.terminal_failure = Some(provider_error);
                            }
                            return;
                        }
                    }
                    if !text.trim().is_empty() {
                        let first_output = !state.turn_emitted_assistant_output;
                        state.turn_emitted_assistant_output = true;
                        state.turn_error_banner = agy_error_banner(&text).or_else(|| {
                            first_output
                                .then(|| agy_standalone_error_banner(&text))
                                .flatten()
                        });
                    }
                    let merge_key = state
                        .turn_segments
                        .next_output_merge_key(provider_run_id, turn_key);
                    batch.chunks.push(ProviderPromptChunk {
                        kind: TerminalOutputKind::ProviderOutput,
                        merge_key: Some(merge_key),
                        bytes: text.into_bytes(),
                    });
                }
            }
        }
        "agent_thought_chunk" => {
            if let Some(text) = extract_content_text(update.get("content")) {
                if !text.is_empty() {
                    state.turn_error_banner = None;
                    reconcile_superseded_active_tools(state, batch);
                    let merge_key = state
                        .turn_segments
                        .next_reasoning_merge_key(provider_run_id, turn_key);
                    batch.chunks.push(ProviderPromptChunk {
                        kind: TerminalOutputKind::ProviderReasoning,
                        merge_key: Some(merge_key),
                        bytes: text.into_bytes(),
                    });
                }
            }
        }
        "tool_call" | "tool_call_update" => {
            state.turn_error_banner = None;
            state.turn_segments.mark_interleaved_event();
            track_active_tool(state, kind, update);
            emit_tool_update(&mut state.tool_calls, update, batch);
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
            if let Some(window) = size.filter(|value| *value > 0) {
                state.last_context_window = Some(window);
            }
            if let Some(total) = used.filter(|value| *value > 0) {
                batch.resolved_usage_tokens_total = Some(total);
                let usage = batch.resolved_usage.get_or_insert_with(Default::default);
                usage.total_tokens = Some(total);
                usage.context_tokens = Some(total);
                if let Some(window) = size
                    .filter(|value| *value > 0)
                    .or(state.last_context_window)
                {
                    usage.context_window = Some(window);
                }
            }
        }
        _ => {}
    }
}

fn apply_prompt_response(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    message: &Value,
    was_cancelling: bool,
    previous_retry: Option<ActiveAntigravityPromptRetry>,
    batch: &mut ProviderPromptSignalBatch,
) {
    let stop_reason = message
        .get("result")
        .and_then(|result| result.get("stopReason"))
        .and_then(Value::as_str);
    let provider_cancelled = stop_reason == Some("cancelled");
    let error_banner = state
        .turn_error_banner
        .take()
        .filter(|_| !provider_cancelled && !was_cancelling);
    let has_error = message.get("error").is_some() || error_banner.is_some();

    if has_error || provider_cancelled || was_cancelling {
        state.pending_hidden_base = None;
    } else if message.get("result").is_some() {
        if let Some(delivered) = state.pending_hidden_base.take() {
            state.delivered_hidden_base = Some(delivered);
        }
    }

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
                if let Some(usage_value) =
                    message.get("result").and_then(|result| result.get("usage"))
                {
                    record_prompt_usage(run, state, usage_value, batch);
                }
                let prompt_blocks = build_unclaimed_steer_prompt_blocks(&unclaimed);
                if !prompt_blocks.is_empty() {
                    if let Some(session_id) = state.session_id.clone() {
                        if let Some(channel) = state.steer_channel.as_ref() {
                            channel.clear_stop_allowed();
                            channel.clear_continuation_paused();
                        }
                        state.steer_rejected_while_paused_at = None;
                        match send_request(
                            state,
                            "session/prompt",
                            json!({
                                "sessionId": session_id,
                                "prompt": prompt_blocks.clone(),
                            }),
                        ) {
                            Ok(next_request_id) => {
                                let (
                                    session_append_context,
                                    session_append_hash,
                                    hidden_base,
                                    pending_hidden_base,
                                ) = previous_retry
                                    .map(|retry| {
                                        (
                                            retry.session_append_context,
                                            retry.session_append_hash,
                                            retry.hidden_base,
                                            retry.pending_hidden_base,
                                        )
                                    })
                                    .unwrap_or_default();
                                state.active_prompt_request_id = Some(next_request_id);
                                state.active_prompt_retry = Some(ActiveAntigravityPromptRetry {
                                    prompt_blocks,
                                    session_append_context,
                                    session_append_hash,
                                    hidden_base,
                                    pending_hidden_base,
                                });
                                state.active_tool_ids.clear();
                                state.turn_emitted_assistant_output = false;
                                state.turn_segments.reset();
                                state.turn_watchdog.begin(Instant::now());
                                return;
                            }
                            Err(error) => {
                                crate::logging::warn_with_fields(
                                    "daemon.provider.antigravity",
                                    "failed to deliver Antigravity steering continuation prompt",
                                    serde_json::json!({
                                        "provider_run_id": run.id(),
                                        "unclaimed_steers": unclaimed.len(),
                                        "error": error.to_string(),
                                    }),
                                );
                                report_undelivered_steers(batch, unclaimed.len(), None);
                            }
                        }
                    } else {
                        crate::logging::warn_with_fields(
                            "daemon.provider.antigravity",
                            "Antigravity ACP session id was unavailable for steering continuation",
                            serde_json::json!({
                                "provider_run_id": run.id(),
                                "unclaimed_steers": unclaimed.len(),
                            }),
                        );
                        report_undelivered_steers(batch, unclaimed.len(), None);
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
        batch.explicit_provider_error = true;
        if let Some(existing) = batch.terminal_failure.take() {
            batch.terminal_failure = Some(format!("{formatted}; {existing}"));
        } else {
            batch.terminal_failure = Some(formatted);
        }
    } else if let Some(banner) = error_banner {
        batch.explicit_provider_error = true;
        batch.terminal_failure = Some(match batch.terminal_failure.take() {
            Some(existing) => format!("{banner}; {existing}"),
            None => banner,
        });
    } else if let Some(result) = message.get("result") {
        if let Some(usage_value) = result.get("usage") {
            record_prompt_usage(run, state, usage_value, batch);
        }
    }

    state.active_prompt_accounting = None;
    state.active_prompt_model_usage.clear();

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
    state.tool_calls.clear();
    batch.completions.push(ProviderAssistantCompletion {
        message_id,
        completed_at_ms: unix_epoch_ms(),
    });
    batch.prompt_completed = true;
}

/// Recognizes `agy acp` API failure notices emitted inside `agent_message_chunk`
/// (e.g. `\n⚠ NOT_FOUND (code 404): Requested entity was not found`) before normal
/// assistant text so they are classified by `TurnOutcome` instead of shown raw.
fn extract_antigravity_warning_error(text: &str) -> Option<String> {
    let rest = strip_warning_banner_prefix(text.trim())?;
    if is_antigravity_api_status_error(&rest) {
        Some(rest)
    } else {
        None
    }
}

fn is_antigravity_api_status_error(text: &str) -> bool {
    let mut parts = text.splitn(2, ' ');
    let code = parts.next().unwrap_or_default().trim_end_matches(':');
    let after = parts.next().unwrap_or_default().trim_start();
    let is_status_token = !code.is_empty()
        && code.len() <= 32
        && code
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte == b'_')
        && matches!(
            code,
            "NOT_FOUND"
                | "UNAUTHENTICATED"
                | "PERMISSION_DENIED"
                | "RESOURCE_EXHAUSTED"
                | "INVALID_ARGUMENT"
                | "FAILED_PRECONDITION"
                | "UNAVAILABLE"
                | "DEADLINE_EXCEEDED"
                | "INTERNAL"
                | "ABORTED"
                | "UNKNOWN"
        );
    is_status_token && (after.starts_with("(code ") || after.contains("code "))
}

pub(super) fn report_undelivered_steers(
    batch: &mut ProviderPromptSignalBatch,
    count: usize,
    detail: Option<&str>,
) {
    let summary = if count == 1 {
        "1 follow-up message was not delivered before Antigravity stopped".to_string()
    } else {
        format!("{count} follow-up messages were not delivered before Antigravity stopped")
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
        let resolution =
            resolve_permission_request(run, state, &params, native_interaction_bridge)?;
        if let Some(answer) = resolution.typed_answer.as_deref() {
            deliver_typed_question_answer(run, state, answer, batch);
        }
        send_response(state, &request_id, resolution.response)?;
        return Ok(());
    }

    crate::logging::warn_with_fields(
        "daemon.provider.antigravity",
        "Antigravity sent an unsupported ACP client request",
        serde_json::json!({
            "provider_run_id": run.id(),
            "method": method,
        }),
    );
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

/// What the kernel answers a `session/request_permission` with. ACP can only carry a chosen
/// option back, so a typed answer to a native Question that names no option travels on as a
/// steering message in `typed_answer`, and the request itself is answered as cancelled.
struct PermissionResolution {
    response: Value,
    typed_answer: Option<String>,
}

impl PermissionResolution {
    fn answered(response: Value) -> Self {
        Self {
            response,
            typed_answer: None,
        }
    }
}

/// Queues the person's typed answer as a steering message before the question is answered as
/// cancelled, so the agent reads it at its next hook or in the turn's continuation prompt.
fn deliver_typed_question_answer(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    answer: &str,
    batch: &mut ProviderPromptSignalBatch,
) {
    let mut envelope = PromptEnvelope::new(answer, "", Vec::new(), Default::default());
    envelope.steering = true;
    let delivered = state
        .steer_channel
        .as_mut()
        .is_some_and(|channel| channel.enqueue_steer(run.id(), &envelope).is_ok());
    if !delivered {
        batch.notices.push(
            "Antigravity could not take the typed answer to its question. Send the answer as a message."
                .to_string(),
        );
    }
}

fn resolve_permission_request(
    run: &RuntimeProviderRun,
    state: &AntigravityRuntimeState,
    params: &Value,
    native_interaction_bridge: Option<&Arc<dyn ProviderNativeInteractionBridge>>,
) -> Result<PermissionResolution, DaemonError> {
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
) -> Result<PermissionResolution, DaemonError> {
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
            return Ok(PermissionResolution::answered(json!({
                "outcome": {
                    "outcome": "selected",
                    "optionId": option_id,
                }
            })));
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
                return Ok(PermissionResolution::answered(json!({
                    "outcome": {
                        "outcome": "selected",
                        "optionId": option_id,
                    }
                })));
            }
        }
        let cancelled = json!({ "outcome": { "outcome": "cancelled" } });
        if is_user_question {
            let reply = resolution
                .reply
                .as_deref()
                .map(str::trim)
                .filter(|reply| !reply.is_empty());
            if let Some(option_id) =
                reply.and_then(|reply| match_question_reply_option_id(options, reply))
            {
                return Ok(PermissionResolution::answered(json!({
                    "outcome": {
                        "outcome": "selected",
                        "optionId": option_id,
                    }
                })));
            }
            if let Some(reply) = reply.filter(|_| !resolution.withdrawn) {
                let question = provider_title.unwrap_or("your question");
                return Ok(PermissionResolution {
                    response: cancelled,
                    typed_answer: Some(format!(
                        "The person answered your question \"{question}\" with their own text instead of one of the options: {reply}"
                    )),
                });
            }
        }
        return Ok(PermissionResolution::answered(cancelled));
    }

    // No interaction bridge available: decline safely.
    if let Some(reject_id) = find_option_id_by_kind(options, "reject_once") {
        Ok(PermissionResolution::answered(json!({
            "outcome": {
                "outcome": "selected",
                "optionId": reject_id,
            }
        })))
    } else {
        Ok(PermissionResolution::answered(
            json!({ "outcome": { "outcome": "cancelled" } }),
        ))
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
        status.trim().to_ascii_lowercase().as_str(),
        "completed"
            | "complete"
            | "done"
            | "succeeded"
            | "success"
            | "finished"
            | "failed"
            | "failure"
            | "cancelled"
            | "canceled"
            | "aborted"
            | "error"
            | "errored"
            | "denied"
            | "rejected"
            | "timed_out"
            | "timeout"
    )
}

fn is_superseded_tool_update(state: &AntigravityRuntimeState, update: &Value) -> bool {
    update
        .get("toolCallId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .and_then(|id| state.tool_calls.get(id))
        .is_some_and(|meta| meta.superseded)
}

fn is_terminal_tool_update(update: &Value) -> bool {
    update
        .get("status")
        .and_then(Value::as_str)
        .map(str::trim)
        .is_some_and(is_terminal_tool_status)
}

fn is_turn_progress_session_update(
    state: &AntigravityRuntimeState,
    kind: &str,
    update: &Value,
) -> bool {
    match kind {
        "agent_message_chunk" | "agent_thought_chunk" => {
            extract_content_text(update.get("content")).is_some_and(|text| !text.is_empty())
        }
        "usage_update" => true,
        "tool_call" => !is_superseded_tool_update(state, update),
        "tool_call_update" => {
            !is_superseded_tool_update(state, update) || is_terminal_tool_update(update)
        }
        _ => false,
    }
}

fn is_background_capable_tool(name: &str) -> bool {
    let lower_name = name.to_ascii_lowercase();
    matches!(
        lower_name.as_str(),
        "run_command" | "invoke_subagent" | "run_workflow" | "schedule" | "swarm"
    ) || lower_name.ends_with(":run_command")
        || lower_name.ends_with(":invoke_subagent")
        || lower_name.ends_with(":run_workflow")
        || lower_name.ends_with(":schedule")
        || lower_name.ends_with(":swarm")
}

/// When `agy acp` backgrounds a `run_command` after `WaitMsBeforeAsync`, it keeps that tool call
/// in `status: "in_progress"` without emitting a `completed` `tool_call_update` when control
/// returns to the model. Later model generation (`agent_thought_chunk` / `agent_message_chunk`)
/// or a non-final `Stop` (`continuation-paused`) proves every earlier still-open tool call has
/// already returned to the model, so clear it from `active_tool_ids` and close its active-tool
/// row so neither the adapter watchdog nor the kernel provider-stall detector is permanently
/// suppressed.
pub(super) fn reconcile_superseded_active_tools(
    state: &mut AntigravityRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
) {
    if state.active_tool_ids.is_empty() {
        return;
    }
    let now_ms = unix_epoch_ms();
    let superseded_ids: Vec<String> = std::mem::take(&mut state.active_tool_ids)
        .into_iter()
        .collect();
    for tool_call_id in superseded_ids {
        let Some(meta) = state.tool_calls.get_mut(&tool_call_id) else {
            continue;
        };
        meta.superseded = true;
        let mut payload = json!({
            "id": tool_call_id,
            "tool": meta.name,
            "status": "completed",
            "title": meta.title,
            "input": meta.input,
            "output": Value::Null,
            "started_at_ms": meta.started_at_ms,
            "finished_at_ms": now_ms,
        });
        if is_background_capable_tool(&meta.name) {
            payload["background"] = Value::Bool(true);
        }
        if let Ok(bytes) = serde_json::to_vec(&payload) {
            batch.chunks.push(ProviderPromptChunk {
                kind: TerminalOutputKind::ProviderTool,
                merge_key: Some(format!("antigravity-tool:{tool_call_id}")),
                bytes,
            });
        }
    }
}

fn track_active_tool(state: &mut AntigravityRuntimeState, kind: &str, update: &Value) {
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
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let superseded = state
        .tool_calls
        .get(tool_call_id)
        .is_some_and(|meta| meta.superseded);
    match (kind, status) {
        (_, Some(status)) if is_terminal_tool_status(status) => {
            state.active_tool_ids.remove(tool_call_id);
        }
        // A tool already superseded by later model generation or non-final Stop must not
        // re-enter `active_tool_ids` on trailing non-terminal `tool_call_update` frames.
        (_, Some(_)) if superseded => {}
        (_, Some(_)) => {
            state.active_tool_ids.insert(tool_call_id.to_string());
        }
        ("tool_call", None) if superseded => {}
        ("tool_call", None) => {
            state.active_tool_ids.insert(tool_call_id.to_string());
        }
        // ACP `tool_call_update` frames may carry trailing content/diff updates
        // without repeating `status`; never re-insert a completed tool id.
        (_, None) => {}
    }
}

fn emit_tool_update(
    tool_calls: &mut BTreeMap<String, AntigravityToolCallMeta>,
    update: &Value,
    batch: &mut ProviderPromptSignalBatch,
) {
    let tool_call_id = update
        .get("toolCallId")
        .and_then(Value::as_str)
        .unwrap_or("tool");
    let explicit_name = update
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| update.get("kind").and_then(Value::as_str))
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let explicit_title = update.get("title").filter(|value| !value.is_null());
    let explicit_input = update
        .get("args")
        .or_else(|| update.get("rawInput"))
        .filter(|value| !value.is_null());
    // A lazy `call_mcp_tool` on the chariox server is shown as the Chariox tool it calls.
    let unwrapped = explicit_name
        .zip(explicit_input)
        .and_then(|(name, input)| unwrap_lazy_chariox_call_mcp_tool(name, input));
    let (explicit_name, explicit_input) = match unwrapped {
        Some((name, input)) => (Some(name), Some(input)),
        None => (explicit_name.map(str::to_string), explicit_input.cloned()),
    };
    let now_ms = unix_epoch_ms();
    let meta = tool_calls
        .entry(tool_call_id.to_string())
        .or_insert_with(|| AntigravityToolCallMeta {
            name: explicit_name.as_deref().unwrap_or("tool").to_string(),
            title: explicit_title.cloned().unwrap_or(Value::Null),
            input: explicit_input.clone().unwrap_or(Value::Null),
            started_at_ms: now_ms,
            background: false,
            superseded: false,
        });
    if let Some(name) = explicit_name {
        // Keep a specific tool name over a generic ACP kind when tool_call_update omits `name`,
        // and the unwrapped Chariox tool over a later bare `call_mcp_tool` without its arguments.
        let keeps_unwrapped = name == "call_mcp_tool" && meta.name.starts_with("mcp_chariox_");
        if (update.get("name").and_then(Value::as_str).is_some() || meta.name == "tool")
            && !keeps_unwrapped
        {
            meta.name = name;
        }
    }
    if let Some(title) = explicit_title {
        meta.title = title.clone();
    }
    if let Some(input) = explicit_input {
        meta.input = input;
    }
    let name = meta.name.clone();
    let title = meta.title.clone();
    let input = meta.input.clone();
    let started_at_ms = meta.started_at_ms;
    let superseded = meta.superseded;
    let raw_status = update
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("in_progress");
    // Do not re-open `ActivePromptState.active_tools` if ACP emits a trailing non-terminal
    // update for a backgrounded tool already superseded by later model generation or Stop.
    let status = if superseded && !is_terminal_tool_status(raw_status) {
        "completed"
    } else {
        raw_status
    };
    let output = update
        .get("rawOutput")
        .or_else(|| update.get("content"))
        .cloned()
        .unwrap_or(Value::Null);

    let normalized_status = status.to_ascii_lowercase();
    let succeeded = matches!(
        normalized_status.as_str(),
        "completed" | "complete" | "succeeded" | "success"
    );
    let background = !superseded
        && (meta.background
            || (succeeded && antigravity_launches_background_work(&name, &input, &output)));
    if background {
        meta.background = true;
    }

    let mut payload = json!({
        "id": tool_call_id,
        "tool": name,
        "status": status,
        "title": title,
        "input": input,
        "output": output,
        "started_at_ms": started_at_ms,
    });
    if superseded && !is_terminal_tool_status(raw_status) {
        payload["finished_at_ms"] = json!(now_ms);
        if is_background_capable_tool(&name) {
            payload["background"] = Value::Bool(true);
        }
    }
    if background {
        payload["background"] = Value::Bool(true);
        // Antigravity ACP never sends a subsequent tool_call_update with `finished_at_ms` when
        // background subagents/commands/timers end; mark it ephemeral so resuming turn progress
        // clears it instead of masking later stalls for the rest of the turn.
        payload["ephemeral_background"] = Value::Bool(true);
        payload["finished_at_ms"] = if succeeded
            || matches!(
                normalized_status.as_str(),
                "pending"
                    | "queued"
                    | "started"
                    | "running"
                    | "in_progress"
                    | "in-progress"
                    | "inprogress"
                    | "executing"
                    | "waiting"
            ) {
            Value::Null
        } else {
            json!(now_ms)
        };
    }
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        batch.chunks.push(ProviderPromptChunk {
            kind: TerminalOutputKind::ProviderTool,
            merge_key: Some(format!("antigravity-tool:{tool_call_id}")),
            bytes,
        });
    }
}

/// Antigravity ACP tools whose launch RPC returns `completed` immediately while ACP keeps
/// `session/prompt` open waiting for the subagent, background command, workflow, or timer.
fn antigravity_launches_background_work(name: &str, input: &Value, output: &Value) -> bool {
    let lower_name = name.to_ascii_lowercase();
    let is_subagent = lower_name == "invoke_subagent"
        || lower_name.ends_with(":invoke_subagent")
        || lower_name == "schedule"
        || lower_name.ends_with(":schedule");
    if is_subagent {
        return true;
    }
    if lower_name == "swarm" || lower_name.ends_with(":swarm") {
        return input
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(|action| action.eq_ignore_ascii_case("add"));
    }
    if lower_name == "run_workflow" || lower_name.ends_with(":run_workflow") {
        return output_indicates_background(output)
            || input
                .get("WaitMsBeforeAsync")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                == 0;
    }
    if lower_name == "run_command" || lower_name.ends_with(":run_command") {
        return output_indicates_background(output);
    }
    false
}

fn output_indicates_background(output: &Value) -> bool {
    if let Some(obj) = output.as_object() {
        if obj.get("background").and_then(Value::as_bool) == Some(true)
            || obj.get("isBackground").and_then(Value::as_bool) == Some(true)
            || obj.get("taskId").and_then(Value::as_str).is_some()
            || obj.get("task_id").and_then(Value::as_str).is_some()
        {
            return true;
        }
    }
    let text = output
        .as_str()
        .map(str::to_owned)
        .or_else(|| extract_content_text(Some(output)))
        .or_else(|| serde_json::to_string(output).ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    text.contains("running as a background task")
        || text.contains("running in the background")
        || text.contains("background task with task id")
}

/// The message of `agy acp`'s error banner, which it writes as one `"\n⚠ {message}\n"` chunk
/// (allowing `\r\n` and optional emoji variation selector `⚠️`). Only a whole chunk of that shape
/// counts after prior output, so prose that quotes a banner still completes its turn.
fn agy_error_banner(text: &str) -> Option<String> {
    let normalized = text.replace("\r\n", "\n");
    let body = normalized.strip_prefix('\n')?.strip_suffix('\n')?;
    strip_warning_banner_prefix(body)
}

/// When the very first non-empty chunk of a turn is a standalone `⚠ <message>` quota/capacity or
/// verification banner without surrounding newlines, treat it as an error banner unless normal
/// assistant prose follows later in the same turn.
fn agy_standalone_error_banner(text: &str) -> Option<String> {
    let message = strip_warning_banner_prefix(text.trim())?;
    let lowered = message.to_ascii_lowercase();
    let is_quota_or_verify = crate::provider::prompt_signals::text_reports_resource_limit(&message)
        || lowered.contains("verification required")
        || lowered.contains("verify your account");
    is_quota_or_verify.then_some(message)
}

fn strip_warning_banner_prefix(text: &str) -> Option<String> {
    let after_symbol = text.strip_prefix('⚠')?;
    let after_variation = after_symbol
        .strip_prefix('\u{fe0f}')
        .unwrap_or(after_symbol);
    let after_space = after_variation.strip_prefix(' ')?;
    let message = after_space.split_whitespace().collect::<Vec<_>>().join(" ");
    (!message.is_empty()).then_some(message)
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

fn record_prompt_usage(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    usage_value: &Value,
    batch: &mut ProviderPromptSignalBatch,
) {
    let context_window = batch
        .resolved_usage
        .and_then(|usage| usage.context_window)
        .or(state.last_context_window);
    let Some(mut usage) = parse_usage(usage_value, context_window) else {
        return;
    };

    let model = state
        .active_model
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            let requested = run.model().trim();
            (!requested.is_empty() && requested != "default").then_some(requested)
        })
        .map(|value| value.strip_prefix("antigravity/").unwrap_or(value))
        .map(str::to_string);

    if let Some(turn_accounting) = usage.turn_accounting {
        let combined = match state.active_prompt_accounting {
            Some(existing) => add_accounting_usage(existing, turn_accounting),
            None => Some(turn_accounting),
        };
        state.active_prompt_accounting = combined;
        usage.turn_accounting = combined;
        usage.accounting = combined;

        if let (Some(model_name), Some(input_tokens), Some(output_tokens)) = (
            model.as_deref(),
            turn_accounting.input,
            turn_accounting.output,
        ) {
            let entry = state
                .active_prompt_model_usage
                .entry(model_name.to_string())
                .or_default();
            entry.input_tokens = entry.input_tokens.saturating_add(input_tokens);
            entry.output_tokens = entry.output_tokens.saturating_add(output_tokens);
            entry.cached_input_tokens = entry
                .cached_input_tokens
                .saturating_add(turn_accounting.cached_input.unwrap_or(0));
            entry.cache_write_input_tokens = entry
                .cache_write_input_tokens
                .saturating_add(turn_accounting.cache_write.unwrap_or(0));
            batch.model_usage = state
                .active_prompt_model_usage
                .iter()
                .map(|(model, tokens)| ModelTurnUsage {
                    model: model.clone(),
                    tokens: *tokens,
                })
                .collect();
        }
    }

    if let Some(model_name) = model {
        batch.accounting_model = Some(model_name);
    }
    batch.resolved_usage_tokens_total = usage.total_tokens;
    batch.resolved_usage = Some(usage);
}

fn add_accounting_usage(a: AccountingUsage, b: AccountingUsage) -> Option<AccountingUsage> {
    fn add_opt(left: Option<u64>, right: Option<u64>) -> Option<Option<u64>> {
        match (left, right) {
            (Some(l), Some(r)) => l.checked_add(r).map(Some),
            _ => Some(None),
        }
    }
    Some(AccountingUsage {
        input: add_opt(a.input, b.input)?,
        cached_input: add_opt(a.cached_input, b.cached_input)?,
        cache_write: add_opt(a.cache_write, b.cache_write)?,
        cache_write_5m: add_opt(a.cache_write_5m, b.cache_write_5m)?,
        cache_write_1h: add_opt(a.cache_write_1h, b.cache_write_1h)?,
        output: add_opt(a.output, b.output)?,
        reasoning: add_opt(a.reasoning, b.reasoning)?,
    })
}

fn parse_usage(value: &Value, context_window: Option<u64>) -> Option<ProviderRunTokenUsage> {
    let accounting = antigravity_usage(value);
    let input = accounting.and_then(|usage| usage.input).or_else(|| {
        value
            .get("inputTokens")
            .or_else(|| value.get("input_tokens"))
            .and_then(Value::as_u64)
    });
    let output = accounting.and_then(|usage| usage.output).or_else(|| {
        value
            .get("outputTokens")
            .or_else(|| value.get("output_tokens"))
            .and_then(Value::as_u64)
    });
    let total = value
        .get("totalTokens")
        .or_else(|| value.get("total_tokens"))
        .and_then(Value::as_u64)
        .or_else(|| match (input, output) {
            (Some(i), Some(o)) => i.checked_add(o),
            _ => None,
        });
    if accounting.is_none() && total.is_none() && input.is_none() && output.is_none() {
        return None;
    }
    Some(ProviderRunTokenUsage {
        accounting,
        turn_accounting: accounting,
        total_tokens: total,
        last_tokens: output.or(total),
        context_tokens: total,
        context_window,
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
        let foreign_payload: Value =
            serde_json::from_slice(&foreign_batch.chunks[0].bytes).unwrap();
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
}
