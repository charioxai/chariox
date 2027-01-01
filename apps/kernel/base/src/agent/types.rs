// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
use serde::{Deserialize, Serialize};

use crate::extension::{ExtensionGrant, ExtensionKind, RemoteExtensionManifestSyncStatus};
use crate::provider::{
    AgentExecutionMode, AgentPermissionLevel, ExternalProviderImportMetadata, ProviderResumeState,
};
use crate::session::DEFAULT_LOCAL_USER_ID;

/// The shortest step between two event-driven liveness stamps of one agent.
const ACTIVITY_COALESCE_MS: u64 = 3_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteAgentBinding {
    pub worker_kernel_id: String,
    pub worker_machine_id: String,
    pub execution_lease_id: String,
    pub leased_agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_worker_provider_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_peer_protocol_version: Option<u32>,
    /// The folder the worker runs this agent in, so a binding renewed after
    /// the worker restarts keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_worktree_id: Option<String>,
}

impl RemoteAgentBinding {
    pub fn relay_peer_protocol_compatible(&self) -> bool {
        self.relay_peer_protocol_version.is_some_and(|version| {
            version >= crate::transport::relay_peer::MINIMUM_RELAY_PEER_RUNTIME_VERSION
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GitWorktreePlacement {
    pub target_directory: Option<String>,
    pub branch: Option<String>,
    pub from_ref: Option<String>,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentState {
    Idle,
    Working,
    Focused,
    Error,
}

impl AgentState {
    pub fn with_focus(self, focused: bool) -> Self {
        match self {
            Self::Working | Self::Error => self,
            Self::Idle | Self::Focused => {
                if focused {
                    Self::Focused
                } else {
                    Self::Idle
                }
            }
        }
    }
}

#[derive(Debug, Copy, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    #[default]
    Standard,
    Meta,
}

#[derive(Debug, Copy, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentOperatingMode {
    #[default]
    Regular,
    Meta,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaModeState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    task_id: Option<String>,
    activated_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    baseline_execution_mode_override: Option<AgentExecutionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    baseline_permission_level_override: Option<AgentPermissionLevel>,
}

impl MetaModeState {
    pub fn new(
        task_id: Option<String>,
        baseline_execution_mode_override: Option<AgentExecutionMode>,
        baseline_permission_level_override: Option<AgentPermissionLevel>,
    ) -> Self {
        Self {
            task_id,
            activated_at_ms: crate::session::unix_epoch_ms(),
            baseline_execution_mode_override,
            baseline_permission_level_override,
        }
    }

    pub fn task_id(&self) -> Option<&str> {
        self.task_id.as_deref()
    }

    pub fn activated_at_ms(&self) -> u64 {
        self.activated_at_ms
    }

    pub fn baseline_execution_mode_override(&self) -> Option<AgentExecutionMode> {
        self.baseline_execution_mode_override
    }

    pub fn baseline_permission_level_override(&self) -> Option<AgentPermissionLevel> {
        self.baseline_permission_level_override
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GridPosition {
    pub row: u32,
    pub col: u32,
    pub row_span: u32,
    pub col_span: u32,
}

/// Where an agent stopped by the provider's usage limit stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UsageLimitStopState {
    /// The person decides whether the kernel resumes the turn.
    Asking,
    /// The kernel goes on with the turn at `at_ms`.
    Armed { at_ms: u64 },
    /// The kernel took the resume at `since_ms`; `sent` is set once the turn was admitted, so a
    /// kernel that went away before that finds the claim again and sends it.
    Resuming {
        since_ms: u64,
        #[serde(default)]
        sent: bool,
    },
    /// The person left it stopped.
    Declined,
}

/// An agent whose turn ended on the provider's usage limit, until it is resumed or left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageLimitStop {
    /// The stopped turn.
    pub prompt_id: String,
    pub provider: String,
    /// The account that ran out, by profile id and by name.
    pub account_profile: String,
    pub account_label: String,
    pub stopped_at_ms: u64,
    /// When the provider says usage is back; absent when it named no time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumes_at_ms: Option<u64>,
    /// Resumes the provider refused again.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub refused: u32,
    pub state: UsageLimitStopState,
}

impl UsageLimitStop {
    pub const DECISION_PREFIX: &str = "usage-limit-";

    pub fn reset_reached(&self, now_ms: u64) -> bool {
        self.refused == 0 && self.resumes_at_ms.is_some_and(|reset| reset <= now_ms)
    }
}

fn is_zero(value: &u32) -> bool {
    *value == 0
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSubstituteProfile {
    pub provider: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    /// Provider account profile used when launching this substitute. `None`
    /// keeps the historical default-account behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kernel_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<String>,
}

impl AgentSubstituteProfile {
    pub fn new(
        provider: impl Into<String>,
        model: impl Into<String>,
        variant: Option<String>,
    ) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            variant,
            account_profile: None,
            kernel_id: None,
            worktree_id: None,
        }
    }

    pub fn with_account_profile(mut self, account_profile: Option<String>) -> Self {
        self.account_profile = normalize_optional_profile(account_profile);
        self
    }

    pub fn with_kernel_id(mut self, kernel_id: Option<String>) -> Self {
        self.kernel_id = kernel_id;
        self
    }

    pub fn with_worktree_id(mut self, worktree_id: Option<String>) -> Self {
        self.worktree_id = worktree_id;
        self
    }
}

fn normalize_optional_profile(value: Option<String>) -> Option<String> {
    value.and_then(|value| {
        let trimmed = value.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    })
}

impl GridPosition {
    pub fn new(row: u32, col: u32, row_span: u32, col_span: u32) -> Self {
        Self {
            row,
            col,
            row_span,
            col_span,
        }
    }
}

/// Names an agent. Local only for now: a remote parent adds its kernel id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRef {
    agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    room_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    started_by: Option<String>,
}

impl AgentRef {
    pub fn local(agent_id: impl Into<String>) -> Self {
        Self {
            agent_id: agent_id.into(),
            room_id: None,
            started_by: None,
        }
    }

    pub fn for_child(parent: &AgentInstance, child_room: &str) -> Self {
        if parent.session_id() == child_room {
            return Self::local(parent.id());
        }
        Self {
            agent_id: parent.id().to_owned(),
            room_id: Some(parent.session_id().to_owned()),
            started_by: Some(parent.alias().unwrap_or(parent.agent_ref()).to_owned()),
        }
    }

    pub fn agent_id(&self) -> &str {
        &self.agent_id
    }
}

/// Where an agent named an account that is gone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AccountFallback {
    pub current: bool,
    pub planned: bool,
    pub substitute: bool,
}

/// A validated provider profile waiting for the agent's turn to settle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAgentProfile {
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    pub account_profile: String,
}

/// Serialized through `AgentInstance::serialize`/`deserialize` (derived with
/// `remote = "Self"`) so loading can migrate retired sticky-substitution state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(remote = "Self")]
pub struct AgentInstance {
    id: String,
    agent_ref: String,
    session_id: String,
    #[serde(default = "default_agent_owner_user_id")]
    owner_user_id: String,
    /// The one edge of the agent tree: set when a parent spawns the agent or
    /// by the user, never by an agent. Control follows it down to every depth.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parent_agent_id: Option<AgentRef>,
    /// The parent's command id of the spawn that created this agent, or the
    /// peer spawn request of another kernel, so a retried spawn finds the same
    /// agent instead of creating another. Every agent a parent spawned has one;
    /// an agent a person created never does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    spawn_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    peer_spawn_limit: Option<crate::session::EffectiveAgentExecutionConfig>,
    /// Protocol 1079: it answers one visitor of a trigger's page and has a visitor's limits for life.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    answers_visitor: bool,
    /// An agent started it in a turn that a guest of the Room wrote in. It stays the guest's for its whole life: it gets
    /// no words of the owner's calls, and what it sends counts as the guest's (decision 221).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    works_for_a_guest: bool,
    #[serde(default)]
    role: AgentRole,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    meta_mode: Option<MetaModeState>,
    alias: Option<String>,
    provider: String,
    model: Option<String>,
    effort: Option<String>,
    /// True while an inherited room/parent preset effort is awaiting first-prompt catalog resolution.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    effort_inherited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    service_tier: Option<String>,
    /// True while an inherited room-default tier is awaiting worker resolution during remote spawn.
    #[serde(skip)]
    service_tier_inherited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_profile: Option<PendingAgentProfile>,
    /// Where the provider compacts the conversation; none leaves the provider's default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_context_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    execution_mode_override: Option<AgentExecutionMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    permission_level_override: Option<AgentPermissionLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workspace_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    worktree_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_execution: Option<RemoteAgentBinding>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    agent_move: Option<crate::agent_move::AgentMoveStatus>,
    #[serde(
        default,
        skip_serializing_if = "ProviderResumeState::is_serialization_empty"
    )]
    provider_resume_state: ProviderResumeState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    failed_requests: Vec<super::FailedRequest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    external_provider_import: Option<ExternalProviderImportMetadata>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    extension_grants: Vec<ExtensionGrant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    remote_extension_manifest_sync: Option<RemoteExtensionManifestSyncStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    substitutes: Vec<AgentSubstituteProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    substitution_timeout_ms: Option<u64>,
    /// The person raised this agent's mode or permission level above what the agent above it
    /// allows; the person's choice then holds against that agent's limit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    parent_limit_waived: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    usage_limit_stop: Option<UsageLimitStop>,
    #[serde(
        default = "default_visible_in_freeform",
        skip_serializing_if = "is_default_visible_in_freeform"
    )]
    visible_in_freeform: bool,
    #[serde(default)]
    archived: bool,
    /// Kept out of the Room's panes by the owner while its work goes on; the kernel clears it when the
    /// agent's last active or queued prompt finishes, so every client sees the agent come back.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    hidden: bool,
    state: AgentState,
    is_processing: bool,
    position: GridPosition,
    created_at_ms: u64,
    last_activity_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_prompt_sent_at_ms: Option<u64>,
}

impl AgentInstance {
    /// The worker already knows the agent by the draft's id.
    pub fn take_identity(&mut self, draft: &Self) {
        self.id.clone_from(&draft.id);
        self.agent_ref.clone_from(&draft.agent_ref);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: impl Into<String>,
        agent_ref: impl Into<String>,
        session_id: impl Into<String>,
        alias: Option<String>,
        provider: impl Into<String>,
        model: Option<String>,
        effort: Option<String>,
        worktree_id: Option<String>,
        position: GridPosition,
    ) -> Self {
        let now = crate::session::unix_epoch_ms();
        Self {
            id: id.into(),
            agent_ref: agent_ref.into(),
            session_id: session_id.into(),
            owner_user_id: default_agent_owner_user_id(),
            parent_agent_id: None,
            spawn_key: None,
            peer_spawn_limit: None,
            answers_visitor: false,
            works_for_a_guest: false,
            role: AgentRole::Standard,
            meta_mode: None,
            alias,
            provider: provider.into(),
            model,
            effort,
            effort_inherited: false,
            service_tier: None,
            service_tier_inherited: false,
            pending_profile: None,
            max_context_tokens: None,
            account_profile: None,
            execution_mode_override: None,
            permission_level_override: None,
            workspace_id: None,
            worktree_id,
            remote_execution: None,
            agent_move: None,
            provider_resume_state: ProviderResumeState::default(),
            failed_requests: Vec::new(),
            external_provider_import: None,
            extension_grants: Vec::new(),
            remote_extension_manifest_sync: None,
            substitutes: Vec::new(),
            substitution_timeout_ms: None,
            parent_limit_waived: false,
            usage_limit_stop: None,
            visible_in_freeform: true,
            archived: false,
            hidden: false,
            state: AgentState::Idle,
            is_processing: false,
            position,
            created_at_ms: now,
            last_activity_at_ms: now,
            last_prompt_sent_at_ms: None,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn agent_ref(&self) -> &str {
        &self.agent_ref
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn owner_user_id(&self) -> &str {
        &self.owner_user_id
    }

    pub fn parent_agent_id(&self) -> Option<&str> {
        self.parent_agent_id.as_ref().map(AgentRef::agent_id)
    }

    pub fn parent_room_id(&self) -> Option<&str> {
        self.parent_agent_id.as_ref()?.room_id.as_deref()
    }

    /// A child placed in another Room is visible in its destination Room.
    pub fn is_room_agent(&self) -> bool {
        self.parent_agent_id.is_none() || self.parent_room_id().is_some()
    }

    pub fn is_sub_agent(&self) -> bool {
        self.parent_agent_id.is_some()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_created_at_ms_for_test(&mut self, at_ms: u64) {
        self.created_at_ms = at_ms;
    }

    pub fn spawn_key(&self) -> Option<&str> {
        self.spawn_key.as_deref()
    }

    pub fn set_spawn_key(&mut self, key: Option<String>) {
        self.spawn_key = key;
    }

    pub fn peer_spawn_limit(&self) -> Option<crate::session::EffectiveAgentExecutionConfig> {
        self.peer_spawn_limit
    }

    pub fn answers_visitor(&self) -> bool {
        self.answers_visitor
    }

    /// What a stranger asked this agent stays in this agent: another one that got its request or
    /// its conversation would not be kept to a visitor's place.
    pub fn refuse_copy_of_visitors_agent(
        &self,
        operation: &'static str,
    ) -> Result<(), crate::error::DaemonError> {
        if !self.answers_visitor {
            return Ok(());
        }
        Err(crate::error::DaemonError::LocalTransport {
            operation,
            message: "This agent answers a visitor of a page, so its work cannot go on in another agent or on another computer. Resume or cancel it; when it is deleted, the visitor's next request starts a new one.".into(),
        })
    }

    pub fn set_answers_visitor(&mut self, answers_visitor: bool) {
        self.answers_visitor = answers_visitor;
    }

    pub fn works_for_a_guest(&self) -> bool {
        self.works_for_a_guest
    }

    pub fn set_works_for_a_guest(&mut self, works: bool) {
        self.works_for_a_guest = works;
    }

    pub fn set_peer_spawn_limit(
        &mut self,
        limit: Option<crate::session::EffectiveAgentExecutionConfig>,
    ) {
        self.peer_spawn_limit = limit;
    }

    /// Only spawning and `SetAgentParent` (the owner, or an agent with the owner's reach) call
    /// this.
    pub fn set_parent_agent(&mut self, parent: Option<AgentRef>) {
        self.parent_agent_id = parent;
    }

    pub fn role(&self) -> AgentRole {
        self.role
    }

    pub fn operating_mode(&self) -> AgentOperatingMode {
        if self.meta_mode.is_some() {
            AgentOperatingMode::Meta
        } else {
            AgentOperatingMode::Regular
        }
    }

    pub fn meta_mode(&self) -> Option<&MetaModeState> {
        self.meta_mode.as_ref()
    }

    pub fn is_metaagent(&self) -> bool {
        self.meta_mode.is_some()
    }

    pub fn alias(&self) -> Option<&str> {
        self.alias.as_deref()
    }

    pub fn provider(&self) -> &str {
        &self.provider
    }

    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    pub fn effort(&self) -> Option<&str> {
        self.effort.as_deref()
    }

    pub fn effort_inherited(&self) -> bool {
        self.effort_inherited
    }

    pub fn service_tier(&self) -> Option<&str> {
        self.service_tier.as_deref()
    }

    pub fn service_tier_inherited(&self) -> bool {
        self.service_tier_inherited
    }

    pub fn max_context_tokens(&self) -> Option<u64> {
        self.max_context_tokens
    }

    pub fn account_profile(&self) -> Option<&str> {
        self.account_profile.as_deref()
    }

    pub fn provider_account_profile(&self) -> &str {
        self.account_profile.as_deref().unwrap_or("default")
    }

    pub fn execution_mode_override(&self) -> Option<AgentExecutionMode> {
        self.execution_mode_override
    }

    pub fn permission_level_override(&self) -> Option<AgentPermissionLevel> {
        self.permission_level_override
    }

    pub fn workspace_id(&self) -> Option<&str> {
        self.workspace_id.as_deref()
    }

    pub fn worktree_id(&self) -> Option<&str> {
        self.worktree_id.as_deref()
    }

    pub fn remote_execution(&self) -> Option<&RemoteAgentBinding> {
        self.remote_execution.as_ref()
    }

    pub fn agent_move(&self) -> Option<&crate::agent_move::AgentMoveStatus> {
        self.agent_move.as_ref()
    }

    pub fn set_agent_move(&mut self, status: Option<crate::agent_move::AgentMoveStatus>) {
        self.agent_move = status;
    }

    pub fn provider_resume_state(&self) -> &ProviderResumeState {
        &self.provider_resume_state
    }

    pub fn failed_requests(&self) -> &[super::FailedRequest] {
        &self.failed_requests
    }

    pub fn external_provider_import(&self) -> Option<&ExternalProviderImportMetadata> {
        self.external_provider_import.as_ref()
    }

    pub fn extension_grants(&self) -> &[ExtensionGrant] {
        &self.extension_grants
    }

    pub fn remote_extension_manifest_sync(&self) -> Option<&RemoteExtensionManifestSyncStatus> {
        self.remote_extension_manifest_sync.as_ref()
    }

    pub fn granted_extension_names(&self, kind: ExtensionKind) -> Vec<String> {
        self.extension_grants
            .iter()
            .filter(|grant| grant.kind == kind)
            .map(|grant| grant.name.clone())
            .collect()
    }

    pub fn mcp_grants(&self) -> Vec<String> {
        self.granted_extension_names(ExtensionKind::Mcp)
    }

    pub fn script_grants(&self) -> Vec<ExtensionGrant> {
        self.extension_grants
            .iter()
            .filter(|grant| grant.kind == ExtensionKind::Script)
            .cloned()
            .collect()
    }

    pub fn connector_grants(&self) -> Vec<ExtensionGrant> {
        self.extension_grants
            .iter()
            .filter(|grant| grant.kind == ExtensionKind::Connector)
            .cloned()
            .collect()
    }

    pub fn has_extension_grant(&self, kind: ExtensionKind, name: &str) -> bool {
        self.extension_grants
            .iter()
            .any(|grant| grant.kind == kind && grant.name == name)
    }

    pub fn substitutes(&self) -> &[AgentSubstituteProfile] {
        &self.substitutes
    }

    pub fn substitution_timeout_ms(&self) -> Option<u64> {
        self.substitution_timeout_ms
    }

    pub fn parent_limit_waived(&self) -> bool {
        self.parent_limit_waived
    }

    pub fn usage_limit_stop(&self) -> Option<&UsageLimitStop> {
        self.usage_limit_stop.as_ref()
    }

    pub fn usage_limit_wait(&self) -> Option<&UsageLimitStop> {
        self.usage_limit_stop().filter(|stop| {
            self.matches_usage_limit_profile(&stop.provider, &stop.account_profile)
                && matches!(
                    stop.state,
                    UsageLimitStopState::Asking
                        | UsageLimitStopState::Armed { .. }
                        // Left paused by the person: the row still says paused, and `agent resume` goes on.
                        | UsageLimitStopState::Declined
                )
        })
    }

    pub fn usage_limit_auto_resuming(&self) -> bool {
        self.usage_limit_stop().is_some_and(|stop| {
            self.matches_usage_limit_profile(&stop.provider, &stop.account_profile)
                && matches!(
                    stop.state,
                    UsageLimitStopState::Armed { .. } | UsageLimitStopState::Resuming { .. }
                )
        })
    }

    pub fn matches_usage_limit_profile(&self, provider: &str, account_profile: &str) -> bool {
        let selected = self.provider_account_profile();
        // The default selector can resolve to a named account when the provider starts.
        self.provider() == provider && (selected == "default" || selected == account_profile)
    }

    pub fn without_inactive_usage_limit_stop(mut self) -> Self {
        if self.usage_limit_wait().is_none() {
            self.usage_limit_stop = None;
        }
        self
    }

    pub fn state(&self) -> AgentState {
        self.state
    }

    pub fn is_processing(&self) -> bool {
        self.is_processing
    }

    pub fn position(&self) -> &GridPosition {
        &self.position
    }

    pub fn created_at_ms(&self) -> u64 {
        self.created_at_ms
    }

    pub fn last_activity_at_ms(&self) -> u64 {
        self.last_activity_at_ms
    }

    pub fn last_prompt_sent_at_ms(&self) -> Option<u64> {
        self.last_prompt_sent_at_ms
    }

    pub fn note_prompt_sent_at(&mut self, timestamp_ms: u64) {
        self.last_prompt_sent_at_ms = Some(timestamp_ms);
    }

    pub fn visible_in_freeform(&self) -> bool {
        self.visible_in_freeform && !self.archived
    }

    pub fn archived(&self) -> bool {
        self.archived
    }

    pub fn hidden(&self) -> bool {
        self.hidden
    }

    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_archived(&mut self, archived: bool) {
        self.archived = archived;
        if archived {
            self.state = self.state.with_focus(false);
        }
    }

    /// Projection-only collaborator visibility hint. Authoritative agent ownership and prompting
    /// rights remain session policy; durable state must not treat this as an access-control source.
    pub fn set_visible_in_freeform(&mut self, visible: bool) {
        self.visible_in_freeform = visible;
    }

    pub fn pending_profile(&self) -> Option<&PendingAgentProfile> {
        self.pending_profile.as_ref()
    }

    pub fn set_pending_profile(&mut self, pending: Option<PendingAgentProfile>) {
        self.pending_profile = pending;
    }

    pub fn redacted_parameters(mut self) -> Self {
        self.pending_profile = None;
        self.provider = "redacted".to_string();
        self.model = None;
        self.effort = None;
        self.max_context_tokens = None;
        self.account_profile = None;
        self.execution_mode_override = None;
        self.permission_level_override = None;
        self.parent_agent_id = None;
        self.meta_mode = None;
        self.workspace_id = None;
        self.worktree_id = None;
        self.remote_execution = None;
        self.agent_move = None;
        self.provider_resume_state = ProviderResumeState::default();
        self.failed_requests.clear();
        self.external_provider_import = None;
        self.extension_grants.clear();
        self.substitutes.clear();
        self.substitution_timeout_ms = None;
        self.parent_limit_waived = false;
        self.usage_limit_stop = None;
        self
    }

    pub fn set_state(&mut self, state: AgentState) {
        self.state = state;
        self.last_activity_at_ms = crate::session::unix_epoch_ms();
    }

    /// An event the kernel recorded for this agent proves it is alive. A busy
    /// stream moves the stamp at most once per `ACTIVITY_COALESCE_MS`, so
    /// liveness never becomes a write on every event.
    pub fn note_event_activity(&mut self, at_ms: u64) -> bool {
        if at_ms
            < self
                .last_activity_at_ms
                .saturating_add(ACTIVITY_COALESCE_MS)
        {
            return false;
        }
        self.last_activity_at_ms = at_ms;
        true
    }

    pub fn set_processing(&mut self, is_processing: bool) {
        self.is_processing = is_processing;
        self.last_activity_at_ms = crate::session::unix_epoch_ms();
    }

    /// Applies projected runtime activity onto a read copy without overwriting
    /// `last_activity_at_ms`.
    pub fn apply_projected_activity(&mut self, state: AgentState, is_processing: bool) {
        self.state = state;
        self.is_processing = is_processing;
    }

    pub fn set_position(&mut self, position: GridPosition) {
        self.position = position;
    }

    pub fn set_alias(&mut self, alias: Option<String>) {
        self.alias = alias;
    }

    pub fn set_owner_user_id(&mut self, owner_user_id: impl Into<String>) {
        self.owner_user_id = owner_user_id.into();
    }

    pub fn set_role(&mut self, role: AgentRole) {
        self.role = role;
    }

    pub fn activate_meta_mode(&mut self, task_id: Option<String>) {
        if self.meta_mode.is_none() {
            self.meta_mode = Some(MetaModeState::new(
                task_id,
                self.execution_mode_override,
                self.permission_level_override,
            ));
        } else if let Some(meta_mode) = self.meta_mode.as_mut() {
            if meta_mode.task_id.is_none() {
                meta_mode.task_id = task_id;
            }
        }
        self.role = AgentRole::Standard;
        self.last_activity_at_ms = crate::session::unix_epoch_ms();
    }

    pub fn deactivate_meta_mode(&mut self) -> Option<MetaModeState> {
        let previous = self.meta_mode.take();
        self.role = AgentRole::Standard;
        if let Some(meta_mode) = previous.as_ref() {
            self.execution_mode_override = meta_mode.baseline_execution_mode_override();
            self.permission_level_override = meta_mode.baseline_permission_level_override();
            self.last_activity_at_ms = crate::session::unix_epoch_ms();
        }
        previous
    }

    pub fn set_model(&mut self, model: Option<String>) {
        self.model = model;
    }

    pub fn set_provider(&mut self, provider: impl Into<String>) {
        self.provider = provider.into();
    }

    pub fn set_effort(&mut self, effort: Option<String>) {
        self.effort = effort;
        self.effort_inherited = false;
    }

    pub fn set_effort_inherited(&mut self, inherited: bool) {
        self.effort_inherited = inherited && self.effort.is_some();
    }

    pub fn set_service_tier(&mut self, service_tier: Option<String>) {
        self.service_tier = service_tier.and_then(|value| {
            let trimmed = value.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        });
        self.service_tier_inherited = false;
    }

    pub fn set_service_tier_inherited(&mut self, inherited: bool) {
        self.service_tier_inherited = inherited && self.service_tier.is_some();
    }

    pub fn set_max_context_tokens(&mut self, max_context_tokens: Option<u64>) {
        self.max_context_tokens = max_context_tokens;
    }

    pub fn set_account_profile(&mut self, account_profile: Option<String>) {
        self.account_profile = normalized_agent_account_profile(account_profile);
    }

    /// Puts the default account of that provider in the place of the matching one, wherever this
    /// agent names it, and says where that was.
    pub fn fallback_account_profile_to_default(
        &mut self,
        provider_family: Option<&str>,
        mut matches_profile: impl FnMut(&str) -> bool,
    ) -> AccountFallback {
        let mut fallback = AccountFallback::default();
        if crate::provider::canonical_provider_family(&self.provider) == provider_family
            && matches_profile(self.provider_account_profile())
        {
            // A native session belongs to the account it began on.
            self.provider_resume_state = self.provider_resume_state.after_profile_change(
                &self.provider,
                self.provider_account_profile(),
                self.model.as_deref(),
                &self.provider,
                "default",
                self.model.as_deref(),
            );
            self.set_account_profile(None);
            fallback.current = true;
        }
        // Another account chosen for after the turn stays chosen; the other settings chosen
        // together with this one stay too.
        if let Some(mut pending) = self.pending_profile.take_if(|pending| {
            crate::provider::canonical_provider_family(&pending.provider) == provider_family
                && matches_profile(&pending.account_profile)
        }) {
            let same_family =
                crate::provider::canonical_provider_family(&self.provider) == provider_family;
            pending.account_profile = if same_family {
                self.provider_account_profile().to_string()
            } else {
                "default".to_string()
            };
            let changes_nothing = pending.provider == self.provider
                && pending.model == self.model
                && pending.effort == self.effort
                && pending.service_tier == self.service_tier;
            self.pending_profile = (!changes_nothing).then_some(pending);
            fallback.planned = true;
        }
        for substitute in &mut self.substitutes {
            if crate::provider::canonical_provider_family(&substitute.provider) == provider_family
                && matches_profile(substitute.account_profile.as_deref().unwrap_or("default"))
            {
                substitute.account_profile = None;
                fallback.substitute = true;
            }
        }
        fallback
    }

    pub fn set_execution_mode_override(&mut self, execution_mode: Option<AgentExecutionMode>) {
        self.execution_mode_override = execution_mode;
    }

    pub fn set_permission_level_override(
        &mut self,
        permission_level: Option<AgentPermissionLevel>,
    ) {
        self.permission_level_override = permission_level;
    }

    pub fn set_workspace_id(&mut self, workspace_id: Option<String>) {
        self.workspace_id = workspace_id;
    }

    pub fn set_worktree_id(&mut self, worktree_id: Option<String>) {
        self.worktree_id = worktree_id;
    }

    pub fn canonicalized_for_publication_package(mut self, workspace_id: &str) -> Self {
        self.workspace_id = Some(workspace_id.to_string());
        self.worktree_id = Some(workspace_id.to_string());
        self.clear_publication_runtime_state();
        self.parent_agent_id = None;
        self.last_activity_at_ms = self.created_at_ms;
        self
    }

    pub fn materialized_for_publication_runtime(
        mut self,
        id: impl Into<String>,
        agent_ref: impl Into<String>,
        session_id: impl Into<String>,
    ) -> Self {
        self.id = id.into();
        self.agent_ref = agent_ref.into();
        self.session_id = session_id.into();
        self.clear_publication_runtime_state();
        self.parent_agent_id = None;
        self.created_at_ms = crate::session::unix_epoch_ms();
        self.last_activity_at_ms = self.created_at_ms;
        self
    }

    pub fn materialized_for_workflow_runtime(
        mut self,
        id: impl Into<String>,
        agent_ref: impl Into<String>,
        session_id: impl Into<String>,
        worktree_id: impl Into<String>,
    ) -> Self {
        self.id = id.into();
        self.agent_ref = agent_ref.into();
        self.session_id = session_id.into();
        self.worktree_id = Some(worktree_id.into());
        self.clear_publication_runtime_state();
        self.parent_agent_id = None;
        self.meta_mode = None;
        self.visible_in_freeform = false;
        self.created_at_ms = crate::session::unix_epoch_ms();
        self.last_activity_at_ms = self.created_at_ms;
        self
    }

    fn clear_publication_runtime_state(&mut self) {
        self.pending_profile = None;
        self.remote_execution = None;
        self.agent_move = None;
        self.provider_resume_state = ProviderResumeState::default();
        self.failed_requests.clear();
        self.external_provider_import = None;
        self.remote_extension_manifest_sync = None;
        self.state = AgentState::Idle;
        self.is_processing = false;
        self.last_prompt_sent_at_ms = None;
    }

    pub fn set_provider_resume_state(&mut self, resume_state: ProviderResumeState) {
        self.provider_resume_state = resume_state;
    }

    pub fn set_failed_requests(&mut self, failed_requests: Vec<super::FailedRequest>) {
        self.failed_requests = failed_requests;
    }

    pub fn set_external_provider_import(&mut self, import: Option<ExternalProviderImportMetadata>) {
        self.external_provider_import = import;
    }

    pub fn set_remote_execution(&mut self, remote_execution: Option<RemoteAgentBinding>) {
        self.remote_execution = remote_execution;
    }

    pub fn set_remote_execution_active_worker_provider_run_id(
        &mut self,
        provider_run_id: Option<String>,
    ) {
        if let Some(remote_execution) = self.remote_execution.as_mut() {
            remote_execution.active_worker_provider_run_id = provider_run_id;
        }
    }

    /// Replaying a whole-agent record keeps what only prompt commits write, as `held` has it:
    /// the state and, on the same lease, the active worker run.
    pub fn keep_prompt_owned_fields(&mut self, held: &AgentInstance) {
        self.state = held.state;
        if let (Some(binding), Some(held_binding)) = (
            self.remote_execution.as_mut(),
            held.remote_execution.as_ref(),
        ) {
            if binding.worker_kernel_id == held_binding.worker_kernel_id
                && binding.leased_agent_id == held_binding.leased_agent_id
            {
                binding.active_worker_provider_run_id =
                    held_binding.active_worker_provider_run_id.clone();
            }
        }
    }

    pub fn set_remote_extension_manifest_sync(
        &mut self,
        status: Option<RemoteExtensionManifestSyncStatus>,
    ) {
        self.remote_extension_manifest_sync = status;
    }

    pub fn grant_extension(&mut self, grant: ExtensionGrant) {
        self.extension_grants
            .retain(|existing| !(existing.kind == grant.kind && existing.name == grant.name));
        self.extension_grants.push(grant);
        self.extension_grants.sort();
    }

    pub fn revoke_extension(&mut self, kind: ExtensionKind, name: &str) {
        self.extension_grants
            .retain(|grant| !(grant.kind == kind && grant.name == name));
    }

    pub fn grant_mcp(&mut self, name: impl Into<String>) {
        self.grant_extension(ExtensionGrant::new(ExtensionKind::Mcp, name));
    }

    pub fn revoke_mcp(&mut self, name: &str) {
        self.revoke_extension(ExtensionKind::Mcp, name);
    }

    pub fn grant_script(&mut self, name: impl Into<String>, environment: impl Into<String>) {
        self.grant_extension(ExtensionGrant::script(name, environment));
    }

    pub fn revoke_script(&mut self, name: &str) {
        self.revoke_extension(ExtensionKind::Script, name);
    }

    pub fn grant_connector(
        &mut self,
        name: impl Into<String>,
        credential: Option<String>,
        max_safety: impl Into<String>,
    ) {
        self.grant_extension(ExtensionGrant::connector(name, credential, max_safety));
    }

    pub fn revoke_connector(&mut self, name: &str) {
        self.revoke_extension(ExtensionKind::Connector, name);
    }

    /// This agent with one substitute's execution profile. Used only to launch
    /// the provider run that reruns a failed turn; the stored agent keeps its
    /// configured profile.
    pub fn with_substitute_profile(mut self, profile: &AgentSubstituteProfile) -> Self {
        self.provider = profile.provider.clone();
        self.model = Some(profile.model.clone());
        self.effort = profile.variant.clone();
        self.account_profile = normalized_agent_account_profile(profile.account_profile.clone());
        if let Some(worktree_id) = profile.worktree_id.as_ref() {
            self.worktree_id = Some(worktree_id.clone());
        }
        self
    }

    pub fn add_substitute(&mut self, profile: AgentSubstituteProfile) {
        self.substitutes.push(profile);
        self.last_activity_at_ms = crate::session::unix_epoch_ms();
    }

    pub fn remove_substitute(&mut self, index: usize) -> Option<AgentSubstituteProfile> {
        if index >= self.substitutes.len() {
            return None;
        }
        let removed = self.substitutes.remove(index);
        self.last_activity_at_ms = crate::session::unix_epoch_ms();
        Some(removed)
    }

    pub fn move_substitute(&mut self, from_index: usize, to_index: usize) -> bool {
        if from_index >= self.substitutes.len() || to_index >= self.substitutes.len() {
            return false;
        }
        if from_index == to_index {
            return true;
        }
        let profile = self.substitutes.remove(from_index);
        self.substitutes.insert(to_index, profile);
        self.last_activity_at_ms = crate::session::unix_epoch_ms();
        true
    }

    pub fn clear_substitutes(&mut self) {
        self.substitutes.clear();
        self.last_activity_at_ms = crate::session::unix_epoch_ms();
    }

    pub fn set_parent_limit_waived(&mut self, waived: bool) {
        self.parent_limit_waived = waived;
        self.last_activity_at_ms = crate::session::unix_epoch_ms();
    }

    pub fn set_usage_limit_stop(&mut self, stop: Option<UsageLimitStop>) {
        self.usage_limit_stop = stop;
        if self.usage_limit_auto_resuming() && self.state == AgentState::Error {
            self.state = AgentState::Idle;
        } else if self.usage_limit_stop().is_some_and(|stop| {
            self.matches_usage_limit_profile(&stop.provider, &stop.account_profile)
                && matches!(
                    stop.state,
                    UsageLimitStopState::Asking | UsageLimitStopState::Declined
                )
        }) && self.state == AgentState::Idle
        {
            self.state = AgentState::Error;
        }
        self.last_activity_at_ms = crate::session::unix_epoch_ms();
    }

    pub fn set_substitution_timeout_ms(&mut self, timeout_ms: Option<u64>) {
        self.substitution_timeout_ms = timeout_ms;
        self.last_activity_at_ms = crate::session::unix_epoch_ms();
    }
}

impl Serialize for AgentInstance {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        AgentInstance::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for AgentInstance {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let mut value = serde_json::Value::deserialize(deserializer)?;
        restore_legacy_substitute_primary(&mut value);
        restore_legacy_parent_edge(&mut value);
        AgentInstance::deserialize(value).map_err(serde::de::Error::custom)
    }
}

/// The previous release kept a child's control edge in
/// `controlled_by_metaagent_id` (cleared when the user let the child go) and a
/// spawn receipt in `spawned_by_agent_id`. The control edge is the parent now;
/// the receipt has no successor, so a released child loads as a room member.
fn restore_legacy_parent_edge(value: &mut serde_json::Value) {
    let Some(agent) = value.as_object_mut() else {
        return;
    };
    agent.remove("spawned_by_agent_id");
    let controller = agent.remove("controlled_by_metaagent_id");
    if agent.contains_key("parent_agent_id") {
        return;
    }
    if let Some(parent) = controller.filter(|id| id.as_str().is_some_and(|id| !id.is_empty())) {
        agent.insert(
            "parent_agent_id".to_string(),
            serde_json::json!({ "agent_id": parent }),
        );
    }
}

/// Substitutes run only for the turn whose provider failed, so no agent stays
/// on one. Before protocol 397 an agent could be persisted on a substitute with
/// its configured profile kept in `primary_*`; load such an agent on that
/// primary profile and drop the retired fields. Its saved provider sessions
/// were the substitute's, so the primary starts a new one.
fn restore_legacy_substitute_primary(value: &mut serde_json::Value) {
    let Some(agent) = value.as_object_mut() else {
        return;
    };
    let on_substitute = agent
        .remove("active_substitute_index")
        .is_some_and(|index| !index.is_null());
    agent.remove("last_substitution");
    let primary = [
        ("primary_provider", "provider"),
        ("primary_model", "model"),
        ("primary_effort", "effort"),
        ("primary_account_profile", "account_profile"),
    ]
    .map(|(legacy, field)| (field, agent.remove(legacy)));
    let has_primary = primary[0]
        .1
        .as_ref()
        .is_some_and(|provider| !provider.is_null());
    if !on_substitute || !has_primary {
        return;
    }
    for (field, legacy_value) in primary {
        agent.insert(
            field.to_string(),
            legacy_value.unwrap_or(serde_json::Value::Null),
        );
    }
    agent.remove("provider_resume_state");
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateAgentRequest {
    pub session_id: String,
    #[serde(default = "default_agent_owner_user_id")]
    pub owner_user_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent_id: Option<AgentRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spawn_key: Option<String>,
    #[serde(skip)]
    pub peer_spawn_limit: Option<crate::session::EffectiveAgentExecutionConfig>,
    /// Set by the kernel alone: a client cannot ask for it.
    #[serde(skip)]
    pub answers_visitor: bool,
    #[serde(skip)]
    pub works_for_a_guest: bool,
    /// A kernel recovery and a visitor's agent have a parent but no turn of it that created them.
    #[serde(skip)]
    pub stall_recovery: bool,
    #[serde(default)]
    pub role: AgentRole,
    pub alias: Option<String>,
    pub provider: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(skip)]
    pub effort_inherited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(skip)]
    pub service_tier_inherited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_context_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_profile: Option<String>,
    pub execution_mode_override: Option<AgentExecutionMode>,
    pub permission_level_override: Option<AgentPermissionLevel>,
    pub worktree_id: Option<String>,
    pub kernel_ref: Option<String>,
    pub worktree_placement: Option<GitWorktreePlacement>,
}

impl CreateAgentRequest {
    pub fn new(session_id: impl Into<String>, provider: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            owner_user_id: default_agent_owner_user_id(),
            parent_agent_id: None,
            spawn_key: None,
            peer_spawn_limit: None,
            works_for_a_guest: false,
            stall_recovery: false,
            answers_visitor: false,
            role: AgentRole::Standard,
            alias: None,
            provider: provider.into(),
            model: None,
            effort: None,
            effort_inherited: false,
            service_tier: None,
            service_tier_inherited: false,
            max_context_tokens: None,
            account_profile: None,
            execution_mode_override: None,
            permission_level_override: None,
            worktree_id: None,
            kernel_ref: None,
            worktree_placement: None,
        }
    }

    pub fn with_alias(mut self, alias: impl Into<String>) -> Self {
        self.alias = Some(alias.into());
        self
    }

    pub fn with_owner_user_id(mut self, owner_user_id: impl Into<String>) -> Self {
        self.owner_user_id = owner_user_id.into();
        self
    }

    pub fn with_spawn_key(mut self, key: impl Into<String>) -> Self {
        self.spawn_key = Some(key.into());
        self
    }

    pub fn with_parent_agent_id(mut self, parent: impl Into<String>) -> Self {
        self.parent_agent_id = Some(AgentRef::local(parent));
        self
    }

    pub fn with_parent(mut self, parent: &AgentInstance) -> Self {
        self.parent_agent_id = Some(AgentRef::for_child(parent, &self.session_id));
        self
    }

    /// How `agent` works: its model, effort, mode, permission level and folder. Never its tools.
    pub fn with_settings_of(mut self, agent: &AgentInstance) -> Self {
        self.model = agent.model().map(str::to_owned);
        self.effort = agent.effort().map(str::to_owned);
        self.execution_mode_override = agent.execution_mode_override();
        self.permission_level_override = agent.permission_level_override();
        self.worktree_id = agent.worktree_id().map(str::to_owned);
        self
    }

    pub fn with_role(mut self, role: AgentRole) -> Self {
        self.role = role;
        self
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    pub fn with_effort(mut self, effort: impl Into<String>) -> Self {
        self.effort = Some(effort.into());
        self
    }

    pub fn with_effort_inherited(mut self, inherited: bool) -> Self {
        self.effort_inherited = inherited;
        self
    }

    pub fn with_service_tier(mut self, service_tier: impl Into<String>) -> Self {
        let value = service_tier.into();
        let trimmed = value.trim();
        self.service_tier = (!trimmed.is_empty()).then(|| trimmed.to_string());
        self
    }

    pub fn with_service_tier_inherited(mut self, inherited: bool) -> Self {
        self.service_tier_inherited = inherited;
        self
    }

    pub fn with_max_context_tokens(mut self, max_context_tokens: Option<u64>) -> Self {
        self.max_context_tokens = max_context_tokens;
        self
    }

    pub fn with_account_profile(mut self, account_profile: impl Into<String>) -> Self {
        self.account_profile = normalized_agent_account_profile(Some(account_profile.into()));
        self
    }

    pub fn with_execution_mode_override(mut self, execution_mode: AgentExecutionMode) -> Self {
        self.execution_mode_override = Some(execution_mode);
        self
    }

    pub fn with_permission_level_override(
        mut self,
        permission_level: AgentPermissionLevel,
    ) -> Self {
        self.permission_level_override = Some(permission_level);
        self
    }

    pub fn with_worktree(mut self, worktree_id: impl Into<String>) -> Self {
        self.worktree_id = Some(worktree_id.into());
        self
    }

    pub fn with_kernel(mut self, kernel_ref: impl Into<String>) -> Self {
        self.kernel_ref = Some(kernel_ref.into());
        self
    }

    pub fn with_worktree_placement(mut self, placement: GitWorktreePlacement) -> Self {
        self.worktree_placement = Some(placement);
        self
    }
}

fn default_agent_owner_user_id() -> String {
    DEFAULT_LOCAL_USER_ID.to_string()
}

fn default_visible_in_freeform() -> bool {
    true
}

fn is_default_visible_in_freeform(value: &bool) -> bool {
    *value
}

fn normalized_agent_account_profile(account_profile: Option<String>) -> Option<String> {
    account_profile
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty() && value != "default")
}

/// Calculates grid layout for agents based on count.
/// Layout progression:
/// - 1 agent: full screen (2x2)
/// - 2 agents: split vertically (1x2)
/// - 3 agents: split horizontally, leave 1 empty (2x2 with 1 slot)
/// - 4 agents: fill 2x2 grid
/// - 5+ agents: expand the two-row grid horizontally as needed
pub fn calculate_agent_layout(agent_count: usize) -> Vec<GridPosition> {
    match agent_count {
        1 => vec![GridPosition::new(0, 0, 2, 2)],
        2 => vec![GridPosition::new(0, 0, 2, 1), GridPosition::new(0, 1, 2, 1)],
        count => {
            let column_count = count.div_ceil(2);
            let mut positions = Vec::with_capacity(count);
            for index in 0..count {
                let row = if index < column_count { 0 } else { 1 };
                let col = if index < column_count {
                    index
                } else {
                    index - column_count
                };
                positions.push(GridPosition::new(row as u32, col as u32, 1, 1));
            }
            positions
        }
    }
}

/// Recalculate positions for all agents after adding/removing
pub fn recalculate_positions(agents: &mut [AgentInstance]) {
    let positions = calculate_agent_layout(agents.len());
    for (i, agent) in agents.iter_mut().enumerate() {
        if let Some(position) = positions.get(i) {
            agent.set_position(position.clone());
        }
    }
}

/// Generate a git-like agent reference (8-char hex)
pub fn generate_agent_ref() -> String {
    use rand::Rng;
    let mut rng = rand::thread_rng();
    let hex_chars: Vec<char> = (0..8)
        .map(|_| rng.gen_range(0..16))
        .map(|n| std::char::from_digit(n, 16).unwrap())
        .collect();
    hex_chars.into_iter().collect()
}

#[cfg(test)]
mod tests;
