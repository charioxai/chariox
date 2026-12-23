use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ChildStdin;

use serde_json::Value;

use super::handover::AdoptedTurn;
use super::process::{ClaudeOutput, ClaudeRuntimeProcess};
use super::watchdog::ClaudeTurnWatchdog;
use super::{AgentExecutionMode, AgentPermissionLevel};
use crate::provider::claude::ClaudeMcpConfigFile;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClaudeRunSelection {
    pub model: Option<String>,
    pub variant: Option<String>,
}

pub(crate) struct ClaudeRuntimeBinding {
    pub state: ClaudeRuntimeState,
    pub selection: ClaudeRunSelection,
}

pub struct ClaudeRuntimeState {
    // Keep this generation's actual run available after its registry entry retires.
    pub(super) run_context: crate::provider::RuntimeProviderRun,
    pub(super) program: String,
    pub(super) args: Vec<String>,
    pub(super) env: BTreeMap<String, String>,
    pub(super) provider_credential_env: crate::provider::ProviderCredentialEnvironment,
    pub(super) env_remove: Vec<String>,
    pub(super) working_directory: Option<PathBuf>,
    pub(super) context_file: Option<PathBuf>,
    /// The run base the conversation already holds. Claude keeps hook context in
    /// its history, so it is sent again only after a restart or a compaction.
    pub(super) delivered_hidden_base: Option<String>,
    pub(super) settings_file: Option<PathBuf>,
    pub(super) usage_file: Option<PathBuf>,
    pub(super) last_usage_file_contents: Option<String>,
    pub(super) mcp_config_file: Option<ClaudeMcpConfigFile>,
    pub(super) child: ClaudeRuntimeProcess,
    /// A replacement child starts through the same gate as the first one.
    pub(super) spawn_gate: crate::provider::ProviderSpawnGate,
    pub(super) resources: Option<crate::runtime::process_resources::ProcessDomain>,
    // Shared with the actor registry while the runtime state is leased for I/O.
    pub(super) process_identity: crate::runtime::kernel_access::process::ProcessIdentitySlot,
    // When this child started (Unix ms); None for a handed-over child.
    pub(super) child_started_at_ms: Option<u64>,
    // Only the run's own runtime moves the run's process start, never a utility child.
    pub(super) run_process_start: Option<crate::provider::ProcessStart>,
    pub(super) stdin: ChildStdin,
    pub(super) output: ClaudeOutput,
    pub(super) pending_cancelled_output: Vec<crate::provider::ProviderPromptSignalBatch>,
    pub(in crate::provider) output_notifier: crate::provider::output_ready::ProviderEventNotifier,
    pub(super) active_model: String,
    pub(super) active_variant: Option<String>,
    pub(super) active_execution_mode: AgentExecutionMode,
    pub(super) active_permission_level: AgentPermissionLevel,
    pub(super) session_id: Option<String>,
    // Most recent API call input, independent of turn-wide billed usage.
    pub(super) last_context_tokens: Option<u64>,
    pub(super) last_context_window: Option<u64>,
    /// The compactions this run has had, so one row follows each from start to end.
    pub(super) compactions: u64,
    pub(super) compaction_started_at_ms: Option<u64>,
    /// Rows settled outside a message of the stream (a restart cut a compaction off): the next drain sends them.
    pub(super) unsent_chunks: Vec<crate::provider::ProviderPromptChunk>,
    pub(super) observed_context_model: Option<String>,
    pub(super) main_stream_has_context: bool,
    pub(super) active_stream_message_id: Option<String>,
    pub(super) active_turn_id: Option<String>,
    pub(super) active_prompt_message: Option<Value>,
    /// The active turn is one Claude started on its own: no prompt was written for it.
    pub(super) own_turn: bool,
    /// The active message is a steer into Claude's own turn, with no prompt of its own behind it.
    pub(super) steers_own_turn: bool,
    /// A completed background task can open its notification turn after a prompt was written.
    pub(super) background_notification_pending: bool,
    pub(super) turn_watchdog: ClaudeTurnWatchdog,
    pub(super) cancelled_turn_pending_settlement: bool,
    /// Set when Claude's `init` reports that the Chariox MCP server did not
    /// connect: the turn would run without the agent's tools.
    pub(super) runtime_tools_unavailable: Option<String>,
    pub(super) next_turn_number: u64,
    pub(super) result_number: u64,
    pub(super) emitted_text_by_block: BTreeMap<String, String>,
    pub(super) tool_transcript: super::tool_transcript::ClaudeToolTranscript,
    pub(super) completed_text_blocks: BTreeSet<String>,
    pub(super) exit_reported: bool,
    /// True after the idle reaper intentionally stopped the resident CLI process
    /// so the next prompt respawns it seamlessly with `--resume`.
    pub(super) process_parked: bool,
    // Set when this program adopted a turn from the previous one (hot reload).
    pub(super) adopted_turn: Option<AdoptedTurn>,
    /// How much of the prompt hook's event file the kernel has already read.
    pub(super) hook_events_offset: u64,
}

impl std::fmt::Debug for ClaudeRuntimeState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClaudeRuntimeState")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("working_directory", &self.working_directory)
            .field("context_file", &self.context_file)
            .field("settings_file", &self.settings_file)
            .field("usage_file", &self.usage_file)
            .field(
                "mcp_config_file",
                &self.mcp_config_file.as_ref().map(ClaudeMcpConfigFile::path),
            )
            .field("active_model", &self.active_model)
            .field("active_variant", &self.active_variant)
            .field("active_execution_mode", &self.active_execution_mode)
            .field("active_permission_level", &self.active_permission_level)
            .field("session_id", &self.session_id)
            .field("active_stream_message_id", &self.active_stream_message_id)
            .field("active_turn_id", &self.active_turn_id)
            .field("turn_watchdog", &self.turn_watchdog)
            .field(
                "cancelled_turn_pending_settlement",
                &self.cancelled_turn_pending_settlement,
            )
            .field("next_turn_number", &self.next_turn_number)
            .field("result_number", &self.result_number)
            .field(
                "emitted_text_lengths_by_block",
                &self
                    .emitted_text_by_block
                    .iter()
                    .map(|(key, text)| (key, text.len()))
                    .collect::<BTreeMap<_, _>>(),
            )
            .field("completed_text_blocks", &self.completed_text_blocks)
            .field("exit_reported", &self.exit_reported)
            .field("process_parked", &self.process_parked)
            .finish()
    }
}

impl ClaudeRuntimeState {
    /// A utility child of this run starts through the run's own gate.
    pub(crate) fn spawn_gate(&self) -> &crate::provider::ProviderSpawnGate {
        &self.spawn_gate
    }

    pub(crate) fn metadata_discovery_credentials(
        &self,
    ) -> crate::provider::ProviderCredentialEnvironment {
        let mut selected = crate::provider::ProviderCredentialEnvironment::default();
        for (name, value) in self.provider_credential_env.iter() {
            if matches!(name, "ANTHROPIC_API_KEY" | "CLAUDE_CODE_OAUTH_TOKEN") {
                selected.insert(name, zeroize::Zeroizing::new(value.to_string()));
            }
        }
        selected
    }

    pub(crate) fn bind_run_process_start(&mut self, start: crate::provider::ProcessStart) {
        if let Some(started_at_ms) = self.child_started_at_ms {
            start.record(started_at_ms);
        }
        self.run_process_start = Some(start);
    }

    pub(crate) fn owned_process(&self) -> ClaudeRuntimeProcess {
        self.child.clone()
    }

    pub(crate) fn process_identity_slot(
        &self,
    ) -> crate::runtime::kernel_access::process::ProcessIdentitySlot {
        self.process_identity.clone()
    }

    pub(crate) fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }

    /// No prompt was ever written to this run's process.
    pub(crate) fn took_no_turn(&self) -> bool {
        self.next_turn_number == 1
    }

    pub(crate) fn is_process_parked(&self) -> bool {
        self.process_parked
    }
}

impl Drop for ClaudeRuntimeState {
    fn drop(&mut self) {
        self.child.retire();
    }
}
