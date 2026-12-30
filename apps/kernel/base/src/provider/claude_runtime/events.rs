use serde_json::Value;

use crate::provider::{ClaudeCompaction, ContextCompaction};
use crate::session::unix_epoch_ms;
use crate::terminal::TerminalOutputKind;

use super::super::{
    ProviderAssistantCompletion, ProviderOwnTurnSignal, ProviderPromptChunk,
    ProviderPromptSignalBatch, ProviderResumeState, ProviderRunTokenUsage,
};
use super::usage::merge_claude_account_usage;
use super::ClaudeRuntimeState;

/// Claude's `system/api_retry`: an API call failed and Claude waits to try it again. The detail is for logs only.
fn claude_api_retry_detail(value: &Value) -> String {
    let error = string_field(value, "error").unwrap_or_else(|| "unknown error".to_string());
    match value.get("error_status").and_then(Value::as_u64) {
        Some(status) => format!("{error} (HTTP {status})"),
        None => error,
    }
}

pub fn apply_claude_message(
    provider_run_id: &str,
    state: &mut ClaudeRuntimeState,
    value: Value,
    batch: &mut ProviderPromptSignalBatch,
) {
    let Some(kind) = value.get("type").and_then(Value::as_str) else {
        return;
    };
    if let Some(notification) = super::finished_background_task(&value) {
        state.background_notification_pending = true;
        if matches!(kind, "user" | "queue-operation")
            && state.active_turn_id.is_some()
            && !state.own_turn
        {
            batch
                .background_notifications
                .push(super::super::ProviderBackgroundNotification {
                    tool_use_id: notification.tool_use_id.map(str::to_string),
                    task_id: notification.task_id.map(str::to_string),
                });
            // Claude has already consumed this notification in the prompt's turn.
            state.background_notification_pending = false;
        }
    }
    note_compaction(provider_run_id, state, &value, batch);
    match kind {
        "system" => apply_system_message(state, &value, batch),
        "stream_event" => apply_stream_event(provider_run_id, state, &value, batch),
        "assistant" => apply_assistant_message(provider_run_id, state, &value, batch),
        "result" => apply_result_message(state, &value, batch),
        "rate_limit_event" => apply_rate_limit_event(&value, batch),
        _ => {}
    }
}

/// One row follows a compaction from Claude's "compacting" status to its end. The stream carries
/// no summary: it is in the transcript file.
fn note_compaction(
    provider_run_id: &str,
    state: &mut ClaudeRuntimeState,
    value: &Value,
    batch: &mut ProviderPromptSignalBatch,
) {
    let compaction = match crate::provider::claude_compaction(value) {
        // Claude repeats the status as the summary streams; the row keeps its first start.
        Some(ClaudeCompaction::Started) if state.compaction_started_at_ms.is_some() => return,
        Some(ClaudeCompaction::Started) => {
            let started_at_ms = unix_epoch_ms();
            state.compaction_started_at_ms = Some(started_at_ms);
            ContextCompaction::Running { started_at_ms }
        }
        Some(ClaudeCompaction::Failed { reason }) => {
            state.compaction_started_at_ms = None;
            ContextCompaction::Failed { reason }
        }
        Some(ClaudeCompaction::Boundary { row_id }) => {
            state.compaction_started_at_ms = None;
            ContextCompaction::Done {
                summary: claude_config_dir(state)
                    .zip(state.session_id.as_deref())
                    .and_then(|(config_dir, session_id)| {
                        crate::provider::read_summary_from_transcript(
                            &config_dir,
                            session_id,
                            &row_id,
                        )
                    })
                    .unwrap_or_default(),
            }
        }
        Some(ClaudeCompaction::Summary { summary, .. }) => ContextCompaction::Done { summary },
        None => return,
    };
    batch.chunks.push(compaction_chunk(
        provider_run_id,
        state.compactions,
        &compaction,
    ));
    if !matches!(compaction, ContextCompaction::Running { .. }) {
        state.compactions += 1;
    }
}

/// The row of compaction number `compactions` of this run: every state of one compaction shares the key.
pub fn compaction_chunk(
    provider_run_id: &str,
    compactions: u64,
    compaction: &ContextCompaction,
) -> ProviderPromptChunk {
    ProviderPromptChunk {
        kind: TerminalOutputKind::ContextCompacted,
        merge_key: Some(format!("claude:{provider_run_id}:compaction:{compactions}")),
        bytes: compaction.to_text().into_bytes(),
    }
}

/// Where this run's Claude keeps its transcripts: its profile's config directory, else the home it runs under.
fn claude_config_dir(state: &ClaudeRuntimeState) -> Option<std::path::PathBuf> {
    state
        .env
        .get("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            state
                .env
                .get("HOME")
                .map(|home| std::path::Path::new(home).join(".claude"))
        })
        .or_else(|| std::env::var_os("CLAUDE_CONFIG_DIR").map(std::path::PathBuf::from))
        .or_else(|| {
            std::env::var_os("HOME").map(|home| std::path::Path::new(&home).join(".claude"))
        })
}

fn apply_system_message(
    state: &mut ClaudeRuntimeState,
    value: &Value,
    batch: &mut ProviderPromptSignalBatch,
) {
    if let Some(session_id) =
        string_field(value, "session_id").or_else(|| string_field(value, "sessionId"))
    {
        record_claude_session_id(state, batch, session_id);
    }
    if starts_claudes_own_turn(state, value) {
        state.background_notification_pending = false;
        begin_own_turn(state, batch);
    }
    match value.get("subtype").and_then(Value::as_str) {
        // The summary replaces the history that held the run base.
        Some("compact_boundary") => {
            state.delivered_hidden_base = None;
            batch
                .native_compactions
                .extend(crate::app::claude_compaction_turn_id(value, None));
        }
        Some("init") => {
            state.turn_watchdog.record_process_init();
            state.runtime_tools_unavailable = runtime_tools_status(value)
                .filter(|status| *status != "connected")
                .map(str::to_string);
        }
        // Claude streams its reasoning as empty deltas; only this count says it thinks.
        Some("thinking_tokens") => batch.note_thinking(
            value
                .get("estimated_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        ),
        Some("api_retry") => {
            batch.provider_api_retry = Some(claude_api_retry_detail(value));
        }
        _ => {}
    }
    if batch.resolved_model.is_none() {
        if let Some(model) =
            string_field(value, "model").and_then(|model| format_claude_model(&model))
        {
            batch.resolved_model = Some(model);
            batch.resolved_model_source = Some("claude.system");
        }
    }
}

pub fn begin_own_turn(state: &mut ClaudeRuntimeState, batch: &mut ProviderPromptSignalBatch) {
    state.active_turn_id = Some(format!("turn-{}", state.next_turn_number));
    state.next_turn_number += 1;
    state.turn_watchdog.begin(std::time::Instant::now());
    state.tool_transcript.clear();
    state.own_turn = true;
    batch.provider_own_turn = ProviderOwnTurnSignal::Running;
}

/// Claude's `init` names each MCP server with its connection status; it waits
/// up to `MCP_TIMEOUT` for them, then starts the turn whatever they answered.
fn runtime_tools_status(value: &Value) -> Option<&str> {
    value
        .get("mcp_servers")?
        .as_array()?
        .iter()
        .find(|server| {
            server.get("name").and_then(Value::as_str)
                == Some(crate::provider::claude::CLAUDE_RUNTIME_MCP_SERVER)
        })?
        .get("status")?
        .as_str()
}

fn apply_stream_event(
    provider_run_id: &str,
    state: &mut ClaudeRuntimeState,
    value: &Value,
    batch: &mut ProviderPromptSignalBatch,
) {
    let event = value.get("event").unwrap_or(value);
    let event_kind = event
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if event_kind == "rate_limit_event" {
        apply_rate_limit_event(event, batch);
        return;
    }
    let main = value.get("parent_tool_use_id").is_none_or(Value::is_null);
    if event_kind == "message_start" {
        if main {
            let message = event.get("message").unwrap_or(event);
            state.main_stream_has_context = message
                .get("model")
                .and_then(Value::as_str)
                .is_none_or(|model| format_claude_model(model).is_some());
            if state.main_stream_has_context {
                batch.provider_activity = true;
                record_context_model(state, message);
            }
        }
        if let Some(usage_value) = event
            .get("message")
            .and_then(|message| message.get("usage"))
        {
            if main && state.main_stream_has_context {
                if let Some(breakdown) = context_tokens_breakdown_from_value(usage_value) {
                    batch.context_tokens_breakdown.get_or_insert(breakdown);
                }
                if let Some(usage) = usage_from_value(usage_value) {
                    apply_message_usage(state, batch, usage);
                }
            }
        }
        state.active_stream_message_id = event
            .get("message")
            .and_then(|message| message.get("id"))
            .and_then(Value::as_str)
            .map(str::to_string);
        if let Some(model) = event
            .get("message")
            .and_then(|message| message.get("model"))
            .and_then(Value::as_str)
            .and_then(format_claude_model)
        {
            if main {
                batch.resolved_model = Some(model);
                batch.resolved_model_source = Some("claude.stream_event");
            }
        }
    }
    if event_kind == "content_block_start" {
        if let Some(block) = event.get("content_block") {
            let block_kind = block.get("type").and_then(Value::as_str).unwrap_or("text");
            if main && matches!(block_kind, "thinking" | "redacted_thinking") {
                batch.note_thinking(0);
            }
            if let Some(text) = claude_block_text(block, block_kind) {
                emit_authoritative_text(
                    provider_run_id,
                    state,
                    batch,
                    &claude_stream_block_key(state, event, block_kind),
                    block_kind,
                    text,
                );
            }
        }
    }
    if event_kind == "content_block_delta" {
        let Some(delta) = event.get("delta") else {
            return;
        };
        match delta
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "text_delta" => {
                if let Some(text) = delta.get("text").and_then(Value::as_str) {
                    emit_stream_text_delta(
                        provider_run_id,
                        state,
                        batch,
                        &claude_stream_block_key(state, event, "text"),
                        "text",
                        text,
                    );
                }
            }
            "thinking_delta" => {
                if let Some(text) = delta
                    .get("thinking")
                    .or_else(|| delta.get("text"))
                    .and_then(Value::as_str)
                {
                    emit_stream_text_delta(
                        provider_run_id,
                        state,
                        batch,
                        &claude_stream_block_key(state, event, "thinking"),
                        "thinking",
                        text,
                    );
                }
            }
            _ => {}
        }
    }
    if event_kind == "message_delta" {
        if let Some(usage) = event
            .get("usage")
            .or_else(|| {
                event
                    .get("message")
                    .and_then(|message| message.get("usage"))
            })
            .and_then(usage_from_value)
        {
            if main && state.main_stream_has_context {
                apply_message_usage(state, batch, usage);
            }
        }
    }
}

fn apply_rate_limit_event(value: &Value, batch: &mut ProviderPromptSignalBatch) {
    merge_claude_account_usage(&mut batch.account_usage, claude_rate_limit_snapshot(value));
}

/// The account windows one `rate_limit_event` reports.
pub fn claude_rate_limit_snapshot(
    value: &Value,
) -> crate::account_profile::ProviderAccountUsageSnapshot {
    use crate::account_profile::{
        ProviderAccountUsageAvailability, ProviderAccountUsageMeter, ProviderAccountUsageMeterKind,
        ProviderAccountUsageMeterScope, ProviderAccountUsageMeterState,
        ProviderAccountUsageSnapshot,
    };

    let info = value
        .get("rate_limit_info")
        .or_else(|| value.get("rateLimitInfo"))
        .unwrap_or(value);
    let observed_at_ms = unix_epoch_ms();
    let limit_type = string_field(info, "rate_limit_type")
        .or_else(|| string_field(info, "rateLimitType"))
        .unwrap_or_else(|| "account".to_string());
    // Below its first warning threshold Claude Code reports no top-level
    // `utilization`: the percent of every window it tracks is only in
    // `unifiedWindows`, as a 0-1 fraction.
    let windows = info.get("unifiedWindows").and_then(Value::as_object);
    let window_fraction = |window_id: &str| {
        windows
            .and_then(|windows| windows.get(window_id))
            .and_then(|window| window.get("utilization"))
            .and_then(Value::as_f64)
            .map(|fraction| (fraction * 10_000.0).round() / 100.0)
    };
    let window_reset = |window_id: &str| {
        windows
            .and_then(|windows| windows.get(window_id))
            .and_then(|window| window.get("resetsAt").or_else(|| window.get("resets_at")))
            .and_then(super::usage::timestamp_ms)
    };
    let utilization = info
        .get("utilization")
        .and_then(Value::as_f64)
        .map(|value| if value <= 1.0 { value * 100.0 } else { value })
        .or_else(|| window_fraction(&limit_type));
    let status = string_field(info, "status").unwrap_or_else(|| "unknown".to_string());
    let overage_status =
        string_field(info, "overage_status").or_else(|| string_field(info, "overageStatus"));
    let exhausted = status.eq_ignore_ascii_case("rejected")
        || status.eq_ignore_ascii_case("exhausted")
        || overage_status
            .as_deref()
            .is_some_and(|status| status.eq_ignore_ascii_case("exhausted"));
    let percent_state = |utilization: Option<f64>| {
        if utilization.is_some_and(|value| value >= 100.0) {
            ProviderAccountUsageMeterState::Exhausted
        } else if utilization.is_some_and(|value| value >= 80.0) {
            ProviderAccountUsageMeterState::Warning
        } else if utilization.is_some() {
            ProviderAccountUsageMeterState::Healthy
        } else {
            ProviderAccountUsageMeterState::Unknown
        }
    };
    let state = if exhausted {
        ProviderAccountUsageMeterState::Exhausted
    } else if status.eq_ignore_ascii_case("allowed") && utilization.is_none() {
        ProviderAccountUsageMeterState::Healthy
    } else {
        percent_state(utilization)
    };
    let window_duration_minutes = |window_id: &str| match window_id {
        "five_hour" | "five-hour" => Some(5 * 60),
        "seven_day" | "seven-day" => Some(7 * 24 * 60),
        _ => None,
    };
    let meter = |window_id: &str,
                 used_percent: Option<f64>,
                 resets_at_ms: Option<u64>,
                 state: ProviderAccountUsageMeterState,
                 window_duration_minutes: Option<u64>| ProviderAccountUsageMeter {
        meter_id: format!("rate_limit/{window_id}"),
        label: match window_id {
            "five_hour" | "five-hour" => "5-hour".to_string(),
            "seven_day" | "seven-day" => "Weekly".to_string(),
            _ => window_id.replace(['_', '-'], " "),
        },
        service_id: None,
        kind: ProviderAccountUsageMeterKind::RollingLimit,
        scope: if window_id.to_ascii_lowercase().contains("model") {
            ProviderAccountUsageMeterScope::Model
        } else {
            ProviderAccountUsageMeterScope::Account
        },
        used_percent,
        used: None,
        remaining: None,
        total: None,
        unit: None,
        window_duration_minutes,
        resets_at_ms,
        state,
        source: "claude.rate_limit_event".to_string(),
        observed_at_ms,
    };
    let primary_resets_at_ms = info
        .get("resets_at")
        .or_else(|| info.get("resetsAt"))
        .and_then(super::usage::timestamp_ms)
        .or_else(|| window_reset(&limit_type));
    let mut meters = vec![meter(
        &limit_type,
        utilization,
        primary_resets_at_ms,
        state,
        window_duration_minutes(&limit_type).or_else(|| {
            info.get("window_duration_minutes")
                .or_else(|| info.get("windowDurationMinutes"))
                .and_then(Value::as_u64)
        }),
    )];
    for window_id in windows.into_iter().flat_map(|windows| windows.keys()) {
        if *window_id == limit_type {
            continue;
        }
        let used_percent = window_fraction(window_id);
        meters.push(meter(
            window_id,
            used_percent,
            window_reset(window_id),
            percent_state(used_percent),
            window_duration_minutes(window_id),
        ));
    }
    ProviderAccountUsageSnapshot {
        // The run-owning kernel replaces this placeholder with the selected
        // stable profile ID before persisting it.
        profile_id: String::new(),
        provider: "claude".to_string(),
        availability: ProviderAccountUsageAvailability::Available,
        meters,
        observed_at_ms: Some(observed_at_ms),
        source: "claude.rate_limit_event".to_string(),
        management_url: Some("https://claude.ai/settings/usage".to_string()),
    }
}

fn apply_assistant_message(
    provider_run_id: &str,
    state: &mut ClaudeRuntimeState,
    value: &Value,
    batch: &mut ProviderPromptSignalBatch,
) {
    let message = value.get("message").unwrap_or(value);
    let main = value.get("parent_tool_use_id").is_none_or(Value::is_null)
        && message
            .get("model")
            .and_then(Value::as_str)
            .is_none_or(|model| format_claude_model(model).is_some());
    if main {
        record_context_model(state, message);
    }
    if main && batch.resolved_model.is_none() {
        if let Some(model) = message
            .get("model")
            .and_then(Value::as_str)
            .and_then(format_claude_model)
        {
            batch.resolved_model = Some(model);
            batch.resolved_model_source = Some("claude.assistant");
        }
    }
    if let Some(usage) = message.get("usage").and_then(usage_from_value) {
        if main {
            apply_message_usage(state, batch, usage);
        }
    }
    if let Some(content) = message.get("content").and_then(Value::as_array) {
        for (index, block) in content.iter().enumerate() {
            let block_kind = block
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(text) = claude_block_text(block, block_kind) else {
                continue;
            };
            let key = claude_assistant_block_key(state, message, block_kind, index, text);
            emit_authoritative_text(provider_run_id, state, batch, &key, block_kind, text);
            if state
                .emitted_text_by_block
                .get(&key)
                .is_some_and(|emitted| emitted == text)
            {
                state.completed_text_blocks.insert(key);
            }
        }
    }
}

// Match the observed main model; result totals can include other models and subagents.
fn record_context_model(state: &mut ClaudeRuntimeState, message: &Value) {
    let Some(model) = message
        .get("model")
        .and_then(Value::as_str)
        .and_then(format_claude_model)
    else {
        return;
    };
    let model = model.strip_prefix("claude/").unwrap_or(&model).to_string();
    if state.observed_context_model.as_ref() != Some(&model) {
        state.last_context_window = None;
        state.last_context_tokens = None;
        state.observed_context_model = Some(model);
    }
}

fn result_context_window(state: &ClaudeRuntimeState, value: &Value) -> Option<u64> {
    let model = state.observed_context_model.as_deref()?;
    let models = value.get("modelUsage")?.as_object()?;
    if let Some(usage) = models.get(model) {
        return usage
            .get("contextWindow")?
            .as_u64()
            .filter(|limit| *limit > 0);
    }
    let mut matching = models
        .values()
        .filter(|usage| usage.get("canonicalModel").and_then(Value::as_str) == Some(model));
    let usage = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    usage
        .get("contextWindow")?
        .as_u64()
        .filter(|limit| *limit > 0)
}

fn apply_result_message(
    state: &mut ClaudeRuntimeState,
    value: &Value,
    batch: &mut ProviderPromptSignalBatch,
) {
    if let Some(session_id) = string_field(value, "session_id") {
        record_claude_session_id(state, batch, session_id);
    }
    if !result_answers_active_prompt(state, value) {
        // The notification result ends its turn even when a prompt is already queued in Claude.
        // Keep that prompt active: only the result naming its uuid can complete it.
        if state.own_turn {
            // A steer this turn never read is answered in Claude's next turn: both are one turn
            // of the agent, which ends with the result that names the steer.
            if !state.steers_own_turn {
                batch.provider_own_turn = match batch.provider_own_turn {
                    ProviderOwnTurnSignal::Running => ProviderOwnTurnSignal::StartedAndEnded,
                    _ => ProviderOwnTurnSignal::Ended,
                };
            }
            state.own_turn = false;
            state.tool_transcript.clear();
        }
        return;
    }
    if let Some(limit) = result_context_window(state, value) {
        state.last_context_window = Some(limit);
    }
    if let Some(usage_value) = value.get("usage") {
        if let Some(breakdown) = context_tokens_breakdown_from_value(usage_value) {
            batch.context_tokens_breakdown.get_or_insert(breakdown);
        }
        if let Some(mut usage) = usage_from_value(usage_value) {
            usage.turn_accounting = crate::usage_accounting::claude_usage(usage_value);
            usage.accounting = usage.turn_accounting;
            // The result sums API calls. Preserve billing, replace only context.
            usage.context_tokens = state.last_context_tokens;
            usage.context_window = state.last_context_window;
            batch.resolved_usage_tokens_total = usage.total_tokens;
            batch.resolved_usage = Some(usage);
        }
    }
    batch.model_usage = super::model_usage::result_model_totals(value);
    if claude_result_is_error(value) {
        batch.explicit_provider_error = true;
        batch.terminal_failure = Some(claude_result_error_message(value));
    }
    complete_claude_turn(state, batch);
}

fn claude_result_is_error(value: &Value) -> bool {
    let subtype = value
        .get("subtype")
        .and_then(Value::as_str)
        .unwrap_or_default();
    value
        .get("is_error")
        .and_then(Value::as_bool)
        .unwrap_or(subtype != "success")
}

fn claude_result_error_message(value: &Value) -> String {
    string_field(value, "error")
        .or_else(|| string_field(value, "result"))
        .or_else(|| {
            value
                .get("errors")
                .and_then(Value::as_array)
                .and_then(|errors| {
                    errors
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .find(|text| !text.is_empty())
                        .map(str::to_string)
                })
        })
        .or_else(|| string_field(value, "api_error"))
        .unwrap_or_else(|| "Claude Code reported an error".to_string())
}

/// An init after a completed task can open Claude's notification turn even when the next
/// prompt was already written. Ordinary prompt initialization can also omit user UUIDs.
fn starts_claudes_own_turn(state: &ClaudeRuntimeState, value: &Value) -> bool {
    (state.active_turn_id.is_none() || state.background_notification_pending)
        && value.get("subtype").and_then(Value::as_str) == Some("init")
        && value
            .get("user_message_uuids")
            .and_then(Value::as_array)
            .is_none_or(Vec::is_empty)
}

/// Claude also runs turns no Chariox prompt asked for, such as the one that
/// reports a finished background task. Its `result` names no user message and
/// can arrive after the next prompt was written, which Claude answers in a
/// later turn whose `result` names that prompt's `uuid`.
fn result_answers_active_prompt(state: &ClaudeRuntimeState, value: &Value) -> bool {
    let Some(uuid) = state
        .active_prompt_message
        .as_ref()
        .and_then(|message| message.get("uuid"))
        .and_then(Value::as_str)
    else {
        // A prompt without a uuid was handed over by the previous kernel program.
        return true;
    };
    let named = value
        .get("user_message_uuids")
        .and_then(Value::as_array)
        .filter(|uuids| !uuids.is_empty());
    match named {
        Some(named) => named
            .iter()
            .filter_map(Value::as_str)
            .any(|named| named.eq_ignore_ascii_case(uuid)),
        // Official Claude error results (such as `usage_limit_reached`) can omit
        // `user_message_uuids`. When no background own-turn is running, that error
        // ends the active prompt's turn rather than hanging forever.
        None => !state.own_turn && state.active_turn_id.is_some() && claude_result_is_error(value),
    }
}

pub fn complete_claude_turn(state: &mut ClaudeRuntimeState, batch: &mut ProviderPromptSignalBatch) {
    let message_id = state
        .session_id
        .as_ref()
        .map(|session_id| format!("claude:{session_id}:{}", state.result_number))
        .unwrap_or_else(|| format!("claude:result:{}", state.result_number));
    state.result_number += 1;
    batch.completions.push(ProviderAssistantCompletion {
        message_id,
        completed_at_ms: unix_epoch_ms(),
    });
    batch.prompt_completed = true;
    if state.own_turn {
        batch.provider_own_turn = match batch.provider_own_turn {
            ProviderOwnTurnSignal::Running => ProviderOwnTurnSignal::StartedAndEnded,
            _ => ProviderOwnTurnSignal::Ended,
        };
    }
    state.active_turn_id = None;
    state.own_turn = false;
    state.tool_transcript.clear();
}

fn record_claude_session_id(
    state: &mut ClaudeRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
    session_id: String,
) {
    if state.session_id.as_deref() != Some(session_id.as_str()) {
        state.session_id = Some(session_id.clone());
    }
    if state.active_prompt_message.is_some() {
        batch.resolved_resume_state = Some(ProviderResumeState::from_claude_session_id(session_id));
    }
}

fn emit_stream_text_delta(
    provider_run_id: &str,
    state: &mut ClaudeRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
    key: &str,
    block_kind: &str,
    text: &str,
) {
    if text.is_empty() || state.completed_text_blocks.contains(key) {
        return;
    }
    state
        .emitted_text_by_block
        .entry(key.to_string())
        .or_default()
        .push_str(text);
    push_block_chunk(provider_run_id, batch, key, block_kind, text);
}

fn emit_authoritative_text(
    provider_run_id: &str,
    state: &mut ClaudeRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
    key: &str,
    block_kind: &str,
    text: &str,
) {
    if text.is_empty() {
        return;
    }
    let emitted = state
        .emitted_text_by_block
        .entry(key.to_string())
        .or_default();
    if text == emitted.as_str() || emitted.starts_with(text) {
        return;
    }
    let Some(suffix) = text.strip_prefix(emitted.as_str()) else {
        crate::logging::debug_with_fields(
            "daemon.provider.claude",
            "Claude assistant snapshot did not match the streamed prefix",
            serde_json::json!({
                "block_key": key,
                "streamed_len": emitted.len(),
                "completed_len": text.len(),
            }),
        );
        return;
    };
    push_block_chunk(provider_run_id, batch, key, block_kind, suffix);
    *emitted = text.to_string();
}

fn claude_stream_block_key(state: &ClaudeRuntimeState, event: &Value, block_kind: &str) -> String {
    let index = event.get("index").and_then(Value::as_u64).unwrap_or(0);
    claude_scoped_block_key(state.active_stream_message_id.as_deref(), block_kind, index)
}

fn claude_assistant_block_key(
    state: &mut ClaudeRuntimeState,
    message: &Value,
    block_kind: &str,
    index: usize,
    text: &str,
) -> String {
    let message_id = message.get("id").and_then(Value::as_str);
    let key = claude_scoped_block_key(message_id, block_kind, index as u64);
    if let Some(streamed) = message_id.and_then(|message_id| {
        claude_streamed_block_for_snapshot(state, message_id, &key, block_kind, text)
    }) {
        return streamed;
    }
    if message_id.is_some() && !state.emitted_text_by_block.contains_key(&key) {
        let legacy_key = claude_scoped_block_key(None, block_kind, index as u64);
        if let Some(emitted) = state.emitted_text_by_block.remove(&legacy_key) {
            state.emitted_text_by_block.insert(key.clone(), emitted);
        }
        if state.completed_text_blocks.remove(&legacy_key) {
            state.completed_text_blocks.insert(key.clone());
        }
    }
    key
}

/// Claude Code sends one `assistant` event per content block, so a snapshot's
/// array index is not the block's stream index: a reply that follows a
/// thinking block streams as block 1 but arrives here as block 0. Use the
/// streamed block of the same message and kind whose text the snapshot
/// continues. A block whose snapshot already arrived ranks after one still
/// streaming (an earlier block's text can be a prefix of a later one's), then
/// the longest streamed text wins, then the snapshot's own key.
fn claude_streamed_block_for_snapshot(
    state: &ClaudeRuntimeState,
    message_id: &str,
    key: &str,
    block_kind: &str,
    text: &str,
) -> Option<String> {
    let prefix = format!("message:{message_id}:{block_kind}:");
    state
        .emitted_text_by_block
        .iter()
        .filter(|(candidate, emitted)| {
            candidate.starts_with(&prefix)
                && !emitted.is_empty()
                && text.starts_with(emitted.as_str())
        })
        .max_by_key(|(candidate, emitted)| {
            (
                !state.completed_text_blocks.contains(candidate.as_str()),
                emitted.len(),
                candidate.as_str() == key,
            )
        })
        .map(|(candidate, _)| candidate.clone())
}

fn claude_scoped_block_key(message_id: Option<&str>, block_kind: &str, index: u64) -> String {
    match message_id {
        Some(message_id) => format!("message:{message_id}:{block_kind}:{index}"),
        None => format!("legacy:{block_kind}:{index}"),
    }
}

fn claude_block_text<'a>(block: &'a Value, block_kind: &str) -> Option<&'a str> {
    match block_kind {
        "thinking" => block
            .get("thinking")
            .or_else(|| block.get("text"))
            .and_then(Value::as_str),
        _ => block.get("text").and_then(Value::as_str),
    }
}

/// One merge key per content block, so text written after a tool call is its
/// own transcript entry below that call instead of folding into the first
/// text block of the run.
fn push_block_chunk(
    provider_run_id: &str,
    batch: &mut ProviderPromptSignalBatch,
    block_key: &str,
    block_kind: &str,
    text: &str,
) {
    if text.is_empty() {
        return;
    }
    let (kind, role) = match block_kind {
        "thinking" => (TerminalOutputKind::ProviderReasoning, "reasoning"),
        _ => (TerminalOutputKind::ProviderOutput, "assistant"),
    };
    batch.chunks.push(ProviderPromptChunk {
        kind,
        merge_key: Some(format!("claude:{provider_run_id}:{block_key}:{role}")),
        bytes: text.as_bytes().to_vec(),
    });
}

fn string_field(value: &Value, field: &str) -> Option<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

fn format_claude_model(model: &str) -> Option<String> {
    let model = model.trim();
    // Claude emits synthetic assistant messages for failures such as quota
    // exhaustion. Their placeholder is not an observed execution model.
    if model.is_empty() || model.strip_prefix("claude/").unwrap_or(model) == "<synthetic>" {
        return None;
    }
    if model.starts_with("claude/") {
        Some(model.to_string())
    } else {
        Some(format!("claude/{model}"))
    }
}

fn apply_message_usage(
    state: &mut ClaudeRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
    mut usage: ProviderRunTokenUsage,
) {
    if let Some(context) = usage.context_tokens {
        state.last_context_tokens = Some(context);
    }
    // Output-only streaming deltas must not erase the input context.
    usage.context_tokens = state.last_context_tokens;
    usage.context_window = state.last_context_window;
    batch.resolved_usage_tokens_total = usage.total_tokens;
    batch.resolved_usage = Some(usage);
}

fn usage_from_value(value: &Value) -> Option<ProviderRunTokenUsage> {
    let input = u64_field(value, "input_tokens")
        .or_else(|| u64_field(value, "input"))
        .unwrap_or_default();
    let output = u64_field(value, "output_tokens")
        .or_else(|| u64_field(value, "output"))
        .unwrap_or_default();
    let cache_create = u64_field(value, "cache_creation_input_tokens").unwrap_or_default();
    let cache_read = u64_field(value, "cache_read_input_tokens").unwrap_or_default();
    let total = u64_field(value, "total_tokens")
        .unwrap_or_else(|| input + output + cache_create + cache_read);
    (total > 0).then_some(ProviderRunTokenUsage {
        accounting: crate::usage_accounting::claude_usage(value),
        turn_accounting: None,
        total_tokens: Some(total),
        last_tokens: Some(output),
        context_tokens: [
            "input_tokens",
            "input",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ]
        .iter()
        .any(|field| value.get(*field).is_some())
        .then_some(input + cache_create + cache_read),
        context_window: None,
    })
}

fn context_tokens_breakdown_from_value(
    value: &Value,
) -> Option<crate::provider::ProviderContextTokens> {
    let kept = u64_field(value, "cache_read_input_tokens");
    let base = u64_field(value, "input_tokens").or_else(|| u64_field(value, "input"));
    let cache_create = u64_field(value, "cache_creation_input_tokens");
    let new = match (base, cache_create) {
        (Some(base), Some(create)) => base.checked_add(create),
        (Some(base), None) if kept.is_some() => Some(base),
        _ => None,
    };
    let breakdown = crate::provider::ProviderContextTokens { kept, new };
    breakdown.has_any().then_some(breakdown)
}

fn u64_field(value: &Value, field: &str) -> Option<u64> {
    value.get(field).and_then(Value::as_u64)
}

#[cfg(test)]
mod accounting_tests {
    use super::*;
    use serde_json::json;

    fn message_usage() -> Value {
        json!({
            "input_tokens": 7,
            "output_tokens": 3,
            "cache_creation_input_tokens": 2,
            "cache_read_input_tokens": 3
        })
    }

    #[test]
    fn claude_stream_reports_measured_counters_without_turn_authority() {
        let (mut state, mut batch) = super::super::tests::parser_state();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "stream_event",
                "event": {"type": "message_start", "message": {"usage": message_usage()}}
            }),
            &mut batch,
        );
        let usage = batch.resolved_usage.unwrap();
        let measured = usage
            .accounting
            .expect("official message counters are measured");
        assert_eq!(measured.input, Some(12));
        assert_eq!(measured.cached_input, Some(3));
        assert_eq!(measured.cache_write, Some(2));
        assert_eq!(measured.output, Some(3));
        assert_eq!(usage.turn_accounting, None);
        assert_eq!(usage.context_tokens, Some(12));
    }

    #[test]
    fn claude_message_start_sets_provider_activity_and_context_breakdown() {
        let (mut state, mut batch) = super::super::tests::parser_state();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "stream_event",
                "event": {
                    "type": "message_start",
                    "message": {
                        "id": "msg-1",
                        "model": "claude-sonnet-5-5",
                        "usage": {
                            "input_tokens": 20,
                            "cache_creation_input_tokens": 500,
                            "cache_read_input_tokens": 10000
                        }
                    }
                }
            }),
            &mut batch,
        );
        assert!(batch.provider_activity);
        assert_eq!(
            batch.context_tokens_breakdown,
            Some(crate::provider::ProviderContextTokens {
                kept: Some(10_000),
                new: Some(520),
            })
        );

        let (mut state_miss, mut batch_miss) = super::super::tests::parser_state();
        apply_claude_message(
            "run-2",
            &mut state_miss,
            json!({
                "type": "stream_event",
                "event": {
                    "type": "message_start",
                    "message": {
                        "id": "msg-2",
                        "usage": {
                            "input_tokens": 20,
                            "cache_creation_input_tokens": 10500,
                            "cache_read_input_tokens": 0
                        }
                    }
                }
            }),
            &mut batch_miss,
        );
        assert_eq!(
            batch_miss.context_tokens_breakdown,
            Some(crate::provider::ProviderContextTokens {
                kept: Some(0),
                new: Some(10_520),
            })
        );

        let (mut state_unknown, mut batch_unknown) = super::super::tests::parser_state();
        apply_claude_message(
            "run-3",
            &mut state_unknown,
            json!({
                "type": "stream_event",
                "event": {
                    "type": "message_start",
                    "message": {
                        "id": "msg-3",
                        "usage": { "input_tokens": 20 }
                    }
                }
            }),
            &mut batch_unknown,
        );
        assert!(batch_unknown.provider_activity);
        assert_eq!(batch_unknown.context_tokens_breakdown, None);
    }

    #[test]
    fn claude_result_replaces_stream_counters_and_repeats_without_addition() {
        let (mut state, mut batch) = super::super::tests::parser_state();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "stream_event",
                "event": {"type": "message_start", "message": {"usage": message_usage()}}
            }),
            &mut batch,
        );
        let result = json!({
            "type": "result", "subtype": "success", "result": "",
            "usage": {
                "input_tokens": 20, "output_tokens": 5,
                "cache_creation_input_tokens": 4, "cache_read_input_tokens": 6
            }
        });
        apply_claude_message("run-1", &mut state, result.clone(), &mut batch);
        let usage = batch.resolved_usage.unwrap();
        let measured = usage
            .turn_accounting
            .expect("result counters represent the whole turn");
        assert_eq!(measured.input, Some(30));
        assert_eq!(measured.cached_input, Some(6));
        assert_eq!(measured.cache_write, Some(4));
        assert_eq!(measured.output, Some(5));
        assert_eq!(usage.accounting, Some(measured));
        assert_eq!(usage.total_tokens, Some(35));
        assert_eq!(usage.context_tokens, Some(12));
        apply_claude_message("run-1", &mut state, result, &mut batch);
        assert_eq!(batch.resolved_usage, Some(usage));
    }

    #[test]
    fn claude_output_only_delta_keeps_context_without_inventing_accounting() {
        let (mut state, mut batch) = super::super::tests::parser_state();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "stream_event",
                "event": {"type": "message_start", "message": {"usage": message_usage()}}
            }),
            &mut batch,
        );
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "stream_event", "event": {
                    "type": "message_delta", "usage": {"output_tokens": 4}
                }
            }),
            &mut batch,
        );
        let usage = batch.resolved_usage.unwrap();
        assert_eq!(usage.context_tokens, Some(12));
        assert_eq!(usage.last_tokens, Some(4));
        assert_eq!(usage.accounting, None);
        assert_eq!(usage.turn_accounting, None);
    }

    #[test]
    fn claude_incomplete_or_invalid_counters_do_not_invent_turn_accounting() {
        let partial = usage_from_value(&json!({"input_tokens": 10, "output_tokens": 2})).unwrap();
        let measured = partial
            .accounting
            .expect("reported categories remain visible");
        assert_eq!(measured.input, None);
        assert_eq!(measured.cached_input, None);
        assert_eq!(measured.cache_write, None);
        assert_eq!(measured.output, Some(2));
        assert_eq!(partial.turn_accounting, None);
        for counters in [
            json!({"input_tokens": 10}),
            json!({"input_tokens": 10, "output_tokens": 2, "cache_read_input_tokens": -1}),
        ] {
            let usage =
                usage_from_value(&counters).expect("existing scalar counters remain visible");
            assert_eq!(usage.accounting, None);
            assert_eq!(usage.turn_accounting, None);
            let (mut state, mut batch) = super::super::tests::parser_state();
            apply_claude_message(
                "run-1",
                &mut state,
                json!({
                    "type": "result", "subtype": "success", "result": "", "usage": counters
                }),
                &mut batch,
            );
            let usage = batch.resolved_usage.unwrap();
            assert_eq!(usage.accounting, None);
            assert_eq!(usage.turn_accounting, None);
        }
    }

    fn submit_accounting_fixture_prompt(
        run: &crate::provider::RuntimeProviderRun,
        state: &mut ClaudeRuntimeState,
        text: &str,
    ) -> String {
        state.active_model = run.model().to_string();
        state.active_variant = run.variant().map(str::to_string);
        state.active_execution_mode = run.execution_mode();
        state.active_permission_level = run.permission_level();
        state.env = run.process_environment();
        state.env_remove = super::super::claude_env_remove(run);
        state.working_directory = run.working_directory().cloned();
        let envelope = crate::prompt_assembly::PromptEnvelope::new(
            text,
            "",
            Vec::new(),
            crate::prompt_assembly::PromptManifest::default(),
        );
        super::super::submit_claude_prompt(run, state, &envelope).unwrap();
        state.active_prompt_message.as_ref().unwrap()["uuid"]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn claude_nonmatching_result_cannot_replace_the_active_prompts_accounting() {
        let run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            "run-1",
            "session-1".into(),
            None,
            "claude".into(),
        );
        let (mut state, mut batch) = super::super::tests::parser_state();
        let prompt = submit_accounting_fixture_prompt(&run, &mut state, "current prompt");
        state.last_context_window = Some(4000);
        state.observed_context_model = Some("claude-sonnet-5-5".into());
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "stream_event",
                "event": {"type": "message_start", "message": {"usage": message_usage()}}
            }),
            &mut batch,
        );
        let measured = batch.resolved_usage;
        state.own_turn = true;
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "result", "subtype": "success", "result": "background notification",
                "user_message_uuids": ["a-different-background-prompt"],
                "modelUsage": {"claude-sonnet-5-5": {"contextWindow": 1000000}},
                "usage": {"input_tokens": 20, "output_tokens": 5,
                    "cache_creation_input_tokens": 4, "cache_read_input_tokens": 6}
            }),
            &mut batch,
        );
        assert_eq!(batch.resolved_usage, measured);
        assert_eq!(state.last_context_window, Some(4000));
        assert!(!batch.prompt_completed);
        assert_eq!(
            state.active_prompt_message.as_ref().unwrap()["uuid"],
            prompt
        );
        assert!(state.active_turn_id.is_some());
        assert!(!state.own_turn, "background-turn cleanup still completes");
    }

    #[test]
    fn claude_context_between_submitted_prompts_does_not_reuse_turn_accounting() {
        let worktree = crate::test_support::TestWorktree::new("claude-context-between-prompts");
        let path = worktree.path().join("usage.json");
        let mut app =
            crate::test_support::bootstrap_authenticated_app(crate::DaemonConfig::for_tests())
                .unwrap();
        let (session, agent) = crate::app::KernelSessionService::new(&mut app)
            .create_session(worktree.session_request())
            .unwrap();
        let mut run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            "run-1",
            session.id().into(),
            Some(agent.id().into()),
            "claude".into(),
        );
        let first_kernel_prompt = crate::session::PromptQueueItem::new(
            "first-kernel-prompt",
            "client",
            agent.id(),
            "first",
            crate::session::PromptStatus::Queued,
        );
        let second_kernel_prompt = crate::session::PromptQueueItem::new(
            "second-kernel-prompt",
            "client",
            agent.id(),
            "second",
            crate::session::PromptStatus::Queued,
        );
        let (mut state, mut first_batch) = super::super::tests::parser_state();
        let first_prompt = submit_accounting_fixture_prompt(&run, &mut state, "first prompt");
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "result", "subtype": "success", "result": "first",
                "user_message_uuids": [first_prompt.clone()],
                "usage": {"input_tokens": 20, "output_tokens": 5,
                    "cache_creation_input_tokens": 4, "cache_read_input_tokens": 6}
            }),
            &mut first_batch,
        );
        assert!(first_batch.prompt_completed);
        let first_usage = first_batch.resolved_usage.unwrap();
        assert!(first_usage.turn_accounting.is_some());
        crate::usage_accounting::record::provider_batch(
            &app.operational_history_store(),
            &run,
            &agent,
            &first_kernel_prompt,
            &first_batch,
        )
        .unwrap();
        let first_record = crate::usage_accounting::report::latest(
            &app.operational_history_store(),
            session.id(),
            first_kernel_prompt.id(),
            run.id(),
        )
        .unwrap()
        .unwrap();
        run.set_usage(first_usage);
        let second_prompt = submit_accounting_fixture_prompt(&run, &mut state, "second prompt");
        assert_ne!(first_prompt, second_prompt);
        state.usage_file = Some(path.clone());
        std::fs::write(
            &path,
            json!({"context_window": {"context_window_size": 4000,
            "current_usage": {"input_tokens": 100, "cache_creation_input_tokens": 20,
                "cache_read_input_tokens": 30}}})
            .to_string(),
        )
        .unwrap();
        let mut second_batch = ProviderPromptSignalBatch::default();
        super::super::usage::apply_claude_usage_capture(&run, &mut state, &mut second_batch);
        let context_only = second_batch.resolved_usage.unwrap();
        assert_eq!(context_only.total_tokens, first_usage.total_tokens);
        assert_eq!(context_only.last_tokens, first_usage.last_tokens);
        assert_eq!(
            context_only.accounting, None,
            "a context-only observation is not measured provider evidence for the successor"
        );
        assert_eq!(context_only.context_tokens, Some(150));
        assert_eq!(context_only.turn_accounting, None);
        for prompt in [&first_kernel_prompt, &second_kernel_prompt] {
            crate::usage_accounting::record::provider_batch(
                &app.operational_history_store(),
                &run,
                &agent,
                prompt,
                &second_batch,
            )
            .unwrap();
        }
        assert_eq!(
            crate::usage_accounting::report::latest(
                &app.operational_history_store(),
                session.id(),
                first_kernel_prompt.id(),
                run.id()
            )
            .unwrap()
            .unwrap(),
            first_record,
            "an unreported context observation must retain this prompt's actual measured record"
        );
        let successor_record = crate::usage_accounting::report::latest(
            &app.operational_history_store(),
            session.id(),
            second_kernel_prompt.id(),
            run.id(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            successor_record.provider_counters, None,
            "run display counters are not measured evidence for another prompt"
        );
        assert_eq!(successor_record.usage, None);
        assert!(serde_json::to_value(&successor_record)
            .unwrap()
            .get("api_equivalent_nanodollars")
            .is_none());

        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "result", "subtype": "success", "result": "second",
                "user_message_uuids": [second_prompt],
                "usage": {"input_tokens": 12, "output_tokens": 4,
                    "cache_creation_input_tokens": 2, "cache_read_input_tokens": 3}
            }),
            &mut second_batch,
        );
        assert!(second_batch.prompt_completed);
        let second_usage = second_batch.resolved_usage.unwrap();
        assert_ne!(second_usage.turn_accounting, first_usage.turn_accounting);
        assert_eq!(second_usage.turn_accounting.unwrap().input, Some(17));
        std::fs::write(
            &path,
            json!({"context_window": {"context_window_size": 4000,
            "current_usage": {"input_tokens": 220}}})
            .to_string(),
        )
        .unwrap();
        super::super::usage::apply_claude_usage_capture(&run, &mut state, &mut second_batch);
        let final_usage = second_batch.resolved_usage.unwrap();
        assert_eq!(final_usage.accounting, second_usage.accounting);
        assert_eq!(final_usage.turn_accounting, second_usage.turn_accounting);
        assert_eq!(final_usage.total_tokens, second_usage.total_tokens);
        assert_eq!(final_usage.context_tokens, Some(220));
    }

    #[test]
    fn claude_mid_turn_usage_limit_result_without_user_message_uuids_ends_active_turn() {
        let run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            "run-quota",
            "session-1".into(),
            None,
            "claude".into(),
        );
        let (mut state, mut batch) = super::super::tests::parser_state();
        let _prompt = submit_accounting_fixture_prompt(&run, &mut state, "active turn");
        assert!(!state.own_turn);
        assert!(state.active_turn_id.is_some());

        // Official Claude CLI exhausted-account result can omit `user_message_uuids`.
        apply_claude_message(
            "run-quota",
            &mut state,
            json!({
                "type": "result",
                "subtype": "success",
                "is_error": true,
                "api_error_status": 429,
                "api_error": "usage_limit_reached",
                "terminal_reason": "api_error",
                "num_turns": 1,
                "result": "You've hit your weekly limit \u{b7} resets Oct 28, 9pm (UTC)"
            }),
            &mut batch,
        );
        assert!(
            batch.prompt_completed,
            "error result must settle the active turn"
        );
        assert!(batch.explicit_provider_error);
        assert_eq!(state.active_turn_id, None);
        let failure = batch
            .terminal_failure
            .as_deref()
            .expect("quota error message must be preserved");
        assert!(failure.contains("hit your weekly limit"), "{failure}");
        let outcome = crate::provider::TurnOutcome::classify("claude", failure);
        assert_eq!(outcome.kind, crate::provider::TurnOutcomeKind::UsageLimit);
    }

    fn steer(text: &str) -> crate::prompt_assembly::PromptEnvelope {
        crate::prompt_assembly::PromptEnvelope::new(
            text,
            "",
            Vec::new(),
            crate::prompt_assembly::PromptManifest::default(),
        )
        .with_steering(true)
    }

    fn result_naming(uuids: &[&str]) -> Value {
        json!({"type": "result", "subtype": "success", "result": "done",
            "user_message_uuids": uuids})
    }

    /// Row 1788: a notice that reaches Claude just after its turn ended is refused, so it comes
    /// back as a prompt of its own, whose turn Chariox knows and whose tools can send.
    #[test]
    fn row1788_a_steer_after_the_turns_result_is_refused() {
        let run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            "run-late-steer",
            "session-1".into(),
            None,
            "claude".into(),
        );
        let (mut state, mut batch) = super::super::tests::parser_state();
        let prompt = submit_accounting_fixture_prompt(&run, &mut state, "the turn");
        super::super::submit_claude_prompt(&run, &mut state, &steer("in time")).unwrap();
        let in_time = state.active_prompt_message.as_ref().unwrap()["uuid"].clone();
        apply_claude_message(
            "run-late-steer",
            &mut state,
            result_naming(&[&prompt, in_time.as_str().unwrap()]),
            &mut batch,
        );
        assert!(batch.prompt_completed);

        let error = super::super::submit_claude_prompt(&run, &mut state, &steer("too late"))
            .expect_err("the turn it was meant for is over");
        assert!(
            matches!(
                error,
                crate::error::DaemonError::ProviderPromptSteerRejected { .. }
            ),
            "{error:?}"
        );
        assert_eq!(state.active_turn_id, None);
        // The next prompt starts a turn as ever.
        submit_accounting_fixture_prompt(&run, &mut state, "the notice's own turn");
        assert!(state.active_turn_id.is_some());
    }

    /// Row 1788: Claude answers a steer its own turn never read in its next turn. The agent's
    /// turn goes on until that answer, and ends once.
    #[test]
    fn row1788_a_steer_claudes_own_turn_did_not_read_keeps_the_turn_running() {
        let run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            "run-own-steer",
            "session-1".into(),
            None,
            "claude".into(),
        );
        let (mut state, _) = super::super::tests::parser_state();
        state.active_turn_id = None;
        // The fixture run's selection, as the process runs it.
        submit_accounting_fixture_prompt(&run, &mut state, "before");
        super::super::clear_active_claude_turn(&mut state);
        let init = json!({"type": "system", "subtype": "init"});
        let own_result = json!({"type": "result", "subtype": "success", "result": "reported"});

        let mut batch = ProviderPromptSignalBatch::default();
        apply_claude_message("run-own-steer", &mut state, init.clone(), &mut batch);
        assert_eq!(batch.provider_own_turn, ProviderOwnTurnSignal::Running);
        super::super::submit_claude_prompt(&run, &mut state, &steer("first")).unwrap();
        super::super::submit_claude_prompt(&run, &mut state, &steer("second")).unwrap();
        let second = state.active_prompt_message.as_ref().unwrap()["uuid"].clone();

        let mut batch = ProviderPromptSignalBatch::default();
        apply_claude_message("run-own-steer", &mut state, own_result.clone(), &mut batch);
        assert_eq!(batch.provider_own_turn, ProviderOwnTurnSignal::None);
        assert!(!batch.prompt_completed);
        assert!(state.active_turn_id.is_some());
        apply_claude_message(
            "run-own-steer",
            &mut state,
            result_naming(&[second.as_str().unwrap()]),
            &mut batch,
        );
        assert!(batch.prompt_completed);
        super::super::clear_active_claude_turn(&mut state);

        // With nothing steered, the own turn ends with its result.
        let mut batch = ProviderPromptSignalBatch::default();
        apply_claude_message("run-own-steer", &mut state, init, &mut batch);
        submit_accounting_fixture_prompt(&run, &mut state, "a prompt behind it");
        apply_claude_message("run-own-steer", &mut state, own_result, &mut batch);
        assert_eq!(
            batch.provider_own_turn,
            ProviderOwnTurnSignal::StartedAndEnded
        );
        assert!(!batch.prompt_completed);
    }

    #[test]
    fn claude_error_result_falls_back_to_errors_or_api_error_and_respects_own_turn() {
        let run = crate::provider::RuntimeProviderRun::from_control_capability_inference(
            "run-quota-2",
            "session-1".into(),
            None,
            "claude".into(),
        );
        let (mut state, mut batch) = super::super::tests::parser_state();
        let _prompt = submit_accounting_fixture_prompt(&run, &mut state, "active turn");
        // An own-turn error without `user_message_uuids` must end only the own turn.
        state.own_turn = true;
        apply_claude_message(
            "run-quota-2",
            &mut state,
            json!({
                "type": "result",
                "subtype": "error",
                "is_error": true,
                "result": "background turn failed"
            }),
            &mut batch,
        );
        assert!(!batch.prompt_completed);
        assert!(!state.own_turn);
        assert!(state.active_turn_id.is_some());

        // A result naming a different prompt uuid must not end this active prompt.
        apply_claude_message(
            "run-quota-2",
            &mut state,
            json!({
                "type": "result",
                "subtype": "error",
                "is_error": true,
                "user_message_uuids": ["other-prompt-uuid"],
                "result": "other turn failed"
            }),
            &mut batch,
        );
        assert!(!batch.prompt_completed);
        assert!(state.active_turn_id.is_some());

        // Empty `result` falls back to `errors[0]` / `api_error` and ends the active turn.
        apply_claude_message(
            "run-quota-2",
            &mut state,
            json!({
                "type": "result",
                "subtype": "error",
                "is_error": true,
                "result": "",
                "errors": ["You've hit your session limit \u{b7} resets 9pm (UTC)"]
            }),
            &mut batch,
        );
        assert!(batch.prompt_completed);
        assert!(batch.explicit_provider_error);
        let failure = batch.terminal_failure.as_deref().unwrap();
        assert_eq!(
            crate::provider::TurnOutcome::classify("claude", failure).kind,
            crate::provider::TurnOutcomeKind::UsageLimit
        );
    }

    #[test]
    fn claude_api_retry_is_reported_without_counting_as_output() {
        let retry = json!({
            "type": "system",
            "subtype": "api_retry",
            "attempt": 1,
            "max_retries": 10,
            "retry_delay_ms": 500,
            "error_status": 503,
            "error": "Connection error"
        });
        let (mut state, mut batch) = super::super::tests::parser_state();
        apply_claude_message("run-call-retry", &mut state, retry, &mut batch);
        assert_eq!(
            batch.provider_api_retry.as_deref(),
            Some("Connection error (HTTP 503)")
        );
        assert!(
            !batch.has_output(),
            "api_retry must not count as forward provider output"
        );
    }
}
