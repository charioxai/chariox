use std::thread;
use std::time::Duration;

use crate::error::DaemonError;
use crate::prompt_assembly::PromptEnvelope;
use crate::provider::{
    ProviderAssistantCompletion, ProviderOwnTurnSignal, ProviderPromptChunk,
    ProviderPromptSignalBatch, ProviderResumeState, ProviderUtilityExecutionPolicy,
    RuntimeProviderRun,
};

use super::super::{
    antigravity_runtime::{
        abort_antigravity_turn, drain_antigravity_events, initialize_antigravity_utility_runtime,
        run_antigravity_utility_prompt, submit_antigravity_prompt,
    },
    claude_runtime::{
        abort_claude_turn, drain_claude_events, end_claude_runtime, submit_claude_prompt,
    },
    codex_runtime::CodexPollResult,
    codex_runtime::{abort_codex_turn, drain_codex_events, submit_codex_prompt},
    opencode_binding::{
        abort_opencode_session, submit_opencode_prompt, sync_opencode_run_selection_for_session,
        OpenCodeRunSelection,
    },
    opencode_runtime::drain_opencode_events,
};
use super::native_interaction::ProviderNativeInteractionBridgeStore;
use super::runtime_slots::ProviderRunRuntimeRegistry;
use super::ProviderPromptSubmitAcknowledgement;

fn slow_structured_io_delay(run: &RuntimeProviderRun) -> Duration {
    match run.variant() {
        Some("delay-3000ms") => Duration::from_millis(3_000),
        _ => Duration::from_millis(750),
    }
}

pub(super) fn execute_submit_command(
    runtime_registry: &ProviderRunRuntimeRegistry,
    run: RuntimeProviderRun,
    envelope: PromptEnvelope,
    prompt_id: &str,
) -> Result<ProviderPromptSubmitAcknowledgement, DaemonError> {
    let run_id = run.id().to_string();
    runtime_registry.take_assessment_output(&run_id);
    if envelope.assessment_only {
        return super::assessment::execute_assessment(runtime_registry, &run, envelope, prompt_id);
    }
    crate::logging::debug_with_fields(
        "daemon.provider.prompt_timing",
        "provider prompt dispatch started",
        serde_json::json!({"provider_run_id": run_id, "prompt_id": prompt_id}),
    );
    #[cfg(test)]
    test_submit_tracking::record(&run_id, prompt_id);
    // The provider took the prompt but its answer never arrived.
    if run.adapter_key() == "dev-stub" && run.provider() == "lost-ack-structured" {
        thread::sleep(Duration::from_millis(100));
        return Err(DaemonError::LocalTransport {
            operation: "submit prompt",
            message: "provider acknowledgement lost".into(),
        });
    }
    if run.adapter_key() == "dev-stub" && run.provider() == "slow-structured" {
        // A provider that took the write but lost its acknowledgement.
        #[cfg(test)]
        if run.process_label() == "ack-lost" {
            return Err(DaemonError::LocalTransport {
                operation: "acknowledge structured prompt",
                message: "connection closed after the prompt was written".into(),
            });
        }
        // The receipt regression holds acceptance beyond the sender's 750 ms wait.
        #[cfg(test)]
        if run.process_label() == "receipt-held" {
            thread::sleep(Duration::from_millis(750));
        }
        thread::sleep(slow_structured_io_delay(&run));
        return Ok(ProviderPromptSubmitAcknowledgement {
            resume_state: run.resume_state().clone(),
        });
    }
    if run.adapter_key() == "antigravity" {
        let (slot, mut state) = runtime_registry
            .take_antigravity_runtime(&run_id)
            .map_err(|error| error.steer_not_submitted(envelope.steering))?;
        if !envelope.steering {
            state.native_approval_origin = Some(crate::session::NativeInteractionOrigin::Prompt {
                provider_run_id: run_id.clone(),
                prompt_id: prompt_id.into(),
            });
        }
        let result = submit_antigravity_prompt(&run, &mut state, &envelope);
        let mut resume_state = run.resume_state().clone();
        if let Some(session_id) = state.session_id() {
            resume_state.set_antigravity_session_id(session_id);
        }
        runtime_registry.restore_antigravity_runtime_if_live(&run_id, &slot, state);
        return result.map(|_| ProviderPromptSubmitAcknowledgement { resume_state });
    }
    if run.adapter_key() == "codex" {
        let (slot, mut state) = runtime_registry
            .take_codex_runtime(&run_id)
            .map_err(|error| error.steer_not_submitted(envelope.steering))?;
        if !envelope.steering {
            state.native_approval_origin = Some(crate::session::NativeInteractionOrigin::Prompt {
                provider_run_id: run_id.clone(),
                prompt_id: prompt_id.into(),
            });
        }
        let result = submit_codex_prompt(&run, &mut state, &envelope);
        let mut resume_state = run.resume_state().clone();
        resume_state.set_codex_thread_id(state.thread_id());
        if result.is_ok() && state.native_resume_turn_accepted() {
            resume_state.record_native_resume_accepted("codex", state.thread_id());
        }

        runtime_registry.restore_codex_runtime_if_live(&run_id, &slot, state);
        return result.map(|_| ProviderPromptSubmitAcknowledgement { resume_state });
    }
    if run.adapter_key() == "claude" {
        if !run.client_interface().is_chariox() {
            return Ok(ProviderPromptSubmitAcknowledgement {
                resume_state: run.resume_state().clone(),
            });
        }
        let (slot, mut state) = runtime_registry
            .take_claude_runtime(&run_id)
            .map_err(|error| error.steer_not_submitted(envelope.steering))?;
        let result = submit_claude_prompt(&run, &mut state, &envelope).map_err(|error| {
            if matches!(error, DaemonError::IdleProviderProcessExited { .. }) {
                error.steer_not_submitted(envelope.steering)
            } else {
                error
            }
        });
        let mut resume_state = run.resume_state().clone();
        if let Some(session_id) = state.session_id() {
            resume_state.set_claude_session_id(session_id);
        }
        runtime_registry.restore_claude_runtime_if_live(&run_id, &slot, state);
        return result.map(|_| ProviderPromptSubmitAcknowledgement { resume_state });
    }
    if !crate::provider::provider_run_uses_opencode_io(&run) {
        return Ok(ProviderPromptSubmitAcknowledgement {
            resume_state: run.resume_state().clone(),
        });
    }

    let (slot, mut state) = runtime_registry
        .take_opencode_runtime(&run_id)
        .map_err(|error| error.steer_not_submitted(envelope.steering))?;
    if !envelope.steering {
        state.native_approval_origin = Some(crate::session::NativeInteractionOrigin::Prompt {
            provider_run_id: run_id.clone(),
            prompt_id: prompt_id.into(),
        });
    }
    let result = submit_opencode_prompt(&run, &mut state, &envelope);
    crate::logging::debug_with_fields(
        "daemon.provider.prompt_timing",
        "provider prompt dispatch finished",
        serde_json::json!({"provider_run_id": run_id, "prompt_id": prompt_id,
            "success": result.is_ok()}),
    );
    let resume_state = ProviderResumeState::from_opencode_session_id(state.session_id());
    runtime_registry.restore_opencode_runtime_if_live(&run_id, &slot, state);
    result.map(|_| ProviderPromptSubmitAcknowledgement { resume_state })
}

pub(super) fn execute_abort_command(
    runtime_registry: &ProviderRunRuntimeRegistry,
    run: RuntimeProviderRun,
) -> Result<(), DaemonError> {
    let run_id = run.id().to_string();
    runtime_registry.take_assessment_output(&run_id);
    if run.adapter_key() == "dev-stub" && run.provider() == "slow-structured" {
        thread::sleep(slow_structured_io_delay(&run));
        return Ok(());
    }
    if run.adapter_key() == "antigravity" {
        let (slot, mut state) = runtime_registry.take_antigravity_runtime(&run_id)?;
        let result = abort_antigravity_turn(&run, &mut state);
        runtime_registry.restore_antigravity_runtime_if_live(&run_id, &slot, state);
        return result;
    }
    if run.adapter_key() == "codex" {
        let (slot, mut state) = runtime_registry.take_codex_runtime(&run_id)?;
        let result = abort_codex_turn(&run_id, &mut state);
        runtime_registry.restore_codex_runtime_if_live(&run_id, &slot, state);
        return result;
    }
    if run.adapter_key() == "claude" {
        if !run.client_interface().is_chariox() {
            return Ok(());
        }
        let (slot, mut state) = runtime_registry.take_claude_runtime(&run_id)?;
        let result = abort_claude_turn(&run, &mut state);
        runtime_registry.restore_claude_runtime_if_live(&run_id, &slot, state);
        return result;
    }
    if !crate::provider::provider_run_uses_opencode_io(&run) {
        return Ok(());
    }

    let (slot, mut state) = runtime_registry.take_opencode_runtime(&run_id)?;
    let result = abort_opencode_session(&run, &mut state);
    runtime_registry.restore_opencode_runtime_if_live(&run_id, &slot, state);
    result
}

pub(super) fn execute_utility_command(
    runtime_registry: &ProviderRunRuntimeRegistry,
    run: RuntimeProviderRun,
    envelope: PromptEnvelope,
    timeout: Duration,
    policy: ProviderUtilityExecutionPolicy,
    cancellation: Option<super::utility_cancellation::MetadataUtilityCancellation>,
    admission: Option<crate::provider::ProviderUtilityAdmission>,
) -> Result<String, DaemonError> {
    if policy.is_read_only_discovery()
        && (run.execution_mode() != crate::provider::AgentExecutionMode::Plan
            || run.permission_level() != crate::provider::AgentPermissionLevel::Required)
    {
        return Err(DaemonError::LocalTransport {
            operation: "run structured provider utility prompt",
            message: "read-only discovery utility requires plan mode and required permissions"
                .to_string(),
        });
    }
    let run_id = run.id().to_string();
    if !crate::provider::provider_run_uses_runtime_structured_utility_prompt(&run) {
        return Err(DaemonError::LocalTransport {
            operation: "run structured provider utility prompt",
            message: format!(
                "structured utility command is not supported for adapter `{}`",
                run.adapter_key()
            ),
        });
    }
    if run.adapter_key() == "antigravity" {
        if policy.is_metadata_only() {
            let mut utility = initialize_antigravity_utility_runtime(&run)?.state;
            let result = run_antigravity_utility_prompt(&run, &mut utility, &envelope, timeout);
            drop(utility);
            return result;
        }
        let (slot, mut state) = runtime_registry.take_antigravity_runtime(&run_id)?;
        let result = run_antigravity_utility_prompt(&run, &mut state, &envelope, timeout);
        runtime_registry.restore_antigravity_runtime_if_live(&run_id, &slot, state);
        return result;
    }
    let (slot, mut state) = runtime_registry.take_claude_runtime(&run_id)?;
    if policy.is_metadata_only() {
        // MP-08: Fresh official Claude child: no prior conversation or project bindings.
        let credentials = state.metadata_discovery_credentials();
        let result = (|| {
            let mut utility =
                crate::provider::claude_runtime::initialize_claude_runtime_with_credentials(
                    &run,
                    &credentials,
                    state.spawn_gate(),
                )?
                .state;
            let result = run_claude_utility_prompt_on_runtime(
                &run,
                &mut utility,
                &envelope,
                timeout,
                policy,
                cancellation.as_ref(),
                admission.as_ref(),
            );
            drop(utility);
            result
        })();
        runtime_registry.restore_claude_runtime_if_live(&run_id, &slot, state);
        return result;
    }
    let result = run_claude_utility_prompt_on_runtime(
        &run,
        &mut state,
        &envelope,
        timeout,
        policy,
        None,
        admission.as_ref(),
    );
    runtime_registry.restore_claude_runtime_if_live(&run_id, &slot, state);
    result
}

/// A setup turn on a Claude run that has no structured I/O (headless, native terminal): the
/// answer comes from a fresh official `claude -p` child that lives only for this turn.
pub(crate) fn run_room_commands_on_fresh_claude(
    run: &RuntimeProviderRun,
    credentials: &crate::provider::ProviderCredentialEnvironment,
    spawn_gate: &crate::provider::ProviderSpawnGate,
    visible_user_prompt: &str,
    hidden_system_context: &str,
    timeout: Duration,
) -> Result<String, DaemonError> {
    let clone = run.room_commands_claude_clone(hidden_system_context);
    let mut state = crate::provider::claude_runtime::initialize_claude_runtime_with_credentials(
        &clone,
        credentials,
        spawn_gate,
    )?
    .state;
    let envelope = PromptEnvelope::new(
        visible_user_prompt,
        hidden_system_context,
        Vec::new(),
        crate::prompt_assembly::PromptManifest::current(),
    );
    run_claude_utility_prompt_on_runtime(
        &clone,
        &mut state,
        &envelope,
        timeout,
        ProviderUtilityExecutionPolicy::RoomCommands,
        None,
        None,
    )
}

fn run_claude_utility_prompt_on_runtime(
    run: &RuntimeProviderRun,
    state: &mut super::super::ClaudeRuntimeState,
    envelope: &PromptEnvelope,
    timeout: Duration,
    policy: ProviderUtilityExecutionPolicy,
    cancellation: Option<&super::utility_cancellation::MetadataUtilityCancellation>,
    admission: Option<&crate::provider::ProviderUtilityAdmission>,
) -> Result<String, DaemonError> {
    if cancellation.is_some_and(|c| c.is_cancelled()) {
        return Err(cancelled_metadata_utility(run));
    }
    let guard = admission.map(|check| check.acquire()).transpose()?;
    submit_claude_prompt(run, state, envelope)?;
    drop(guard);
    let deadline = std::time::Instant::now() + timeout;
    let mut output = String::new();
    let mut last_message = None;
    while std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
        if cancellation.is_some_and(|c| c.is_cancelled()) {
            return Err(cancelled_metadata_utility(run));
        }
        let batch = drain_claude_events(run, state)?;
        for chunk in batch.chunks {
            if chunk.kind == crate::terminal::TerminalOutputKind::ProviderOutput {
                if policy.returns_whole_answer()
                    && chunk.merge_key != last_message
                    && !output.is_empty()
                    && !output.ends_with('\n')
                {
                    output.push('\n');
                }
                last_message = chunk.merge_key;
                output.push_str(&String::from_utf8_lossy(&chunk.bytes));
            }
        }
        if let Some(error) = batch.terminal_failure {
            return Err(DaemonError::ProviderProtocol {
                provider_run_id: run.id().to_string(),
                operation: "claude_utility_failed",
                message: error,
            });
        }
        if batch.prompt_completed {
            let output = output.trim().to_string();
            if output.is_empty() && policy != ProviderUtilityExecutionPolicy::SessionCommand {
                return Err(DaemonError::ProviderProtocol {
                    provider_run_id: run.id().to_string(),
                    operation: "claude_utility_empty_output",
                    message: "Claude utility returned no assistant text".to_string(),
                });
            }
            return Ok(output);
        }
    }
    Err(DaemonError::ProviderProtocol {
        provider_run_id: run.id().to_string(),
        operation: "claude_utility_timeout",
        message: format!(
            "Claude utility did not complete within {} ms",
            timeout.as_millis()
        ),
    })
}

fn cancelled_metadata_utility(run: &RuntimeProviderRun) -> DaemonError {
    DaemonError::ProviderProtocol {
        provider_run_id: run.id().to_string(),
        operation: "claude_utility_cancelled",
        message: "the fresh metadata utility was cancelled before completing".to_string(),
    }
}

pub(super) fn execute_terminate_command(
    runtime_registry: &ProviderRunRuntimeRegistry,
    run: RuntimeProviderRun,
    ending: super::RunEnding,
) -> Result<(), DaemonError> {
    let run_id = run.id().to_string();
    if run.adapter_key() == "antigravity"
        && runtime_registry.runtime_slot_missing_or_empty_antigravity(&run_id)
    {
        return Ok(());
    }
    if run.adapter_key() == "codex" && runtime_registry.runtime_slot_missing_or_empty_codex(&run_id)
    {
        return Ok(());
    }
    if run.adapter_key() == "claude"
        && runtime_registry.runtime_slot_missing_or_empty_claude(&run_id)
    {
        return Ok(());
    }
    #[cfg(unix)]
    if run.adapter_key() == "claude" && ending == super::RunEnding::HandedOverToReload {
        let (slot, state) = runtime_registry.take_claude_runtime(&run_id)?;
        match crate::provider::hand_over_claude_runtime(state) {
            Ok(handover) => {
                crate::hot_reload::hand_over_claude(&run, handover);
                runtime_registry.release_handed_over_claude(&run_id);
                return Ok(());
            }
            Err(state) => {
                *slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(*state);
            }
        }
    }
    #[cfg(unix)]
    if run.adapter_key() == "codex" && crate::hot_reload::handing_over() {
        let (slot, state) = runtime_registry.take_codex_runtime(&run_id)?;
        // The app-server keeps running the turn, and its connection goes to
        // the next program with the PTY offered for this run.
        let handed_over = if crate::hot_reload::provider_pty_offered(&run_id) {
            crate::provider::hand_over_codex_turn(state)
                .map(|turn| crate::hot_reload::hand_over_codex(&run, turn))
        } else {
            Err(Box::new(state))
        };
        match handed_over {
            Ok(()) => return Ok(()),
            Err(state) => {
                *slot
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(*state);
            }
        }
    }
    if crate::provider::provider_run_uses_opencode_io(&run) {
        if runtime_registry.runtime_slot_missing_or_empty_opencode(&run_id) {
            return Ok(());
        }
        let (_, state) = runtime_registry.take_opencode_runtime(&run_id)?;
        // A retired run will never accept a follow-up prompt. The worker
        // clears its runtime, so it only needs the provider's abort receipt.
        let result = crate::provider::OpenCodeClient::new(&run_id, state.base_url())
            .and_then(|client| client.abort_session(state.session_id()));
        state.stop();
        return result;
    }
    if run.adapter_key() == "claude" {
        if !run.client_interface().is_chariox() {
            return Ok(());
        }
        // The run ends: stop its process without starting the next one.
        let (slot, mut state) = runtime_registry.take_claude_runtime(&run_id)?;
        let result = end_claude_runtime(&run, &mut state);
        runtime_registry.restore_claude_runtime_if_live(&run_id, &slot, state);
        return result;
    }
    execute_abort_command(runtime_registry, run)
}

pub(super) fn execute_selection_sync_command(
    runtime_registry: &ProviderRunRuntimeRegistry,
    run_id: &str,
    run: &RuntimeProviderRun,
) -> Result<OpenCodeRunSelection, DaemonError> {
    let slot = runtime_registry.opencode_slot(run_id)?;
    let (base_url, session_id, run_has_prompted) = {
        let guard = slot.lock().expect("opencode runtime slot poisoned");
        let state = guard
            .as_ref()
            .ok_or_else(|| DaemonError::ProviderProtocol {
                provider_run_id: run_id.to_string(),
                operation: "opencode_session_missing",
                message: "no OpenCode session is bound to this provider run".to_string(),
            })?;
        (
            state.base_url().to_string(),
            state.session_id().to_string(),
            state.has_submitted_prompt(),
        )
    };
    sync_opencode_run_selection_for_session(
        run_id,
        &base_url,
        &session_id,
        run.model(),
        run.variant(),
        // A native session is steered from OpenCode itself, so its messages always say what is selected.
        run_has_prompted || !run.client_interface().is_chariox(),
    )
}

pub(super) fn execute_output_poll_command(
    native_interaction_bridge: &ProviderNativeInteractionBridgeStore,
    runtime_registry: &ProviderRunRuntimeRegistry,
    run: &RuntimeProviderRun,
    output_poll_delay: Duration,
) -> Result<Option<ProviderPromptSignalBatch>, DaemonError> {
    let run_id = run.id();
    if let Some(output) = runtime_registry.take_assessment_output(run_id) {
        return Ok(Some(output));
    }
    if run.adapter_key() == "dev-stub" && run.provider() == "slow-structured" {
        thread::sleep(slow_structured_io_delay(run));
        return Ok(None);
    }
    if run.adapter_key() == "antigravity" {
        let (slot, mut state) = match runtime_registry.take_antigravity_runtime(run_id) {
            Ok((slot, state)) => (slot, state),
            Err(_) => return Ok(None),
        };
        if !output_poll_delay.is_zero() {
            thread::sleep(output_poll_delay);
        }
        let bridge = native_interaction_bridge.read();
        let drain = drain_antigravity_events(run, &mut state, bridge.as_ref());
        runtime_registry.restore_antigravity_runtime_if_live(run_id, &slot, state);
        let mut batch = drain?;
        batch.skill_tool_delivery_acknowledgements = batch
            .chunks
            .iter()
            .filter_map(|chunk| {
                crate::provider::skill_ack::completed_tool_transcript(
                    "antigravity",
                    chunk.kind.clone(),
                    &chunk.bytes,
                )
            })
            .collect();
        return Ok(Some(batch));
    }
    if run.adapter_key() == "codex" {
        // A hot reload hands the turn over with only the text history has:
        // output taken now could no longer reach it.
        #[cfg(unix)]
        if crate::hot_reload::handing_over() {
            return Ok(None);
        }
        let (slot, mut state) = match runtime_registry.take_codex_runtime(run_id) {
            Ok((slot, state)) => (slot, state),
            Err(_) => return Ok(None),
        };
        if !output_poll_delay.is_zero() {
            thread::sleep(output_poll_delay);
        }
        let poll = drain_codex_events(run, &mut state, native_interaction_bridge.read());
        state.acknowledge_output_poll();
        let resolved_resume_state =
            completed_codex_turn_resume_state(state.thread_id(), poll.as_ref().ok());
        let accounting_model = state.reported_model(run.model()).map(str::to_string);
        runtime_registry.restore_codex_runtime_if_live(run_id, &slot, state);
        let poll = poll?;
        let explicit_provider_error = poll.terminal_failure.is_some();
        crate::logging::debug_with_fields(
            "daemon.provider_run_actor",
            "codex output poll result trace",
            serde_json::json!({
                "provider_run_id": run_id,
                "chunks": poll.chunks.len(),
                "completions": poll.completions.len(),
                "prompt_completed": poll.prompt_completed,
                "terminal_failure": poll
                    .terminal_failure
                    .as_deref()
                    .map(crate::provider::sanitize_provider_diagnostic),
                "notices": poll.notices.len(),
            }),
        );
        let skill_tool_delivery_acknowledgements = poll
            .chunks
            .iter()
            .filter_map(|chunk| {
                crate::provider::skill_ack::completed_tool_transcript(
                    "codex",
                    chunk.kind.clone(),
                    &chunk.bytes,
                )
            })
            .collect();
        return Ok(Some(ProviderPromptSignalBatch {
            provider_own_turn: ProviderOwnTurnSignal::None,
            background_notifications: Vec::new(),
            process_memory_limit_bytes: None,
            process_outside_ended: false,
            turn_outcome: None,
            hook_context_delivered: false,
            claude_notification_context: None,
            native_compactions: Vec::new(),
            skill_tool_delivery_acknowledgements,
            chunks: poll
                .chunks
                .into_iter()
                .map(|chunk| ProviderPromptChunk {
                    kind: chunk.kind,
                    merge_key: chunk.merge_key,
                    bytes: chunk.bytes,
                })
                .collect(),
            completions: poll
                .completions
                .into_iter()
                .map(|completion| ProviderAssistantCompletion {
                    message_id: completion.message_id,
                    completed_at_ms: completion.completed_at_ms,
                })
                .collect(),
            prompt_completed: poll.prompt_completed,
            terminal_failure: poll.terminal_failure,
            explicit_provider_error,
            notices: poll.notices,
            accounting_model,
            resolved_model: None,
            resolved_model_source: None,
            resolved_variant: None,
            resolved_usage_tokens_total: poll.resolved_usage.and_then(|usage| usage.total_tokens),
            resolved_usage: poll.resolved_usage,
            model_usage: poll.model_usage,
            account_usage: (!poll.account_rate_limits.is_empty()).then(|| {
                let limits = serde_json::Value::Array(poll.account_rate_limits);
                crate::provider::codex_client::normalize_codex_usage(
                    run.account_profile(),
                    Some(&limits),
                    None,
                )
            }),
            resolved_resume_state,
            thinking_tokens: None,
        }));
    }
    if run.adapter_key() == "claude" {
        // A hot reload hands the unapplied output over with the turn: output
        // taken now could no longer reach history.
        #[cfg(unix)]
        if crate::hot_reload::handing_over() {
            return Ok(None);
        }
        #[cfg(test)]
        let delay_process = runtime_registry.claude_owned_process(run_id);
        let (slot, mut state) = match runtime_registry.take_claude_runtime(run_id) {
            Ok((slot, state)) => (slot, state),
            Err(_) => return Ok(None),
        };
        if !output_poll_delay.is_zero() {
            #[cfg(not(test))]
            thread::sleep(output_poll_delay);
            #[cfg(test)]
            {
                if let Some(gate) = delay_process
                    .as_ref()
                    .and_then(|p| p.poll_lease_gate_for_test())
                {
                    gate.entered
                        .store(true, std::sync::atomic::Ordering::Release);
                    let until = std::time::Instant::now() + output_poll_delay;
                    while !gate.released.load(std::sync::atomic::Ordering::Acquire) {
                        let remaining = until.saturating_duration_since(std::time::Instant::now());
                        if remaining.is_zero() {
                            break;
                        }
                        thread::sleep(remaining.min(Duration::from_millis(10)));
                    }
                    eprintln!(
                        "Claude actor lease gate returned: run={run_id}, explicit_release={}",
                        gate.released.load(std::sync::atomic::Ordering::Acquire)
                    );
                } else {
                    thread::sleep(output_poll_delay);
                }
            }
        }
        let drain = drain_claude_events(run, &mut state);
        runtime_registry.restore_claude_runtime_if_live(run_id, &slot, state);
        return drain.map(Some);
    }
    if !crate::provider::provider_run_uses_opencode_io(run) {
        return Ok(None);
    }
    // MP-08 / MP-10: separate actor/HTTP time from pump and app-lock time.
    let poll_started = std::time::Instant::now();
    crate::logging::debug_with_fields(
        "daemon.provider.opencode.timing",
        "output poll started",
        serde_json::json!({"provider_run_id": run_id}),
    );
    let (slot, mut state) = match runtime_registry.take_opencode_runtime(run_id) {
        Ok((slot, state)) => (slot, state),
        Err(_) => return Ok(None),
    };
    if !output_poll_delay.is_zero() {
        thread::sleep(output_poll_delay);
    }
    let drain = drain_opencode_events(run, &mut state, native_interaction_bridge.read());
    runtime_registry.restore_opencode_runtime_if_live(run_id, &slot, state);
    crate::logging::debug_with_fields(
        "daemon.provider.opencode.timing",
        "output poll finished",
        serde_json::json!({"provider_run_id": run_id,
            "elapsed_us": poll_started.elapsed().as_micros(),
            "success": drain.is_ok(),
            "chunks": drain.as_ref().ok().map(|batch| batch.chunks.len())}),
    );
    let drain = drain?;
    let explicit_provider_error = drain.explicit_provider_error;
    let skill_tool_delivery_acknowledgements = drain
        .chunks
        .iter()
        .filter_map(|chunk| {
            crate::provider::skill_ack::completed_tool_transcript(
                "opencode",
                chunk.kind.clone(),
                &chunk.bytes,
            )
        })
        .collect();
    Ok(Some(ProviderPromptSignalBatch {
        provider_own_turn: ProviderOwnTurnSignal::None,
        background_notifications: Vec::new(),
        process_memory_limit_bytes: None,
        process_outside_ended: false,
        turn_outcome: None,
        hook_context_delivered: false,
        claude_notification_context: None,
        native_compactions: Vec::new(),
        skill_tool_delivery_acknowledgements,
        chunks: drain
            .chunks
            .into_iter()
            .map(|chunk| ProviderPromptChunk {
                kind: chunk.kind,
                merge_key: chunk.merge_key,
                bytes: chunk.bytes,
            })
            .collect(),
        completions: drain
            .completions
            .into_iter()
            .map(|completion| ProviderAssistantCompletion {
                message_id: completion.message_id,
                completed_at_ms: completion.completed_at_ms,
            })
            .collect(),
        prompt_completed: drain.prompt_completed,
        terminal_failure: drain.terminal_failure,
        explicit_provider_error,
        notices: drain.notices,
        accounting_model: None,
        resolved_model: drain.resolved_model,
        resolved_model_source: drain.resolved_model_source,
        resolved_variant: drain.resolved_variant,
        resolved_usage_tokens_total: drain.resolved_usage_tokens_total,
        resolved_usage: None,
        model_usage: drain.model_usage,
        account_usage: None,
        resolved_resume_state: None,
        thinking_tokens: None,
    }))
}

fn completed_codex_turn_resume_state(
    thread_id: &str,
    poll: Option<&CodexPollResult>,
) -> Option<ProviderResumeState> {
    let poll = poll?;
    if !poll.prompt_completed {
        return None;
    }
    Some(ProviderResumeState::from_codex_thread_id(thread_id))
}

pub(super) fn execute_claude_plan_proposal(
    registry: &ProviderRunRuntimeRegistry,
    run: &RuntimeProviderRun,
    tool_use_id: Option<&str>,
    plan: &str,
) -> (ProviderPromptSignalBatch, Result<(), DaemonError>) {
    let (slot, mut state) = match registry.take_claude_runtime(run.id()) {
        Ok(runtime) => runtime,
        Err(error) => return (ProviderPromptSignalBatch::default(), Err(error)),
    };
    let result =
        super::super::claude_runtime::publish_claude_plan(run, &mut state, tool_use_id, plan);
    registry.restore_claude_runtime_if_live(run.id(), &slot, state);
    result
}

#[cfg(test)]
mod tests {
    use super::super::super::codex_runtime::{CodexAssistantCompletion, CodexPollResult};

    use super::completed_codex_turn_resume_state;

    fn codex_poll(prompt_completed: bool) -> CodexPollResult {
        CodexPollResult {
            chunks: Vec::new(),
            completions: prompt_completed
                .then(|| CodexAssistantCompletion {
                    message_id: "msg-1".to_string(),
                    completed_at_ms: 1,
                })
                .into_iter()
                .collect(),
            prompt_completed,
            terminal_failure: None,
            notices: Vec::new(),
            resolved_usage: None,
            model_usage: Vec::new(),
            account_rate_limits: Vec::new(),
        }
    }

    #[test]
    fn codex_output_poll_resolves_resume_state_only_after_prompt_completion() {
        assert_eq!(
            completed_codex_turn_resume_state("thread-1", Some(&codex_poll(false)))
                .and_then(|state| state.codex_thread_id().map(str::to_string)),
            None
        );

        assert_eq!(
            completed_codex_turn_resume_state("thread-1", Some(&codex_poll(true)))
                .and_then(|state| state.codex_thread_id().map(str::to_string)),
            Some("thread-1".to_string())
        );
    }
}

#[cfg(test)]
#[path = "command_execution/accounting_tests.rs"]
mod accounting_tests;

#[cfg(test)]
pub(crate) use accounting_tests::codex_accounting_runs_for_test;

#[cfg(test)]
mod test_submit_tracking {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::Duration;
    use tokio::sync::Notify;

    struct RunProbeEntry {
        prompt_ids: Vec<String>,
        notify: Arc<Notify>,
    }

    static SUBMITS: OnceLock<Mutex<HashMap<String, RunProbeEntry>>> = OnceLock::new();

    fn table() -> &'static Mutex<HashMap<String, RunProbeEntry>> {
        SUBMITS.get_or_init(|| Mutex::new(HashMap::new()))
    }

    pub(super) fn record(run_id: &str, prompt_id: &str) {
        let notify = {
            let mut guard = table()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.get_mut(run_id).map(|entry| {
                entry.prompt_ids.push(prompt_id.to_string());
                Arc::clone(&entry.notify)
            })
        };
        if let Some(notify) = notify {
            notify.notify_waiters();
        }
    }

    /// Tracks prompt IDs submitted to a specific provider run during a test and
    /// removes the tracking entry on drop.
    pub(crate) struct ProviderSubmitProbe {
        run_id: String,
        notify: Arc<Notify>,
    }

    impl ProviderSubmitProbe {
        pub(crate) fn for_run(run_id: impl Into<String>) -> Self {
            let run_id = run_id.into();
            let notify = Arc::new(Notify::new());
            table()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    run_id.clone(),
                    RunProbeEntry {
                        prompt_ids: Vec::new(),
                        notify: Arc::clone(&notify),
                    },
                );
            Self { run_id, notify }
        }

        pub(crate) fn submitted_prompt_ids(&self) -> Vec<String> {
            table()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&self.run_id)
                .map(|entry| entry.prompt_ids.clone())
                .unwrap_or_default()
        }

        pub(crate) async fn wait_for_submit_count(&self, expected: usize, timeout: Duration) {
            tokio::time::timeout(timeout, async {
                loop {
                    let notified = self.notify.notified();
                    tokio::pin!(notified);
                    notified.as_mut().enable();
                    if self.submitted_prompt_ids().len() >= expected {
                        return;
                    }
                    notified.await;
                }
            })
            .await
            .unwrap_or_else(|_| {
                panic!(
                    "timed out waiting for {expected} provider submit(s) on run {} (observed {:?})",
                    self.run_id,
                    self.submitted_prompt_ids()
                )
            });
        }
    }

    impl Drop for ProviderSubmitProbe {
        fn drop(&mut self) {
            table()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&self.run_id);
        }
    }
}

#[cfg(test)]
pub(crate) use test_submit_tracking::ProviderSubmitProbe;
