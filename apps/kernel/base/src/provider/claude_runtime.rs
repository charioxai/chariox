// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::mpsc::TryRecvError;
use std::time::{Duration, Instant};

use rand::RngCore;
use serde_json::json;

use crate::error::DaemonError;
use crate::prompt_assembly::PromptEnvelope;
use crate::terminal::TerminalOutputKind;

use super::claude::{
    claude_args_with_execution_config, materialize_runtime_claude_mcp_config, CLAUDE_START_BUDGET,
};
use super::managed_isolation::expose_runtime_directory_in_managed_namespace;
use super::{
    AgentExecutionMode, AgentPermissionLevel, ProviderOwnTurnSignal, ProviderPromptSignalBatch,
    RuntimeProviderRun,
};

const CLAUDE_EVENT_DRAIN_MAX_MESSAGES: usize = 256;
const DEFAULT_CLAUDE_TURN_STALL_TIMEOUT: Duration = Duration::from_secs(60);

pub mod context_warmup;
mod events;
mod handover;
mod hook_receipts;
pub(crate) mod input;
mod model_usage;
mod plan_exit;
pub mod process;
pub use plan_exit::publish_claude_plan;
pub use process::ClaudeRuntimeProcess;
#[cfg(all(any(test, feature = "test-support"), unix))]
mod stopped_turn_fixture;
#[cfg(all(any(test, feature = "test-support"), unix))]
pub use stopped_turn_fixture::turn_after_a_stopped_one;
mod runtime_tool_wait;
mod session_restart;
mod state;
mod task_notification;
pub use task_notification::{
    claude_user_turn_origin, finished_background_task, is_claude_task_notification_envelope,
    BackgroundTaskEnd, ClaudeUserTurnOrigin,
};
mod tool_transcript;
pub use tool_transcript::{
    bounded_result, bounded_result_images, ended_task_of_result, ends_background_commands,
    launched_task_id, launches_background_task, RESULT_IMAGE_FILE_BYTES,
};
pub mod usage;
mod watchdog;

pub use context_warmup::{
    prepare_claude_context_warmup, run_claude_context_warmup, ClaudeContextWarmupOutcome,
    ClaudeContextWarmupSpec, CLAUDE_CONTEXT_WARMUP_IDLE_THRESHOLD_MS,
    CLAUDE_CONTEXT_WARMUP_TIMEOUT,
};
use events::apply_claude_message;
pub use events::claude_rate_limit_snapshot;
pub use handover::ClaudeHandover;
#[cfg(unix)]
pub use handover::{wake_pair, LineReader};
use input::claude_user_content;
use process::{spawn_claude_child, write_json_line, ClaudeRuntimeMessage};
pub use runtime_tool_wait::{
    begin_claude_runtime_tool_wait, claude_runtime_tool_wait_pending, ClaudeRuntimeToolWait,
};
pub use state::{ClaudeRunSelection, ClaudeRuntimeBinding, ClaudeRuntimeState};
use usage::apply_claude_usage_capture;
use watchdog::ClaudeTurnStallAction;

#[cfg(any(test, feature = "test-support"))]
pub fn initialize_claude_runtime(
    run: &RuntimeProviderRun,
) -> Result<ClaudeRuntimeBinding, DaemonError> {
    initialize_claude_runtime_with_credentials(
        run,
        &crate::provider::ProviderCredentialEnvironment::default(),
        &Default::default(),
    )
}

pub fn initialize_claude_runtime_with_credentials(
    run: &RuntimeProviderRun,
    credentials: &crate::provider::ProviderCredentialEnvironment,
    spawn_gate: &crate::provider::ProviderSpawnGate,
) -> Result<ClaudeRuntimeBinding, DaemonError> {
    let program = run
        .pty_program()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "claude_executable_missing",
            message: "Claude provider run did not include an executable".to_string(),
        })?
        .to_string();
    let mut args = run.pty_args().to_vec();
    let mcp_config_file = materialize_runtime_claude_mcp_config(run)?;
    install_claude_mcp_config_argument(
        &mut args,
        mcp_config_file.as_ref().map(|file| file.path()),
    )?;
    let session_id = run
        .resume_state()
        .claude_session_id()
        .map(str::to_string)
        .unwrap_or_else(new_claude_session_id);
    if run.resume_state().claude_session_id().is_none() {
        args.extend(["--session-id".to_string(), session_id.clone()]);
    }
    let env = run.process_environment();
    let context_file = env.get("CHARIOX_CLAUDE_NATIVE_CONTEXT").map(PathBuf::from);
    let settings_file = env.get("CHARIOX_CLAUDE_SETTINGS_FILE").map(PathBuf::from);
    let usage_file = env.get("CHARIOX_CLAUDE_USAGE_FILE").map(PathBuf::from);
    let env_remove = claude_env_remove(run);
    let working_directory = run.working_directory().cloned();
    let output_notifier = crate::provider::output_ready::ProviderEventNotifier::default();
    let child_started_at_ms = crate::session::unix_epoch_ms();
    let (child, stdin, output, resources, adopted) = match crate::hot_reload::take_claude(run.id())
    {
        Some(handover) => {
            let resources = handover::adopted_resources(
                run.id(),
                run.agent_instance_id().unwrap_or(run.id()),
                &handover,
            )?;
            // SAFETY: the handover names the pipes this program inherited for this run.
            let (child, stdin, output, adopted) = unsafe {
                handover::adopt(handover, &output_notifier)
            }
            .map_err(|error| DaemonError::LocalTransport {
                operation: "adopt_claude_runtime",
                message: format!("failed to set up inherited Claude Code output: {error}"),
            })?;
            let child = process::ClaudeOwnedChild::new(child, resources.run());
            (
                ClaudeRuntimeProcess::new(child),
                stdin,
                output,
                resources,
                Some(adopted),
            )
        }
        None => spawn_gate.start(|| {
            let (child, stdin, output, resources) = spawn_claude_child(
                run.id(),
                run.agent_instance_id().unwrap_or(run.id()),
                &program,
                &args,
                &env,
                credentials,
                &env_remove,
                working_directory.as_ref(),
                "initialize_claude_runtime",
                &output_notifier,
            )?;
            Ok((
                ClaudeRuntimeProcess::new(child),
                stdin,
                output,
                resources,
                None,
            ))
        })?,
    };
    let mut binding = ClaudeRuntimeBinding {
        state: ClaudeRuntimeState {
            run_context: run.clone(),
            program,
            args,
            env,
            provider_credential_env: credentials.clone(),
            env_remove,
            working_directory,
            context_file,
            delivered_hidden_base: None,
            settings_file,
            usage_file,
            last_usage_file_contents: None,
            last_context_tokens: None,
            last_context_window: None,
            compactions: 0,
            compaction_started_at_ms: None,
            unsent_chunks: Vec::new(),
            observed_context_model: None,
            main_stream_has_context: true,
            mcp_config_file,
            process_identity: std::sync::Arc::new(std::sync::Mutex::new(
                crate::runtime::kernel_access::process::inspect(child.id())
                    .ok()
                    .map(|(identity, _)| identity),
            )),
            child_started_at_ms: adopted.is_none().then_some(child_started_at_ms),
            run_process_start: None,
            child,
            spawn_gate: spawn_gate.clone(),
            resources: Some(resources),
            stdin,
            output,
            pending_cancelled_output: Vec::new(),
            output_notifier,
            active_model: run.model().to_string(),
            active_variant: run.variant().map(str::to_string),
            active_execution_mode: run.execution_mode(),
            active_permission_level: run.permission_level(),
            // A requested --session-id is not yet a resumable conversation.
            // Only a restored ID or Claude's native init confirms one.
            session_id: run.resume_state().claude_session_id().map(str::to_string),
            active_stream_message_id: None,
            active_turn_id: None,
            active_prompt_message: None,
            own_turn: false,
            steers_own_turn: false,
            background_notification_pending: false,
            turn_watchdog: Default::default(),
            cancelled_turn_pending_settlement: false,
            runtime_tools_unavailable: None,
            next_turn_number: 1,
            result_number: 1,
            last_turn_completed_at_ms: run
                .resume_state()
                .claude_session_id()
                .map(|_| run.last_activity_at_ms()),
            last_context_warmup_at_ms: None,
            active_context_warmup: None,
            emitted_text_by_block: BTreeMap::new(),
            tool_transcript: Default::default(),
            completed_text_blocks: Default::default(),
            exit_reported: false,
            process_parked: false,
            adopted_turn: None,
            hook_events_offset: 0,
        },
        selection: ClaudeRunSelection {
            model: Some(run.model().to_string()),
            variant: run.variant().map(str::to_string),
        },
    };
    if let Some(adopted) = adopted {
        binding.state.adopted_turn = Some(adopted.restore_turn(&mut binding.state));
    }
    Ok(binding)
}

fn install_claude_mcp_config_argument(
    args: &mut Vec<String>,
    config_file: Option<&std::path::Path>,
) -> Result<(), DaemonError> {
    let config_index = args.iter().position(|arg| arg == "--mcp-config");
    match (config_index, config_file) {
        (Some(index), Some(config_file)) => {
            let value = args
                .get_mut(index + 1)
                .ok_or_else(|| DaemonError::LocalTransport {
                    operation: "materialize claude mcp config argument",
                    message: "Claude launch has --mcp-config without a value".to_string(),
                })?;
            *value = config_file.display().to_string();
        }
        (None, Some(config_file)) => {
            args.extend([
                "--mcp-config".to_string(),
                config_file.display().to_string(),
                "--strict-mcp-config".to_string(),
            ]);
        }
        (Some(_), None) => {
            return Err(DaemonError::LocalTransport {
                operation: "materialize claude mcp config argument",
                message: "Claude launch has --mcp-config without a materialized config file"
                    .to_string(),
            });
        }
        _ => {}
    }
    if let Some(directory) = config_file.and_then(std::path::Path::parent) {
        expose_runtime_directory_in_managed_namespace(args, directory)?;
    }
    Ok(())
}

const RESTART_FOR_SELECTION_CHANGE: &str = "claude_restart_for_selection_change";
const RESTART_FROM_IDLE_PARK: &str = "claude_restart_from_idle_park";

/// A restart that cannot start the Claude process fails before the prompt is written.
pub fn failed_to_start_before_prompt(error: &DaemonError) -> bool {
    matches!(
        error,
        DaemonError::LocalTransport { operation, .. }
            if *operation == RESTART_FOR_SELECTION_CHANGE || *operation == RESTART_FROM_IDLE_PARK
    )
}

pub fn submit_claude_prompt(
    run: &RuntimeProviderRun,
    state: &mut ClaudeRuntimeState,
    envelope: &PromptEnvelope,
) -> Result<(), DaemonError> {
    state.run_context = run.clone();
    // Row 1788: a steer can wait for the runtime while its turn ends. Claude would answer it in a
    // turn Chariox does not know, whose tools have no turn to act for.
    if envelope.steering && state.active_turn_id.is_none() {
        return Err(DaemonError::SteeredTurnEnded {
            provider_run_id: run.id().to_string(),
            provider: "Claude",
        }
        .steer_not_submitted(true));
    }
    if let Some(adopted) = state.adopted_turn.take() {
        // The process already runs this prompt's turn: a hot reload handed it
        // over. Continue reading it instead of sending the prompt again.
        crate::logging::info_with_fields(
            "hot_reload.claude",
            "continuing a handed-over Claude turn",
            serde_json::json!({ "provider_run_id": run.id(), "turn_id": adopted.turn_id }),
        );
        state.active_turn_id = adopted.turn_id;
        state.active_prompt_message = adopted.prompt_message;
        state.turn_watchdog.adopt(
            adopted.start,
            Instant::now(),
            crate::session::unix_epoch_ms(),
        );
        state.output.release();
        return Ok(());
    }
    if state.process_parked {
        restart_claude_runtime(run, state, RESTART_FROM_IDLE_PARK)?;
    } else if claude_runtime_child_exited(state) {
        return Err(DaemonError::IdleProviderProcessExited {
            provider_run_id: run.id().to_string(),
        });
    } else if claude_runtime_selection_changed(run, state) {
        restart_claude_runtime(run, state, RESTART_FOR_SELECTION_CHANGE)?;
    }
    write_claude_hidden_context(run.id(), state, envelope)?;
    let turn_id = format!("turn-{}", state.next_turn_number);
    state.next_turn_number += 1;
    let private_prompt = envelope.private_assessment_prompt();
    let input = private_prompt
        .as_ref()
        .map_or(envelope.visible_user_prompt.as_str(), |p| p.as_str());
    let attachment_root = crate::provider::prompt_attachments::agent_attachment_root_for_run(run);
    let message = json!({
        "type": "user",
        "uuid": new_claude_session_id(),
        "message": {
            "role": "user",
            "content": claude_user_content(input, &envelope.attachments, attachment_root.as_deref())
        }
    });
    write_json_line(&mut state.stdin, &message)?;
    // A turn the kernel stopped was settled before this prompt was written: its pending end
    // must not end the turn this prompt starts.
    state.cancelled_turn_pending_settlement = false;
    state.last_context_tokens = None;
    state.active_turn_id = Some(turn_id);
    state.steers_own_turn = envelope.steering
        && state.own_turn
        && (state.steers_own_turn || state.active_prompt_message.is_none());
    state.active_prompt_message = Some(message);
    state.turn_watchdog.begin(Instant::now());
    // Steering and notification turns keep the stream that can still deliver tool results.
    if !state.own_turn && !envelope.steering {
        state.active_stream_message_id = None;
        state.emitted_text_by_block.clear();
        state.tool_transcript.clear();
        state.completed_text_blocks.clear();
    }
    Ok(())
}

/// On a hot reload: keeps the running turn for the next kernel program, or
/// gives the state back to stop as for a restart.
pub fn hand_over_claude_runtime(
    state: ClaudeRuntimeState,
) -> Result<ClaudeHandover, Box<ClaudeRuntimeState>> {
    handover::hand_over(state)
}

fn interrupt_claude_turn(
    run: &RuntimeProviderRun,
    state: &mut ClaudeRuntimeState,
) -> Result<(), DaemonError> {
    state.run_context = run.clone();
    let message = json!({
        "type": "control_request",
        "request_id": format!("chariox-claude-interrupt-{}", run.id()),
        "request": { "subtype": "interrupt" }
    });
    let _ = write_json_line(&mut state.stdin, &message);
    state.child.stop();
    let output = drain_stopped_claude_events(run, state)?;
    state.pending_cancelled_output.push(output);
    clear_active_claude_turn(state);
    state.cancelled_turn_pending_settlement = true;
    Ok(())
}

pub fn abort_claude_turn(
    run: &RuntimeProviderRun,
    state: &mut ClaudeRuntimeState,
) -> Result<(), DaemonError> {
    if state.process_parked {
        return Ok(());
    }
    interrupt_claude_turn(run, state)?;
    restart_claude_runtime(run, state, "claude_restart_after_abort")
}

/// No user turn is waiting for the result of a background command. Keep
/// its cancellation out of the next prompt's output and settlement.
pub(super) fn abort_idle_claude_command(
    run: &RuntimeProviderRun,
    state: &mut ClaudeRuntimeState,
) -> Result<(), DaemonError> {
    let result = abort_claude_turn(run, state);
    state.pending_cancelled_output.clear();
    state.cancelled_turn_pending_settlement = false;
    result
}

/// A run that ends stops its turn and process as an abort does, without starting the next process.
pub fn end_claude_runtime(
    run: &RuntimeProviderRun,
    state: &mut ClaudeRuntimeState,
) -> Result<(), DaemonError> {
    if state.process_parked {
        return Ok(());
    }
    interrupt_claude_turn(run, state)?;
    stop_claude_process(run, state);
    Ok(())
}

/// Stops an idle Claude CLI process to reclaim its RAM, CPU, and resource
/// watcher thread while preserving conversation state for seamless `--resume`
/// on the next turn. Returns `true` only when a live idle process was parked.
pub fn park_idle_claude_process(run: &RuntimeProviderRun, state: &mut ClaudeRuntimeState) -> bool {
    if state.process_parked || !claude_session_idle(state) {
        return false;
    }
    stop_claude_process(run, state);
    state.process_parked = true;
    true
}

pub(super) fn claude_session_idle(state: &ClaudeRuntimeState) -> bool {
    state.active_turn_id.is_none()
        && state.adopted_turn.is_none()
        && state.compaction_started_at_ms.is_none()
        && !state.own_turn
        && !state.background_notification_pending
        && !state.tool_transcript.has_pending_tools()
        && !state.tool_transcript.has_background_calls()
        && state.pending_cancelled_output.is_empty()
        && state.unsent_chunks.is_empty()
}

pub fn drain_claude_events(
    run: &RuntimeProviderRun,
    state: &mut ClaudeRuntimeState,
) -> Result<ProviderPromptSignalBatch, DaemonError> {
    state.run_context = run.clone();
    if state.process_parked {
        return Ok(ProviderPromptSignalBatch::default());
    }
    if !state.pending_cancelled_output.is_empty() {
        return Ok(state.pending_cancelled_output.remove(0));
    }
    let mut batch = ProviderPromptSignalBatch::default();
    batch.chunks.append(&mut state.unsent_chunks);
    let mut output_drained = false;
    for _ in 0..CLAUDE_EVENT_DRAIN_MAX_MESSAGES {
        match state.output.receiver.try_recv() {
            Ok(ClaudeRuntimeMessage::Stdout(value)) => {
                state.turn_watchdog.record_runtime_message(Instant::now());
                handle_claude_tool_uses(run.id(), state, &value, &mut batch)?;
                apply_claude_message(run.id(), state, value, &mut batch);
                // One batch holds at most one turn's end, and nothing of the turn after it, so
                // the kernel settles each turn before it sees the next one start.
                if end_turn_without_runtime_tools(state, &mut batch)
                    || batch.prompt_completed
                    || matches!(
                        batch.provider_own_turn,
                        ProviderOwnTurnSignal::Ended | ProviderOwnTurnSignal::StartedAndEnded
                    )
                {
                    break;
                }
            }
            Ok(ClaudeRuntimeMessage::StdoutParseError(error)) => {
                state.turn_watchdog.record_runtime_message(Instant::now());
                batch
                    .internal_notices
                    .push(format!("Claude stdout parse warning: {error}"));
            }
            Ok(ClaudeRuntimeMessage::Stderr(line)) => {
                apply_claude_stderr(run, state, &line, &mut batch);
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                output_drained = true;
                break;
            }
        }
    }
    apply_claude_usage_capture(run, state, &mut batch);
    if let Err(error) = hook_receipts::read_prompt_hook_events(state, &mut batch) {
        batch
            .notices
            .push(format!("Claude prompt hook events are unreadable: {error}"));
    }

    if let Some(limit) = state
        .resources
        .as_ref()
        .and_then(|domain| domain.memory_limit_bytes())
    {
        let notice = state
            .resources
            .as_ref()
            .and_then(|domain| domain.memory_stop_notice());
        batch.process_memory_limit_bytes = Some(limit);
        batch.terminal_failure = Some(
            super::ProviderRunTermination::memory_limit_with_notice(
                limit,
                notice,
                crate::session::unix_epoch_ms(),
            )
            .reason,
        );
        batch.prompt_completed = state.active_turn_id.is_some();
        state.exit_reported = true;
        clear_active_claude_turn(state);
    }
    if crate::runtime::process_resources::outside_ended_for_key(run.id()) && !state.exit_reported {
        batch.process_outside_ended = true;
        batch.terminal_failure = Some(
            super::ProviderRunTermination::outside_end(crate::session::unix_epoch_ms()).reason,
        );
        batch.prompt_completed = state.active_turn_id.is_some();
        state.exit_reported = true;
        clear_active_claude_turn(state);
    }
    // The child can exit while its readers still have its last answer and result.
    // Let both readers finish and consume their buffered events before settling that exit.
    if output_drained && !batch.prompt_completed && !state.exit_reported {
        match state.child.try_wait() {
            Ok(Some(status)) => {
                state.exit_reported = true;
                let oom = state.resources.as_ref().and_then(|domain| {
                    domain.oom_killed(std::os::unix::process::ExitStatusExt::signal(&status))
                });
                if let Some(kill) = oom {
                    let termination = super::ProviderRunTermination::out_of_memory(
                        kill,
                        crate::session::unix_epoch_ms(),
                    );
                    batch.terminal_failure = Some(termination.reason);
                    batch.turn_outcome = termination.failure;
                    batch.prompt_completed = state.active_turn_id.is_some();
                    clear_active_claude_turn(state);
                } else if !status.success() || state.active_turn_id.is_some() {
                    crate::logging::warn_with_fields(
                        "daemon.provider.claude",
                        "Claude process exited before completing the active turn",
                        serde_json::json!({
                            "provider_run_id": run.id(),
                            "exit_status": status.to_string(),
                            "had_active_turn": state.active_turn_id.is_some(),
                        }),
                    );
                    let reason = "Claude stopped unexpectedly before finishing the reply.";
                    batch.terminal_failure = Some(reason.to_string());
                    batch.turn_outcome = Some(super::TurnOutcome::new(
                        super::TurnOutcomeKind::ProviderCrashed,
                        true,
                        reason,
                    ));
                    batch.prompt_completed = state.active_turn_id.is_some();
                    clear_active_claude_turn(state);
                }
            }
            Ok(None) => {}
            Err(error) => {
                state.exit_reported = true;
                crate::logging::warn_with_fields(
                    "daemon.provider.claude",
                    "failed to poll Claude process status",
                    serde_json::json!({
                        "provider_run_id": run.id(),
                        "error": error.to_string(),
                    }),
                );
                let reason = "Claude stopped unexpectedly.";
                batch.terminal_failure = Some(reason.to_string());
                batch.turn_outcome = Some(super::TurnOutcome::new(
                    super::TurnOutcomeKind::ProviderCrashed,
                    true,
                    reason,
                ));
            }
        }
    }
    if state.exit_reported {
        state
            .tool_transcript
            .end_background_calls(crate::session::unix_epoch_ms());
    }
    push_claude_tool_payloads(
        run.id(),
        state.tool_transcript.take_ended_background_calls(),
        &mut batch,
    )?;
    if !batch.prompt_completed && state.cancelled_turn_pending_settlement {
        state.cancelled_turn_pending_settlement = false;
        batch.prompt_completed = true;
    }
    if batch.prompt_completed {
        clear_active_claude_turn(state);
    } else {
        apply_claude_turn_stall_policy(run, state, &mut batch)?;
    }
    if state.own_turn && state.active_turn_id.is_some() {
        batch.provider_own_turn = ProviderOwnTurnSignal::Running;
    } else if batch.provider_own_turn == ProviderOwnTurnSignal::Running {
        // The turn that began in this batch was cut off (process exit, cancel) before its result.
        batch.provider_own_turn = ProviderOwnTurnSignal::StartedAndEnded;
    }
    if batch.terminal_failure.is_some() {
        // The kernel ends the run on a terminal failure and may never poll it again, so the
        // compaction the failure cut off settles in this batch.
        settle_running_compaction(run.id(), state);
        batch.chunks.append(&mut state.unsent_chunks);
    }

    Ok(batch)
}

/// A turn must not run without the agent's Chariox tools: it would end as a
/// success without the work its tools do. The next prompt starts a new Claude
/// process, which connects again.
fn end_turn_without_runtime_tools(
    state: &mut ClaudeRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
) -> bool {
    if state.active_turn_id.is_none() {
        return false;
    }
    let Some(status) = state.runtime_tools_unavailable.take() else {
        return false;
    };
    state.child.stop();
    clear_active_claude_turn(state);
    crate::logging::warn_with_fields(
        "daemon.provider.claude",
        "Claude could not connect to Chariox tools; stopping turn",
        serde_json::json!({ "status": status }),
    );
    let reason = "Claude could not connect to Chariox tools, so this request was stopped.";
    batch.terminal_failure = Some(reason.to_string());
    batch.turn_outcome = Some(super::TurnOutcome::new(
        super::TurnOutcomeKind::StreamEnded,
        true,
        reason,
    ));
    batch.prompt_completed = true;
    true
}

fn apply_claude_stderr(
    run: &RuntimeProviderRun,
    state: &mut ClaudeRuntimeState,
    line: &str,
    batch: &mut ProviderPromptSignalBatch,
) {
    if batch.terminal_failure.is_none() {
        if let Some(failure) =
            crate::provider::classify_provider_terminal_failure_text(run.adapter_key(), line)
        {
            batch.terminal_failure = Some(failure);
            batch.prompt_completed = state.active_turn_id.is_some();
            clear_active_claude_turn(state);
            return;
        }
    }
    batch
        .internal_notices
        .push(format!("Claude stderr: {line}"));
}

fn apply_claude_turn_stall_policy(
    run: &RuntimeProviderRun,
    state: &mut ClaudeRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
) -> Result<(), DaemonError> {
    if claude_runtime_tool_wait_pending(run.id()) {
        // Claude emits nothing while it waits on a runtime tool call, a
        // person's decision included; that is not a stall.
        state.turn_watchdog.record_runtime_message(Instant::now());
        return Ok(());
    }
    // A reported native tool still owns work while it runs without output.
    // Its result, explicit cancellation, or child exit settles that ownership;
    // elapsed quiet time alone cannot establish a stalled provider turn.
    if state.tool_transcript.has_pending_tools() {
        return Ok(());
    }
    match state
        .turn_watchdog
        .action(Instant::now(), claude_turn_stall_timeout())
    {
        ClaudeTurnStallAction::Wait => Ok(()),
        // A turn Claude started on its own has no prompt to send again.
        ClaudeTurnStallAction::Restart if state.active_prompt_message.is_some() => {
            retry_stalled_claude_turn(run, state, batch)
        }
        ClaudeTurnStallAction::Restart | ClaudeTurnStallAction::Fail => {
            state.child.stop();
            clear_active_claude_turn(state);
            crate::logging::warn_with_fields(
                "daemon.provider.claude",
                "Claude stopped emitting runtime events; active turn ended after bounded recovery attempt",
                serde_json::json!({
                    "provider_run_id": run.id(),
                    "stall_timeout_secs": claude_turn_stall_timeout().as_secs(),
                }),
            );
            let reason = "Claude stopped responding, so this request was stopped.";
            batch.terminal_failure = Some(reason.to_string());
            batch.turn_outcome = Some(super::TurnOutcome::new(
                super::TurnOutcomeKind::StreamEnded,
                true,
                reason,
            ));
            batch.prompt_completed = true;
            Ok(())
        }
        ClaudeTurnStallAction::FailStart => {
            state.child.stop();
            clear_active_claude_turn(state);
            crate::logging::warn_with_fields(
                "daemon.provider.claude",
                "Claude did not finish starting within start budget",
                serde_json::json!({
                    "provider_run_id": run.id(),
                    "start_budget_secs": CLAUDE_START_BUDGET.as_secs(),
                }),
            );
            let reason = format!(
                "Claude did not finish starting within {} seconds, so this request was stopped.",
                CLAUDE_START_BUDGET.as_secs()
            );
            batch.terminal_failure = Some(reason.clone());
            batch.turn_outcome = Some(super::TurnOutcome::new(
                super::TurnOutcomeKind::StreamEnded,
                true,
                &reason,
            ));
            batch.prompt_completed = true;
            Ok(())
        }
    }
}

fn retry_stalled_claude_turn(
    run: &RuntimeProviderRun,
    state: &mut ClaudeRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
) -> Result<(), DaemonError> {
    let message =
        state
            .active_prompt_message
            .clone()
            .ok_or_else(|| DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "claude_stalled_turn_retry",
                message: "active Claude turn did not retain its prompt message".to_string(),
            })?;
    restart_claude_runtime(run, state, "claude_restart_after_unacknowledged_turn_stall")?;
    write_json_line(&mut state.stdin, &message)?;
    let turn_id = format!("turn-{}", state.next_turn_number);
    state.next_turn_number += 1;
    state.last_context_tokens = None;
    state.active_turn_id = Some(turn_id);
    state.active_prompt_message = Some(message);
    state.turn_watchdog.record_restart(Instant::now());
    batch.chunks.push(crate::provider::ProviderPromptChunk {
        kind: TerminalOutputKind::ProviderStatus,
        merge_key: Some(crate::provider::PROVIDER_CONNECTION_RETRY_MERGE_KEY.to_string()),
        bytes: crate::provider::provider_retry_status("Claude", Some("not responding"))
            .into_bytes(),
    });
    Ok(())
}

fn clear_active_claude_turn(state: &mut ClaudeRuntimeState) {
    state.adopted_turn = None;
    state.tool_transcript.clear();
    state.active_turn_id = None;
    state.active_prompt_message = None;
    state.own_turn = false;
    state.steers_own_turn = false;
    state.background_notification_pending = false;
    state.turn_watchdog.settle();
}

fn claude_turn_stall_timeout() -> Duration {
    std::env::var("CHARIOX_CLAUDE_TURN_STALL_TIMEOUT_MS")
        .ok()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|value| *value > 0)
        .map(Duration::from_millis)
        .unwrap_or(DEFAULT_CLAUDE_TURN_STALL_TIMEOUT)
}

fn handle_claude_tool_uses(
    provider_run_id: &str,
    state: &mut ClaudeRuntimeState,
    value: &serde_json::Value,
    batch: &mut ProviderPromptSignalBatch,
) -> Result<(), DaemonError> {
    let payloads = state.tool_transcript.observe(value);
    push_claude_tool_payloads(provider_run_id, payloads, batch)?;
    batch
        .skill_tool_delivery_acknowledgements
        .extend(state.tool_transcript.take_skill_deliveries());
    if state.tool_transcript.take_truncation_notice() {
        batch
            .notices
            .push("Some long tool output from Claude was shortened to fit.".to_string());
    }
    Ok(())
}

fn push_claude_tool_payloads(
    provider_run_id: &str,
    payloads: Vec<serde_json::Value>,
    batch: &mut ProviderPromptSignalBatch,
) -> Result<(), DaemonError> {
    for payload in payloads {
        let bytes =
            serde_json::to_vec(&payload).map_err(|error| DaemonError::ProviderProtocol {
                provider_run_id: provider_run_id.to_string(),
                operation: "claude_tool_transcript_serialize",
                message: error.to_string(),
            })?;
        batch.chunks.push(super::ProviderPromptChunk {
            kind: TerminalOutputKind::ProviderTool,
            merge_key: payload
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
            bytes,
        });
    }
    Ok(())
}

fn claude_runtime_selection_changed(run: &RuntimeProviderRun, state: &ClaudeRuntimeState) -> bool {
    state.active_model != run.model()
        || state.active_variant.as_deref() != run.variant()
        || state.active_execution_mode != run.execution_mode()
        || state.active_permission_level != run.permission_level()
        || state.env != run.process_environment()
        || state.env_remove != claude_env_remove(run)
        || state.working_directory.as_ref() != run.working_directory()
}

fn claude_env_remove(run: &RuntimeProviderRun) -> Vec<String> {
    let mut env_remove = run.pty_env_remove().to_vec();
    if run.read_only_discovery() {
        env_remove.extend(
            crate::provider::managed_provider_parent_credential_env_remove()
                .iter()
                .map(|name| (*name).to_string()),
        );
        env_remove.sort();
        env_remove.dedup();
    }
    env_remove
}

/// Whether the process ended while no turn ran. Polling it reaps an ended
/// process, so it never lingers as a zombie.
pub fn claude_runtime_child_exited(state: &mut ClaudeRuntimeState) -> bool {
    if state.process_parked || state.active_turn_id.is_some() {
        return false;
    }
    match state.child.try_wait() {
        Ok(Some(_)) => true,
        Ok(None) => false,
        Err(_) => true,
    }
}

/// A restart does not end the agent: jobs its tools detached (`setsid nohup
/// job &`) stay the agent's, under the same limit, until they end; Claude's own
/// tree and session, including a cancelled tool command, end with it.
fn release_detached_jobs(
    run: &RuntimeProviderRun,
    state: &mut ClaudeRuntimeState,
    identity: Option<crate::runtime::kernel_access::process::ProcessIdentity>,
) {
    let (Some(mut resources), Some(agent_id), Some(_)) =
        (state.resources.take(), run.agent_instance_id(), identity)
    else {
        return;
    };
    // The restart's stop ends Claude and what still descends from it; the
    // jobs it detached stay in its run, which this watch now holds.
    resources.release(
        run.session_id(),
        crate::runtime::process_resources::SessionProcessOwner::Agent(agent_id.to_string()),
        None,
    );
}

/// A restart ends the turn a compaction was running in: its row settles as failed under its own key.
fn settle_running_compaction(run_id: &str, state: &mut ClaudeRuntimeState) {
    if state.compaction_started_at_ms.take().is_none() {
        return;
    }
    state.unsent_chunks.push(events::compaction_chunk(
        run_id,
        state.compactions,
        &crate::provider::ContextCompaction::Failed {
            reason: "The turn ended before the compaction finished.".into(),
        },
    ));
    state.compactions += 1;
}

/// The rows still owed when a run is terminated: the running compaction fails, and whatever an
/// earlier restart queued goes out with it, because nothing polls the run again.
pub fn take_closing_compaction_chunks(
    run_id: &str,
    state: &mut ClaudeRuntimeState,
) -> Vec<crate::provider::ProviderPromptChunk> {
    settle_running_compaction(run_id, state);
    std::mem::take(&mut state.unsent_chunks)
}

/// Ends the current process; the jobs its tools detached stay the agent's.
fn stop_claude_process(run: &RuntimeProviderRun, state: &mut ClaudeRuntimeState) {
    if let Some(warmup) = state.active_context_warmup.take() {
        warmup.stop();
    }
    if state.process_parked {
        return;
    }
    settle_running_compaction(run.id(), state);
    let identity = state
        .process_identity
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    release_detached_jobs(run, state, identity);
    state.child.stop();
}

fn restart_claude_runtime(
    run: &RuntimeProviderRun,
    state: &mut ClaudeRuntimeState,
    operation: &'static str,
) -> Result<(), DaemonError> {
    stop_claude_process(run, state);
    state.runtime_tools_unavailable = None;
    state.turn_watchdog.record_process_spawn();
    // A new process may start a new conversation: it needs the run base again.
    state.delivered_hidden_base = None;
    let base_args = claude_args_with_execution_config(
        &claude_args_without_resume(&state.args),
        run.execution_mode(),
        run.permission_level(),
        state.mcp_config_file.is_some() && run.runtime_mcp_auth_token().is_some(),
    );
    let mut args = base_args.clone();
    if let Some((argument, session_id)) =
        session_restart::claude_restart_session_argument(run, state)
    {
        args.extend([argument.to_string(), session_id.to_string()]);
    }
    let env = run.process_environment();
    let env_remove = claude_env_remove(run);
    let working_directory = run.working_directory().cloned();
    let output_notifier = state.output_notifier.clone();
    let child_started_at_ms = crate::session::unix_epoch_ms();
    let spawn_gate = state.spawn_gate.clone();
    let (stdin, output, resources) = spawn_gate.start(|| {
        state.child.replace_with(|| {
            let (child, stdin, output, resources) = spawn_claude_child(
                run.id(),
                run.agent_instance_id().unwrap_or(run.id()),
                &state.program,
                &args,
                &env,
                &state.provider_credential_env,
                &env_remove,
                working_directory.as_ref(),
                operation,
                &output_notifier,
            )?;
            Ok((child, (stdin, output, resources)))
        })
    })?;
    *state
        .process_identity
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        crate::runtime::kernel_access::process::inspect(state.child.id())
            .ok()
            .map(|(identity, _)| identity);
    state.child_started_at_ms = Some(child_started_at_ms);
    if let Some(start) = &state.run_process_start {
        start.record(child_started_at_ms);
    }
    state.resources = Some(resources);
    state.stdin = stdin;
    state.output = output;
    state.args = base_args;
    state.env = env;
    state.env_remove = env_remove;
    state.working_directory = working_directory;
    state.last_context_tokens = None;
    state.last_context_window = None;
    state.observed_context_model = None;
    state.main_stream_has_context = true;
    state.active_model = run.model().to_string();
    state.active_variant = run.variant().map(str::to_string);
    state.active_execution_mode = run.execution_mode();
    state.active_permission_level = run.permission_level();
    state.active_stream_message_id = None;
    state.active_turn_id = None;
    state.active_prompt_message = None;
    state.own_turn = false;
    state.steers_own_turn = false;
    state.background_notification_pending = false;
    state.turn_watchdog.settle();
    state.emitted_text_by_block.clear();
    state.completed_text_blocks.clear();
    state.exit_reported = false;
    state.process_parked = false;
    state.tool_transcript.clear();
    // The replaced process took its background commands with it.
    state
        .tool_transcript
        .end_background_calls(crate::session::unix_epoch_ms());
    Ok(())
}

fn claude_args_without_resume(args: &[String]) -> Vec<String> {
    let mut sanitized = Vec::with_capacity(args.len());
    let mut skip_next = false;
    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if matches!(arg.as_str(), "--resume" | "--session-id") {
            skip_next = true;
            continue;
        }
        sanitized.push(arg.clone());
    }
    sanitized
}

pub fn new_claude_session_id() -> String {
    let mut bytes = [0_u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0],
        bytes[1],
        bytes[2],
        bytes[3],
        bytes[4],
        bytes[5],
        bytes[6],
        bytes[7],
        bytes[8],
        bytes[9],
        bytes[10],
        bytes[11],
        bytes[12],
        bytes[13],
        bytes[14],
        bytes[15],
    )
}

/// Writes what the prompt hook adds to this turn: the whole note when the
/// conversation does not hold the run base yet, otherwise only what the turn adds.
fn write_claude_hidden_context(
    provider_run_id: &str,
    state: &mut ClaudeRuntimeState,
    envelope: &PromptEnvelope,
) -> Result<(), DaemonError> {
    let Some(path) = &state.context_file else {
        return Ok(());
    };
    let base_delivered = !envelope.hidden_base.is_empty()
        && state.delivered_hidden_base.as_deref() == Some(envelope.hidden_base.as_str());
    let context = if base_delivered {
        envelope.hidden_turn_context()
    } else {
        envelope.hidden_system_context.trim()
    };
    let context =
        crate::provider::fit_claude_native_hidden_context(provider_run_id, context.to_string())?;
    std::fs::write(path, context.trim()).map_err(|error| DaemonError::ProviderProtocol {
        provider_run_id: provider_run_id.to_string(),
        operation: "claude_hidden_context_write",
        message: error.to_string(),
    })?;
    state.delivered_hidden_base =
        (!envelope.hidden_base.is_empty()).then(|| envelope.hidden_base.clone());
    // Row 1274: Claude's compaction can drop the prompt hook's context that named this turn's
    // ids; its SessionStart hook (source "compact") adds them back from this file, with the
    // agent's own instructions (row 1710). A steer continues the same turn: it keeps the ids a
    // new turn wrote and brings the current instructions.
    let ids_path = claude_turn_ids_path(path);
    let failed = |error: std::io::Error| DaemonError::ProviderProtocol {
        provider_run_id: provider_run_id.to_string(),
        operation: "claude_turn_ids_write",
        message: error.to_string(),
    };
    let ids = if envelope.steering && ids_path.exists() {
        claude_context_blocks(
            &std::fs::read_to_string(&ids_path).map_err(failed)?,
            &CLAUDE_TURN_ID_TAGS,
        )
    } else if envelope.steering {
        String::new()
    } else {
        claude_context_blocks(&envelope.hidden_system_context, &CLAUDE_TURN_ID_TAGS)
    };
    let instructions = claude_context_blocks(
        &envelope.hidden_system_context,
        &["chariox-agent-instructions"],
    );
    std::fs::write(&ids_path, format!("{ids}\n{instructions}").trim()).map_err(failed)
}

fn claude_turn_ids_path(context_file: &std::path::Path) -> std::path::PathBuf {
    let mut path = context_file.as_os_str().to_owned();
    path.push(".turn-ids");
    std::path::PathBuf::from(path)
}

/// The blocks of a turn's hidden context that name its work_id and origin_prompt_id.
const CLAUDE_TURN_ID_TAGS: [&str; 2] = ["chariox-work-context", "chariox-agent-message-origin"];

fn claude_context_blocks(context: &str, tags: &[&str]) -> String {
    tags.iter()
        .filter_map(|tag| {
            let open = format!("<{tag}>");
            let close = format!("</{tag}>");
            let start = context.find(&open)?;
            let end = context[start..].find(&close)? + start + close.len();
            Some(&context[start..end])
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    mod deadline_exit;
    mod hook_receipts;
    mod model_observation;
    mod process_resources;
    #[cfg(target_os = "linux")]
    mod sandbox_lifetime;
    #[cfg(unix)]
    pub mod stopped_turn;
    mod tool_results;

    #[cfg(unix)]
    use std::collections::BTreeMap;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    use base64::Engine as _;
    use serde_json::json;

    use crate::provider::claude::CLAUDE_MCP_CONFIG_PLACEHOLDER;
    use crate::provider::{
        AgentEndpointMode, AgentExecutionMode, AgentPermissionLevel, LaunchProviderRequest,
        ProviderLaunchResult, ProviderResumeState, RuntimeMcpBinding, RuntimeProviderRun,
    };
    use crate::session::PromptAttachment;
    use crate::terminal::TerminalOutputKind;

    use super::{
        apply_claude_stderr, claude_args_without_resume, events::apply_claude_message,
        handle_claude_tool_uses, initialize_claude_runtime, input::claude_user_content,
        new_claude_session_id, restart_claude_runtime, submit_claude_prompt,
        write_claude_hidden_context, ClaudeRuntimeProcess, ClaudeRuntimeState, PromptEnvelope,
        ProviderPromptSignalBatch,
    };

    pub fn parser_state() -> (ClaudeRuntimeState, ProviderPromptSignalBatch) {
        let mut child = crate::process_spawn::command("/bin/sh")
            .arg("-c")
            .arg("cat >/dev/null")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("fixture child should spawn");
        let stdin = child.stdin.take().expect("fixture stdin should exist");
        let child = ClaudeRuntimeProcess::new(super::process::ClaudeOwnedChild::new(
            super::process::ClaudeChild::started(child),
            None,
        ));
        let output = super::process::ClaudeOutput::detached();
        (
            ClaudeRuntimeState {
                run_context: RuntimeProviderRun::from_control_capability_inference(
                    "run-1",
                    "session-1".into(),
                    None,
                    "claude".into(),
                ),
                program: "/bin/sh".to_string(),
                args: vec!["-c".to_string(), "cat >/dev/null".to_string()],
                env: Default::default(),
                provider_credential_env: Default::default(),
                env_remove: Vec::new(),
                working_directory: None,
                context_file: None,
                delivered_hidden_base: None,
                settings_file: None,
                usage_file: None,
                last_usage_file_contents: None,
                last_context_tokens: None,
                last_context_window: None,
                compactions: 0,
                compaction_started_at_ms: None,
                unsent_chunks: Vec::new(),
                observed_context_model: None,
                main_stream_has_context: true,
                mcp_config_file: None,
                process_identity: std::sync::Arc::new(std::sync::Mutex::new(None)),
                child_started_at_ms: None,
                run_process_start: None,
                child,
                spawn_gate: Default::default(),
                resources: None,
                stdin,
                output,
                pending_cancelled_output: Vec::new(),
                output_notifier: Default::default(),
                active_model: "sonnet".to_string(),
                active_variant: Some("low".to_string()),
                active_execution_mode: AgentExecutionMode::Build,
                active_permission_level: AgentPermissionLevel::Yolo,
                session_id: None,
                active_stream_message_id: None,
                active_turn_id: Some("turn-1".to_string()),
                active_prompt_message: None,
                own_turn: false,
                steers_own_turn: false,
                background_notification_pending: false,
                turn_watchdog: Default::default(),
                cancelled_turn_pending_settlement: false,
                runtime_tools_unavailable: None,
                next_turn_number: 1,
                result_number: 1,
                last_turn_completed_at_ms: None,
                last_context_warmup_at_ms: None,
                active_context_warmup: None,
                emitted_text_by_block: Default::default(),
                tool_transcript: Default::default(),
                completed_text_blocks: Default::default(),
                exit_reported: false,
                process_parked: false,
                adopted_turn: None,
                hook_events_offset: 0,
            },
            ProviderPromptSignalBatch::default(),
        )
    }

    #[test]
    fn provusage_claude_context_capture_preserves_billing_and_observed_limit() {
        let worktree = crate::test_support::TestWorktree::new("claude-context-usage");
        let (mut state, mut batch) = parser_state();
        let path = worktree.path().join("usage.json");
        std::fs::write(&path, json!({ "context_window": { "context_window_size": 4000, "current_usage": { "input_tokens": 200, "cache_creation_input_tokens": 300, "cache_read_input_tokens": 500 } } }).to_string()).unwrap();
        state.usage_file = Some(path);
        batch.resolved_usage = Some(crate::provider::ProviderRunTokenUsage::from_total_tokens(
            777,
        ));
        let run = RuntimeProviderRun::from_control_capability_inference(
            "run-1",
            "session-1".into(),
            None,
            "claude".into(),
        );
        super::apply_claude_usage_capture(&run, &mut state, &mut batch);
        let usage = batch.resolved_usage.unwrap();
        assert_eq!(usage.total_tokens, Some(777));
        assert_eq!(usage.context_tokens, Some(1000));
        assert_eq!(usage.context_window, Some(4000));
        apply_claude_message(
            "run-1",
            &mut state,
            json!({ "type": "stream_event", "event": { "type": "message_start", "message": { "usage": { "input_tokens": 1200 } } } }),
            &mut batch,
        );
        assert_eq!(batch.resolved_usage.unwrap().context_window, Some(4000));
    }

    #[test]
    fn provusage_claude_result_uses_observed_main_model_window_across_polls() {
        for (models, expected) in [
            (
                json!({"aaa-foreign":{"contextWindow":1000000},"claude-haiku-5-5":{"contextWindow":200000}}),
                Some(200000),
            ),
            (json!({"claude-sonnet-4-6":{"contextWindow":1000000}}), None),
            (json!({"claude-haiku-5-5":{"contextWindow":0}}), None),
            (
                json!({"deployment":{"canonicalModel":"claude-haiku-5-5","contextWindow":200000}}),
                Some(200000),
            ),
            (
                json!({"a":{"canonicalModel":"claude-haiku-5-5","contextWindow":200000},"b":{"canonicalModel":"claude-haiku-5-5","contextWindow":1000000}}),
                None,
            ),
        ] {
            let (mut state, mut batch) = parser_state();
            apply_claude_message(
                "run-1",
                &mut state,
                json!({"type":"assistant","message":{"model":"claude-haiku-5-5","usage":{"input_tokens":200,"cache_read_input_tokens":800}}}),
                &mut batch,
            );
            batch = ProviderPromptSignalBatch::default();
            apply_claude_message(
                "run-1",
                &mut state,
                json!({"type":"result","subtype":"success","usage":{"input_tokens":9999,"output_tokens":10},"modelUsage":models}),
                &mut batch,
            );
            let usage = batch.resolved_usage.unwrap();
            assert_eq!(usage.context_window, expected);
            assert_eq!(usage.context_tokens, Some(1000));
            assert_eq!(usage.total_tokens, Some(10009));
        }
        let (mut state, mut batch) = parser_state();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({"type":"stream_event","parent_tool_use_id":null,"event":{"type":"message_start","message":{"id":"main","model":"claude/claude-haiku-5-5","usage":{"input_tokens":1000}}}}),
            &mut batch,
        );
        apply_claude_message(
            "run-1",
            &mut state,
            json!({"type":"assistant","parent_tool_use_id":"tool-1","message":{"model":"claude-sonnet-4-6","usage":{"input_tokens":99999},"content":[{"type":"text","text":"Subagent output remains visible"}]}}),
            &mut batch,
        );
        apply_claude_message(
            "run-1",
            &mut state,
            json!({"type":"stream_event","parent_tool_use_id":"tool-1","event":{"type":"message_start","message":{"model":"claude-sonnet-4-6","usage":{"input_tokens":99999}}}}),
            &mut batch,
        );
        apply_claude_message(
            "run-1",
            &mut state,
            json!({"type":"stream_event","event":{"type":"message_start","message":{"model":"<synthetic>","usage":{"input_tokens":9}}}}),
            &mut batch,
        );
        apply_claude_message(
            "run-1",
            &mut state,
            json!({"type":"stream_event","event":{"type":"message_delta","usage":{"input_tokens":9}}}),
            &mut batch,
        );
        batch = ProviderPromptSignalBatch::default();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({"type":"result","subtype":"success","usage":{"input_tokens":101000},"modelUsage":{"claude-haiku-5-5":{"contextWindow":200000},"claude-sonnet-4-6":{"contextWindow":1000000}}}),
            &mut batch,
        );
        assert_eq!(batch.resolved_usage.unwrap().context_tokens, Some(1000));
        assert_eq!(batch.resolved_usage.unwrap().context_window, Some(200000));
        apply_claude_message(
            "run-1",
            &mut state,
            json!({"type":"assistant","message":{"model":"claude-haiku-5-5","usage":{"input_tokens":2000}}}),
            &mut batch,
        );
        assert_eq!(batch.resolved_usage.unwrap().context_tokens, Some(2000));
        assert_eq!(batch.resolved_usage.unwrap().context_window, Some(200000));
    }

    #[test]
    fn claude_usage_limit_on_stderr_ends_active_turn_with_authoritative_failure() {
        let (mut state, mut batch) = parser_state();
        let run = RuntimeProviderRun::new(
            "run-1",
            &LaunchProviderRequest::new("session-1", "claude", "claude", "default", "sonnet"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "test-claude".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("test-claude-runtime".to_string()),
            },
        );

        apply_claude_stderr(
            &run,
            &mut state,
            "You've hit your usage limit. Your limit will reset later.",
            &mut batch,
        );

        assert!(batch.prompt_completed);
        assert_eq!(state.active_turn_id, None);
        assert!(batch.notices.is_empty());
        assert_eq!(
            batch.terminal_failure.as_deref(),
            Some(
                "Provider reported a substitutable resource limit: You've hit your usage limit. Your limit will reset later."
            )
        );
        assert!(
            !batch.explicit_provider_error,
            "stderr classifiers must not become durable explicit provider errors"
        );
    }

    fn stall_test_run(id: &str) -> RuntimeProviderRun {
        RuntimeProviderRun::new(
            id,
            &LaunchProviderRequest::new("session-1", "claude", "claude", "default", "sonnet"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "test-claude".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("test-claude-runtime".to_string()),
            },
        )
    }

    #[test]
    fn a_new_process_connecting_its_tools_past_the_stall_timeout_keeps_its_turn() {
        let (mut state, mut batch) = parser_state();
        let run = stall_test_run("run-slow-tool-start");
        let Some(silent_since) = std::time::Instant::now()
            .checked_sub(super::claude_turn_stall_timeout() + std::time::Duration::from_secs(1))
        else {
            return;
        };
        state.turn_watchdog.begin(silent_since);

        super::apply_claude_turn_stall_policy(&run, &mut state, &mut batch)
            .expect("stall policy should run");

        assert_eq!(state.active_turn_id.as_deref(), Some("turn-1"));
        assert!(batch.chunks.is_empty(), "the turn must not be restarted");
        assert!(!batch.prompt_completed);
        assert!(batch.terminal_failure.is_none());
    }

    #[test]
    fn a_start_phase_past_its_budget_ends_the_turn_saying_so() {
        let (mut state, mut batch) = parser_state();
        let run = stall_test_run("run-never-started");
        let Some(waiting_since) = std::time::Instant::now()
            .checked_sub(super::CLAUDE_START_BUDGET + std::time::Duration::from_secs(1))
        else {
            return;
        };
        state.turn_watchdog.begin(waiting_since);

        super::apply_claude_turn_stall_policy(&run, &mut state, &mut batch)
            .expect("stall policy should run");

        assert!(batch.prompt_completed);
        assert!(state.active_turn_id.is_none());
        assert!(
            batch.chunks.is_empty(),
            "a start past its budget is not restarted"
        );
        let outcome = batch
            .turn_outcome
            .expect("the kernel names why the turn ended");
        assert!(outcome.retryable);
        assert!(
            outcome
                .reason
                .contains("did not finish starting within 120 seconds"),
            "{}",
            outcome.reason
        );
        assert_eq!(
            batch.terminal_failure.as_deref(),
            Some(outcome.reason.as_str())
        );
    }

    #[test]
    fn claude_stall_and_startup_failures_use_plain_words_without_internal_jargon() {
        let forbidden = [
            "runtime events",
            "bounded recovery",
            "bounded restart",
            "kernel",
            "check the provider account",
            "runtime unresponsive",
        ];
        let assert_plain = |label: &str, outcome: &super::super::TurnOutcome| {
            assert_ne!(
                outcome.kind,
                super::super::TurnOutcomeKind::Other,
                "{label}: must not classify as `other`: {outcome:?}"
            );
            assert!(outcome.retryable, "{label}: must be retryable: {outcome:?}");
            let notice = outcome.notice();
            let lower = notice.to_ascii_lowercase();
            for term in forbidden {
                assert!(
                    !lower.contains(term),
                    "{label}: notice leaked internal term `{term}`: `{notice}`"
                );
            }
            assert_eq!(
                notice.matches("Send the request again.").count(),
                1,
                "{label}: notice should end with a single recovery sentence: `{notice}`"
            );
        };

        // Stall after recovery attempt (Fail)
        let (mut state, mut batch) = parser_state();
        let run = stall_test_run("run-stall-plain-words");
        let now = std::time::Instant::now();
        let stalled_since = now
            .checked_sub(super::claude_turn_stall_timeout() + std::time::Duration::from_secs(1))
            .expect("monotonic clock");
        state.turn_watchdog.record_process_init();
        state.turn_watchdog.begin(stalled_since);
        state.turn_watchdog.record_restart(stalled_since);
        super::apply_claude_turn_stall_policy(&run, &mut state, &mut batch)
            .expect("stall policy should settle");
        assert!(batch.prompt_completed);
        let stall_outcome = batch
            .turn_outcome
            .clone()
            .expect("stalled turn must carry a typed retryable TurnOutcome");
        assert!(
            stall_outcome.reason.contains("Claude stopped responding"),
            "{}",
            stall_outcome.reason
        );
        assert_plain("claude stall", &stall_outcome);

        // Start budget exceeded (FailStart)
        let (mut state, mut batch) = parser_state();
        let waiting_since = now
            .checked_sub(super::CLAUDE_START_BUDGET + std::time::Duration::from_secs(1))
            .expect("monotonic clock");
        state.turn_watchdog.begin(waiting_since);
        super::apply_claude_turn_stall_policy(&run, &mut state, &mut batch)
            .expect("start timeout should settle");
        let start_outcome = batch
            .turn_outcome
            .clone()
            .expect("start timeout must carry TurnOutcome");
        assert_plain("claude start timeout", &start_outcome);

        // Chariox tools unavailable
        let (mut state, mut batch) = parser_state();
        state.runtime_tools_unavailable = Some("failed".to_string());
        assert!(super::end_turn_without_runtime_tools(
            &mut state, &mut batch
        ));
        let tools_outcome = batch
            .turn_outcome
            .clone()
            .expect("missing tools failure must carry TurnOutcome");
        assert!(
            !tools_outcome.reason.contains("(status:"),
            "{}",
            tools_outcome.reason
        );
        assert_plain("claude tools unavailable", &tools_outcome);
    }

    #[test]
    fn a_runtime_tool_call_in_flight_is_not_a_turn_stall() {
        let (mut state, mut batch) = parser_state();
        let run = RuntimeProviderRun::new(
            "run-runtime-tool-stall",
            &LaunchProviderRequest::new("session-1", "claude", "claude", "default", "sonnet"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::Managed,
                process_label: "test-claude".to_string(),
                pty_target: None,
                pty_program: None,
                pty_args: Vec::new(),
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: Some("test-claude-runtime".to_string()),
            },
        );
        let now = std::time::Instant::now();
        let Some(stalled_since) =
            now.checked_sub(super::claude_turn_stall_timeout() + std::time::Duration::from_secs(1))
        else {
            return;
        };
        state.turn_watchdog.record_process_init();
        state.turn_watchdog.begin(stalled_since);
        assert_ne!(
            state
                .turn_watchdog
                .action(now, super::claude_turn_stall_timeout()),
            super::watchdog::ClaudeTurnStallAction::Wait,
            "the turn has been silent past the stall timeout"
        );

        let wait = super::begin_claude_runtime_tool_wait(run.id());
        super::apply_claude_turn_stall_policy(&run, &mut state, &mut batch)
            .expect("stall policy should run");
        drop(wait);

        assert_eq!(state.active_turn_id.as_deref(), Some("turn-1"));
        assert!(!batch.prompt_completed);
        assert!(batch.terminal_failure.is_none());
        assert_eq!(
            state.turn_watchdog.action(
                std::time::Instant::now(),
                super::claude_turn_stall_timeout()
            ),
            super::watchdog::ClaudeTurnStallAction::Wait
        );
    }

    #[test]
    fn claude_args_without_resume_removes_stale_session_argument() {
        let args = vec![
            "--model".to_string(),
            "sonnet".to_string(),
            "--resume".to_string(),
            "stale-session".to_string(),
            "--session-id".to_string(),
            "new-session".to_string(),
            "--mcp-config".to_string(),
            "/tmp/mcp.json".to_string(),
        ];

        assert_eq!(
            claude_args_without_resume(&args),
            vec![
                "--model".to_string(),
                "sonnet".to_string(),
                "--mcp-config".to_string(),
                "/tmp/mcp.json".to_string(),
            ]
        );
    }

    #[cfg(unix)]
    fn wait_for_trace_lines(path: &std::path::Path, expected: usize) -> String {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let contents = std::fs::read_to_string(path).unwrap_or_default();
            // The child appends each row in several writes; wait for its final newline.
            if contents.bytes().filter(|byte| *byte == b'\n').count() >= expected {
                return contents;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "provider child did not write {expected} trace lines: {contents:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    #[test]
    fn claude_restart_launches_plan_permissions_in_the_real_provider_child() {
        let root = std::env::temp_dir().join(format!(
            "chariox-claude-plan-restart-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        std::fs::create_dir_all(&root).expect("plan restart fixture root should exist");
        let trace = root.join("argv.log");
        let child_script = r#"
set -eu
{
  printf 'argv'
  printf '\t%s' "$0"
  for arg in "$@"; do printf '\t%s' "$arg"; done
  printf '\tmarker:%s' "${IS_SANDBOX+x}"
  printf '\n'
} >> "$CLAUDE_TEST_TRACE"
cat >/dev/null
"#;
        let request =
            LaunchProviderRequest::new("session-1", "claude", "claude", "default", "sonnet")
                .with_execution_mode(AgentExecutionMode::Build)
                .with_permission_level(AgentPermissionLevel::Yolo);
        let run = RuntimeProviderRun::new(
            "provider-run-plan-restart",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "test-claude".to_string(),
                pty_target: None,
                pty_program: Some("/bin/sh".to_string()),
                pty_args: vec![
                    "-c".to_string(),
                    child_script.to_string(),
                    "--permission-mode".to_string(),
                    "bypassPermissions".to_string(),
                    "--allow-dangerously-skip-permissions".to_string(),
                ],
                pty_env: BTreeMap::from([(
                    "CLAUDE_TEST_TRACE".to_string(),
                    trace.display().to_string(),
                )]),
                pty_env_remove: vec!["IS_SANDBOX".to_string()],
                working_directory: Some(root.clone()),
                structured_endpoint: None,
            },
        );

        let mut binding =
            initialize_claude_runtime(&run).expect("fixture Claude child should start");
        let _ = wait_for_trace_lines(&trace, 1);

        let mut plan_run = run.clone();
        plan_run.set_execution_config(AgentExecutionMode::Plan, AgentPermissionLevel::Required);
        let envelope = crate::prompt_assembly::PromptEnvelope::new(
            "read-only discovery",
            "",
            Vec::new(),
            crate::prompt_assembly::PromptManifest::default(),
        );
        submit_claude_prompt(&plan_run, &mut binding.state, &envelope)
            .expect("plan utility prompt should restart the real provider child");

        let trace_contents = wait_for_trace_lines(&trace, 2);
        let launches = trace_contents
            .lines()
            .filter(|line| line.starts_with("argv\t"))
            .collect::<Vec<_>>();
        let latest = launches.last().expect("restarted child should log argv");
        assert!(latest.contains("\t--permission-mode\tplan"));
        assert!(latest.ends_with("\tmarker:"));
        assert!(!latest.contains("bypassPermissions"));
        assert!(!latest.contains("--allow-dangerously-skip-permissions"));
        assert!(
            !latest.contains("\t--resume\t"),
            "a restart before native init must not resume a nonexistent conversation: {latest}"
        );

        let mut yolo_run = plan_run;
        yolo_run.set_execution_config(AgentExecutionMode::Build, AgentPermissionLevel::Yolo);
        restart_claude_runtime(&yolo_run, &mut binding.state, "test root YOLO restart")
            .expect("YOLO selection should restart the provider child");
        let trace_contents = wait_for_trace_lines(&trace, 3);
        let latest = trace_contents.lines().last().unwrap();
        assert!(latest.contains("\t--permission-mode\tbypassPermissions"));
        assert_eq!(
            latest.ends_with("\tmarker:x"),
            unsafe { libc::geteuid() } == 0,
            "only root YOLO restarts receive the compatibility environment"
        );

        yolo_run.set_execution_config(AgentExecutionMode::Build, AgentPermissionLevel::Required);
        restart_claude_runtime(&yolo_run, &mut binding.state, "test required restart")
            .expect("Required selection should restart the provider child");
        let trace_contents = wait_for_trace_lines(&trace, 4);
        assert!(trace_contents
            .lines()
            .last()
            .unwrap()
            .ends_with("\tmarker:"));

        drop(binding);
        let _ = std::fs::remove_dir_all(root);
    }

    // Claude starts a turn even when the Chariox MCP server did not answer in
    // time; that turn must end failed with a reason, never as a success.
    #[cfg(unix)]
    // A hot reload while Claude still connects its tools keeps the turn's
    // start phase: no early restart and no fresh start budget.
    #[test]
    fn a_hot_reload_keeps_a_starting_turn_s_start_deadline() {
        // Handover keeps the old process monitor alive until exec. This test
        // adopts in place, so exiting the test process must release it.
        crate::test_support::isolated_env_test!();
        let worktree = crate::test_support::TestWorktree::new("claude-reload-start");
        let run = RuntimeProviderRun::new(
            "provider-run-reload-start",
            &LaunchProviderRequest::new("room", "claude", "claude", "default", "sonnet"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "claude-fixture".to_string(),
                pty_target: None,
                pty_program: Some("/bin/sh".to_string()),
                // Still connecting its tools: it reads the prompt and says nothing.
                pty_args: vec![
                    "-c".to_string(),
                    "cat >/dev/null".to_string(),
                    "fixture".to_string(),
                ],
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: Some(worktree.path().to_path_buf()),
                structured_endpoint: None,
            },
        );
        let envelope = crate::prompt_assembly::PromptEnvelope::new(
            "use your tools",
            "",
            Vec::new(),
            crate::prompt_assembly::PromptManifest::current(),
        );
        let mut binding = initialize_claude_runtime(&run).unwrap();
        submit_claude_prompt(&run, &mut binding.state, &envelope).unwrap();
        let stall = super::claude_turn_stall_timeout();
        let Some(delivered) =
            std::time::Instant::now().checked_sub(stall + std::time::Duration::from_secs(1))
        else {
            binding.state.child.stop();
            return;
        };
        binding.state.turn_watchdog.begin(delivered);

        let handover =
            super::hand_over_claude_runtime(binding.state).expect("a running turn is handed over");
        // The next program reads the handover from a file.
        let handover: super::ClaudeHandover =
            serde_json::from_str(&serde_json::to_string(&handover).unwrap()).unwrap();
        crate::hot_reload::adopt_claude_for_tests(run.id(), handover);
        let mut binding = initialize_claude_runtime(&run).unwrap();
        submit_claude_prompt(&run, &mut binding.state, &envelope).unwrap();
        let mut batch = ProviderPromptSignalBatch::default();
        let policy = super::apply_claude_turn_stall_policy(&run, &mut binding.state, &mut batch);
        let still_starting = binding.state.active_turn_id.is_some() && batch.chunks.is_empty();
        let deadline = binding.state.turn_watchdog.action(
            std::time::Instant::now() + super::CLAUDE_START_BUDGET - stall,
            stall,
        );
        binding.state.child.stop();

        policy.expect("stall policy should run");
        assert!(
            still_starting,
            "a starting turn must not be restarted after a hot reload"
        );
        assert_eq!(
            deadline,
            super::watchdog::ClaudeTurnStallAction::FailStart,
            "60 s after the reload the budget counted from the delivery has run out: neither a restart nor a fresh budget"
        );
    }

    /// A hot reload from L12 hands over no own-turn state: the turn is still adopted.
    #[cfg(unix)]
    #[test]
    fn a_predecessor_handover_without_own_turn_state_is_adopted() {
        // Handover keeps the old process monitor alive until exec. This test
        // adopts in place, so exiting the test process must release it.
        crate::test_support::isolated_env_test!();
        let worktree = crate::test_support::TestWorktree::new("claude-reload-predecessor");
        let run = RuntimeProviderRun::new(
            "provider-run-reload-predecessor",
            &LaunchProviderRequest::new("room", "claude", "claude", "default", "sonnet"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "claude-fixture".to_string(),
                pty_target: None,
                pty_program: Some("/bin/sh".to_string()),
                pty_args: vec![
                    "-c".to_string(),
                    "cat >/dev/null".to_string(),
                    "fixture".to_string(),
                ],
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: Some(worktree.path().to_path_buf()),
                structured_endpoint: None,
            },
        );
        let envelope = crate::prompt_assembly::PromptEnvelope::new(
            "use your tools",
            "",
            Vec::new(),
            crate::prompt_assembly::PromptManifest::current(),
        );
        let mut binding = initialize_claude_runtime(&run).unwrap();
        submit_claude_prompt(&run, &mut binding.state, &envelope).unwrap();
        let handover =
            super::hand_over_claude_runtime(binding.state).expect("a running turn is handed over");
        let mut written = serde_json::to_value(&handover).unwrap();
        let turn = written["turn"].as_object_mut().unwrap();
        assert!(turn.remove("own_turn").is_some());
        assert!(turn.remove("background_notification_pending").is_some());

        let handover: super::ClaudeHandover =
            serde_json::from_value(written).expect("an L12 handover is read");
        crate::hot_reload::adopt_claude_for_tests(run.id(), handover);
        let binding = initialize_claude_runtime(&run).unwrap();
        binding.state.child.stop();
    }

    #[test]
    fn a_turn_whose_chariox_tools_did_not_connect_ends_failed() {
        let worktree = crate::test_support::TestWorktree::new("claude-tools-missing");
        let run = RuntimeProviderRun::new(
            "provider-run-tools-missing",
            &LaunchProviderRequest::new("room", "claude", "claude", "default", "sonnet"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "claude-fixture".to_string(),
                pty_target: None,
                pty_program: Some("/bin/sh".to_string()),
                pty_args: vec![
                    "-c".to_string(),
                    r#"
while IFS= read -r line; do
  uuid=$(printf '%s' "$line" | sed -n 's/.*"uuid":"\([^"]*\)".*/\1/p')
  printf '{"type":"system","subtype":"init","session_id":"s","mcp_servers":[{"name":"chariox","status":"failed","source":"dynamic"}]}\n'
  printf '{"type":"result","subtype":"success","is_error":false,"result":"done without tools","user_message_uuids":["%s"]}\n' "$uuid"
done
"#
                    .to_string(),
                    "fixture".to_string(),
                ],
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: Some(worktree.path().to_path_buf()),
                structured_endpoint: None,
            },
        );
        let mut binding = initialize_claude_runtime(&run).unwrap();
        let envelope = crate::prompt_assembly::PromptEnvelope::new(
            "use your tools",
            "",
            Vec::new(),
            crate::prompt_assembly::PromptManifest::current(),
        );
        submit_claude_prompt(&run, &mut binding.state, &envelope).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let batch = loop {
            let batch = super::drain_claude_events(&run, &mut binding.state).unwrap();
            if batch.prompt_completed {
                break batch;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the turn should settle"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        let failure = batch
            .terminal_failure
            .expect("a turn without its Chariox tools must end failed");
        assert!(
            failure.contains(
                "Claude could not connect to Chariox tools, so this request was stopped."
            ),
            "{failure}"
        );
        let outcome = batch
            .turn_outcome
            .expect("the kernel names why the turn ended");
        assert!(outcome.retryable && outcome.notice().ends_with("Send the request again."));
        assert!(
            outcome.reason.contains("Chariox tools"),
            "{}",
            outcome.reason
        );
        assert!(
            batch.completions.is_empty(),
            "the tool-less turn must not complete as an answer"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while binding.state.child.try_wait().unwrap().is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the process without tools must stop so the next prompt starts a connected one"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[cfg(unix)]
    #[test]
    fn cancelled_claude_turn_resumes_same_session_for_follow_up() {
        let worktree = crate::test_support::TestWorktree::new("claude-cancel-continuity");
        let trace = worktree.path().join("argv.log");
        let run = RuntimeProviderRun::new(
            "provider-run-cancel-continuity",
            &LaunchProviderRequest::new("room", "claude", "claude", "default", "sonnet"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "claude-fixture".to_string(),
                pty_target: None,
                pty_program: Some("/bin/sh".to_string()),
                pty_args: vec![
                    "-c".to_string(),
                    r#"
printf 'argv' >> "$CLAUDE_TEST_TRACE"
for arg in "$@"; do printf '\t%s' "$arg" >> "$CLAUDE_TEST_TRACE"; done
printf '\n' >> "$CLAUDE_TEST_TRACE"
session_id=''; previous=''
for arg in "$@"; do
  case "$previous" in --session-id|--resume) session_id="$arg" ;; esac
  previous="$arg"
done
started=false
while IFS= read -r line; do
  printf 'input:%s\n' "$line" >> "$CLAUDE_TEST_TRACE"
  if [ "$started" = false ]; then
    printf '{"type":"system","subtype":"init","session_id":"%s"}\n' "$session_id"
    started=true
  fi
done
"#
                    .to_string(),
                    "fixture".to_string(),
                ],
                pty_env: BTreeMap::from([(
                    "CLAUDE_TEST_TRACE".to_string(),
                    trace.display().to_string(),
                )]),
                pty_env_remove: Vec::new(),
                working_directory: Some(worktree.path().to_path_buf()),
                structured_endpoint: None,
            },
        );
        let mut binding = initialize_claude_runtime(&run).unwrap();
        assert!(binding.state.session_id().is_none());
        let session_id = binding
            .state
            .args
            .windows(2)
            .find(|pair| pair[0] == "--session-id")
            .expect("fresh launch should request a session ID")[1]
            .clone();
        let envelope = crate::prompt_assembly::PromptEnvelope::new(
            "remember cancelled context",
            "",
            Vec::new(),
            crate::prompt_assembly::PromptManifest::current(),
        );
        submit_claude_prompt(&run, &mut binding.state, &envelope).unwrap();
        wait_for_trace_lines(&trace, 2);
        let native_init_deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while binding.state.session_id().is_none() {
            super::drain_claude_events(&run, &mut binding.state).unwrap();
            assert!(
                std::time::Instant::now() < native_init_deadline,
                "native init should acknowledge the session"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        super::abort_claude_turn(&run, &mut binding.state).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            let contents = std::fs::read_to_string(&trace).unwrap_or_default();
            if contents.lines().any(|line| {
                line.starts_with("argv\t") && line.ends_with(&format!("\t--resume\t{session_id}"))
            }) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "abort must resume the original Claude session"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        submit_claude_prompt(&run, &mut binding.state, &envelope).unwrap();
        assert_eq!(binding.state.session_id(), Some(session_id.as_str()));
        assert!(binding.state.active_turn_id.is_some());
        drop(binding);
    }

    #[test]
    fn runtime_mcp_config_uses_private_file_not_argv_and_cleans_up_after_restart() {
        let request =
            LaunchProviderRequest::new("session-1", "claude", "claude", "default", "sonnet")
                .with_runtime_mcp_binding(RuntimeMcpBinding::new(
                    "http://127.0.0.1:43120/mcp",
                    "runtime-bearer-token",
                ));
        let run = RuntimeProviderRun::new(
            "provider-run-1",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "claude:stream-json".to_string(),
                pty_target: None,
                pty_program: Some("/bin/sh".to_string()),
                pty_args: vec![
                    "-c".to_string(),
                    "cat >/dev/null".to_string(),
                    "--mcp-config".to_string(),
                    CLAUDE_MCP_CONFIG_PLACEHOLDER.to_string(),
                ],
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );

        let mut binding = initialize_claude_runtime(&run)
            .expect("Claude runtime should materialize and launch its MCP config");
        let identity_slot = binding.state.process_identity_slot();
        let launch_identity = identity_slot.lock().unwrap().clone().unwrap();
        let config_path = binding
            .state
            .args
            .windows(2)
            .find_map(|pair| {
                (pair[0] == "--mcp-config").then(|| std::path::PathBuf::from(&pair[1]))
            })
            .expect("runtime should pass an MCP config path");
        let config_root = config_path
            .parent()
            .expect("config should have a root")
            .to_path_buf();

        assert!(config_path.is_file());
        assert!(binding
            .state
            .args
            .iter()
            .all(|arg| !arg.contains("runtime-bearer-token") && !arg.contains("mcpServers")));
        #[cfg(unix)]
        assert_eq!(
            std::fs::metadata(&config_path)
                .expect("config metadata should exist")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert!(std::fs::read_to_string(&config_path)
            .expect("config should be readable by the kernel")
            .contains("Bearer runtime-bearer-token"));

        restart_claude_runtime(&run, &mut binding.state, "test_claude_restart")
            .expect("Claude runtime should restart");
        let restarted_identity = identity_slot.lock().unwrap().clone().unwrap();
        assert_eq!(restarted_identity.pid, binding.state.child.id());
        assert_ne!(restarted_identity, launch_identity);
        assert!(!launch_identity.alive());
        assert!(
            config_path.is_file(),
            "restart must retain the active config file"
        );

        drop(binding);
        assert!(
            !config_root.exists(),
            "dropping the runtime must remove its private MCP config root"
        );
    }

    #[test]
    fn runtime_mcp_config_cleans_up_when_child_spawn_fails() {
        let missing_program = std::env::temp_dir().join(format!(
            "chariox-missing-claude-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        ));
        assert_failed_runtime_cleans_up_mcp_config(&missing_program);
    }

    #[cfg(unix)]
    #[test]
    fn runtime_mcp_config_cleans_up_when_child_is_not_executable() {
        let worktree = crate::test_support::TestWorktree::new("nonexecutable-claude");
        let program = worktree.path().join("claude");
        std::fs::write(&program, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_failed_runtime_cleans_up_mcp_config(&program);
    }

    fn assert_failed_runtime_cleans_up_mcp_config(missing_program: &std::path::Path) {
        let token = format!(
            "runtime-bearer-spawn-failure-{}-{}",
            std::process::id(),
            crate::session::unix_epoch_ms()
        );
        let request =
            LaunchProviderRequest::new("session-1", "claude", "claude", "default", "sonnet")
                .with_runtime_mcp_binding(RuntimeMcpBinding::new(
                    "http://127.0.0.1:43120/mcp",
                    &token,
                ));
        let run = RuntimeProviderRun::new(
            "provider-run-spawn-failure",
            &request,
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "claude:stream-json".to_string(),
                pty_target: None,
                pty_program: Some(missing_program.display().to_string()),
                pty_args: vec![
                    "--mcp-config".to_string(),
                    CLAUDE_MCP_CONFIG_PLACEHOLDER.to_string(),
                ],
                pty_env: Default::default(),
                pty_env_remove: Vec::new(),
                working_directory: None,
                structured_endpoint: None,
            },
        );

        let result = initialize_claude_runtime(&run);
        assert!(result.is_err(), "unavailable Claude executable should fail");
        let message = result.err().unwrap().to_string();
        assert!(message.contains("reinstall Claude Code and retry"));
        assert_eq!(message.lines().count(), 1);

        let leaked_config = std::fs::read_dir(std::env::temp_dir())
            .expect("kernel temp directory should be readable")
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("mcp-config.json"))
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .any(|config| config.contains(&token));
        assert!(
            !leaked_config,
            "failed Claude startup must remove its private MCP config"
        );
    }

    #[test]
    fn rejects_unmaterialized_mcp_config_argument() {
        let mut args = vec![
            "--mcp-config".to_string(),
            "{\"mcpServers\":{\"chariox\":{\"token\":\"inline-secret\"}}}".to_string(),
        ];

        let error = super::install_claude_mcp_config_argument(&mut args, None)
            .expect_err("inline config must never reach Claude argv");

        assert!(error.to_string().contains("materialized config file"));
    }

    #[test]
    fn managed_runtime_mcp_config_is_visible_inside_the_private_tmp_namespace() {
        let root = std::env::temp_dir().join(format!(
            "chariox-claude-runtime-binding-test-{}",
            std::process::id()
        ));
        let config = root.join("mcp-config.json");
        let mut args = vec![
            "--tmpfs".to_string(),
            "/tmp".to_string(),
            "--setenv".to_string(),
            crate::provider::managed_isolation::MANAGED_PROVIDER_ISOLATION_MARKER_ENV.to_string(),
            "1".to_string(),
            "--".to_string(),
            "/usr/local/bin/claude".to_string(),
            "--mcp-config".to_string(),
            CLAUDE_MCP_CONFIG_PLACEHOLDER.to_string(),
        ];

        super::install_claude_mcp_config_argument(&mut args, Some(&config))
            .expect("managed MCP config should be installed");

        let separator = args
            .iter()
            .position(|arg| arg == "--")
            .expect("managed launch should retain its separator");
        assert_eq!(
            &args[separator - 5..separator],
            [
                "--dir",
                root.to_str().expect("test root should be UTF-8"),
                "--ro-bind",
                root.to_str().expect("test root should be UTF-8"),
                root.to_str().expect("test root should be UTF-8"),
            ]
        );
        assert!(args[separator + 1..].windows(2).any(|window| {
            window
                == [
                    "--mcp-config",
                    config.to_str().expect("config should be UTF-8"),
                ]
        }));
    }

    #[test]
    fn generated_claude_session_ids_are_uuid_v4_shape() {
        let session_id = new_claude_session_id();
        assert_eq!(session_id.len(), 36);
        assert_eq!(&session_id[14..15], "4");
        assert!(matches!(&session_id[19..20], "8" | "9" | "a" | "b"));
        assert_eq!(
            session_id
                .chars()
                .enumerate()
                .filter(|(_, character)| *character == '-')
                .map(|(index, _)| index)
                .collect::<Vec<_>>(),
            vec![8, 13, 18, 23]
        );
    }

    /// EA2-75: a Claude `result` error and a `StopFailure` hook keep the
    /// harness text and give the typed cause. "Not logged in", the exit text,
    /// 529, 429 and the connection-refused text are recorded output
    /// (rootaudit/r1/matrix1.txt:14, agents/accam/agent.log:306014, the r39
    /// drill); the credit-balance text is Claude's documented wording and was
    /// not recorded.
    #[test]
    fn claude_errors_are_typed_from_their_result_and_hook() {
        use crate::provider::{TurnOutcome, TurnOutcomeKind::*};
        let result_error = |text: &str| {
            let (mut state, mut batch) = parser_state();
            apply_claude_message(
                "run-1",
                &mut state,
                json!({"type": "result", "subtype": "success", "is_error": true, "result": text}),
                &mut batch,
            );
            assert!(batch.explicit_provider_error);
            TurnOutcome::classify("claude", &batch.terminal_failure.expect("failure"))
        };
        let expected =
            |kind, retryable, diagnostic: &str| TurnOutcome::new(kind, retryable, diagnostic);
        assert_eq!(
            result_error("Not logged in · Please run /login"),
            expected(SignInRequired, false, "Not logged in · Please run /login")
        );
        // Recorded official CLI output (r39 fixture drill, extagent/r39 evidence):
        // a synthetic backend answering with Anthropic's HTTP 529
        // `overloaded_error` body, and against an unreachable proxy.
        let overloaded = "API Error: 529 Overloaded. This is a server-side issue, usually temporary — try again in a moment. If it persists, check your inference gateway (127.0.0.1:57990).";
        assert_eq!(
            result_error(overloaded),
            expected(Overloaded, true, overloaded)
        );
        // The official CLI's result of an exhausted subscription (api_error
        // `usage_limit_reached`, HTTP 429), recorded 2026-10-27 (failwhy/r1).
        let weekly = "You've hit your weekly limit \u{b7} resets Oct 28, 9pm (UTC)";
        let weekly_outcome = result_error(weekly);
        assert_eq!(
            (weekly_outcome.kind, weekly_outcome.retryable),
            (UsageLimit, false)
        );
        assert_eq!(weekly_outcome.reason, weekly);
        let refused =
            "API Error: Connection refused — a firewall or proxy may be blocking it (ECONNREFUSED)";
        assert_eq!(result_error(refused), expected(Network, true, refused));
        let credit_balance = result_error("Credit balance is too low");
        assert_eq!(
            (
                credit_balance.kind,
                credit_balance.retryable,
                credit_balance.reason.as_str()
            ),
            (UsageLimit, false, "Credit balance is too low")
        );
        assert_eq!(
            result_error("Claude Code exited before completing the active turn: exit status: 1"),
            expected(
                ProviderCrashed,
                true,
                "Claude Code exited before completing the active turn: exit status: 1"
            )
        );
        // Recorded official CLI output (r39 fixture drill): a synthetic backend that
        // answers HTTP 429 with Anthropic's `rate_limit_error` body.
        let rate_limited = "API Error: Server is temporarily limiting requests (not your usage limit) · Number of request tokens has exceeded your per-minute rate limit";
        let rate_limited_outcome = result_error(rate_limited);
        assert_eq!(
            (
                rate_limited_outcome.kind,
                rate_limited_outcome.retryable,
                rate_limited_outcome.reason.as_str()
            ),
            (UsageLimit, true, rate_limited)
        );
        let stop_failure = crate::provider::claude_native_stop_failure(&json!({
            "hook_event_name": "StopFailure",
            "error": "rate_limit",
            "last_assistant_message": "You've hit your session limit · resets 8:30am"
        }))
        .expect("StopFailure frame");
        let stop_failure_outcome = TurnOutcome::classify("claude", &stop_failure);
        assert_eq!(
            (stop_failure_outcome.kind, stop_failure_outcome.retryable),
            (UsageLimit, false)
        );
        assert_eq!(
            stop_failure_outcome.reason,
            "You've hit your session limit · resets 8:30am"
        );
        let auth = crate::provider::claude_native_stop_failure(&json!({
            "hook_event_name": "StopFailure",
            "error": "authentication_failed",
            "last_assistant_message": "Invalid API key · Please run /login"
        }))
        .expect("StopFailure frame");
        assert_eq!(TurnOutcome::classify("claude", &auth).kind, SignInRequired);
    }

    #[test]
    fn captures_system_session_and_model() {
        let (mut state, mut batch) = parser_state();

        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "system",
                "subtype": "init",
                "session_id": "claude-session-1",
                "model": "claude-sonnet-4-6"
            }),
            &mut batch,
        );

        assert_eq!(state.session_id.as_deref(), Some("claude-session-1"));
        assert!(
            batch.resolved_resume_state.is_none(),
            "provider initialization alone must not make a fresh Claude session resumable"
        );
        assert_eq!(
            batch.resolved_model.as_deref(),
            Some("claude/claude-sonnet-4-6")
        );
        assert_eq!(batch.resolved_model_source, Some("claude.system"));
    }

    #[test]
    fn captures_resumable_session_only_after_prompt_submission() {
        let (mut state, mut batch) = parser_state();
        state.active_prompt_message = Some(json!({
            "type": "user",
            "message": { "role": "user", "content": "hello" }
        }));

        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "system",
                "subtype": "init",
                "session_id": "claude-session-1",
                "model": "claude-haiku-4-5"
            }),
            &mut batch,
        );

        assert_eq!(
            batch
                .resolved_resume_state
                .as_ref()
                .and_then(ProviderResumeState::claude_session_id),
            Some("claude-session-1")
        );
    }

    #[test]
    fn parses_stream_text_delta() {
        let (mut state, mut batch) = parser_state();

        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "delta": { "type": "text_delta", "text": "hello" }
                }
            }),
            &mut batch,
        );

        assert_eq!(batch.chunks.len(), 1);
        assert_eq!(batch.chunks[0].kind, TerminalOutputKind::ProviderOutput);
        assert_eq!(batch.chunks[0].bytes, b"hello");
    }

    #[test]
    fn reconciles_partial_stream_with_authoritative_assistant_snapshot() {
        let (mut state, mut streamed) = parser_state();

        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": { "type": "text_delta", "text": "CL" }
                }
            }),
            &mut streamed,
        );
        assert_eq!(streamed.chunks[0].bytes, b"CL");

        let mut completed = ProviderPromptSignalBatch::default();
        let assistant = json!({
            "type": "assistant",
            "message": {
                "id": "msg-1",
                "content": [{ "type": "text", "text": "CLAUDE_MANAGED_EMPTY_OK" }]
            }
        });
        apply_claude_message("run-1", &mut state, assistant.clone(), &mut completed);

        assert_eq!(completed.chunks.len(), 1);
        assert_eq!(completed.chunks[0].kind, TerminalOutputKind::ProviderOutput);
        assert_eq!(completed.chunks[0].bytes, b"AUDE_MANAGED_EMPTY_OK");

        let mut duplicate = ProviderPromptSignalBatch::default();
        apply_claude_message("run-1", &mut state, assistant, &mut duplicate);
        assert!(duplicate.chunks.is_empty());
    }

    #[test]
    fn ignores_stream_replay_after_authoritative_assistant_snapshot() {
        let (mut state, mut completed) = parser_state();

        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "assistant",
                "message": {
                    "id": "msg-1",
                    "content": [{ "type": "text", "text": "CLAUDE_MANAGED_EMPTY_OK" }]
                }
            }),
            &mut completed,
        );
        assert_eq!(completed.chunks.len(), 1);
        assert_eq!(completed.chunks[0].bytes, b"CLAUDE_MANAGED_EMPTY_OK");

        let mut replay = ProviderPromptSignalBatch::default();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "stream_event",
                "event": {
                    "type": "message_start",
                    "message": { "id": "msg-1" }
                }
            }),
            &mut replay,
        );
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": { "type": "text_delta", "text": "CLAUDE_MANAGED_EMPTY_OK" }
                }
            }),
            &mut replay,
        );

        assert!(replay.chunks.is_empty());
    }

    #[test]
    fn reused_block_index_in_later_assistant_message_remains_streamable() {
        let (mut state, mut first) = parser_state();

        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "assistant",
                "message": {
                    "id": "msg-1",
                    "content": [{ "type": "text", "text": "first message" }]
                }
            }),
            &mut first,
        );
        assert_eq!(first.chunks[0].bytes, b"first message");

        let mut second_stream = ProviderPromptSignalBatch::default();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "stream_event",
                "event": {
                    "type": "message_start",
                    "message": { "id": "msg-2" }
                }
            }),
            &mut second_stream,
        );
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "stream_event",
                "event": {
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": { "type": "text_delta", "text": "second" }
                }
            }),
            &mut second_stream,
        );
        assert_eq!(second_stream.chunks[0].bytes, b"second");

        let mut second_completed = ProviderPromptSignalBatch::default();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "assistant",
                "message": {
                    "id": "msg-2",
                    "content": [{ "type": "text", "text": "second message" }]
                }
            }),
            &mut second_completed,
        );
        assert_eq!(second_completed.chunks[0].bytes, b" message");
    }

    #[test]
    fn claude_thinking_without_text_reports_its_token_count() {
        let (mut state, mut batch) = parser_state();
        for event in [
            json!({ "type": "message_start", "message": { "id": "msg-1" } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "" } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "thinking_delta", "thinking": "" } }),
        ] {
            apply_claude_message(
                "run-1",
                &mut state,
                json!({ "type": "stream_event", "event": event }),
                &mut batch,
            );
        }
        assert_eq!(batch.thinking_tokens, Some(0));
        assert!(batch.chunks.is_empty(), "{:?}", batch.chunks);

        apply_claude_message(
            "run-1",
            &mut state,
            json!({"type": "system", "subtype": "thinking_tokens", "estimated_tokens": 6450, "estimated_tokens_delta": 150}),
            &mut batch,
        );
        assert_eq!(batch.thinking_tokens, Some(6450));

        let mut text_only = ProviderPromptSignalBatch::default();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({ "type": "stream_event", "event": { "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } } }),
            &mut text_only,
        );
        assert_eq!(text_only.thinking_tokens, None);
    }

    fn thinking_then_text_stream(
        state: &mut ClaudeRuntimeState,
        deltas: &[&str],
    ) -> ProviderPromptSignalBatch {
        let mut streamed = ProviderPromptSignalBatch::default();
        for event in [
            json!({ "type": "message_start", "message": { "id": "msg-1" } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "thinking", "thinking": "" } }),
            json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "text", "text": "" } }),
        ]
        .into_iter()
        .chain(deltas.iter().map(|text| {
            json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": text } })
        })) {
            apply_claude_message("run-1", state, json!({ "type": "stream_event", "event": event }), &mut streamed);
        }
        streamed
    }

    // Claude Code sends one `assistant` event per content block: the reply
    // that streamed as block 1 (after a thinking block) arrives as block 0.
    fn split_thinking_then_text_snapshots(
        state: &mut ClaudeRuntimeState,
        text: &str,
    ) -> ProviderPromptSignalBatch {
        let mut completed = ProviderPromptSignalBatch::default();
        for block in [
            json!({ "type": "thinking", "thinking": "" }),
            json!({ "type": "text", "text": text }),
        ] {
            apply_claude_message(
                "run-1",
                state,
                json!({ "type": "assistant", "message": { "id": "msg-1", "content": [block] } }),
                &mut completed,
            );
        }
        completed
    }

    #[test]
    fn split_assistant_snapshot_after_thinking_does_not_repeat_streamed_text() {
        let (mut state, _) = parser_state();
        let streamed = thinking_then_text_stream(&mut state, &["hello ", "world"]);
        let text: Vec<u8> = streamed
            .chunks
            .iter()
            .flat_map(|chunk| chunk.bytes.clone())
            .collect();
        assert_eq!(text, b"hello world");

        let completed = split_thinking_then_text_snapshots(&mut state, "hello world");
        assert!(
            completed.chunks.is_empty(),
            "the streamed reply was emitted again"
        );

        let mut duplicate = ProviderPromptSignalBatch::default();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({ "type": "assistant", "message": { "id": "msg-1", "content": [{ "type": "text", "text": "hello world" }] } }),
            &mut duplicate,
        );
        assert!(duplicate.chunks.is_empty());

        let mut late = ProviderPromptSignalBatch::default();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({ "type": "stream_event", "event": { "type": "content_block_delta", "index": 1, "delta": { "type": "text_delta", "text": "world" } } }),
            &mut late,
        );
        assert!(
            late.chunks.is_empty(),
            "a late delta of the completed block was emitted"
        );
    }

    #[test]
    fn split_assistant_snapshot_after_thinking_emits_only_the_unstreamed_rest() {
        let (mut state, _) = parser_state();
        thinking_then_text_stream(&mut state, &["hello "]);

        let completed = split_thinking_then_text_snapshots(&mut state, "hello world");
        assert_eq!(completed.chunks.len(), 1);
        assert_eq!(completed.chunks[0].kind, TerminalOutputKind::ProviderOutput);
        assert_eq!(completed.chunks[0].bytes, b"world");
    }

    #[test]
    fn later_text_block_extending_an_earlier_one_is_not_repeated() {
        let (mut state, _) = parser_state();
        let mut batch = ProviderPromptSignalBatch::default();
        let stream = |state: &mut ClaudeRuntimeState,
                      batch: &mut ProviderPromptSignalBatch,
                      event: serde_json::Value| {
            apply_claude_message(
                "run-1",
                state,
                json!({ "type": "stream_event", "event": event }),
                batch,
            );
        };
        let snapshot = |state: &mut ClaudeRuntimeState,
                        batch: &mut ProviderPromptSignalBatch,
                        text: &str| {
            apply_claude_message(
                "run-1",
                state,
                json!({ "type": "assistant", "message": { "id": "msg-1", "content": [{ "type": "text", "text": text }] } }),
                batch,
            );
        };
        stream(
            &mut state,
            &mut batch,
            json!({ "type": "message_start", "message": { "id": "msg-1" } }),
        );
        stream(
            &mut state,
            &mut batch,
            json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "OK" } }),
        );
        snapshot(&mut state, &mut batch, "OK");
        // Block 2 (after a tool_use at 1) starts with block 0's whole text.
        stream(
            &mut state,
            &mut batch,
            json!({ "type": "content_block_delta", "index": 2, "delta": { "type": "text_delta", "text": "O" } }),
        );
        let text: Vec<u8> = batch
            .chunks
            .iter()
            .flat_map(|chunk| chunk.bytes.clone())
            .collect();
        assert_eq!(text, b"OKO");

        let mut completed = ProviderPromptSignalBatch::default();
        snapshot(&mut state, &mut completed, "OK, done.");
        assert_eq!(completed.chunks.len(), 1);
        assert_eq!(completed.chunks[0].bytes, b"K, done.");

        let mut repeated = ProviderPromptSignalBatch::default();
        snapshot(&mut state, &mut repeated, "OK, done.");
        snapshot(&mut state, &mut repeated, "OK");
        assert!(repeated.chunks.is_empty());
    }

    #[test]
    fn claude_context_uses_the_last_api_call_across_batches() {
        let (mut state, _) = parser_state();
        for context in [371_000, 372_000] {
            let mut batch = ProviderPromptSignalBatch::default();
            apply_claude_message(
                "run-1",
                &mut state,
                json!({"type":"assistant", "message":{
                    "usage":{"input_tokens":2_000,"cache_read_input_tokens":context-2_000,"output_tokens":10},"content":[]
                }}),
                &mut batch,
            );
        }
        let mut batch = ProviderPromptSignalBatch::default();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({"type":"stream_event", "event":{
                "type":"message_delta","usage":{"output_tokens":20}
            }}),
            &mut batch,
        );
        assert_eq!(
            batch.resolved_usage.as_ref().unwrap().context_tokens,
            Some(372_000)
        );
        batch = ProviderPromptSignalBatch::default();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({"type":"result","subtype":"success",
                "usage":{"input_tokens":4_000,"cache_read_input_tokens":740_000,"output_tokens":30}
            }),
            &mut batch,
        );
        let usage = batch.resolved_usage.unwrap();
        assert_eq!(usage.context_tokens, Some(372_000));
        assert_eq!(usage.total_tokens, Some(744_030));
    }

    #[test]
    fn claude_stream_start_carries_input_context_and_result_only_is_unknown() {
        let (mut state, mut batch) = parser_state();
        apply_claude_message(
            "run",
            &mut state,
            json!({"type":"result","subtype":"success","usage":{"input_tokens":744_000}}),
            &mut batch,
        );
        assert_eq!(batch.resolved_usage.unwrap().context_tokens, None);
        batch = ProviderPromptSignalBatch::default();
        apply_claude_message(
            "run",
            &mut state,
            json!({"type":"stream_event","event":{"type":"message_start","message":{
                "usage":{"input_tokens":2_000,"cache_creation_input_tokens":3_000,"cache_read_input_tokens":35_000}
            }}}),
            &mut batch,
        );
        assert_eq!(batch.resolved_usage.unwrap().context_tokens, Some(40_000));
    }

    #[test]
    fn marks_result_completion_and_usage() {
        let (mut state, mut batch) = parser_state();

        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "result",
                "subtype": "success",
                "is_error": false,
                "session_id": "claude-session-1",
                "usage": {
                    "input_tokens": 3,
                    "output_tokens": 5,
                    "cache_creation_input_tokens": 2
                }
            }),
            &mut batch,
        );

        assert!(batch.prompt_completed);
        assert_eq!(batch.completions.len(), 1);
        assert_eq!(batch.resolved_usage_tokens_total, Some(10));
        assert_eq!(state.active_turn_id, None);
    }

    #[test]
    fn result_usage_keeps_the_last_call_context_not_the_turn_sum() {
        let (mut state, mut batch) = parser_state();
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "assistant",
                "message": {
                    "id": "msg-1",
                    "content": [],
                    "usage": { "input_tokens": 10, "output_tokens": 5, "cache_read_input_tokens": 40000 }
                }
            }),
            &mut batch,
        );
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "result",
                "subtype": "success",
                "is_error": false,
                "usage": { "input_tokens": 30, "output_tokens": 15, "cache_read_input_tokens": 120000 }
            }),
            &mut batch,
        );
        let usage = batch.resolved_usage.expect("result usage");
        assert_eq!(usage.context_tokens, Some(40010));
        assert_eq!(usage.total_tokens, Some(120045));
    }

    #[test]
    fn normalizes_claude_rate_limit_event_for_selected_account() {
        let (mut state, mut batch) = parser_state();

        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "rate_limit_event",
                "rate_limit_info": {
                    "rate_limit_type": "five_hour",
                    "utilization": 0.84,
                    "status": "allowed",
                    "resets_at": 1_800_000_000
                }
            }),
            &mut batch,
        );

        let usage = batch.account_usage.expect("rate limit usage");
        assert_eq!(usage.provider, "claude");
        assert_eq!(usage.meters.len(), 1);
        assert_eq!(usage.meters[0].used_percent, Some(84.0));
        assert_eq!(usage.meters[0].window_duration_minutes, Some(300));
        assert_eq!(usage.meters[0].resets_at_ms, Some(1_800_000_000_000));
    }

    #[test]
    fn allowed_rate_limit_event_reports_the_weekly_percent_from_unified_windows() {
        let (mut state, mut batch) = parser_state();

        // Claude Code 2.1.296 on an account at 18%: no top-level `utilization`
        // below the first warning threshold, the percent only in `unifiedWindows`.
        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "rate_limit_event",
                "rate_limit_info": {
                    "status": "allowed",
                    "resetsAt": 1_794_758_400,
                    "rateLimitType": "seven_day",
                    "overageStatus": "rejected",
                    "overageDisabledReason": "org_level_disabled",
                    "isUsingOverage": false,
                    "unifiedWindows": {
                        "seven_day": { "utilization": 0.18, "resetsAt": 1_794_758_400 }
                    }
                }
            }),
            &mut batch,
        );

        let usage = batch.account_usage.expect("rate limit usage");
        assert_eq!(usage.meters.len(), 1);
        let weekly = &usage.meters[0];
        assert_eq!(weekly.meter_id, "rate_limit/seven_day");
        assert_eq!(weekly.used_percent, Some(18.0));
        assert_eq!(weekly.resets_at_ms, Some(1_794_758_400_000));
        assert_eq!(weekly.window_duration_minutes, Some(7 * 24 * 60));
        assert_eq!(
            weekly.state,
            crate::account_profile::ProviderAccountUsageMeterState::Healthy
        );
    }

    #[test]
    fn rate_limit_event_reports_every_unified_window_it_carries() {
        let (mut state, mut batch) = parser_state();

        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "rate_limit_event",
                "rate_limit_info": {
                    "status": "allowed",
                    "rateLimitType": "five_hour",
                    "resetsAt": 1_794_700_000,
                    "unifiedWindows": {
                        "five_hour": { "utilization": 0.04, "resetsAt": 1_794_700_000 },
                        "seven_day": { "utilization": 0.18, "resetsAt": 1_794_758_400 }
                    }
                }
            }),
            &mut batch,
        );

        let usage = batch.account_usage.expect("rate limit usage");
        let percent = |id: &str| {
            usage
                .meters
                .iter()
                .find(|meter| meter.meter_id == id)
                .and_then(|meter| meter.used_percent)
        };
        assert_eq!(usage.meters.len(), 2);
        assert_eq!(percent("rate_limit/five_hour"), Some(4.0));
        assert_eq!(percent("rate_limit/seven_day"), Some(18.0));
    }

    #[test]
    fn normalizes_claude_rate_limit_event_string_reset_timestamps() {
        let (mut state, mut batch) = parser_state();

        apply_claude_message(
            "run-1",
            &mut state,
            json!({
                "type": "rate_limit_event",
                "rate_limit_info": {
                    "rateLimitType": "seven_day",
                    "utilization": 41.0,
                    "status": "allowed",
                    "resetsAt": "2027-01-15T12:00:00Z"
                }
            }),
            &mut batch,
        );

        let usage = batch.account_usage.expect("rate limit usage");
        assert_eq!(usage.meters.len(), 1);
        assert_eq!(usage.meters[0].meter_id, "rate_limit/seven_day");
        assert_eq!(usage.meters[0].resets_at_ms, Some(1_800_014_400_000));
    }

    #[test]
    fn a_claude_compaction_is_one_row_from_its_start_to_its_end() {
        let (mut state, mut batch) = parser_state();
        let mut apply = |value: serde_json::Value| {
            apply_claude_message("run-1", &mut state, value, &mut batch);
        };
        apply(
            json!({"type": "system", "subtype": "status", "status": "compacting", "compact_output_chars": 0}),
        );
        // The status repeats while the summary streams; the row keeps its start.
        apply(
            json!({"type": "system", "subtype": "status", "status": "compacting", "compact_output_chars": 40}),
        );
        apply(
            json!({"type": "system", "subtype": "compact_boundary", "uuid": "b1", "compact_metadata": {"trigger": "auto"}}),
        );
        apply(json!({"type": "system", "subtype": "status", "status": "compacting"}));
        apply(
            json!({"type": "system", "subtype": "status", "status": null, "compact_result": "failed", "compact_error": "prompt too long"}),
        );

        let rows = batch
            .chunks
            .iter()
            .filter(|chunk| chunk.kind == crate::terminal::TerminalOutputKind::ContextCompacted)
            .map(|chunk| {
                (
                    chunk.merge_key.clone().unwrap(),
                    serde_json::from_slice::<crate::provider::ContextCompaction>(&chunk.bytes)
                        .unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let keys = rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>();
        assert_eq!(
            keys,
            [
                "claude:run-1:compaction:0",
                "claude:run-1:compaction:0",
                "claude:run-1:compaction:1",
                "claude:run-1:compaction:1"
            ],
            "start and end of one compaction share one key; the next compaction has its own"
        );
        assert!(matches!(
            rows[0].1,
            crate::provider::ContextCompaction::Running { .. }
        ));
        assert!(matches!(
            rows[1].1,
            crate::provider::ContextCompaction::Done { .. }
        ));
        assert!(matches!(
            rows[2].1,
            crate::provider::ContextCompaction::Running { .. }
        ));
        assert_eq!(
            rows[3].1,
            crate::provider::ContextCompaction::Failed {
                reason: "prompt too long".into()
            }
        );
    }

    // A restart (abort, stall, terminal failure) ends the turn a compaction was running in: its row settles
    // as failed under its own key, and the retry's compaction gets the next one.
    #[test]
    fn a_compaction_cut_off_by_a_restart_settles_and_the_retry_has_its_own_row() {
        let (mut state, mut batch) = parser_state();
        let status = json!({"type": "system", "subtype": "status", "status": "compacting", "compact_output_chars": 0});
        apply_claude_message("run-1", &mut state, status.clone(), &mut batch);
        super::settle_running_compaction("run-1", &mut state);
        assert_eq!(state.compaction_started_at_ms, None);
        // The next batch carries the settlement; the retry's start is not suppressed.
        batch.chunks.append(&mut state.unsent_chunks);
        apply_claude_message("run-1", &mut state, status, &mut batch);
        apply_claude_message(
            "run-1",
            &mut state,
            json!({"type": "system", "subtype": "compact_boundary", "uuid": "b9", "compact_metadata": {"trigger": "auto"}}),
            &mut batch,
        );
        let rows = batch
            .chunks
            .iter()
            .filter(|chunk| chunk.kind == crate::terminal::TerminalOutputKind::ContextCompacted)
            .map(|chunk| {
                (
                    chunk.merge_key.clone().unwrap(),
                    serde_json::from_slice::<crate::provider::ContextCompaction>(&chunk.bytes)
                        .unwrap(),
                )
            })
            .collect::<Vec<_>>();
        let keys = rows.iter().map(|row| row.0.as_str()).collect::<Vec<_>>();
        assert_eq!(
            keys,
            [
                "claude:run-1:compaction:0",
                "claude:run-1:compaction:0",
                "claude:run-1:compaction:1",
                "claude:run-1:compaction:1"
            ]
        );
        assert!(matches!(
            rows[0].1,
            crate::provider::ContextCompaction::Running { .. }
        ));
        assert!(matches!(
            rows[1].1,
            crate::provider::ContextCompaction::Failed { .. }
        ));
        assert!(matches!(
            rows[2].1,
            crate::provider::ContextCompaction::Running { .. }
        ));
        assert!(matches!(
            rows[3].1,
            crate::provider::ContextCompaction::Done { .. }
        ));
    }

    // A compaction cut off by the process ending (exit, memory limit, a terminal stderr failure)
    // settles in the batch that reports the failure: the next drain may never come.
    #[test]
    fn a_compaction_cut_off_by_the_process_exiting_is_failed_in_the_terminal_batch() {
        let worktree = crate::test_support::TestWorktree::new("claude-compaction-exit");
        let run = RuntimeProviderRun::new(
            "provider-run-compaction-exit",
            &LaunchProviderRequest::new("room", "claude", "claude", "default", "sonnet"),
            ProviderLaunchResult {
                endpoint_mode: AgentEndpointMode::External,
                process_label: "claude-fixture".to_string(),
                pty_target: None,
                pty_program: Some("/bin/sh".to_string()),
                pty_args: vec![
                    "-c".to_string(),
                    r#"printf '{"type":"system","subtype":"status","status":"compacting","compact_output_chars":0}\n'; sleep 1; exit 1"#
                        .to_string(),
                    "fixture".to_string(),
                ],
                pty_env: BTreeMap::new(),
                pty_env_remove: Vec::new(),
                working_directory: Some(worktree.path().to_path_buf()),
                structured_endpoint: None,
            },
        );
        let mut binding = initialize_claude_runtime(&run).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let mut rows = Vec::new();
        let last = loop {
            let batch = super::drain_claude_events(&run, &mut binding.state).unwrap();
            rows.extend(
                batch
                    .chunks
                    .iter()
                    .filter(|chunk| {
                        chunk.kind == crate::terminal::TerminalOutputKind::ContextCompacted
                    })
                    .map(|chunk| {
                        (
                            chunk.merge_key.clone().unwrap(),
                            serde_json::from_slice::<crate::provider::ContextCompaction>(
                                &chunk.bytes,
                            )
                            .unwrap(),
                        )
                    }),
            );
            if batch.terminal_failure.is_some() {
                break batch;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the process should end"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert!(
            last.chunks
                .iter()
                .any(|chunk| chunk.kind == crate::terminal::TerminalOutputKind::ContextCompacted),
            "the batch that reports the failure carries the compaction's settlement"
        );
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(
            rows[0].0,
            "claude:provider-run-compaction-exit:compaction:0"
        );
        assert_eq!(rows[1].0, rows[0].0);
        assert!(matches!(
            rows[0].1,
            crate::provider::ContextCompaction::Running { .. }
        ));
        assert!(matches!(
            rows[1].1,
            crate::provider::ContextCompaction::Failed { .. }
        ));
    }

    #[test]
    fn a_claude_compaction_row_carries_the_summary_the_transcript_holds() {
        let temp = crate::test_temp_dir::TestTempDir::new("claude-compaction-row-summary");
        let project = temp.path().join("projects").join("-repo");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("session-7.jsonl"),
            format!(
                "{}\n",
                json!({"type": "user", "isCompactSummary": true, "uuid": "anchor-1", "message": {"content": "Condensed by Claude."}})
            ),
        )
        .unwrap();
        let (mut state, mut batch) = parser_state();
        state.env.insert(
            "CLAUDE_CONFIG_DIR".into(),
            temp.path().display().to_string(),
        );
        state.session_id = Some("session-7".into());

        apply_claude_message(
            "run-1",
            &mut state,
            json!({"type": "system", "subtype": "compact_boundary", "uuid": "b1",
                "compact_metadata": {"trigger": "auto", "preserved_segment": {"anchor_uuid": "anchor-1"}}}),
            &mut batch,
        );

        let chunk = batch
            .chunks
            .iter()
            .find(|chunk| chunk.kind == crate::terminal::TerminalOutputKind::ContextCompacted)
            .expect("the boundary yields the compaction row");
        assert_eq!(
            serde_json::from_slice::<crate::provider::ContextCompaction>(&chunk.bytes).unwrap(),
            crate::provider::ContextCompaction::Done {
                summary: "Condensed by Claude.".into()
            }
        );
    }

    fn envelope_with(base: &str, turn: &str) -> PromptEnvelope {
        let mut envelope = PromptEnvelope::new(
            "work",
            format!("{base}\n\n{turn}"),
            Vec::new(),
            crate::prompt_assembly::PromptManifest::default(),
        );
        envelope.hidden_base = base.to_string();
        envelope
    }

    /// Row 1274: the running turn's ids stay available for the compaction hook; a steer keeps them.
    #[test]
    fn claude_turn_ids_survive_for_the_compaction_hook() {
        let (mut state, _) = parser_state();
        let file = std::env::temp_dir().join(format!(
            "chariox-turn-ids-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        state.context_file = Some(file.clone());
        let ids = || std::fs::read_to_string(format!("{}.turn-ids", file.display())).unwrap();
        let turn = "<chariox-work-context>work_id `work-1` origin_prompt_id `prompt-1`</chariox-work-context>\nother text\n<chariox-agent-message-origin>use `prompt-1`</chariox-agent-message-origin>";
        write_claude_hidden_context("run-1", &mut state, &envelope_with("BASE", turn)).unwrap();
        assert_eq!(
            ids(),
            "<chariox-work-context>work_id `work-1` origin_prompt_id `prompt-1`</chariox-work-context>\n<chariox-agent-message-origin>use `prompt-1`</chariox-agent-message-origin>"
        );
        let steer = envelope_with(
            "BASE",
            "<chariox-agent-message-origin>use `prompt-1`</chariox-agent-message-origin>",
        )
        .with_steering(true);
        write_claude_hidden_context("run-1", &mut state, &steer).unwrap();
        assert!(
            ids().contains("work_id `work-1`"),
            "a steer erased the turn's work_id"
        );
        write_claude_hidden_context(
            "run-1",
            &mut state,
            &envelope_with(
                "BASE",
                "<chariox-work-context>work_id `work-2`</chariox-work-context>",
            ),
        )
        .unwrap();
        assert_eq!(
            ids(),
            "<chariox-work-context>work_id `work-2`</chariox-work-context>"
        );
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_file(format!("{}.turn-ids", file.display()));
    }

    /// Row 1710: a compaction in the middle of a turn gives the agent its instructions back, in
    /// the version the last steer of the turn brought.
    #[test]
    fn row_1710_the_compaction_hook_gets_the_current_instructions() {
        let (mut state, _) = parser_state();
        let dir = crate::test_support::TestTempDir::new("row-1710-compaction");
        let file = dir.join("context");
        state.context_file = Some(file.clone());
        let kept = || std::fs::read_to_string(format!("{}.turn-ids", file.display())).unwrap();
        let base = |text: &str| {
            format!("BASE\n\n<chariox-agent-instructions>\n{text}\n</chariox-agent-instructions>")
        };
        let turn = "<chariox-work-context>work_id `work-1`</chariox-work-context>";
        write_claude_hidden_context(
            "run-1",
            &mut state,
            &envelope_with(&base("Say Kestrel."), turn),
        )
        .unwrap();
        assert!(kept().contains("work_id `work-1`") && kept().contains("Say Kestrel."));

        let steer = envelope_with(&base("Say Heron."), "steer note").with_steering(true);
        write_claude_hidden_context("run-1", &mut state, &steer).unwrap();
        assert!(kept().contains("work_id `work-1`") && kept().contains("Say Heron."));
        assert!(!kept().contains("Kestrel"));
    }

    /// The prompt hook adds the file to Claude's history on every prompt, so the
    /// run base goes in once and again only when the conversation lost it.
    #[test]
    fn claude_hidden_context_sends_the_run_base_once_per_conversation() {
        let (mut state, mut batch) = parser_state();
        let file = std::env::temp_dir().join(format!(
            "chariox-hidden-context-{}-{}",
            std::process::id(),
            rand::random::<u64>()
        ));
        state.context_file = Some(file.clone());
        let written = || std::fs::read_to_string(&file).unwrap();

        write_claude_hidden_context(
            "run-1",
            &mut state,
            &envelope_with("BASE RULES", "turn one"),
        )
        .unwrap();
        assert_eq!(written(), "BASE RULES\n\nturn one");

        write_claude_hidden_context(
            "run-1",
            &mut state,
            &envelope_with("BASE RULES", "turn two"),
        )
        .unwrap();
        assert_eq!(written(), "turn two");

        apply_claude_message(
            "run-1",
            &mut state,
            json!({"type": "system", "subtype": "compact_boundary"}),
            &mut batch,
        );
        write_claude_hidden_context(
            "run-1",
            &mut state,
            &envelope_with("BASE RULES", "turn three"),
        )
        .unwrap();
        assert_eq!(written(), "BASE RULES\n\nturn three");

        write_claude_hidden_context(
            "run-1",
            &mut state,
            &envelope_with("NEW RULES", "turn four"),
        )
        .unwrap();
        assert_eq!(written(), "NEW RULES\n\nturn four");

        let mut plain = envelope_with("", "no base");
        plain.hidden_system_context = "no base".to_string();
        write_claude_hidden_context("run-1", &mut state, &plain).unwrap();
        write_claude_hidden_context("run-1", &mut state, &plain).unwrap();
        assert_eq!(written(), "no base");
        let _ = std::fs::remove_file(file);
    }

    // SV-05: the kernel hears of a compaction from the stream and from the transcript;
    // both carry one ID, so the compaction starts one recovery epoch.
    #[test]
    fn a_streamed_compaction_carries_its_transcript_record_id() {
        let (mut state, mut batch) = parser_state();
        let record = json!({"type": "system", "subtype": "compact_boundary", "uuid": "c1"});
        apply_claude_message("run-1", &mut state, record.clone(), &mut batch);
        assert_eq!(
            batch.native_compactions,
            vec!["compact_boundary-c1".to_string()]
        );
        assert_eq!(
            crate::app::claude_compaction_turn_id(&record, Some(1)).as_deref(),
            Some("compact_boundary-c1")
        );
    }

    #[test]
    fn claude_tool_search_is_recorded_and_left_to_claude_code() {
        let (mut state, mut batch) = parser_state();

        handle_claude_tool_uses(
            "run-1",
            &mut state,
            &json!({
                "type": "assistant",
                "message": {
                    "content": [{
                        "type": "tool_use",
                        "id": "toolu_search",
                        "name": "ToolSearch",
                        "input": { "query": "select:mcp__chariox__chariox_vault_generate" }
                    }]
                }
            }),
            &mut batch,
        )
        .expect("tool search should be recorded");

        assert!(batch.notices.is_empty());
        assert_eq!(batch.chunks.len(), 1);
        let payload: serde_json::Value =
            serde_json::from_slice(&batch.chunks[0].bytes).expect("tool payload should be JSON");
        assert_eq!(payload["tool"], "ToolSearch");
        assert_eq!(payload["status"], "running");
    }

    #[test]
    fn records_provider_native_claude_tool_use_without_rejecting_it() {
        let (mut state, mut batch) = parser_state();

        handle_claude_tool_uses(
            "run-1",
            &mut state,
            &json!({
                "type": "assistant",
                "message": {
                    "content": [{
                        "type": "tool_use",
                        "id": "toolu_browser",
                        "name": "browser_snapshot",
                        "input": { "random": "value" }
                    }]
                }
            }),
            &mut batch,
        )
        .expect("provider-native tool use should be recorded");

        assert!(batch.notices.is_empty());
        assert_eq!(batch.chunks.len(), 1);
        assert_eq!(batch.chunks[0].kind, TerminalOutputKind::ProviderTool);
        let payload: serde_json::Value =
            serde_json::from_slice(&batch.chunks[0].bytes).expect("tool payload should be JSON");
        assert_eq!(payload["tool"], "browser_snapshot");
        assert_eq!(payload["status"], "running");
        assert_eq!(payload["input"]["random"], "value");
    }

    #[test]
    fn user_content_inlines_small_text_attachment_and_keeps_over_64kb_as_place_only() {
        let small = PromptAttachment::new(
            "artifact://note",
            "text/plain",
            Some("note.txt".to_string()),
        )
        .with_contents_base64(base64::engine::general_purpose::STANDARD.encode("attached marker"));
        let large_body = format!("LARGE_BODY\n{}", "X".repeat(64 * 1024));
        let large = PromptAttachment::new(
            "artifact://large",
            "text/plain",
            Some("large.txt".to_string()),
        )
        .with_contents_base64(base64::engine::general_purpose::STANDARD.encode(&large_body));

        let content = claude_user_content("read this", &[small, large], None);

        assert_eq!(content[0]["text"], "read this");
        let small_text = content[1]["text"]
            .as_str()
            .expect("small text attachment should render");
        assert!(small_text.contains("attached marker"));
        assert!(small_text.contains("note.txt"));
        assert!(small_text.contains("text/plain"));
        assert!(small_text.contains("15 bytes"));
        assert!(small_text.contains("artifact://note"));

        let large_text = content[2]["text"]
            .as_str()
            .expect("large text attachment should render as place reference");
        assert!(!large_text.contains("LARGE_BODY"));
        assert!(large_text.contains("large.txt"));
        assert!(large_text.contains(&large_body.len().to_string()));
    }

    #[test]
    fn user_content_falls_back_to_attachment_reference_for_opaque_data() {
        let attachment = PromptAttachment::new(
            "artifact://archive",
            "application/octet-stream",
            Some("archive.bin".to_string()),
        )
        .with_contents_base64(base64::engine::general_purpose::STANDARD.encode([0, 1, 2]));

        let content = claude_user_content("", &[attachment], None);

        assert_eq!(content.len(), 1);
        assert!(content[0]["text"]
            .as_str()
            .expect("opaque attachment should render as reference")
            .contains("archive.bin"));
    }
}

#[cfg(all(test, unix))]
#[path = "claude_runtime/tests/background_continuation.rs"]
mod background_continuation;

#[cfg(all(test, unix))]
#[path = "claude_runtime/tests/cold_restart.rs"]
mod cold_restart;

#[cfg(all(test, unix))]
#[path = "claude_runtime/tests/stop_then_prompt.rs"]
mod stop_then_prompt;

pub fn drain_stopped_claude_events(
    run: &RuntimeProviderRun,
    state: &mut ClaudeRuntimeState,
) -> Result<ProviderPromptSignalBatch, DaemonError> {
    let mut batch = ProviderPromptSignalBatch::default();
    batch.chunks.append(&mut state.unsent_chunks);
    state.output.release();
    while let Ok(message) = state.output.receiver.recv() {
        match message {
            ClaudeRuntimeMessage::Stdout(value) => {
                handle_claude_tool_uses(run.id(), state, &value, &mut batch)?;
                // The child has exited; feedback cannot be written to it.

                apply_claude_message(run.id(), state, value, &mut batch);
            }
            ClaudeRuntimeMessage::StdoutParseError(error) => {
                batch
                    .internal_notices
                    .push(format!("Claude stdout parse warning: {error}"));
            }
            ClaudeRuntimeMessage::Stderr(line) => {
                batch
                    .internal_notices
                    .push(format!("Claude stderr: {line}"));
            }
        }
    }
    apply_claude_usage_capture(run, state, &mut batch);
    Ok(batch)
}
pub fn take_cancelled_claude_output(
    state: &mut ClaudeRuntimeState,
) -> Vec<ProviderPromptSignalBatch> {
    let mut output = std::mem::take(&mut state.pending_cancelled_output);
    if !state.unsent_chunks.is_empty() {
        output.push(ProviderPromptSignalBatch {
            chunks: std::mem::take(&mut state.unsent_chunks),
            ..Default::default()
        });
    }
    output
}

pub fn drain_retired_claude_output(
    provider_run_id: &str,
    state: &mut ClaudeRuntimeState,
) -> Result<Vec<ProviderPromptSignalBatch>, DaemonError> {
    if state.run_context.id() != provider_run_id {
        return Err(DaemonError::LocalTransport {
            operation: "claude_retired_run_context",
            message: "the retired Claude receiver belongs to a different provider run".to_string(),
        });
    }
    let run = state.run_context.clone();
    let mut output = take_cancelled_claude_output(state);
    output.push(drain_stopped_claude_events(&run, state)?);
    Ok(output)
}
