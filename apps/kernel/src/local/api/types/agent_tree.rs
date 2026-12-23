//! MP-08 / MP-09 / MP-10 / MP-11 A4: what a client reads of a sub-agent tree.
//! Data only: enums, ids and numbers. It carries no holder, path, card or
//! settled-by field. A failed node carries its bounded, redacted turn reason.
use super::*;

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListDescendantsRequest {
    pub session_id: String,
    pub agent_id: String,
}

/// `waiting`: blocked on a decision held by an ancestor or the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentTreeState {
    Starting,
    Running,
    Waiting,
    Idle,
    Ended,
    Error,
    TimeLimitEnded,
    Unreachable,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTreeTotals {
    pub live: u32,
    pub running: u32,
    pub needs_user: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTreeNode {
    pub agent_id: String,
    pub parent_agent_id: Option<String>,
    /// Present when the child works in another Room on this kernel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_by: Option<String>,
    pub kernel_id: Option<String>,
    pub alias: Option<String>,
    pub provider: String,
    pub model: Option<String>,
    /// The mode this node really runs in, after the limit of its parent chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_mode: Option<crate::provider::AgentExecutionMode>,
    /// The permission level this node's approvals really use, after the limit of its parent chain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_level: Option<crate::provider::AgentPermissionLevel>,
    /// The node's effective variant; omitted when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// The node's effective service tier (e.g. Fast, Ultrafast); omitted for standard speed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    /// The provider account profile the node runs under; omitted when it uses the default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_profile: Option<String>,
    /// The workspace and worktree the node works in; omitted when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
    /// The kernel that runs the node when it is not this one; omitted for a local node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_kernel_id: Option<String>,
    pub depth: u32,
    pub state: AgentTreeState,
    pub outcome: Option<crate::provider::TurnOutcomeKind>,
    /// The bounded, redacted provider reason, only while this node is in error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The user currently holds a pending decision of this node; no holder, path or card.
    pub needs_user: bool,
    pub deadline_ms: Option<u64>,
    pub created_at_ms: u64,
    /// Local 1023 (row 816): the prompt the node runs now, omitted while it has none. A client's Stop of the turn the
    /// person saw names it as `expected_prompt_id`, so a turn that ended first never cancels a successor or parked work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_prompt_id: Option<String>,
    /// The provider usage limit that stopped the node, until it is resumed or left. A sub-agent is
    /// in no Room agent list, so this is where a client reads the stop it decides on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_limit_stop: Option<crate::agent::UsageLimitStop>,
    /// What the node waits on and since when, from the same projection the Room's agent activity
    /// carries; absent while it has nothing to say (an idle or plainly running node).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liveness: Option<crate::runtime::projection::AgentLiveness>,
    /// Row 1256: true while the sub-agent is hidden from the parent's sub-agents stripe.
    /// Hidden sub-agents are never stopped and stay openable from the side panel.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
}

/// The descendants of `root` in creation order (stable); the client builds the
/// hierarchy from `parent_agent_id`. `rev` grows with every change of any tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTree {
    pub root: String,
    pub rev: u64,
    pub totals: AgentTreeTotals,
    pub nodes: Vec<AgentTreeNode>,
}
