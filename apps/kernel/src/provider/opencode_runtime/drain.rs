use std::sync::mpsc::TryRecvError;

use crate::error::DaemonError;
use crate::provider::run_actor::ProviderNativeInteractionBridge;
use crate::terminal::TerminalOutputKind;

use super::parts::{handle_message_part_delta, handle_message_part_updated};
use super::permission::handle_permission_request;
use super::snapshot::{
    collect_new_completed_assistant_messages, latest_assistant_usage_tokens,
    opencode_message_completes_active_prompt, opencode_messages_active_prompt_failure,
    opencode_messages_complete_active_prompt, opencode_messages_have_active_user_without_assistant,
    opencode_messages_have_empty_active_assistant, record_snapshot_message_metadata,
    render_snapshot_output_chunks,
};
use super::state::OpenCodeEventDrainResult;
use super::transcript::{
    format_session_status, render_session_error_transcript_update, render_stopped_tool_update,
    session_status_merge_key,
};
use super::{OpenCodeAssistantCompletion, OpenCodeOutputChunk, OpenCodeRuntimeState};
use crate::provider::{OpenCodeClient, OpenCodeEvent, RuntimeProviderRun};

const OPENCODE_EVENT_RESUBSCRIBE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
const OPENCODE_EVENT_RESUBSCRIBE_RETRY_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(100);
const OPENCODE_EVENT_DRAIN_MAX_EVENTS: usize = 256;
const OPENCODE_EVENT_DRAIN_BUDGET: std::time::Duration = std::time::Duration::from_millis(10);
const OPENCODE_EMPTY_IDLE_ASSISTANT_GRACE: std::time::Duration = std::time::Duration::from_secs(5);
pub(crate) const OPENCODE_EMPTY_IDLE_ASSISTANT_FAILURE: &str =
    "OpenCode stopped without sending a reply, so this request was stopped.";

pub(in crate::provider) fn drain_opencode_events(
    run: &RuntimeProviderRun,
    state: &mut OpenCodeRuntimeState,
    native_interaction_bridge: Option<std::sync::Arc<dyn ProviderNativeInteractionBridge>>,
) -> Result<OpenCodeEventDrainResult, DaemonError> {
    let provider_run_id = run.id();
    let mut chunks = Vec::new();
    let mut completions = Vec::new();
    let mut prompt_completed = false;
    let mut terminal_failure = None;
    let mut explicit_provider_error = false;
    let mut notices = Vec::new();
    let mut resolved_model = None;
    let mut resolved_model_source = None;
    let mut resolved_variant = None;
    let mut resolved_usage_tokens_total = None;
    let drain_active_user_message_id = state.active_user_message_id.clone();

    if state.active_user_message_id.is_some() && state.take_adopted_reconcile_pending() {
        let client = OpenCodeClient::new(provider_run_id, &state.base_url)?;
        if let Ok(snapshot) = client.snapshot(&state.session_id) {
            if resolved_model.is_none() {
                resolved_model = snapshot
                    .messages
                    .iter()
                    .rev()
                    .find_map(|message| message.info.resolved_model());
                if resolved_model.is_some() {
                    resolved_model_source = Some("snapshot");
                }
            }
            if resolved_variant.is_none() {
                resolved_variant = snapshot
                    .messages
                    .iter()
                    .rev()
                    .find_map(|message| message.info.resolved_variant());
            }
            if let Some(total_tokens) = latest_assistant_usage_tokens(&snapshot.messages) {
                resolved_usage_tokens_total = Some(total_tokens);
            }
            record_snapshot_message_metadata(state, &snapshot.messages);
            let snapshot_chunks = render_snapshot_output_chunks(
                state,
                run.remote_extension_manifest(),
                &snapshot.messages,
            );
            chunks.extend(snapshot_chunks.chunks);
            if state.last_status.as_ref() != Some(&snapshot.status) {
                state.last_status = Some(snapshot.status.clone());
                chunks.push(OpenCodeOutputChunk {
                    kind: TerminalOutputKind::ProviderStatus,
                    merge_key: Some(session_status_merge_key(&snapshot.status.kind).to_string()),
                    bytes: format_session_status(&snapshot.status).into_bytes(),
                });
            }
            let snapshot_failure = opencode_messages_active_prompt_failure(
                state,
                &snapshot.messages,
                drain_active_user_message_id.as_deref(),
                snapshot.status.kind == "idle",
            );
            if let Some(message) = snapshot_failure {
                record_terminal_failure(
                    state,
                    message,
                    &mut chunks,
                    &mut completions,
                    &mut notices,
                    &mut terminal_failure,
                    &mut explicit_provider_error,
                    true,
                    &mut prompt_completed,
                    drain_active_user_message_id.as_deref(),
                );
            } else {
                let snapshot_completions =
                    collect_new_completed_assistant_messages(state, &snapshot.messages);
                if !snapshot_completions.is_empty() {
                    completions.extend(snapshot_completions);
                }
                if snapshot.status.kind == "idle"
                    && (opencode_messages_complete_active_prompt(state, &snapshot.messages)
                        || state.active_terminal_assistant_message_id.is_some())
                {
                    prompt_completed = true;
                    state.active_terminal_assistant_message_id = None;
                    state.active_user_message_id = None;
                }
            }
        }
    }

    let started = std::time::Instant::now();
    for _ in 0..OPENCODE_EVENT_DRAIN_MAX_EVENTS {
        // MP-08 / MP-10: publish ready text before a long render burst. The
        // next actor poll resumes the same queue without losing an event.
        // Once completion was observed, inspect the remaining queued events so
        // a sibling failure still overrides completion in this drain.
        if !chunks.is_empty()
            && !prompt_completed
            && started.elapsed() >= OPENCODE_EVENT_DRAIN_BUDGET
        {
            break;
        }
        let event = state
            .pending_event
            .take()
            .map(Ok)
            .unwrap_or_else(|| state.event_subscription.receiver.try_recv());
        // Completion clears the state's active prompt. Keep inspecting queued
        // failures with this drain's captured identity before returning success,
        // including failures behind metadata/HTTP reconciliation barriers.
        if !chunks.is_empty() && !prompt_completed {
            match &event {
                Ok(next) if event_needs_blocking_work(state, next) => {
                    state.pending_event = event.ok();
                    break;
                }
                Err(TryRecvError::Disconnected) => break,
                _ => {}
            }
        }
        match event {
            Ok(OpenCodeEvent::MessageUpdated { info }) => {
                if info.session_id != state.session_id {
                    continue;
                }
                if resolved_model.is_none() {
                    resolved_model = info.resolved_model();
                    if resolved_model.is_some() {
                        resolved_model_source = Some("message.updated");
                    }
                }
                if resolved_variant.is_none() {
                    resolved_variant = info.resolved_variant();
                }
                if info.role == "assistant" {
                    let total_tokens = info.total_tokens();
                    if total_tokens > 0 {
                        resolved_usage_tokens_total = Some(total_tokens);
                    }
                    state.record_assistant_message_usage(&info);
                }
                state
                    .message_roles
                    .insert(info.id.clone(), info.role.clone());
                state
                    .message_parent_ids
                    .insert(info.id.clone(), info.parent_id.clone());
                if info.session_id == state.session_id
                    && info.role == "assistant"
                    && state.matches_prompt_parent(
                        drain_active_user_message_id.as_deref(),
                        info.parent_id.as_deref(),
                    )
                {
                    if let Some(message) = info.terminal_error_message() {
                        record_terminal_failure(
                            state,
                            message,
                            &mut chunks,
                            &mut completions,
                            &mut notices,
                            &mut terminal_failure,
                            &mut explicit_provider_error,
                            true,
                            &mut prompt_completed,
                            drain_active_user_message_id.as_deref(),
                        );
                        continue;
                    }
                }
                if info.session_id == state.session_id
                    && info.role == "assistant"
                    && state.message_belongs_to_active_prompt(&info.id)
                    && info.time.completed.is_some()
                    && info.is_terminal_assistant_completion()
                    && state
                        .completed_assistant_message_ids
                        .insert(info.id.clone())
                {
                    if state.active_user_message_id.is_some() {
                        state.active_terminal_assistant_message_id = Some(info.id.clone());
                    }
                    completions.push(OpenCodeAssistantCompletion {
                        message_id: info.id.clone(),
                        completed_at_ms: info.time.completed.unwrap_or_default(),
                    });
                }
                if opencode_message_completes_active_prompt(state, &info) {
                    let client = OpenCodeClient::new(provider_run_id, &state.base_url)?;
                    if let Ok(messages) = client.recent_messages(&state.session_id) {
                        if let Some(total_tokens) = latest_assistant_usage_tokens(&messages) {
                            resolved_usage_tokens_total = Some(total_tokens);
                        }
                        record_snapshot_message_metadata(state, &messages);
                        chunks.extend(
                            render_snapshot_output_chunks(
                                state,
                                run.remote_extension_manifest(),
                                &messages,
                            )
                            .chunks,
                        );
                        let snapshot_completions =
                            collect_new_completed_assistant_messages(state, &messages);
                        completions.extend(snapshot_completions);
                    }
                }
            }
            Ok(OpenCodeEvent::MessagePartDelta {
                session_id,
                message_id,
                part_id,
                field,
                delta,
                ..
            }) => {
                handle_message_part_delta(
                    state,
                    provider_run_id,
                    session_id,
                    message_id,
                    part_id,
                    field,
                    delta,
                    &mut chunks,
                )?;
            }
            Ok(OpenCodeEvent::MessagePartUpdated { part }) => {
                handle_message_part_updated(
                    state,
                    provider_run_id,
                    run.remote_extension_manifest(),
                    *part,
                    &mut chunks,
                )?;
            }
            Ok(OpenCodeEvent::SessionError {
                session_id,
                message,
            }) => {
                if session_id == state.session_id {
                    // SSE session errors have no prompt id. After reuse, a delayed
                    // error may belong to the cancelled turn. Current-message
                    // evidence can settle it immediately; otherwise idle polling
                    // must establish a stalled follow-up before closing the turn.
                    let message = if state.session_errors_require_prompt_match {
                        let client = OpenCodeClient::new(provider_run_id, &state.base_url)?;
                        let Some(current_error) = client
                            .recent_messages(&state.session_id)
                            .ok()
                            .and_then(|messages| {
                                opencode_messages_active_prompt_failure(
                                    state,
                                    &messages,
                                    drain_active_user_message_id.as_deref(),
                                    false,
                                )
                            })
                        else {
                            state.note_unmatched_session_error(message);
                            continue;
                        };
                        current_error
                    } else {
                        message
                    };
                    record_terminal_failure(
                        state,
                        message,
                        &mut chunks,
                        &mut completions,
                        &mut notices,
                        &mut terminal_failure,
                        &mut explicit_provider_error,
                        true,
                        &mut prompt_completed,
                        drain_active_user_message_id.as_deref(),
                    );
                }
            }
            Ok(OpenCodeEvent::SessionStatus { session_id, status }) => {
                if session_id == state.session_id {
                    let kind = &status.kind;
                    if status.is_free_tier_limit() {
                        if let Some(message) = end_free_limit_retry(state, provider_run_id, &status)
                        {
                            record_terminal_failure(
                                state,
                                message,
                                &mut chunks,
                                &mut completions,
                                &mut notices,
                                &mut terminal_failure,
                                &mut explicit_provider_error,
                                true,
                                &mut prompt_completed,
                                drain_active_user_message_id.as_deref(),
                            );
                        }
                        continue;
                    }
                    if kind != "idle" {
                        let _ = state.unmatched_session_error_after_idle_grace(
                            false,
                            OPENCODE_EMPTY_IDLE_ASSISTANT_GRACE,
                        );
                    }
                    if state.last_status.as_ref() != Some(&status) {
                        state.last_status = Some(status.clone());
                        chunks.push(OpenCodeOutputChunk {
                            kind: TerminalOutputKind::ProviderStatus,
                            merge_key: Some(session_status_merge_key(kind).to_string()),
                            bytes: format_session_status(&status).into_bytes(),
                        });
                    }
                    // MP-08 / MP-10: busy/retry events already carry the live
                    // status. Reconcile history at idle, after ready SSE text.
                    if kind == "idle" && state.active_user_message_id.is_some() {
                        let client = OpenCodeClient::new(provider_run_id, &state.base_url)?;
                        if let Ok(messages) = client.recent_messages(&state.session_id) {
                            if let Some(total_tokens) = latest_assistant_usage_tokens(&messages) {
                                resolved_usage_tokens_total = Some(total_tokens);
                            }
                            record_snapshot_message_metadata(state, &messages);
                            let snapshot_chunks = render_snapshot_output_chunks(
                                state,
                                run.remote_extension_manifest(),
                                &messages,
                            );
                            chunks.extend(snapshot_chunks.chunks);
                            if let Some(message) = opencode_messages_active_prompt_failure(
                                state,
                                &messages,
                                drain_active_user_message_id.as_deref(),
                                true,
                            ) {
                                record_terminal_failure(
                                    state,
                                    message,
                                    &mut chunks,
                                    &mut completions,
                                    &mut notices,
                                    &mut terminal_failure,
                                    &mut explicit_provider_error,
                                    true,
                                    &mut prompt_completed,
                                    drain_active_user_message_id.as_deref(),
                                );
                            } else {
                                let status_completions =
                                    collect_new_completed_assistant_messages(state, &messages);
                                if !status_completions.is_empty() {
                                    completions.extend(status_completions);
                                }
                                if kind == "idle"
                                    && opencode_messages_complete_active_prompt(state, &messages)
                                {
                                    prompt_completed = true;
                                    state.active_terminal_assistant_message_id = None;
                                    state.active_user_message_id = None;
                                }
                            }
                        }
                    }
                    if !prompt_completed
                        && kind == "idle"
                        && state.active_terminal_assistant_message_id.is_some()
                    {
                        prompt_completed = true;
                        state.active_terminal_assistant_message_id = None;
                        state.active_user_message_id = None;
                    }
                }
            }
            Ok(OpenCodeEvent::PermissionAsked { request }) => {
                if request.session_id != state.session_id {
                    continue;
                }
                handle_permission_request(
                    run,
                    state,
                    provider_run_id,
                    native_interaction_bridge.clone(),
                    &request,
                )?;
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                // The new subscription has no known delta offset. Its first
                // cumulative SSE part update must establish that position.
                state.streamed_text_by_part.clear();
                let client = OpenCodeClient::new(provider_run_id, &state.base_url)?;
                state.live_text_from_start = false;
                let output_notifier = state.event_subscription.output_notifier.clone();
                state.event_subscription = client.subscribe_events_with_retry(
                    OPENCODE_EVENT_RESUBSCRIBE_TIMEOUT,
                    OPENCODE_EVENT_RESUBSCRIBE_RETRY_INTERVAL,
                )?;
                state
                    .event_subscription
                    .output_notifier
                    .inherit_binding(&output_notifier);
                if let Ok(snapshot) = client.snapshot(&state.session_id) {
                    if resolved_model.is_none() {
                        resolved_model = snapshot
                            .messages
                            .iter()
                            .rev()
                            .find_map(|message| message.info.resolved_model());
                        if resolved_model.is_some() {
                            resolved_model_source = Some("snapshot");
                        }
                    }
                    if resolved_variant.is_none() {
                        resolved_variant = snapshot
                            .messages
                            .iter()
                            .rev()
                            .find_map(|message| message.info.resolved_variant());
                    }
                    if let Some(total_tokens) = latest_assistant_usage_tokens(&snapshot.messages) {
                        resolved_usage_tokens_total = Some(total_tokens);
                    }
                    record_snapshot_message_metadata(state, &snapshot.messages);
                    let snapshot_chunks = render_snapshot_output_chunks(
                        state,
                        run.remote_extension_manifest(),
                        &snapshot.messages,
                    );
                    chunks.extend(snapshot_chunks.chunks);
                    if state.last_status.as_ref() != Some(&snapshot.status) {
                        state.last_status = Some(snapshot.status.clone());
                        chunks.push(OpenCodeOutputChunk {
                            kind: TerminalOutputKind::ProviderStatus,
                            merge_key: Some(
                                session_status_merge_key(&snapshot.status.kind).to_string(),
                            ),
                            bytes: format_session_status(&snapshot.status).into_bytes(),
                        });
                    }
                    let snapshot_failure = opencode_messages_active_prompt_failure(
                        state,
                        &snapshot.messages,
                        drain_active_user_message_id.as_deref(),
                        snapshot.status.kind == "idle",
                    );
                    if let Some(message) = snapshot_failure {
                        record_terminal_failure(
                            state,
                            message,
                            &mut chunks,
                            &mut completions,
                            &mut notices,
                            &mut terminal_failure,
                            &mut explicit_provider_error,
                            true,
                            &mut prompt_completed,
                            drain_active_user_message_id.as_deref(),
                        );
                    } else {
                        let snapshot_completions =
                            collect_new_completed_assistant_messages(state, &snapshot.messages);
                        if !snapshot_completions.is_empty() {
                            completions.extend(snapshot_completions);
                        }
                        if snapshot.status.kind == "idle"
                            && (opencode_messages_complete_active_prompt(state, &snapshot.messages)
                                || state.active_terminal_assistant_message_id.is_some())
                        {
                            prompt_completed = true;
                            state.active_terminal_assistant_message_id = None;
                            state.active_user_message_id = None;
                        }
                    }
                }
            }
        }
    }

    let mut current_user_without_assistant_is_idle = false;
    if chunks.is_empty() && state.active_user_message_id.is_some() && !prompt_completed {
        let client = OpenCodeClient::new(provider_run_id, &state.base_url)?;
        // Publish already-consumed SSE output before surfacing a failed poll.
        // Its delivery bookkeeping has advanced, so returning an error here
        // would permanently hide those events from subsequent snapshots.
        let status = match client.session_status(&state.session_id) {
            Ok(status) => status,
            Err(error) if chunks.is_empty() && completions.is_empty() => return Err(error),
            Err(_) => {
                notices.push("Could not check OpenCode status; retrying.".to_string());
                return Ok(OpenCodeEventDrainResult {
                    chunks,
                    completions,
                    prompt_completed,
                    terminal_failure,
                    explicit_provider_error,
                    notices,
                    resolved_model,
                    resolved_model_source,
                    resolved_variant,
                    resolved_usage_tokens_total,
                    model_usage: state.take_changed_prompt_model_usage(prompt_completed),
                });
            }
        };
        if status.is_free_tier_limit() {
            if let Some(message) = end_free_limit_retry(state, provider_run_id, &status) {
                record_terminal_failure(
                    state,
                    message,
                    &mut chunks,
                    &mut completions,
                    &mut notices,
                    &mut terminal_failure,
                    &mut explicit_provider_error,
                    true,
                    &mut prompt_completed,
                    drain_active_user_message_id.as_deref(),
                );
            }
        } else if status.kind != "idle" {
            if state.last_status.as_ref() != Some(&status) {
                state.last_status = Some(status.clone());
                chunks.push(OpenCodeOutputChunk {
                    kind: TerminalOutputKind::ProviderStatus,
                    merge_key: Some(session_status_merge_key(&status.kind).to_string()),
                    bytes: format_session_status(&status).into_bytes(),
                });
            }
            if end_turn_of_stopped_commands(run, state, &mut chunks) {
                prompt_completed = true;
            }
        } else {
            let mut completion_confirmed = state.active_terminal_assistant_message_id.is_some();
            let mut empty_active_assistant = false;
            if let Ok(messages) = client.recent_messages(&state.session_id) {
                empty_active_assistant =
                    opencode_messages_have_empty_active_assistant(state, &messages);
                completion_confirmed |= opencode_messages_complete_active_prompt(state, &messages);
                if resolved_model.is_none() {
                    resolved_model = messages
                        .iter()
                        .rev()
                        .find_map(|message| message.info.resolved_model());
                    if resolved_model.is_some() {
                        resolved_model_source = Some("snapshot");
                    }
                }
                if resolved_variant.is_none() {
                    resolved_variant = messages
                        .iter()
                        .rev()
                        .find_map(|message| message.info.resolved_variant());
                }
                if let Some(total_tokens) = latest_assistant_usage_tokens(&messages) {
                    resolved_usage_tokens_total = Some(total_tokens);
                }
                record_snapshot_message_metadata(state, &messages);
                current_user_without_assistant_is_idle =
                    opencode_messages_have_active_user_without_assistant(state, &messages);
                chunks.extend(
                    render_snapshot_output_chunks(
                        state,
                        run.remote_extension_manifest(),
                        &messages,
                    )
                    .chunks,
                );
                if let Some(message) = opencode_messages_active_prompt_failure(
                    state,
                    &messages,
                    drain_active_user_message_id.as_deref(),
                    true,
                ) {
                    record_terminal_failure(
                        state,
                        message,
                        &mut chunks,
                        &mut completions,
                        &mut notices,
                        &mut terminal_failure,
                        &mut explicit_provider_error,
                        true,
                        &mut prompt_completed,
                        drain_active_user_message_id.as_deref(),
                    );
                } else {
                    completions.extend(collect_new_completed_assistant_messages(state, &messages));
                    completion_confirmed |= state.active_terminal_assistant_message_id.is_some();
                }
            }
            if !prompt_completed
                && !completion_confirmed
                && empty_active_assistant
                && state.active_prompt_has_elapsed(OPENCODE_EMPTY_IDLE_ASSISTANT_GRACE)
            {
                record_terminal_failure(
                    state,
                    OPENCODE_EMPTY_IDLE_ASSISTANT_FAILURE.to_string(),
                    &mut chunks,
                    &mut completions,
                    &mut notices,
                    &mut terminal_failure,
                    &mut explicit_provider_error,
                    false,
                    &mut prompt_completed,
                    drain_active_user_message_id.as_deref(),
                );
            }
            if !prompt_completed && completion_confirmed {
                if state.last_status.as_ref() != Some(&status) {
                    state.last_status = Some(status.clone());
                    chunks.push(OpenCodeOutputChunk {
                        kind: TerminalOutputKind::ProviderStatus,
                        merge_key: Some(session_status_merge_key(&status.kind).to_string()),
                        bytes: format_session_status(&status).into_bytes(),
                    });
                }
                prompt_completed = true;
                state.active_terminal_assistant_message_id = None;
                state.active_user_message_id = None;
            }
        }
    }

    if let Some(message) = state.unmatched_session_error_after_idle_grace(
        current_user_without_assistant_is_idle && !prompt_completed,
        OPENCODE_EMPTY_IDLE_ASSISTANT_GRACE,
    ) {
        // The event itself remains uncorrelated. A continuously idle current
        // user with no assistant is the evidence that this accepted turn stalled.
        crate::logging::warn_with_fields(
            "daemon.provider.opencode",
            "OpenCode stayed idle without creating an assistant response after a session error",
            serde_json::json!({
                "provider_run_id": provider_run_id,
                "session_id": state.session_id,
            }),
        );
        record_terminal_failure(
            state,
            message,
            &mut chunks,
            &mut completions,
            &mut notices,
            &mut terminal_failure,
            &mut explicit_provider_error,
            false,
            &mut prompt_completed,
            drain_active_user_message_id.as_deref(),
        );
    }

    if prompt_completed {
        // The turn is over: no tool of it is open any more.
        state.running_tools.clear();
    }
    Ok(OpenCodeEventDrainResult {
        chunks,
        completions,
        prompt_completed,
        terminal_failure,
        explicit_provider_error,
        notices,
        resolved_model,
        resolved_model_source,
        resolved_variant,
        resolved_usage_tokens_total,
        model_usage: state.take_changed_prompt_model_usage(prompt_completed),
    })
}

// MP-08 / MP-10: batch every immediately renderable event, but publish it
// before HTTP reconciliation, resubscription or a permission bridge can wait.
fn event_needs_blocking_work(state: &OpenCodeRuntimeState, event: &OpenCodeEvent) -> bool {
    match event {
        OpenCodeEvent::MessageUpdated { info } => {
            opencode_message_completes_active_prompt(state, info)
        }
        OpenCodeEvent::MessagePartDelta {
            session_id,
            message_id,
            ..
        } => session_id == &state.session_id && !state.message_roles.contains_key(message_id),
        OpenCodeEvent::MessagePartUpdated { part } => {
            part.session_id == state.session_id
                && !state.message_roles.contains_key(&part.message_id)
        }
        OpenCodeEvent::SessionStatus { session_id, status } => {
            session_id == &state.session_id
                && status.kind == "idle"
                && state.active_user_message_id.is_some()
        }
        OpenCodeEvent::SessionError { session_id, .. } => {
            session_id == &state.session_id && state.session_errors_require_prompt_match
        }
        OpenCodeEvent::PermissionAsked { request } => request.session_id == state.session_id,
    }
}

/// What the person reads when the free model's usage limit ends a turn; the technical
/// reason (OpenCode's own status, HTTP 429 `FreeUsageLimitError`) goes to the log.
const FREE_USAGE_LIMIT_MESSAGE: &str = "Free usage limit reached; sign in to OpenCode Go for more.";

/// OpenCode keeps retrying a free-usage refusal for hours and reports no error, so the
/// turn would stay open with nothing to show. Stop the session's retry loop and return
/// the coded failure text the turn ends with (a usage limit, not clearing by itself).
fn end_free_limit_retry(
    state: &OpenCodeRuntimeState,
    provider_run_id: &str,
    status: &crate::provider::opencode_client::OpenCodeSessionStatus,
) -> Option<String> {
    // Only a turn that is still waiting on the provider can end on it.
    state.active_user_message_id.as_ref()?;
    crate::logging::info_with_fields(
        "daemon.provider",
        "OpenCode free usage limit reached (HTTP 429 FreeUsageLimitError); ending the turn",
        serde_json::json!({
            "provider_run_id": provider_run_id,
            "session_id": state.session_id,
            "attempt": status.attempt,
            "next_retry_ms": status.next,
            "provider_message": status.message,
        }),
    );
    if let Err(error) = OpenCodeClient::new(provider_run_id, &state.base_url)
        .and_then(|client| client.abort_session(&state.session_id))
    {
        crate::logging::info_with_fields(
            "daemon.provider",
            "OpenCode session abort after the free usage limit failed",
            serde_json::json!({"provider_run_id": provider_run_id, "error": error.to_string()}),
        );
    }
    Some(crate::provider::provider_coded_failure_text(
        "OpenCode",
        "usage_limit_exceeded",
        FREE_USAGE_LIMIT_MESSAGE,
    ))
}

#[allow(clippy::too_many_arguments)]
fn record_terminal_failure(
    state: &mut OpenCodeRuntimeState,
    message: String,
    chunks: &mut Vec<OpenCodeOutputChunk>,
    completions: &mut Vec<OpenCodeAssistantCompletion>,
    notices: &mut Vec<String>,
    terminal_failure: &mut Option<String>,
    explicit_provider_error: &mut bool,
    is_explicit_provider_error: bool,
    prompt_completed: &mut bool,
    drain_active_user_message_id: Option<&str>,
) {
    if terminal_failure.is_some() || drain_active_user_message_id.is_none() {
        return;
    }
    // This is an internal protocol frame: punctuation carries native retryability.
    // Public rendering happens after classification in the kernel output path.
    let message = crate::secret_redaction::redact_secrets(&message).into_owned();
    let message = if message.trim().is_empty() {
        "provider reported an explicit error".to_string()
    } else {
        message
    };
    *explicit_provider_error = is_explicit_provider_error;
    completions.clear();
    chunks.push(OpenCodeOutputChunk {
        kind: TerminalOutputKind::ProviderError,
        merge_key: None,
        bytes: render_session_error_transcript_update(&message).into_bytes(),
    });
    notices.push(message.clone());
    *terminal_failure = Some(message);
    *prompt_completed = true;
    state.active_terminal_assistant_message_id = None;
    state.active_user_message_id = None;
}

/// OpenCode keeps showing a command as running after its process ended by a
/// signal (see `stuck_tool`). Once the process has been gone for a while the
/// session is aborted through OpenCode's own API, each such command's row says
/// it was stopped, and the turn ends.
fn end_turn_of_stopped_commands(
    run: &RuntimeProviderRun,
    state: &mut OpenCodeRuntimeState,
    chunks: &mut Vec<OpenCodeOutputChunk>,
) -> bool {
    if state.running_tools.is_empty() {
        return false;
    }
    if state
        .running_tools
        .stopped(std::time::Instant::now())
        .is_empty()
    {
        return false;
    }
    // The abort ends the whole session: every tool still open is cancelled
    // with it, whatever its kind, and its row closes the same way.
    let ended = state.running_tools.running();
    // A failed abort leaves the tools watched: the next poll asks again.
    if let Err(error) = crate::provider::opencode_binding::abort_opencode_session(run, state) {
        crate::logging::warn_with_fields(
            "provider.opencode.stopped_command",
            "could not abort the session of a stopped command",
            serde_json::json!({"provider_run_id": run.id(), "error": error.to_string()}),
        );
        return false;
    }
    crate::logging::info_with_fields(
        "provider.opencode.stopped_command",
        "ended the turn of a command whose process is gone",
        serde_json::json!({"provider_run_id": run.id(), "commands": ended.len()}),
    );
    for tool in ended {
        chunks.push(OpenCodeOutputChunk {
            kind: TerminalOutputKind::ProviderTool,
            merge_key: Some(tool.part_id.clone()),
            bytes: render_stopped_tool_update(&tool.part_id, &tool.tool, tool.input).into_bytes(),
        });
    }
    true
}
