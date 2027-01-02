// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::PathBuf;
use std::process::ChildStdin;

use serde_json::Value;

use crate::provider::output_ready::{ProviderEventNotifier, ProviderOutputReadySignal};
use crate::provider::{
    AgentExecutionMode, AgentPermissionLevel, ModelTokenCounts, ProviderCredentialEnvironment,
    ProviderSpawnGate,
};
use crate::runtime::process_resources::{ProcessDomain, Run};
use crate::session::NativeInteractionOrigin;
use crate::usage_accounting::Usage as AccountingUsage;

use super::process::{stop_child, AntigravityChild, AntigravityOutput};
use super::steer_hooks::AntigravitySteerChannel;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AntigravityRunSelection {
    pub model: Option<String>,
    pub variant: Option<String>,
}

pub struct AntigravityRuntimeBinding {
    pub state: AntigravityRuntimeState,
    pub selection: AntigravityRunSelection,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AntigravityToolCallMeta {
    pub name: String,
    pub title: Value,
    pub input: Value,
    pub started_at_ms: u64,
    pub background: bool,
    /// True once later model generation (`agent_thought_chunk` / `agent_message_chunk`) or a
    /// non-final `Stop` (`continuation-paused`) proves control already returned to the model
    /// while ACP never sent a terminal `tool_call_update` for this backgrounded tool.
    #[serde(default)]
    pub superseded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AntigravityTurnChunkStream {
    Output,
    Reasoning,
    Other,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AntigravityTurnSegments {
    pub output_segment: u64,
    pub reasoning_segment: u64,
    pub emitted_output: bool,
    pub emitted_reasoning: bool,
    pub last_stream: Option<AntigravityTurnChunkStream>,
}

impl AntigravityTurnSegments {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn next_output_merge_key(&mut self, provider_run_id: &str, turn_key: u64) -> String {
        if self.emitted_output && self.last_stream != Some(AntigravityTurnChunkStream::Output) {
            self.output_segment += 1;
        }
        self.emitted_output = true;
        self.last_stream = Some(AntigravityTurnChunkStream::Output);
        if self.output_segment == 0 {
            format!("antigravity-output:{provider_run_id}:{turn_key}")
        } else {
            format!(
                "antigravity-output:{provider_run_id}:{turn_key}:{}",
                self.output_segment
            )
        }
    }

    pub fn next_reasoning_merge_key(&mut self, provider_run_id: &str, turn_key: u64) -> String {
        if self.emitted_reasoning && self.last_stream != Some(AntigravityTurnChunkStream::Reasoning)
        {
            self.reasoning_segment += 1;
        }
        self.emitted_reasoning = true;
        self.last_stream = Some(AntigravityTurnChunkStream::Reasoning);
        if self.reasoning_segment == 0 {
            format!("antigravity-reasoning:{provider_run_id}:{turn_key}")
        } else {
            format!(
                "antigravity-reasoning:{provider_run_id}:{turn_key}:{}",
                self.reasoning_segment
            )
        }
    }

    pub fn mark_interleaved_event(&mut self) {
        self.last_stream = Some(AntigravityTurnChunkStream::Other);
    }
}

/// Parsed timing specification for a provider-native Antigravity `schedule` tool call.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AntigravityScheduleSpec {
    OneShot {
        due_at_ms: u64,
    },
    Cron {
        expression: String,
        timezone: String,
        #[serde(default)]
        max_iterations: Option<u64>,
        #[serde(default)]
        is_daemon: bool,
    },
}

/// A provider-native `schedule` timer observed during an Antigravity turn so the kernel can
/// hand it over to Chariox's durable wake scheduler (one-shot) or agent schedule triggers
/// (repeating cron) if the turn parks on a timer-only pause.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AntigravityScheduledTimer {
    pub tool_call_id: String,
    #[serde(default)]
    pub task_id: Option<String>,
    pub prompt: String,
    pub spec: AntigravityScheduleSpec,
    pub started_at_ms: u64,
    /// True when `spec` is an invented 60s fallback because the provider's schedule arguments
    /// could not be parsed/validated; such entries must never be dropped as "already fired".
    #[serde(default)]
    pub due_time_invented: bool,
}

/// Durable timer or repeating schedule handed over from an Antigravity timer-only pause to the
/// kernel lifecycle layer at turn end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AntigravityHandedOverTimer {
    pub label: String,
    pub prompt: String,
    pub spec: AntigravityScheduleSpec,
}

pub struct AntigravityRuntimeState {
    pub resource_unit: String,
    pub bind_resource_key: bool,
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub provider_credential_env: ProviderCredentialEnvironment,
    pub spawn_gate: ProviderSpawnGate,
    pub env_remove: Vec<String>,
    pub working_directory: Option<PathBuf>,
    pub child: AntigravityChild,
    pub domain_run: Option<Run>,
    pub resources: Option<ProcessDomain>,
    pub stdin: ChildStdin,
    pub output: AntigravityOutput,
    pub output_notifier: ProviderEventNotifier,
    pub buffered_messages: VecDeque<Value>,
    pub next_request_id: u64,
    pub supports_system_prompt_append: bool,
    pub session_id: Option<String>,
    pub pending_resume_session_id: Option<String>,
    pub session_system_prompt_hash: Option<String>,
    pub delivered_hidden_base: Option<String>,
    pub pending_hidden_base: Option<String>,
    pub active_model: Option<String>,
    pub active_variant: Option<String>,
    pub active_mode: Option<String>,
    pub last_context_window: Option<u64>,
    pub active_prompt_accounting: Option<AccountingUsage>,
    pub active_prompt_model_usage: BTreeMap<String, ModelTokenCounts>,
    pub active_execution_mode: AgentExecutionMode,
    pub active_permission_level: AgentPermissionLevel,
    pub active_prompt_request_id: Option<u64>,
    pub active_tool_ids: BTreeSet<String>,
    pub turn_emitted_assistant_output: bool,
    /// Tracks output/reasoning merge-key segments within one turn so post-tool
    /// closing summaries keep a distinct merge_key below tool calls instead of
    /// folding back into earlier pre-tool prose.
    pub turn_segments: AntigravityTurnSegments,
    /// `agy acp` reports a turn's backend error (an account verification check, a used-up
    /// quota) as one `\n⚠ <message>\n` text chunk and then a plain `end_turn`. Holds that
    /// message while it is the turn's last output, so the turn fails with it.
    pub turn_error_banner: Option<String>,
    /// Last positive `usage_update.used` value seen in the active turn so repeated identical
    /// usage heartbeats during an out-of-quota loop are not miscounted as new progress.
    pub last_turn_usage_used: Option<u64>,
    pub cancel_requested_at: Option<std::time::Instant>,
    pub result_number: u64,
    pub stdout_closed: bool,
    pub exit_reported: bool,
    pub steer_channel: Option<AntigravitySteerChannel>,
    /// Positive steer claim receipts drained before a poll batch (for example during abort or
    /// child retirement) so the runtime marks them shown/claimed before turn settlement.
    pub pending_claimed_steer_prompt_ids: Vec<String>,
    /// Unclaimed steer prompt IDs sent via a continuation `session/prompt` that are NOT claimed
    /// until Antigravity emits real non-error continuation progress or clean completion.
    pub pending_continuation_steer_prompt_ids: Vec<String>,
    pub native_approval_origin: Option<NativeInteractionOrigin>,
    /// Metadata for tool calls observed during the active turn so `tool_call_update`
    /// keeps each call's name/input and tracks native background/subagent launches.
    pub tool_calls: BTreeMap<String, AntigravityToolCallMeta>,
    /// Most recent background-capable tool call observed during this turn so a non-final
    /// `Stop` (`continuation-paused`) can keep reporting what background work the agent is
    /// waiting on after ACP stops emitting tool updates for it.
    pub last_background_tool_id: Option<String>,
    /// Background tool call id currently kept open in `ActivePromptState` while ACP is in
    /// `continuation-paused`; closed as soon as `continuation-paused` clears or turn progress resumes.
    pub continuation_paused_tool_id: Option<String>,
    /// Real background tools (`run_command`, `invoke_subagent`, `run_workflow`, `swarm add`)
    /// currently running in this turn, keyed by `tool_call_id` -> optional provider `task_id` /
    /// conversation id. While non-empty, `continuation-paused` stays alive with no time limit
    /// (Row 2252), even if a native `schedule` call is also open beside them.
    pub active_real_background_tools: BTreeMap<String, Option<String>>,
    /// Active provider-native `schedule` calls opened during this turn (in call order).
    pub active_schedule_calls: Vec<AntigravityScheduledTimer>,
    /// Timestamp (Unix ms) of the latest real turn progress (`turn_progress`) observed during this
    /// turn so schedule handover can drop one-shots and subtract cron runs that already fired while
    /// the turn stayed open.
    pub last_turn_progress_ms: u64,
    /// True once `chariox.events.yield` succeeded in this turn.
    pub yield_requested: bool,
    pub adopted_turn: bool,
}

impl std::fmt::Debug for AntigravityRuntimeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AntigravityRuntimeState")
            .field("program", &self.program)
            .field("working_directory", &self.working_directory)
            .field("session_id", &self.session_id)
            .field("active_model", &self.active_model)
            .field("active_variant", &self.active_variant)
            .field("active_mode", &self.active_mode)
            .field("active_execution_mode", &self.active_execution_mode)
            .field("active_permission_level", &self.active_permission_level)
            .field("active_prompt_request_id", &self.active_prompt_request_id)
            .field("exit_reported", &self.exit_reported)
            .finish()
    }
}

impl AntigravityRuntimeState {
    pub fn bind_output_ready(&self, run_id: String, signal: ProviderOutputReadySignal) {
        self.output_notifier.bind(run_id, signal);
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub fn allocate_request_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id += 1;
        id
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn child_pid(&self) -> u32 {
        self.child.id()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn has_process_domain(&self) -> bool {
        self.resources.is_some()
    }
}

impl Drop for AntigravityRuntimeState {
    fn drop(&mut self) {
        let domain_run = self.domain_run.take();
        stop_child(&mut self.child, domain_run.as_ref(), true);
        self.resources.take();
    }
}
