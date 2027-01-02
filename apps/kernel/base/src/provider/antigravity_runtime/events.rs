// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::error::DaemonError;
use crate::prompt_assembly::PromptEnvelope;
use crate::provider::{
    AgentPermissionLevel, ModelTurnUsage, ProviderAssistantCompletion,
    ProviderNativeInteractionBridge, ProviderPromptChunk, ProviderPromptSignalBatch,
    ProviderResumeState, ProviderRunTokenUsage, RuntimeProviderRun,
};
use crate::session::{
    unix_epoch_ms, RuntimeInteractionChoice, RuntimeInteractionChoiceStyle, WorkflowScheduleTrigger,
};
use crate::terminal::TerminalOutputKind;
use crate::usage_accounting::{antigravity_usage, Usage as AccountingUsage};

use super::protocol::{current_config_value, send_request, send_response};
use super::state::{
    AntigravityRuntimeState, AntigravityScheduleSpec, AntigravityScheduledTimer,
    AntigravityToolCallMeta,
};
use super::steer_hooks::{AntigravitySteerChannel, UnclaimedAntigravitySteer};

const DEFAULT_SCHEDULE_FALLBACK_MS: u64 = 60_000;

pub fn apply_antigravity_message(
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
                if state.continuation_paused_tool_id.is_some() {
                    channel.clear_continuation_paused();
                }
            }
            close_continuation_paused_background_tool(state, batch);
        }
        return handle_server_request(run, state, &message, native_interaction_bridge, batch);
    }

    // 2. Response to our active `session/prompt` request.
    if let Some(id) = message.get("id").and_then(Value::as_u64) {
        if state.active_prompt_request_id == Some(id) {
            let was_cancelling = state.cancel_requested_at.take().is_some();
            state.active_prompt_request_id = None;
            state.active_tool_ids.clear();
            state.turn_emitted_assistant_output = false;
            state.turn_segments.reset();
            state.last_turn_usage_used = None;
            if let Some(channel) = state.steer_channel.as_ref() {
                channel.clear_continuation_paused();
                channel.clear_turn_pause_markers();
            }
            close_continuation_paused_background_tool(state, batch);
            state.last_background_tool_id = None;
            state.active_real_background_tools.clear();
            state.active_schedule_calls.clear();
            state.last_turn_progress_ms = 0;
            state.yield_requested = false;
            apply_prompt_response(run, state, &message, was_cancelling, batch);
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

    // Only real turn progress clears Stop fences or marks provider_activity. Session metadata
    // notifications (`config_option_update`, `available_commands_update`, `session_info_update`)
    // and trailing non-terminal updates for already-superseded background tools must not falsely
    // refresh liveness.
    let turn_progress = is_turn_progress_session_update(state, kind, update);
    if turn_progress {
        batch.provider_activity = true;
        state.last_turn_progress_ms = unix_epoch_ms();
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
            if state.continuation_paused_tool_id.is_some() {
                channel.clear_continuation_paused();
            }
        }
        close_continuation_paused_background_tool(state, batch);
    }

    match kind {
        "agent_message_chunk" => {
            if let Some(text) = extract_content_text(update.get("content")) {
                if !text.is_empty() {
                    reconcile_superseded_active_tools(state, batch);
                    if !state.turn_emitted_assistant_output {
                        if let Some(provider_error) = extract_antigravity_warning_error(&text) {
                            state.pending_continuation_steer_prompt_ids.clear();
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
                        if state.turn_error_banner.is_none() {
                            flush_pending_continuation_steers(state, batch);
                        }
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
                    flush_pending_continuation_steers(state, batch);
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
            flush_pending_continuation_steers(state, batch);
            state.turn_segments.mark_interleaved_event();
            track_active_tool(state, kind, update);
            emit_tool_update(&mut state.tool_calls, update, batch);
            track_last_background_tool(state, update);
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
                state.last_turn_usage_used = Some(total);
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

pub(super) fn flush_pending_continuation_steers(
    state: &mut AntigravityRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
) {
    if state.pending_continuation_steer_prompt_ids.is_empty() {
        return;
    }
    if let Some(channel) = state.steer_channel.as_ref() {
        channel.record_continuation_steers(&state.pending_continuation_steer_prompt_ids);
    }
    for prompt_id in state.pending_continuation_steer_prompt_ids.drain(..) {
        if !batch
            .claimed_steer_prompt_ids
            .iter()
            .any(|existing| existing == &prompt_id)
        {
            batch.claimed_steer_prompt_ids.push(prompt_id);
        }
    }
}

fn apply_prompt_response(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    message: &Value,
    was_cancelling: bool,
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
        state.pending_continuation_steer_prompt_ids.clear();
    } else if message.get("result").is_some() {
        if let Some(delivered) = state.pending_hidden_base.take() {
            state.delivered_hidden_base = Some(delivered);
        }
        flush_pending_continuation_steers(state, batch);
    }

    if was_cancelling {
        if let Some(channel) = state.steer_channel.as_ref() {
            channel.discard_pending_steers();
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
                            channel.clear_turn_pause_markers();
                        }
                        match send_request(
                            state,
                            "session/prompt",
                            json!({
                                "sessionId": session_id,
                                "prompt": prompt_blocks,
                            }),
                        ) {
                            Ok(next_request_id) => {
                                state.pending_continuation_steer_prompt_ids = unclaimed
                                    .iter()
                                    .filter_map(|steer| {
                                        steer
                                            .prompt_id
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|value| !value.is_empty())
                                            .map(str::to_string)
                                    })
                                    .collect();
                                state.active_prompt_request_id = Some(next_request_id);
                                state.active_tool_ids.clear();
                                state.last_background_tool_id = None;
                                state.continuation_paused_tool_id = None;
                                state.active_real_background_tools.clear();
                                state.active_schedule_calls.clear();
                                state.last_turn_progress_ms = 0;
                                state.yield_requested = false;
                                state.turn_emitted_assistant_output = false;
                                state.turn_error_banner = None;
                                state.turn_segments.reset();
                                state.last_turn_usage_used = None;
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
    state.last_background_tool_id = None;
    state.continuation_paused_tool_id = None;
    batch.completions.push(ProviderAssistantCompletion {
        message_id,
        completed_at_ms: unix_epoch_ms(),
    });
    batch.prompt_completed = true;
}

/// Recognizes `agy acp` API failure notices emitted inside `agent_message_chunk`
/// (e.g. `\n⚠ NOT_FOUND (code 404): Requested entity was not found`) before normal
/// assistant text so they are classified by `TurnOutcome` instead of shown raw.
pub fn extract_antigravity_warning_error(text: &str) -> Option<String> {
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

pub fn report_undelivered_steers(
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

pub(super) fn build_unclaimed_steer_prompt_blocks(
    steers: &[UnclaimedAntigravitySteer],
) -> Vec<Value> {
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
pub struct PermissionResolution {
    pub response: Value,
    pub typed_answer: Option<String>,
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
    let attachment_root = crate::provider::prompt_attachments::agent_attachment_root_for_run(run);
    let delivered = state.steer_channel.as_mut().is_some_and(|channel| {
        channel
            .enqueue_steer(run.id(), &envelope, attachment_root.as_deref())
            .is_ok()
    });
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

pub fn resolve_permission_request_with_origin(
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
            crate::boundary_helpers::antigravity_native_question_card(
                agent_id,
                provider_title,
                choices,
                origin,
            )
        } else {
            crate::boundary_helpers::antigravity_native_permission_card(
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
        "usage_update" => update
            .get("used")
            .and_then(Value::as_u64)
            .filter(|value| *value > 0)
            .is_some_and(|used| state.last_turn_usage_used != Some(used)),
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
pub fn reconcile_superseded_active_tools(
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
    let mut superseded_schedule_calls = Vec::new();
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
            if is_schedule_tool(&meta.name) {
                superseded_schedule_calls.push((
                    tool_call_id.clone(),
                    meta.input.clone(),
                    meta.started_at_ms,
                ));
            } else if tool_is_background_candidate(&meta.name, &meta.input, meta.background) {
                meta.background = true;
                state
                    .active_real_background_tools
                    .entry(tool_call_id.clone())
                    .or_insert(None);
                state.last_background_tool_id = Some(tool_call_id.clone());
            }
        }
        if let Ok(bytes) = serde_json::to_vec(&payload) {
            batch.chunks.push(ProviderPromptChunk {
                kind: TerminalOutputKind::ProviderTool,
                merge_key: Some(format!("antigravity-tool:{tool_call_id}")),
                bytes,
            });
        }
    }
    for (tool_call_id, input, started_at_ms) in superseded_schedule_calls {
        upsert_schedule_call(state, &tool_call_id, &input, &Value::Null, started_at_ms);
    }
    sync_pause_policy(state);
}

pub(super) fn is_schedule_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "schedule" || lower.ends_with(":schedule")
}

fn is_manage_task_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "manage_task" || lower.ends_with(":manage_task")
}

fn is_manage_subagents_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "manage_subagents" || lower.ends_with(":manage_subagents")
}

fn is_subagent_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "invoke_subagent" || lower.ends_with(":invoke_subagent")
}

/// Real background tools whose launch RPC returns `completed` immediately while background work
/// continues without a guaranteed `background` marker on `tool_call_update`. When in doubt, count
/// them as active real background work so Row 3051 never kills live subagents, workflows, or swarm
/// workers.
fn is_always_background_work_tool(name: &str, input: &Value) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == "invoke_subagent"
        || lower.ends_with(":invoke_subagent")
        || lower == "run_workflow"
        || lower.ends_with(":run_workflow")
    {
        return true;
    }
    if lower == "swarm" || lower.ends_with(":swarm") {
        return input
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(|action| action.eq_ignore_ascii_case("add"));
    }
    false
}

fn is_chariox_yield_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "chariox.events.yield"
        || lower == "mcp_chariox_chariox_events_yield"
        || lower.ends_with(":chariox_events_yield")
        || lower.ends_with(":chariox.events.yield")
}

fn succeeded_terminal_tool_update(update: &Value) -> bool {
    update
        .get("status")
        .and_then(Value::as_str)
        .map(|status| status.trim().to_ascii_lowercase())
        .is_some_and(|status| {
            matches!(
                status.as_str(),
                "completed" | "complete" | "done" | "succeeded" | "success" | "finished"
            )
        })
}

pub fn has_active_real_background_work(state: &AntigravityRuntimeState) -> bool {
    if !state.active_real_background_tools.is_empty() {
        return true;
    }
    state.active_tool_ids.iter().any(|id| {
        state.tool_calls.get(id).is_some_and(|meta| {
            !is_schedule_tool(&meta.name)
                && tool_is_background_candidate(&meta.name, &meta.input, meta.background)
        })
    })
}

pub fn sync_pause_policy(state: &AntigravityRuntimeState) {
    let Some(channel) = state.steer_channel.as_ref() else {
        return;
    };
    let has_real_background = has_active_real_background_work(state);
    let handover_disabled =
        super::lifecycle::antigravity_schedule_handover_disabled(channel.provider_run_id());
    let bounce_mode = if has_real_background || handover_disabled {
        None
    } else if !state.active_schedule_calls.is_empty() {
        Some("schedule")
    } else if state.yield_requested || channel.yield_requested() {
        Some("yield")
    } else {
        None
    };
    channel.set_pause_policy(has_real_background, bounce_mode);
}

fn extract_task_id_from_output(output: &Value) -> Option<String> {
    const KEYS: &[&str] = &[
        "taskId",
        "task_id",
        "TaskId",
        "conversationId",
        "conversation_id",
        "workflowId",
        "workflow_id",
        "id",
    ];
    if let Some(obj) = output.as_object() {
        for key in KEYS {
            if let Some(id) = obj
                .get(*key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| !id.is_empty())
            {
                return Some(id.to_string());
            }
        }
    }
    let text = output
        .as_str()
        .map(str::to_owned)
        .or_else(|| extract_content_text(Some(output)))?;
    if let Ok(parsed) = serde_json::from_str::<Value>(text.trim()) {
        if let Some(obj) = parsed.as_object() {
            for key in KEYS {
                if let Some(id) = obj
                    .get(*key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                {
                    return Some(id.to_string());
                }
            }
        }
    }
    for prefix in [
        "TaskId:",
        "task_id:",
        "taskId:",
        "Task ID:",
        "task id:",
        "conversationId:",
        "conversation_id:",
    ] {
        if let Some(rest) = text.split(prefix).nth(1) {
            if let Some(token) = rest
                .split(|c: char| c.is_whitespace() || matches!(c, ',' | ')' | ']' | '"' | '\''))
                .find(|s| !s.is_empty())
            {
                return Some(token.to_string());
            }
        }
    }
    None
}

fn detect_local_iana_timezone() -> String {
    let valid_tz = |candidate: &str| {
        let trimmed = candidate.trim().trim_start_matches(':');
        (!trimmed.is_empty()
            && WorkflowScheduleTrigger::cron("0 * * * * *", trimmed)
                .validate()
                .is_ok())
        .then(|| trimmed.to_string())
    };
    if let Ok(env_tz) = std::env::var("TZ") {
        if let Some(tz) = valid_tz(&env_tz) {
            return tz;
        }
    }
    if let Ok(raw) = std::fs::read_to_string("/etc/timezone") {
        if let Some(tz) = valid_tz(&raw) {
            return tz;
        }
    }
    if let Ok(link) = std::fs::read_link("/etc/localtime") {
        let text = link.to_string_lossy();
        if let Some(after) = text.split("zoneinfo/").nth(1) {
            if let Some(tz) = valid_tz(after) {
                return tz;
            }
        }
    }
    "UTC".to_string()
}

fn normalize_provider_cron_expression(expr: &str) -> String {
    let trimmed = expr.trim();
    if trimmed.split_whitespace().count() == 5 {
        format!("0 {trimmed}")
    } else {
        trimmed.to_string()
    }
}

fn parse_schedule_timer(
    tool_call_id: &str,
    input: &Value,
    output: &Value,
    started_at_ms: u64,
) -> AntigravityScheduledTimer {
    let raw_prompt = input
        .get("Prompt")
        .or_else(|| input.get("prompt"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let prompt = raw_prompt.to_string();
    let duration_secs = input
        .get("DurationSeconds")
        .or_else(|| input.get("duration_seconds"))
        .and_then(Value::as_u64);
    let cron_expr = input
        .get("CronExpression")
        .or_else(|| input.get("cron_expression"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|expr| !expr.is_empty());
    let max_iterations = input
        .get("MaxIterations")
        .or_else(|| input.get("max_iterations"))
        .and_then(Value::as_u64);
    let is_daemon = input
        .get("IsDaemon")
        .or_else(|| input.get("is_daemon"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let (spec, due_time_invented) = if let Some(secs) = duration_secs {
        (
            AntigravityScheduleSpec::OneShot {
                due_at_ms: started_at_ms.saturating_add(secs.max(1).saturating_mul(1_000)),
            },
            false,
        )
    } else if let Some(expr) = cron_expr {
        let normalized = normalize_provider_cron_expression(expr);
        let timezone = detect_local_iana_timezone();
        if max_iterations == Some(0) {
            crate::logging::warn_with_fields(
                "daemon.provider.antigravity",
                "Antigravity schedule has MaxIterations=0; falling back to 60s one-shot timer",
                serde_json::json!({
                    "tool_call_id": tool_call_id,
                    "cron_expression": expr,
                }),
            );
            (
                AntigravityScheduleSpec::OneShot {
                    due_at_ms: started_at_ms.saturating_add(DEFAULT_SCHEDULE_FALLBACK_MS),
                },
                true,
            )
        } else if let Err(error) = WorkflowScheduleTrigger::cron(&normalized, &timezone).validate()
        {
            crate::logging::warn_with_fields(
                "daemon.provider.antigravity",
                "Antigravity schedule CronExpression failed validation; falling back to 60s one-shot timer",
                serde_json::json!({
                    "tool_call_id": tool_call_id,
                    "cron_expression": expr,
                    "normalized": normalized,
                    "timezone": timezone,
                    "error": error,
                }),
            );
            (
                AntigravityScheduleSpec::OneShot {
                    due_at_ms: started_at_ms.saturating_add(DEFAULT_SCHEDULE_FALLBACK_MS),
                },
                true,
            )
        } else {
            (
                AntigravityScheduleSpec::Cron {
                    expression: normalized,
                    timezone,
                    max_iterations,
                    is_daemon,
                },
                false,
            )
        }
    } else {
        (
            AntigravityScheduleSpec::OneShot {
                due_at_ms: started_at_ms.saturating_add(DEFAULT_SCHEDULE_FALLBACK_MS),
            },
            true,
        )
    };
    AntigravityScheduledTimer {
        tool_call_id: tool_call_id.to_string(),
        task_id: extract_task_id_from_output(output),
        prompt,
        spec,
        started_at_ms,
        due_time_invented,
    }
}

fn upsert_schedule_call(
    state: &mut AntigravityRuntimeState,
    tool_call_id: &str,
    input: &Value,
    output: &Value,
    started_at_ms: u64,
) {
    let parsed = parse_schedule_timer(tool_call_id, input, output, started_at_ms);
    if let Some(existing) = state
        .active_schedule_calls
        .iter_mut()
        .find(|entry| entry.tool_call_id == tool_call_id)
    {
        if existing.task_id.is_none() && parsed.task_id.is_some() {
            existing.task_id = parsed.task_id;
        }
        if existing.prompt.is_empty() && !parsed.prompt.is_empty() {
            existing.prompt = parsed.prompt;
        }
        if input
            .get("DurationSeconds")
            .or_else(|| input.get("duration_seconds"))
            .or_else(|| input.get("CronExpression"))
            .or_else(|| input.get("cron_expression"))
            .is_some()
        {
            existing.spec = parsed.spec;
            existing.due_time_invented = parsed.due_time_invented;
        }
    } else {
        state.active_schedule_calls.push(parsed);
    }
}

fn tool_is_background_candidate(name: &str, input: &Value, marked_background: bool) -> bool {
    if marked_background {
        return true;
    }
    if !is_background_capable_tool(name) {
        return false;
    }
    let lower_name = name.to_ascii_lowercase();
    if lower_name == "swarm" || lower_name.ends_with(":swarm") {
        return input
            .get("action")
            .and_then(Value::as_str)
            .is_some_and(|action| action.eq_ignore_ascii_case("add"));
    }
    true
}

fn is_terminal_task_status_value(status: &str) -> bool {
    let lower = status.trim().to_ascii_lowercase();
    is_terminal_tool_status(&lower)
        || matches!(
            lower.as_str(),
            "exited" | "stopped" | "killed" | "not_found" | "canceled" | "cancelled"
        )
}

fn task_status_json_is_terminal(obj: &serde_json::Map<String, Value>) -> bool {
    if let Some(status) = obj.get("status").and_then(Value::as_str) {
        return is_terminal_task_status_value(status);
    }
    if let Some(running) = obj.get("running").and_then(Value::as_bool) {
        return !running;
    }
    if obj.get("exitCode").is_some_and(|v| !v.is_null())
        || obj.get("exit_code").is_some_and(|v| !v.is_null())
    {
        return true;
    }
    false
}

/// Reads only the structured status field or top-level `Status:` header line (before `Log output:`)
/// of a `manage_task status` response so log lines inside a running build never mark it terminal.
/// When in doubt, treats the background task as still running.
fn task_status_output_is_terminal(output: &Value) -> bool {
    if let Some(obj) = output.as_object() {
        return task_status_json_is_terminal(obj);
    }
    let Some(raw_text) = output
        .as_str()
        .map(str::to_owned)
        .or_else(|| extract_content_text(Some(output)))
    else {
        return false;
    };
    let trimmed = raw_text.trim();
    if let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) {
        return task_status_json_is_terminal(&obj);
    }
    let mut saw_log_section = false;
    for line in trimmed.lines() {
        let line = line.trim();
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("log output:")
            || lower.starts_with("output:")
            || lower.starts_with("logs:")
        {
            saw_log_section = true;
            break;
        }
        if let Some(rest) = line
            .strip_prefix("Status:")
            .or_else(|| line.strip_prefix("status:"))
            .or_else(|| line.strip_prefix("STATUS:"))
        {
            return is_terminal_task_status_value(rest);
        }
    }
    if !saw_log_section {
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("no such task")
            || lower.contains("task not found")
            || lower.contains("unknown task")
        {
            return true;
        }
    }
    false
}

fn task_list_output_is_empty(output: &Value) -> bool {
    if let Some(arr) = output.as_array() {
        return arr.is_empty();
    }
    if let Some(obj) = output.as_object() {
        if let Some(tasks) = obj.get("tasks").and_then(Value::as_array) {
            return tasks.is_empty();
        }
    }
    let text = output
        .as_str()
        .map(str::to_owned)
        .or_else(|| extract_content_text(Some(output)))
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    text == "[]"
        || text.contains("no running tasks")
        || text.contains("no active tasks")
        || text.contains("no background tasks")
}

fn refresh_last_background_tool_id(state: &mut AntigravityRuntimeState) {
    if let Some(current) = state.last_background_tool_id.as_deref() {
        if state.active_real_background_tools.contains_key(current)
            || state
                .active_schedule_calls
                .iter()
                .any(|entry| entry.tool_call_id == current)
        {
            return;
        }
    }
    state.last_background_tool_id = state
        .active_real_background_tools
        .keys()
        .next_back()
        .cloned()
        .or_else(|| {
            state
                .active_schedule_calls
                .last()
                .map(|entry| entry.tool_call_id.clone())
        });
}

fn track_last_background_tool(state: &mut AntigravityRuntimeState, update: &Value) {
    let Some(tool_call_id) = update
        .get("toolCallId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
    else {
        return;
    };
    let Some((name, input, background, started_at_ms)) =
        state.tool_calls.get(tool_call_id).map(|m| {
            (
                m.name.clone(),
                m.input.clone(),
                m.background,
                m.started_at_ms,
            )
        })
    else {
        return;
    };
    let output = update
        .get("rawOutput")
        .or_else(|| update.get("content"))
        .unwrap_or(&Value::Null);

    if is_manage_task_tool(&name) && succeeded_terminal_tool_update(update) {
        let action = input
            .get("Action")
            .or_else(|| input.get("action"))
            .and_then(Value::as_str);
        let task_id = input
            .get("TaskId")
            .or_else(|| input.get("task_id"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|id| !id.is_empty());
        if action.is_some_and(|a| a.eq_ignore_ascii_case("kill")) {
            if let Some(task_id) = task_id {
                state
                    .active_schedule_calls
                    .retain(|entry| entry.task_id.as_deref() != Some(task_id));
                state
                    .active_real_background_tools
                    .retain(|_, tracked_id| tracked_id.as_deref() != Some(task_id));
                refresh_last_background_tool_id(state);
            }
        } else if action.is_some_and(|a| a.eq_ignore_ascii_case("status"))
            && task_status_output_is_terminal(output)
        {
            if let Some(task_id) = task_id {
                state
                    .active_schedule_calls
                    .retain(|entry| entry.task_id.as_deref() != Some(task_id));
                state
                    .active_real_background_tools
                    .retain(|_, tracked_id| tracked_id.as_deref() != Some(task_id));
                refresh_last_background_tool_id(state);
            }
        } else if action.is_some_and(|a| a.eq_ignore_ascii_case("list"))
            && task_list_output_is_empty(output)
        {
            state.active_real_background_tools.retain(|id, _| {
                state
                    .tool_calls
                    .get(id)
                    .is_some_and(|meta| is_always_background_work_tool(&meta.name, &meta.input))
            });
            refresh_last_background_tool_id(state);
        }
        sync_pause_policy(state);
        return;
    }

    if is_manage_subagents_tool(&name) && succeeded_terminal_tool_update(update) {
        let action = input
            .get("Action")
            .or_else(|| input.get("action"))
            .and_then(Value::as_str);
        if action.is_some_and(|a| a.eq_ignore_ascii_case("kill_all")) {
            state.active_real_background_tools.retain(|id, _| {
                !state
                    .tool_calls
                    .get(id)
                    .is_some_and(|meta| is_subagent_tool(&meta.name))
            });
            refresh_last_background_tool_id(state);
        } else if action.is_some_and(|a| a.eq_ignore_ascii_case("kill")) {
            let ids: Vec<&str> = input
                .get("ConversationIds")
                .or_else(|| input.get("conversation_ids"))
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if !ids.is_empty() {
                state.active_real_background_tools.retain(|_, tracked_id| {
                    tracked_id.as_deref().is_none_or(|id| !ids.contains(&id))
                });
                refresh_last_background_tool_id(state);
            }
        }
        sync_pause_policy(state);
        return;
    }

    if is_chariox_yield_tool(&name) && succeeded_terminal_tool_update(update) {
        let text = output
            .as_str()
            .map(str::to_owned)
            .or_else(|| extract_content_text(Some(output)))
            .or_else(|| serde_json::to_string(output).ok())
            .unwrap_or_default();
        if text.contains("yield_requested")
            && (text.contains("true")
                || output.get("yield_requested").and_then(Value::as_bool) == Some(true))
        {
            state.yield_requested = true;
        }
        sync_pause_policy(state);
        return;
    }

    if is_schedule_tool(&name) {
        if is_terminal_tool_update(update) && !succeeded_terminal_tool_update(update) {
            state
                .active_schedule_calls
                .retain(|entry| entry.tool_call_id != tool_call_id);
            refresh_last_background_tool_id(state);
        } else {
            upsert_schedule_call(state, tool_call_id, &input, output, started_at_ms);
            if state.active_real_background_tools.is_empty() {
                state.last_background_tool_id = Some(tool_call_id.to_string());
            }
        }
        sync_pause_policy(state);
        return;
    }

    if !tool_is_background_candidate(&name, &input, background) {
        sync_pause_policy(state);
        return;
    }

    let always_bg = is_always_background_work_tool(&name, &input);
    let task_id = extract_task_id_from_output(output);

    if is_terminal_tool_update(update) && !succeeded_terminal_tool_update(update) {
        state.active_real_background_tools.remove(tool_call_id);
        refresh_last_background_tool_id(state);
        sync_pause_policy(state);
        return;
    }

    if is_terminal_tool_update(update) && !always_bg && !output_indicates_background(output) {
        // Either a synchronous command completed without backgrounding, or a previously
        // backgrounded command emitted a terminal completion update with its exit output.
        state.active_real_background_tools.remove(tool_call_id);
        refresh_last_background_tool_id(state);
        sync_pause_policy(state);
        return;
    }

    if background || always_bg {
        let entry = state
            .active_real_background_tools
            .entry(tool_call_id.to_string())
            .or_insert(None);
        if entry.is_none() && task_id.is_some() {
            *entry = task_id;
        }
        state.last_background_tool_id = Some(tool_call_id.to_string());
    } else if state.active_real_background_tools.is_empty() {
        state.last_background_tool_id = Some(tool_call_id.to_string());
    }
    sync_pause_policy(state);
}

/// Synchronize the open ephemeral background tool row with Antigravity's `continuation-paused`
/// hook state: keep the running background command/task visible in `ActivePromptState` while
/// paused so provider-stall detection never misclassifies it as "Agent stalled", and close it
/// immediately once `continuation-paused` clears.
pub fn sync_continuation_paused_background_tool(
    state: &mut AntigravityRuntimeState,
    paused_age: Option<std::time::Duration>,
    batch: &mut ProviderPromptSignalBatch,
) {
    let Some(paused_age) = paused_age else {
        close_continuation_paused_background_tool(state, batch);
        return;
    };
    reconcile_superseded_active_tools(state, batch);
    if state.continuation_paused_tool_id.is_some() {
        return;
    }
    let now_ms = unix_epoch_ms();
    let (tool_id, name, title, input, started_at_ms) = state
        .last_background_tool_id
        .as_deref()
        .and_then(|id| state.tool_calls.get(id).map(|meta| (id, meta)))
        .map(|(id, meta)| {
            (
                id.to_string(),
                meta.name.clone(),
                meta.title.clone(),
                meta.input.clone(),
                meta.started_at_ms,
            )
        })
        .unwrap_or_else(|| {
            let turn_key = state
                .active_prompt_request_id
                .unwrap_or(state.result_number);
            let started = now_ms.saturating_sub(paused_age.as_millis() as u64);
            (
                format!("antigravity-continuation-paused:{turn_key}"),
                "background task".to_string(),
                Value::Null,
                Value::Null,
                started,
            )
        });
    let merge_key = format!("antigravity-tool:{tool_id}");
    // If `reconcile_superseded_active_tools` just queued a closed chunk for this same tool id in
    // this batch, replace it with the open ephemeral background row so activity never flickers.
    batch.chunks.retain(|chunk| {
        !(chunk.kind == TerminalOutputKind::ProviderTool
            && chunk.merge_key.as_deref() == Some(merge_key.as_str()))
    });
    let payload = json!({
        "id": tool_id,
        "tool": name,
        "status": "completed",
        "title": title,
        "input": input,
        "output": Value::Null,
        "started_at_ms": started_at_ms,
        "background": true,
        "ephemeral_background": true,
        "finished_at_ms": Value::Null,
    });
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        batch.chunks.push(ProviderPromptChunk {
            kind: TerminalOutputKind::ProviderTool,
            merge_key: Some(merge_key),
            bytes,
        });
    }
    state.continuation_paused_tool_id = Some(tool_id);
}

pub fn close_continuation_paused_background_tool(
    state: &mut AntigravityRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
) {
    let Some(tool_id) = state.continuation_paused_tool_id.take() else {
        return;
    };
    let now_ms = unix_epoch_ms();
    let (name, title, input, started_at_ms) = state
        .tool_calls
        .get(&tool_id)
        .map(|meta| {
            (
                meta.name.clone(),
                meta.title.clone(),
                meta.input.clone(),
                meta.started_at_ms,
            )
        })
        .unwrap_or_else(|| {
            (
                "background task".to_string(),
                Value::Null,
                Value::Null,
                now_ms,
            )
        });
    let payload = json!({
        "id": tool_id,
        "tool": name,
        "status": "completed",
        "title": title,
        "input": input,
        "output": Value::Null,
        "started_at_ms": started_at_ms,
        "background": true,
        "ephemeral_background": true,
        "finished_at_ms": now_ms,
    });
    if let Ok(bytes) = serde_json::to_vec(&payload) {
        batch.chunks.push(ProviderPromptChunk {
            kind: TerminalOutputKind::ProviderTool,
            merge_key: Some(format!("antigravity-tool:{tool_id}")),
            bytes,
        });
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

pub fn emit_tool_update(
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
        return true;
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
pub fn agy_error_banner(text: &str) -> Option<String> {
    let normalized = text.replace("\r\n", "\n");
    let body = normalized.strip_prefix('\n')?.strip_suffix('\n')?;
    strip_warning_banner_prefix(body)
}

/// When the very first non-empty chunk of a turn is a standalone `⚠ <message>` quota/capacity or
/// verification banner without surrounding newlines, treat it as an error banner unless normal
/// assistant prose follows later in the same turn.
pub fn agy_standalone_error_banner(text: &str) -> Option<String> {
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

pub fn parse_usage(value: &Value, context_window: Option<u64>) -> Option<ProviderRunTokenUsage> {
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
