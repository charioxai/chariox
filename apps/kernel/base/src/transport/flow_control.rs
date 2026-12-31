// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::time::{Duration, Instant};

use crate::app::{ActivePromptState, ActiveTurnPhase, ActiveTurnState, DaemonApp};

pub fn note_prompt_started(app: &mut DaemonApp, provider_run_id: &str) {
    let active_turn = app
        .providers()
        .get_run(provider_run_id)
        .ok()
        .or_else(|| app.provider_run_projection_store().get(provider_run_id))
        .and_then(|run| {
            let session_id = run.session_id().to_string();
            let agent_id = run.agent_instance_id()?.to_string();
            let prompt = app
                .prompt_owner_active_prompt_for_agent(&session_id, &agent_id)
                .ok()
                .flatten()?;
            let prompt_id = prompt.id().to_string();
            Some(
                ActiveTurnState::new(session_id, agent_id, prompt_id, provider_run_id.to_string())
                    .with_prompt_metadata(&prompt)
                    .with_phase(ActiveTurnPhase::AwaitingFirstOutput),
            )
        });
    let incoming_prompt_id = active_turn.as_ref().map(|turn| turn.prompt_id.as_str());
    let same_active_turn = active_turn.as_ref().is_some_and(|incoming| {
        app.active_turns
            .get(provider_run_id)
            .is_some_and(|existing| {
                existing.session_id == incoming.session_id
                    && existing.agent_id == incoming.agent_id
                    && existing.prompt_id == incoming.prompt_id
            })
    });
    {
        let mut prompt_activity = app.prompt_activity.write();
        let same_turn = same_active_turn
            || incoming_prompt_id.is_some()
                && prompt_activity
                    .get(provider_run_id)
                    .and_then(|existing| existing.prompt_id.as_deref())
                    == incoming_prompt_id;
        let (active_tools, active_tool_started_at_ms, active_tool_output, active_background_tools) =
            if same_turn {
                prompt_activity
                    .get(provider_run_id)
                    .map(|existing| {
                        (
                            existing.active_tools.clone(),
                            existing.active_tool_started_at_ms.clone(),
                            existing.active_tool_output.clone(),
                            existing.active_background_tools.clone(),
                        )
                    })
                    .unwrap_or_default()
            } else {
                Default::default()
            };
        prompt_activity.insert(
            provider_run_id.to_string(),
            ActivePromptState {
                prompt_id: incoming_prompt_id.map(str::to_owned),
                last_output_at: None,
                saw_response_content: false,
                completion_recorded: false,
                settlement_requested: false,
                active_tools,
                active_tool_started_at_ms,
                active_tool_output,
                active_background_tools,
            },
        );
    }
    crate::runtime::process_resources::wake_for_key(provider_run_id);
    if let Some(turn) = active_turn {
        app.active_turns.start(turn);
        app.active_turns.mark_awaiting_first_output(provider_run_id);
    }
}

pub fn clear_prompt_activity(app: &mut DaemonApp, provider_run_id: &str) {
    let prompt_activity = app.prompt_activity.write().remove(provider_run_id);
    let active_turn = app.active_turns.get(provider_run_id);
    if prompt_activity.is_some() || active_turn.is_some() {
        if let Ok(run) = app.providers().get_run(provider_run_id) {
            crate::runtime::command_latency::log_provider_turn_completed(
                &run,
                active_turn.as_ref(),
                prompt_activity.as_ref(),
            );
        }
    }
    app.active_turns.clear(provider_run_id);
    crate::runtime::process_resources::set_open_tools_for_key(provider_run_id, None, false);
    if app.release_prompt_workspace_claim(provider_run_id) {
        crate::app::workflow_runtime::retry_blocked_workflow_claims_from_runtime(app);
    }
}

pub fn note_prompt_settlement_requested(app: &mut DaemonApp, provider_run_id: &str) {
    app.active_turns.mark_settling(provider_run_id);
    app.prompt_activity
        .write()
        .entry(provider_run_id.to_string())
        .and_modify(|state| {
            state.request_settlement();
        })
        .or_insert(ActivePromptState {
            prompt_id: None,
            last_output_at: Some(Instant::now()),
            saw_response_content: true,
            completion_recorded: false,
            settlement_requested: true,
            active_tools: Default::default(),
            active_tool_started_at_ms: Default::default(),
            active_tool_output: Default::default(),
            active_background_tools: Default::default(),
        });
}

/// A leased turn's tool rows reach the home kernel as projected output. The home keeps the open
/// ones for its admitted turn, so the agent's row says which tool runs and a long one is not taken
/// for a stalled provider. The turn's completion clears them with the rest of its activity.
pub fn note_projected_prompt_tool_output(
    app: &mut DaemonApp,
    projected_provider_run_id: &str,
    merge_key: Option<&str>,
    bytes: &[u8],
) {
    app.prompt_activity
        .write()
        .entry(projected_provider_run_id.to_string())
        .or_insert_with(|| ActivePromptState {
            prompt_id: None,
            last_output_at: None,
            saw_response_content: false,
            completion_recorded: false,
            settlement_requested: false,
            active_tools: Default::default(),
            active_tool_started_at_ms: Default::default(),
            active_tool_output: Default::default(),
            active_background_tools: Default::default(),
        })
        .observe_provider_tool(merge_key, bytes);
}

pub fn note_prompt_tool_output(
    app: &mut DaemonApp,
    provider_run_id: &str,
    merge_key: Option<&str>,
    bytes: &[u8],
) {
    {
        let mut prompt_activity = app.prompt_activity.write();
        if let Some(state) = prompt_activity.get_mut(provider_run_id) {
            let opened = state.observe_provider_tool(merge_key, bytes);
            let open_tools = state.open_tools();
            drop(prompt_activity);
            crate::runtime::process_resources::set_open_tools_for_key(
                provider_run_id,
                open_tools,
                opened,
            );
            return;
        }
    }
    let active_prompt_id = app
        .active_turns
        .get(provider_run_id)
        .map(|turn| turn.prompt_id)
        .or_else(|| {
            let run = app.providers().get_run(provider_run_id).ok()?;
            let agent_id = run.agent_instance_id()?;
            app.prompt_owner_active_prompt_for_agent(run.session_id(), agent_id)
                .ok()
                .flatten()
                .map(|prompt| prompt.id().to_owned())
        });
    if let Some(prompt_id) = active_prompt_id {
        let (opened, open_tools) = {
            let mut prompt_activity = app.prompt_activity.write();
            let entry = prompt_activity
                .entry(provider_run_id.to_string())
                .or_default();
            if entry.prompt_id.is_none() {
                entry.prompt_id = Some(prompt_id);
            }
            let opened = entry.observe_provider_tool(merge_key, bytes);
            (opened, entry.open_tools())
        };
        crate::runtime::process_resources::set_open_tools_for_key(
            provider_run_id,
            open_tools,
            opened,
        );
    }
}

/// The provider resumed its turn after a background launch: ephemeral background entries no longer
/// hold it open (see `KernelRuntimeOwnedState::note_prompt_turn_progress`).
pub fn note_prompt_turn_progress(app: &mut DaemonApp, provider_run_id: &str) {
    let open_tools = app
        .prompt_activity
        .write()
        .get_mut(provider_run_id)
        .and_then(|state| {
            let resumed = state.clear_ephemeral_background_tools();
            resumed.then(|| state.open_tools())
        });
    if let Some(open_tools) = open_tools {
        crate::runtime::process_resources::set_open_tools_for_key(
            provider_run_id,
            open_tools,
            false,
        );
    }
}

pub fn note_prompt_output(app: &mut DaemonApp, provider_run_id: &str) {
    let _ = app.providers().record_run_output(provider_run_id);
    if let Some(state) = app.prompt_activity.write().get_mut(provider_run_id) {
        state.last_output_at = Some(Instant::now());
    }
    app.active_turns.mark_streaming(provider_run_id);
}

pub fn note_prompt_response_content(app: &mut DaemonApp, provider_run_id: &str) {
    let _ = app.providers().record_run_output(provider_run_id);
    let first_response_content = {
        let mut prompt_activity = app.prompt_activity.write();
        if let Some(state) = prompt_activity.get_mut(provider_run_id) {
            let first_response_content = !state.saw_response_content;
            state.last_output_at = Some(Instant::now());
            state.saw_response_content = true;
            first_response_content
        } else {
            false
        }
    };
    if first_response_content {
        app.active_turns.mark_streaming(provider_run_id);
        if let Ok(run) = app.providers().get_run(provider_run_id) {
            let active_turn = app.active_turns.get(provider_run_id);
            crate::runtime::command_latency::log_provider_first_response_content(
                &run,
                active_turn.as_ref(),
            );
        }
    }
}

pub fn mark_prompt_completion_recorded(app: &mut DaemonApp, provider_run_id: &str) {
    if let Some(state) = app.prompt_activity.write().get_mut(provider_run_id) {
        state.completion_recorded = true;
    }
}

pub fn prompt_completion_recorded(app: &DaemonApp, provider_run_id: &str) -> bool {
    app.prompt_activity
        .read()
        .get(provider_run_id)
        .map(|state| state.completion_recorded)
        .unwrap_or(false)
}

pub fn prompt_completion_settlement_pending(app: &DaemonApp, provider_run_id: &str) -> bool {
    app.prompt_activity
        .read()
        .get(provider_run_id)
        .map(|state| state.completion_recorded && state.settlement_requested)
        .unwrap_or(false)
}

pub fn prompt_output_quiet_after_response(
    app: &DaemonApp,
    provider_run_id: &str,
    quiet_for: Duration,
) -> bool {
    app.prompt_activity
        .output_quiet_after_response(provider_run_id, quiet_for)
}
