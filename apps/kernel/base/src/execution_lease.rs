use serde::{Deserialize, Serialize};

use crate::session::{unix_epoch_ms, DEFAULT_LOCAL_USER_ID};

fn default_lease_owner_user_id() -> String {
    DEFAULT_LOCAL_USER_ID.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionLease {
    pub id: String,
    pub home_kernel_id: String,
    pub home_session_id: String,
    pub home_agent_id: String,
    #[serde(default)]
    pub home_agent_metaagent: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub works_for_a_guest: bool,
    #[serde(default = "default_lease_owner_user_id")]
    pub owner_user_id: String,
    pub worker_kernel_id: String,
    pub machine_id: String,
    pub created_at_ms: u64,
    pub last_heartbeat_at_ms: u64,
}

impl ExecutionLease {
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing new operation signature and explicit context arguments"
    )]
    pub fn new(
        id: String,
        home_kernel_id: String,
        home_session_id: String,
        home_agent_id: String,
        home_agent_metaagent: bool,
        owner_user_id: String,
        worker_kernel_id: String,
        machine_id: String,
    ) -> Self {
        let now = unix_epoch_ms();
        Self {
            id,
            home_kernel_id,
            home_session_id,
            home_agent_id,
            home_agent_metaagent,
            works_for_a_guest: false,
            owner_user_id,
            worker_kernel_id,
            machine_id,
            created_at_ms: now,
            last_heartbeat_at_ms: now,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeasedAgent {
    pub id: String,
    pub lease_id: String,
    pub home_agent_id: String,
    pub provider: String,
    pub account_profile: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    pub execution_mode: Option<crate::provider::AgentExecutionMode>,
    pub permission_level: Option<crate::provider::AgentPermissionLevel>,
    pub backing_session_id: String,
    pub backing_agent_id: String,
    pub backing_attachment_id: String,
    /// The checkout the worker created for this agent, so the home can name the folder the agent
    /// runs in; absent when the agent runs in the folder it was given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_worktree_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projected_prompt_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub projected_completion_keys: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    // Legacy relay field. Worker-local durable cursors replace this cache;
    // any old keys are migrated on the first projection drain.
    pub projected_output_history_keys: Vec<String>,
    #[serde(skip)]
    pub projected_provider_run: Option<(String, crate::provider::ProviderRunState)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_home_prompt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_home_prompt_started_at_ms: Option<u64>,
    /// When a prompt that waited behind another turn became the active one. Its creation time above identifies it;
    /// an answer recorded before this moment belongs to the turn before it.
    #[serde(skip)]
    pub active_home_prompt_promoted_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applied_home_steer_ids: Vec<String>,
    /// In-memory projection of exact queued-steer receipts retained for wire
    /// compatibility. DurableKernelStateStore is authoritative across worker
    /// restarts so the home can reconcile a lost relay reply without replay.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub home_steer_receipts: Vec<LeasedPromptSteerReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replayable_completion: Option<LeasedCompletionReplay>,
    /// The home's name resolution for a `$name` typed in this agent's native composer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skill_names: Option<crate::skill::leased_names::LeasedSkillNames>,
    /// The catalog revision `skill_names` was last set from, also when it is empty.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skill_view_revision: u64,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeasedPromptSteerReceiptPhase {
    Dispatching,
    Accepted,
    Rejected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeasedPromptSteerReceipt {
    pub steer_id: String,
    pub target_home_prompt_id: String,
    pub worker_provider_run_id: String,
    pub execution_lease_id: String,
    pub phase: LeasedPromptSteerReceiptPhase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeasedCompletionReplay {
    pub provider_run_id: String,
    pub message_id: String,
    pub completed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_prompt_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_termination: Option<crate::provider::ProviderRunTermination>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<crate::provider::TurnOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteWorkflowTurnContext {
    pub home_kernel_id: String,
    pub home_session_id: String,
    pub home_agent_id: String,
    pub workflow_run_id: String,
    pub workflow_node_run_id: String,
    pub delivery_token: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeasedWorkflowTurnBinding {
    pub leased_agent_id: String,
    pub provider_run_id: String,
    /// Home/backing prompt that owns this context. Multiple queued prompts may
    /// share one provider run, so the provider run is not a sufficient key.
    pub home_prompt_id: String,
    /// Prompt id in the worker/session queue. This is the stable promotion key
    /// even though the queue item is not marked with a workflow source.
    pub backing_prompt_id: String,
    pub context: RemoteWorkflowTurnContext,
}

/// A home steer attached to a queued backing prompt while its worker provider
/// run is still `Starting`. Kept in worker-local state (and hot-reload
/// handover) so its durable receipt stays `Dispatching` until the promoted turn
/// is actually dispatched (`Accepted`) or dropped/stopped (`Rejected`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueuedLeasedPromptSteer {
    pub leased_agent_id: String,
    pub backing_prompt_id: String,
    pub backing_prompt_created_at_ms: u64,
    pub steer_id: String,
    pub target_home_prompt_id: String,
    pub worker_provider_run_id: String,
}

impl LeasedAgent {
    #[allow(clippy::too_many_arguments)]
    #[allow(
        clippy::too_many_arguments,
        reason = "Preserve the existing new operation signature and explicit context arguments"
    )]
    pub fn new(
        id: String,
        lease_id: String,
        home_agent_id: String,
        provider: String,
        account_profile: String,
        model: Option<String>,
        effort: Option<String>,
        execution_mode: Option<crate::provider::AgentExecutionMode>,
        permission_level: Option<crate::provider::AgentPermissionLevel>,
        backing_session_id: String,
        backing_agent_id: String,
        backing_attachment_id: String,
    ) -> Self {
        Self {
            id,
            lease_id,
            home_agent_id,
            provider,
            account_profile,
            model,
            effort,
            service_tier: None,
            execution_mode,
            permission_level,
            backing_session_id,
            backing_agent_id,
            backing_attachment_id,
            created_worktree_id: None,
            projected_prompt_ids: Vec::new(),
            projected_completion_keys: Vec::new(),
            projected_output_history_keys: Vec::new(),
            projected_provider_run: None,
            active_home_prompt_id: None,
            active_home_prompt_started_at_ms: None,
            active_home_prompt_promoted_at_ms: None,
            applied_home_steer_ids: Vec::new(),
            home_steer_receipts: Vec::new(),
            replayable_completion: None,
            skill_names: None,
            skill_view_revision: 0,
            created_at_ms: unix_epoch_ms(),
        }
    }
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}
