// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only

//! Live hot-reload handover for an in-flight Antigravity ACP turn.
//! The `agy acp` process stays running with its stdio pipes open across `exec`;
//! the next kernel adopts the pipes and turn state without re-sending `session/prompt`.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::process::ChildStdin;

use serde::{Deserialize, Serialize};

use crate::provider::output_ready::ProviderEventNotifier;
use crate::provider::{
    AgentExecutionMode, AgentPermissionLevel, ModelTokenCounts, ProviderCredentialEnvironment,
    ProviderSpawnGate, RuntimeProviderRun,
};
use crate::runtime::process_resources::{PreparedDomain, ProcessDomain};
use crate::usage_accounting::Usage as AccountingUsage;

use super::process::{AntigravityChild, AntigravityOutput, AntigravityRuntimeMessage};
use super::state::{
    AntigravityRuntimeState, AntigravityScheduledTimer, AntigravityToolCallMeta,
    AntigravityTurnSegments,
};
use super::steer_hooks::{
    cleanup_antigravity_steer_hook_dir, AntigravitySteerChannel, ANTIGRAVITY_STEER_HOOK_DIR_ENV,
};

#[derive(Debug, Serialize, Deserialize)]
pub struct AntigravityHandover {
    pid: u32,
    stdin: RawFd,
    stdout: RawFd,
    stderr: RawFd,
    stdout_unread: Vec<u8>,
    stderr_unread: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    steer_hook_dir: Option<PathBuf>,
    #[serde(default)]
    steer_next_sequence: u64,
    /// The memory domain the process runs in, which the next program takes over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cgroup: Option<PathBuf>,
    turn: AntigravityTurn,
}

#[derive(Debug, Serialize, Deserialize)]
struct AntigravityTurn {
    session_id: Option<String>,
    pending_resume_session_id: Option<String>,
    session_system_prompt_hash: Option<String>,
    delivered_hidden_base: Option<String>,
    pending_hidden_base: Option<String>,
    supports_system_prompt_append: bool,
    active_model: Option<String>,
    active_variant: Option<String>,
    active_mode: Option<String>,
    active_execution_mode: AgentExecutionMode,
    active_permission_level: AgentPermissionLevel,
    active_prompt_request_id: Option<u64>,
    active_tool_ids: BTreeSet<String>,
    tool_calls: BTreeMap<String, AntigravityToolCallMeta>,
    #[serde(default)]
    last_background_tool_id: Option<String>,
    #[serde(default)]
    active_real_background_tools: BTreeMap<String, Option<String>>,
    #[serde(default)]
    active_schedule_calls: Vec<AntigravityScheduledTimer>,
    #[serde(default)]
    last_turn_progress_ms: u64,
    #[serde(default)]
    yield_requested: bool,
    #[serde(default)]
    pending_continuation_steer_prompt_ids: Vec<String>,
    turn_emitted_assistant_output: bool,
    #[serde(default)]
    turn_segments: AntigravityTurnSegments,
    last_context_window: Option<u64>,
    active_prompt_accounting: Option<AccountingUsage>,
    active_prompt_model_usage: BTreeMap<String, ModelTokenCounts>,
    next_request_id: u64,
    result_number: u64,
    stdout_closed: bool,
}

impl AntigravityHandover {
    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn fds(&self) -> [RawFd; 3] {
        [self.stdin, self.stdout, self.stderr]
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn for_tests(pid: u32, stdin: RawFd, stdout: RawFd, stderr: RawFd) -> Self {
        Self {
            pid,
            stdin,
            stdout,
            stderr,
            stdout_unread: Vec::new(),
            stderr_unread: Vec::new(),
            steer_hook_dir: None,
            steer_next_sequence: 0,
            cgroup: None,
            turn: AntigravityTurn {
                session_id: None,
                pending_resume_session_id: None,
                session_system_prompt_hash: None,
                delivered_hidden_base: None,
                pending_hidden_base: None,
                supports_system_prompt_append: false,
                active_model: None,
                active_variant: None,
                active_mode: None,
                active_execution_mode: AgentExecutionMode::default(),
                active_permission_level: AgentPermissionLevel::default(),
                active_prompt_request_id: Some(1),
                active_tool_ids: BTreeSet::new(),
                tool_calls: BTreeMap::new(),
                last_background_tool_id: None,
                active_real_background_tools: BTreeMap::new(),
                active_schedule_calls: Vec::new(),
                last_turn_progress_ms: 0,
                yield_requested: false,
                pending_continuation_steer_prompt_ids: Vec::new(),
                turn_segments: Default::default(),
                turn_emitted_assistant_output: false,
                last_context_window: None,
                active_prompt_accounting: None,
                active_prompt_model_usage: BTreeMap::new(),
                next_request_id: 2,
                result_number: 0,
                stdout_closed: false,
            },
        }
    }
}

/// Hands a running Antigravity turn over to the next kernel program: the `agy acp`
/// child, its stdio pipes, and its steer hook directory stay alive across `exec`.
/// Returns `Err(state)` when no turn is in flight or the child already exited.
pub fn hand_over_antigravity_runtime(
    mut state: AntigravityRuntimeState,
) -> Result<AntigravityHandover, Box<AntigravityRuntimeState>> {
    if state.active_prompt_request_id.is_none() || !matches!(state.child.try_wait(), Ok(None)) {
        return Err(Box::new(state));
    }
    let (Some((stdout, mut stdout_unread)), Some((stderr, mut stderr_unread))) =
        (state.output.stdout.hold(), state.output.stderr.hold())
    else {
        state.output.stdout.release();
        state.output.stderr.release();
        return Err(Box::new(state));
    };

    let mut stdout_lines = Vec::new();
    let mut stderr_lines = Vec::new();
    for buffered in state.buffered_messages.drain(..) {
        stdout_lines.extend(buffered.to_string().into_bytes());
        stdout_lines.push(b'\n');
    }
    while let Ok(message) = state.output.receiver.try_recv() {
        match message {
            AntigravityRuntimeMessage::Stdout(value) => {
                stdout_lines.extend(value.to_string().into_bytes());
                stdout_lines.push(b'\n');
            }
            AntigravityRuntimeMessage::StdoutParseError(_) => {}
            AntigravityRuntimeMessage::StdoutClosed => {
                state.stdout_closed = true;
            }
            AntigravityRuntimeMessage::Stderr(line) => {
                stderr_lines.extend(line.into_bytes());
                stderr_lines.push(b'\n');
            }
        }
    }
    crate::logging::info_with_fields(
        "hot_reload.antigravity",
        "handing over a running Antigravity turn",
        serde_json::json!({
            "pid": state.child.id(),
            "buffered_lines_pending": stdout_lines.iter().filter(|b| **b == b'\n').count(),
            "unread_bytes": stdout_unread.len(),
        }),
    );
    stdout_lines.append(&mut stdout_unread);
    stderr_lines.append(&mut stderr_unread);

    let (steer_hook_dir, steer_next_sequence) = state
        .steer_channel
        .as_ref()
        .map(|channel| (Some(channel.root().to_path_buf()), channel.next_sequence()))
        .unwrap_or((None, 0));

    let handover = AntigravityHandover {
        pid: state.child.id(),
        stdin: state.stdin.as_raw_fd(),
        stdout,
        stderr,
        stdout_unread: stdout_lines,
        stderr_unread: stderr_lines,
        steer_hook_dir,
        steer_next_sequence,
        cgroup: state
            .resources
            .as_ref()
            .and_then(ProcessDomain::cgroup_path),
        turn: AntigravityTurn {
            session_id: state.session_id.clone(),
            pending_resume_session_id: state.pending_resume_session_id.clone(),
            session_system_prompt_hash: state.session_system_prompt_hash.clone(),
            delivered_hidden_base: state.delivered_hidden_base.clone(),
            pending_hidden_base: state.pending_hidden_base.clone(),
            supports_system_prompt_append: state.supports_system_prompt_append,
            active_model: state.active_model.clone(),
            active_variant: state.active_variant.clone(),
            active_mode: state.active_mode.clone(),
            active_execution_mode: state.active_execution_mode,
            active_permission_level: state.active_permission_level,
            active_prompt_request_id: state.active_prompt_request_id,
            active_tool_ids: std::mem::take(&mut state.active_tool_ids),
            tool_calls: std::mem::take(&mut state.tool_calls),
            last_background_tool_id: state.last_background_tool_id.take(),
            active_real_background_tools: std::mem::take(&mut state.active_real_background_tools),
            active_schedule_calls: std::mem::take(&mut state.active_schedule_calls),
            last_turn_progress_ms: state.last_turn_progress_ms,
            yield_requested: state.yield_requested,
            pending_continuation_steer_prompt_ids: std::mem::take(
                &mut state.pending_continuation_steer_prompt_ids,
            ),
            turn_emitted_assistant_output: state.turn_emitted_assistant_output,
            turn_segments: state.turn_segments,
            last_context_window: state.last_context_window,
            active_prompt_accounting: state.active_prompt_accounting,
            active_prompt_model_usage: std::mem::take(&mut state.active_prompt_model_usage),
            next_request_id: state.next_request_id,
            result_number: state.result_number,
            stdout_closed: state.stdout_closed,
        },
    };
    // Leave child, pipes, and steer hook directory untouched for `exec`.
    std::mem::forget(state);
    Ok(handover)
}

/// # Safety
/// The handover's fds must be open pipes inherited from the previous kernel
/// program, owned by nothing else in this one.
pub unsafe fn adopt(
    run: &RuntimeProviderRun,
    handover: AntigravityHandover,
    output_notifier: ProviderEventNotifier,
    credentials: &ProviderCredentialEnvironment,
    spawn_gate: &ProviderSpawnGate,
) -> std::io::Result<AntigravityRuntimeState> {
    let (stdin, stdout, stderr) = unsafe {
        (
            OwnedFd::from_raw_fd(handover.stdin),
            OwnedFd::from_raw_fd(handover.stdout),
            OwnedFd::from_raw_fd(handover.stderr),
        )
    };
    let child = AntigravityChild::adopted(handover.pid);
    // The process joins its owner's memory domain in this program; the run that
    // started it ended with the previous program, so its subtree ends through the domain.
    let resource_unit = run.agent_instance_id().unwrap_or(run.id()).to_string();
    let resources = PreparedDomain::adopted(&resource_unit, handover.cgroup.as_deref())
        .and_then(|domain| domain.start(handover.pid))?;
    resources.bind_key(run.id());
    // Start held until `submit_antigravity_prompt` binds the recovered prompt.
    let output = AntigravityOutput::start(
        stdout,
        handover.stdout_unread,
        stderr,
        handover.stderr_unread,
        true,
        &output_notifier,
    )?;
    let mut args = run.pty_args().to_vec();
    let mut env = run.process_environment();
    let planned_steer_dir = env.get(ANTIGRAVITY_STEER_HOOK_DIR_ENV).map(PathBuf::from);
    if let Some(planned) = planned_steer_dir.as_deref() {
        if handover.steer_hook_dir.as_deref() != Some(planned) {
            cleanup_antigravity_steer_hook_dir(planned);
            let planned_text = planned.to_string_lossy();
            if let Some(handed_root) = handover.steer_hook_dir.as_deref() {
                let handed_text = handed_root.to_string_lossy().into_owned();
                env.insert(
                    ANTIGRAVITY_STEER_HOOK_DIR_ENV.to_string(),
                    handed_text.clone(),
                );
                for arg in &mut args {
                    if arg.as_str() == planned_text.as_ref() {
                        *arg = handed_text.clone();
                    }
                }
            } else {
                env.remove(ANTIGRAVITY_STEER_HOOK_DIR_ENV);
            }
        }
    }
    let steer_channel = handover
        .steer_hook_dir
        .map(|root| AntigravitySteerChannel::adopt(run.id(), root, handover.steer_next_sequence));
    let program = run.pty_program().unwrap_or("agy").to_string();
    Ok(AntigravityRuntimeState {
        resource_unit,
        bind_resource_key: true,
        program,
        args,
        env,
        provider_credential_env: credentials.clone(),
        spawn_gate: spawn_gate.clone(),
        env_remove: run.pty_env_remove().to_vec(),
        working_directory: run.working_directory().cloned(),
        child,
        domain_run: None,
        resources: Some(resources),
        stdin: ChildStdin::from(stdin),
        output,
        output_notifier,
        buffered_messages: VecDeque::new(),
        next_request_id: handover.turn.next_request_id,
        supports_system_prompt_append: handover.turn.supports_system_prompt_append,
        session_id: handover.turn.session_id,
        pending_resume_session_id: handover.turn.pending_resume_session_id,
        session_system_prompt_hash: handover.turn.session_system_prompt_hash,
        delivered_hidden_base: handover.turn.delivered_hidden_base,
        pending_hidden_base: handover.turn.pending_hidden_base,
        last_context_window: handover.turn.last_context_window,
        active_prompt_accounting: handover.turn.active_prompt_accounting,
        active_prompt_model_usage: handover.turn.active_prompt_model_usage,
        active_model: handover.turn.active_model,
        active_variant: handover.turn.active_variant,
        active_mode: handover.turn.active_mode,
        active_execution_mode: handover.turn.active_execution_mode,
        active_permission_level: handover.turn.active_permission_level,
        active_prompt_request_id: handover.turn.active_prompt_request_id,
        active_tool_ids: handover.turn.active_tool_ids,
        turn_emitted_assistant_output: handover.turn.turn_emitted_assistant_output,
        turn_segments: handover.turn.turn_segments,
        turn_error_banner: None,
        last_turn_usage_used: None,
        cancel_requested_at: None,
        result_number: handover.turn.result_number,
        stdout_closed: handover.turn.stdout_closed,
        exit_reported: false,
        steer_channel,
        pending_claimed_steer_prompt_ids: Vec::new(),
        pending_continuation_steer_prompt_ids: handover.turn.pending_continuation_steer_prompt_ids,
        native_approval_origin: None,
        tool_calls: handover.turn.tool_calls,
        last_background_tool_id: handover.turn.last_background_tool_id,
        continuation_paused_tool_id: None,
        active_real_background_tools: handover.turn.active_real_background_tools,
        active_schedule_calls: handover.turn.active_schedule_calls,
        last_turn_progress_ms: handover.turn.last_turn_progress_ms,
        yield_requested: handover.turn.yield_requested,
        adopted_turn: true,
    })
}
