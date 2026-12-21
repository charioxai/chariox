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
use super::watchdog::AntigravityTurnWatchdog;

#[derive(Debug, Clone)]
pub(super) struct ActiveAntigravityPromptRetry {
    pub(super) prompt_blocks: Vec<Value>,
    pub(super) session_append_context: String,
    pub(super) session_append_hash: Option<String>,
    pub(super) hidden_base: Option<String>,
    pub(super) pending_hidden_base: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AntigravityRunSelection {
    pub model: Option<String>,
    pub variant: Option<String>,
}

pub(crate) struct AntigravityRuntimeBinding {
    pub state: AntigravityRuntimeState,
    pub selection: AntigravityRunSelection,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct AntigravityToolCallMeta {
    pub(super) name: String,
    pub(super) title: Value,
    pub(super) input: Value,
    pub(super) started_at_ms: u64,
    pub(super) background: bool,
    /// True once later model generation (`agent_thought_chunk` / `agent_message_chunk`) or a
    /// non-final `Stop` (`continuation-paused`) proves control already returned to the model
    /// while ACP never sent a terminal `tool_call_update` for this backgrounded tool.
    #[serde(default)]
    pub(super) superseded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) enum AntigravityTurnChunkStream {
    Output,
    Reasoning,
    Other,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct AntigravityTurnSegments {
    pub(super) output_segment: u64,
    pub(super) reasoning_segment: u64,
    pub(super) emitted_output: bool,
    pub(super) emitted_reasoning: bool,
    pub(super) last_stream: Option<AntigravityTurnChunkStream>,
}

impl AntigravityTurnSegments {
    pub(super) fn reset(&mut self) {
        *self = Self::default();
    }

    pub(super) fn next_output_merge_key(&mut self, provider_run_id: &str, turn_key: u64) -> String {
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

    pub(super) fn next_reasoning_merge_key(
        &mut self,
        provider_run_id: &str,
        turn_key: u64,
    ) -> String {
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

    pub(super) fn mark_interleaved_event(&mut self) {
        self.last_stream = Some(AntigravityTurnChunkStream::Other);
    }
}

pub struct AntigravityRuntimeState {
    pub(super) resource_unit: String,
    pub(super) bind_resource_key: bool,
    pub(super) program: String,
    pub(super) args: Vec<String>,
    pub(super) env: BTreeMap<String, String>,
    pub(super) provider_credential_env: ProviderCredentialEnvironment,
    pub(super) spawn_gate: ProviderSpawnGate,
    pub(super) env_remove: Vec<String>,
    pub(super) working_directory: Option<PathBuf>,
    pub(super) child: AntigravityChild,
    pub(super) domain_run: Option<Run>,
    pub(super) resources: Option<ProcessDomain>,
    pub(super) stdin: ChildStdin,
    pub(super) output: AntigravityOutput,
    pub(super) output_notifier: ProviderEventNotifier,
    pub(super) buffered_messages: VecDeque<Value>,
    pub(super) next_request_id: u64,
    pub(super) supports_system_prompt_append: bool,
    pub(super) session_id: Option<String>,
    pub(super) pending_resume_session_id: Option<String>,
    pub(super) session_system_prompt_hash: Option<String>,
    pub(super) delivered_hidden_base: Option<String>,
    pub(super) pending_hidden_base: Option<String>,
    pub(super) active_model: Option<String>,
    pub(super) active_variant: Option<String>,
    pub(super) active_mode: Option<String>,
    pub(super) last_context_window: Option<u64>,
    pub(super) active_prompt_accounting: Option<AccountingUsage>,
    pub(super) active_prompt_model_usage: BTreeMap<String, ModelTokenCounts>,
    pub(super) active_execution_mode: AgentExecutionMode,
    pub(super) active_permission_level: AgentPermissionLevel,
    pub(super) active_prompt_request_id: Option<u64>,
    pub(super) active_prompt_retry: Option<ActiveAntigravityPromptRetry>,
    pub(super) active_tool_ids: BTreeSet<String>,
    pub(super) turn_emitted_assistant_output: bool,
    /// Tracks output/reasoning merge-key segments within one turn so post-tool
    /// closing summaries keep a distinct merge_key below tool calls instead of
    /// folding back into earlier pre-tool prose.
    pub(super) turn_segments: AntigravityTurnSegments,
    /// `agy acp` reports a turn's backend error (an account verification check, a used-up
    /// quota) as one `\n⚠ <message>\n` text chunk and then a plain `end_turn`. Holds that
    /// message while it is the turn's last output, so the turn fails with it.
    pub(super) turn_error_banner: Option<String>,
    pub(super) turn_watchdog: AntigravityTurnWatchdog,
    pub(super) steer_rejected_while_paused_at: Option<std::time::Instant>,
    pub(super) cancel_requested_at: Option<std::time::Instant>,
    pub(super) result_number: u64,
    pub(super) stdout_closed: bool,
    pub(super) exit_reported: bool,
    pub(super) steer_channel: Option<AntigravitySteerChannel>,
    pub(crate) native_approval_origin: Option<NativeInteractionOrigin>,
    /// Metadata for tool calls observed during the active turn so `tool_call_update`
    /// keeps each call's name/input and tracks native background/subagent launches.
    pub(super) tool_calls: BTreeMap<String, AntigravityToolCallMeta>,
    pub(super) adopted_turn: bool,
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
    pub(crate) fn bind_output_ready(&self, run_id: String, signal: ProviderOutputReadySignal) {
        self.output_notifier.bind(run_id, signal);
    }

    pub(crate) fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    pub(super) fn allocate_request_id(&mut self) -> u64 {
        let id = self.next_request_id;
        self.next_request_id += 1;
        id
    }

    #[cfg(test)]
    pub(crate) fn child_pid(&self) -> u32 {
        self.child.id()
    }

    #[cfg(test)]
    pub(crate) fn has_process_domain(&self) -> bool {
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
