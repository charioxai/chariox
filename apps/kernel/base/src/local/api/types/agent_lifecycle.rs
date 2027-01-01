use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AliasAgentRequest {
    pub session_id: String,
    pub agent_id: String,
    pub alias: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnAgentRequest {
    /// First prompt to admit as part of spawning the agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_task: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<crate::durable_state::agent_lifecycle::finish_notice::Notify>,
    /// Set only by the receiving kernel after admitting a peer spawn.
    #[serde(skip)]
    pub peer_spawn: Option<PeerSpawnOrigin>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_subscribe: bool,
    pub session_id: String,
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_profile: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    /// Where the provider compacts the conversation; omitted keeps the provider's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_context_tokens: Option<u64>,
    /// Lasting instructions of the new agent; see `UpdateAgentConfigRequest.instructions`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<crate::provider::AgentExecutionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_level: Option<crate::provider::AgentPermissionLevel>,
    pub worktree_id: Option<String>,
    #[serde(default)]
    pub kernel_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_placement: Option<crate::agent::GitWorktreePlacement>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub metaagent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerSpawnOrigin {
    pub kernel_id: String,
    pub owner_id: String,
    pub author_name: String,
    pub limit: crate::session::EffectiveAgentExecutionConfig,
    pub follow: Option<crate::transport::relay_peer::PeerFollow>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnAgentsRequest {
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_subscribe: bool,
    pub session_id: String,
    pub agents: Vec<SpawnAgentsRequestItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnAgentsRequestItem {
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_profile: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    /// Where the provider compacts the conversation; omitted keeps the provider's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_context_tokens: Option<u64>,
    /// Lasting instructions of the new agent; see `UpdateAgentConfigRequest.instructions`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<crate::provider::AgentExecutionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_level: Option<crate::provider::AgentPermissionLevel>,
    pub worktree_id: Option<String>,
    #[serde(default)]
    pub kernel_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_placement: Option<crate::agent::GitWorktreePlacement>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub metaagent: bool,
}

impl SpawnAgentsRequestItem {
    pub fn into_spawn_agent_request(self, session_id: String) -> SpawnAgentRequest {
        SpawnAgentRequest {
            instructions: self.instructions,
            initial_task: None,
            notify: None,
            peer_spawn: None,
            max_context_tokens: self.max_context_tokens,
            no_subscribe: false,
            session_id,
            alias: self.alias,
            provider: self.provider,
            account_profile: self.account_profile,
            model: self.model,
            effort: self.effort,
            service_tier: self.service_tier,
            execution_mode: self.execution_mode,
            permission_level: self.permission_level,
            worktree_id: self.worktree_id,
            kernel_ref: self.kernel_ref,
            slice_ref: self.slice_ref,
            worktree_placement: self.worktree_placement,
            metaagent: self.metaagent,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UndoTurnRequest {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ForkAgentRequest {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_agent_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnUndoResult {
    pub session_id: String,
    pub agent_id: String,
    pub turn_id: String,
    pub prompt_id: String,
    pub provider_run_id: String,
    pub reverted_paths: Vec<String>,
    pub path_results: Vec<crate::workspace_live_sync_journal::WorkspaceLiveSyncPathApplyResult>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveAgentToRemoteRequest {
    pub session_id: String,
    pub agent_ref: String,
    pub machine_ref: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveAgentToLocalRequest {
    #[serde(default, skip_serializing_if = "is_false")]
    pub abort_pending: bool,
    pub session_id: String,
    pub agent_ref: String,
}

/// Keeps an agent out of the Room's panes without touching its work. A run, queued prompts,
/// wakes and triggers all go on; the kernel clears the flag when the agent's last prompt finishes or it raises a decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HideAgentRequest {
    pub session_id: String,
    pub agent_id: String,
    pub hidden: bool,
}

/// Row 1256: hide or show every sub-agent below `agent_id` in kernel state without stopping or
/// deleting any of them. Seen by every client through `ListDescendants` (`AgentTreeNode.hidden`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HideSubAgentsRequest {
    pub session_id: String,
    pub agent_id: String,
    pub hidden: bool,
}

/// Only the user moves an agent in the tree. `parent_agent_id: None` makes it a
/// root of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetAgentParentRequest {
    pub session_id: String,
    pub agent_id: String,
    #[serde(default)]
    pub parent_agent_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestroyAgentRequest {
    pub session_id: String,
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeleteFinishedAgentsRequest {
    pub session_id: String,
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FinishedCleanupAgent {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptCleanupAgent {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    pub session_id: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusAgentRequest {
    pub session_id: String,
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcknowledgeAgentOutputSeenRequest {
    pub session_id: String,
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CycleAgentFocusRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListAgentsRequest {
    pub session_id: String,
}
