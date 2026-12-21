use std::collections::{BTreeSet, VecDeque};
use std::sync::mpsc::TryRecvError;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::error::DaemonError;
use crate::prompt_assembly::PromptEnvelope;
use crate::provider::antigravity::antigravity_acp_mcp_servers;
use crate::provider::{
    ProviderAssistantCompletion, ProviderCredentialEnvironment, ProviderNativeInteractionBridge,
    ProviderPromptChunk, ProviderPromptSignalBatch, ProviderResumeState, ProviderSpawnGate,
    RuntimeProviderRun, TurnOutcome, TurnOutcomeKind,
};
use crate::session::unix_epoch_ms;
use crate::terminal::TerminalOutputKind;

use super::events::{
    apply_antigravity_message, reconcile_superseded_active_tools, report_undelivered_steers,
};
use super::process::{spawn_antigravity_child, stop_child, AntigravityRuntimeMessage};
use super::protocol::{
    antigravity_mode_for_execution_mode, build_prompt_blocks, current_config_value,
    normalize_antigravity_model, normalize_antigravity_variant, send_notification, send_request,
    supports_system_prompt_append,
};
use super::state::{
    ActiveAntigravityPromptRetry, AntigravityRunSelection, AntigravityRuntimeBinding,
    AntigravityRuntimeState, AntigravityTurnSegments,
};
use super::steer_hooks::{
    strip_antigravity_steer_hook_args, AntigravitySteerChannel, ANTIGRAVITY_STEER_HOOK_DIR_ENV,
};
use super::watchdog::{
    antigravity_active_tool_stall_timeout, antigravity_idle_settle_grace,
    antigravity_turn_stall_timeout, antigravity_unclaimed_steer_timeout,
    AntigravityTurnStallAction, AntigravityTurnWatchdog,
};

const ANTIGRAVITY_INIT_TIMEOUT: Duration = Duration::from_secs(45);
const ANTIGRAVITY_SESSION_TIMEOUT: Duration = Duration::from_secs(45);
const ANTIGRAVITY_CONFIG_TIMEOUT: Duration = Duration::from_secs(15);
const ANTIGRAVITY_CANCEL_SETTLE_TIMEOUT: Duration = Duration::from_secs(5);
const ANTIGRAVITY_EVENT_DRAIN_MAX_MESSAGES: usize = 256;

#[cfg(test)]
pub(crate) fn initialize_antigravity_runtime(
    run: &RuntimeProviderRun,
) -> Result<AntigravityRuntimeBinding, DaemonError> {
    let credentials = ProviderCredentialEnvironment::default();
    let spawn_gate = ProviderSpawnGate::default();
    initialize_antigravity_runtime_with_credentials(run, &credentials, &spawn_gate)
}

pub(crate) fn initialize_antigravity_runtime_with_credentials(
    run: &RuntimeProviderRun,
    credentials: &ProviderCredentialEnvironment,
    spawn_gate: &ProviderSpawnGate,
) -> Result<AntigravityRuntimeBinding, DaemonError> {
    initialize_antigravity_runtime_inner(
        run,
        credentials,
        spawn_gate,
        !run.metadata_only_discovery(),
    )
}

impl AntigravityRuntimeState {
    /// A fresh utility child for a metadata-only prompt, started through this run's
    /// spawn gate. MP-08 MetadataOnlyDiscovery: it gets none of the run's Project
    /// Environment or Vault values; agy signs in through its profile, which
    /// `set_metadata_only_discovery` keeps.
    pub(crate) fn start_metadata_utility(
        &self,
        run: &RuntimeProviderRun,
    ) -> Result<AntigravityRuntimeBinding, DaemonError> {
        initialize_antigravity_runtime_inner(
            run,
            &ProviderCredentialEnvironment::default(),
            &self.spawn_gate,
            false,
        )
    }
}

fn initialize_antigravity_runtime_inner(
    run: &RuntimeProviderRun,
    credentials: &ProviderCredentialEnvironment,
    spawn_gate: &ProviderSpawnGate,
    attach_steer_channel: bool,
) -> Result<AntigravityRuntimeBinding, DaemonError> {
    let output_notifier = crate::provider::output_ready::ProviderEventNotifier::default();
    let requested_model = normalize_antigravity_model(run.model());
    let requested_variant = normalize_antigravity_variant(run.variant());

    #[cfg(unix)]
    if attach_steer_channel {
        if let Some(handover) = crate::hot_reload::take_antigravity(run.id()) {
            let state = unsafe {
                super::handover::adopt(run, handover, output_notifier, credentials, spawn_gate)
            }
            .map_err(|error| DaemonError::LocalTransport {
                operation: "adopt_antigravity_runtime",
                message: error.to_string(),
            })?;
            let selection = AntigravityRunSelection {
                model: state.active_model.clone().or(requested_model),
                variant: state.active_variant.clone().or(requested_variant),
            };
            return Ok(AntigravityRuntimeBinding { selection, state });
        }
    }

    let program = run
        .pty_program()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_executable_missing",
            message: "Antigravity provider run did not include an executable".to_string(),
        })?
        .to_string();
    let mut args = run.pty_args().to_vec();
    let mut env = run.process_environment();
    let steer_channel = if attach_steer_channel {
        AntigravitySteerChannel::from_env(&env)
    } else {
        env.remove(ANTIGRAVITY_STEER_HOOK_DIR_ENV);
        args = strip_antigravity_steer_hook_args(&args);
        None
    };
    let env_remove = run.pty_env_remove().to_vec();
    let working_directory = run.working_directory().cloned();
    let resource_unit = run.agent_instance_id().unwrap_or(run.id()).to_string();
    let bind_resource_key = attach_steer_channel;

    let (child, stdin, output, domain_run, resources) = spawn_gate.start(|| {
        spawn_antigravity_child(
            run.id(),
            &resource_unit,
            bind_resource_key,
            &program,
            &args,
            &env,
            credentials,
            &env_remove,
            working_directory.as_ref(),
            &output_notifier,
            "initialize_antigravity_runtime",
        )
    })?;

    let mut state = AntigravityRuntimeState {
        resource_unit,
        bind_resource_key,
        program,
        args,
        env,
        provider_credential_env: credentials.clone(),
        spawn_gate: spawn_gate.clone(),
        env_remove,
        working_directory,
        child,
        domain_run: Some(domain_run),
        resources: Some(resources),
        stdin,
        output,
        output_notifier,
        buffered_messages: VecDeque::new(),
        next_request_id: 1,
        supports_system_prompt_append: false,
        session_id: None,
        pending_resume_session_id: run
            .resume_state()
            .antigravity_session_id()
            .map(str::to_string),
        session_system_prompt_hash: None,
        delivered_hidden_base: None,
        pending_hidden_base: None,
        active_model: None,
        active_variant: None,
        active_mode: None,
        last_context_window: None,
        active_prompt_accounting: None,
        active_prompt_model_usage: std::collections::BTreeMap::new(),
        active_execution_mode: run.execution_mode(),
        active_permission_level: run.permission_level(),
        active_prompt_request_id: None,
        active_prompt_retry: None,
        active_tool_ids: BTreeSet::new(),
        turn_emitted_assistant_output: false,
        turn_segments: AntigravityTurnSegments::default(),
        turn_error_banner: None,
        turn_watchdog: AntigravityTurnWatchdog::default(),
        steer_rejected_while_paused_at: None,
        cancel_requested_at: None,
        result_number: 1,
        stdout_closed: false,
        exit_reported: false,
        steer_channel,
        native_approval_origin: None,
        tool_calls: std::collections::BTreeMap::new(),
        adopted_turn: false,
    };

    perform_initialize_handshake(run, &mut state)?;

    Ok(AntigravityRuntimeBinding {
        selection: AntigravityRunSelection {
            model: requested_model,
            variant: requested_variant,
        },
        state,
    })
}

pub(crate) fn submit_antigravity_prompt(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    envelope: &PromptEnvelope,
) -> Result<(), DaemonError> {
    if envelope.steering {
        return submit_antigravity_steer(run, state, envelope);
    }
    if state.adopted_turn {
        state.adopted_turn = false;
        #[cfg(unix)]
        state.output.release();
        state.turn_watchdog.begin(Instant::now());
        state.active_execution_mode = run.execution_mode();
        state.active_permission_level = run.permission_level();
        return Ok(());
    }
    if state.active_prompt_request_id.is_some() {
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_turn_in_flight",
            message: "previous Antigravity ACP turn has not settled yet".to_string(),
        });
    }
    if state.stdout_closed || state.exit_reported || antigravity_child_exited(state) {
        restart_antigravity_child(run, state)?;
    }

    let hidden_base = envelope.hidden_base.trim();
    let hidden_context = envelope.hidden_system_context.trim();
    // Seed session/new and session/resume with only the conversation-stable
    // `hidden_base` (not per-turn changing work-context/origin tags) so Turn 1+
    // share the same system prompt prefix and Turn 2+ never re-send the runtime
    // block inline. Callers that only set `hidden_system_context` fall back to
    // hashing it directly.
    let session_append_context = if !hidden_base.is_empty() {
        hidden_base
    } else {
        hidden_context
    };
    let session_append_hash =
        (!session_append_context.is_empty()).then(|| sha256_hex(session_append_context));

    ensure_antigravity_session_ready(
        run,
        state,
        session_append_context,
        session_append_hash.as_deref(),
        (!hidden_base.is_empty()).then_some(hidden_base),
    )?;
    sync_antigravity_session_config(run, state)?;

    let base_already_delivered =
        !hidden_base.is_empty() && state.delivered_hidden_base.as_deref() == Some(hidden_base);
    let inline_hidden_context: Option<&str> = if hidden_context.is_empty() {
        None
    } else if base_already_delivered {
        let turn_context = envelope.hidden_turn_context();
        (!turn_context.is_empty()).then_some(turn_context)
    } else if hidden_base.is_empty()
        && state.supports_system_prompt_append
        && state.session_system_prompt_hash.as_deref() == session_append_hash.as_deref()
    {
        None
    } else {
        Some(hidden_context)
    };

    let session_id = state
        .session_id
        .clone()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_session_missing",
            message: "Antigravity ACP session was not initialized".to_string(),
        })?;
    let prompt_blocks = build_prompt_blocks(
        &envelope.visible_user_prompt,
        inline_hidden_context,
        &envelope.attachments,
    );

    if let Some(channel) = state.steer_channel.as_mut() {
        channel.begin_turn();
    }
    let request_id = send_request(
        state,
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": prompt_blocks.clone(),
        }),
    )?;
    let pending_hidden_base =
        (!hidden_base.is_empty() && !base_already_delivered).then(|| hidden_base.to_string());
    state.pending_hidden_base = pending_hidden_base.clone();
    state.active_prompt_request_id = Some(request_id);
    state.active_prompt_retry = Some(ActiveAntigravityPromptRetry {
        prompt_blocks,
        session_append_context: session_append_context.to_string(),
        session_append_hash,
        hidden_base: (!hidden_base.is_empty()).then(|| hidden_base.to_string()),
        pending_hidden_base,
    });
    state.active_tool_ids.clear();
    state.active_prompt_accounting = None;
    state.active_prompt_model_usage.clear();
    state.turn_emitted_assistant_output = false;
    state.turn_segments.reset();
    state.turn_error_banner = None;
    state.turn_watchdog.begin(Instant::now());
    state.active_execution_mode = run.execution_mode();
    state.active_permission_level = run.permission_level();
    state.tool_calls.clear();
    Ok(())
}

pub(crate) fn abort_antigravity_turn(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
) -> Result<(), DaemonError> {
    let Some(active_req_id) = state.active_prompt_request_id else {
        return Ok(());
    };
    state.cancel_requested_at = Some(Instant::now());
    if let Some(channel) = state.steer_channel.as_ref() {
        channel.clear_pending();
        channel.clear_continuation_paused();
    }
    let cancel_result = match state.session_id.clone() {
        Some(session_id) => {
            send_notification(state, "session/cancel", json!({ "sessionId": session_id }))
        }
        None => Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_session_cancel",
            message: "Antigravity ACP session id is unavailable for cancellation".to_string(),
        }),
    };
    if let Err(error) = cancel_result {
        // Retire the child immediately when `session/cancel` cannot be delivered so
        // stale chunks from the abandoned turn can never bleed into a follow-up turn.
        retire_antigravity_child(run, state);
        return Err(error);
    }

    // Wait boundedly for ACP's terminal response to the cancelled `session/prompt` request,
    // discarding trailing `session/update` chunks from the cancelled turn so they can never
    // bleed into the next turn's merge key. If ACP does not settle within the budget, retire
    // the child before returning so the next prompt restarts cleanly.
    let deadline = Instant::now() + ANTIGRAVITY_CANCEL_SETTLE_TIMEOUT;
    loop {
        if let Some(pos) = state.buffered_messages.iter().position(|msg| {
            msg.get("id").and_then(Value::as_u64) == Some(active_req_id)
                && msg.get("method").is_none()
        }) {
            state.buffered_messages.remove(pos);
            clear_active_antigravity_turn(state);
            state.result_number = state.result_number.saturating_add(1);
            return Ok(());
        }
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            retire_antigravity_child(run, state);
            return Ok(());
        };
        match state.output.receiver.recv_timeout(remaining) {
            Ok(AntigravityRuntimeMessage::Stdout(value)) => {
                if value.get("id").and_then(Value::as_u64) == Some(active_req_id)
                    && value.get("method").is_none()
                {
                    clear_active_antigravity_turn(state);
                    state.result_number = state.result_number.saturating_add(1);
                    return Ok(());
                }
            }
            Ok(AntigravityRuntimeMessage::StdoutClosed) => {
                retire_antigravity_child(run, state);
                return Ok(());
            }
            Ok(AntigravityRuntimeMessage::StdoutParseError(_))
            | Ok(AntigravityRuntimeMessage::Stderr(_)) => {}
            Err(_) => {
                retire_antigravity_child(run, state);
                return Ok(());
            }
        }
    }
}

pub(crate) fn drain_antigravity_events(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    native_interaction_bridge: Option<&Arc<dyn ProviderNativeInteractionBridge>>,
) -> Result<ProviderPromptSignalBatch, DaemonError> {
    let mut batch = ProviderPromptSignalBatch::default();

    let mut processed = 0usize;
    while processed < ANTIGRAVITY_EVENT_DRAIN_MAX_MESSAGES {
        if let Some(buffered) = state.buffered_messages.pop_front() {
            processed += 1;
            apply_antigravity_message(run, state, buffered, native_interaction_bridge, &mut batch)?;
            continue;
        }
        match state.output.receiver.try_recv() {
            Ok(AntigravityRuntimeMessage::Stdout(value)) => {
                processed += 1;
                apply_antigravity_message(
                    run,
                    state,
                    value,
                    native_interaction_bridge,
                    &mut batch,
                )?;
            }
            Ok(AntigravityRuntimeMessage::StdoutParseError(error)) => {
                processed += 1;
                batch
                    .notices
                    .push(format!("Antigravity stdout parse warning: {error}"));
            }
            Ok(AntigravityRuntimeMessage::StdoutClosed) => {
                processed += 1;
                state.stdout_closed = true;
            }
            Ok(AntigravityRuntimeMessage::Stderr(line)) => {
                processed += 1;
                crate::logging::debug_with_fields(
                    "daemon.provider.antigravity",
                    "Antigravity ACP stderr",
                    json!({ "provider_run_id": run.id(), "line": line }),
                );
            }
            Err(TryRecvError::Empty) => break,
            Err(TryRecvError::Disconnected) => {
                state.stdout_closed = true;
                break;
            }
        }
    }

    if !batch.prompt_completed && !state.exit_reported {
        match state.child.try_wait() {
            Ok(Some(status)) => {
                state.exit_reported = true;
                state.stdout_closed = true;
                let was_cancelling = state.cancel_requested_at.take().is_some();
                if state.active_prompt_request_id.is_some() {
                    clear_active_antigravity_turn(state);
                    state.result_number = state.result_number.saturating_add(1);
                    preserve_antigravity_resume_state(state, &mut batch);
                    batch.prompt_completed = true;
                    if !was_cancelling {
                        crate::logging::warn_with_fields(
                            "daemon.provider.antigravity",
                            "Antigravity ACP process exited before completing the active turn",
                            serde_json::json!({
                                "provider_run_id": run.id(),
                                "exit_status": status.to_string(),
                            }),
                        );
                        let reason = "Antigravity stopped unexpectedly before finishing the reply.";
                        batch.terminal_failure = Some(reason.to_string());
                        batch.turn_outcome = Some(TurnOutcome::new(
                            TurnOutcomeKind::ProviderCrashed,
                            true,
                            reason,
                        ));
                        let unclaimed = state
                            .steer_channel
                            .as_ref()
                            .map(AntigravitySteerChannel::take_unclaimed_steers)
                            .unwrap_or_default();
                        if !unclaimed.is_empty() {
                            report_undelivered_steers(&mut batch, unclaimed.len(), None);
                        }
                    } else if let Some(channel) = state.steer_channel.as_ref() {
                        channel.clear_pending();
                    }
                } else if !status.success() && !was_cancelling {
                    crate::logging::warn_with_fields(
                        "daemon.provider.antigravity",
                        "Antigravity ACP process exited unexpectedly while idle",
                        serde_json::json!({
                            "provider_run_id": run.id(),
                            "exit_status": status.to_string(),
                        }),
                    );
                    batch.terminal_failure = Some("Antigravity stopped unexpectedly.".to_string());
                }
            }
            Ok(None) => {}
            Err(error) => {
                state.exit_reported = true;
                state.stdout_closed = true;
                let had_active = state.active_prompt_request_id.is_some();
                clear_active_antigravity_turn(state);
                crate::logging::warn_with_fields(
                    "daemon.provider.antigravity",
                    "failed to poll Antigravity ACP process",
                    serde_json::json!({
                        "provider_run_id": run.id(),
                        "error": error.to_string(),
                    }),
                );
                let reason = "Antigravity stopped unexpectedly.";
                batch.terminal_failure = Some(reason.to_string());
                if had_active {
                    state.result_number = state.result_number.saturating_add(1);
                    preserve_antigravity_resume_state(state, &mut batch);
                    batch.turn_outcome = Some(TurnOutcome::new(
                        TurnOutcomeKind::ProviderCrashed,
                        true,
                        reason,
                    ));
                    batch.prompt_completed = true;
                }
            }
        }
    }

    if !batch.prompt_completed && state.stdout_closed && state.active_prompt_request_id.is_some() {
        let was_cancelling = state.cancel_requested_at.is_some();
        if !was_cancelling {
            let unclaimed = state
                .steer_channel
                .as_ref()
                .map(AntigravitySteerChannel::take_unclaimed_steers)
                .unwrap_or_default();
            crate::logging::warn_with_fields(
                "daemon.provider.antigravity",
                "Antigravity ACP closed its output stream before completing the active turn",
                serde_json::json!({ "provider_run_id": run.id() }),
            );
            let reason =
                "Antigravity stopped responding before finishing the reply, so this request was stopped."
                    .to_string();
            settle_stalled_antigravity_turn(run, state, &mut batch, reason, unclaimed.len());
        } else {
            preserve_antigravity_resume_state(state, &mut batch);
            retire_antigravity_child(run, state);
            state.result_number = state.result_number.saturating_add(1);
            batch.prompt_completed = true;
        }
    }

    if !batch.prompt_completed {
        if let Some(cancel_at) = state.cancel_requested_at {
            if cancel_at.elapsed() >= ANTIGRAVITY_CANCEL_SETTLE_TIMEOUT {
                // Bounded fallback: retire the unresponsive child before admitting a follow-up turn
                // so delayed chunks from the cancelled turn cannot corrupt the next turn.
                preserve_antigravity_resume_state(state, &mut batch);
                retire_antigravity_child(run, state);
                state.result_number = state.result_number.saturating_add(1);
                batch.prompt_completed = true;
            }
        } else if state.active_prompt_request_id.is_some() {
            apply_antigravity_turn_stall_policy(run, state, &mut batch);
        }
    }

    Ok(batch)
}

pub(crate) fn run_antigravity_utility_prompt(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    envelope: &PromptEnvelope,
    timeout: Duration,
) -> Result<String, DaemonError> {
    submit_antigravity_prompt(run, state, envelope)?;
    let deadline = Instant::now() + timeout;
    let mut output = String::new();
    while Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
        let batch = drain_antigravity_events(run, state, None)?;
        for chunk in batch.chunks {
            if chunk.kind == TerminalOutputKind::ProviderOutput {
                output.push_str(&String::from_utf8_lossy(&chunk.bytes));
            }
        }
        if let Some(error) = batch.terminal_failure {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "antigravity_utility_failed",
                message: error,
            });
        }
        if batch.prompt_completed {
            let trimmed = output.trim().to_string();
            if trimmed.is_empty() {
                return Err(DaemonError::ProviderProtocol {
                    provider_run_id: run.id().to_string(),
                    operation: "antigravity_utility_empty_output",
                    message: "Antigravity utility returned no assistant text".to_string(),
                });
            }
            return Ok(trimmed);
        }
    }
    Err(DaemonError::ProviderProtocol {
        provider_run_id: run.id().to_string(),
        operation: "antigravity_utility_timeout",
        message: format!(
            "Antigravity utility did not complete within {} ms",
            timeout.as_millis()
        ),
    })
}

fn perform_initialize_handshake(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
) -> Result<(), DaemonError> {
    let request_id = send_request(
        state,
        "initialize",
        json!({
            "protocolVersion": 1,
            "clientInfo": {
                "name": "chariox",
                "title": "Chariox",
                "version": env!("CARGO_PKG_VERSION"),
            },
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false,
            },
        }),
    )?;
    let response = wait_for_response(
        run.id(),
        state,
        request_id,
        ANTIGRAVITY_INIT_TIMEOUT,
        "antigravity_initialize",
    )?;
    if let Some(error) = response.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Antigravity ACP initialize failed");
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_initialize",
            message: message.to_string(),
        });
    }
    let result = response.get("result").unwrap_or(&Value::Null);
    state.supports_system_prompt_append = supports_system_prompt_append(result);
    Ok(())
}

fn ensure_antigravity_session_ready(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    hidden_context: &str,
    hidden_hash: Option<&str>,
    session_append_base: Option<&str>,
) -> Result<(), DaemonError> {
    if let Some(session_id) = state.session_id.as_deref() {
        if let Some(required) = run.resume_state().required_native_session() {
            required
                .confirm_session(session_id)
                .map_err(crate::provider::NativeCheckpointFailure::into_daemon_error)?;
        }
        return Ok(());
    }

    if let Some(required) = run.resume_state().required_native_session() {
        if state.pending_resume_session_id.as_deref() != Some(required.session_id.as_str()) {
            return Err(
                crate::provider::NativeCheckpointFailure::MissingSession.into_daemon_error()
            );
        }
    }

    let cwd = state
        .working_directory
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| std::env::temp_dir().display().to_string());
    let mcp_servers = antigravity_acp_mcp_servers(run)?;
    let meta = if state.supports_system_prompt_append && !hidden_context.is_empty() {
        Some(json!({
            "antigravity": {
                "systemPrompt": {
                    "append": hidden_context,
                }
            }
        }))
    } else {
        None
    };

    if let Some(resume_id) = state.pending_resume_session_id.clone() {
        let mut params = json!({
            "sessionId": resume_id,
            "cwd": cwd,
            "mcpServers": mcp_servers,
        });
        if let Some(meta) = meta.as_ref() {
            params["_meta"] = meta.clone();
        }
        let req_id = send_request(state, "session/resume", params)
            .map_err(|error| map_antigravity_resume_error(run, error))?;
        let response = wait_for_response(
            run.id(),
            state,
            req_id,
            ANTIGRAVITY_SESSION_TIMEOUT,
            "antigravity_session_resume",
        )
        .map_err(|error| map_antigravity_resume_error(run, error))?;
        if let Some(error) = response.get("error") {
            let code = error.get("code").and_then(Value::as_i64);
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Antigravity ACP session/resume failed");
            if run.resume_state().required_native_session().is_some() {
                return Err(
                    crate::provider::NativeCheckpointFailure::ResumeFailed.into_daemon_error()
                );
            }
            let operation = if is_antigravity_session_missing_error(code, message) {
                "antigravity_session_not_found"
            } else {
                "antigravity_session_resume"
            };
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation,
                message: format!("failed to resume Antigravity session `{resume_id}`: {message}"),
            });
        }
        apply_session_setup_result(
            state,
            response.get("result").unwrap_or(&Value::Null),
            hidden_hash,
            session_append_base,
        );
        let Some(resumed_session_id) = state.session_id.as_deref() else {
            return Err(map_antigravity_resume_error(
                run,
                DaemonError::ProviderProtocol {
                    provider_run_id: run.id().to_string(),
                    operation: "antigravity_session_resume",
                    message: format!(
                        "Antigravity ACP session/resume for `{resume_id}` returned no sessionId"
                    ),
                },
            ));
        };
        if let Some(required) = run.resume_state().required_native_session() {
            if let Err(failure) = required.confirm_session(resumed_session_id) {
                state.session_id = None;
                state.session_system_prompt_hash = None;
                state.delivered_hidden_base = None;
                state.pending_hidden_base = None;
                return Err(failure.into_daemon_error());
            }
        }
        state.pending_resume_session_id = None;
        return Ok(());
    }

    let mut params = json!({
        "cwd": cwd,
        "mcpServers": mcp_servers,
    });
    if let Some(meta) = meta {
        params["_meta"] = meta;
    }
    let req_id = send_request(state, "session/new", params)?;
    let response = wait_for_response(
        run.id(),
        state,
        req_id,
        ANTIGRAVITY_SESSION_TIMEOUT,
        "antigravity_session_new",
    )?;
    if let Some(error) = response.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Antigravity ACP session/new failed");
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_session_new",
            message: message.to_string(),
        });
    }
    apply_session_setup_result(
        state,
        response.get("result").unwrap_or(&Value::Null),
        hidden_hash,
        session_append_base,
    );
    Ok(())
}

fn map_antigravity_resume_error(run: &RuntimeProviderRun, error: DaemonError) -> DaemonError {
    if run.resume_state().required_native_session().is_some() {
        match error {
            DaemonError::NativeProviderCheckpoint { .. } => error,
            _ => crate::provider::NativeCheckpointFailure::ResumeFailed.into_daemon_error(),
        }
    } else {
        error
    }
}

fn is_antigravity_session_missing_error(code: Option<i64>, message: &str) -> bool {
    if code == Some(-32002) {
        return true;
    }
    let lower = message.to_ascii_lowercase();
    lower.contains("not found")
        || lower.contains("does not exist")
        || lower.contains("unknown session")
        || lower.contains("no such session")
        || lower.contains("session missing")
}

fn apply_session_setup_result(
    state: &mut AntigravityRuntimeState,
    result: &Value,
    hidden_hash: Option<&str>,
    session_append_base: Option<&str>,
) {
    state.session_id = result
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    if state.session_id.is_some() && state.supports_system_prompt_append {
        state.session_system_prompt_hash = hidden_hash.map(str::to_string);
        state.delivered_hidden_base = session_append_base.map(str::to_string);
    } else {
        state.session_system_prompt_hash = None;
        state.delivered_hidden_base = None;
    }
    state.pending_hidden_base = None;
    let config_options = result
        .get("configOptions")
        .and_then(Value::as_array)
        .map(Vec::as_slice);
    state.active_model = current_config_value(config_options, "model");
    state.active_variant = current_config_value(config_options, "thought_level");
    state.active_mode = current_config_value(config_options, "mode");
}

fn sync_antigravity_session_config(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
) -> Result<(), DaemonError> {
    let Some(session_id) = state.session_id.clone() else {
        return Ok(());
    };

    let desired_model = normalize_antigravity_model(run.model());
    let desired_variant = normalize_antigravity_variant(run.variant());
    let desired_mode = antigravity_mode_for_execution_mode(run.execution_mode());

    if let Some(desired_model) = desired_model.as_deref() {
        if state.active_model.as_deref() != Some(desired_model) {
            let confirmed =
                set_config_option(run.id(), state, &session_id, "model", desired_model)?;
            let effective = confirmed.ok_or_else(|| DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "antigravity_set_config_option",
                message: format!(
                    "Antigravity ACP response omitted confirmation for requested model `{desired_model}`"
                ),
            })?;
            if effective != desired_model {
                return Err(DaemonError::ProviderProtocol {
                    provider_run_id: run.id().to_string(),
                    operation: "antigravity_set_config_option",
                    message: format!(
                        "Antigravity ACP did not apply requested model `{desired_model}` (confirmed `{effective}`)"
                    ),
                });
            }
            state.active_model = Some(effective);
        }
    }

    if let Some(desired_variant) = desired_variant.as_deref() {
        if state.active_variant.as_deref() != Some(desired_variant) {
            let confirmed = set_config_option(
                run.id(),
                state,
                &session_id,
                "thought_level",
                desired_variant,
            )?;
            let effective = confirmed.ok_or_else(|| DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "antigravity_set_config_option",
                message: format!(
                    "Antigravity ACP response omitted confirmation for requested reasoning effort `{desired_variant}`"
                ),
            })?;
            if effective != desired_variant {
                return Err(DaemonError::ProviderProtocol {
                    provider_run_id: run.id().to_string(),
                    operation: "antigravity_set_config_option",
                    message: format!(
                        "Antigravity ACP did not apply requested reasoning effort `{desired_variant}` (confirmed `{effective}`)"
                    ),
                });
            }
            state.active_variant = Some(effective);
        }
    }

    if state.active_mode.as_deref() != Some(desired_mode) {
        let confirmed = set_config_option(run.id(), state, &session_id, "mode", desired_mode)?;
        let effective = confirmed.ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_set_config_option",
            message: format!(
                "Antigravity ACP response omitted confirmation for requested mode `{desired_mode}`"
            ),
        })?;
        if effective != desired_mode {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "antigravity_set_config_option",
                message: format!(
                    "Antigravity ACP did not confirm requested mode `{desired_mode}` (confirmed `{effective}`)"
                ),
            });
        }
        state.active_mode = Some(effective);
    }

    if let Some(desired_model) = desired_model.as_deref() {
        if state.active_model.as_deref() != Some(desired_model) {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "antigravity_set_config_option",
                message: format!(
                    "Antigravity ACP final session state did not retain requested model `{desired_model}` (confirmed `{}`)",
                    state.active_model.as_deref().unwrap_or("<missing>")
                ),
            });
        }
    }
    if let Some(desired_variant) = desired_variant.as_deref() {
        if state.active_variant.as_deref() != Some(desired_variant) {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "antigravity_set_config_option",
                message: format!(
                    "Antigravity ACP final session state did not retain requested reasoning effort `{desired_variant}` (confirmed `{}`)",
                    state.active_variant.as_deref().unwrap_or("<missing>")
                ),
            });
        }
    }
    if state.active_mode.as_deref() != Some(desired_mode) {
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_set_config_option",
            message: format!(
                "Antigravity ACP final session state did not retain requested mode `{desired_mode}` (confirmed `{}`)",
                state.active_mode.as_deref().unwrap_or("<missing>")
            ),
        });
    }

    Ok(())
}

fn set_config_option(
    provider_run_id: &str,
    state: &mut AntigravityRuntimeState,
    session_id: &str,
    config_id: &str,
    value: &str,
) -> Result<Option<String>, DaemonError> {
    let req_id = send_request(
        state,
        "session/set_config_option",
        json!({
            "sessionId": session_id,
            "configId": config_id,
            "value": value,
        }),
    )?;
    let response = wait_for_response(
        provider_run_id,
        state,
        req_id,
        ANTIGRAVITY_CONFIG_TIMEOUT,
        "antigravity_set_config_option",
    )?;
    if let Some(error) = response.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("Antigravity ACP set_config_option failed");
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: provider_run_id.to_string(),
            operation: "antigravity_set_config_option",
            message: format!("failed to set `{config_id}` to `{value}`: {message}"),
        });
    }
    let options = response
        .get("result")
        .and_then(|result| result.get("configOptions"))
        .and_then(Value::as_array)
        .map(Vec::as_slice);
    state.active_model = current_config_value(options, "model");
    state.active_variant = current_config_value(options, "thought_level");
    state.active_mode = current_config_value(options, "mode");
    Ok(current_config_value(options, config_id))
}

fn wait_for_response(
    provider_run_id: &str,
    state: &mut AntigravityRuntimeState,
    expected_id: u64,
    timeout: Duration,
    operation: &'static str,
) -> Result<Value, DaemonError> {
    let deadline = Instant::now() + timeout;
    loop {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: provider_run_id.to_string(),
                operation,
                message: format!(
                    "timed out waiting for Antigravity ACP response to request {expected_id}"
                ),
            });
        };
        match state.output.receiver.recv_timeout(remaining) {
            Ok(AntigravityRuntimeMessage::Stdout(value)) => {
                if value.get("id").and_then(Value::as_u64) == Some(expected_id)
                    && value.get("method").is_none()
                {
                    return Ok(value);
                }
                state.buffered_messages.push_back(value);
            }
            Ok(AntigravityRuntimeMessage::StdoutClosed) => {
                state.stdout_closed = true;
                return Err(DaemonError::ProviderProtocol {
                    provider_run_id: provider_run_id.to_string(),
                    operation,
                    message: format!(
                        "Antigravity ACP closed stdout while waiting for request {expected_id}"
                    ),
                });
            }
            Ok(AntigravityRuntimeMessage::StdoutParseError(_))
            | Ok(AntigravityRuntimeMessage::Stderr(_)) => {}
            Err(_) => {
                return Err(DaemonError::ProviderProtocol {
                    provider_run_id: provider_run_id.to_string(),
                    operation,
                    message: format!(
                        "Antigravity ACP process ended while waiting for request {expected_id}"
                    ),
                });
            }
        }
    }
}

pub(super) fn apply_antigravity_turn_stall_policy(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
) {
    if state.active_prompt_request_id.is_none() || state.cancel_requested_at.is_some() {
        return;
    }
    if crate::provider::claude_runtime::claude_runtime_tool_wait_pending(run.id()) {
        // Antigravity emits nothing while it waits on a Chariox runtime MCP tool call
        // (including owner popups and event yields); that is not a turn stall.
        state.turn_watchdog.record_runtime_message(Instant::now());
        return;
    }
    // A final idle `Stop` (`fullyIdle: true`, `continuationActive !== true`) proves
    // Antigravity has nothing running. If ACP still withholds the JSON-RPC `session/prompt`
    // response beyond the idle-settle grace, settle the turn immediately (even if a tool
    // terminal update was missed) so queued prompts can continue.
    if let Some(idle_age) = state
        .steer_channel
        .as_ref()
        .and_then(AntigravitySteerChannel::stop_allowed_age)
    {
        if idle_age >= antigravity_idle_settle_grace() {
            settle_idle_stopped_antigravity_turn(run, state, batch, idle_age);
            return;
        }
    }
    // Non-final Stop (`continuation-paused`) proves model generation ended (`NO_TOOL_CALL`) and
    // only an internal Antigravity background task/timer keeps `session/prompt` open. Reconcile
    // any still-open active tools even when the model emitted zero text before stopping.
    let continuation_paused_age = state
        .steer_channel
        .as_ref()
        .and_then(AntigravitySteerChannel::continuation_paused_age);
    if let Some(paused_age) = continuation_paused_age {
        reconcile_superseded_active_tools(state, batch);
        if settle_paused_continuation_with_unclaimed_steers(run, state, batch, paused_age) {
            return;
        }
    }
    // A reported native tool owns work while it runs silently, up to the hard active-tool silence
    // ceiling so a synchronously hung command or dropped terminal `tool_call_update` can never
    // wedge the turn in limbo forever.
    if !state.active_tool_ids.is_empty() {
        let tool_timeout = antigravity_active_tool_stall_timeout();
        if state.turn_watchdog.action(Instant::now(), tool_timeout)
            != AntigravityTurnStallAction::Wait
        {
            let unclaimed = state
                .steer_channel
                .as_ref()
                .map(AntigravitySteerChannel::take_unclaimed_steers)
                .unwrap_or_default();
            let reason = format!(
                "Antigravity native tool emitted no runtime events for {} s without completing; the turn was settled so queued messages can continue",
                tool_timeout.as_secs().max(1)
            );
            settle_stalled_antigravity_turn(run, state, batch, reason, unclaimed.len());
        }
        return;
    }
    let stall_timeout = antigravity_turn_stall_timeout();
    match state.turn_watchdog.action(Instant::now(), stall_timeout) {
        AntigravityTurnStallAction::Wait => {}
        AntigravityTurnStallAction::Restart if state.active_prompt_retry.is_some() => {
            if let Err(error) = retry_stalled_antigravity_turn(run, state, batch) {
                let unclaimed = state
                    .steer_channel
                    .as_ref()
                    .map(AntigravitySteerChannel::take_unclaimed_steers)
                    .unwrap_or_default();
                crate::logging::warn_with_fields(
                    "daemon.provider.antigravity",
                    "Antigravity stopped responding before acknowledging the turn and its bounded restart failed",
                    serde_json::json!({
                        "provider_run_id": run.id(),
                        "error": error.to_string(),
                    }),
                );
                let reason =
                    "Antigravity stopped responding and could not be restarted, so this request was stopped."
                        .to_string();
                settle_stalled_antigravity_turn(run, state, batch, reason, unclaimed.len());
            }
        }
        AntigravityTurnStallAction::Restart | AntigravityTurnStallAction::Fail => {
            let unclaimed = state
                .steer_channel
                .as_ref()
                .map(AntigravitySteerChannel::take_unclaimed_steers)
                .unwrap_or_default();
            crate::logging::warn_with_fields(
                "daemon.provider.antigravity",
                "Antigravity stopped emitting runtime events without completing the active turn",
                serde_json::json!({
                    "provider_run_id": run.id(),
                    "stall_timeout_secs": stall_timeout.as_secs().max(1),
                }),
            );
            let reason = "Antigravity stopped responding, so this request was stopped.".to_string();
            settle_stalled_antigravity_turn(run, state, batch, reason, unclaimed.len());
        }
    }
}

fn retry_stalled_antigravity_turn(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
) -> Result<(), DaemonError> {
    let retry = state
        .active_prompt_retry
        .clone()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_stalled_turn_retry",
            message: "active Antigravity turn did not retain its prompt blocks".to_string(),
        })?;
    restart_antigravity_child(run, state)?;
    ensure_antigravity_session_ready(
        run,
        state,
        &retry.session_append_context,
        retry.session_append_hash.as_deref(),
        retry.hidden_base.as_deref(),
    )?;
    sync_antigravity_session_config(run, state)?;
    let session_id = state
        .session_id
        .clone()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_stalled_turn_retry",
            message: "Antigravity ACP session was unavailable after restart".to_string(),
        })?;
    let request_id = send_request(
        state,
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": retry.prompt_blocks.clone(),
        }),
    )?;
    if state.delivered_hidden_base.as_deref() != retry.hidden_base.as_deref() {
        state.pending_hidden_base = retry.pending_hidden_base.clone();
    }
    state.active_prompt_request_id = Some(request_id);
    state.active_prompt_retry = Some(retry);
    state.active_tool_ids.clear();
    state.turn_emitted_assistant_output = false;
    state.turn_segments.reset();
    state.turn_error_banner = None;
    state.turn_watchdog.record_restart(Instant::now());
    batch.chunks.push(ProviderPromptChunk {
        kind: TerminalOutputKind::ProviderStatus,
        merge_key: Some(crate::provider::PROVIDER_CONNECTION_RETRY_MERGE_KEY.to_string()),
        bytes: crate::provider::provider_retry_status("Antigravity", Some("not responding"))
            .into_bytes(),
    });
    Ok(())
}

fn settle_idle_stopped_antigravity_turn(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
    idle_age: Duration,
) {
    let unclaimed = state
        .steer_channel
        .as_ref()
        .map(AntigravitySteerChannel::take_unclaimed_steers)
        .unwrap_or_default();
    let error_banner = state.turn_error_banner.take();
    if let Some(banner) = error_banner {
        let message_id = state
            .session_id
            .as_ref()
            .map(|session_id| format!("antigravity:{session_id}:{}", state.result_number))
            .unwrap_or_else(|| format!("antigravity:result:{}", state.result_number));
        preserve_antigravity_resume_state(state, batch);
        retire_antigravity_child(run, state);
        state.result_number = state.result_number.saturating_add(1);
        batch.explicit_provider_error = true;
        batch.terminal_failure = Some(match batch.terminal_failure.take() {
            Some(existing) => format!("{banner}; {existing}"),
            None => banner,
        });
        if !unclaimed.is_empty() {
            report_undelivered_steers(batch, unclaimed.len(), None);
        }
        batch.completions.push(ProviderAssistantCompletion {
            message_id,
            completed_at_ms: unix_epoch_ms(),
        });
        batch.prompt_completed = true;
        return;
    }
    if state.turn_emitted_assistant_output && unclaimed.is_empty() {
        let message_id = state
            .session_id
            .as_ref()
            .map(|session_id| format!("antigravity:{session_id}:{}", state.result_number))
            .unwrap_or_else(|| format!("antigravity:result:{}", state.result_number));
        preserve_antigravity_resume_state(state, batch);
        retire_antigravity_child(run, state);
        state.result_number = state.result_number.saturating_add(1);
        batch.completions.push(ProviderAssistantCompletion {
            message_id,
            completed_at_ms: unix_epoch_ms(),
        });
        batch.prompt_completed = true;
        return;
    }
    crate::logging::warn_with_fields(
        "daemon.provider.antigravity",
        "Antigravity finished its turn idle after final Stop without completing the active turn",
        serde_json::json!({
            "provider_run_id": run.id(),
            "idle_age_secs": idle_age.as_secs_f64(),
            "emitted_assistant_output": state.turn_emitted_assistant_output,
            "unclaimed_steers": unclaimed.len(),
        }),
    );
    let reason = if state.turn_emitted_assistant_output {
        "Antigravity stopped before finishing the reply, so this request was stopped.".to_string()
    } else {
        "Antigravity finished without sending a reply, so this request was stopped.".to_string()
    };
    settle_stalled_antigravity_turn(run, state, batch, reason, unclaimed.len());
}

/// While paused on a background continuation (`Stop` with `fullyIdle: false` /
/// `continuationActive: true`), `PreInvocation`/`PostInvocation`/`Stop` hooks do not fire, so a
/// steering message cannot be claimed. Once pause age, silence, and either a waiting rejected
/// steer or an unclaimed `pending/*.json` steer all pass `antigravity_unclaimed_steer_timeout()`,
/// settle the stalled turn so the hung background task is retired and queued messages proceed.
fn settle_paused_continuation_with_unclaimed_steers(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
    paused_age: Duration,
) -> bool {
    let steer_timeout = antigravity_unclaimed_steer_timeout();
    let pending_steer_age = state
        .steer_channel
        .as_ref()
        .and_then(AntigravitySteerChannel::oldest_pending_steer_age);
    let rejected_steer_age = state.steer_rejected_while_paused_at.map(|at| at.elapsed());
    let waiting_steer_age = match (pending_steer_age, rejected_steer_age) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    let Some(steer_age) = waiting_steer_age else {
        return false;
    };
    if steer_age < steer_timeout
        || paused_age < steer_timeout
        || !state
            .turn_watchdog
            .silent_for(Instant::now())
            .is_some_and(|silent| silent >= steer_timeout)
    {
        return false;
    }
    let unclaimed = state
        .steer_channel
        .as_ref()
        .map(AntigravitySteerChannel::take_unclaimed_steers)
        .unwrap_or_default();
    if unclaimed.is_empty() && rejected_steer_age.is_none_or(|age| age < steer_timeout) {
        // A waking hook claimed the pending steer between our age check and drain; do not retire.
        return false;
    }
    let reason = if unclaimed.is_empty() {
        format!(
            "Antigravity remained paused on a background continuation for {:.1} s while a steering message waited for delivery; the turn was settled so queued messages can continue",
            paused_age.as_secs_f64(),
        )
    } else {
        format!(
            "Antigravity remained paused on a background continuation for {:.1} s with {} unclaimed steering message(s); the turn was settled so queued messages can continue",
            paused_age.as_secs_f64(),
            unclaimed.len(),
        )
    };
    settle_stalled_antigravity_turn(run, state, batch, reason, unclaimed.len());
    true
}

fn settle_stalled_antigravity_turn(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
    reason: String,
    unclaimed_steers: usize,
) {
    preserve_antigravity_resume_state(state, batch);
    retire_antigravity_child(run, state);
    state.result_number = state.result_number.saturating_add(1);
    batch.terminal_failure = Some(reason.clone());
    batch.turn_outcome = Some(TurnOutcome::new(
        TurnOutcomeKind::StreamEnded,
        true,
        &reason,
    ));
    if unclaimed_steers > 0 {
        report_undelivered_steers(batch, unclaimed_steers, None);
    }
    batch.prompt_completed = true;
}

fn preserve_antigravity_resume_state(
    state: &AntigravityRuntimeState,
    batch: &mut ProviderPromptSignalBatch,
) {
    if let Some(session_id) = state
        .session_id
        .as_ref()
        .or(state.pending_resume_session_id.as_ref())
    {
        batch.resolved_resume_state = Some(ProviderResumeState::from_antigravity_session_id(
            session_id.clone(),
        ));
    }
}

fn clear_active_antigravity_turn(state: &mut AntigravityRuntimeState) {
    state.active_prompt_request_id = None;
    state.active_prompt_retry = None;
    state.pending_hidden_base = None;
    state.active_tool_ids.clear();
    state.active_prompt_accounting = None;
    state.active_prompt_model_usage.clear();
    state.turn_emitted_assistant_output = false;
    state.turn_segments.reset();
    state.turn_error_banner = None;
    state.cancel_requested_at = None;
    state.steer_rejected_while_paused_at = None;
    state.tool_calls.clear();
    state.turn_watchdog.settle();
}

fn antigravity_child_exited(state: &mut AntigravityRuntimeState) -> bool {
    matches!(state.child.try_wait(), Ok(Some(_)))
}

fn release_antigravity_resources_for_restart(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
) {
    if let (Some(mut resources), Some(agent_id)) = (state.resources.take(), run.agent_instance_id())
    {
        resources.release(
            run.session_id(),
            crate::runtime::process_resources::SessionProcessOwner::Agent(agent_id.to_string()),
            None,
        );
    }
}

fn retire_antigravity_child(run: &RuntimeProviderRun, state: &mut AntigravityRuntimeState) {
    if let Some(channel) = state.steer_channel.as_ref() {
        channel.clear_pending();
        channel.clear_stop_allowed();
        channel.clear_continuation_paused();
    }
    release_antigravity_resources_for_restart(run, state);
    let domain_run = state.domain_run.take();
    stop_child(&mut state.child, domain_run.as_ref(), false);
    clear_active_antigravity_turn(state);
    state.stdout_closed = true;
    state.exit_reported = true;
}

fn submit_antigravity_steer(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    envelope: &PromptEnvelope,
) -> Result<(), DaemonError> {
    while let Ok(message) = state.output.receiver.try_recv() {
        match message {
            AntigravityRuntimeMessage::Stdout(value) => {
                state.buffered_messages.push_back(value);
            }
            AntigravityRuntimeMessage::StdoutClosed => {
                state.stdout_closed = true;
            }
            AntigravityRuntimeMessage::StdoutParseError(_)
            | AntigravityRuntimeMessage::Stderr(_) => {}
        }
    }

    let Some(active_req_id) = state.active_prompt_request_id else {
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_steer",
            message: "active Antigravity turn settled before steering delivery".to_string(),
        }
        .steer_not_submitted(true));
    };
    if state.cancel_requested_at.is_some() || state.stdout_closed || antigravity_child_exited(state)
    {
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_steer",
            message: "active Antigravity turn is stopping before steering delivery".to_string(),
        }
        .steer_not_submitted(true));
    }
    let already_settled = state.buffered_messages.iter().any(|msg| {
        msg.get("id").and_then(Value::as_u64) == Some(active_req_id) && msg.get("method").is_none()
    });
    if already_settled {
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_steer",
            message: "active Antigravity turn settled before steering delivery".to_string(),
        }
        .steer_not_submitted(true));
    }

    let Some(channel) = state.steer_channel.as_mut() else {
        return Err(DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_steer",
            message:
                "Antigravity steering hooks are not configured for this run; wait for the active turn to settle"
                    .to_string(),
        }
        .steer_not_submitted(true));
    };

    let result = channel.enqueue_steer(run.id(), envelope);
    if result.is_err() && channel.continuation_paused_age().is_some() {
        state
            .steer_rejected_while_paused_at
            .get_or_insert_with(Instant::now);
    }
    result
}

fn restart_antigravity_child(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
) -> Result<(), DaemonError> {
    if let Some(previous_session_id) = state.session_id.take() {
        state.pending_resume_session_id = Some(previous_session_id);
    }
    state.active_model = None;
    state.active_variant = None;
    state.active_mode = None;
    state.session_system_prompt_hash = None;
    state.delivered_hidden_base = None;
    state.pending_hidden_base = None;
    release_antigravity_resources_for_restart(run, state);
    let previous_domain_run = state.domain_run.take();
    stop_child(&mut state.child, previous_domain_run.as_ref(), false);
    let spawn_gate = state.spawn_gate.clone();
    let (child, stdin, output, domain_run, resources) = spawn_gate.start(|| {
        spawn_antigravity_child(
            run.id(),
            &state.resource_unit,
            state.bind_resource_key,
            &state.program,
            &state.args,
            &state.env,
            &state.provider_credential_env,
            &state.env_remove,
            state.working_directory.as_ref(),
            &state.output_notifier,
            "restart_antigravity_child",
        )
    })?;
    state.child = child;
    state.domain_run = Some(domain_run);
    state.resources = Some(resources);
    state.stdin = stdin;
    state.output = output;
    state.adopted_turn = false;
    state.buffered_messages.clear();
    state.active_prompt_request_id = None;
    state.active_prompt_retry = None;
    state.active_tool_ids.clear();
    state.turn_emitted_assistant_output = false;
    state.turn_segments.reset();
    state.turn_error_banner = None;
    state.cancel_requested_at = None;
    state.steer_rejected_while_paused_at = None;
    state.stdout_closed = false;
    state.tool_calls.clear();
    state.exit_reported = false;
    perform_initialize_handshake(run, state)
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    format!("{:x}", hasher.finalize())
}
