use super::*;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListRoomListSessionsRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inventory_version: Option<String>,
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomListSessionPage {
    pub sessions: Vec<RoomListSessionSummary>,
    pub total: usize,
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetRoomListSnapshotRequest;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomListLaunchTarget {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_state: Option<String>,
    /// Whether a `git` executable runs on this kernel's machine.
    #[serde(default)]
    pub git_available: bool,
    pub workspace_id: String,
    pub worktree_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoomListGitCredentialSummary {
    pub credential_id: String,
    pub hostname: String,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomListSnapshot {
    pub schema_version: u32,
    pub inventory_version: String,
    pub structural_version: String,
    pub activity_revision: String,
    pub generated_at_ms: u64,
    pub sessions: Vec<RoomListSessionSummary>,
    #[serde(default)]
    pub sessions_total: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions_next_cursor: Option<String>,
    #[serde(default)]
    pub projects: Vec<RoomListProjectSummary>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub external_provider_sessions: Vec<ExternalProviderSessionRecord>,
    #[serde(default)]
    pub external_provider_sessions_has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_provider_sessions_next_cursor: Option<String>,
    pub relay_status: RelayStatus,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_machines: Vec<RemoteMachineRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remote_kernels: Vec<RelayKernelPresence>,
    #[serde(default)]
    pub terminals: Vec<TerminalRecord>,
    pub launch_target: Option<RoomListLaunchTarget>,
    #[serde(default)]
    pub provider_accounts: Vec<crate::account_profile::ProviderAccountProfile>,
    #[serde(default)]
    pub git_credentials: Vec<RoomListGitCredentialSummary>,
    /// Row 1134: the person's assistants on this machine. Their threads' Rooms are never in `sessions`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assistants: Vec<AssistantView>,
    /// Row 2739: newest time the person cleared their default assistant on this machine (independent of any assistant Room).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assistant_default_cleared_at_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomListSessionSummary {
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_at_ms: Option<u64>,
    pub id: String,
    pub project_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_state: Option<String>,
    pub workspace_id: String,
    pub worktree_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_live_sync_mode: Option<crate::config::WorkspaceLiveSyncMode>,
    pub created_at_ms: u64,
    pub last_activity_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt_sent_at_ms: Option<u64>,
    pub status: crate::session::SessionStatus,
    pub connected_cli_count: usize,
    #[serde(default)]
    pub joined_collaborator_count: usize,
    #[serde(default)]
    pub pending_collaboration_invite_count: usize,
    #[serde(default)]
    pub activity: RoomListSessionActivitySummary,
    #[serde(default)]
    pub agents: Vec<RoomListAgentSummary>,
    #[serde(default)]
    pub workflows: Vec<RoomListWorkflowSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomListProjectSummary {
    pub id: String,
    pub owner_user_id: String,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspace_ids: Vec<String>,
    pub name: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_at_ms: Option<u64>,
    pub kind: crate::session::RuntimeProjectKind,
    pub status: crate::session::RuntimeProjectStatus,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at_ms: Option<u64>,
    pub session_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_session_activity_at_ms: Option<u64>,
    #[serde(default)]
    pub joined_collaborator_count: usize,
    #[serde(default)]
    pub pending_collaboration_invite_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomListSessionActivitySummary {
    #[serde(default, skip_serializing_if = "crate::session::is_zero")]
    pub pending_interaction_count: usize,
    pub agent_count: usize,
    pub working_agent_count: usize,
    pub active_prompt_count: usize,
    pub queued_prompt_count: usize,
    pub error_agent_count: usize,
    #[serde(default, skip_serializing_if = "crate::session::is_zero")]
    pub remote_agent_count: usize,
    #[serde(default, skip_serializing_if = "crate::session::is_zero")]
    pub missing_worker_provider_run_count: usize,
    #[serde(default, skip_serializing_if = "crate::session::is_zero")]
    pub home_proxy_agent_count: usize,
    #[serde(default, skip_serializing_if = "crate::session::is_zero")]
    pub remote_extension_sync_issue_count: usize,
    #[serde(default, skip_serializing_if = "crate::session::is_zero")]
    pub remote_extension_pending_revoke_count: usize,
    #[serde(default, skip_serializing_if = "crate::session::is_zero")]
    pub unread_idle_agent_count: usize,
    /// Agents that are not working and have armed waits or events.
    #[serde(default, skip_serializing_if = "crate::session::is_zero")]
    pub waiting_agent_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomListItemActivitySummary {
    pub working: bool,
    pub active_prompt_count: usize,
    pub queued_prompt_count: usize,
    pub error: bool,
    #[serde(default, skip_serializing_if = "crate::session::is_false")]
    pub unread_idle_output: bool,
    /// No turn runs and the agent is registered for an event the kernel controls (a timer, a wake,
    /// a subscription, the person's answer on a card) that will wake it.
    #[serde(default, skip_serializing_if = "crate::session::is_false")]
    pub waiting: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomListAgentSummary {
    pub id: String,
    pub agent_ref: String,
    /// The owner hid the agent from the Room's panes; its work goes on.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub hidden: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    pub created_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt_sent_at_ms: Option<u64>,
    pub provider: String,
    pub account_profile: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission: Option<String>,
    pub workspace_id: String,
    pub worktree_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_label: Option<String>,
    pub runtime_placement: RoomListAgentRuntimePlacement,
    #[serde(default)]
    pub extension_grants: Vec<crate::extension::ExtensionGrant>,
    #[serde(default)]
    pub activity: RoomListItemActivitySummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metaagent_event_counts: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomListAgentRuntimePlacement {
    pub kernel_id: String,
    pub machine_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slice_display_endpoint: Option<crate::slice::SliceDisplayEndpoint>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomListWorkflowSummary {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub created_at_ms: u64,
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas_layout: Option<WorkflowCanvasLayout>,
    #[serde(default)]
    pub activity: RoomListItemActivitySummary,
    #[serde(default)]
    pub nodes: Vec<RoomListWorkflowNodeSummary>,
    #[serde(default)]
    pub edges: Vec<RoomListWorkflowEdgeSummary>,
    #[serde(default)]
    pub endpoints: Vec<RoomListWorkflowEndpointSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomListWorkflowNodeSummary {
    pub id: String,
    pub agent_id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub wait_for_all_inputs: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomListWorkflowEdgeSummary {
    pub id: String,
    pub from_node_id: String,
    pub to_node_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomListWorkflowEndpointSummary {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    pub entry_node_id: String,
}
