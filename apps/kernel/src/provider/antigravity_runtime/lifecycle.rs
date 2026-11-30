use std::collections::VecDeque;
use std::sync::mpsc::TryRecvError;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::error::DaemonError;
use crate::prompt_assembly::PromptEnvelope;
use crate::provider::antigravity::antigravity_acp_mcp_servers;
use crate::provider::{
    ProviderNativeInteractionBridge, ProviderPromptSignalBatch, RuntimeProviderRun,
};
use crate::terminal::TerminalOutputKind;

use super::events::apply_antigravity_message;
use super::process::{spawn_antigravity_child, stop_child, AntigravityRuntimeMessage};
use super::protocol::{
    antigravity_mode_for_execution_mode, build_prompt_blocks, current_config_value,
    normalize_antigravity_model, normalize_antigravity_variant, send_notification, send_request,
    supports_system_prompt_append,
};
use super::state::{AntigravityRunSelection, AntigravityRuntimeBinding, AntigravityRuntimeState};

const ANTIGRAVITY_INIT_TIMEOUT: Duration = Duration::from_secs(45);
const ANTIGRAVITY_SESSION_TIMEOUT: Duration = Duration::from_secs(45);
const ANTIGRAVITY_CONFIG_TIMEOUT: Duration = Duration::from_secs(15);
const ANTIGRAVITY_EVENT_DRAIN_MAX_MESSAGES: usize = 256;

pub(crate) fn initialize_antigravity_runtime(
    run: &RuntimeProviderRun,
) -> Result<AntigravityRuntimeBinding, DaemonError> {
    let program = run
        .pty_program()
        .ok_or_else(|| DaemonError::ProviderProtocol {
            provider_run_id: run.id().to_string(),
            operation: "antigravity_executable_missing",
            message: "Antigravity provider run did not include an executable".to_string(),
        })?
        .to_string();
    let args = run.pty_args().to_vec();
    let env = run.process_environment();
    let env_remove = run.pty_env_remove().to_vec();
    let working_directory = run.working_directory().cloned();
    let output_notifier = crate::provider::output_ready::ProviderEventNotifier::default();

    let (child, stdin, receiver) = spawn_antigravity_child(
        run.id(),
        &program,
        &args,
        &env,
        &env_remove,
        working_directory.as_ref(),
        &output_notifier,
        "initialize_antigravity_runtime",
    )?;

    let mut state = AntigravityRuntimeState {
        program,
        args,
        env,
        env_remove,
        working_directory,
        child,
        stdin,
        receiver,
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
        active_model: normalize_antigravity_model(run.model()),
        active_variant: normalize_antigravity_variant(run.variant()),
        active_mode: None,
        active_execution_mode: run.execution_mode(),
        active_permission_level: run.permission_level(),
        active_prompt_request_id: None,
        cancelled_turn_pending_settlement: false,
        result_number: 1,
        exit_reported: false,
        native_approval_origin: None,
    };

    perform_initialize_handshake(run, &mut state)?;

    Ok(AntigravityRuntimeBinding {
        selection: AntigravityRunSelection {
            model: state.active_model.clone(),
            variant: state.active_variant.clone(),
        },
        state,
    })
}

pub(crate) fn submit_antigravity_prompt(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
    envelope: &PromptEnvelope,
) -> Result<(), DaemonError> {
    if antigravity_child_exited(state) {
        restart_antigravity_child(run, state)?;
    }

    let hidden_context = envelope.hidden_system_context.trim();
    let hidden_hash = (!hidden_context.is_empty()).then(|| sha256_hex(hidden_context));

    ensure_antigravity_session_ready(run, state, hidden_context, hidden_hash.as_deref())?;
    sync_antigravity_session_config(run, state)?;

    let inline_hidden_context = if hidden_context.is_empty() {
        None
    } else if state.supports_system_prompt_append
        && state.session_system_prompt_hash.as_deref() == hidden_hash.as_deref()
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

    let request_id = send_request(
        state,
        "session/prompt",
        json!({
            "sessionId": session_id,
            "prompt": prompt_blocks,
        }),
    )?;
    state.active_prompt_request_id = Some(request_id);
    state.active_execution_mode = run.execution_mode();
    state.active_permission_level = run.permission_level();
    Ok(())
}

pub(crate) fn abort_antigravity_turn(
    _run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
) -> Result<(), DaemonError> {
    if let Some(session_id) = state.session_id.clone() {
        let _ = send_notification(
            state,
            "session/cancel",
            json!({ "sessionId": session_id }),
        );
    }
    state.active_prompt_request_id = None;
    state.cancelled_turn_pending_settlement = true;
    Ok(())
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
        match state.receiver.try_recv() {
            Ok(AntigravityRuntimeMessage::Stdout(value)) => {
                processed += 1;
                apply_antigravity_message(run, state, value, native_interaction_bridge, &mut batch)?;
            }
            Ok(AntigravityRuntimeMessage::StdoutParseError(error)) => {
                processed += 1;
                batch
                    .notices
                    .push(format!("Antigravity stdout parse warning: {error}"));
            }
            Ok(AntigravityRuntimeMessage::Stderr(line)) => {
                processed += 1;
                crate::logging::debug_with_fields(
                    "daemon.provider.antigravity",
                    "Antigravity ACP stderr",
                    json!({ "provider_run_id": run.id(), "line": line }),
                );
            }
            Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
        }
    }

    if !batch.prompt_completed && !state.exit_reported {
        match state.child.try_wait() {
            Ok(Some(status)) => {
                state.exit_reported = true;
                if !status.success() || state.active_prompt_request_id.is_some() {
                    batch.terminal_failure = Some(format!(
                        "Antigravity ACP exited before completing the active turn: {status}"
                    ));
                    batch.prompt_completed = state.active_prompt_request_id.is_some();
                    state.active_prompt_request_id = None;
                }
            }
            Ok(None) => {}
            Err(error) => {
                state.exit_reported = true;
                batch.terminal_failure = Some(format!(
                    "failed to poll Antigravity ACP process: {error}"
                ));
            }
        }
    }

    if !batch.prompt_completed && state.cancelled_turn_pending_settlement {
        state.cancelled_turn_pending_settlement = false;
        batch.prompt_completed = true;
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
) -> Result<(), DaemonError> {
    if state.session_id.is_some() {
        return Ok(());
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

    if let Some(resume_id) = state.pending_resume_session_id.take() {
        let mut params = json!({
            "sessionId": resume_id,
            "cwd": cwd,
            "mcpServers": mcp_servers,
        });
        if let Some(meta) = meta.as_ref() {
            params["_meta"] = meta.clone();
        }
        let req_id = send_request(state, "session/resume", params)?;
        if let Ok(response) = wait_for_response(
            run.id(),
            state,
            req_id,
            ANTIGRAVITY_SESSION_TIMEOUT,
            "antigravity_session_resume",
        ) {
            if response.get("error").is_none() {
                apply_session_setup_result(state, response.get("result").unwrap_or(&Value::Null), hidden_hash);
                if state.session_id.is_some() {
                    return Ok(());
                }
            }
        }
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
    );
    Ok(())
}

fn apply_session_setup_result(
    state: &mut AntigravityRuntimeState,
    result: &Value,
    hidden_hash: Option<&str>,
) {
    state.session_id = result
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string);
    if state.supports_system_prompt_append {
        state.session_system_prompt_hash = hidden_hash.map(str::to_string);
    }
    let config_options = result
        .get("configOptions")
        .and_then(Value::as_array)
        .map(Vec::as_slice);
    if let Some(model) = current_config_value(config_options, "model") {
        state.active_model = Some(model);
    }
    if let Some(thought) = current_config_value(config_options, "thought_level") {
        state.active_variant = Some(thought);
    }
    if let Some(mode) = current_config_value(config_options, "mode") {
        state.active_mode = Some(mode);
    }
}

fn sync_antigravity_session_config(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
) -> Result<(), DaemonError> {
    let Some(session_id) = state.session_id.clone() else {
        return Ok(());
    };

    if let Some(desired_model) = normalize_antigravity_model(run.model()) {
        if state.active_model.as_deref() != Some(desired_model.as_str()) {
            set_config_option(run.id(), state, &session_id, "model", &desired_model)?;
            state.active_model = Some(desired_model);
        }
    }

    if let Some(desired_variant) = normalize_antigravity_variant(run.variant()) {
        if state.active_variant.as_deref() != Some(desired_variant.as_str()) {
            let _ = set_config_option(
                run.id(),
                state,
                &session_id,
                "thought_level",
                &desired_variant,
            );
            state.active_variant = Some(desired_variant);
        }
    }

    let desired_mode = antigravity_mode_for_execution_mode(run.execution_mode());
    if state.active_mode.as_deref() != Some(desired_mode) {
        let _ = set_config_option(run.id(), state, &session_id, "mode", desired_mode);
        state.active_mode = Some(desired_mode.to_string());
    }

    Ok(())
}

fn set_config_option(
    provider_run_id: &str,
    state: &mut AntigravityRuntimeState,
    session_id: &str,
    config_id: &str,
    value: &str,
) -> Result<(), DaemonError> {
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
    if let Some(options) = response
        .get("result")
        .and_then(|result| result.get("configOptions"))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
    {
        if let Some(model) = current_config_value(Some(options), "model") {
            state.active_model = Some(model);
        }
        if let Some(thought) = current_config_value(Some(options), "thought_level") {
            state.active_variant = Some(thought);
        }
        if let Some(mode) = current_config_value(Some(options), "mode") {
            state.active_mode = Some(mode);
        }
    }
    Ok(())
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
        match state.receiver.recv_timeout(remaining) {
            Ok(AntigravityRuntimeMessage::Stdout(value)) => {
                if value.get("id").and_then(Value::as_u64) == Some(expected_id)
                    && value.get("method").is_none()
                {
                    return Ok(value);
                }
                state.buffered_messages.push_back(value);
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

fn antigravity_child_exited(state: &mut AntigravityRuntimeState) -> bool {
    matches!(state.child.try_wait(), Ok(Some(_)))
}

fn restart_antigravity_child(
    run: &RuntimeProviderRun,
    state: &mut AntigravityRuntimeState,
) -> Result<(), DaemonError> {
    let previous_session_id = state.session_id.take();
    stop_child(&mut state.child);
    let (child, stdin, receiver) = spawn_antigravity_child(
        run.id(),
        &state.program,
        &state.args,
        &state.env,
        &state.env_remove,
        state.working_directory.as_ref(),
        &state.output_notifier,
        "restart_antigravity_child",
    )?;
    state.child = child;
    state.stdin = stdin;
    state.receiver = receiver;
    state.buffered_messages.clear();
    state.active_prompt_request_id = None;
    state.exit_reported = false;
    state.pending_resume_session_id = previous_session_id;
    state.session_system_prompt_hash = None;
    perform_initialize_handshake(run, state)
}

fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    format!("{:x}", hasher.finalize())
}
