//! OpenCode snapshot reconciliation and rendering.

use crate::error::DaemonError;
use crate::extension::RemoteExtensionManifest;
use crate::provider::{OpenCodeClient, OpenCodeMessage, OpenCodeMessageInfo};
use crate::terminal::TerminalOutputKind;

use super::parts::emit_authoritative_part_text;
use super::transcript::render_tool_transcript_update;
use super::{OpenCodeAssistantCompletion, OpenCodeOutputChunk, OpenCodeRuntimeState};

pub(super) struct SnapshotRenderResult {
    pub(super) chunks: Vec<OpenCodeOutputChunk>,
}

pub(super) fn opencode_message_completes_active_prompt(
    state: &OpenCodeRuntimeState,
    info: &OpenCodeMessageInfo,
) -> bool {
    let Some(active_user_message_id) = state.active_user_message_id.as_deref() else {
        return false;
    };
    info.session_id == state.session_id
        && info.role == "assistant"
        && state.matches_prompt_parent(Some(active_user_message_id), info.parent_id.as_deref())
        && info.is_terminal_assistant_completion()
}

pub(super) fn opencode_messages_complete_active_prompt(
    state: &OpenCodeRuntimeState,
    messages: &[OpenCodeMessage],
) -> bool {
    messages
        .iter()
        .any(|message| opencode_message_completes_active_prompt(state, &message.info))
}

pub(super) fn opencode_messages_active_prompt_failure(
    state: &OpenCodeRuntimeState,
    messages: &[OpenCodeMessage],
    active_user_message_id: Option<&str>,
    session_idle: bool,
) -> Option<String> {
    let active_user_message_id = active_user_message_id?;
    let mut assistants = messages.iter().rev().filter(|message| {
        message.info.role == "assistant"
            && message.info.session_id == state.session_id
            && state.matches_prompt_parent(
                Some(active_user_message_id),
                message.info.parent_id.as_deref(),
            )
    });
    let latest = assistants.next()?;
    let provider_error = latest
        .info
        .terminal_error_message()
        .or_else(|| assistants.find_map(|message| message.info.terminal_error_message()));
    provider_error.or_else(|| {
        // OpenCode can end a denied tool step without an assistant error or a final
        // reply. A busy session or a different tool error can still produce a reply.
        (session_idle
            && latest.info.finish.as_deref() == Some("tool-calls")
            && latest.info.time.completed.is_some()
            && latest.parts.iter().any(|part| {
                part.kind == "tool"
                    && part.state.as_ref().is_some_and(|tool| {
                        tool.status == "error" && tool.error == super::NATIVE_PERMISSION_DENIED
                    })
            }))
        .then(|| super::NATIVE_PERMISSION_DENIED.to_string())
    })
}

pub(super) fn opencode_messages_have_empty_active_assistant(
    state: &OpenCodeRuntimeState,
    messages: &[OpenCodeMessage],
) -> bool {
    let Some(active_user_message_id) = state.active_user_message_id.as_deref() else {
        return false;
    };
    messages.iter().any(|message| {
        message.info.role == "assistant"
            && message.info.session_id == state.session_id
            && state.matches_prompt_parent(
                Some(active_user_message_id),
                message.info.parent_id.as_deref(),
            )
            && message.info.time.completed.is_none()
            && message.info.error.is_none()
            && message.parts.is_empty()
    })
}

pub(super) fn opencode_messages_have_active_user_without_assistant(
    state: &OpenCodeRuntimeState,
    messages: &[OpenCodeMessage],
) -> bool {
    let Some(active_user_message_id) = state.active_user_message_id.as_deref() else {
        return false;
    };
    messages.iter().any(|message| {
        message.info.session_id == state.session_id
            && message.info.role == "user"
            && message.info.id == active_user_message_id
    }) && !messages.iter().any(|message| {
        message.info.session_id == state.session_id
            && message.info.role == "assistant"
            && state.message_belongs_to_active_prompt(&message.info.id)
    })
}

pub(super) fn refresh_opencode_message_metadata(
    state: &mut OpenCodeRuntimeState,
    provider_run_id: &str,
) -> Result<(), DaemonError> {
    let client = OpenCodeClient::new(provider_run_id, &state.base_url)?;
    if let Ok(messages) = client.recent_messages(&state.session_id) {
        record_snapshot_message_metadata(state, &messages);
    }
    Ok(())
}

pub(super) fn record_snapshot_message_metadata(
    state: &mut OpenCodeRuntimeState,
    messages: &[OpenCodeMessage],
) {
    for message in messages {
        state
            .message_roles
            .insert(message.info.id.clone(), message.info.role.clone());
        state
            .message_parent_ids
            .insert(message.info.id.clone(), message.info.parent_id.clone());
        state.record_assistant_message_usage(&message.info);
        for part in &message.parts {
            state
                .part_message_ids
                .insert(part.id.clone(), part.message_id.clone());
            state.part_kinds.insert(part.id.clone(), part.kind.clone());
        }
    }
}

pub(super) fn collect_new_completed_assistant_messages(
    state: &mut OpenCodeRuntimeState,
    messages: &[OpenCodeMessage],
) -> Vec<OpenCodeAssistantCompletion> {
    record_snapshot_message_metadata(state, messages);
    let mut completions = Vec::new();
    for message in messages {
        let is_new_completed = message.info.session_id == state.session_id
            && message.info.role == "assistant"
            && state.message_belongs_to_active_prompt(&message.info.id)
            && message.info.time.completed.is_some()
            && message.info.is_terminal_assistant_completion()
            && !state
                .completed_assistant_message_ids
                .contains(message.info.id.as_str());
        if !is_new_completed {
            continue;
        }
        state
            .completed_assistant_message_ids
            .insert(message.info.id.clone());
        if state.active_user_message_id.is_some() {
            state.active_terminal_assistant_message_id = Some(message.info.id.clone());
        }
        completions.push(OpenCodeAssistantCompletion {
            message_id: message.info.id.clone(),
            completed_at_ms: message.info.time.completed.unwrap_or_default(),
        });
    }
    completions
}

pub(super) fn latest_assistant_usage_tokens(messages: &[OpenCodeMessage]) -> Option<u64> {
    messages.iter().rev().find_map(|message| {
        (message.info.role == "assistant")
            .then(|| message.info.total_tokens())
            .filter(|total| *total > 0)
    })
}

pub(super) fn render_snapshot_output_chunks(
    state: &mut OpenCodeRuntimeState,
    remote_extension_manifest: &RemoteExtensionManifest,
    messages: &[OpenCodeMessage],
) -> SnapshotRenderResult {
    record_snapshot_message_metadata(state, messages);
    let mut chunks = Vec::new();
    for message in messages {
        if message.info.role != "assistant"
            || !state.message_belongs_to_active_prompt(&message.info.id)
        {
            continue;
        }
        for part in &message.parts {
            match part.kind.as_str() {
                "text" | "reasoning" => {
                    emit_authoritative_part_text(
                        state,
                        &part.id,
                        &part.text,
                        if part.kind == "reasoning" {
                            TerminalOutputKind::ProviderReasoning
                        } else {
                            TerminalOutputKind::ProviderOutput
                        },
                        &mut chunks,
                    );
                    if message.info.time.completed.is_some() && !part.text.is_empty() {
                        state.finalized_text_part_ids.insert(part.id.clone());
                    }
                }
                "tool" => {
                    state.note_tool_part(part);
                    let summary = render_tool_transcript_update(part, remote_extension_manifest);
                    let previous = state.emitted_tool_summaries.get(&part.id);
                    if previous.map(String::as_str) != Some(summary.as_str()) {
                        state
                            .emitted_tool_summaries
                            .insert(part.id.clone(), summary.clone());
                        chunks.push(OpenCodeOutputChunk {
                            kind: TerminalOutputKind::ProviderTool,
                            merge_key: Some(part.id.clone()),
                            bytes: summary.into_bytes(),
                        });
                    }
                }
                _ => {}
            }
        }
    }
    SnapshotRenderResult { chunks }
}
